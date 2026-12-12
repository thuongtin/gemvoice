//! Global keyboard listening with a low-level keyboard hook
//! (`WH_KEYBOARD_LL`) on a thread of its own.
//!
//! The hook only listens: every event goes on to the next hook unchanged.
//! Windows virtual keys become macOS key codes ([`from_windows_vk`]), so the
//! hotkey logic is shared. GemVoice's own Ctrl+V (marked with
//! `SYNTHETIC_EVENT_MARK` in `dwExtraInfo`) is skipped. Keys other apps
//! inject, such as a Stream Deck's F18, are kept.
//!
//! One addition: when the Windows key is held together with Ctrl, Alt or
//! Shift and no other key, releasing it would open the Start menu. A
//! modifiers-only hotkey such as Ctrl+Win is exactly that, so an
//! unassigned key (`0xE8`, as AutoHotkey does) is tapped while the Windows
//! key is down, which makes Windows treat it as part of a shortcut.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::json;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
};

use super::SYNTHETIC_EVENT_MARK;
use crate::debug_log;
use crate::hotkey::{KeyInput, Modifiers, from_windows_vk, is_modifier_key};

/// Receives every keyboard event.
pub type KeySink = Arc<dyn Fn(KeyInput) + Send + Sync>;

/// A running hook thread; dropping it stops the thread.
pub struct KeyTap {
    thread_id: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for KeyTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyTap").field("active", &self.is_active()).finish()
    }
}

impl KeyTap {
    /// Starts listening; `sink` runs on the hook thread and must be quick:
    /// Windows drops a hook that keeps the keyboard waiting.
    pub fn start(sink: KeySink) -> KeyTap {
        let thread_id = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicBool::new(false));
        let (id, thread_stop, thread_active) = (thread_id.clone(), stop.clone(), active.clone());
        let thread = std::thread::Builder::new()
            .name("gemvoice-keytap".into())
            .spawn(move || run(sink, &id, &thread_stop, &thread_active))
            .ok();
        KeyTap { thread_id, stop, active, thread }
    }

    /// Whether the hook is installed.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
}

impl Drop for KeyTap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let Some(thread) = self.thread.take() else {
            return;
        };
        // The thread may be between installing the hook and waiting for
        // messages, so WM_QUIT is posted until it has gone.
        while !thread.is_finished() {
            let id = self.thread_id.load(Ordering::Relaxed);
            if id != 0 {
                // SAFETY: posting a message to a thread id is always safe.
                let _ = unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) };
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = thread.join();
    }
}

/// What the hook procedure needs; it has no user data pointer, and runs on
/// the thread that installed it.
struct HookState {
    sink: KeySink,
    /// The Start menu mask was tapped during this press of the Windows key.
    masked: bool,
}

thread_local! {
    static STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

fn run(sink: KeySink, thread_id: &AtomicU32, stop: &AtomicBool, active: &AtomicBool) {
    let mut message = MSG::default();
    // SAFETY: creates this thread's message queue, so PostThreadMessageW
    // reaches it from here on.
    let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) };
    // SAFETY: plain query.
    thread_id.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
    STATE.with(|s| *s.borrow_mut() = Some(HookState { sink, masked: false }));
    // SAFETY: the module handle of this process; `hook` is a valid HOOKPROC.
    let hook = unsafe {
        GetModuleHandleW(None).and_then(|module| SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), Some(module.into()), 0))
    };
    let hook = match hook {
        Ok(hook) => hook,
        Err(error) => {
            debug_log::event("keytap.unavailable", json!({ "error": error.code().0 }));
            return;
        }
    };
    active.store(true, Ordering::Relaxed);
    debug_log::event("keytap.active", serde_json::Value::Null);
    while !stop.load(Ordering::Relaxed) {
        // SAFETY: `message` is a valid out pointer. 0 is WM_QUIT, -1 an error.
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 <= 0 {
            break;
        }
    }
    // SAFETY: `hook` was installed above by this thread.
    let _ = unsafe { UnhookWindowsHookEx(hook) };
    active.store(false, Ordering::Relaxed);
    STATE.with(|s| *s.borrow_mut() = None);
}

const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_LWIN: i32 = 0x5B;
const VK_RWIN: i32 = 0x5C;
/// Unassigned virtual key used to mask the Windows key.
const VK_MASK: u16 = 0xE8;

fn is_down(vk: i32) -> bool {
    // SAFETY: plain query. Inside the hook it gives the state before the
    // current event.
    unsafe { GetAsyncKeyState(vk) } < 0
}

/// The modifiers held once the current event (`vk` going `down` or up) is
/// applied. Each modifier is a left key, a right key and the generic key
/// that injected input may use instead.
fn modifiers_after(vk: u32, down: bool) -> Modifiers {
    let held = |left: i32, right: i32, generic: i32| {
        let current = [left, right, generic].iter().any(|&key| key as u32 == vk);
        let others = [left, right].iter().any(|&key| key as u32 != vk && is_down(key));
        if current { down || others } else { others }
    };
    Modifiers {
        shift: held(0xA0, 0xA1, VK_SHIFT),
        control: held(0xA2, 0xA3, VK_CONTROL),
        option: held(0xA4, 0xA5, VK_MENU),
        command: held(VK_LWIN, VK_RWIN, VK_LWIN),
    }
}

/// Taps the unassigned mask key, marked so this hook skips it.
fn tap_mask_key() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(VK_MASK),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: SYNTHETIC_EVENT_MARK as usize,
            },
        },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    // SAFETY: `inputs` is a valid slice of keyboard INPUTs.
    unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
}

/// Turns one hook event into a [`KeyInput`] for the sink.
fn handle(state: &mut HookState, vk: u32, down: bool) {
    let code = from_windows_vk(vk);
    let modifiers = modifiers_after(vk, down);
    if is_modifier_key(code) {
        // Held modifiers repeat their key down; only changes count.
        if down && is_down(vk as i32) {
            return;
        }
        let others = modifiers.control || modifiers.option || modifiers.shift;
        if !modifiers.command {
            state.masked = false;
        } else if down && others && !state.masked {
            state.masked = true;
            tap_mask_key();
        }
        (state.sink)(KeyInput::Flags { modifiers });
        return;
    }
    if modifiers.command {
        // Any other key already makes the Windows key part of a shortcut.
        state.masked = true;
    }
    let input = if down {
        KeyInput::Down { code, modifiers, repeat: is_down(vk as i32) }
    } else {
        KeyInput::Up { code, modifiers }
    };
    (state.sink)(input);
}

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, `lparam` points at a KBDLLHOOKSTRUCT.
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if event.dwExtraInfo != SYNTHETIC_EVENT_MARK as usize {
            let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            STATE.with(|s| {
                if let Some(state) = s.borrow_mut().as_mut() {
                    handle(state, event.vkCode, down);
                }
            });
        }
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

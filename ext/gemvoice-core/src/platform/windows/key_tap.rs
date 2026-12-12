//! Global keyboard listening on Windows with a low-level keyboard hook
//! (`WH_KEYBOARD_LL`), the counterpart of the macOS `CGEventTap`.
//!
//! The hook is listen-only: it always calls `CallNextHookEx` and never
//! swallows or changes a key. Its callback runs on the hook thread, does no
//! I/O and no logging, and passes the event through [`HookState`], which
//! keeps only F13 to F20, Escape and the modifiers: any other key reaches
//! the engine as the anonymous `OTHER_KEY`. Events GemVoice injected itself
//! (marked in `dwExtraInfo`) are skipped. No Windows permission is needed.
//! Windows removes a hook whose callback exceeds `LowLevelHooksTimeout`
//! without telling it; the callback here only sends on a channel.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::json;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
#[cfg(feature = "test-hooks")]
use windows_sys::Win32::UI::WindowsAndMessaging::WM_APP;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
};

use super::SYNTHETIC_EVENT_MARK;
use super::keys::HookState;
use crate::debug_log;
use crate::hotkey::{KeyInput, Modifiers};

/// Receives every (filtered) keyboard event.
pub type KeySink = Arc<dyn Fn(KeyInput) + Send + Sync>;

/// Called whenever the hook becomes active or inactive.
pub type ChangeSink = Arc<dyn Fn() + Send + Sync>;

/// Called with the modifiers held when the hook (re)starts.
pub type GapSink = Arc<dyn Fn(Modifiers) + Send + Sync>;

/// A simulated key event posted to the hook thread (`test-hooks` only):
/// `wParam` is the virtual key, `lParam` 1 for down.
#[cfg(feature = "test-hooks")]
const WM_SIMULATED_KEY: u32 = WM_APP + 0x47;

/// Delay before the next attempt to install a hook that failed.
fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs((2u64 << failures.min(3)).min(10))
}

/// The modifiers held right now, as the async key state reports them.
fn current_modifiers() -> Modifiers {
    // SAFETY: GetAsyncKeyState only reads the key state.
    let down = |vk: i32| unsafe { GetAsyncKeyState(vk) } < 0;
    Modifiers { command: down(0x5B) || down(0x5C), option: down(0x12), control: down(0x11), shift: down(0x10) }
}

struct Control {
    stop: AtomicBool,
    active: AtomicBool,
    /// The hook thread's id, so `request_stop` can post `WM_QUIT`; 0 until known.
    thread_id: AtomicU32,
}

impl Control {
    fn set_active(&self, active: bool, changed: &ChangeSink) {
        if self.active.swap(active, Ordering::Relaxed) != active {
            changed();
        }
    }

    fn pause(&self, delay: Duration) {
        let deadline = Instant::now() + delay;
        while !self.stop.load(Ordering::Relaxed) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
            std::thread::park_timeout(left);
        }
    }
}

/// What the hook callback needs; lives in the hook thread only.
struct HookContext {
    sink: KeySink,
    state: HookState,
}

thread_local! {
    static CONTEXT: RefCell<Option<HookContext>> = const { RefCell::new(None) };
}

fn dispatch(vk: u32, down: bool, ours: bool) {
    CONTEXT.with(|context| {
        if let Some(context) = context.borrow_mut().as_mut()
            && let Some(input) = context.state.feed(vk, down, ours)
        {
            (context.sink)(input);
        }
    });
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        // SAFETY: for HC_ACTION, lParam points to a KBDLLHOOKSTRUCT.
        let event = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let message = wparam as u32;
        let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let ours = event.dwExtraInfo == SYNTHETIC_EVENT_MARK as usize;
        dispatch(event.vkCode, down, ours);
    }
    // SAFETY: passing the event on unchanged, as every hook must.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// A running hook thread; dropping it stops the thread.
pub struct KeyTap {
    control: Arc<Control>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for KeyTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyTap").field("active", &self.is_active()).finish()
    }
}

impl KeyTap {
    /// Starts listening; `sink` runs on the hook thread and must be quick.
    pub fn start(sink: KeySink, changed: ChangeSink, interrupted: GapSink) -> KeyTap {
        let control =
            Arc::new(Control { stop: AtomicBool::new(false), active: AtomicBool::new(false), thread_id: 0.into() });
        let thread_control = control.clone();
        let thread = std::thread::Builder::new()
            .name("gemvoice-keyhook".into())
            .spawn(move || run(sink, &changed, &interrupted, &thread_control))
            .ok();
        KeyTap { control, thread }
    }

    /// Whether the hook is installed.
    pub fn is_active(&self) -> bool {
        self.control.active.load(Ordering::Relaxed)
    }

    pub(crate) fn request_stop(&self) {
        self.control.stop.store(true, Ordering::Relaxed);
        let id = self.control.thread_id.load(Ordering::Acquire);
        if id != 0 {
            // SAFETY: posting to a thread id; a dead thread just fails.
            unsafe { PostThreadMessageW(id, WM_QUIT, 0, 0) };
        }
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Feeds a key event through the hook thread exactly as the hook
    /// callback would (same filtering, same sink), without the OS: the
    /// spike harness uses it so no key reaches another app. Returns false
    /// while the hook thread is not running.
    #[cfg(feature = "test-hooks")]
    pub fn simulate(&self, vk: u32, down: bool) -> bool {
        let id = self.control.thread_id.load(Ordering::Acquire);
        // SAFETY: as in `request_stop`.
        id != 0 && unsafe { PostThreadMessageW(id, WM_SIMULATED_KEY, vk as WPARAM, LPARAM::from(down)) } != 0
    }
}

impl Drop for KeyTap {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(sink: KeySink, changed: &ChangeSink, interrupted: &GapSink, control: &Control) {
    // SAFETY: creates this thread's message queue before its id is shared,
    // so a WM_QUIT posted right away is not lost.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    // SAFETY: no arguments.
    control.thread_id.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
    let mut failures: u32 = 0;
    while !control.stop.load(Ordering::Relaxed) {
        // SAFETY: a null module name is this executable; the hook procedure
        // lives in it and this thread pumps messages for it.
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), GetModuleHandleW(std::ptr::null()), 0) };
        if hook.is_null() {
            if failures == 0 || failures.is_multiple_of(60) {
                debug_log::event("keytap.unavailable", json!({ "failures": failures }));
            }
            control.set_active(false, changed);
            control.pause(retry_delay(failures));
            failures = failures.saturating_add(1);
            continue;
        }
        let modifiers = current_modifiers();
        CONTEXT.with(|c| {
            *c.borrow_mut() = Some(HookContext { sink: sink.clone(), state: HookState::with_modifiers(modifiers) })
        });
        interrupted(modifiers);
        control.set_active(true, changed);
        debug_log::event("keytap.active", json!({ "after_failures": failures, "kind": "wh_keyboard_ll" }));
        failures = 0;
        while !control.stop.load(Ordering::Relaxed) {
            // SAFETY: `msg` is a valid out pointer; a null window reads thread messages too.
            let got = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if got <= 0 {
                break;
            }
            #[cfg(feature = "test-hooks")]
            if msg.message == WM_SIMULATED_KEY {
                dispatch(msg.wParam as u32, msg.lParam != 0, false);
            }
        }
        CONTEXT.with(|c| *c.borrow_mut() = None);
        // SAFETY: `hook` was installed above by this thread.
        unsafe { UnhookWindowsHookEx(hook) };
        control.set_active(false, changed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_back_off_to_a_cap() {
        let delays: Vec<u64> = (0..6).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(delays, [2, 4, 8, 10, 10, 10]);
    }

    /// Installs a real hook (no key is sent, and the sink keeps nothing),
    /// then stops it: the thread must come up, report active, and end
    /// promptly on request.
    #[test]
    fn the_hook_installs_and_stops() {
        let tap = KeyTap::start(Arc::new(|_| {}), Arc::new(|| {}), Arc::new(|_| {}));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !tap.is_active() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(tap.is_active());
        tap.request_stop();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !tap.stopped() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(tap.stopped());
    }
}

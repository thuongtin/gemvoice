//! The paste keys of a clipboard insertion: Ctrl+V (Ctrl+Shift+V for
//! Windows Terminal) sent with `SendInput`, each key with its scan code in the
//! target thread's keyboard layout (Chromium derives `KeyboardEvent.code`
//! from it; without one VS Code's terminal reads ^V, as Hex found) and
//! marked in `dwExtraInfo` so GemVoice's own hook skips it. A Control the
//! user holds is left alone; Shift, Alt and Windows held down would turn
//! the chord into another shortcut, so the paste waits for them first.

use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
    MapVirtualKeyExW, SendInput,
};

use super::SYNTHETIC_EVENT_MARK;
use super::clipboard_policy::{self, Shortcut};

/// How long a paste waits for Shift, Alt and Windows to come up.
pub const MODIFIER_WAIT: Duration = Duration::from_secs(2);

fn down(vk: i32) -> bool {
    // SAFETY: only reads the key state.
    unsafe { GetAsyncKeyState(vk) < 0 }
}

/// Whether Shift, Alt or a Windows key is down.
fn conflicting_held() -> bool {
    [0x10, 0x12, 0x5B, 0x5C].into_iter().any(down)
}

/// Whether the user holds Control.
pub fn control_held() -> bool {
    down(0x11)
}

/// Waits up to `limit` for Shift, Alt and Windows to come up, checking
/// `stop` meanwhile. Whether they did (false: still held, or stopped).
pub fn wait_for_modifiers(limit: Duration, stop: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if stop() {
            return false;
        }
        if !conflicting_held() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn input(vk: u16, scan: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: SYNTHETIC_EVENT_MARK as usize,
            },
        },
    }
}

fn send(inputs: &[INPUT]) -> usize {
    if inputs.is_empty() {
        return 0;
    }
    // SAFETY: a valid array of INPUTs of the stated size.
    unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) as usize }
}

/// What sending the chord did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Sent {
    /// Every key went out.
    pub complete: bool,
    /// The V press went out, so the target may have pasted.
    pub v_sent: bool,
    /// Keys sent and keys in the chord (for the log).
    pub sent: usize,
    pub total: usize,
}

/// Sends the paste chord to whatever has the focus, with scan codes of the
/// keyboard layout of `thread` (the target's GUI thread). When Windows
/// takes only part of it (UIPI in front of an elevated window, security
/// software), exactly the keys it pressed are released again.
pub fn send_paste(shortcut: Shortcut, thread: u32) -> Sent {
    // SAFETY: a thread id; 0 yields the calling thread's layout.
    let layout = unsafe { GetKeyboardLayout(thread) };
    // SAFETY: plain translation in a layout handle.
    let scan = |vk: u16| unsafe { MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_VSC, layout) as u16 };
    let keys = clipboard_policy::chord(shortcut, control_held());
    let inputs: Vec<INPUT> = keys.iter().map(|&(vk, is_down)| input(vk, scan(vk), !is_down)).collect();
    let sent = send(&inputs);
    let (release, v_sent) = clipboard_policy::after_partial_send(&keys, sent);
    if sent < inputs.len() {
        let ups: Vec<INPUT> = release.iter().map(|&vk| input(vk, scan(vk), true)).collect();
        send(&ups);
    }
    Sent { complete: sent == inputs.len(), v_sent, sent, total: inputs.len() }
}

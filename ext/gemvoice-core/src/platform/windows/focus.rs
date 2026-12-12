//! The insertion target on Windows: the foreground window and its focused
//! control, captured when a dictation starts and compared again right before
//! the text goes in. A different (or missing) target means the user moved
//! on, so nothing is inserted (fail-closed, like the macOS state machine).
//! Only a field that takes a write bound to it (a classic Edit or RichEdit
//! control, which gets `EM_REPLACESEL` at its own handle) can receive text;
//! any other field, a read-only one or a window of an elevated process that
//! UIPI shields is refused, so text never lands somewhere it was not meant for.

use serde::Serialize;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenIntegrityLevel,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsWindow,
};

/// A window and the control in it that has the keyboard focus (window
/// handles as integers, so the value can cross threads).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Target {
    pub window: isize,
    pub control: isize,
    /// The UI Automation identity of the focused element (a hash of its
    /// runtime id), an extra check that the field is still the same one.
    pub element: Option<u64>,
    /// Set by the test harness instead of read from the foreground.
    pub pinned: bool,
}

/// What is known about a target right before typing into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Probe {
    pub alive: bool,
    /// The control takes a write bound to it (`EM_REPLACESEL`): a classic
    /// Edit or RichEdit control, or the harness's pinned one.
    pub bound: bool,
    /// The control or the focused element is read-only.
    pub read_only: bool,
    /// Its process runs at a higher integrity level than GemVoice, so
    /// Windows would drop the typed keys without telling.
    pub elevated: bool,
}

/// What to do with a transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Insert into this target (the one captured at the start).
    Insert(Target),
    /// No target was captured, or none has the focus now.
    NoTarget,
    /// The focus moved to another window or control.
    TargetChanged,
    /// The captured window was closed.
    TargetGone,
    /// The focused control does not take typing.
    ReadOnly,
    /// The target runs as administrator; typing would be dropped.
    Elevated,
    /// The field takes no write bound to it (a web page, an app that draws
    /// its own text boxes): typing would go wherever the focus is then.
    Unsupported,
}

/// Decides whether the transcript may go into `armed` (captured at the
/// start) given the target that has the focus now.
pub fn decide(armed: Option<Target>, current: Option<Target>, probe: impl Fn(&Target) -> Probe) -> Decision {
    let Some(armed) = armed else {
        return Decision::NoTarget;
    };
    let found = probe(&armed);
    if !found.alive {
        return Decision::TargetGone;
    }
    if !found.bound {
        return Decision::Unsupported;
    }
    let Some(current) = current else {
        return Decision::NoTarget;
    };
    if armed != current {
        Decision::TargetChanged
    } else if found.elevated {
        Decision::Elevated
    } else if found.read_only {
        Decision::ReadOnly
    } else {
        Decision::Insert(armed)
    }
}

/// `ES_READONLY`.
const ES_READONLY: isize = 0x0800;

fn class_name(window: isize) -> String {
    let mut buffer = [0u16; 64];
    // SAFETY: the buffer and its length match; a stale handle yields 0.
    let len = unsafe { GetClassNameW(window as _, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
}

/// Whether a window class is a classic Edit or RichEdit control (Notepad's
/// `RichEditD2DPT` too), which takes `EM_REPLACESEL` in one message.
pub fn is_text_control(class: &str) -> bool {
    class.eq_ignore_ascii_case("Edit") || class.to_ascii_lowercase().starts_with("richedit")
}

/// The integrity level (the RID of the token's mandatory label) of a process.
fn integrity(process: HANDLE) -> Option<u32> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is a valid out pointer; it is closed below.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    // u64 cells: TOKEN_MANDATORY_LABEL holds a pointer and needs its alignment.
    let mut buffer = [0u64; 16];
    let mut needed = 0u32;
    // SAFETY: the buffer and its size match; `needed` is a valid out pointer.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut needed,
        )
    } != 0;
    let level = ok.then(|| {
        // SAFETY: on success the buffer starts with a TOKEN_MANDATORY_LABEL
        // whose SID points into the same buffer.
        unsafe {
            let label = &*(buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>());
            let count = *GetSidSubAuthorityCount(label.Label.Sid);
            *GetSidSubAuthority(label.Label.Sid, u32::from(count.saturating_sub(1)))
        }
    });
    // SAFETY: opened above.
    unsafe { CloseHandle(token) };
    level
}

/// Whether the window's process runs above GemVoice's integrity level. An
/// unreadable process counts as elevated: Windows denies that query
/// exactly to processes it also shields from input.
fn elevated(window: isize) -> bool {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out pointer.
    unsafe { GetWindowThreadProcessId(window as _, &mut pid) };
    if pid == 0 {
        return false;
    }
    // SAFETY: only queries; the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return true;
    }
    let theirs = integrity(process);
    // SAFETY: opened above.
    unsafe { CloseHandle(process) };
    // SAFETY: the pseudo handle of this process needs no closing.
    let ours = integrity(unsafe { GetCurrentProcess() });
    matches!((theirs, ours), (Some(t), Some(o)) if t > o)
}

/// What Windows says about `target` now.
pub fn probe(target: &Target) -> Probe {
    // SAFETY: IsWindow accepts any value and only checks it.
    let alive = unsafe { IsWindow(target.control as _) != 0 };
    if !alive || target.pinned {
        return Probe { alive, bound: alive, ..Probe::default() };
    }
    if !is_text_control(&class_name(target.control)) {
        return Probe { alive, ..Probe::default() };
    }
    // SAFETY: reading a window's style; a stale handle yields 0.
    let style = unsafe { GetWindowLongPtrW(target.control as _, GWL_STYLE) };
    Probe {
        alive,
        bound: true,
        read_only: style & ES_READONLY != 0 || super::uia::focused_read_only(),
        elevated: elevated(target.window),
    }
}

#[cfg(feature = "test-hooks")]
mod pin {
    use std::sync::Mutex;

    /// `Some(None)`: pinned to "no focus"; `None`: not pinned.
    pub(super) static PINNED: Mutex<Option<Option<isize>>> = Mutex::new(None);
}

/// Pins the target to a control of the harness's own window (or to no
/// focus with `Some(None)`), so tests never depend on, or take, the real
/// foreground. `None` unpins.
#[cfg(feature = "test-hooks")]
pub fn pin(control: Option<Option<isize>>) {
    *pin::PINNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = control;
}

#[cfg(feature = "test-hooks")]
fn pinned() -> Option<Option<Target>> {
    let pinned = *pin::PINNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    pinned.map(|control| control.map(|control| Target { window: control, control, element: None, pinned: true }))
}

#[cfg(not(feature = "test-hooks"))]
fn pinned() -> Option<Option<Target>> {
    None
}

/// The target that has the keyboard focus now.
pub fn capture() -> Option<Target> {
    if let Some(pinned) = pinned() {
        return pinned;
    }
    // SAFETY: no arguments.
    let window = unsafe { GetForegroundWindow() };
    if window.is_null() {
        return None;
    }
    // SAFETY: `window` is a window handle; a null pid pointer is allowed.
    let thread = unsafe { GetWindowThreadProcessId(window, std::ptr::null_mut()) };
    // SAFETY: an all-zero GUITHREADINFO is valid once cbSize is set.
    let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<GUITHREADINFO>() as u32;
    // SAFETY: `info` is a valid, sized out structure.
    let ok = thread != 0 && unsafe { GetGUIThreadInfo(thread, &mut info) } != 0;
    let control = if ok && !info.hwndFocus.is_null() { info.hwndFocus } else { window };
    Some(Target {
        window: window as isize,
        control: control as isize,
        element: super::uia::focused_element(),
        pinned: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn target(window: isize, control: isize) -> Target {
        Target { window, control, element: Some(9), pinned: false }
    }

    const FINE: Probe = Probe { alive: true, bound: true, read_only: false, elevated: false };

    #[test]
    fn the_same_live_target_gets_the_text() {
        let a = target(1, 2);
        assert_eq!(decide(Some(a), Some(a), |_| FINE), Decision::Insert(a));
    }

    #[test]
    fn a_moved_lost_or_closed_target_gets_nothing() {
        let a = target(1, 2);
        assert_eq!(
            decide(Some(a), Some(target(1, 3)), |_| FINE),
            Decision::TargetChanged,
            "another field, same window"
        );
        assert_eq!(decide(Some(a), Some(target(4, 2)), |_| FINE), Decision::TargetChanged);
        assert_eq!(decide(Some(a), None, |_| FINE), Decision::NoTarget);
        assert_eq!(decide(None, Some(a), |_| FINE), Decision::NoTarget);
        assert_eq!(decide(Some(a), Some(a), |_| Probe::default()), Decision::TargetGone);
        assert_eq!(decide(Some(a), None, |_| Probe::default()), Decision::TargetGone, "closed, nothing focused");
    }

    #[test]
    fn another_field_inside_the_same_window_gets_nothing() {
        let a = target(1, 2);
        let b = Target { element: Some(10), ..a };
        assert_eq!(decide(Some(a), Some(b), |_| FINE), Decision::TargetChanged);
        let unknown = Target { element: None, ..a };
        assert_eq!(decide(Some(a), Some(unknown), |_| FINE), Decision::TargetChanged, "no longer identifiable");
        assert_eq!(
            decide(Some(unknown), Some(unknown), |_| FINE),
            Decision::Insert(unknown),
            "the handle is the field"
        );
        let pinned = Target { element: None, pinned: true, ..a };
        assert_eq!(decide(Some(pinned), Some(pinned), |_| FINE), Decision::Insert(pinned));
    }

    #[test]
    fn read_only_and_elevated_targets_get_nothing() {
        let a = target(1, 2);
        assert_eq!(decide(Some(a), Some(a), |_| Probe { read_only: true, ..FINE }), Decision::ReadOnly);
        assert_eq!(decide(Some(a), Some(a), |_| Probe { elevated: true, ..FINE }), Decision::Elevated);
    }

    #[test]
    fn a_field_without_a_bound_write_is_unsupported_before_anything_else() {
        let a = target(1, 2);
        let web = Probe { bound: false, ..FINE };
        assert_eq!(decide(Some(a), Some(a), |_| web), Decision::Unsupported);
        assert_eq!(decide(Some(a), Some(target(1, 3)), |_| web), Decision::Unsupported, "focus moved too");
        assert_eq!(decide(Some(a), None, |_| web), Decision::Unsupported);
        assert_eq!(decide(Some(a), Some(a), |_| Probe { read_only: true, ..web }), Decision::Unsupported);
        assert_eq!(decide(Some(a), Some(a), |_| Probe { alive: false, ..web }), Decision::TargetGone);
    }

    #[test]
    fn classic_text_controls_are_recognized() {
        for class in ["Edit", "RichEdit20W", "RICHEDIT50W", "RichEditD2DPT"] {
            assert!(is_text_control(class), "{class}");
        }
        for class in ["Chrome_RenderWidgetHostHWND", "Windows.UI.Core.CoreWindow", "Scintilla"] {
            assert!(!is_text_control(class), "{class}");
        }
    }

    #[test]
    fn our_own_process_is_not_elevated_over_itself() {
        // SAFETY: the pseudo handle of this process.
        let ours = integrity(unsafe { GetCurrentProcess() });
        assert!(ours.is_some());
    }

    proptest! {
        #[test]
        fn text_goes_only_to_the_captured_writable_target(
            armed in proptest::option::of((0isize..4, 0isize..4, proptest::option::of(0u64..3))),
            current in proptest::option::of((0isize..4, 0isize..4, proptest::option::of(0u64..3))),
            alive in any::<bool>(),
            bound in any::<bool>(),
            read_only in any::<bool>(),
            elevated in any::<bool>(),
        ) {
            let armed = armed.map(|(w, c, e)| Target { element: e, ..target(w, c) });
            let current = current.map(|(w, c, e)| Target { element: e, ..target(w, c) });
            if let Decision::Insert(t) = decide(armed, current, |_| Probe { alive, bound, read_only, elevated }) {
                prop_assert!(alive && bound && !read_only && !elevated);
                prop_assert_eq!(Some(t), armed);
                prop_assert_eq!(Some(t), current);
            }
        }
    }
}

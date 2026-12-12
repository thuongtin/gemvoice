//! The insertion target on Windows: the foreground window, its process and
//! its focused control (and the UI Automation element inside it), captured
//! when a dictation starts and compared again right before the text goes in.
//! A different (or missing) target means the user moved on, so nothing is
//! inserted (fail-closed, like the macOS state machine). A classic Edit or
//! RichEdit control gets `EM_REPLACESEL` at its own handle; any other field
//! gets the clipboard and a paste chord when the user allows it, and is
//! refused otherwise. A read-only field or a window of an elevated process
//! that UIPI shields is refused either way.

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
    /// The process of the foreground window.
    pub pid: u32,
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

/// How the text goes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// One `EM_REPLACESEL` at the control's own handle.
    Replace,
    /// The clipboard and a paste chord, guarded again right before the keys.
    Clipboard,
}

/// What to do with a transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Insert into this target (the one captured at the start).
    Insert(Target, Method),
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
    /// its own text boxes) and the clipboard insertion is turned off.
    Unsupported,
}

/// Decides whether the transcript may go into `armed` (captured at the
/// start) given the target that has the focus now, and how; `clipboard`
/// allows the clipboard insertion for fields without a bound write.
pub fn decide(
    armed: Option<Target>,
    current: Option<Target>,
    probe: impl Fn(&Target) -> Probe,
    clipboard: bool,
) -> Decision {
    let Some(armed) = armed else {
        return Decision::NoTarget;
    };
    let found = probe(&armed);
    if !found.alive {
        return Decision::TargetGone;
    }
    if !found.bound && !clipboard {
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
        Decision::Insert(armed, if found.bound { Method::Replace } else { Method::Clipboard })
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
pub(crate) fn elevated(window: isize) -> bool {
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
    let bound = is_text_control(&class_name(target.control));
    // SAFETY: reading a window's style; a stale handle yields 0.
    let style = if bound { unsafe { GetWindowLongPtrW(target.control as _, GWL_STYLE) } } else { 0 };
    Probe {
        alive,
        bound,
        read_only: style & ES_READONLY != 0 || super::uia::focused_read_only(),
        elevated: elevated(target.window),
    }
}

/// What the clipboard insertion needs to know about a target: the paste
/// keys, whether it is a Remote Desktop client, and its GUI thread (for the
/// keyboard layout).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub shortcut: super::clipboard_policy::Shortcut,
    pub remote: bool,
    pub thread: u32,
}

/// The file stem of a process's executable, lowercase.
fn process_stem(pid: u32) -> Option<String> {
    use windows_sys::Win32::System::Threading::{PROCESS_NAME_WIN32, QueryFullProcessImageNameW};
    // SAFETY: only queries; the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: the buffer and its length match.
    let ok = unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut len) } != 0;
    // SAFETY: opened above.
    unsafe { CloseHandle(process) };
    let path = ok.then(|| String::from_utf16_lossy(&buffer[..len as usize]))?;
    let stem = std::path::Path::new(&path).file_stem()?.to_string_lossy().to_lowercase();
    Some(stem)
}

/// The shape of `target` now.
pub fn shape(target: &Target) -> Shape {
    // SAFETY: a window handle; a null pid pointer is allowed.
    let thread = unsafe { GetWindowThreadProcessId(target.window as _, std::ptr::null_mut()) };
    let shortcut = super::clipboard_policy::shortcut(&class_name(target.window), &class_name(target.control));
    let remote = process_stem(target.pid).is_some_and(|s| super::clipboard_policy::remote_desktop(&s));
    Shape { shortcut, remote, thread }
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
    pinned
        .map(|control| control.map(|control| Target { window: control, pid: 0, control, element: None, pinned: true }))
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
    let mut pid = 0u32;
    // SAFETY: `window` is a window handle; `pid` is a valid out pointer.
    let thread = unsafe { GetWindowThreadProcessId(window, &mut pid) };
    // SAFETY: an all-zero GUITHREADINFO is valid once cbSize is set.
    let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<GUITHREADINFO>() as u32;
    // SAFETY: `info` is a valid, sized out structure.
    let ok = thread != 0 && unsafe { GetGUIThreadInfo(thread, &mut info) } != 0;
    let control = if ok && !info.hwndFocus.is_null() { info.hwndFocus } else { window };
    Some(Target {
        window: window as isize,
        pid,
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
        Target { window, pid: 5, control, element: Some(9), pinned: false }
    }

    const FINE: Probe = Probe { alive: true, bound: true, read_only: false, elevated: false };
    const WEB: Probe = Probe { bound: false, ..FINE };

    fn classic(armed: Option<Target>, current: Option<Target>, probe: Probe) -> Decision {
        decide(armed, current, |_| probe, false)
    }

    #[test]
    fn the_same_live_target_gets_the_text() {
        let a = target(1, 2);
        assert_eq!(classic(Some(a), Some(a), FINE), Decision::Insert(a, Method::Replace));
        assert_eq!(decide(Some(a), Some(a), |_| FINE, true), Decision::Insert(a, Method::Replace), "classic stays");
    }

    #[test]
    fn a_moved_lost_or_closed_target_gets_nothing() {
        let a = target(1, 2);
        assert_eq!(classic(Some(a), Some(target(1, 3)), FINE), Decision::TargetChanged, "another field, same window");
        assert_eq!(classic(Some(a), Some(target(4, 2)), FINE), Decision::TargetChanged);
        assert_eq!(classic(Some(a), None, FINE), Decision::NoTarget);
        assert_eq!(classic(None, Some(a), FINE), Decision::NoTarget);
        assert_eq!(classic(Some(a), Some(a), Probe::default()), Decision::TargetGone);
        assert_eq!(classic(Some(a), None, Probe::default()), Decision::TargetGone, "closed, nothing focused");
    }

    #[test]
    fn another_field_or_process_behind_the_same_handles_gets_nothing() {
        let a = target(1, 2);
        let b = Target { element: Some(10), ..a };
        assert_eq!(classic(Some(a), Some(b), FINE), Decision::TargetChanged);
        let unknown = Target { element: None, ..a };
        assert_eq!(classic(Some(a), Some(unknown), FINE), Decision::TargetChanged, "no longer identifiable");
        assert_eq!(classic(Some(unknown), Some(unknown), FINE), Decision::Insert(unknown, Method::Replace));
        let reused = Target { pid: 6, ..a };
        assert_eq!(decide(Some(a), Some(reused), |_| WEB, true), Decision::TargetChanged, "a reused handle");
        let pinned = Target { element: None, pinned: true, ..a };
        assert_eq!(classic(Some(pinned), Some(pinned), FINE), Decision::Insert(pinned, Method::Replace));
    }

    #[test]
    fn read_only_and_elevated_targets_get_nothing() {
        let a = target(1, 2);
        for clipboard in [false, true] {
            for base in [FINE, WEB] {
                let probe = Probe { read_only: true, ..base };
                let expected = if base.bound || clipboard { Decision::ReadOnly } else { Decision::Unsupported };
                assert_eq!(decide(Some(a), Some(a), |_| probe, clipboard), expected);
                let probe = Probe { elevated: true, ..base };
                let expected = if base.bound || clipboard { Decision::Elevated } else { Decision::Unsupported };
                assert_eq!(decide(Some(a), Some(a), |_| probe, clipboard), expected);
            }
        }
    }

    #[test]
    fn a_field_without_a_bound_write_takes_the_clipboard_only_when_allowed() {
        let a = target(1, 2);
        assert_eq!(classic(Some(a), Some(a), WEB), Decision::Unsupported);
        assert_eq!(classic(Some(a), Some(target(1, 3)), WEB), Decision::Unsupported, "focus moved too");
        assert_eq!(classic(Some(a), None, WEB), Decision::Unsupported);
        assert_eq!(classic(Some(a), Some(a), Probe { alive: false, ..WEB }), Decision::TargetGone);
        assert_eq!(decide(Some(a), Some(a), |_| WEB, true), Decision::Insert(a, Method::Clipboard));
        assert_eq!(decide(Some(a), Some(target(1, 3)), |_| WEB, true), Decision::TargetChanged);
        assert_eq!(decide(Some(a), None, |_| WEB, true), Decision::NoTarget);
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

    #[test]
    fn this_process_has_a_stem() {
        // SAFETY: no arguments.
        let pid = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessId() };
        assert!(process_stem(pid).is_some_and(|s| !s.is_empty() && s == s.to_lowercase()));
    }

    proptest! {
        #[test]
        fn text_goes_only_to_the_captured_writable_target(
            armed in proptest::option::of((0isize..4, 0isize..4, 5u32..7, proptest::option::of(0u64..3))),
            current in proptest::option::of((0isize..4, 0isize..4, 5u32..7, proptest::option::of(0u64..3))),
            alive in any::<bool>(),
            bound in any::<bool>(),
            read_only in any::<bool>(),
            elevated in any::<bool>(),
            clipboard in any::<bool>(),
        ) {
            let make = |(w, c, pid, e)| Target { element: e, pid, ..target(w, c) };
            let (armed, current) = (armed.map(make), current.map(make));
            let probe = Probe { alive, bound, read_only, elevated };
            if let Decision::Insert(t, method) = decide(armed, current, |_| probe, clipboard) {
                prop_assert!(alive && !read_only && !elevated);
                prop_assert!(bound || clipboard);
                prop_assert_eq!(method == Method::Replace, bound);
                prop_assert_eq!(Some(t), armed);
                prop_assert_eq!(Some(t), current);
            }
        }
    }
}

//! The insertion target on Windows: the foreground window, its process and
//! its focused control (and the UI Automation element inside it), captured
//! when a dictation starts and compared again right before the text goes in.
//! A different (or missing) target means the user moved on, so nothing is
//! inserted (fail-closed, like the macOS state machine). A classic Edit or
//! RichEdit control gets `EM_REPLACESEL` at its own handle; other fields need
//! another identity check before a clipboard chord. Read-only and higher-integrity targets are never written.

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
    /// its own text boxes).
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
    let Some(current) = current else {
        return Decision::NoTarget;
    };
    if armed != current {
        Decision::TargetChanged
    } else if found.elevated {
        Decision::Elevated
    } else if found.read_only {
        Decision::ReadOnly
    } else if !found.bound {
        Decision::Unsupported
    } else {
        Decision::Insert(armed)
    }
}

/// `ES_READONLY`.
const ES_READONLY: isize = 0x0800;

pub(super) fn class_name(window: isize) -> String {
    let mut buffer = [0u16; 64];
    // SAFETY: the buffer and its length match; a stale handle yields 0.
    let len = unsafe { GetClassNameW(window as _, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
}

/// Whether a window class is a classic Edit or RichEdit control (Notepad's
/// `RichEditD2DPT` too), which takes `EM_REPLACESEL` in one message.
pub fn is_text_control(class: &str) -> bool {
    super::paste_target::is_edit(class)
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
    !matches!((theirs, ours), (Some(t), Some(o)) if t <= o)
}

/// Only the basename is used for dispatch, never logged.
pub(super) fn application(pid: u32) -> Option<String> {
    use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    // SAFETY: the process is queried and closed here; len bounds the buffer.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
    }
    let path = String::from_utf16_lossy(&path[..len as usize]);
    Some(path.rsplit('\\').next()?.to_ascii_lowercase())
}

/// Recheck foreground handles after potentially slow UI Automation calls.
pub(super) fn foreground_thread(t: &Target) -> Option<u32> {
    let mut pid = 0;
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: these queries take handles and valid local out pointers.
    unsafe {
        let window = GetForegroundWindow();
        let thread = GetWindowThreadProcessId(window, &mut pid);
        if thread == 0 || window as isize != t.window || pid != t.pid || GetGUIThreadInfo(thread, &mut info) == 0 {
            return None;
        }
        (info.hwndFocus as isize == t.control).then_some(thread)
    }
}

/// Require positive evidence on the armed UIA element, not merely a
/// missing read-only flag on an arbitrary focusable control.
pub(super) fn clipboard_access(target: &Target, canvas: bool) -> super::paste_target::Access {
    target
        .element
        .and_then(super::uia::focused_input)
        .map_or(super::paste_target::Access::Unsupported, |input| input.access(canvas))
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
        elevated: elevated(target.window) || (target.control != target.window && elevated(target.control)),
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

/// Whether a harness capture identifies a non-root field on the current target.
#[cfg(feature = "test-hooks")]
pub fn identified_field(target: Target) -> bool {
    target.element.is_some() && !super::uia::focused_is_root(target.control) && capture() == Some(target)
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
        decide(armed, current, |_| probe)
    }

    #[test]
    fn the_same_live_target_gets_the_text() {
        let a = target(1, 2);
        assert_eq!(classic(Some(a), Some(a), FINE), Decision::Insert(a));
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
        assert_eq!(classic(Some(unknown), Some(unknown), FINE), Decision::Insert(unknown));
        let reused = Target { pid: 6, ..a };
        assert_eq!(classic(Some(a), Some(reused), FINE), Decision::TargetChanged, "a reused handle");
        let pinned = Target { element: None, pinned: true, ..a };
        assert_eq!(classic(Some(pinned), Some(pinned), FINE), Decision::Insert(pinned));
    }

    #[test]
    fn read_only_and_elevated_targets_get_nothing() {
        let a = target(1, 2);
        for (probe, expected) in [
            (Probe { read_only: true, ..FINE }, Decision::ReadOnly),
            (Probe { elevated: true, ..FINE }, Decision::Elevated),
            (Probe { read_only: true, ..WEB }, Decision::ReadOnly),
            (Probe { elevated: true, ..WEB }, Decision::Elevated),
        ] {
            assert_eq!(classic(Some(a), Some(a), probe), expected);
        }
    }

    #[test]
    fn a_field_without_a_bound_write_is_unsupported() {
        let a = target(1, 2);
        assert_eq!(classic(Some(a), Some(a), WEB), Decision::Unsupported);
        assert_eq!(classic(Some(a), Some(target(1, 3)), WEB), Decision::TargetChanged, "focus moved too");
        assert_eq!(classic(Some(a), None, WEB), Decision::NoTarget);
        assert_eq!(classic(Some(a), Some(a), Probe { alive: false, ..WEB }), Decision::TargetGone);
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
            armed in proptest::option::of((0isize..4, 0isize..4, 5u32..7, proptest::option::of(0u64..3))),
            current in proptest::option::of((0isize..4, 0isize..4, 5u32..7, proptest::option::of(0u64..3))),
            alive in any::<bool>(),
            bound in any::<bool>(),
            read_only in any::<bool>(),
            elevated in any::<bool>(),
        ) {
            let make = |(w, c, pid, e)| Target { element: e, pid, ..target(w, c) };
            let (armed, current) = (armed.map(make), current.map(make));
            let probe = Probe { alive, bound, read_only, elevated };
            if let Decision::Insert(t) = decide(armed, current, |_| probe) {
                prop_assert!(alive && !read_only && !elevated);
                prop_assert!(bound);
                prop_assert_eq!(Some(t), armed);
                prop_assert_eq!(Some(t), current);
            }
        }
    }
}

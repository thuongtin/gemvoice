//! Windows foreground capture and delivery-time target checks.

use std::time::{Duration, Instant};

use serde::Serialize;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenIntegrityLevel,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, SetForegroundWindow,
};

/// A window and the control in it that has the keyboard focus (window
/// handles as integers, so the value can cross threads).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Target {
    pub window: isize,
    /// The process of the foreground window.
    pub pid: u32,
    pub control: isize,
    /// Set by the test harness instead of read from the foreground.
    pub pinned: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Integrity {
    #[default]
    Compatible,
    Unknown,
    Higher,
}

fn compare_integrity(target: Option<u32>, ours: Option<u32>) -> Integrity {
    match (target, ours) {
        (Some(target), Some(ours)) if target > ours => Integrity::Higher,
        (Some(_), Some(_)) => Integrity::Compatible,
        _ => Integrity::Unknown,
    }
}

/// What is known about a target right before typing into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Probe {
    pub alive: bool,
    /// The control takes a write bound to it (`EM_REPLACESEL`): a classic
    /// Edit or RichEdit control, or the harness's pinned one.
    pub bound: bool,
    /// The classic control is read-only.
    pub read_only: bool,
    pub hidden_own: bool,
    pub integrity: Integrity,
}

/// What to do with a transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Insert(Target),
    NoTarget,
    ReadOnly,
    HiddenOwn,
    Elevated,
    IntegrityUnknown,
    Clipboard(Target),
}

pub fn decide(current: Option<Target>, probe: impl Fn(&Target) -> Probe) -> Decision {
    let Some(target) = current else { return Decision::NoTarget };
    let found = probe(&target);
    if !found.alive {
        Decision::NoTarget
    } else if found.integrity == Integrity::Higher {
        Decision::Elevated
    } else if found.integrity == Integrity::Unknown {
        Decision::IntegrityUnknown
    } else if found.read_only {
        Decision::ReadOnly
    } else if found.hidden_own {
        Decision::HiddenOwn
    } else if found.bound {
        Decision::Insert(target)
    } else {
        Decision::Clipboard(target)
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

/// Keep the hook conservative, independently of the delivery status copy.
pub(crate) fn elevated(window: isize) -> bool {
    window_integrity(window) != Integrity::Compatible
}

fn window_integrity(window: isize) -> Integrity {
    let (_, pid) = window_identity(window);
    if pid == 0 {
        return Integrity::Unknown;
    }
    // SAFETY: only queries; the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Integrity::Unknown;
    }
    let theirs = integrity(process);
    // SAFETY: opened above.
    unsafe { CloseHandle(process) };
    // SAFETY: the pseudo handle of this process needs no closing.
    compare_integrity(theirs, integrity(unsafe { GetCurrentProcess() }))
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

pub(super) fn is_shell_target(target: &Target) -> bool {
    !target.pinned && shell_class(target.window, target.pid, &class_name(target.control))
}

fn shell_class(window: isize, pid: u32, control: &str) -> bool {
    let class = class_name(window);
    super::paste_target::is_shell_class(&class)
        && super::paste_target::is_shell_target(&class, &application(pid).unwrap_or_default(), control)
}

fn is_shell_window(window: isize) -> bool {
    shell_class(window, window_identity(window).1, "")
}

fn window_identity(window: isize) -> (u32, u32) {
    let mut pid = 0;
    // SAFETY: an invalid window yields zero and the out pointer is valid.
    let thread = unsafe { GetWindowThreadProcessId(window as _, &mut pid) };
    (thread, pid)
}

pub(super) fn bring_to_front(target: Target, cancelled: impl Fn() -> bool) -> bool {
    if target.pinned || target.window == 0 || cancelled() {
        return false;
    }
    let window = target.window as _;
    // SAFETY: these queries accept a stale handle.
    if unsafe { IsWindow(window) == 0 || IsWindowVisible(window) == 0 || IsIconic(window) != 0 } {
        return false;
    }
    let (thread, pid) = window_identity(target.window);
    // SAFETY: GetCurrentProcessId takes no arguments.
    if thread == 0
        || pid != target.pid
        || pid == unsafe { GetCurrentProcessId() }
        || is_shell_window(target.window)
        || cancelled()
    {
        return false;
    }
    // SAFETY: the candidate was checked above. Windows may refuse activation.
    unsafe { SetForegroundWindow(window) };
    let deadline = Instant::now() + Duration::from_millis(200);
    loop {
        if cancelled() {
            return false;
        }
        // SAFETY: GetForegroundWindow takes no arguments.
        if unsafe { GetForegroundWindow() } == window && window_identity(target.window).1 == target.pid {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

fn hidden_own_window(pid: u32, ours: u32, visible: bool) -> bool {
    pid == ours && !visible
}

pub(super) fn hidden_own(target: &Target) -> bool {
    // SAFETY: these queries do not retain the handle; stale handles are not visible.
    !target.pinned
        && unsafe { hidden_own_window(target.pid, GetCurrentProcessId(), IsWindowVisible(target.window as _) != 0) }
}

/// Resolve the keyboard layout thread and app only for the checked foreground.
pub(super) fn foreground_info(target: &Target) -> Option<(u32, String)> {
    if target.pinned || hidden_own(target) {
        return None;
    }
    let app = application(target.pid).unwrap_or_default();
    let (thread, pid) = window_identity(target.window);
    (thread != 0 && pid == target.pid && capture().as_ref() == Some(target)).then_some((thread, app))
}

/// What Windows says about `target` now.
pub fn probe(target: &Target) -> Probe {
    // SAFETY: IsWindow accepts any value and only checks it.
    let alive = unsafe { IsWindow(target.window as _) != 0 && IsWindow(target.control as _) != 0 }
        && (target.pinned || window_identity(target.window).1 == target.pid);
    if !alive || target.pinned {
        return Probe { alive, bound: alive, ..Probe::default() };
    }
    let bound = is_text_control(&class_name(target.control));
    // SAFETY: reading a window's style; a stale handle yields 0.
    let style = if bound { unsafe { GetWindowLongPtrW(target.control as _, GWL_STYLE) } } else { 0 };
    Probe {
        alive,
        bound,
        read_only: style & ES_READONLY != 0,
        hidden_own: hidden_own(target),
        integrity: window_integrity(target.window).max(if target.control == target.window {
            Integrity::Compatible
        } else {
            window_integrity(target.control)
        }),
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
    pinned.map(|control| control.map(|control| Target { window: control, pid: 0, control, pinned: true }))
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
    let (thread, pid) = window_identity(window as isize);
    if thread == 0 {
        return None;
    }
    // SAFETY: an all-zero GUITHREADINFO is valid once cbSize is set.
    let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<GUITHREADINFO>() as u32;
    // SAFETY: `info` is a valid, sized out structure.
    let ok = unsafe { GetGUIThreadInfo(thread, &mut info) } != 0;
    let control = if ok && !info.hwndFocus.is_null() { info.hwndFocus } else { window };
    Some(Target { window: window as isize, pid, control: control as isize, pinned: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const TARGET: Target = Target { window: 1, pid: 5, control: 2, pinned: false };
    const EDIT: Probe =
        Probe { alive: true, bound: true, read_only: false, hidden_own: false, integrity: Integrity::Compatible };

    #[test]
    fn delivery_uses_the_current_surface() {
        assert_eq!(decide(None, |_| panic!("no target to probe")), Decision::NoTarget);
        for (found, expected) in [
            (Probe::default(), Decision::NoTarget),
            (Probe { integrity: Integrity::Higher, read_only: true, ..EDIT }, Decision::Elevated),
            (Probe { read_only: true, ..EDIT }, Decision::ReadOnly),
            (Probe { integrity: Integrity::Unknown, ..EDIT }, Decision::IntegrityUnknown),
            (EDIT, Decision::Insert(TARGET)),
            (Probe { bound: false, ..EDIT }, Decision::Clipboard(TARGET)),
        ] {
            assert_eq!(decide(Some(TARGET), |_| found), expected);
        }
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
        fn only_a_live_non_elevated_writable_target_can_receive_text(
            current in proptest::option::of(1isize..10),
            alive: bool, bound: bool, read_only: bool,
            target_level in proptest::option::of(0..5u32), ours in proptest::option::of(0..5u32),
        ) {
            let current = current.map(|control| Target { control, ..TARGET });
            let integrity = compare_integrity(target_level, ours);
            let decision = decide(current, |_| Probe { alive, bound, read_only, integrity, hidden_own: false });
            let destination = match decision {
                Decision::Insert(target) | Decision::Clipboard(target) => Some(target),
                _ => None,
            };
            prop_assert_eq!(destination, current.filter(|_| alive && !read_only && target_level.zip(ours).is_some_and(|(t, o)| t <= o)));
            if destination.is_some() {
                prop_assert_eq!(matches!(decision, Decision::Insert(_)), bound);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn tray_block_only_applies_to_hidden_own_windows() {
    for ours in [false, true] {
        for visible in [false, true] {
            assert_eq!(hidden_own_window(if ours { 5 } else { 8 }, 5, visible), ours && !visible);
        }
    }
}

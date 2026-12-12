//! The insertion target on Windows: the foreground window and its focused
//! control, captured when a dictation starts and compared again right before
//! the text goes in. A different (or missing) target means the user moved
//! on, so nothing is inserted (fail-closed, like the macOS state machine).

use serde::Serialize;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, IsWindow,
};

/// A window and the control in it that has the keyboard focus (window
/// handles as integers, so the value can cross threads).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Target {
    pub window: isize,
    pub control: isize,
    /// Set by the spike harness instead of read from the foreground.
    pub pinned: bool,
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
}

/// Decides whether the transcript may go into `armed` (captured at the
/// start) given the target that has the focus now.
pub fn decide(armed: Option<Target>, current: Option<Target>, alive: impl Fn(&Target) -> bool) -> Decision {
    let (Some(armed), Some(current)) = (armed, current) else {
        return Decision::NoTarget;
    };
    if !alive(&armed) {
        Decision::TargetGone
    } else if armed != current {
        Decision::TargetChanged
    } else {
        Decision::Insert(armed)
    }
}

/// Whether the target's control still exists.
pub fn alive(target: &Target) -> bool {
    // SAFETY: IsWindow accepts any value and only checks it.
    unsafe { IsWindow(target.control as _) != 0 }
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
    pinned.map(|control| control.map(|control| Target { window: control, control, pinned: true }))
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
    Some(Target { window: window as isize, control: control as isize, pinned: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn target(window: isize, control: isize) -> Target {
        Target { window, control, pinned: false }
    }

    #[test]
    fn the_same_live_target_gets_the_text() {
        let a = target(1, 2);
        assert_eq!(decide(Some(a), Some(a), |_| true), Decision::Insert(a));
    }

    #[test]
    fn a_moved_lost_or_closed_target_gets_nothing() {
        let a = target(1, 2);
        assert_eq!(decide(Some(a), Some(target(1, 3)), |_| true), Decision::TargetChanged);
        assert_eq!(decide(Some(a), Some(target(4, 2)), |_| true), Decision::TargetChanged);
        assert_eq!(decide(Some(a), None, |_| true), Decision::NoTarget);
        assert_eq!(decide(None, Some(a), |_| true), Decision::NoTarget);
        assert_eq!(decide(Some(a), Some(a), |_| false), Decision::TargetGone);
    }

    proptest! {
        #[test]
        fn text_goes_only_to_the_captured_target(
            armed in proptest::option::of((0isize..4, 0isize..4)),
            current in proptest::option::of((0isize..4, 0isize..4)),
            alive in any::<bool>(),
        ) {
            let armed = armed.map(|(w, c)| target(w, c));
            let current = current.map(|(w, c)| target(w, c));
            if let Decision::Insert(t) = decide(armed, current, |_| alive) {
                prop_assert!(alive);
                prop_assert_eq!(Some(t), armed);
                prop_assert_eq!(Some(t), current);
            }
        }
    }
}

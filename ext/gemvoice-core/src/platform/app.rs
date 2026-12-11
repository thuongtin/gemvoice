//! The app's presence on screen: its Dock icon, and whether it was opened
//! as a login item.

use std::ffi::CStr;
use std::time::{Duration, SystemTime};

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

/// How soon after the user logs in a start still counts as the login item.
/// macOS opens login items within seconds; a slow disk can take longer.
const LOGIN_WINDOW: Duration = Duration::from_secs(120);

/// Whether a start at `now` follows a login at `login` closely enough to be
/// the login item. A clock that went backwards is not a login launch.
pub fn soon_after_login(login: SystemTime, now: SystemTime) -> bool {
    now.duration_since(login).is_ok_and(|since| since <= LOGIN_WINDOW)
}

/// When the current user's console session began, as `who` reports it: the
/// newest `console` login record of this user in the utmpx database.
///
/// The launch Apple event (`keyAELaunchedAsLogInItem`) would say this
/// directly, but it is only current while AppKit finishes launching, before
/// the UI or this module first runs.
pub fn console_login_time() -> Option<SystemTime> {
    // SAFETY: getlogin returns null or a NUL-terminated static string.
    let me = unsafe { libc::getlogin() };
    let me = (!me.is_null()).then(|| unsafe { CStr::from_ptr(me) }.to_bytes().to_vec());
    let mut newest: Option<SystemTime> = None;
    // SAFETY: the utmpx iteration functions are called on one thread, once,
    // and every record is read before the next call replaces it.
    unsafe {
        libc::setutxent();
        loop {
            let record = libc::getutxent();
            if record.is_null() {
                break;
            }
            let record = &*record;
            if record.ut_type != libc::USER_PROCESS {
                continue;
            }
            let line = CStr::from_ptr(record.ut_line.as_ptr()).to_bytes();
            let user = CStr::from_ptr(record.ut_user.as_ptr()).to_bytes();
            if line != b"console" || me.as_deref().is_some_and(|me| me != user) {
                continue;
            }
            let Ok(secs) = u64::try_from(record.ut_tv.tv_sec) else {
                continue;
            };
            let at = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
            newest = Some(newest.map_or(at, |seen| seen.max(at)));
        }
        libc::endutxent();
    }
    newest
}

/// Shows or hides the Dock icon (and the Command-Tab entry): hidden while
/// the app lives only in the menu bar. Showing it brings the app forward,
/// so the window opened with it is not left behind other apps. AppKit
/// allows this on the main thread only; elsewhere it does nothing.
pub fn set_dock_icon_visible(visible: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let policy =
        if visible { NSApplicationActivationPolicy::Regular } else { NSApplicationActivationPolicy::Accessory };
    if app.activationPolicy() == policy {
        return;
    }
    app.setActivationPolicy(policy);
    if visible {
        #[allow(deprecated)] // `activate` needs macOS 14; this works on all.
        app.activateIgnoringOtherApps(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_right_after_login_is_the_login_item() {
        let login = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(soon_after_login(login, login));
        assert!(soon_after_login(login, login + Duration::from_secs(30)));
        assert!(soon_after_login(login, login + LOGIN_WINDOW));
    }

    #[test]
    fn a_later_start_or_a_clock_going_back_is_not() {
        let login = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(!soon_after_login(login, login + LOGIN_WINDOW + Duration::from_secs(1)));
        assert!(!soon_after_login(login, login - Duration::from_secs(5)));
    }

    #[test]
    fn this_session_has_a_console_login_in_the_past() {
        // Test machines run inside a logged-in console session; a headless
        // runner has none, which is reported as None rather than a guess.
        if let Some(at) = console_login_time() {
            assert!(at <= SystemTime::now());
        }
    }
}

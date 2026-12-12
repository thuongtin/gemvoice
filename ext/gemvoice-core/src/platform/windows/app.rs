//! The app's presence on screen. Windows has no Dock policy and no login
//! launch detection in this spike.

use std::time::{Duration, SystemTime};

/// How soon after the user logs in a start still counts as the login item.
const LOGIN_WINDOW: Duration = Duration::from_secs(120);

/// Whether a start at `now` follows a login at `login` closely enough to be
/// the login item. A clock that went backwards is not a login launch.
pub fn soon_after_login(login: SystemTime, now: SystemTime) -> bool {
    now.duration_since(login).is_ok_and(|since| since <= LOGIN_WINDOW)
}

/// Not read on Windows yet: a login launch is never assumed.
pub fn console_login_time() -> Option<SystemTime> {
    None
}

/// Windows shows a taskbar button per window; nothing to switch.
pub fn set_dock_icon_visible(_visible: bool) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_login_launch_is_assumed() {
        assert!(console_login_time().is_none());
        let login = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        assert!(soon_after_login(login, login + Duration::from_secs(30)));
        assert!(!soon_after_login(login, login + LOGIN_WINDOW + Duration::from_secs(1)));
    }
}

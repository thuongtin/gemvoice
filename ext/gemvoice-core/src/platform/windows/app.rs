//! The app's presence on screen. Windows has no Dock policy and no login
//! launch detection (`--login` says it); the HUD window is marked
//! `NonRudeHWND` so the shell never takes the topmost pill for a full-screen
//! app (Hex does the same).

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

/// Sets the `NonRudeHWND` property on this process's top-level windows
/// titled `title`. How many were marked.
pub fn mark_non_rude(title: &str) -> usize {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId, SetPropW,
    };
    struct Search {
        title: Vec<u16>,
        pid: u32,
        marked: usize,
    }
    unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> i32 {
        // SAFETY: `data` is the `Search` passed to EnumWindows below, alive for the call.
        let search = unsafe { &mut *(data as *mut Search) };
        let mut pid = 0u32;
        let mut buffer = [0u16; 64];
        // SAFETY: plain queries with valid out pointers and sizes.
        let len = unsafe {
            GetWindowThreadProcessId(window, &mut pid);
            GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32)
        };
        let name: Vec<u16> = "NonRudeHWND".encode_utf16().chain(Some(0)).collect();
        if pid == search.pid && buffer[..usize::try_from(len).unwrap_or(0)] == search.title[..] {
            // SAFETY: a window of this process; the property is a flag, not a pointer.
            if unsafe { SetPropW(window, name.as_ptr(), 1 as _) } != 0 {
                search.marked += 1;
            }
        }
        1
    }
    // SAFETY: no arguments.
    let pid = unsafe { GetCurrentProcessId() };
    let mut search = Search { title: title.encode_utf16().collect(), pid, marked: 0 };
    // SAFETY: the callback only uses `search` during the call.
    unsafe { EnumWindows(Some(visit), &mut search as *mut Search as LPARAM) };
    crate::debug_log::event("hud.non_rude", serde_json::json!({ "marked": search.marked }));
    search.marked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_no_window_has_marks_nothing() {
        assert_eq!(mark_non_rude("GemVoice test window that does not exist"), 0);
    }

    #[test]
    fn no_login_launch_is_assumed() {
        assert!(console_login_time().is_none());
        let login = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        assert!(soon_after_login(login, login + Duration::from_secs(30)));
        assert!(!soon_after_login(login, login + LOGIN_WINDOW + Duration::from_secs(1)));
    }
}

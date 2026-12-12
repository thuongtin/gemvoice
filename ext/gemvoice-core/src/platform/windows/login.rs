//! Launch at login on Windows: a value named `GemVoice` under the current
//! user's `Run` key, written only when the user turns the switch on and
//! deleted when it is turned off. Windows starts the app with `--login`, so
//! it opens in the tray without a window. Only the installed `GemVoice.exe`
//! registers itself: a development host would start the wrong program.
//!
//! The user can turn the entry off in Task Manager or Settings > Apps >
//! Startup without deleting it: Windows records that under
//! `Explorer\StartupApproved\Run` and skips the entry. GemVoice reads that
//! record (never writes it), reports the entry as off and says where to turn
//! it back on.

use super::registry;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "GemVoice";
const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// The argument a login start carries.
pub const LOGIN_ARG: &str = "--login";

/// The `Run` command for `exe`.
pub fn command_for(exe: &str) -> String {
    format!("\"{exe}\" {LOGIN_ARG}")
}

/// Whether a `Run` command starts `exe` (paths compare without case).
pub fn starts(command: &str, exe: &str) -> bool {
    let program = command.trim().strip_prefix('"').and_then(|rest| rest.split_once('"')).map(|(p, _)| p);
    program.is_some_and(|p| p.eq_ignore_ascii_case(exe))
}

/// Whether this program is the packaged app (not a development host).
pub fn is_app(exe: &std::path::Path) -> bool {
    exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("GemVoice.exe"))
}

fn current_exe() -> Option<String> {
    std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned())
}

/// Whether a `StartupApproved` record lets the entry run: none (never
/// touched) or an even first byte (2, 6) is on; an odd one (3, 7) is off.
pub fn approved(record: Option<&[u8]>) -> bool {
    record.and_then(|r| r.first()).is_none_or(|first| first % 2 == 0)
}

/// Whether the `Run` entry for this copy exists.
fn registered() -> bool {
    let (Some(exe), Some(command)) = (current_exe(), registry::read(registry::Hive::CurrentUser, RUN_KEY, VALUE))
    else {
        return false;
    };
    starts(&command, &exe)
}

fn approved_now() -> bool {
    approved(registry::read_binary(registry::Hive::CurrentUser, APPROVED_KEY, VALUE).as_deref())
}

/// Whether Windows starts this copy of the app at login: registered and
/// not turned off in Startup apps.
pub fn enabled() -> bool {
    registered() && approved_now()
}

/// Whether the entry is registered but turned off in Startup apps.
pub fn blocked() -> bool {
    registered() && !approved_now()
}

/// Registers or removes the `Run` value.
pub fn set_enabled(enable: bool) -> Result<(), String> {
    if !enable {
        return registry::delete_user(RUN_KEY, VALUE);
    }
    let exe = std::env::current_exe().map_err(|e| format!("Could not find GemVoice.exe: {e}"))?;
    if !is_app(&exe) {
        return Err("Launch at login works from the installed GemVoice app".into());
    }
    registry::write_user(RUN_KEY, VALUE, &command_for(&exe.to_string_lossy()))
}

/// Removes the `Run` value only when it starts `exe` (an uninstall of this
/// copy); a value another copy registered stays. Whether one was removed.
pub fn forget_copy(exe: &str) -> Result<bool, String> {
    let ours = registry::read(registry::Hive::CurrentUser, RUN_KEY, VALUE).is_some_and(|c| starts(&c, exe));
    if ours {
        registry::delete_user(RUN_KEY, VALUE)?;
    }
    Ok(ours)
}

/// Whether this process was started by the `Run` entry.
pub fn started_at_login() -> bool {
    std::env::args().skip(1).any(|a| a == LOGIN_ARG)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_run_command_names_this_exe_and_the_login_flag() {
        let exe = r"C:\Users\A B\AppData\Local\Programs\GemVoice\GemVoice.exe";
        let command = command_for(exe);
        assert_eq!(command, format!("\"{exe}\" --login"));
        assert!(starts(&command, exe));
        assert!(starts(&command, &exe.to_uppercase()));
        assert!(!starts(&command, r"C:\Other\GemVoice.exe"));
        assert!(!starts("GemVoice.exe --login", exe), "an unquoted path is not ours");
    }

    #[test]
    fn startup_apps_records_turn_the_entry_off_with_an_odd_first_byte() {
        assert!(approved(None), "never touched in Startup apps");
        assert!(approved(Some(&[])));
        assert!(approved(Some(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])));
        assert!(approved(Some(&[6, 0, 0, 0])));
        assert!(!approved(Some(&[3, 0, 0, 0, 0x10, 0x20, 0, 0, 0, 0, 0, 0])));
        assert!(!approved(Some(&[7])));
    }

    #[test]
    fn only_the_packaged_exe_registers() {
        assert!(is_app(std::path::Path::new(r"C:\x\GemVoice.exe")));
        assert!(!is_app(std::path::Path::new(r"C:\x\nsh.exe")));
    }
}

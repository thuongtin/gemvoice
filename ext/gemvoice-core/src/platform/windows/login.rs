//! Launch at login on Windows: a value named `GemVoice` under the current
//! user's `Run` key, written only when the user turns the switch on and
//! deleted when it is turned off. Windows starts the app with `--login`, so
//! it opens in the tray without a window. Only the installed `GemVoice.exe`
//! registers itself: a development host would start the wrong program.

use super::registry;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "GemVoice";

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

/// Whether Windows starts this copy of the app at login.
pub fn enabled() -> bool {
    let (Some(exe), Some(command)) = (current_exe(), registry::read(registry::Hive::CurrentUser, RUN_KEY, VALUE))
    else {
        return false;
    };
    starts(&command, &exe)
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
    fn only_the_packaged_exe_registers() {
        assert!(is_app(std::path::Path::new(r"C:\x\GemVoice.exe")));
        assert!(!is_app(std::path::Path::new(r"C:\x\nsh.exe")));
    }
}

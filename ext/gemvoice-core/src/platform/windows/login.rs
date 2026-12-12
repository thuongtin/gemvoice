//! Launch at login is not ported to Windows in this spike (a packaged app
//! would use a Startup task); the error is reported, not hidden.

/// Whether the app is registered to start at login: never, here.
pub fn enabled() -> bool {
    false
}

/// Registering is not available in the Windows spike.
pub fn set_enabled(_enable: bool) -> Result<(), String> {
    Err("Launch at login is not available on Windows yet".into())
}

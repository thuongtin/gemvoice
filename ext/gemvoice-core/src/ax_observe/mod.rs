//! The OS layer never publishes a field value to the UI, logs or storage.
mod context;
mod diff;
#[cfg(target_os = "macos")]
mod macos;
mod watch;
#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

pub use diff::Correction;
use std::time::Instant;
pub(crate) use watch::Generation;
use watch::{MAX_VALUE_CHARS, Step, TICK, WINDOW, Watch};

#[cfg(any(target_os = "macos", test))]
fn plain_role(role: Option<&str>, subrole: Option<&str>) -> bool {
    matches!(role, Some("AXTextField" | "AXTextArea" | "AXComboBox"))
        && subrole.is_some_and(|s| !s.is_empty() && !s.to_ascii_lowercase().contains("secure"))
}

#[cfg(any(windows, test))]
fn plain_password(password: Option<bool>) -> bool {
    password == Some(false)
}

#[derive(Default)]
pub(crate) struct Context {
    pub app: Option<String>,
    pub field: Option<String>,
}

pub(crate) fn read(enabled: bool, active: impl Fn() -> bool, app_ready: impl FnOnce(String)) -> Context {
    if cfg!(test) || !active() {
        return Context::default();
    }
    let Some((pid, id)) = os::front() else { return Context::default() };
    if pid == std::process::id() {
        return Context::default();
    }
    let app = crate::app_context::valid_target(&id);
    if let Some(id) = &app {
        app_ready(id.clone());
    }
    let field = if enabled && active() { os::context(pid, &active) } else { None };
    Context { app, field: field.filter(|value| !sensitive(value)) }
}

// Also discard obvious pasted credentials in otherwise ordinary input fields.
fn sensitive(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    crate::gemini::redact_secrets(value) != value
        || [
            "authorization:",
            "bearer ",
            "api_key",
            "api-key",
            "password:",
            "password=",
            "-----begin private key",
            "access_token=",
            "ghp_",
            "github_pat_",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
}

pub(crate) fn paste_pid() -> Option<u32> {
    if cfg!(test) {
        return None;
    }
    os::front().map(|f| f.0).filter(|&pid| pid != std::process::id())
}

pub(crate) fn observe(
    pid: u32,
    inserted: &str,
    started: Instant,
    active: impl Fn() -> bool,
    terms: impl FnOnce() -> Vec<String>,
) -> Option<Correction> {
    if !active() || inserted.trim().is_empty() || inserted.chars().nth(MAX_VALUE_CHARS).is_some() {
        return None;
    }
    let target = os::Target::bind(pid)?;
    let mut state = Watch::default();
    while active() && started.elapsed() < WINDOW {
        let sample = target.sample();
        if !active() || started.elapsed() >= WINDOW {
            break;
        }
        match state.tick(sample, inserted) {
            Step::End => break,
            Step::Pending => std::thread::park_timeout(TICK.min(WINDOW.saturating_sub(started.elapsed()))),
            Step::Settled(a, b) => return diff::detect_correction(&a, &b, inserted, &terms()),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exclude_credential_markers_in_normal_fields() {
        for s in ["Authorization: Bearer example", "PASSWORD=example", "?key=example"] {
            assert!(sensitive(s));
        }
        assert!(!sensitive("Write a better password dialog"));
    }
    #[test]
    fn password_and_missing_metadata_fail_closed() {
        for pair in [
            (None, Some("AXUnknown")),
            (Some("AXTextField"), None),
            (Some("AXSecureTextField"), Some("AXUnknown")),
            (Some("AXTextField"), Some("AXSecureTextField")),
        ] {
            assert!(!plain_role(pair.0, pair.1));
        }
        assert!(plain_role(Some("AXTextField"), Some("AXUnknown")));
        assert!(!plain_password(None) && !plain_password(Some(true)) && plain_password(Some(false)));
    }
}

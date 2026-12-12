//! Windows has no Accessibility or Input Monitoring grants: a low-level
//! keyboard hook and `SendInput` need no permission (UIPI still keeps input
//! out of elevated windows). The microphone has a privacy switch in
//! Settings that cpal reports as a failed open; it is shown as unknown.

use serde::Serialize;

/// State of one permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Granted,
    Denied,
    NotDetermined,
}

/// The same three entries as on macOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Permissions {
    pub microphone: Access,
    pub accessibility: Access,
    pub input_monitoring: Access,
}

/// Which Settings page to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Microphone,
    Accessibility,
    InputMonitoring,
}

impl Pane {
    pub fn parse(text: &str) -> Option<Pane> {
        match text {
            "microphone" => Some(Pane::Microphone),
            "accessibility" => Some(Pane::Accessibility),
            "input_monitoring" => Some(Pane::InputMonitoring),
            _ => None,
        }
    }

    /// The `ms-settings:` page; only the microphone has one.
    pub fn url(self) -> Option<&'static str> {
        match self {
            Pane::Microphone => Some("ms-settings:privacy-microphone"),
            Pane::Accessibility | Pane::InputMonitoring => None,
        }
    }
}

/// Current state: keys and input need no grant on Windows.
pub fn check() -> Permissions {
    Permissions { microphone: Access::NotDetermined, accessibility: Access::Granted, input_monitoring: Access::Granted }
}

/// Nothing to request on Windows.
pub fn request_input_monitoring() -> bool {
    true
}

/// Windows asks on first capture; nothing to request ahead of it.
pub fn request_microphone() {}

/// Opens the Settings page of `pane`, when it has one.
pub fn open(pane: Pane) -> std::io::Result<()> {
    let Some(url) = pane.url() else {
        return Ok(());
    };
    std::process::Command::new("explorer.exe").arg(url).spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_microphone_has_a_settings_page() {
        assert_eq!(Pane::parse("microphone").and_then(Pane::url), Some("ms-settings:privacy-microphone"));
        assert_eq!(Pane::parse("accessibility").and_then(Pane::url), None);
        assert_eq!(Pane::parse("nope"), None);
    }
}

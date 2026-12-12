//! Windows has no Accessibility or Input Monitoring grants: a low-level
//! keyboard hook and `SendInput` need no permission (UIPI still keeps input
//! out of elevated windows, which the insertion checks). The microphone has
//! three privacy switches in Settings (the device, the user's apps, desktop
//! apps); they are read from the registry, read only.

use serde::Serialize;

use super::registry::{self, Hive};

const CONSENT: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
const CONSENT_DESKTOP: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged";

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
    /// Settings > Apps > Startup (not a permission, but the same kind of switch).
    StartupApps,
}

impl Pane {
    pub fn parse(text: &str) -> Option<Pane> {
        match text {
            "microphone" => Some(Pane::Microphone),
            "accessibility" => Some(Pane::Accessibility),
            "input_monitoring" => Some(Pane::InputMonitoring),
            "startup_apps" => Some(Pane::StartupApps),
            _ => None,
        }
    }

    /// The `ms-settings:` page; only the microphone has one.
    pub fn url(self) -> Option<&'static str> {
        match self {
            Pane::Microphone => Some("ms-settings:privacy-microphone"),
            Pane::StartupApps => Some("ms-settings:startupapps"),
            Pane::Accessibility | Pane::InputMonitoring => None,
        }
    }
}

/// The microphone switches combined: any "Deny" blocks GemVoice; an
/// explicit "Allow" for the user counts as granted.
pub fn microphone_access(device: Option<&str>, user: Option<&str>, desktop: Option<&str>) -> Access {
    let denied = |v: Option<&str>| v.is_some_and(|v| v.eq_ignore_ascii_case("Deny"));
    if denied(device) || denied(user) || denied(desktop) {
        Access::Denied
    } else if user.is_some_and(|v| v.eq_ignore_ascii_case("Allow")) {
        Access::Granted
    } else {
        Access::NotDetermined
    }
}

/// Current state: keys and input need no grant on Windows.
pub fn check() -> Permissions {
    let microphone = microphone_access(
        registry::read(Hive::LocalMachine, CONSENT, "Value").as_deref(),
        registry::read(Hive::CurrentUser, CONSENT, "Value").as_deref(),
        registry::read(Hive::CurrentUser, CONSENT_DESKTOP, "Value").as_deref(),
    );
    Permissions { microphone, accessibility: Access::Granted, input_monitoring: Access::Granted }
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
    fn any_microphone_switch_off_denies() {
        assert_eq!(microphone_access(Some("Allow"), Some("Allow"), Some("Allow")), Access::Granted);
        assert_eq!(microphone_access(Some("Deny"), Some("Allow"), None), Access::Denied);
        assert_eq!(microphone_access(None, Some("Allow"), Some("Deny")), Access::Denied);
        assert_eq!(microphone_access(None, Some("Deny"), None), Access::Denied);
        assert_eq!(microphone_access(None, None, None), Access::NotDetermined);
        assert_eq!(microphone_access(Some("Allow"), None, None), Access::NotDetermined);
    }

    #[test]
    fn only_the_microphone_has_a_settings_page() {
        assert_eq!(Pane::parse("microphone").and_then(Pane::url), Some("ms-settings:privacy-microphone"));
        assert_eq!(Pane::parse("accessibility").and_then(Pane::url), None);
        assert_eq!(Pane::parse("startup_apps").and_then(Pane::url), Some("ms-settings:startupapps"));
        assert_eq!(Pane::parse("nope"), None);
    }
}

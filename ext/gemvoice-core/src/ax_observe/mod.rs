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

// The default UIA getter alone maps a missing property to false. Require
// independent, explicit evidence from the non-defaulted VARIANT as well.
#[cfg(any(windows, test))]
fn password_metadata_allows(current: Option<bool>, explicit: Option<i16>) -> bool {
    plain_password(current) && explicit == Some(0)
}

#[cfg(any(windows, test))]
fn sensitive_label(label: &str) -> bool {
    let compact: String = label.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    ["password", "passcode", "secret", "token", "mậtkhẩu", "matkhau", "passphrase", "passwd", "securetext"]
        .iter()
        .any(|word| compact.contains(word))
        || has_auth_token(label)
}

// Keep separators and identifier boundaries for short markers: "Shipping"
// and "Hot path" are ordinary labels, but "loginPin" and "OTPField" are not.
#[cfg(any(windows, test))]
fn has_auth_token(label: &str) -> bool {
    fn is_marker(s: &str) -> bool {
        ["pin", "otp", "pincode", "otpcode", "pininput", "otpinput", "pinfield", "otpfield"]
            .iter()
            .any(|marker| s.eq_ignore_ascii_case(marker))
    }

    let mut initials = [0; 3];
    for word in label.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()) {
        if word.len() == 1 {
            // Also recognize spelled-out abbreviations like P.I.N.
            initials.rotate_left(1);
            initials[2] = word.as_bytes()[0].to_ascii_lowercase();
            if &initials == b"pin" || &initials == b"otp" {
                return true;
            }
            continue;
        }
        initials = [0; 3];
        if is_marker(word) {
            return true;
        }
        let mut start = 0;
        let mut prev = ' ';
        let mut chars = word.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if i > 0
                && c.is_uppercase()
                && (prev.is_lowercase() || chars.peek().is_some_and(|(_, next)| next.is_lowercase()))
            {
                if is_marker(&word[start..i]) {
                    return true;
                }
                start = i;
            }
            prev = c;
        }
        if start != 0 && is_marker(&word[start..]) {
            return true;
        }
    }
    false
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
    fn missing_password_property_is_not_an_explicit_false() {
        for current in [None, Some(true), Some(false)] {
            for explicit in [None, Some(-1), Some(1), Some(0)] {
                assert_eq!(password_metadata_allows(current, explicit), current == Some(false) && explicit == Some(0));
            }
        }
    }

    #[test]
    fn reject_sensitive_control_labels() {
        for text in [
            "AccountPassword",
            "Pass-code",
            "secret input",
            "Enter PIN",
            "OTPCode",
            "access_token",
            "MẬT KHẨU",
            "Ma\u{323}\u{302}t kha\u{302}\u{309}u",
        ] {
            assert!(sensitive_label(text));
        }
        assert!(!sensitive_label("Message editor"));
    }

    #[test]
    fn ordinary_labels_do_not_match_embedded_pin_or_otp() {
        for label in ["Shipping address", "Typing notes", "Opinion", "shippingAddress", "Hotpot", "Hot path", "Tap in"]
        {
            assert!(!sensitive_label(label), "{label}");
        }
    }

    #[test]
    fn sensitive_labels_include_pin_and_otp_tokens_and_compounds() {
        for label in [
            "Enter PIN",
            "PINCode",
            "pin_code",
            "pincode",
            "OTP",
            "otpcode",
            "Mật khẩu",
            "loginPinInput",
            "confirmOTPField",
            "pinEntry",
            "OTP2",
            "P.I.N.",
            "O-T-P",
        ] {
            assert!(sensitive_label(label), "{label}");
        }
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

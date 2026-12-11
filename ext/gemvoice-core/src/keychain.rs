//! The Gemini API key: macOS Keychain first, then the `GEMINI_API_KEY`
//! environment variable. The key is never logged; the UI only sees a mask.

pub const SERVICE: &str = "com.thuongtin.gemvoice";
pub const ACCOUNT: &str = "GEMINI_API_KEY";
pub const ENV_VAR: &str = "GEMINI_API_KEY";

/// Where the key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Keychain,
    Environment,
}

impl KeySource {
    pub fn as_str(self) -> &'static str {
        match self {
            KeySource::Keychain => "keychain",
            KeySource::Environment => "environment",
        }
    }
}

/// A resolved key. `Debug` never prints the secret.
#[derive(Clone)]
pub struct ApiKey {
    pub secret: String,
    pub source: KeySource,
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiKey").field("secret", &mask(&self.secret)).field("source", &self.source).finish()
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum KeyError {
    #[error("the API key is empty")]
    Empty,
    #[error("the API key contains spaces or control characters")]
    BadCharacters,
    #[error("the API key is too short")]
    TooShort,
    #[error("Keychain error: {0}")]
    Keychain(String),
}

/// Trims and checks a key typed by the user.
pub fn validate(raw: &str) -> Result<String, KeyError> {
    let key = raw.trim();
    if key.is_empty() {
        return Err(KeyError::Empty);
    }
    if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(KeyError::BadCharacters);
    }
    if key.chars().count() < 20 {
        return Err(KeyError::TooShort);
    }
    Ok(key.to_owned())
}

/// `••••••••abcd`: only the last four characters, and only for long keys.
pub fn mask(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() < 12 {
        return "•".repeat(8);
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{}{tail}", "•".repeat(8))
}

/// The key from the environment, if set and non-empty.
pub fn from_env() -> Option<ApiKey> {
    std::env::var(ENV_VAR)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .map(|secret| ApiKey { secret, source: KeySource::Environment })
}

#[cfg(target_os = "macos")]
mod store {
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    use super::{ACCOUNT, KeyError, SERVICE};

    // errSecItemNotFound
    const NOT_FOUND: i32 = -25300;

    pub fn read() -> Result<Option<String>, KeyError> {
        match get_generic_password(SERVICE, ACCOUNT) {
            Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| KeyError::Keychain("not UTF-8".into())),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(KeyError::Keychain(format!("status {}", e.code()))),
        }
    }

    pub fn write(secret: &str) -> Result<(), KeyError> {
        set_generic_password(SERVICE, ACCOUNT, secret.as_bytes())
            .map_err(|e| KeyError::Keychain(format!("status {}", e.code())))
    }

    pub fn delete() -> Result<(), KeyError> {
        match delete_generic_password(SERVICE, ACCOUNT) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == NOT_FOUND => Ok(()),
            Err(e) => Err(KeyError::Keychain(format!("status {}", e.code()))),
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod store {
    use super::KeyError;

    pub fn read() -> Result<Option<String>, KeyError> {
        Ok(None)
    }

    pub fn write(_secret: &str) -> Result<(), KeyError> {
        Err(KeyError::Keychain("unsupported platform".into()))
    }

    pub fn delete() -> Result<(), KeyError> {
        Ok(())
    }
}

/// The Keychain item only.
pub fn from_keychain() -> Result<Option<ApiKey>, KeyError> {
    Ok(store::read()?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|secret| ApiKey { secret, source: KeySource::Keychain }))
}

/// Keychain first, then the environment. Keychain errors fall through to
/// the environment so a locked keychain does not block the CLI.
pub fn resolve() -> Option<ApiKey> {
    from_keychain().ok().flatten().or_else(from_env)
}

/// Validates and stores a key in the Keychain.
pub fn save(raw: &str) -> Result<String, KeyError> {
    let key = validate(raw)?;
    store::write(&key)?;
    Ok(mask(&key))
}

/// Removes the Keychain item (the environment is left alone).
pub fn clear() -> Result<(), KeyError> {
    store::delete()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn validation() {
        assert_eq!(validate("  "), Err(KeyError::Empty));
        assert_eq!(validate("abc def ghi jkl mno pqr"), Err(KeyError::BadCharacters));
        assert_eq!(validate("short"), Err(KeyError::TooShort));
        assert_eq!(validate(" AIzaSyEXAMPLEexample0123456 ").unwrap(), "AIzaSyEXAMPLEexample0123456");
    }

    #[test]
    fn debug_hides_secret() {
        let key = ApiKey { secret: "AIzaSyEXAMPLEexample0123456".into(), source: KeySource::Environment };
        let shown = format!("{key:?}");
        assert!(!shown.contains("EXAMPLE"));
        assert!(shown.contains("3456"));
    }

    proptest! {
        #[test]
        fn mask_reveals_at_most_four(key in "[A-Za-z0-9_-]{0,60}") {
            let masked = mask(&key);
            let visible: String = masked.chars().filter(|c| *c != '•').collect();
            prop_assert!(visible.chars().count() <= 4);
            prop_assert!(key.ends_with(&visible));
        }
    }
}

//! The Gemini API key: the macOS Keychain (the Windows Credential Manager
//! on Windows) first, then the `GEMINI_API_KEY` environment variable. The
//! key is never logged; the UI only sees a mask.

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
    #[cfg_attr(not(windows), error("Keychain error: {0}"))]
    #[cfg_attr(windows, error("Credential Manager error: {0}"))]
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

#[cfg(windows)]
#[path = "keychain_windows.rs"]
mod store;

#[cfg(not(any(target_os = "macos", windows)))]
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

/// Where a key is kept: the macOS Keychain or the Windows Credential
/// Manager ([`SystemStore`]); tests use a store in memory.
pub trait SecretStore {
    fn read(&self) -> Result<Option<String>, KeyError>;
    fn write(&self, secret: &str) -> Result<(), KeyError>;
    fn delete(&self) -> Result<(), KeyError>;
}

/// The platform's own secret store.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemStore;

impl SecretStore for SystemStore {
    fn read(&self) -> Result<Option<String>, KeyError> {
        store::read()
    }

    fn write(&self, secret: &str) -> Result<(), KeyError> {
        store::write(secret)
    }

    fn delete(&self) -> Result<(), KeyError> {
        store::delete()
    }
}

/// The stored key only (Keychain or Credential Manager).
pub fn from_keychain() -> Result<Option<ApiKey>, KeyError> {
    from_store(&SystemStore)
}

/// The key `store` holds, trimmed; `None` when absent or blank.
pub fn from_store(store: &impl SecretStore) -> Result<Option<ApiKey>, KeyError> {
    Ok(store
        .read()?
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
    save_in(&SystemStore, raw)
}

/// Validates `raw` and keeps it in `store`; returns it masked.
pub fn save_in(store: &impl SecretStore, raw: &str) -> Result<String, KeyError> {
    let key = validate(raw)?;
    store.write(&key)?;
    Ok(mask(&key))
}

/// Removes the Keychain item (the environment is left alone).
pub fn clear() -> Result<(), KeyError> {
    SystemStore.delete()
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

    /// A store in memory that can be made to fail.
    #[derive(Default)]
    struct Memory {
        value: std::cell::RefCell<Option<String>>,
        broken: bool,
    }

    impl SecretStore for Memory {
        fn read(&self) -> Result<Option<String>, KeyError> {
            if self.broken { Err(KeyError::Keychain("locked".into())) } else { Ok(self.value.borrow().clone()) }
        }

        fn write(&self, secret: &str) -> Result<(), KeyError> {
            if self.broken {
                return Err(KeyError::Keychain("locked".into()));
            }
            *self.value.borrow_mut() = Some(secret.to_owned());
            Ok(())
        }

        fn delete(&self) -> Result<(), KeyError> {
            *self.value.borrow_mut() = None;
            Ok(())
        }
    }

    #[test]
    fn a_saved_key_is_trimmed_masked_and_read_back() {
        let store = Memory::default();
        let masked = save_in(&store, "  AIzaSyEXAMPLEexample0123456 ").unwrap();
        assert_eq!(masked, mask("AIzaSyEXAMPLEexample0123456"));
        assert_eq!(store.value.borrow().as_deref(), Some("AIzaSyEXAMPLEexample0123456"));
        let read = from_store(&store).unwrap().unwrap();
        assert_eq!(read.secret, "AIzaSyEXAMPLEexample0123456");
        assert_eq!(read.source, KeySource::Keychain);
        store.delete().unwrap();
        assert!(from_store(&store).unwrap().is_none());
    }

    #[test]
    fn an_invalid_key_is_never_stored_and_errors_surface() {
        let store = Memory::default();
        assert_eq!(save_in(&store, "short"), Err(KeyError::TooShort));
        assert!(store.value.borrow().is_none());
        *store.value.borrow_mut() = Some("   ".into());
        assert!(from_store(&store).unwrap().is_none(), "a blank entry is no key");
        let broken = Memory { broken: true, ..Memory::default() };
        assert!(save_in(&broken, "AIzaSyEXAMPLEexample0123456").is_err());
        assert!(from_store(&broken).is_err());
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

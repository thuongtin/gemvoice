//! Paired phones and the pairing window, saved in `phones.json` (owner-only)
//! in the app's data folder. A phone's token is never stored, only its
//! SHA-256. A pairing code lives in memory: one use, [`PAIRING_TTL_MS`],
//! [`MAX_CODE_FAILURES`] wrong tries.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::code::{new_code, new_id, new_token, normalize_code, same_hash, token_hash};
use super::protocol::DEFAULT_PORT;

/// How long a pairing code is valid.
pub const PAIRING_TTL_MS: i64 = 5 * 60 * 1000;
/// Wrong codes that end the pairing window.
pub const MAX_CODE_FAILURES: u32 = 5;
/// The most phones one Mac keeps.
pub const MAX_PHONES: usize = 8;
/// A phone's name is cut to this many characters.
const MAX_NAME_CHARS: usize = 48;
/// `last_seen_ms` is written at most this often.
const SEEN_WRITE_MS: i64 = 60 * 1000;

/// A paired phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedPhone {
    pub id: String,
    pub name: String,
    pub token_sha256: String,
    pub created_ms: i64,
    #[serde(default)]
    pub last_seen_ms: i64,
}

/// `phones.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhonesFile {
    /// The listener runs only while this is on (off by default).
    pub enabled: bool,
    pub port: u16,
    pub phones: Vec<PairedPhone>,
}

impl Default for PhonesFile {
    fn default() -> Self {
        PhonesFile { enabled: false, port: DEFAULT_PORT, phones: Vec::new() }
    }
}

/// An open pairing window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pairing {
    pub code: String,
    pub expires_ms: i64,
    failures: u32,
}

/// Why a pairing was refused (the wire's error codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairError {
    /// No window is open, or it expired or was used up.
    NotStarted,
    WrongCode,
    TooManyPhones,
    /// The phone list could not be saved.
    Storage,
}

impl PairError {
    pub fn code(self) -> &'static str {
        match self {
            PairError::NotStarted => "pairing-not-started",
            PairError::WrongCode => "pairing-code-wrong",
            PairError::TooManyPhones => "too-many-phones",
            PairError::Storage => "storage",
        }
    }
}

/// A new pairing's answer: the token is shown this once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    pub id: String,
    pub token: String,
}

/// The phone list and the pairing window.
#[derive(Debug)]
pub struct Registry {
    path: Option<PathBuf>,
    file: PhonesFile,
    pairing: Option<Pairing>,
}

impl Registry {
    /// Loads `phones.json` from `dir` (a missing or corrupt file is empty).
    pub fn load(dir: &Path) -> Registry {
        let path = dir.join("phones.json");
        let file = crate::storage::read_json(&path);
        Registry { path: Some(path), file, pairing: None }
    }

    /// A registry that saves nothing (tests).
    pub fn in_memory(file: PhonesFile) -> Registry {
        Registry { path: None, file, pairing: None }
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(&self.file).map_err(|e| e.to_string())?;
        super::write_private(path, &bytes).map_err(|e| e.kind().to_string())
    }

    pub fn file(&self) -> &PhonesFile {
        &self.file
    }

    pub fn set_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.file.enabled = enabled;
        if !enabled {
            self.pairing = None;
        }
        self.save()
    }

    /// Opens a pairing window with a new code (replacing an older one).
    pub fn start_pairing(&mut self, now_ms: i64) -> Result<Pairing, String> {
        let pairing = Pairing { code: new_code()?, expires_ms: now_ms + PAIRING_TTL_MS, failures: 0 };
        self.pairing = Some(pairing.clone());
        Ok(pairing)
    }

    pub fn cancel_pairing(&mut self) {
        self.pairing = None;
    }

    /// The open pairing window, if any.
    pub fn pairing(&mut self, now_ms: i64) -> Option<&Pairing> {
        if self.pairing.as_ref().is_some_and(|p| now_ms >= p.expires_ms) {
            self.pairing = None;
        }
        self.pairing.as_ref()
    }

    /// Pairs a phone that typed or scanned `typed`.
    pub fn pair(&mut self, typed: &str, name: &str, now_ms: i64) -> Result<Paired, PairError> {
        let Some(pairing) = self.pairing(now_ms).cloned() else {
            return Err(PairError::NotStarted);
        };
        let matches = normalize_code(typed).is_some_and(|c| same_hash(&token_hash(&c), &token_hash(&pairing.code)));
        if !matches {
            let failures = pairing.failures + 1;
            self.pairing = (failures < MAX_CODE_FAILURES).then_some(Pairing { failures, ..pairing });
            return Err(PairError::WrongCode);
        }
        self.pairing = None;
        if self.file.phones.len() >= MAX_PHONES {
            return Err(PairError::TooManyPhones);
        }
        let (token, token_sha256) = new_token().map_err(|_| PairError::Storage)?;
        let id = new_id().map_err(|_| PairError::Storage)?;
        let name = clean_name(name);
        self.file.phones.push(PairedPhone {
            id: id.clone(),
            name,
            token_sha256,
            created_ms: now_ms,
            last_seen_ms: now_ms,
        });
        if self.save().is_err() {
            self.file.phones.pop();
            return Err(PairError::Storage);
        }
        Ok(Paired { id, token })
    }

    /// The phone `token` belongs to.
    pub fn verify(&mut self, token: &str, now_ms: i64) -> Option<PairedPhone> {
        let hash = token_hash(token);
        let phone = self.file.phones.iter_mut().find(|p| same_hash(&p.token_sha256, &hash))?;
        let write = now_ms - phone.last_seen_ms >= SEEN_WRITE_MS;
        phone.last_seen_ms = now_ms;
        let phone = phone.clone();
        if write {
            let _ = self.save();
        }
        Some(phone)
    }

    /// Whether phone `id` is still paired.
    pub fn contains(&self, id: &str) -> bool {
        self.file.phones.iter().any(|p| p.id == id)
    }

    /// Forgets phone `id`; its token stops working at once.
    pub fn revoke(&mut self, id: &str) -> Result<bool, String> {
        let before = self.file.phones.len();
        self.file.phones.retain(|p| p.id != id);
        if self.file.phones.len() == before {
            return Ok(false);
        }
        self.save().map(|()| true)
    }
}

/// A phone's name as shown: control characters dropped, trimmed and cut.
fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(MAX_NAME_CHARS).collect();
    let name = name.trim();
    if name.is_empty() { "Phone".to_owned() } else { name.to_owned() }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::phones::code::display_code;

    #[test]
    fn a_code_pairs_once_and_the_token_works_until_revoked() {
        let mut registry = Registry::in_memory(PhonesFile::default());
        assert_eq!(registry.pair("ABCDE-FGHJK", "Pixel", 0), Err(PairError::NotStarted));
        let pairing = registry.start_pairing(1_000).unwrap();
        let paired = registry.pair(&display_code(&pairing.code).to_lowercase(), "  Pixel\n10 ", 2_000).unwrap();
        assert!(paired.token.starts_with("gvp_"));
        assert_eq!(registry.pair(&pairing.code, "again", 3_000), Err(PairError::NotStarted));
        let phone = registry.verify(&paired.token, 4_000).unwrap();
        assert_eq!((phone.id.as_str(), phone.name.as_str()), (paired.id.as_str(), "Pixel10"));
        assert!(!registry.file().phones[0].token_sha256.contains(&paired.token));
        assert_eq!(registry.verify("gvp_wrong", 4_000), None);
        assert!(registry.revoke(&paired.id).unwrap());
        assert!(!registry.revoke(&paired.id).unwrap());
        assert_eq!(registry.verify(&paired.token, 5_000), None);
    }

    #[test]
    fn a_window_expires_and_closes_after_five_wrong_codes() {
        let mut registry = Registry::in_memory(PhonesFile::default());
        let pairing = registry.start_pairing(0).unwrap();
        assert_eq!(registry.pair(&pairing.code, "late", PAIRING_TTL_MS), Err(PairError::NotStarted));
        let pairing = registry.start_pairing(0).unwrap();
        let wrong = if pairing.code.starts_with('0') { "1111111111" } else { "0000000000" };
        for _ in 0..MAX_CODE_FAILURES {
            assert_eq!(registry.pair(wrong, "guess", 1), Err(PairError::WrongCode));
        }
        assert_eq!(registry.pair(&pairing.code, "right", 2), Err(PairError::NotStarted));
    }

    #[test]
    fn the_list_is_capped_and_saved_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(dir.path());
        registry.set_enabled(true).unwrap();
        for i in 0..MAX_PHONES {
            let code = registry.start_pairing(0).unwrap().code;
            registry.pair(&code, &format!("phone {i}"), 1).unwrap();
        }
        let code = registry.start_pairing(0).unwrap().code;
        assert_eq!(registry.pair(&code, "one more", 1), Err(PairError::TooManyPhones));
        let reloaded = Registry::load(dir.path());
        assert_eq!(reloaded.file(), registry.file());
        assert!(reloaded.file().enabled);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("phones.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    proptest! {
        #[test]
        fn names_are_clean(name in "\\PC{0,80}|[\\x00-\\x1f ]{0,10}") {
            let clean = clean_name(&name);
            prop_assert!(!clean.is_empty() && clean.chars().count() <= MAX_NAME_CHARS);
            prop_assert!(!clean.chars().any(char::is_control));
        }

        #[test]
        fn only_the_code_pairs(guess in "[0-9A-Z]{10}") {
            let mut registry = Registry::in_memory(PhonesFile::default());
            let pairing = registry.start_pairing(0).unwrap();
            let result = registry.pair(&guess, "p", 1);
            prop_assert_eq!(result.is_ok(), normalize_code(&guess) == Some(pairing.code));
        }
    }
}

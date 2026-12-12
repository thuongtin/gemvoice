//! Read-only import from Hex (`~/Library/Application Support/hex/settings.json`).
//! The file is opened for reading only and never written, renamed or locked.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::hotkey::{Hotkey, Modifiers};
use crate::vocab::NewTerm;

/// Where Hex keeps its settings.
pub fn default_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support/hex/settings.json"))
}

#[derive(Debug, thiserror::Error)]
pub enum HexError {
    #[error("Hex settings not found")]
    NotFound,
    #[error("could not read Hex settings: {0}")]
    Io(String),
    #[error("Hex settings are not valid JSON: {0}")]
    Parse(String),
}

#[derive(Debug, Clone, Deserialize)]
struct RawModifier {
    modifier: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct RawHotkey {
    #[serde(default)]
    keys: Vec<RawModifier>,
    #[serde(default)]
    key: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct RawSettings {
    #[serde(default)]
    /// Plain strings or `{term, sounds_like}` objects.
    vocabulary: Vec<serde_json::Value>,
    #[serde(default)]
    dictation_hotkey: Option<RawHotkey>,
    #[serde(default)]
    shortcut_mode: Option<String>,
}

/// What GemVoice can take from Hex.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HexSettings {
    /// Terms with their `sounds_like` spellings.
    pub terms: Vec<NewTerm>,
    /// Entries that were neither a string nor an object with `term`.
    pub skipped: usize,
    /// Modifiers-only hotkey, when Hex uses one.
    pub hotkey: Option<Hotkey>,
    pub hold_mode: Option<bool>,
}

impl RawModifier {
    fn apply(&self, m: &mut Modifiers) {
        match self.modifier.as_str() {
            "option" => m.option = true,
            "command" => m.command = true,
            "control" => m.control = true,
            "shift" => m.shift = true,
            _ => {}
        }
    }
}

/// The string spellings of an entry's `sounds_like` list.
fn sounds_like(entry: &serde_json::Value) -> Vec<String> {
    entry
        .get("sounds_like")
        .and_then(serde_json::Value::as_array)
        .map(|list| list.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Parses Hex settings JSON.
pub fn parse(json: &str) -> Result<HexSettings, HexError> {
    let raw: RawSettings = serde_json::from_str(json).map_err(|e| HexError::Parse(e.to_string()))?;
    let mut out = HexSettings::default();
    for entry in &raw.vocabulary {
        match entry.as_str().or_else(|| entry.get("term").and_then(serde_json::Value::as_str)) {
            Some(term) => out.terms.push(NewTerm { term: term.to_owned(), sounds_like: sounds_like(entry) }),
            None => out.skipped += 1,
        }
    }
    if let Some(hotkey) = raw.dictation_hotkey.filter(|h| h.key.as_ref().is_none_or(serde_json::Value::is_null)) {
        let mut modifiers = Modifiers::NONE;
        hotkey.keys.iter().for_each(|k| k.apply(&mut modifiers));
        let candidate = Hotkey { key_code: None, modifiers };
        out.hotkey = candidate.is_valid().then_some(candidate);
    }
    out.hold_mode = raw.shortcut_mode.map(|m| m == "hold");
    Ok(out)
}

/// Reads Hex settings from `path` without modifying it.
pub fn read(path: &Path) -> Result<HexSettings, HexError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(HexError::NotFound),
        Err(e) => return Err(HexError::Io(e.kind().to_string())),
    };
    parse(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn mixed_vocabulary_and_hotkey() {
        let json = r#"{"vocabulary":["GemVoice",{"term":"Orca","sounds_like":["orka"]},42],
            "dictation_hotkey":{"keys":[{"modifier":"option","side":"any"}]},"shortcut_mode":"hold","other":1}"#;
        let s = parse(json).unwrap();
        let terms: Vec<_> = s.terms.iter().map(|t| (t.term.as_str(), t.sounds_like.clone())).collect();
        assert_eq!(terms, vec![("GemVoice", vec![]), ("Orca", vec!["orka".to_owned()])]);
        assert_eq!(s.skipped, 1);
        assert_eq!(s.hotkey.unwrap(), crate::hotkey::Hotkey::option());
        assert_eq!(s.hold_mode, Some(true));
    }

    #[test]
    fn read_leaves_file_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let body = r#"{"vocabulary":["a"]}"#;
        std::fs::write(&path, body).unwrap();
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(read(&path).unwrap().terms, vec![NewTerm::from("a")]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), before);
        assert!(matches!(read(&dir.path().join("missing.json")), Err(HexError::NotFound)));
    }

    proptest! {
        #[test]
        fn parse_never_panics(s in ".{0,200}") {
            let _ = parse(&s);
        }
    }
}

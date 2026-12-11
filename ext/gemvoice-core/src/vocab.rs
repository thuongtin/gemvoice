//! Custom vocabulary: the list the user edits and the sanitizer that turns it
//! into the `customVocabulary` terms Gemini accepts (trimmed, deduplicated
//! case-insensitively, bounded to 1000 terms).

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Hard limit of `customVocabulary` terms per request.
pub const MAX_TERMS: usize = 1000;
/// Above this many terms recognition quality usually stops improving.
pub const RECOMMENDED_MAX: usize = 150;
/// Longest term accepted, in characters.
pub const MAX_TERM_CHARS: usize = 120;
/// Most "sounds like" spellings kept per term.
pub const MAX_SOUNDS_LIKE: usize = 16;

/// Normalizes one term: drops control characters, trims and collapses inner
/// whitespace. `None` when nothing is left or it is too long.
pub fn normalize_term(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.is_empty() || joined.chars().count() > MAX_TERM_CHARS { None } else { Some(joined) }
}

/// Case-insensitive identity of a normalized term.
pub fn term_key(term: &str) -> String {
    term.to_lowercase()
}

/// Outcome of [`sanitize`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Sanitized {
    pub terms: Vec<String>,
    pub dropped_invalid: usize,
    pub dropped_duplicate: usize,
    pub dropped_over_limit: usize,
}

/// Sanitizes raw terms in order, keeping the first spelling of duplicates.
pub fn sanitize<I, S>(raw: I) -> Sanitized
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Sanitized::default();
    let mut seen = std::collections::HashSet::new();
    for item in raw {
        let Some(term) = normalize_term(item.as_ref()) else {
            out.dropped_invalid += 1;
            continue;
        };
        if !seen.insert(term_key(&term)) {
            out.dropped_duplicate += 1;
            continue;
        }
        if out.terms.len() >= MAX_TERMS {
            out.dropped_over_limit += 1;
            continue;
        }
        out.terms.push(term);
    }
    out
}

/// Where a vocabulary entry came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VocabSource {
    #[default]
    Manual,
    Hex,
}

/// One vocabulary entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabEntry {
    pub id: String,
    pub term: String,
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(default)]
    pub source: VocabSource,
    #[serde(default)]
    pub created_ms: i64,
    /// Misheard spellings replaced by `term` after a transcription.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sounds_like: Vec<String>,
}

/// A term to import, with its misheard spellings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewTerm {
    pub term: String,
    pub sounds_like: Vec<String>,
}

impl From<&str> for NewTerm {
    fn from(term: &str) -> Self {
        NewTerm { term: term.to_owned(), sounds_like: Vec::new() }
    }
}

impl From<String> for NewTerm {
    fn from(term: String) -> Self {
        NewTerm { term, sounds_like: Vec::new() }
    }
}

impl From<&String> for NewTerm {
    fn from(term: &String) -> Self {
        term.as_str().into()
    }
}

/// Normalizes spellings for `term`: drops invalid, unusable and duplicate
/// ones and the term itself, keeping at most [`MAX_SOUNDS_LIKE`].
pub fn clean_sounds_like<S: AsRef<str>>(term: &str, raw: &[S]) -> Vec<String> {
    let mut seen = std::collections::HashSet::from([term_key(term)]);
    raw.iter()
        .filter_map(|s| normalize_term(s.as_ref()))
        .filter(|s| crate::sounds_like::spelling_is_usable(s) && seen.insert(term_key(s)))
        .take(MAX_SOUNDS_LIKE)
        .collect()
}

fn enabled_default() -> bool {
    true
}

/// Why an edit was refused.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum VocabError {
    #[error("the term is empty or longer than {MAX_TERM_CHARS} characters")]
    Invalid,
    #[error("\"{0}\" is already in the vocabulary")]
    Duplicate(String),
    #[error("the vocabulary already has {MAX_TERMS} terms")]
    Full,
    #[error("no vocabulary entry with that id")]
    NotFound,
}

/// Counts from an import.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ImportSummary {
    pub added: usize,
    pub duplicates: usize,
    pub invalid: usize,
    pub over_limit: usize,
    /// Spellings added to terms that already existed.
    pub spellings_added: usize,
}

/// The persisted vocabulary list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vocabulary {
    #[serde(default)]
    pub entries: Vec<VocabEntry>,
    #[serde(default)]
    pub next_id: u64,
}

impl Vocabulary {
    fn fresh_id(&mut self) -> String {
        self.next_id += 1;
        format!("v{}", self.next_id)
    }

    fn position(&self, id: &str) -> Result<usize, VocabError> {
        self.entries.iter().position(|e| e.id == id).ok_or(VocabError::NotFound)
    }

    fn find_key(&self, key: &str, except: Option<&str>) -> Option<&VocabEntry> {
        self.entries.iter().find(|e| Some(e.id.as_str()) != except && term_key(&e.term) == key)
    }

    /// Adds a term; returns its id.
    pub fn add(&mut self, raw: &str, source: VocabSource, now_ms: i64) -> Result<String, VocabError> {
        let term = normalize_term(raw).ok_or(VocabError::Invalid)?;
        if let Some(existing) = self.find_key(&term_key(&term), None) {
            return Err(VocabError::Duplicate(existing.term.clone()));
        }
        if self.entries.len() >= MAX_TERMS {
            return Err(VocabError::Full);
        }
        let id = self.fresh_id();
        self.entries.push(VocabEntry {
            id: id.clone(),
            term,
            enabled: true,
            source,
            created_ms: now_ms,
            sounds_like: Vec::new(),
        });
        Ok(id)
    }

    /// Renames an entry.
    pub fn rename(&mut self, id: &str, raw: &str) -> Result<(), VocabError> {
        let index = self.position(id)?;
        let term = normalize_term(raw).ok_or(VocabError::Invalid)?;
        if let Some(existing) = self.find_key(&term_key(&term), Some(id)) {
            return Err(VocabError::Duplicate(existing.term.clone()));
        }
        let entry = &mut self.entries[index];
        entry.sounds_like = clean_sounds_like(&term, &entry.sounds_like);
        entry.term = term;
        Ok(())
    }

    /// Replaces an entry's "sounds like" spellings; returns the kept ones.
    pub fn set_sounds_like<S: AsRef<str>>(&mut self, id: &str, raw: &[S]) -> Result<Vec<String>, VocabError> {
        let index = self.position(id)?;
        let entry = &mut self.entries[index];
        entry.sounds_like = clean_sounds_like(&entry.term, raw);
        Ok(entry.sounds_like.clone())
    }

    /// Adds `raw` spellings missing from the entry at `index`; returns how many.
    fn merge_sounds_like(&mut self, index: usize, raw: &[String]) -> usize {
        let entry = &mut self.entries[index];
        let before = entry.sounds_like.len();
        let joined: Vec<&str> = entry.sounds_like.iter().chain(raw).map(String::as_str).collect();
        entry.sounds_like = clean_sounds_like(&entry.term, &joined);
        entry.sounds_like.len() - before
    }

    /// Turns an entry on or off.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), VocabError> {
        let index = self.position(id)?;
        self.entries[index].enabled = enabled;
        Ok(())
    }

    /// Removes an entry.
    pub fn remove(&mut self, id: &str) -> Result<(), VocabError> {
        let index = self.position(id)?;
        self.entries.remove(index);
        Ok(())
    }

    /// Adds every new term from `terms`, skipping invalid ones. A term that
    /// already exists is counted as a duplicate and gains the spellings it
    /// was missing.
    pub fn import<I, T>(&mut self, terms: I, source: VocabSource, now_ms: i64) -> ImportSummary
    where
        I: IntoIterator<Item = T>,
        T: Into<NewTerm>,
    {
        let mut summary = ImportSummary::default();
        for new in terms.into_iter().map(Into::into) {
            match self.add(&new.term, source, now_ms) {
                Ok(id) => {
                    summary.added += 1;
                    if let Ok(index) = self.position(&id) {
                        self.merge_sounds_like(index, &new.sounds_like);
                    }
                }
                Err(VocabError::Duplicate(_)) => {
                    summary.duplicates += 1;
                    let key = normalize_term(&new.term).map(|t| term_key(&t)).unwrap_or_default();
                    if let Some(index) = self.entries.iter().position(|e| term_key(&e.term) == key) {
                        summary.spellings_added += self.merge_sounds_like(index, &new.sounds_like);
                    }
                }
                Err(VocabError::Full) => summary.over_limit += 1,
                Err(VocabError::Invalid | VocabError::NotFound) => summary.invalid += 1,
            }
        }
        summary
    }

    /// Enables every entry whose term matches one of `terms`, returning how
    /// many were switched on. Used when a caller names terms explicitly.
    pub fn enable_terms<S: AsRef<str>>(&mut self, terms: &[S]) -> usize {
        let keys: Vec<String> = terms.iter().filter_map(|t| normalize_term(t.as_ref())).map(|t| term_key(&t)).collect();
        let mut switched = 0;
        for entry in self.entries.iter_mut().filter(|e| !e.enabled) {
            if keys.contains(&term_key(&entry.term)) {
                entry.enabled = true;
                switched += 1;
            }
        }
        switched
    }

    /// The "sounds like" corrections of the enabled entries.
    pub fn corrections(&self) -> crate::sounds_like::Corrections {
        self.corrections_with::<&str>(&[])
    }

    /// Like `corrections`, plus `extra` terms that are kept exactly as
    /// written: a spelling of another term never rewrites them.
    pub fn corrections_with<S: AsRef<str>>(&self, extra: &[S]) -> crate::sounds_like::Corrections {
        let extra = sanitize(extra.iter().map(AsRef::as_ref)).terms;
        let protected = extra.iter().map(|t| (t.as_str(), &[] as &[String]));
        crate::sounds_like::Corrections::new(
            self.entries
                .iter()
                .filter(|e| e.enabled)
                .map(|e| (e.term.as_str(), e.sounds_like.as_slice()))
                .chain(protected),
        )
    }

    /// Terms sent to Gemini: the enabled ones, sanitized.
    pub fn active_terms(&self) -> Vec<String> {
        sanitize(self.entries.iter().filter(|e| e.enabled).map(|e| e.term.as_str())).terms
    }

    /// Entries whose term contains `query`, case-insensitively.
    pub fn search(&self, query: &str) -> Vec<&VocabEntry> {
        let needle = term_key(query.trim());
        self.entries.iter().filter(|e| needle.is_empty() || term_key(&e.term).contains(&needle)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn sanitize_dedupes_and_trims() {
        let out = sanitize(["  Kubernetes ", "kubernetes", "", "Cloudflare\tWorkers", "\u{7}"]);
        assert_eq!(out.terms, vec!["Kubernetes", "Cloudflare Workers"]);
        assert_eq!(out.dropped_duplicate, 1);
        assert_eq!(out.dropped_invalid, 2);
    }

    #[test]
    fn vocabulary_edits() {
        let mut vocab = Vocabulary::default();
        let id = vocab.add("GemVoice", VocabSource::Manual, 1).unwrap();
        assert_eq!(vocab.add("gemvoice", VocabSource::Manual, 2), Err(VocabError::Duplicate("GemVoice".into())));
        let other = vocab.add("Hex", VocabSource::Hex, 3).unwrap();
        assert!(matches!(vocab.rename(&other, "GEMVOICE"), Err(VocabError::Duplicate(_))));
        vocab.rename(&id, "Gem Voice").unwrap();
        vocab.set_enabled(&other, false).unwrap();
        assert_eq!(vocab.active_terms(), vec!["Gem Voice"]);
        assert_eq!(vocab.search("voice").len(), 1);
        vocab.remove(&id).unwrap();
        assert_eq!(vocab.remove(&id), Err(VocabError::NotFound));
    }

    #[test]
    fn explicit_terms_are_enabled_and_protected() {
        let mut vocab = Vocabulary::default();
        let acme = vocab.add("Acme", VocabSource::Manual, 1).unwrap();
        vocab.set_sounds_like(&acme, &["Ack Me"]).unwrap();
        let orca = vocab.add("Orca", VocabSource::Hex, 2).unwrap();
        vocab.set_sounds_like(&orca, &["Orka"]).unwrap();
        vocab.set_enabled(&orca, false).unwrap();

        assert_eq!(vocab.enable_terms(&["orca", "Missing"]), 1);
        assert_eq!(vocab.active_terms(), vec!["Acme", "Orca"]);
        assert_eq!(vocab.corrections().apply("Orka and Ack Me").text, "Orca and Acme");

        let kept = vocab.corrections_with(&["Ack Me"]);
        assert_eq!(kept.apply("Orka and Ack Me").text, "Orca and Ack Me");
    }

    #[test]
    fn import_merges_sounds_like_into_existing_terms() {
        let mut vocab = Vocabulary::default();
        vocab.add("orca", VocabSource::Manual, 1).unwrap();
        let summary = vocab.import(
            [
                NewTerm { term: "Orca".into(), sounds_like: vec!["ốc cà".into(), "o ca".into(), "ORCA".into()] },
                NewTerm {
                    term: "config".into(),
                    sounds_like: vec!["con phích".into(), "Con Phích".into(), "x".into()],
                },
            ],
            VocabSource::Hex,
            2,
        );
        assert_eq!((summary.added, summary.duplicates, summary.spellings_added), (1, 1, 2));
        assert_eq!(vocab.entries[0].sounds_like, vec!["ốc cà", "o ca"]);
        assert_eq!(vocab.entries[1].sounds_like, vec!["con phích"]);
        let again =
            vocab.import([NewTerm { term: "orca".into(), sounds_like: vec!["o ca".into()] }], VocabSource::Hex, 3);
        assert_eq!(again.spellings_added, 0);
        assert_eq!(vocab.corrections().apply("mở ốc cà và con phích").text, "mở orca và config");
        let id = vocab.entries[1].id.clone();
        assert_eq!(vocab.set_sounds_like(&id, &["  cần   phích ", "config"]).unwrap(), vec!["cần phích"]);
        vocab.set_enabled(&id, false).unwrap();
        assert_eq!(vocab.corrections().apply("cần phích").text, "cần phích");
    }

    #[test]
    fn old_files_without_sounds_like_still_load() {
        let old = r#"{"entries":[{"id":"v1","term":"Orca","enabled":true,"source":"hex","created_ms":5}],"next_id":1}"#;
        let vocab: Vocabulary = serde_json::from_str(old).unwrap();
        assert!(vocab.entries[0].sounds_like.is_empty());
        assert!(!serde_json::to_string(&vocab).unwrap().contains("sounds_like"));
    }

    #[test]
    fn vocabulary_is_capped() {
        let mut vocab = Vocabulary::default();
        let summary = vocab.import((0..MAX_TERMS + 5).map(|i| format!("term {i}")), VocabSource::Manual, 0);
        assert_eq!(summary.added, MAX_TERMS);
        assert_eq!(summary.over_limit, 5);
        assert_eq!(vocab.add("one more", VocabSource::Manual, 0), Err(VocabError::Full));
    }

    proptest! {
        #[test]
        fn sanitized_terms_are_bounded_unique_and_clean(raw in proptest::collection::vec(".{0,40}", 0..1300)) {
            let out = sanitize(&raw);
            prop_assert!(out.terms.len() <= MAX_TERMS);
            let mut keys = std::collections::HashSet::new();
            for term in &out.terms {
                prop_assert!(keys.insert(term_key(term)));
                prop_assert_eq!(term.trim(), term.as_str());
                prop_assert!(!term.is_empty());
                prop_assert!(!term.chars().any(char::is_control));
                prop_assert!(!term.contains("  "));
            }
            prop_assert_eq!(out.terms.len() + out.dropped_invalid + out.dropped_duplicate + out.dropped_over_limit, raw.len());
        }

        #[test]
        fn sanitize_is_idempotent(raw in proptest::collection::vec("[ a-zA-Z\\t]{0,12}", 0..64)) {
            let once = sanitize(&raw).terms;
            let twice = sanitize(&once).terms;
            prop_assert_eq!(once, twice);
        }

        #[test]
        fn import_never_exceeds_limit_or_duplicates(raw in proptest::collection::vec("[a-c]{1,3}", 0..64)) {
            let mut vocab = Vocabulary::default();
            vocab.import(&raw, VocabSource::Hex, 0);
            let keys: std::collections::HashSet<_> = vocab.entries.iter().map(|e| term_key(&e.term)).collect();
            prop_assert_eq!(keys.len(), vocab.entries.len());
            prop_assert!(vocab.entries.len() <= MAX_TERMS);
        }
    }
}

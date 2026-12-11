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

/// Normalizes one term: drops control characters, trims and collapses inner
/// whitespace. `None` when nothing is left or it is too long.
pub fn normalize_term(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.is_empty() || joined.chars().count() > MAX_TERM_CHARS {
        None
    } else {
        Some(joined)
    }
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
        self.entries
            .iter()
            .find(|e| Some(e.id.as_str()) != except && term_key(&e.term) == key)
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
        self.entries.push(VocabEntry { id: id.clone(), term, enabled: true, source, created_ms: now_ms });
        Ok(id)
    }

    /// Renames an entry.
    pub fn rename(&mut self, id: &str, raw: &str) -> Result<(), VocabError> {
        let index = self.position(id)?;
        let term = normalize_term(raw).ok_or(VocabError::Invalid)?;
        if let Some(existing) = self.find_key(&term_key(&term), Some(id)) {
            return Err(VocabError::Duplicate(existing.term.clone()));
        }
        self.entries[index].term = term;
        Ok(())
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

    /// Adds every new term from `terms`, skipping duplicates and invalid ones.
    pub fn import<I, S>(&mut self, terms: I, source: VocabSource, now_ms: i64) -> ImportSummary
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut summary = ImportSummary::default();
        for raw in terms {
            match self.add(raw.as_ref(), source, now_ms) {
                Ok(_) => summary.added += 1,
                Err(VocabError::Duplicate(_)) => summary.duplicates += 1,
                Err(VocabError::Full) => summary.over_limit += 1,
                Err(VocabError::Invalid | VocabError::NotFound) => summary.invalid += 1,
            }
        }
        summary
    }

    /// Terms sent to Gemini: the enabled ones, sanitized.
    pub fn active_terms(&self) -> Vec<String> {
        sanitize(self.entries.iter().filter(|e| e.enabled).map(|e| e.term.as_str())).terms
    }

    /// Entries whose term contains `query`, case-insensitively.
    pub fn search(&self, query: &str) -> Vec<&VocabEntry> {
        let needle = term_key(query.trim());
        self.entries
            .iter()
            .filter(|e| needle.is_empty() || term_key(&e.term).contains(&needle))
            .collect()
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

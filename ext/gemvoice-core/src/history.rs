//! Transcription history: every dictation and file transcription with its
//! timing, tokens, cost and text, newest first.

use serde::{Deserialize, Serialize};

/// Where a transcript came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    #[default]
    Dictation,
    File,
}

/// Which API produced a transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    /// One `generateContent` request after the recording (older entries too).
    #[default]
    Batch,
    /// Streamed to the Live API while recording.
    Live,
}

/// One transcription.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HistoryEntry {
    pub id: String,
    pub timestamp_ms: i64,
    pub kind: EntryKind,
    /// `vocabulary` or `diarization`.
    pub mode: String,
    pub model: String,
    pub duration_ms: u64,
    pub latency_ms: u64,
    pub audio_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub transcript: String,
    pub language_code: Option<String>,
    /// File name (not path) for file transcriptions.
    pub source_name: Option<String>,
    /// Gemini stopped at its output limit: the end of the speech is missing.
    /// Older history files lack it and read as `false`.
    pub truncated: bool,
    /// Live or batch; older entries read as batch.
    pub transport: Transport,
}

/// The persisted list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct History {
    pub entries: Vec<HistoryEntry>,
    pub next_id: u64,
}

impl History {
    /// Adds `entry` at the front with a fresh id, keeping at most `limit`.
    pub fn push(&mut self, mut entry: HistoryEntry, limit: usize) -> String {
        self.next_id += 1;
        entry.id = format!("h{}", self.next_id);
        let id = entry.id.clone();
        self.entries.insert(0, entry);
        self.entries.truncate(limit.max(1));
        id
    }

    /// Removes one entry; whether it existed.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        before != self.entries.len()
    }

    /// Entries whose transcript or file name contains `query`.
    pub fn search(&self, query: &str) -> Vec<&HistoryEntry> {
        let needle = query.trim().to_lowercase();
        self.entries
            .iter()
            .filter(|e| {
                needle.is_empty()
                    || e.transcript.to_lowercase().contains(&needle)
                    || e.source_name.as_deref().is_some_and(|n| n.to_lowercase().contains(&needle))
            })
            .collect()
    }

    pub(crate) fn earlier(&self) -> &[HistoryEntry] {
        let entries = self.entries.get(1..).unwrap_or_default();
        &entries[..entries.len().min(3)]
    }

    /// The newest dictation, for paste-last.
    pub fn last_transcript(&self) -> Option<&str> {
        self.entries.first().map(|e| e.transcript.as_str()).filter(|t| !t.is_empty())
    }

    /// Total cost of all entries.
    pub fn total_cost(&self) -> f64 {
        self.entries.iter().map(|e| e.cost_usd).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_skips_latest_and_never_asks_for_more_than_three_entries() {
        let mut history = History::default();
        for n in 0usize..10 {
            let earlier = history.earlier();
            assert_eq!(earlier.len(), n.saturating_sub(1).min(3));
            for (i, item) in earlier.iter().enumerate() {
                assert_eq!(item.id, format!("h{}", n - i - 1));
            }
            history.push(HistoryEntry::default(), 10);
        }
    }

    #[test]
    fn push_limits_and_searches() {
        let mut history = History::default();
        for i in 0..5 {
            history.push(HistoryEntry { transcript: format!("note {i}"), cost_usd: 0.5, ..Default::default() }, 3);
        }
        assert_eq!(history.entries.len(), 3);
        assert_eq!(history.last_transcript(), Some("note 4"));
        assert_eq!(history.search("NOTE 3").len(), 1);
        assert!((history.total_cost() - 1.5).abs() < 1e-9);
        let id = history.entries[0].id.clone();
        assert!(history.remove(&id) && !history.remove(&id));
    }
}

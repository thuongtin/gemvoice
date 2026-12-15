use super::{Engine, History, HistoryEntry};
use std::time::{Duration, Instant};

const HISTORY_DEADLINE: Duration = Duration::from_secs(3);

impl Engine {
    /// History entries matching `query`, newest first.
    pub fn history(&self, query: &str) -> Vec<HistoryEntry> {
        self.shared.history.page(query, "all", usize::MAX)
    }

    /// Only clone the rows requested by the UI, including its lookahead row.
    pub fn history_page(&self, query: &str, kind: &str, limit: usize) -> Vec<HistoryEntry> {
        self.shared.history.page(query, kind, limit)
    }

    /// History changes independently of dictation and meter updates.
    pub fn history_status(&self) -> (u64, u64, bool) {
        self.shared.history.status()
    }

    /// Home already shows the latest entry and needs only the next three.
    pub fn earlier_entries(&self) -> Vec<HistoryEntry> {
        let prefix = self.shared.history.page("", "all", 4);
        let history = History { entries: prefix, ..History::default() };
        let count = history.earlier().len();
        history.entries.into_iter().skip(1).take(count).collect()
    }

    /// Accepts an entry deletion in memory and returns its commit ticket.
    pub fn delete_history(&self, id: &str) -> Result<u64, String> {
        let (deleted, revision) = self.shared.history.remove(id)?;
        if deleted {
            self.shared.notify();
        }
        Ok(revision)
    }

    /// Accepts a History clear in memory and returns its commit ticket.
    pub fn clear_history(&self) -> Result<u64, String> {
        let revision = self.shared.history.clear()?;
        self.shared.notify();
        Ok(revision)
    }

    /// Waits for an already accepted edit without repeating the mutation.
    pub fn commit_history_revision(&self, revision: u64) -> Result<(), String> {
        self.shared.history.commit(revision, Instant::now() + HISTORY_DEADLINE)
    }

    /// Waits for, and atomically seals, the durable History state for normal quit.
    pub fn prepare_history_quit(&self) -> Result<(), String> {
        self.shared.history.prepare_quit(Instant::now() + HISTORY_DEADLINE)
    }
}

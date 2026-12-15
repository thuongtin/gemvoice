//! In-memory History and a single ordered writer. Revisions are a one-slot
//! mailbox: while a write is in flight, only the latest state needs saving.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::history::{History, HistoryEntry};
use crate::storage::Store;

const RETRY: Duration = Duration::from_secs(2);

struct State {
    entries: Vec<Arc<HistoryEntry>>,
    next_id: u64,
    revision: u64,
    durable: u64,
    failed: bool,
    closed: bool,
}

type Mailbox = (Mutex<State>, Condvar);

pub(crate) struct HistoryWorker {
    pending: Arc<Mailbox>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl HistoryWorker {
    pub(crate) fn start(store: &Store, history: History, notify: impl Fn() + Send + 'static) -> Self {
        let store = store.clone();
        Self::spawn(history, move |snapshot| store.save_history(snapshot), notify)
    }

    pub(crate) fn spawn(
        initial: History,
        write: impl Fn(&History) -> std::io::Result<()> + Send + 'static,
        notify: impl Fn() + Send + 'static,
    ) -> Self {
        let pending = Arc::new((
            Mutex::new(State {
                entries: initial.entries.into_iter().map(Arc::new).collect(),
                next_id: initial.next_id,
                revision: 0,
                durable: 0,
                failed: false,
                closed: false,
            }),
            Condvar::new(),
        ));
        let mailbox = pending.clone();
        let thread = std::thread::Builder::new()
            .name("gemvoice-history".into())
            .spawn(move || run(&mailbox, write, notify))
            .ok();
        if thread.is_none() {
            lock(&pending.0).failed = true;
        }
        Self { pending, thread: Mutex::new(thread) }
    }

    fn edit<T>(&self, f: impl FnOnce(&mut State) -> (T, bool)) -> Result<T, String> {
        let mut state = lock(&self.pending.0);
        if state.closed {
            return Err("History is shutting down".into());
        }
        let (result, changed) = f(&mut state);
        if changed {
            state.revision += 1;
            self.pending.1.notify_one();
        }
        Ok(result)
    }

    pub(crate) fn push(&self, mut entry: HistoryEntry, limit: usize) -> Result<(), String> {
        self.edit(|state| {
            state.next_id += 1;
            entry.id = format!("h{}", state.next_id);
            state.entries.insert(0, Arc::new(entry));
            state.entries.truncate(limit.max(1));
            ((), true)
        })
    }

    pub(crate) fn remove(&self, id: &str) -> Result<bool, String> {
        self.edit(|state| {
            if let Some(i) = state.entries.iter().position(|entry| entry.id == id) {
                state.entries.remove(i);
                (true, true)
            } else {
                (false, false)
            }
        })
    }

    pub(crate) fn clear(&self) -> Result<(), String> {
        self.edit(|state| {
            let changed = !state.entries.is_empty();
            state.entries.clear();
            ((), changed)
        })
    }

    pub(crate) fn read<T>(&self, read: impl FnOnce(&[Arc<HistoryEntry>], u64, bool) -> T) -> T {
        let state = lock(&self.pending.0);
        read(&state.entries, state.revision, state.failed)
    }

    pub(crate) fn page(&self, query: &str, kind: &str, limit: usize) -> Vec<HistoryEntry> {
        use crate::history::EntryKind;
        let needle = query.trim().to_lowercase();
        let entries = lock(&self.pending.0).entries.clone();
        entries
            .iter()
            .filter(|e| match kind {
                "file" => e.kind == EntryKind::File,
                "dictation" => e.kind == EntryKind::Dictation,
                _ => true,
            })
            .filter(|e| {
                needle.is_empty()
                    || e.transcript.to_lowercase().contains(&needle)
                    || e.source_name.as_deref().is_some_and(|name| name.to_lowercase().contains(&needle))
            })
            .take(limit)
            .map(|entry| (**entry).clone())
            .collect()
    }

    /// Finish the newest accepted edit, or report by the caller's deadline.
    pub(crate) fn shutdown(&self, deadline: Instant) -> bool {
        lock(&self.pending.0).closed = true;
        self.pending.1.notify_one();
        let mut slot = lock(&self.thread);
        while slot.as_ref().is_some_and(|t| !t.is_finished()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if slot.as_ref().is_some_and(|t| t.is_finished())
            && let Some(thread) = slot.take()
        {
            let _ = thread.join();
        }
        let state = lock(&self.pending.0);
        !state.failed && state.durable == state.revision
    }
}

impl Drop for HistoryWorker {
    fn drop(&mut self) {
        lock(&self.pending.0).closed = true;
        self.pending.1.notify_one();
    }
}

fn run((mutex, changed): &Mailbox, write: impl Fn(&History) -> std::io::Result<()>, notify: impl Fn()) {
    let mut state = lock(mutex);
    let mut retry = None;
    loop {
        if state.durable == state.revision {
            if state.closed {
                return;
            }
            state = changed.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
            continue;
        }
        if !state.closed
            && let Some(at) = retry
        {
            let delay = Instant::now().duration_since(at);
            if delay < RETRY {
                (state, _) =
                    changed.wait_timeout(state, RETRY - delay).unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
        }
        let (revision, next_id, entries, closing) =
            (state.revision, state.next_id, state.entries.clone(), state.closed);
        drop(state);
        let snapshot = History { next_id, entries: entries.iter().map(|e| (**e).clone()).collect() };
        let failed = write(&snapshot).is_err();
        retry = failed.then(Instant::now);
        state = lock(mutex);
        if !failed {
            state.durable = revision;
        }
        if state.failed != failed {
            state.failed = failed;
            drop(state);
            notify();
            state = lock(mutex);
        }
        if closing && failed {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::sync::mpsc;

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    fn entry(n: usize) -> HistoryEntry {
        HistoryEntry { transcript: format!("Transcript {n}"), ..HistoryEntry::default() }
    }

    #[test]
    fn pending_edits_coalesce_while_disk_is_busy_and_shutdown_drains_the_latest() {
        let (writes, received) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let worker = HistoryWorker::spawn(
            History::default(),
            move |snapshot| {
                writes.send(snapshot.clone()).unwrap();
                if snapshot.next_id == 1 {
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                Ok(())
            },
            || {},
        );
        worker.push(entry(0), 500).unwrap();
        assert_eq!(received.recv_timeout(Duration::from_secs(5)).unwrap().next_id, 1);
        for n in 1..100 {
            worker.push(entry(n), 500).unwrap();
        }
        assert!(worker.remove("h1").unwrap());
        worker.clear().unwrap();
        worker.push(entry(100), 500).unwrap();
        release.send(()).unwrap();
        assert!(worker.shutdown(deadline()));
        let committed = received.try_recv().unwrap();
        assert_eq!(committed.next_id, 101);
        assert_eq!(committed.entries.len(), 1);
        assert_eq!(committed.entries[0].id, "h101");
        assert!(received.try_recv().is_err());
        assert!(worker.clear().is_err());
    }

    #[test]
    fn disk_error_is_visible_and_the_latest_revision_recovers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data");
        std::fs::write(&path, b"not a directory").unwrap();
        let store = Store::new(&path);
        let inspect = store.clone();
        let (notify, warning) = mpsc::channel();
        let worker = HistoryWorker::start(&store, History::default(), move || {
            let _ = notify.send(());
        });
        worker.push(entry(0), 500).unwrap();
        warning.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(worker.read(|_, _, failed| failed));
        worker.clear().unwrap();
        worker.push(entry(1), 500).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(worker.shutdown(deadline()));
        warning.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!worker.read(|_, _, failed| failed));
        assert_eq!(inspect.load_history().entries[0].id, "h2");
    }

    proptest! {
        #[test]
        fn drained_history_matches_sequential_model(ops in proptest::collection::vec((0u8..3, 0u64..64), 1..96)) {
            let (tx, rx) = mpsc::channel();
            let worker = HistoryWorker::spawn(History::default(), move |h| {
                tx.send(h.clone()).unwrap();
                Ok(())
            }, || {});
            let mut expected = History::default();
            for (n, (op, id)) in ops.into_iter().enumerate() {
                match op {
                    0 => {
                        expected.push(entry(n), 12);
                        worker.push(entry(n), 12).unwrap();
                    }
                    1 => {
                        let id = format!("h{id}");
                        prop_assert_eq!(worker.remove(&id).unwrap(), expected.remove(&id));
                    }
                    _ => {
                        expected.entries.clear();
                        worker.clear().unwrap();
                    }
                }
            }
            prop_assert!(worker.shutdown(deadline()));
            let written = rx.try_iter().last().unwrap_or_default();
            prop_assert_eq!(written, expected);
        }
    }
}

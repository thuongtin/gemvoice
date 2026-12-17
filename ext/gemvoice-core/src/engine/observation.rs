//! Per-dictation observation, never a global cache of focused field values.
use super::{Engine, Shared, lock};
use crate::ax_observe::{self, Context, Correction, Generation};
use crate::settings::Settings;
use crate::storage::now_ms;
use crate::vocab::{VocabSource, term_key};
use crate::{app_context, gemini::prompt};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_millis(600);

pub(super) struct Pending {
    deadline: Instant,
    rx: mpsc::Receiver<Context>,
    app: mpsc::Receiver<String>,
}
pub(super) struct Reader {
    deadline: Instant,
    tx: mpsc::Sender<Context>,
    app: mpsc::Sender<String>,
}

impl Pending {
    pub(super) fn channel() -> (Self, Reader) {
        let (tx, rx) = mpsc::channel();
        let deadline = Instant::now() + BUDGET;
        let (app_tx, app) = mpsc::channel();
        (Self { deadline, rx, app }, Reader { deadline, tx, app: app_tx })
    }
    // Only the request worker may wait. A timely result remains usable after
    // a long recording; a provider returning after the deadline is discarded.
    pub(super) fn resolve(self) -> Context {
        self.rx
            .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|_| Context { app: self.app.try_recv().ok(), field: None })
    }
}
impl Reader {
    pub(super) fn start(self, enabled: bool, cancel: Arc<AtomicBool>) {
        let app = self.app.clone();
        self.spawn(move |deadline| {
            ax_observe::read(
                enabled,
                || Instant::now() < deadline && !cancel.load(Ordering::Acquire),
                |id| {
                    if Instant::now() < deadline {
                        let _ = app.send(id);
                    }
                },
            )
        })
    }
    fn spawn(self, work: impl FnOnce(Instant) -> Context + Send + 'static) {
        let _ = std::thread::Builder::new().name("gemvoice-context".into()).spawn(move || {
            let result = work(self.deadline);
            if Instant::now() < self.deadline {
                let _ = self.tx.send(result);
            }
        });
    }
}

pub(super) fn prepare(shared: &Shared, settings: &Settings, context: &Context) -> (bool, Option<String>) {
    let id = context.app.as_deref();
    let (smart, kind) = app_context::resolve(id, &settings.smart_rules, settings.smart_formatting);
    if let Some(app) = id {
        *lock(&shared.observation.recent) = Some(app.to_owned());
    }
    let field = context.field.as_deref().filter(|_| settings.field_context_enabled);
    (smart, prompt::instruction(kind, field))
}

#[derive(Default)]
pub(super) struct Observation {
    generation: Generation,
    closed: AtomicBool,
    watchers: Mutex<Vec<std::thread::JoinHandle<()>>>,
    recent: Mutex<Option<String>>,
    inbox: Mutex<Inbox>,
}
#[derive(Default)]
struct Inbox {
    pending: Vec<Correction>,
    dismissed: std::collections::HashSet<String>,
}
impl Inbox {
    fn offer(&mut self, c: Correction) {
        let key = term_key(&c.to);
        if self.pending.len() < 50
            && !self.dismissed.contains(&key)
            && !self.pending.iter().any(|p| term_key(&p.to) == key)
        {
            self.pending.push(c);
        }
    }
    fn dismiss(&mut self, to: &str) {
        self.pending.retain(|c| c.to != to);
        self.dismissed.insert(term_key(to));
    }
}

impl Observation {
    pub(super) fn shutdown(&self, deadline: Instant) {
        self.closed.store(true, Ordering::Release);
        self.stop(true);
        let workers = std::mem::take(&mut *lock(&self.watchers));
        for worker in workers {
            while !worker.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
    }
    pub(super) fn stop(&self, clear: bool) {
        self.generation.advance();
        let mut workers = lock(&self.watchers);
        workers.retain(|worker| !worker.is_finished());
        for worker in workers.iter() {
            worker.thread().unpark();
        }
        drop(workers);
        if clear {
            lock(&self.inbox).pending.clear();
        }
    }
}

impl Shared {
    pub(super) fn watch_paste(self: &Arc<Self>, text: &str) {
        if !self.settings().auto_learn_vocabulary {
            return;
        }
        let mut workers = lock(&self.observation.watchers);
        if self.observation.closed.load(Ordering::Acquire) {
            return;
        }
        let generation = self.observation.generation.advance();
        let started = Instant::now();
        let Some(pid) = ax_observe::paste_pid() else { return };
        let inserted = text.to_owned();
        let shared = Arc::clone(self);
        if let Ok(worker) = std::thread::Builder::new().name("gemvoice-edits".into()).spawn(move || {
            let active =
                || shared.observation.generation.current(generation) && shared.settings().auto_learn_vocabulary;
            let terms = || lock(&shared.data).vocabulary.entries.iter().map(|e| e.term.clone()).collect();
            if let Some(c) = ax_observe::observe(pid, &inserted, started, active, terms) {
                let mut inbox = lock(&shared.observation.inbox);
                if !active() {
                    return;
                }
                inbox.offer(c);
                drop(inbox);
                shared.notify();
            }
        }) {
            workers.push(worker);
        }
    }
}

impl Engine {
    pub fn recent_app(&self) -> Option<String> {
        lock(&self.shared.observation.recent).clone()
    }
    pub fn suggestions(&self) -> Vec<Correction> {
        let mut items = lock(&self.shared.observation.inbox).pending.clone();
        let data = lock(&self.shared.data);
        items.retain(|c| !data.vocabulary.entries.iter().any(|t| term_key(&t.term) == term_key(&c.to)));
        items
    }
    pub fn resolve_suggestion(&self, to: &str, accept: bool) -> Result<(), String> {
        self.shared.resolve_edit(to, accept)
    }
}

impl Shared {
    fn resolve_edit(&self, to: &str, accept: bool) -> Result<(), String> {
        let inbox = &self.observation.inbox;
        let c = lock(inbox).pending.iter().find(|c| c.to == to).cloned().ok_or("Suggestion is no longer available")?;
        if accept {
            self.change_vocabulary(|v| {
                let id = v.add(&c.to, VocabSource::Manual, now_ms())?;
                v.set_sounds_like(&id, &[c.from]).map(|_| ())
            })?
            .map_err(|e| e.to_string())?;
        }
        lock(inbox).dismiss(to);
        self.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_an_accepted_suggestion_changes_the_vocabulary_transaction() {
        let temp = tempfile::tempdir().unwrap();
        let (recorder, _) = crate::platform::audio::Recorder::deferred();
        let mut shared = super::super::test_shared(&recorder);
        Arc::get_mut(&mut shared).unwrap().store = crate::storage::Store::new(temp.path());
        let offer = |from: &str, to: &str| {
            lock(&shared.observation.inbox).offer(Correction { from: from.into(), to: to.into() })
        };
        offer("sample", "Example");
        shared.resolve_edit("Example", false).unwrap();
        assert!(shared.store.load_vocabulary().entries.is_empty());
        offer("or ka", "Orca");
        shared.resolve_edit("Orca", true).unwrap();
        assert!(shared.resolve_edit("Orca", true).is_err());
        let saved = shared.store.load_vocabulary();
        assert_eq!(saved.entries.len(), 1);
        assert_eq!(saved.entries[0].sounds_like, ["or ka"]);
        assert_eq!(shared.corrections().apply("or ka").text, "Orca");
        offer("mew", "New");
        shared.observation.stop(true);
        assert!(lock(&shared.observation.inbox).pending.is_empty());
    }
    #[test]
    fn dismissal_and_pending_deduplicate_for_session() {
        let mut inbox = Inbox::default();
        let offer = |name: &str| Correction { from: "mispelling".into(), to: name.into() };
        inbox.offer(offer("Spelling"));
        inbox.offer(offer("spelling"));
        assert_eq!(inbox.pending.len(), 1);
        inbox.dismiss("Spelling");
        inbox.offer(offer("SPELLING"));
        assert!(inbox.pending.is_empty());
    }

    #[test]
    fn slow_reader_does_not_block_start_or_extend_budget() {
        let (mut pending, mut reader) = Pending::channel();
        let (release, hold) = mpsc::channel();
        let (entered, ready) = mpsc::channel();
        let start = Instant::now();
        assert_eq!(BUDGET, Duration::from_millis(600));
        pending.deadline = start + Duration::from_millis(60);
        reader.deadline = pending.deadline;
        reader.app.send("code.exe".into()).unwrap();
        reader.spawn(move |_| {
            entered.send(()).unwrap();
            let _ = hold.recv_timeout(Duration::from_secs(2));
            Context { field: Some("late".into()), app: None }
        });
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        let result = pending.resolve();
        assert!(result.field.is_none());
        assert_eq!(result.app.as_deref(), Some("code.exe"));
        assert!(start.elapsed() < Duration::from_secs(1));
        release.send(()).unwrap();
    }
    #[test]
    fn a_long_recording_keeps_only_timely_results() {
        let (mut pending, reader) = Pending::channel();
        reader.tx.send(Context { field: Some("ready".into()), app: None }).unwrap();
        pending.deadline = Instant::now();
        assert_eq!(pending.resolve().field.as_deref(), Some("ready"));
    }
}

//! Per-dictation observation, never a global cache of focused field values.
use super::{Engine, Shared, lock};
use crate::app_context;
use crate::ax_observe::{self, Context, Correction, Generation};
use crate::settings::Settings;
use crate::storage::now_ms;
use crate::vocab::{VocabSource, Vocabulary, clean_sounds_like, normalize_term, term_key};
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
    #[cfg(test)]
    pub(super) fn ready(context: Context) -> Self {
        let (pending, reader) = Self::channel();
        if let Some(id) = &context.app {
            reader.app.send(id.clone()).unwrap();
        }
        reader.tx.send(context).unwrap();
        pending
    }

    // Live setup needs only the app identity. Do not wait for AX/UIA to read
    // a field that can be used only by an accepted batch fallback.
    pub(super) fn live_app(&self) -> Option<String> {
        self.app.recv_timeout(self.deadline.saturating_duration_since(Instant::now())).ok()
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

pub(super) fn formatting(
    shared: &Shared,
    settings: &Settings,
    id: Option<&str>,
) -> (bool, Option<app_context::AppCategory>) {
    let (smart, kind) = app_context::resolve(id, &settings.smart_rules, settings.smart_formatting);
    if let Some(app) = id {
        *lock(&shared.observation.recent) = Some(app.to_owned());
    }
    (smart, kind)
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
// The UI promises a replacement, not a term-only addition. Keep the exact
// displayed pair, and reject aliases shadowed by protection or an earlier rule.
#[derive(Default)]
struct AliasIndex {
    terms: std::collections::HashSet<String>,
    reserved: std::collections::HashSet<String>,
}
impl AliasIndex {
    fn new(vocabulary: &Vocabulary) -> Self {
        let mut index = Self::default();
        for entry in &vocabulary.entries {
            let key = term_key(&entry.term);
            if entry.enabled {
                index.reserved.insert(key.clone());
                index.reserved.extend(entry.sounds_like.iter().map(|s| term_key(s)));
            }
            index.terms.insert(key);
        }
        index
    }
    fn usable(&self, c: &Correction) -> bool {
        if normalize_term(&c.to).as_ref() != Some(&c.to)
            || clean_sounds_like(&c.to, std::slice::from_ref(&c.from)).as_slice() != std::slice::from_ref(&c.from)
        {
            return false;
        }
        !self.terms.contains(&term_key(&c.to)) && !self.reserved.contains(&term_key(&c.from))
    }
}

impl Inbox {
    fn offer(&mut self, c: Correction, vocabulary: &Vocabulary) {
        let index = AliasIndex::new(vocabulary);
        // Hidden cards must not reserve a target or a slot after a vocabulary edit.
        self.pending.retain(|pending| index.usable(pending));
        if !index.usable(&c) {
            return;
        }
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
                inbox.offer(c, &lock(&shared.data).vocabulary);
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
        if !items.is_empty() {
            let index = AliasIndex::new(&lock(&self.shared.data).vocabulary);
            items.retain(|c| index.usable(c));
        }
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
            // The transaction reloads the CLI's latest changes. Store writes
            // even on a domain error, so publish only a fully validated copy.
            self.change_vocabulary(|v| {
                let unavailable = "This spelling can no longer be used as a replacement.";
                if !AliasIndex::new(v).usable(&c) {
                    return Err(unavailable.to_owned());
                }
                let mut next = v.clone();
                let id = next.add(&c.to, VocabSource::Manual, now_ms()).map_err(|e| e.to_string())?;
                let alias = std::slice::from_ref(&c.from);
                let kept = next.set_sounds_like(&id, alias).map_err(|e| e.to_string())?;
                if kept.as_slice() != alias {
                    return Err(unavailable.to_owned());
                }
                *v = next;
                Ok(())
            })??;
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
            lock(&shared.observation.inbox)
                .offer(Correction { from: from.into(), to: to.into() }, &Vocabulary::default())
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
    fn no_suggestion_for_protected_or_discarded_aliases() {
        let mut v = Vocabulary::default();
        let id = v.add("Gem Voice", VocabSource::Manual, 0).unwrap();
        v.set_sounds_like(&id, &["jem voice"]).unwrap();
        let mut inbox = Inbox::default();
        for (from, to) in [
            ("gEM voice", "Gem Sound"),
            ("Jem Voice", "Gem Sound"),
            ("kubernetes", "Kubernetes"),
            ("x", "Example"),
            ("or  ka", "Orca"),
        ] {
            inbox.offer(Correction { from: from.into(), to: to.into() }, &v);
        }
        assert!(inbox.pending.is_empty());
        v.set_enabled(&id, false).unwrap();
        inbox.offer(Correction { from: "Gem Voice".into(), to: "Gem Sound".into() }, &v);
        assert_eq!(inbox.pending.len(), 1);
    }

    #[test]
    fn hidden_suggestion_yields_to_fresh_spelling_for_same_term() {
        let mut v = Vocabulary::default();
        let id = v.add("Gem", VocabSource::Manual, 0).unwrap();
        let mut inbox = Inbox::default();
        let card = |from: &str| Correction { from: from.into(), to: "GemVoice".into() };
        inbox.offer(card("gem voice"), &v);
        assert_eq!(inbox.pending.len(), 1);
        v.set_sounds_like(&id, &["Gem Voice"]).unwrap();
        assert!(!AliasIndex::new(&v).usable(&inbox.pending[0]));

        inbox.offer(card("jem voice"), &v);
        assert_eq!(inbox.pending.len(), 1);
        assert_eq!(inbox.pending[0].from, "jem voice");
        assert!(AliasIndex::new(&v).usable(&inbox.pending[0]));
    }

    #[test]
    fn hidden_suggestion_releases_capacity_in_a_full_inbox() {
        let mut v = Vocabulary::default();
        let mut inbox = Inbox::default();
        let card = |i| Correction { from: format!("alias {i}"), to: format!("Term {i}") };
        for i in 0..=50 {
            inbox.offer(card(i), &v);
        }
        assert_eq!(inbox.pending.len(), 50);
        assert_eq!(inbox.pending[49].to, "Term 49");
        v.add("Term 0", VocabSource::Manual, 0).unwrap();
        inbox.offer(card(50), &v);
        assert_eq!(inbox.pending.len(), 50);
        assert_eq!(inbox.pending[0].to, "Term 1");
        assert_eq!(inbox.pending[49].to, "Term 50");
    }

    #[test]
    fn stale_add_rechecks_protection_and_keeps_disk_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let (recorder, _) = crate::platform::audio::Recorder::deferred();
        let mut shared = super::super::test_shared(&recorder);
        Arc::get_mut(&mut shared).unwrap().store = crate::storage::Store::new(temp.path());
        lock(&shared.observation.inbox)
            .offer(Correction { from: "gem voice".into(), to: "Gem Sound".into() }, &Vocabulary::default());
        let (before, _) =
            shared.store.update_vocabulary(|v| v.add("Gem Voice", VocabSource::Manual, 0).unwrap()).unwrap();
        assert!(shared.resolve_edit("Gem Sound", true).is_err());
        assert_eq!(shared.store.load_vocabulary(), before);
        // Simulate a stale card produced by an earlier version.
        lock(&shared.observation.inbox).pending.push(Correction { from: "kubernetes".into(), to: "Kubernetes".into() });
        assert!(shared.resolve_edit("Kubernetes", true).is_err());
        assert_eq!(shared.store.load_vocabulary(), before);
    }

    #[test]
    fn dismissal_and_pending_deduplicate_for_session() {
        let mut inbox = Inbox::default();
        let offer = |name: &str| Correction { from: "mispelling".into(), to: name.into() };
        inbox.offer(offer("Spelling"), &Vocabulary::default());
        inbox.offer(offer("spelling"), &Vocabulary::default());
        assert_eq!(inbox.pending.len(), 1);
        inbox.dismiss("Spelling");
        inbox.offer(offer("SPELLING"), &Vocabulary::default());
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
    fn live_app_precedes_field_and_only_fallback_consumes_it() {
        let (pending, reader) = Pending::channel();
        reader.app.send("code.exe".into()).unwrap();
        assert_eq!(pending.live_app().as_deref(), Some("code.exe"));
        reader.tx.send(Context { field: Some("for fallback".into()), app: Some("code.exe".into()) }).unwrap();
        assert_eq!(pending.resolve().field.as_deref(), Some("for fallback"));
    }
    #[test]
    fn a_long_recording_keeps_only_timely_results() {
        let (mut pending, reader) = Pending::channel();
        reader.tx.send(Context { field: Some("ready".into()), app: None }).unwrap();
        pending.deadline = Instant::now();
        assert_eq!(pending.resolve().field.as_deref(), Some("ready"));
    }
}

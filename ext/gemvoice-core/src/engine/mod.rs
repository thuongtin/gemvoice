//! The app engine: dictation (hotkey, recorder, Gemini, paste), file
//! transcription and the persisted data, behind a synchronous API the
//! native bridge exposes to the UI.
//!
//! One dictation thread ([`runner`]) owns the state machine; every other
//! call only reads or edits shared data. Each change bumps [`Engine::version`]
//! so the UI knows when to take a new [`Snapshot`].

mod diag;
mod files;
mod runner;
mod transcriber;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::json;

pub use files::{FileResult, FileView};

use crate::debug_log;
use crate::gemini::{Client, ClientConfig, GeminiError};
use crate::hex_import;
use crate::history::{History, HistoryEntry};
use crate::hotkey::KeyInput;
use crate::keychain::{self, KeySource};
use crate::platform::audio::{self, Levels, MicInfo, Recorder, list_inputs};
use crate::platform::key_tap::KeyTap;
use crate::platform::paste::{self, PasteOutcome};
use crate::platform::{login, permissions};
use crate::settings::{HudPosition, Settings};
use crate::sounds_like::Corrections;
use crate::state_machine::Phase;
use crate::storage::{Store, now_ms};
use crate::transcribe::Outcome;
use crate::vocab::{ImportSummary, MAX_TERMS, VocabEntry, VocabSource, Vocabulary};

/// Messages for the dictation thread.
enum Command {
    Key(KeyInput, Instant),
    TapInterrupted(crate::hotkey::Modifiers),
    Opened { session: u64, result: Result<audio::Opened, String> },
    MissingKey(u64),
    MonitorFailed(Arc<AtomicBool>, String),
    Start,
    Stop,
    Toggle,
    Cancel(Instant),
    Transcribed { session: u64, result: Box<Result<Outcome, GeminiError>> },
    Pasted { session: u64, outcome: PasteOutcome },
    SettingsChanged,
    CaptureHotkey(bool),
    Monitor(bool),
    Shutdown,
}

/// Live dictation state.
#[derive(Debug, Clone)]
struct View {
    phase: Phase,
    session: u64,
    recording_started: Option<Instant>,
    capturing_hotkey: bool,
    monitoring: bool,
    device: Option<String>,
    error: Option<String>,
    message: Option<String>,
    file: FileView,
    file_cancel: Option<Arc<AtomicBool>>,
    #[cfg(target_os = "macos")]
    replay: Option<(Instant, Arc<AtomicBool>)>,
    /// This dictation streams to the Live API.
    live: bool,
    live_text: LiveText,
}

/// What the Live API has heard so far in this dictation.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LiveText {
    pub text: String,
    /// Characters at the start of `text` the server has finalized.
    pub committed_chars: usize,
}

impl Default for View {
    fn default() -> Self {
        View {
            phase: Phase::Idle,
            session: 0,
            recording_started: None,
            capturing_hotkey: false,
            monitoring: false,
            device: None,
            error: None,
            message: None,
            file: FileView::default(),
            file_cancel: None,
            #[cfg(target_os = "macos")]
            replay: None,
            live: false,
            live_text: LiveText::default(),
        }
    }
}

struct Data {
    settings: Settings,
    history: History,
    vocabulary: Vocabulary,
}

struct Shared {
    store: Store,
    data: Mutex<Data>,
    view: Mutex<View>,
    version: AtomicU64,
    wake: OnceLock<Box<dyn Fn() + Send + Sync>>,
    levels: Arc<Levels>,
    history_writer: Mutex<()>,
    /// One client (and so one TLS connection pool) for every request; it is
    /// rebuilt only after the key changes or is rejected.
    client: Mutex<Option<CachedClient>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How long a resolved key is trusted before the Keychain is read again.
const KEY_RECHECK: Duration = Duration::from_secs(30);

/// A pooled client with the key it was built from.
struct CachedClient {
    client: Arc<Client>,
    secret: String,
    checked: Instant,
}

/// Returns the cached client while its key is fresh or unchanged, and builds
/// a new one (a new connection pool) when the key changed or none is cached.
fn refresh_client(
    slot: &mut Option<CachedClient>,
    now: Instant,
    resolve: impl FnOnce() -> Result<Option<String>, keychain::KeyError>,
) -> Result<Arc<Client>, GeminiError> {
    if let Some(cached) = slot.as_ref()
        && now.saturating_duration_since(cached.checked) < KEY_RECHECK
    {
        return Ok(cached.client.clone());
    }
    let secret = match resolve() {
        Ok(Some(secret)) => secret,
        Ok(None) => {
            // An explicit deletion from another process is not a read failure.
            *slot = None;
            return Err(GeminiError::MissingKey);
        }
        Err(_) => {
            let cached = slot.as_mut().ok_or(GeminiError::MissingKey)?;
            cached.checked = now;
            return Ok(cached.client.clone());
        }
    };
    if let Some(cached) = slot.as_mut()
        && cached.secret == secret
    {
        cached.checked = now;
        return Ok(cached.client.clone());
    }
    let client = Arc::new(Client::new(secret.clone(), ClientConfig::default())?);
    *slot = Some(CachedClient { client: client.clone(), secret, checked: now });
    Ok(client)
}

impl Shared {
    #[cfg(target_os = "macos")]
    fn cancel_replay(&self, at: Instant) {
        // A queued Escape or Cancel may predate the current replay.
        if let Some((started, token)) = &lock(&self.view).replay
            && *started <= at
        {
            token.store(true, Ordering::Release);
        }
    }

    fn bump(&self) {
        self.version.fetch_add(1, Ordering::SeqCst);
    }

    /// Publishes a change that is not a view edit (the key tap came up or went away).
    fn notify(&self) {
        self.bump();
        if let Some(wake) = self.wake.get() {
            wake();
        }
    }

    fn update_view(&self, f: impl FnOnce(&mut View)) {
        self.update_view_if(|view| {
            f(view);
            true
        });
    }

    fn update_view_if(&self, f: impl FnOnce(&mut View) -> bool) {
        {
            let mut view = lock(&self.view);
            if !f(&mut view) {
                return;
            }
            self.bump();
        }
        if let Some(wake) = self.wake.get() {
            wake();
        }
    }

    fn snapshot(&self, version: u64, key_tap_active: bool) -> Snapshot {
        let view = lock(&self.view).clone();
        let data = lock(&self.data);
        let meter = view.meter(&self.levels);
        Snapshot {
            version,
            phase: view.phase.as_str(),
            #[cfg(target_os = "macos")]
            replaying: view.replay.is_some(),
            #[cfg(windows)]
            replaying: false,
            elapsed_ms: meter.elapsed_ms,
            rms_dbfs: meter.rms_dbfs,
            peak_dbfs: meter.peak_dbfs,
            live: view.live,
            live_text: meter.live_text,
            capturing_hotkey: view.capturing_hotkey,
            monitoring: view.monitoring,
            device: view.device,
            error: view.error,
            message: view.message,
            hotkey_label: data.settings.hotkey.label(),
            key_tap_active,
            hud_position: data.settings.hud_position,
            latest: data.history.entries.first().cloned(),
            history_count: data.history.entries.len(),
            total_cost_usd: data.history.total_cost(),
            vocabulary_active: data.vocabulary.entries.iter().filter(|e| e.enabled).count(),
            vocabulary_total: data.vocabulary.entries.len(),
            file: view.file,
        }
    }

    fn settings(&self) -> Settings {
        lock(&self.data).settings.clone()
    }

    /// The shared client. The key is read again after `KEY_RECHECK`, so a
    /// key saved from another instance or the CLI is picked up.
    fn client(&self) -> Result<Arc<Client>, GeminiError> {
        refresh_client(&mut lock(&self.client), Instant::now(), || match keychain::from_keychain() {
            Ok(key) => Ok(key.or_else(keychain::from_env).map(|k| k.secret)),
            Err(e) => keychain::from_env().map(|k| Some(k.secret)).ok_or(e),
        })
    }

    /// Only the audio owner calls this. An OS authorization prompt can be
    /// outstanding indefinitely. Never join that read during cancel or quit,
    /// and never queue another reader behind it on repeated shortcut presses.
    fn preflight_client(self: &Arc<Self>, cancelled: &AtomicBool) -> Option<Arc<Client>> {
        let shared = self.clone();
        self.preflight_with(cancelled, move || shared.client().ok())
    }

    fn preflight_with(
        &self,
        cancelled: &AtomicBool,
        resolve: impl FnOnce() -> Option<Arc<Client>> + Send + 'static,
    ) -> Option<Arc<Client>> {
        const POLL: Duration = Duration::from_millis(20);
        while !cancelled.load(Ordering::Acquire) {
            match self.client.try_lock() {
                Ok(slot) => {
                    if let Some(cached) = slot.as_ref()
                        && cached.checked.elapsed() < KEY_RECHECK
                    {
                        return Some(cached.client.clone());
                    }
                    break;
                }
                Err(std::sync::TryLockError::Poisoned(_)) => break,
                Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(POLL),
            }
        }
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("gemvoice-key-read".into())
            .spawn(move || {
                let _ = tx.send(resolve());
            })
            .ok()?;
        while !cancelled.load(Ordering::Acquire) {
            match rx.recv_timeout(POLL) {
                Ok(client) => return client,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        None
    }

    /// Forgets the cached client so the next request reads the key again.
    fn drop_client(&self) {
        *lock(&self.client) = None;
    }

    /// Only the rejected pool can be evicted. A late error from a cancelled
    /// file job must not invalidate a replacement key or block the runner.
    fn with_client<T>(&self, work: impl FnOnce(&Client) -> Result<T, GeminiError>) -> Result<T, GeminiError> {
        let client = self.client()?;
        let result = work(&client);
        if matches!(
            &result,
            Err(GeminiError::InvalidKey(_) | GeminiError::PermissionDenied(_) | GeminiError::MissingKey)
        ) {
            let mut slot = lock(&self.client);
            if slot.as_ref().is_some_and(|cached| Arc::ptr_eq(&cached.client, &client)) {
                *slot = None;
            }
        }
        result
    }

    fn active_terms(&self) -> Vec<String> {
        lock(&self.data).vocabulary.active_terms()
    }

    fn corrections(&self) -> Corrections {
        lock(&self.data).vocabulary.corrections()
    }

    fn change_settings(&self, f: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
        let mut data = lock(&self.data);
        let mut next = data.settings.clone();
        f(&mut next);
        let next = next.normalized();
        self.store.save_settings(&next).map_err(|e| format!("Could not save settings: {e}"))?;
        data.settings = next.clone();
        drop(data);
        self.bump();
        Ok(next)
    }

    /// Applies `f` to the latest vocabulary on disk (the CLI may have
    /// changed it since the app loaded it) and keeps the result.
    fn change_vocabulary<T>(&self, f: impl FnOnce(&mut Vocabulary) -> T) -> Result<T, String> {
        let mut data = lock(&self.data);
        let (next, out) = self.store.update_vocabulary(f).map_err(|e| format!("Could not save the vocabulary: {e}"))?;
        data.vocabulary = next;
        drop(data);
        self.notify();
        Ok(out)
    }

    fn change_history<T>(&self, f: impl FnOnce(&mut History, usize) -> T) -> Result<T, String> {
        // Serialize writers, but let the HUD and the hotkey read settings
        // during JSON encoding and fsync of a potentially large history.
        let writer = lock(&self.history_writer);
        let data = lock(&self.data);
        let limit = data.settings.history_limit;
        let mut next = data.history.clone();
        drop(data);
        let out = f(&mut next, limit);
        self.store.save_history(&next).map_err(|e| format!("Could not save history: {e}"))?;
        lock(&self.data).history = next;
        drop(writer);
        self.notify();
        Ok(out)
    }

    /// Shows live words without a version bump (the HUD's meter poll picks
    /// them up), only while `session` is the live dictation on screen: a
    /// late update of a cancelled session is dropped.
    fn set_live_text(&self, session: u64, text: LiveText) {
        let mut view = lock(&self.view);
        if view.live && view.session == session && matches!(view.phase, Phase::Recording | Phase::Transcribing) {
            view.live_text = text;
        }
    }

    fn record(&self, entry: HistoryEntry) {
        if let Err(e) = self.change_history(|h, limit| h.push(entry, limit)) {
            self.update_view(|v| v.message = Some(e));
        }
    }
}

/// Only the values that can change between engine notifications.
#[derive(Debug, PartialEq)]
pub struct Meter {
    pub elapsed_ms: u64,
    pub rms_dbfs: f32,
    pub peak_dbfs: f32,
    pub live_text: LiveText,
}

impl View {
    fn meter(&self, levels: &Levels) -> Meter {
        let live = if self.phase == Phase::Recording { self.recording_started.is_some() } else { self.monitoring };
        Meter {
            elapsed_ms: self.recording_started.map_or(0, |t| t.elapsed().as_millis() as u64),
            rms_dbfs: if live { levels.rms_dbfs() } else { crate::wav::FLOOR_DBFS },
            peak_dbfs: if live { levels.peak_dbfs() } else { crate::wav::FLOOR_DBFS },
            live_text: self.live_text.clone(),
        }
    }
}

/// What the UI renders.
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub version: u64,
    pub phase: &'static str,
    /// A cancellable Paste Last delivery, independent of the dictation phase.
    pub replaying: bool,
    pub elapsed_ms: u64,
    pub rms_dbfs: f32,
    pub peak_dbfs: f32,
    /// The dictation on screen streams to the Live API.
    pub live: bool,
    pub live_text: LiveText,
    pub capturing_hotkey: bool,
    pub monitoring: bool,
    pub device: Option<String>,
    pub error: Option<String>,
    pub message: Option<String>,
    pub hotkey_label: String,
    pub key_tap_active: bool,
    pub hud_position: HudPosition,
    pub latest: Option<HistoryEntry>,
    pub history_count: usize,
    pub total_cost_usd: f64,
    pub vocabulary_active: usize,
    pub vocabulary_total: usize,
    pub file: FileView,
}

/// Where the API key comes from, masked.
#[derive(Debug, Clone, Serialize)]
pub struct KeyStatus {
    pub source: Option<&'static str>,
    pub masked: Option<String>,
}

/// Replay runs independently of the dictation phase. The Arc identity is
/// its generation: an old completion must never disarm a newer replay.
#[cfg(target_os = "macos")]
struct Replay {
    shared: Arc<Shared>,
    cancel: Arc<AtomicBool>,
}

#[cfg(target_os = "macos")]
impl Replay {
    fn register(shared: Arc<Shared>) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        shared.update_view(|view| {
            if let Some((_, previous)) = view.replay.replace((Instant::now(), cancel.clone())) {
                previous.store(true, Ordering::Release);
            }
        });
        Self { shared, cancel }
    }

    fn finish(&self, message: Option<&str>) {
        self.shared.update_view_if(|view| {
            if !view.replay.as_ref().is_some_and(|(_, token)| Arc::ptr_eq(token, &self.cancel)) {
                return false;
            }
            view.replay = None;
            if let Some(message) = message {
                view.message = Some(message.into());
            }
            true
        });
    }
}

#[cfg(target_os = "macos")]
impl Drop for Replay {
    fn drop(&mut self) {
        // Covers a failed spawn or unwind before the delivery callback.
        self.finish(None);
    }
}

/// The running engine; dropping it stops the threads.
pub struct Engine {
    shared: Arc<Shared>,
    commands: Sender<Command>,
    tap: KeyTap,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").field("tap", &self.tap).finish_non_exhaustive()
    }
}

impl Engine {
    /// Loads the data in `store` and starts the dictation and key threads.
    pub fn start(store: Store) -> Engine {
        let recorder = Recorder::new();
        let data = Data {
            settings: store.load_settings(),
            history: store.load_history(),
            vocabulary: store.load_vocabulary(),
        };
        diag::startup(store.dir(), &data);
        // Counts and codes that tell an end without a word apart (see the module).
        #[cfg(windows)]
        crate::platform::diagnostics::start();
        let shared = Arc::new(Shared {
            store,
            data: Mutex::new(data),
            view: Mutex::new(View::default()),
            version: AtomicU64::new(1),
            wake: OnceLock::new(),
            levels: recorder.levels().clone(),
            history_writer: Mutex::new(()),
            client: Mutex::new(None),
        });
        let (tx, rx) = mpsc::channel();
        let runner = runner::Runner::new(shared.clone(), tx.clone(), recorder);
        let thread = std::thread::Builder::new().name("gemvoice-dictation".into()).spawn(move || runner.run(&rx)).ok();
        let key_tx = tx.clone();
        let tap_shared = shared.clone();
        let tap = KeyTap::start(
            Arc::new(move |input| {
                let _ = key_tx.send(Command::Key(input, Instant::now()));
            }),
            Arc::new(move || tap_shared.notify()),
            {
                let tx = tx.clone();
                Arc::new(move |flags| {
                    let _ = tx.send(Command::TapInterrupted(flags));
                })
            },
        );
        Engine { shared, commands: tx, tap, thread: Mutex::new(thread) }
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Install one non-blocking notifier for the UI. Read the latest
    /// snapshot on the UI executor, never from this callback.
    pub fn on_view_change(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.shared.wake.set(Box::new(wake));
    }

    /// The main-queue presentation path needs no history, file or level data.
    pub fn hud_state(&self) -> (Phase, HudPosition) {
        let position = lock(&self.shared.data).settings.hud_position;
        let phase = lock(&self.shared.view).phase;
        (phase, position)
    }

    /// Increases on every change.
    pub fn version(&self) -> u64 {
        self.shared.version.load(Ordering::SeqCst)
    }

    /// Feeds a key through the key listener thread as if it was pressed
    /// (spike harness only; no key reaches any other app).
    #[cfg(all(windows, feature = "test-hooks"))]
    pub fn simulate_key(&self, vk: u32, down: bool) -> bool {
        self.tap.simulate(vk, down)
    }

    /// Whether the key listener is installed. It can come up on its own
    /// thread (Input Monitoring granted later) without a version bump, so
    /// pollers compare it separately.
    pub fn key_tap_active(&self) -> bool {
        self.tap.is_active()
    }

    /// Skip the history, vocabulary and file exports on every 50 ms tick.
    /// The version is checked under the same lock as phase transitions.
    pub fn meter(&self, version: u64) -> Option<Meter> {
        let view = lock(&self.shared.view);
        (self.version() == version).then(|| view.meter(&self.shared.levels))
    }

    /// The current state with live levels.
    pub fn snapshot(&self) -> Snapshot {
        // Read the version first. A concurrent edit may cause one extra
        // refresh, never a stale view tagged with a newer version.
        self.shared.snapshot(self.version(), self.key_tap_active())
    }

    /// Starts recording (as the hotkey would).
    pub fn start_dictation(&self) {
        self.send(Command::Start);
    }

    /// Stops recording and transcribes.
    pub fn stop_dictation(&self) {
        self.send(Command::Stop);
    }

    /// Starts or stops.
    pub fn toggle_dictation(&self) {
        self.send(Command::Toggle);
    }

    /// Cancels dictation or active replay, or dismisses an error.
    pub fn cancel_dictation(&self) {
        self.send(Command::Cancel(Instant::now()));
    }

    /// Clears the status message.
    pub fn dismiss_message(&self) {
        self.shared.update_view(|v| v.message = None);
    }

    /// The saved settings.
    pub fn settings(&self) -> Settings {
        self.shared.settings()
    }

    /// Saves `settings` (normalized); returns what was stored.
    pub fn update_settings(&self, settings: Settings) -> Result<Settings, String> {
        let saved = self.shared.change_settings(|s| *s = settings)?;
        debug_log::set_enabled(saved.debug_logging);
        debug_log::event("settings.changed", diag::settings_summary(&saved));
        self.send(Command::SettingsChanged);
        Ok(saved)
    }

    /// The next key combination pressed becomes the hotkey (Esc aborts).
    pub fn capture_hotkey(&self, on: bool) {
        self.send(Command::CaptureHotkey(on));
    }

    /// Keeps the microphone open for the level meter while idle.
    pub fn set_monitor(&self, on: bool) {
        self.send(Command::Monitor(on));
    }

    /// History entries matching `query`, newest first.
    pub fn history(&self, query: &str) -> Vec<HistoryEntry> {
        lock(&self.shared.data).history.search(query).into_iter().cloned().collect()
    }

    /// Home already shows the latest entry and needs only the next three.
    pub fn earlier_entries(&self) -> Vec<HistoryEntry> {
        lock(&self.shared.data).history.earlier().to_vec()
    }

    /// Deletes one history entry.
    pub fn delete_history(&self, id: &str) -> Result<bool, String> {
        self.shared.change_history(|h, _| h.remove(id))
    }

    /// Deletes every history entry.
    pub fn clear_history(&self) -> Result<(), String> {
        self.shared.change_history(|h, _| h.entries.clear())
    }

    /// Puts `text` on the clipboard.
    pub fn copy_text(&self, text: &str) -> bool {
        paste::copy(text)
    }

    /// Pastes the most recent transcript into the focused app.
    pub fn paste_last(&self) -> Result<(), String> {
        let text = lock(&self.shared.data)
            .history
            .last_transcript()
            .map(str::to_owned)
            .ok_or_else(|| "There is no transcript yet".to_owned())?;
        let settings = self.settings();
        let shared = self.shared.clone();
        #[cfg(target_os = "macos")]
        let replay = Replay::register(shared.clone());
        std::thread::Builder::new()
            .name("gemvoice-paste-last".into())
            .spawn(move || {
                let chars = text.chars().count();
                #[cfg(windows)]
                paste::arm(crate::platform::focus::capture());
                let done = |outcome| {
                    debug_log::event("paste.last", json!({ "outcome": outcome, "chars": chars }));
                    #[cfg(not(windows))]
                    let message = match outcome {
                        PasteOutcome::Pasted => "Pasted the last transcript",
                        PasteOutcome::Copied => "Copied the last transcript; allow Accessibility to paste",
                        other => paste::message(other, true),
                    };
                    #[cfg(windows)]
                    let message = paste::last_message(outcome);
                    // Disarm at delivery, before a delayed clipboard restore.
                    #[cfg(target_os = "macos")]
                    replay.finish(Some(message));
                    #[cfg(windows)]
                    shared.update_view(|v| v.message = Some(message.into()));
                };
                #[cfg(target_os = "macos")]
                paste::deliver_cancellable(&text, true, settings.restore_clipboard, &replay.cancel, done);
                #[cfg(windows)]
                paste::deliver(&text, true, settings.restore_clipboard, done);
            })
            .map_err(|_| "Could not start paste worker".to_owned())?;
        Ok(())
    }

    /// Vocabulary entries matching `query`.
    pub fn vocabulary(&self, query: &str) -> Vec<VocabEntry> {
        lock(&self.shared.data).vocabulary.search(query).into_iter().cloned().collect()
    }

    /// The vocabulary limit of the API.
    pub fn vocabulary_limit(&self) -> usize {
        MAX_TERMS
    }

    /// Adds a term; returns its id.
    pub fn add_term(&self, term: &str) -> Result<String, String> {
        self.shared.change_vocabulary(|v| v.add(term, VocabSource::Manual, now_ms()))?.map_err(|e| e.to_string())
    }

    /// Renames a term.
    pub fn rename_term(&self, id: &str, term: &str) -> Result<(), String> {
        self.shared.change_vocabulary(|v| v.rename(id, term))?.map_err(|e| e.to_string())
    }

    /// Enables or disables a term.
    pub fn set_term_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        self.shared.change_vocabulary(|v| v.set_enabled(id, enabled))?.map_err(|e| e.to_string())
    }

    /// Removes a term.
    pub fn remove_term(&self, id: &str) -> Result<(), String> {
        self.shared.change_vocabulary(|v| v.remove(id))?.map_err(|e| e.to_string())
    }

    /// Imports the vocabulary of Hex (read-only access to its settings file).
    pub fn import_hex(&self) -> Result<ImportSummary, String> {
        let path = hex_import::default_path().ok_or_else(|| "No home directory".to_owned())?;
        let hex = hex_import::read(&path).map_err(|e| e.to_string())?;
        let summary = self.shared.change_vocabulary(|v| v.import(hex.terms, VocabSource::Hex, now_ms()))?;
        debug_log::event(
            "vocabulary.import_hex",
            json!({
                "added": summary.added,
                "duplicates": summary.duplicates,
                "invalid": summary.invalid,
                "over_limit": summary.over_limit,
                "spellings_added": summary.spellings_added,
            }),
        );
        Ok(summary)
    }

    /// Replaces a term's "sounds like" spellings; returns the kept ones.
    pub fn set_term_sounds_like(&self, id: &str, spellings: &[String]) -> Result<Vec<String>, String> {
        self.shared.change_vocabulary(|v| v.set_sounds_like(id, spellings))?.map_err(|e| e.to_string())
    }

    /// Transcribes a file in the background; progress and result land in
    /// [`Snapshot::file`].
    pub fn transcribe_file(&self, path: &str, diarize: bool) -> Result<(), String> {
        files::start(&self.shared, path, diarize)
    }

    /// Cancels the running file transcription. The screen frees up at once;
    /// the worker finishes its network call and cleanup in the background
    /// and then drops its result.
    pub fn cancel_file(&self) {
        files::cancel(&self.shared);
    }

    /// Checks the API key against the model endpoint.
    pub fn test_connection(&self) -> Result<String, String> {
        let result = self.shared.with_client(Client::test_connection);
        debug_log::event(
            "gemini.test_connection",
            json!({ "ok": result.is_ok(), "error": result.as_ref().err().map(GeminiError::code) }),
        );
        result.map(|name| format!("Connected: {name}")).map_err(|e| e.to_string())
    }

    /// Where the key comes from (never the key itself).
    pub fn key_status(&self) -> KeyStatus {
        match keychain::resolve() {
            Some(key) => KeyStatus {
                source: Some(match key.source {
                    KeySource::Keychain => "keychain",
                    KeySource::Environment => "environment",
                }),
                masked: Some(keychain::mask(&key.secret)),
            },
            None => KeyStatus { source: None, masked: None },
        }
    }

    /// Validates and stores the key in the Keychain; returns it masked.
    pub fn save_key(&self, raw: &str) -> Result<String, String> {
        let saved = keychain::save(raw).map_err(|e| e.to_string());
        debug_log::event("key.save", json!({ "ok": saved.is_ok() }));
        let masked = saved?;
        self.shared.drop_client();
        self.shared.bump();
        Ok(masked)
    }

    /// Removes the key from the Keychain.
    pub fn clear_key(&self) -> Result<(), String> {
        keychain::clear().map_err(|e| e.to_string())?;
        debug_log::event("key.clear", serde_json::Value::Null);
        self.shared.drop_client();
        self.shared.bump();
        Ok(())
    }

    /// Current privacy permissions.
    pub fn permissions(&self) -> permissions::Permissions {
        permissions::check()
    }

    /// Opens a System Settings pane (`microphone`, `accessibility`,
    /// `input_monitoring`), first asking macOS where a prompt exists.
    pub fn open_permission(&self, pane: &str) -> Result<(), String> {
        let pane = permissions::Pane::parse(pane).ok_or_else(|| format!("Unknown pane {pane}"))?;
        debug_log::event("permissions.open", json!({ "pane": format!("{pane:?}"), "before": permissions::check() }));
        match pane {
            permissions::Pane::Microphone => permissions::request_microphone(),
            permissions::Pane::InputMonitoring => {
                permissions::request_input_monitoring();
            }
            permissions::Pane::Accessibility => {
                #[cfg(target_os = "macos")]
                permissions::request_post_access();
            }
            #[cfg(windows)]
            permissions::Pane::StartupApps => {}
        }
        permissions::open(pane).map_err(|e| e.to_string())
    }

    /// Input devices, default first.
    pub fn microphones(&self) -> Vec<MicInfo> {
        list_inputs()
    }

    /// The diagnostics folder.
    pub fn log_dir(&self) -> std::path::PathBuf {
        debug_log::dir().unwrap_or_else(|| self.shared.store.dir().join("logs"))
    }

    /// Records a diagnostic event from the UI layer.
    pub fn log_event(&self, name: &str, fields: serde_json::Value) {
        debug_log::event(name, fields);
    }

    /// Whether the app starts at login.
    pub fn launch_at_login(&self) -> bool {
        login::enabled()
    }

    /// Registers or unregisters the login item and saves the choice.
    pub fn set_launch_at_login(&self, enable: bool) -> Result<(), String> {
        let result = login::set_enabled(enable);
        debug_log::event("login_item.set", json!({ "enable": enable, "error": result.as_ref().err() }));
        result?;
        self.shared.change_settings(|s| s.launch_at_login = enable).map(|_| ())
    }
}

impl Engine {
    /// Stops the dictation thread, which restores ducked volume and closes
    /// the microphone, waiting at most `limit`. The app calls it when it
    /// quits, since a static engine is never dropped; later calls do nothing.
    pub fn shutdown(&self, limit: Duration) {
        let Some(thread) = lock(&self.thread).take() else {
            return;
        };
        debug_log::event("app.stop", serde_json::Value::Null);
        #[cfg(target_os = "macos")]
        self.shared.cancel_replay(Instant::now());
        self.tap.request_stop();
        self.cancel_file();
        self.send(Command::Shutdown);
        let deadline = Instant::now() + limit;
        while (!thread.is_finished() || !self.tap.stopped()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if thread.is_finished() {
            let _ = thread.join();
        } else {
            debug_log::event("app.stop_timeout", json!({ "limit_ms": limit.as_millis() }));
        }
        if !self.tap.stopped() {
            debug_log::event("keytap.stop_timeout", serde_json::Value::Null);
        }
        // Let an in-flight direct write finish or cancel before quitting.
        #[cfg(windows)]
        if !paste::finish_for_quit(Duration::from_secs(5)) {
            debug_log::event("paste.quit_timeout", serde_json::Value::Null);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown(Duration::from_secs(5));
    }
}

#[cfg(test)]
fn test_shared(recorder: &Recorder) -> Arc<Shared> {
    Arc::new(Shared {
        store: Store::new("unused"),
        data: Mutex::new(Data {
            // Live dictation has its own tests; these drive the runner offline.
            settings: Settings { dictation_mode: crate::settings::DictationMode::Batch, ..Default::default() },
            history: Default::default(),
            vocabulary: Default::default(),
        }),
        view: Mutex::new(View::default()),
        version: 1.into(),
        levels: recorder.levels().clone(),
        history_writer: Mutex::new(()),
        wake: OnceLock::new(),
        client: Mutex::new(None),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(slot: &mut Option<CachedClient>, now: Instant, key: &str) -> Arc<Client> {
        refresh_client(slot, now, || Ok(Some(key.to_string()))).unwrap()
    }

    #[test]
    fn a_fresh_client_is_reused_without_reading_the_key() {
        let mut slot = None;
        let start = Instant::now();
        let first = fresh(&mut slot, start, "k1");
        let again = refresh_client(&mut slot, start + Duration::from_secs(1), || panic!("no read")).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
    }

    #[test]
    fn an_unchanged_key_keeps_the_connection_after_the_recheck() {
        let mut slot = None;
        let start = Instant::now();
        let first = fresh(&mut slot, start, "k1");
        let later = fresh(&mut slot, start + KEY_RECHECK + Duration::from_secs(1), "k1");
        assert!(Arc::ptr_eq(&first, &later));
    }

    #[test]
    fn a_rotated_key_builds_a_new_client_and_an_unreadable_key_keeps_it() {
        let mut slot = None;
        let start = Instant::now();
        let first = fresh(&mut slot, start, "k1");
        let due = start + KEY_RECHECK + Duration::from_secs(1);
        let second = fresh(&mut slot, due, "k2");
        assert!(!Arc::ptr_eq(&first, &second));
        let unreadable =
            refresh_client(&mut slot, due + KEY_RECHECK + Duration::from_secs(1), || Err(keychain::KeyError::Empty))
                .unwrap();
        assert!(Arc::ptr_eq(&second, &unreadable), "an unreadable key keeps the client");
        assert!(matches!(refresh_client(&mut slot, due + KEY_RECHECK * 3, || Ok(None)), Err(GeminiError::MissingKey)));
        assert!(slot.is_none());
        let mut empty = None;
        assert!(matches!(
            refresh_client(&mut empty, due, || Err(keychain::KeyError::Empty)),
            Err(GeminiError::MissingKey)
        ));
    }
}

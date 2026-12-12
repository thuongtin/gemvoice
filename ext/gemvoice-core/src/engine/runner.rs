//! The dictation thread: owns the state machine, the hotkey matcher, the
//! recorder and ducking, and reacts to key events, UI commands and worker
//! results. Workers (transcription, paste) report back through the same
//! channel and their results are checked against the session, so a late
//! answer of a cancelled dictation is dropped.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use serde_json::json;

use super::{Command, Shared};
use crate::debug_log;
use crate::dictation::{Action, action_for, escape_cancels};
use crate::gemini::{GeminiError, Mode, TranscribeOptions};
use crate::history::EntryKind;
use crate::hotkey::{Capture, CaptureStep, HotkeyEvent, KEY_ESCAPE, KeyInput, Matcher};
use crate::platform::audio::{MAX_RECORDING_SECS, Open, Opened, Recorder, Recording};
use crate::platform::ducking::{Ducker, Journal};
use crate::platform::paste::{self, PasteOutcome};
use crate::settings::{HotkeyMode, PasteMethod};
use crate::state_machine::{Event, Machine, Phase};
use crate::storage::now_ms;
use crate::transcribe::Outcome;
use crate::wav::{Rejection, SilenceGate, dictation_wav, duration_ms, peak_dbfs, rms_dbfs};

/// How long an error stays on screen before returning to idle.
const ERROR_HOLD: Duration = Duration::from_secs(5);

const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs the transcription body; a panic becomes an error so the phase can
/// never stay stuck in Transcribing waiting for a result that will not come.
fn guard_transcription(work: impl FnOnce() -> Result<Outcome, GeminiError>) -> Result<Outcome, GeminiError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| {
        debug_log::event("dictation.worker_panicked", serde_json::Value::Null);
        Err(GeminiError::Decode("internal error".into()))
    })
}

/// How often a live recording is checked for a dead microphone.
const RECORDING_POLL: Duration = Duration::from_millis(100);

/// The longest the runner may sleep before a timer needs service.
fn wait_for(phase: Phase, opening: Option<Duration>, error: Option<Duration>) -> Option<Duration> {
    match phase {
        Phase::Recording => Some(match opening {
            Some(elapsed) => OPEN_TIMEOUT.saturating_sub(elapsed).min(RECORDING_POLL),
            None => RECORDING_POLL,
        }),
        Phase::Error => error.map(|elapsed| ERROR_HOLD.saturating_sub(elapsed)),
        _ => None,
    }
}

pub(super) struct Runner {
    shared: Arc<Shared>,
    tx: Sender<Command>,
    machine: Machine,
    matcher: Matcher,
    held_session: Option<u64>,
    recorder: Recorder,
    duck: Ducker,
    monitor_cancel: Arc<AtomicBool>,
    opening: Option<Instant>,
    cancel: Arc<AtomicBool>,
    started: Option<Instant>,
    error_at: Option<Instant>,
    capture: Option<Capture>,
    monitor: bool,
    /// The microphone pref the open stream uses; a change reopens the mic test.
    microphone: Option<String>,
}

/// What a recording blocked by the Windows microphone privacy switches says.
#[cfg(windows)]
const MIC_DENIED: &str = "Microphone access is off in Windows Settings > Privacy & security > Microphone. Turn it on for desktop apps, then try again";

/// Whether a Windows microphone privacy switch blocks GemVoice.
#[cfg(windows)]
fn mic_blocked() -> bool {
    crate::platform::permissions::check().microphone == crate::platform::permissions::Access::Denied
}
impl Runner {
    pub(super) fn new(shared: Arc<Shared>, tx: Sender<Command>, recorder: Recorder) -> Runner {
        let settings = shared.settings();
        let hotkey = settings.hotkey;
        let microphone = settings.microphone;
        let duck = Ducker::with_journal(Journal::at(shared.store.dir().join("ducked-volume.txt")));
        Runner {
            shared,
            tx,
            machine: Machine::default(),
            matcher: Matcher::new(hotkey),
            held_session: None,
            recorder,
            duck,
            monitor_cancel: Arc::new(AtomicBool::new(false)),
            opening: None,
            cancel: Arc::new(AtomicBool::new(false)),
            started: None,
            error_at: None,
            capture: None,
            monitor: false,
            microphone,
        }
    }

    pub(super) fn run(mut self, rx: &Receiver<Command>) {
        self.sync_key_filter();
        loop {
            let received = match self.next_wait() {
                Some(wait) => rx.recv_timeout(wait),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match received {
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                // A steady stream of commands (key events) must not starve the
                // recording deadline and error timers, so they tick after each one.
                Ok(command) => {
                    self.handle(command);
                    self.tick();
                }
                Err(RecvTimeoutError::Timeout) => self.tick(),
            }
        }
        self.cancel.store(true, Ordering::Release);
        self.monitor_cancel.store(true, Ordering::Release);
        self.duck.end();
        self.recorder.discard();
    }

    /// How long the loop may sleep: `None` means block until a command
    /// arrives (idle, transcribing and pasting have nothing to time).
    fn next_wait(&self) -> Option<Duration> {
        wait_for(self.machine.phase(), self.opening.map(|t| t.elapsed()), self.error_at.map(|t| t.elapsed()))
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Key(input, at) => self.key(input, at),
            Command::TapInterrupted(flags) => {
                self.matcher.interrupt(flags);
                if self.capture.is_some() {
                    self.capture = Some(Capture::default());
                }
                if self.held_session.take() == Some(self.machine.session()) && self.machine.phase() == Phase::Recording
                {
                    self.cancel();
                }
            }
            Command::Opened { session, result } => self.opened(session, result),
            Command::MissingKey(session) => {
                if self.is_opening(session) {
                    self.fault("no_key", "Add your Gemini API key in Settings first".into());
                }
            }
            Command::MonitorFailed(token, error) => {
                if !token.load(Ordering::Acquire) {
                    self.monitor = false;
                    self.apply_monitor();
                    self.publish_with(|v| v.message = Some(error));
                }
            }
            Command::Start => self.start(Instant::now()),
            Command::Stop => self.stop(),
            Command::Toggle => match self.machine.phase() {
                Phase::Recording => self.stop(),
                Phase::Idle | Phase::Error => self.start(Instant::now()),
                _ => {}
            },
            Command::Cancel => self.cancel(),
            Command::Transcribed { session, result } => self.transcribed(session, *result),
            Command::Pasted { session, outcome } => self.pasted(session, outcome),
            Command::SettingsChanged => {
                let settings = self.shared.settings();
                if self.matcher.hotkey() != settings.hotkey {
                    self.matcher.set_hotkey(settings.hotkey);
                    self.sync_key_filter();
                }
                if self.microphone != settings.microphone {
                    self.microphone = settings.microphone;
                    if self.monitor && self.machine.phase() != Phase::Recording {
                        self.apply_monitor();
                    }
                }
                self.publish();
            }
            Command::CaptureHotkey(on) => {
                self.capture = on.then(Capture::default);
                self.sync_key_filter();
                self.publish();
            }
            Command::Monitor(on) => {
                debug_log::event("monitor", json!({ "on": on }));
                self.monitor = on;
                if self.machine.phase() != Phase::Recording {
                    self.apply_monitor();
                }
                self.publish();
            }
            Command::Shutdown => {}
        }
    }

    fn tick(&mut self) {
        let phase = self.machine.phase();
        if phase == Phase::Recording {
            if let Some(at) = self.opening {
                if at.elapsed() >= OPEN_TIMEOUT {
                    self.fault("start_timeout", "The microphone did not respond".into());
                }
            } else if self.recorder.levels().failed() {
                debug_log::event("audio.failed_while_recording", json!({ "session": self.machine.session() }));
                self.fault("mic_lost", "The microphone stopped working (disconnected?)".into());
            } else if self.started.is_some_and(|t| t.elapsed() >= Duration::from_secs(MAX_RECORDING_SECS)) {
                debug_log::event("dictation.max_length", json!({ "secs": MAX_RECORDING_SECS }));
                self.stop();
            }
        }
        if phase == Phase::Error && self.error_at.is_some_and(|t| t.elapsed() >= ERROR_HOLD) {
            let _ = self.machine.apply(Event::Reset);
            self.error_at = None;
            self.back_to_idle(None);
        }
    }

    fn key(&mut self, input: KeyInput, at: Instant) {
        if let Some(capture) = self.capture.as_mut() {
            match capture.feed(input) {
                CaptureStep::Pending => return,
                CaptureStep::Cancelled => debug_log::event("hotkey.capture_cancelled", serde_json::Value::Null),
                CaptureStep::Done(hotkey) => {
                    debug_log::event("hotkey.captured", json!({ "label": hotkey.label(), "valid": hotkey.is_valid() }));
                    if hotkey.is_valid() {
                        let _ = self.shared.change_settings(|s| s.hotkey = hotkey);
                        self.matcher.set_hotkey(hotkey);
                    }
                }
            }
            self.capture = None;
            self.sync_key_filter();
            self.publish();
            return;
        }
        let phase = self.machine.phase();
        // Windows: Escape while the text is on its way stops a write that
        // has not happened yet.
        #[cfg(windows)]
        if matches!(input, KeyInput::Down { code: KEY_ESCAPE, repeat: false, .. }) && phase == Phase::Pasting {
            debug_log::event("hotkey.escape", json!({ "phase": phase.as_str() }));
            self.cancel();
            return;
        }
        if matches!(input, KeyInput::Down { code: KEY_ESCAPE, repeat: false, .. }) && escape_cancels(phase) {
            debug_log::event("hotkey.escape", json!({ "phase": phase.as_str() }));
            self.cancel();
            return;
        }
        let mode = self.shared.settings().hotkey_mode;
        // Clicking into the target field while this Hold press is recording
        // must not throw the dictation away. A drag (Option-drag in Finder)
        // still cancels it, and a click still disarms a press that did not
        // start the recording (menu bar start) so its release stops nothing.
        if matches!(input, KeyInput::Mouse { drag: false, .. })
            && mode == HotkeyMode::Hold
            && phase == Phase::Recording
            && self.held_session == Some(self.machine.session())
        {
            return;
        }
        let Some(event) = self.matcher.feed(input) else {
            return;
        };
        let modifier_only = self.matcher.hotkey().key_code.is_none();
        let action = action_for(mode, phase, event, modifier_only);
        match action {
            Some(Action::Start) => {
                self.start(at);
                if mode == HotkeyMode::Hold {
                    self.held_session = Some(self.machine.session());
                }
            }
            Some(Action::Stop) => self.stop(),
            // A chord only cancels the Hold recording its own press started:
            // Option+Left during a menu bar recording must keep the audio.
            Some(Action::Cancel)
                if mode == HotkeyMode::Hold
                    && event == HotkeyEvent::Aborted
                    && self.held_session != Some(self.machine.session()) => {}
            Some(Action::Cancel) => self.cancel(),
            None => {}
        }
        debug_log::event(
            "hotkey.event",
            json!({
                "edge": format!("{event:?}"),
                "phase": phase.as_str(),
                "mode": format!("{mode:?}"),
                "action": action.map(|a| format!("{a:?}")),
                "hotkey": self.matcher.hotkey().label(),
            }),
        );
    }

    fn publish(&self) {
        self.publish_with(|_| {});
    }

    /// The Windows key hook keeps only the shortcut key's identity (every
    /// key while a new shortcut is recorded); tell it which. macOS's tap
    /// has no such filter.
    #[cfg(windows)]
    fn sync_key_filter(&self) {
        crate::platform::key_tap::set_filter(self.matcher.hotkey(), self.capture.is_some());
    }

    #[cfg(not(windows))]
    fn sync_key_filter(&self) {}

    fn publish_with(&self, edit: impl FnOnce(&mut super::View)) {
        let (phase, session) = (self.machine.phase(), self.machine.session());
        let started = self.started;
        let (capturing, monitoring) = (self.capture.is_some(), self.monitor);
        self.shared.update_view(|v| {
            edit(v);
            v.phase = phase;
            v.session = session;
            v.recording_started = if phase == Phase::Recording { started } else { None };
            v.capturing_hotkey = capturing;
            v.monitoring = monitoring;
        });
    }

    fn apply_monitor(&mut self) {
        self.monitor_cancel.store(true, Ordering::Release);
        if self.monitor {
            let tx = self.tx.clone();
            let token = Arc::new(AtomicBool::new(false));
            self.monitor_cancel = token.clone();
            let lost_tx = tx.clone();
            let lost_token = token.clone();
            self.recorder.open(Open {
                device: self.shared.settings().microphone,
                collect: false,
                monitor_lost: Some(Box::new(move || {
                    let _ = lost_tx.send(Command::MonitorFailed(lost_token, "The microphone stopped working".into()));
                })),
                requested: Instant::now(),
                cancelled: token.clone(),
                preflight: Box::new(|| true),
                reply: Box::new(move |result| {
                    if let Err(error) = result {
                        let _ = tx.send(Command::MonitorFailed(token, error));
                    }
                }),
            });
        } else {
            self.recorder.discard();
        }
    }

    fn back_to_idle(&mut self, message: Option<&str>) {
        self.started = None;
        self.opening = None;
        self.publish_with(|v| {
            v.error = None;
            v.message = message.map(str::to_owned);
        });
        if self.monitor {
            self.apply_monitor();
        }
    }

    fn start(&mut self, at: Instant) {
        if self.machine.apply(Event::Start).is_err() {
            return;
        }
        self.error_at = None;
        self.held_session = None;
        self.started = None;
        self.opening = Some(at);
        self.cancel = Arc::new(AtomicBool::new(false));
        // Windows inserts only into the target that had the focus now.
        #[cfg(windows)]
        paste::arm(crate::platform::focus::capture());
        self.monitor_cancel.store(true, Ordering::Release);
        // Acknowledge the press atomically. No Keychain, CoreAudio, disk
        // logging or volume work on the path to this notification.
        self.publish_with(|v| {
            v.error = None;
            v.message = None;
            v.device = None;
        });
        let published = at.elapsed();
        let session = self.machine.session();
        let tx = self.tx.clone();
        let preflight_tx = tx.clone();
        let cancelled = self.cancel.clone();
        let shared = self.shared.clone();
        self.recorder.open(Open {
            device: self.shared.settings().microphone,
            collect: true,
            monitor_lost: None,
            requested: at,
            cancelled: self.cancel.clone(),
            preflight: Box::new(move || {
                match shared.preflight_client(&cancelled) {
                    Some(client) => {
                        // Refresh the pooled connection while the user is still speaking.
                        client.warm_in_background();
                        true
                    }
                    None => {
                        if !cancelled.load(Ordering::Acquire) {
                            let _ = preflight_tx.send(Command::MissingKey(session));
                        }
                        false
                    }
                }
            }),
            reply: Box::new(move |result| {
                let _ = tx.send(Command::Opened { session, result });
            }),
        });
        debug_log::event("dictation.opening", json!({"session":session, "publish_us":published.as_micros()}));
    }

    fn is_opening(&self, session: u64) -> bool {
        self.machine.phase() == Phase::Recording && self.machine.session() == session && self.opening.is_some()
    }

    fn opened(&mut self, session: u64, result: Result<Opened, String>) {
        // Never close from a stale callback: discard was already queued
        // before the next session, which may now own a different stream.
        if !self.is_opening(session) {
            return;
        }
        self.opening = None;
        match result {
            Ok(Opened { device, playing }) => {
                self.started = Some(playing);
                self.publish_with(|v| v.device = Some(device));
                let settings = self.shared.settings();
                if settings.ducking {
                    self.duck.begin(settings.duck_percent);
                }
                debug_log::event("dictation.start", json!({"session":session,"ducking":settings.ducking}));
            }
            Err(e) => {
                #[cfg(windows)]
                if mic_blocked() {
                    self.fault("mic_denied", MIC_DENIED.into());
                    return;
                }
                self.fault("start_failed", e);
            }
        }
    }

    fn stop(&mut self) {
        if self.machine.phase() != Phase::Recording {
            return;
        }
        if self.opening.is_some() {
            self.cancel();
            return;
        }
        self.duck.end();
        let recording = self.recorder.stop();
        let held_ms = self.started.map(|t| t.elapsed().as_millis() as u64);
        let Some(recording) = recording else {
            debug_log::event("dictation.no_audio", json!({ "session": self.machine.session(), "held_ms": held_ms }));
            self.fault("no_audio", "The microphone returned no audio".into());
            return;
        };
        // Windows hands a microphone its privacy switches block over as zeros.
        #[cfg(windows)]
        if crate::platform::audio::digital_silence(&recording.mono) && mic_blocked() {
            debug_log::event("dictation.mic_denied", json!({ "session": self.machine.session() }));
            self.fault("mic_denied", MIC_DENIED.into());
            return;
        }
        let settings = self.shared.settings();
        let gate = SilenceGate { threshold_dbfs: settings.silence_threshold_dbfs, ..SilenceGate::default() };
        let verdict = gate.check(&recording.mono, recording.sample_rate);
        debug_log::event(
            "dictation.stop",
            json!({
                "session": self.machine.session(),
                "held_ms": held_ms,
                "device": recording.device,
                "sample_rate": recording.sample_rate,
                "channels": recording.channels,
                "samples": recording.mono.len(),
                "audio_ms": duration_ms(recording.mono.len(), recording.sample_rate),
                "dropped_chunks": recording.dropped_chunks,
                "rms_dbfs": rms_dbfs(&recording.mono),
                "peak_dbfs": peak_dbfs(&recording.mono),
                "threshold_dbfs": gate.threshold_dbfs,
                "voiced_ms": verdict.as_ref().ok(),
                "rejected": verdict.as_ref().err().map(|r| format!("{r:?}")),
            }),
        );
        if let Err(rejection) = verdict {
            let _ = self.machine.apply(Event::Rejected);
            let text = match rejection {
                Rejection::TooShort => "Too short, nothing was sent",
                Rejection::Silent => "No speech detected, nothing was sent",
            };
            self.back_to_idle(Some(text));
            return;
        }
        if self.machine.apply(Event::Stop).is_err() {
            return;
        }
        self.publish();
        self.spawn_transcription(recording);
    }

    fn spawn_transcription(&mut self, recording: Recording) {
        let session = self.machine.session();
        let cancel = self.cancel.clone();
        let tx = self.tx.clone();
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new().name("gemvoice-transcribe".into()).spawn(move || {
            let result = guard_transcription(move || {
                let settings = shared.settings();
                let vocabulary = shared.active_terms();
                let corrections = shared.corrections();
                let duration = duration_ms(recording.mono.len(), recording.sample_rate);
                let wav = dictation_wav(&recording.mono, recording.sample_rate);
                drop(recording);
                let options = TranscribeOptions {
                    mode: Mode::Vocabulary,
                    vocabulary,
                    language_codes: settings.language_codes.clone(),
                    smart: settings.smart_formatting,
                };
                debug_log::event(
                    "dictation.request",
                    json!({
                        "session": session,
                        "wav_bytes": wav.len(),
                        "audio_ms": duration,
                        "vocabulary_terms": options.vocabulary.len(),
                        "languages": options.language_codes,
                        "smart": options.smart,
                    }),
                );
                shared.with_client(|client| {
                    let started = Instant::now();
                    let transcript = client.transcribe_inline("audio/wav", &wav, &options, &cancel)?;
                    let latency = started.elapsed().as_millis() as u64;
                    let mut outcome = Outcome::new(transcript, Mode::Vocabulary, Some(duration), latency);
                    let replaced = outcome.correct(&corrections);
                    if replaced > 0 {
                        debug_log::event("dictation.sounds_like", json!({ "session": session, "replaced": replaced }));
                    }
                    Ok(outcome)
                })
            });
            log_result(session, &result);
            let _ = tx.send(Command::Transcribed { session, result: Box::new(result) });
        });
        if spawned.is_err() {
            self.fault("worker_start", "Could not start transcription".into());
        }
    }

    fn transcribed(&mut self, session: u64, result: Result<Outcome, GeminiError>) {
        let current = self.machine.phase() == Phase::Transcribing && self.machine.session() == session;
        if !current {
            debug_log::event(
                "dictation.stale_result",
                json!({ "session": session, "current_session": self.machine.session(), "phase": self.machine.phase().as_str() }),
            );
        }
        let outcome = match result {
            Err(GeminiError::Cancelled) => return,
            Err(e) => {
                if current {
                    self.fault(e.code(), e.to_string());
                }
                return;
            }
            Ok(outcome) => outcome,
        };
        if self.machine.apply(Event::Transcribed { session }).is_err() {
            return;
        }
        let settings = self.shared.settings();
        let entry = outcome.history_entry(EntryKind::Dictation, now_ms(), None);
        self.shared.record(entry);
        self.publish();
        let tx = self.tx.clone();
        let text = outcome.text;
        let spawned = std::thread::Builder::new().name("gemvoice-paste".into()).spawn(move || {
            let sent = std::cell::Cell::new(false);
            let done = |outcome| {
                sent.set(true);
                let _ = tx.send(Command::Pasted { session, outcome });
            };
            let paste_now = settings.paste_method == PasteMethod::Paste;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                #[cfg(windows)]
                paste::allow_clipboard(settings.clipboard_insert);
                paste::deliver(&text, paste_now, settings.restore_clipboard, done);
            }));
            if result.is_err() && !sent.get() {
                debug_log::event("paste.panicked", json!({ "session": session }));
                let _ = tx.send(Command::Pasted { session, outcome: PasteOutcome::Failed });
            }
        });
        if spawned.is_err() {
            self.pasted(session, PasteOutcome::Failed);
        }
    }

    fn pasted(&mut self, session: u64, outcome: PasteOutcome) {
        let current = self.machine.phase() == Phase::Pasting && self.machine.session() == session;
        let paste_wanted = self.shared.settings().paste_method == PasteMethod::Paste;
        let done = json!({ "session": session, "outcome": outcome, "paste_wanted": paste_wanted });
        // Windows never copies on its own; a refusal says why nothing was
        // typed in the HUD and on Home for the error hold.
        #[cfg(windows)]
        if outcome.refused() {
            if current {
                debug_log::event("dictation.done", done);
                self.notice(paste::message(outcome));
            }
            return;
        }
        if !current || self.machine.apply(Event::Pasted { session }).is_err() {
            return;
        }
        debug_log::event("dictation.done", done);
        #[cfg(not(windows))]
        let message = match outcome {
            PasteOutcome::Pasted => "Pasted",
            PasteOutcome::Copied if paste_wanted => {
                "Copied to the clipboard; allow Accessibility to paste automatically"
            }
            PasteOutcome::Copied => "Copied to the clipboard",
            PasteOutcome::Failed => "Could not use the clipboard",
        };
        #[cfg(windows)]
        let message = paste::message(outcome);
        self.back_to_idle(Some(message));
    }

    fn cancel(&mut self) {
        debug_log::event(
            "dictation.cancel",
            json!({ "session": self.machine.session(), "phase": self.machine.phase().as_str() }),
        );
        match self.machine.phase() {
            Phase::Recording | Phase::Transcribing => {
                self.cancel.store(true, Ordering::SeqCst);
                #[cfg(windows)]
                paste::disarm();
                if self.machine.phase() == Phase::Recording {
                    self.recorder.discard();
                    self.duck.end();
                }
                if self.machine.apply(Event::Cancel).is_ok() {
                    let _ = self.machine.apply(Event::Cancelled);
                    self.back_to_idle(Some("Cancelled"));
                }
            }
            Phase::Error => {
                let _ = self.machine.apply(Event::Reset);
                self.error_at = None;
                self.back_to_idle(None);
            }
            // Windows: the delivery reports `Cancelled` when this came before
            // the write, and what happened when it came after.
            #[cfg(windows)]
            Phase::Pasting => {
                let stopped = paste::cancel();
                debug_log::event("paste.cancel", json!({ "session": self.machine.session(), "before_write": stopped }));
            }
            _ => {}
        }
    }

    /// Shows a refused insertion like an error: in the HUD and on Home for
    /// the error hold, then idle. The text is already in History.
    #[cfg(windows)]
    fn notice(&mut self, message: &str) {
        if self.machine.apply(Event::Fault).is_err() {
            return;
        }
        self.error_at = Some(Instant::now());
        self.publish_with(|v| {
            v.message = None;
            v.error = Some(message.to_owned());
        });
    }

    /// Closes everything and shows `message`; outside an active dictation
    /// only the message is shown. Only `code` is logged: a message can carry
    /// text from a Gemini response.
    fn fault(&mut self, code: &str, message: String) {
        debug_log::event(
            "dictation.fault",
            json!({ "session": self.machine.session(), "phase": self.machine.phase().as_str(), "code": code }),
        );
        self.cancel.store(true, Ordering::Release);
        #[cfg(windows)]
        paste::disarm();
        if self.machine.phase() == Phase::Recording {
            self.recorder.discard();
        }
        self.duck.end();
        self.opening = None;
        if self.machine.apply(Event::Fault).is_ok() {
            self.error_at = Some(Instant::now());
        }
        self.started = None;
        self.publish_with(|v| v.error = Some(message));
    }
}

/// Logs a dictation's result: sizes, timings and tokens, never the text.
fn log_result(session: u64, result: &Result<Outcome, GeminiError>) {
    let fields = match result {
        Ok(o) => json!({
            "session": session,
            "ok": true,
            "latency_ms": o.latency_ms,
            "chars": o.text.chars().count(),
            "words": debug_log::word_count(&o.text),
            "language": o.language_code,
            "audio_tokens": o.audio_tokens,
            "output_tokens": o.output_tokens,
            "cost_usd": o.cost_usd,
            "truncated": o.truncated,
        }),
        Err(e) => json!({ "session": session, "ok": false, "error": e.code() }),
    };
    debug_log::event("dictation.result", fields);
}

#[cfg(test)]
mod tests;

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
use crate::gemini::{Client, ClientConfig, GeminiError, Mode, TranscribeOptions};
use crate::history::EntryKind;
use crate::hotkey::{Capture, CaptureStep, KEY_ESCAPE, KeyInput, Matcher};
use crate::keychain;
use crate::platform::audio::{MAX_RECORDING_SECS, Recorder, Recording};
use crate::platform::ducking::Duck;
use crate::platform::paste::{self, PasteOutcome};
use crate::settings::PasteMethod;
use crate::state_machine::{Event, Machine, Phase};
use crate::storage::now_ms;
use crate::transcribe::Outcome;
use crate::wav::{Rejection, SilenceGate, dictation_wav, duration_ms, peak_dbfs, rms_dbfs};

/// How long an error stays on screen before returning to idle.
const ERROR_HOLD: Duration = Duration::from_secs(5);

pub(super) struct Runner {
    shared: Arc<Shared>,
    tx: Sender<Command>,
    machine: Machine,
    matcher: Matcher,
    recorder: Recorder,
    duck: Option<Duck>,
    cancel: Arc<AtomicBool>,
    started: Option<Instant>,
    error_at: Option<Instant>,
    capture: Option<Capture>,
    monitor: bool,
    /// The microphone pref the open stream uses; a change reopens the mic test.
    microphone: Option<String>,
}

impl Runner {
    pub(super) fn new(shared: Arc<Shared>, tx: Sender<Command>, recorder: Recorder) -> Runner {
        let settings = shared.settings();
        let hotkey = settings.hotkey;
        let microphone = settings.microphone;
        Runner {
            shared,
            tx,
            machine: Machine::default(),
            matcher: Matcher::new(hotkey),
            recorder,
            duck: None,
            cancel: Arc::new(AtomicBool::new(false)),
            started: None,
            error_at: None,
            capture: None,
            monitor: false,
            microphone,
        }
    }

    pub(super) fn run(mut self, rx: &Receiver<Command>) {
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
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
        self.duck = None;
        let _ = self.recorder.stop();
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Key(input) => self.key(input),
            Command::Start => self.start(),
            Command::Stop => self.stop(),
            Command::Toggle => match self.machine.phase() {
                Phase::Recording => self.stop(),
                Phase::Idle | Phase::Error => self.start(),
                _ => {}
            },
            Command::Cancel => self.cancel(),
            Command::Transcribed { session, result } => self.transcribed(session, *result),
            Command::Pasted { session, outcome } => self.pasted(session, outcome),
            Command::SettingsChanged => {
                let settings = self.shared.settings();
                if self.matcher.hotkey() != settings.hotkey {
                    self.matcher.set_hotkey(settings.hotkey);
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
            if self.recorder.levels().failed() {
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
            self.shared.update_view(|v| v.error = None);
            self.back_to_idle();
        }
    }

    fn key(&mut self, input: KeyInput) {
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
            self.publish();
            return;
        }
        let phase = self.machine.phase();
        if matches!(input, KeyInput::Down { code: KEY_ESCAPE, repeat: false, .. }) && escape_cancels(phase) {
            debug_log::event("hotkey.escape", json!({ "phase": phase.as_str() }));
            self.cancel();
            return;
        }
        let Some(event) = self.matcher.feed(input) else {
            return;
        };
        let mode = self.shared.settings().hotkey_mode;
        let modifier_only = self.matcher.hotkey().key_code.is_none();
        let action = action_for(mode, phase, event, modifier_only);
        debug_log::event(
            "hotkey.event",
            json!({
                "event": format!("{event:?}"),
                "phase": phase.as_str(),
                "mode": format!("{mode:?}"),
                "action": action.map(|a| format!("{a:?}")),
                "hotkey": self.matcher.hotkey().label(),
            }),
        );
        match action {
            Some(Action::Start) => self.start(),
            Some(Action::Stop) => self.stop(),
            Some(Action::Cancel) => self.cancel(),
            None => {}
        }
    }

    fn publish(&self) {
        let (phase, session) = (self.machine.phase(), self.machine.session());
        let started = self.started;
        let (capturing, monitoring) = (self.capture.is_some(), self.monitor);
        self.shared.update_view(|v| {
            v.phase = phase;
            v.session = session;
            v.recording_started = if phase == Phase::Recording { started } else { None };
            v.capturing_hotkey = capturing;
            v.monitoring = monitoring;
        });
    }

    fn apply_monitor(&mut self) {
        if self.monitor {
            if let Err(e) = self.recorder.monitor(self.shared.settings().microphone) {
                self.shared.update_view(|v| v.message = Some(e));
            }
        } else {
            let _ = self.recorder.stop();
        }
    }

    fn back_to_idle(&mut self) {
        self.started = None;
        if self.monitor {
            self.apply_monitor();
        }
        self.publish();
    }

    fn start(&mut self) {
        if self.machine.apply(Event::Start).is_err() {
            return;
        }
        self.error_at = None;
        self.shared.update_view(|v| {
            v.error = None;
            v.message = None;
        });
        let session = self.machine.session();
        if keychain::resolve().is_none() {
            debug_log::event("dictation.no_key", json!({ "session": session }));
            self.fault("no_key", "Add your Gemini API key in Settings first".into());
            return;
        }
        let settings = self.shared.settings();
        self.cancel = Arc::new(AtomicBool::new(false));
        match self.recorder.start(settings.microphone.clone()) {
            Ok(device) => {
                debug_log::event(
                    "dictation.start",
                    json!({
                        "session": session,
                        "device": device,
                        "microphone_setting": settings.microphone,
                        "ducking": settings.ducking,
                    }),
                );
                self.started = Some(Instant::now());
                if settings.ducking {
                    self.duck = Some(Duck::begin(settings.duck_percent));
                }
                self.shared.update_view(|v| v.device = Some(device));
                self.publish();
            }
            Err(e) => {
                debug_log::event("dictation.start_failed", json!({ "session": session, "error": e }));
                self.fault("start_failed", e);
            }
        }
    }

    fn stop(&mut self) {
        if self.machine.phase() != Phase::Recording {
            return;
        }
        let recording = self.recorder.stop();
        self.duck = None;
        let held_ms = self.started.map(|t| t.elapsed().as_millis() as u64);
        let Some(recording) = recording else {
            debug_log::event("dictation.no_audio", json!({ "session": self.machine.session(), "held_ms": held_ms }));
            self.fault("no_audio", "The microphone returned no audio".into());
            return;
        };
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
            self.shared.update_view(|v| v.message = Some(text.into()));
            self.back_to_idle();
            return;
        }
        if self.machine.apply(Event::Stop).is_err() {
            return;
        }
        self.publish();
        self.spawn_transcription(recording);
    }

    fn spawn_transcription(&self, recording: Recording) {
        let session = self.machine.session();
        let cancel = self.cancel.clone();
        let tx = self.tx.clone();
        let settings = self.shared.settings();
        let vocabulary = self.shared.active_terms();
        let corrections = self.shared.corrections();
        std::thread::spawn(move || {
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
            let result = keychain::resolve()
                .ok_or(GeminiError::MissingKey)
                .and_then(|key| Client::new(key.secret, ClientConfig::default()))
                .and_then(|client| {
                    let started = Instant::now();
                    let transcript = client.transcribe_inline("audio/wav", wav, &options, &cancel)?;
                    let latency = started.elapsed().as_millis() as u64;
                    let mut outcome = Outcome::new(transcript, Mode::Vocabulary, Some(duration), latency);
                    let replaced = outcome.correct(&corrections);
                    if replaced > 0 {
                        debug_log::event("dictation.sounds_like", json!({ "session": session, "replaced": replaced }));
                    }
                    Ok(outcome)
                });
            log_result(session, &result);
            let _ = tx.send(Command::Transcribed { session, result: Box::new(result) });
        });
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
        std::thread::spawn(move || {
            let outcome =
                paste::deliver(&text, settings.paste_method == PasteMethod::Paste, settings.restore_clipboard);
            let _ = tx.send(Command::Pasted { session, outcome });
        });
    }

    fn pasted(&mut self, session: u64, outcome: PasteOutcome) {
        if self.machine.apply(Event::Pasted { session }).is_err() {
            return;
        }
        let paste_wanted = self.shared.settings().paste_method == PasteMethod::Paste;
        debug_log::event(
            "dictation.done",
            json!({ "session": session, "outcome": outcome, "paste_wanted": paste_wanted }),
        );
        let message = match outcome {
            PasteOutcome::Pasted => "Pasted",
            PasteOutcome::Copied if paste_wanted => {
                "Copied to the clipboard; allow Accessibility to paste automatically"
            }
            PasteOutcome::Copied => "Copied to the clipboard",
            PasteOutcome::Failed => "Could not use the clipboard",
        };
        self.shared.update_view(|v| v.message = Some(message.into()));
        self.back_to_idle();
    }

    fn cancel(&mut self) {
        debug_log::event(
            "dictation.cancel",
            json!({ "session": self.machine.session(), "phase": self.machine.phase().as_str() }),
        );
        match self.machine.phase() {
            Phase::Recording | Phase::Transcribing => {
                if self.machine.phase() == Phase::Recording {
                    let _ = self.recorder.stop();
                    self.duck = None;
                }
                if self.machine.apply(Event::Cancel).is_ok() {
                    self.cancel.store(true, Ordering::SeqCst);
                    let _ = self.machine.apply(Event::Cancelled);
                    self.shared.update_view(|v| v.message = Some("Cancelled".into()));
                    self.back_to_idle();
                }
            }
            Phase::Error => {
                let _ = self.machine.apply(Event::Reset);
                self.error_at = None;
                self.shared.update_view(|v| v.error = None);
                self.back_to_idle();
            }
            _ => {}
        }
    }

    /// Closes everything and shows `message`; outside an active dictation
    /// only the message is shown. Only `code` is logged: a message can carry
    /// text from a Gemini response.
    fn fault(&mut self, code: &str, message: String) {
        debug_log::event(
            "dictation.fault",
            json!({ "session": self.machine.session(), "phase": self.machine.phase().as_str(), "code": code }),
        );
        if self.machine.phase() == Phase::Recording {
            let _ = self.recorder.stop();
        }
        self.duck = None;
        self.cancel.store(true, Ordering::SeqCst);
        if self.machine.apply(Event::Fault).is_ok() {
            self.error_at = Some(Instant::now());
        }
        self.started = None;
        self.shared.update_view(|v| v.error = Some(message));
        self.publish();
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

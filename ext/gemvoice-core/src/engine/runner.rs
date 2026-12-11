//! The dictation thread: owns the state machine, the hotkey matcher, the
//! recorder and ducking, and reacts to key events, UI commands and worker
//! results. Workers (transcription, paste) report back through the same
//! channel and their results are checked against the session, so a late
//! answer of a cancelled dictation is dropped.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use super::{Command, Shared};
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
use crate::wav::{Rejection, SilenceGate, dictation_wav, duration_ms};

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
}

impl Runner {
    pub(super) fn new(shared: Arc<Shared>, tx: Sender<Command>, recorder: Recorder) -> Runner {
        let hotkey = shared.settings().hotkey;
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
        }
    }

    pub(super) fn run(mut self, rx: &Receiver<Command>) {
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(command) => self.handle(command),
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
                let hotkey = self.shared.settings().hotkey;
                if self.matcher.hotkey() != hotkey {
                    self.matcher.set_hotkey(hotkey);
                }
                self.publish();
            }
            Command::CaptureHotkey(on) => {
                self.capture = on.then(Capture::default);
                self.publish();
            }
            Command::Monitor(on) => {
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
                self.fault("The microphone stopped working (disconnected?)".into());
            } else if self.started.is_some_and(|t| t.elapsed() >= Duration::from_secs(MAX_RECORDING_SECS)) {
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
                CaptureStep::Cancelled => {}
                CaptureStep::Done(hotkey) => {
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
            self.cancel();
            return;
        }
        let Some(event) = self.matcher.feed(input) else {
            return;
        };
        match action_for(self.shared.settings().hotkey_mode, phase, event) {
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
        if keychain::resolve().is_none() {
            self.fault("Add your Gemini API key in Settings first".into());
            return;
        }
        let settings = self.shared.settings();
        self.cancel = Arc::new(AtomicBool::new(false));
        match self.recorder.start(settings.microphone.clone()) {
            Ok(device) => {
                self.started = Some(Instant::now());
                if settings.ducking {
                    self.duck = Some(Duck::begin(settings.duck_percent));
                }
                self.shared.update_view(|v| v.device = Some(device));
                self.publish();
            }
            Err(e) => self.fault(e),
        }
    }

    fn stop(&mut self) {
        if self.machine.phase() != Phase::Recording {
            return;
        }
        let recording = self.recorder.stop();
        self.duck = None;
        let Some(recording) = recording else {
            self.fault("The microphone returned no audio".into());
            return;
        };
        let settings = self.shared.settings();
        let gate = SilenceGate { threshold_dbfs: settings.silence_threshold_dbfs, ..SilenceGate::default() };
        if let Err(rejection) = gate.check(&recording.mono, recording.sample_rate) {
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
            let result = keychain::resolve()
                .ok_or(GeminiError::MissingKey)
                .and_then(|key| Client::new(key.secret, ClientConfig::default()))
                .and_then(|client| {
                    let started = Instant::now();
                    let transcript = client.transcribe_inline("audio/wav", wav, &options, &cancel)?;
                    let latency = started.elapsed().as_millis() as u64;
                    Ok(Outcome::new(transcript, Mode::Vocabulary, Some(duration), latency))
                });
            let _ = tx.send(Command::Transcribed { session, result: Box::new(result) });
        });
    }

    fn transcribed(&mut self, session: u64, result: Result<Outcome, GeminiError>) {
        let current = self.machine.phase() == Phase::Transcribing && self.machine.session() == session;
        let outcome = match result {
            Err(GeminiError::Cancelled) => return,
            Err(e) => {
                if current {
                    self.fault(e.to_string());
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
    /// only the message is shown.
    fn fault(&mut self, message: String) {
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

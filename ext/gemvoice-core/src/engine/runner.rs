//! The dictation thread: owns the state machine, the hotkey matcher, the
//! recorder and ducking, and reacts to key events, UI commands and worker
//! results. Workers (transcription, paste) report back through the same
//! channel and their results are checked against the session, so a late
//! answer of a cancelled dictation is dropped.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SendError, Sender};
use std::time::{Duration, Instant};

use serde_json::json;

use super::observation::Pending;
use super::transcriber::{self, LiveHandle};
use super::{Command, LiveText, Shared, diag, preferences::Edit};
use crate::debug_log;
use crate::dictation::{Action, action_for, escape_cancels};
use crate::gemini::GeminiError;
use crate::history::EntryKind;
use crate::hotkey::{Capture, CaptureStep, HotkeyEvent, KEY_ESCAPE, KeyInput, Matcher};
use crate::platform::audio::{MAX_RECORDING_SECS, Open, Opened, Recorder, Recording, RemoteMic};
use crate::platform::ducking::{Ducker, Journal};
use crate::platform::paste::{self, PasteOutcome};
use crate::settings::{DictationMode, HotkeyMode, PasteMethod, Settings};
use crate::state_machine::{Event, Machine, Phase};
use crate::storage::now_ms;
use crate::transcribe::Outcome;
use crate::wav::{Rejection, duration_ms, peak_dbfs, rms_dbfs};

#[cfg(target_os = "macos")]
mod hold_guard;

/// How long an error stays on screen before returning to idle.
const ERROR_HOLD: Duration = Duration::from_secs(5);

const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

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
    /// Ends a Hold recording whose release never reached the key tap.
    #[cfg(target_os = "macos")]
    hold_guard: hold_guard::HoldGuard,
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
    /// The live dictation worker of the current recording.
    live: Option<LiveHandle>,
    // Pin the local route at key-down. Settings may change before release.
    local: Option<super::offline::Route>,
    preview: Option<crate::tiny::Preview>,
    context: Option<Pending>,
    /// The phone's audio for the dictation about to start.
    phone_mic: Option<RemoteMic>,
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
            #[cfg(target_os = "macos")]
            hold_guard: hold_guard::HoldGuard::new(crate::platform::key_state::read),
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
            live: None,
            local: None,
            preview: None,
            context: None,
            phone_mic: None,
        }
    }

    pub(super) fn run(mut self, rx: &Receiver<Command>) {
        #[cfg(target_os = "macos")]
        crate::platform::qos::user_interactive();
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
        self.shared.observation.stop(true);
        self.duck.end();
        self.recorder.discard();
    }

    /// How long the loop may sleep: `None` means block until a command
    /// arrives (idle, transcribing and pasting have nothing to time).
    fn next_wait(&self) -> Option<Duration> {
        wait_for(self.machine.phase(), self.opening.map(|t| t.elapsed()), self.error_at.map(|t| t.elapsed()))
            .map(|wait| self.recorder.release_wait(wait))
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Key(input, at) => self.key(input, at),
            Command::TapInterrupted(flags) => {
                if self.capture.is_some() {
                    self.capture = Some(Capture::default());
                }
                // The guard sees the release the gap may have swallowed, so
                // the recording is kept and the press stays held until then.
                #[cfg(target_os = "macos")]
                if self.hold_is_guarded() {
                    return;
                }
                self.matcher.interrupt(flags);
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
            Command::Cancel(_at) => {
                #[cfg(target_os = "macos")]
                self.shared.cancel_replay(_at);
                self.cancel();
            }
            Command::Transcribed { session, result } => self.transcribed(session, *result),
            Command::Pasted { session, outcome } => self.pasted(session, outcome),
            Command::SaveSettings(edit, reply) => {
                let _ = reply.send(self.save_settings(edit));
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
            Command::PhoneStart(mic, reply) => {
                // The link gave up waiting: nobody would ever stop the session this
                // request started. A refused one leaves another phone's alone.
                if let Err(SendError(Some(_))) = reply.send(self.phone_start(mic)) {
                    self.cancel();
                }
            }
            Command::PhoneStop(session) if self.is_phone(session) => self.stop(),
            Command::PhoneCancel(session) if self.is_phone(session) => self.cancel(),
            Command::PhoneStop(_) | Command::PhoneCancel(_) | Command::Shutdown => {}
        }
    }

    /// Starts a dictation fed by a phone; its session when it started.
    fn phone_start(&mut self, mic: RemoteMic) -> Option<u64> {
        if !matches!(self.machine.phase(), Phase::Idle | Phase::Error) {
            return None;
        }
        self.phone_mic = Some(mic);
        self.start(Instant::now());
        // Unused when the start was refused.
        self.phone_mic = None;
        (self.machine.phase() == Phase::Recording).then(|| self.machine.session())
    }

    /// Whether `session` is the current dictation and a phone started it.
    fn is_phone(&self, session: u64) -> bool {
        self.machine.session() == session
            && super::lock(&self.shared.view).phone.as_ref().is_some_and(|p| p.session == session)
    }

    fn save_settings(&mut self, edit: Edit) -> Result<Settings, String> {
        if matches!(self.machine.phase(), Phase::Recording | Phase::Transcribing) {
            let local = match &edit {
                Edit::Preferences(p) => Some(p.tiny_asr),
                Edit::Replace(s) => Some(s.tiny_asr),
                Edit::Hotkey(_) => None,
            };
            if local.is_some_and(|value| value != self.shared.settings().tiny_asr) {
                return Err("Finish or cancel this dictation before changing engines.".into());
            }
        }
        let may_change_hotkey = !matches!(&edit, Edit::Preferences(_));
        let explicit_hotkey = matches!(&edit, Edit::Hotkey(_));
        let settings = self.shared.change_settings(|s| edit.apply(s))?;
        let hotkey_changed = may_change_hotkey && self.matcher.hotkey() != settings.hotkey;
        if explicit_hotkey || hotkey_changed {
            self.capture = None;
            if hotkey_changed {
                self.matcher.set_hotkey(settings.hotkey);
            }
            self.sync_key_filter();
        }
        if self.microphone != settings.microphone {
            self.microphone = settings.microphone.clone();
            if self.monitor && self.machine.phase() != Phase::Recording {
                self.apply_monitor();
            }
        }
        if !settings.auto_learn_vocabulary {
            self.shared.observation.stop(true);
        }
        debug_log::set_enabled(settings.debug_logging);
        debug_log::event("settings.changed", diag::settings_summary(&settings));
        self.publish();
        Ok(settings)
    }

    fn tick(&mut self) {
        #[cfg(target_os = "macos")]
        self.check_hold(Instant::now());
        let phase = self.machine.phase();
        if phase == Phase::Recording {
            if self.preview.as_ref().is_some_and(crate::tiny::Preview::failed) && super::lock(&self.shared.view).live {
                self.publish_with(|v| {
                    v.live = false;
                    v.live_text = LiveText::default();
                    v.words_revision += 1;
                    v.message = Some("TinyASR preview stopped. The full recording will be decoded locally.".into());
                });
            }
            if let Some(at) = self.opening {
                if at.elapsed() >= OPEN_TIMEOUT {
                    self.fault("start_timeout", "The microphone did not respond".into());
                }
            } else if self.recorder.release_due() {
                self.stop();
            } else if self.recorder.capture_failed() {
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
        let escape = matches!(input, KeyInput::Down { code: KEY_ESCAPE, repeat: false, .. });
        // Replay does not own the phase. Preserve normal shortcut capture,
        // matcher and dictation handling even when it is running.
        #[cfg(target_os = "macos")]
        if escape {
            self.shared.cancel_replay(at);
        }
        if let Some(capture) = self.capture.as_mut() {
            match capture.feed(input) {
                CaptureStep::Pending => return,
                CaptureStep::Cancelled => debug_log::event("hotkey.capture_cancelled", serde_json::Value::Null),
                CaptureStep::Done(hotkey) => {
                    debug_log::event("hotkey.captured", json!({ "label": hotkey.label(), "valid": hotkey.is_valid() }));
                    // Settings keep showing the old shortcut when the new one
                    // could not be saved, so the old one must keep working.
                    if hotkey.is_valid() {
                        if self.shared.change_settings(|s| s.hotkey = hotkey).is_ok() {
                            self.matcher.set_hotkey(hotkey);
                        } else {
                            debug_log::event("hotkey.save_failed", serde_json::Value::Null);
                        }
                    }
                }
            }
            self.capture = None;
            self.sync_key_filter();
            self.publish();
            return;
        }
        let phase = self.machine.phase();
        if escape && (escape_cancels(phase) || phase == Phase::Pasting) {
            debug_log::event("hotkey.escape", json!({ "phase": phase.as_str() }));
            self.cancel();
            return;
        }
        let mode = self.shared.settings().hotkey_mode;
        // Clicking into the target field while this Hold press is recording
        // must not throw the dictation away. A drag (Option-drag in Finder)
        // still cancels it. The Right Option preset also cancels on clicks.
        // For other shortcuts a click still disarms a press that did not
        // start the recording (menu bar start) so its release stops nothing.
        if !self.matcher.hotkey().is_right_option()
            && matches!(input, KeyInput::Mouse { drag: false, .. })
            && mode == HotkeyMode::Hold
            && phase == Phase::Recording
            && self.held_session == Some(self.machine.session())
        {
            return;
        }
        let Some(event) = self.matcher.feed(input) else {
            return;
        };
        let modifier_only = self.matcher.hotkey().is_modifier_only();
        let action = action_for(mode, phase, event, modifier_only);
        match action {
            Some(Action::Start) => {
                self.start(at);
                if mode == HotkeyMode::Hold {
                    self.held_session = Some(self.machine.session());
                    #[cfg(target_os = "macos")]
                    self.hold_guard.arm(self.matcher.hotkey());
                }
            }
            Some(Action::Stop) if mode == HotkeyMode::Hold && self.opening.is_none() => {
                self.held_session = None;
                self.recorder.release(at);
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
                live: None,
                remote: None,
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
        self.context = None;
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
        self.start_with_context(at, super::observation::Reader::start);
    }

    fn start_with_context(
        &mut self,
        at: Instant,
        dispatch: impl FnOnce(super::observation::Reader, bool, Arc<AtomicBool>),
    ) {
        if self.machine.apply(Event::Start).is_err() {
            return;
        }
        self.error_at = None;
        self.held_session = None;
        self.started = None;
        self.opening = Some(at);
        self.cancel = Arc::new(AtomicBool::new(false));
        let settings = self.shared.settings();
        let session = self.machine.session();
        let (pending, reader) = Pending::channel();
        self.context = None;
        let remote = self.phone_mic.take();
        let phone = remote.is_some().then_some(super::remote::PhoneSession { session, result: None });
        // The live socket connects on its own thread, never on this path.
        let local = settings.tiny_asr;
        self.local = local.then(|| super::offline::Route::new(&settings));
        let (live, sink) = match settings.dictation_mode {
            _ if local => {
                let (preview, sink) = super::offline::preview(&self.shared, &settings, session).unzip();
                self.preview = preview;
                (None, sink)
            }
            DictationMode::Live => {
                LiveHandle::spawn(session, self.shared.clone(), self.tx.clone(), self.cancel.clone(), pending).unzip()
            }
            DictationMode::Batch => {
                self.context = Some(pending);
                (None, None)
            }
        };
        let live_hud = live.is_some() || self.preview.is_some();
        self.live = live;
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
            v.live = live_hud;
            v.live_text = LiveText::default();
            v.words_revision += 1;
            v.phone = phone;
        });
        let published = at.elapsed();
        let tx = self.tx.clone();
        let preflight_tx = tx.clone();
        let cancelled = self.cancel.clone();
        let shared = self.shared.clone();
        self.recorder.open(Open {
            device: settings.microphone,
            collect: true,
            live: sink,
            remote,
            monitor_lost: None,
            requested: at,
            cancelled: self.cancel.clone(),
            preflight: Box::new(move || {
                if local {
                    return !cancelled.load(Ordering::Acquire);
                }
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
        // AX/UIA work is dispatched only after the HUD edge and recorder open.
        self.shared.observation.stop(false);
        // Live reads only app identity at startup. Field observation waits
        // until the released recording passes the speech gate.
        if !local {
            dispatch(reader, settings.field_context_enabled && !live_hud, self.cancel.clone());
        }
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
        // Dropped unfinished (no audio, silence) the worker ends on its own.
        let live = self.live.take();
        let preview = self.preview.take();
        if self.local.as_ref().is_some_and(|r| r.transport == crate::history::Transport::Live) {
            let preview_chars = super::lock(&self.shared.view).live_text.text.chars().count();
            debug_log::event(
                "tinyasr.preview",
                json!({
                    "session": self.machine.session(), "chars": preview_chars,
                    "failed": preview.as_ref().is_none_or(crate::tiny::Preview::failed),
                }),
            );
        }
        drop(preview);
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
        let gate = settings.silence_gate();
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
        if let Err(rejection) = verdict
            && !(self.local.is_some() && recording.dropped_chunks > 0)
        {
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
        match live {
            Some(live) => {
                let context = settings.field_context_enabled.then(|| {
                    let (pending, reader) = Pending::channel();
                    reader.start(true, self.cancel.clone());
                    pending
                });
                live.finish(recording, context);
            }
            None => self.spawn_transcription(recording),
        }
    }

    fn spawn_transcription(&mut self, recording: Recording) {
        let local = self.local.take();
        let session = self.machine.session();
        let cancel = self.cancel.clone();
        let tx = self.tx.clone();
        let shared = self.shared.clone();
        let context = self.context.take();
        let spawned = std::thread::Builder::new().name("gemvoice-transcribe".into()).spawn(move || {
            let result = transcriber::guard(|| {
                if let Some(route) = &local {
                    return super::offline::transcribe(&shared, route, &recording, &cancel);
                }
                transcriber::batch(
                    &shared,
                    session,
                    recording,
                    &cancel,
                    &context.map(Pending::resolve).unwrap_or_default(),
                )
            });
            transcriber::log_result(session, &result, local.map(|route| route.transport));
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
        let history_error = self.shared.append_history(entry).err();
        #[cfg(windows)]
        if settings.paste_method == PasteMethod::CopyOnly
            && let Some(error) = history_error
        {
            self.fault("history_not_accepted", error);
            return;
        }
        let text = outcome.text;
        self.publish_with(|view| {
            if let Some(error) = history_error {
                view.message = Some(error);
            }
            if let Some(phone) = view.phone.as_mut().filter(|p| p.session == session) {
                phone.result = Some(text.clone());
            }
        });
        let tx = self.tx.clone();
        let observer = self.shared.clone();
        #[cfg(target_os = "macos")]
        let cancel = self.cancel.clone();
        let spawned = std::thread::Builder::new().name("gemvoice-paste".into()).spawn(move || {
            let sent = std::cell::Cell::new(false);
            let done = |outcome| {
                if matches!(outcome, PasteOutcome::Pasted) && settings.auto_learn_vocabulary {
                    observer.watch_paste(&text);
                }
                sent.set(true);
                let _ = tx.send(Command::Pasted { session, outcome });
            };
            let paste_now = settings.paste_method == PasteMethod::Paste;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                #[cfg(windows)]
                paste::deliver_with_shortcut(&text, paste_now, Some(settings.hotkey), done);
                #[cfg(not(windows))]
                paste::deliver_cancellable(&text, paste_now, settings.restore_clipboard, &cancel, done);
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
        // Show delivery refusals on Home and in the HUD instead of
        // confirming a paste that did not happen.
        #[cfg(target_os = "macos")]
        if current
            && matches!(
                outcome,
                PasteOutcome::PostDenied
                    | PasteOutcome::Interrupted
                    | PasteOutcome::Manual
                    | PasteOutcome::FilePromise
                    | PasteOutcome::ModifiersHeld
            )
        {
            debug_log::event("dictation.done", done);
            self.notice(paste::message(outcome, paste_wanted));
            return;
        }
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
        let message = paste::message(outcome, paste_wanted);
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
                self.live = None;
                self.preview = None;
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
            // The worker owns completion: wait for its last key-up and
            // report a partial insertion instead of starting a new session.
            #[cfg(target_os = "macos")]
            Phase::Pasting => self.cancel.store(true, Ordering::Release),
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
        self.live = None;
        self.preview = None;
        self.context = None;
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

#[cfg(test)]
mod tests;

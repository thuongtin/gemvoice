//! Exercise the real matcher, runner and published view with a manually
//! completed audio mailbox. No sleeping, device, Keychain or network.
use std::sync::mpsc;

use proptest::prelude::*;

#[cfg(target_os = "macos")]
mod hold_guard_tests;
mod tiny_tests;

use super::*;
use crate::engine::{View, lock};
use crate::hotkey::{KEY_F18, Modifiers};
use crate::settings::Preferences;
use crate::storage::Store;

struct Fixture {
    runner: Runner,
    commands: Receiver<Command>,
    audio: Box<dyn Fn() -> Option<Open>>,
    wakes: Receiver<()>,
}

impl Fixture {
    fn new() -> Self {
        let (recorder, audio) = Recorder::deferred();
        let (tx, commands) = mpsc::channel();
        let (wake, wakes) = mpsc::channel();
        let shared = super::super::test_shared(&recorder);
        assert!(shared.wake.set(Box::new(move || wake.send(()).unwrap())).is_ok());
        let mut runner = Runner::new(shared, tx, recorder);
        // These scenarios press F18; the product default is Option.
        runner.matcher = Matcher::new(crate::hotkey::Hotkey::f18());
        // Never read the real keyboard.
        #[cfg(target_os = "macos")]
        {
            runner.hold_guard = hold_guard::HoldGuard::new(|_| crate::platform::key_state::KeyState::Unknown);
        }
        Self { runner, commands, audio: Box::new(audio), wakes }
    }

    fn save(&mut self, edit: Edit) -> Result<Settings, String> {
        let (reply, saved) = mpsc::channel();
        self.runner.handle(Command::SaveSettings(edit, reply));
        saved.try_recv().unwrap()
    }

    fn view(&self) -> View {
        lock(&self.runner.shared.view).clone()
    }

    fn key(&mut self, input: KeyInput) {
        self.runner.handle(Command::Key(input, Instant::now()));
        self.runner.tick();
    }

    fn press(&mut self) -> Open {
        self.key(down(KEY_F18));
        assert!(self.wakes.try_recv().is_ok());
        let view = self.view();
        assert_eq!(view.phase, Phase::Recording);
        assert!(view.recording_started.is_none() && view.device.is_none() && view.error.is_none());
        let open = (self.audio)().unwrap();
        assert!(open.collect);
        open
    }

    fn deliver(&mut self, open: Open, succeeds: bool) {
        (open.reply)(if succeeds {
            Ok(Opened { device: "Fixture".into(), playing: Instant::now() })
        } else {
            Err("Open failed".into())
        });
        self.runner.handle(self.commands.try_recv().unwrap());
    }
}

fn down(code: u16) -> KeyInput {
    KeyInput::Down { code, modifiers: Modifiers::NONE, repeat: false }
}

const UP: KeyInput = KeyInput::Up { code: KEY_F18, modifiers: Modifiers::NONE };

#[test]
fn a_phone_that_gave_up_waiting_leaves_no_dictation() {
    let mut f = Fixture::new();
    let (reply, answer) = mpsc::channel();
    f.runner.handle(Command::PhoneStart(crate::platform::audio::RemoteMic::new(), reply));
    let session = answer.try_recv().unwrap().unwrap();
    assert_eq!(f.view().phase, Phase::Recording);
    f.runner.handle(Command::PhoneCancel(session));
    assert_eq!(f.view().phase, Phase::Idle);

    let (reply, answer) = mpsc::channel();
    drop(answer);
    f.runner.handle(Command::PhoneStart(crate::platform::audio::RemoteMic::new(), reply));
    assert_eq!(f.view().phase, Phase::Idle);
}

#[test]
fn a_late_refused_phone_start_leaves_the_running_dictation_alone() {
    let mut f = Fixture::new();
    let (reply, answer) = mpsc::channel();
    f.runner.handle(Command::PhoneStart(crate::platform::audio::RemoteMic::new(), reply));
    let session = answer.try_recv().unwrap().unwrap();

    let (reply, answer) = mpsc::channel();
    drop(answer);
    f.runner.handle(Command::PhoneStart(crate::platform::audio::RemoteMic::new(), reply));
    assert_eq!(f.view().phase, Phase::Recording);
    assert!(f.runner.is_phone(session));
}

#[test]
fn a_captured_shortcut_that_cannot_be_saved_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let blocked = dir.path().join("file");
    std::fs::write(&blocked, b"").unwrap();
    let mut f = Fixture::new();
    Arc::get_mut(&mut f.runner.shared).unwrap().store = Store::new(&blocked);
    let before = f.runner.matcher.hotkey();
    f.runner.handle(Command::CaptureHotkey(true));
    let code = 9; // V on macOS, any mapped key elsewhere.
    let modifiers = Modifiers { command: true, ..Modifiers::NONE };
    f.key(KeyInput::Down { code, modifiers, repeat: false });
    f.key(KeyInput::Up { code, modifiers });
    assert!(!f.view().capturing_hotkey);
    assert_eq!(f.runner.matcher.hotkey(), before);
}

#[test]
fn context_is_dispatched_after_hud_wake_and_mic_open() {
    let mut f = Fixture::new();
    let (tx, rx) = mpsc::channel();
    f.runner.start_with_context(Instant::now(), |reader, enabled, _| {
        assert!(enabled);
        f.wakes.try_recv().unwrap();
        let request = (f.audio)().expect("mic was queued before dispatch");
        assert!(request.collect);
        tx.send((reader, request)).unwrap();
    });
    let (_blocked, request) = rx.try_recv().unwrap();
    assert_eq!(f.view().phase, Phase::Recording);
    f.deliver(request, true);
    assert!(f.view().recording_started.is_some());
    f.key(down(KEY_ESCAPE));
    assert!(f.runner.context.is_none());
}

#[test]
fn live_does_not_request_field_observation_at_start() {
    let mut f = Fixture::new();
    let shared = f.runner.shared.clone();
    lock(&shared.data).settings.dictation_mode = DictationMode::Live;
    // Keep client preflight blocked until cancellation so no worker reads
    // the Keychain or opens a connection in this runner-only test.
    let _preflight = lock(&shared.client);
    f.runner.start_with_context(Instant::now(), |_reader, enabled, _| assert!(!enabled));
    assert!(f.runner.live.is_some());
    f.key(down(KEY_ESCAPE));
}

#[test]
fn first_wake_precedes_preflight_and_audio_clock() {
    let mut f = Fixture::new();
    let request = f.press();
    assert_eq!(f.runner.opening, Some(request.requested));
    assert!(f.wakes.try_recv().is_err());
    f.deliver(request, true);
    assert_eq!(f.view().device.as_deref(), Some("Fixture"));
    assert!(f.view().recording_started.is_some());
    f.key(down(KEY_ESCAPE));
    assert!((f.audio)().is_none());
    assert_eq!(f.view().phase, Phase::Idle);
}

#[test]
fn release_and_escape_during_startup_revoke_capture_without_stop_or_transcription() {
    for edge in [UP, down(KEY_ESCAPE)] {
        let mut f = Fixture::new();
        let request = f.press();
        f.key(edge);
        assert!(request.cancelled.load(Ordering::Acquire));
        assert!((f.audio)().is_none());
        assert_eq!(f.view().phase, Phase::Idle);
        f.deliver(request, true);
        assert_eq!(f.view().phase, Phase::Idle);
        assert!(f.view().device.is_none() && f.commands.try_recv().is_err());
    }
}

#[test]
fn new_chord_during_hold_tail_preserves_recording_but_explicit_cancel_stops_it() {
    for escape in [true, false] {
        let mut f = Fixture::new();
        let option = Modifiers { option: true, ..Modifiers::NONE };
        f.runner.matcher = Matcher::new(crate::hotkey::Hotkey::option());
        lock(&f.runner.shared.data).settings.hotkey_mode = HotkeyMode::Hold;
        let press = KeyInput::Flags { modifiers: option };
        f.key(press);
        let request = (f.audio)().unwrap();
        let cancelled = request.cancelled.clone();
        f.deliver(request, true);
        let at = Instant::now();
        f.runner.handle(Command::Key(KeyInput::Flags { modifiers: Modifiers::NONE }, at));
        f.runner.handle(Command::Key(press, at));
        f.runner.handle(Command::Key(KeyInput::Down { code: 123, modifiers: option, repeat: false }, at));
        assert!(f.runner.held_session.is_none());
        assert_eq!(f.view().phase, Phase::Recording);
        assert!(!cancelled.load(Ordering::Acquire));
        if escape {
            f.runner.handle(Command::Key(down(KEY_ESCAPE), at));
        } else {
            f.runner.handle(Command::Cancel(at));
        }
        assert_eq!(f.view().phase, Phase::Idle);
        assert!(cancelled.load(Ordering::Acquire));
        assert!((f.audio)().is_none());
    }
}

#[test]
fn live_mode_streams_the_recording_and_cancel_ends_the_worker() {
    let mut f = Fixture::new();
    // A refused port: the worker fails fast instead of reading the Keychain.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let config = crate::gemini::ClientConfig { base_url: format!("http://127.0.0.1:{port}"), ..Default::default() };
    let client = Arc::new(crate::gemini::Client::new("test-key", config).unwrap());
    *lock(&f.runner.shared.client) =
        Some(crate::engine::CachedClient { client, secret: "test-key".into(), checked: Instant::now() });
    lock(&f.runner.shared.data).settings.dictation_mode = DictationMode::Live;
    let request = f.press();
    assert!(request.live.is_some() && f.runner.live.is_some());
    assert!(f.view().live && f.view().live_text == LiveText::default());
    let session = f.runner.machine.session();
    f.runner.shared.set_live_text(session, LiveText { text: "Xin".into(), committed_chars: 0 });
    assert_eq!(f.view().live_text.text, "Xin");
    f.runner.shared.set_live_text(session + 1, LiveText { text: "stale".into(), committed_chars: 0 });
    assert_eq!(f.view().live_text.text, "Xin", "another session's text is dropped");
    f.key(down(KEY_ESCAPE));
    assert!(f.runner.live.is_none());
    drop(request);
    let command = f.commands.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(command, Command::Transcribed { result, .. } if matches!(*result, Err(GeminiError::Cancelled))));
    f.runner.shared.set_live_text(session, LiveText { text: "late".into(), committed_chars: 0 });
    assert_eq!(f.view().phase, Phase::Idle);
    assert_ne!(f.view().live_text.text, "late", "idle drops live text");
}

#[test]
fn open_failure_missing_key_and_timeout_show_error_then_dismiss() {
    for cause in 0..3 {
        let mut f = Fixture::new();
        let request = f.press();
        let cancel = request.cancelled.clone();
        match cause {
            0 => f.deliver(request, false),
            1 => f.runner.handle(Command::MissingKey(f.view().session)),
            _ => {
                f.runner.opening = Some(Instant::now() - OPEN_TIMEOUT);
                f.runner.tick();
                f.deliver(request, true);
            }
        }
        assert!(cancel.load(Ordering::Acquire));
        assert!((f.audio)().is_none());
        assert_eq!(f.view().phase, Phase::Error);
        assert!(f.view().error.is_some());
        f.runner.error_at = Some(Instant::now() - ERROR_HOLD);
        f.runner.tick();
        assert_eq!(f.view().phase, Phase::Idle);
        assert!(f.view().error.is_none());
    }
}

#[test]
fn monitor_resumes_after_discard_and_ignores_obsolete_failure() {
    let mut f = Fixture::new();
    f.runner.handle(Command::Monitor(true));
    let meter = (f.audio)().unwrap();
    let request = f.press();
    assert!(meter.cancelled.load(Ordering::Acquire));
    f.key(UP);
    assert!((f.audio)().is_none());
    let resumed = (f.audio)().unwrap();
    assert!(!resumed.collect);
    f.deliver(meter, false);
    f.deliver(request, false);
    assert_eq!(f.view().message.as_deref(), Some("Cancelled"));
    assert!(f.view().monitoring && f.view().error.is_none());
    f.runner.handle(Command::Monitor(false));
    assert!(resumed.cancelled.load(Ordering::Acquire));
    assert!((f.audio)().is_none());
}

proptest! {
    #[test]
    fn late_callbacks_never_close_or_fault_a_new_session(
        edges in prop::collection::vec((any::<bool>(), any::<bool>()), 1..12),
        reverse in any::<bool>(),
        ready_first in any::<bool>(),
    ) {
        let mut f = Fixture::new();
        let mut late = Vec::new();
        for (escape, success) in edges {
            let request = f.press();
            if escape { f.key(down(KEY_ESCAPE)); }
            f.key(UP);
            prop_assert!((f.audio)().is_none());
            late.push((request, success));
        }
        if reverse { late.reverse(); }
        let mut current = Some(f.press());
        let session = f.view().session;
        if ready_first { f.deliver(current.take().unwrap(), true); }
        for (request, success) in late {
            f.deliver(request, success);
            prop_assert_eq!(f.view().phase, Phase::Recording);
            prop_assert_eq!(f.view().session, session);
            prop_assert_eq!(f.view().recording_started.is_some(), ready_first);
            prop_assert!(f.view().error.is_none());
        }
        if let Some(request) = current { f.deliver(request, true); }
        prop_assert!(f.view().recording_started.is_some());
        prop_assert!(!f.runner.cancel.load(Ordering::Acquire));
        f.key(down(KEY_ESCAPE));
        prop_assert!((f.audio)().is_none());
        f.key(UP);
        let _next = f.press();
    }
}

#[test]
fn an_idle_runner_blocks_instead_of_polling() {
    for phase in [Phase::Idle, Phase::Transcribing, Phase::Pasting, Phase::Cancelling] {
        assert_eq!(wait_for(phase, None, None), None, "{phase:?}");
    }
}

#[test]
fn recording_polls_and_never_sleeps_past_the_open_deadline() {
    assert_eq!(wait_for(Phase::Recording, None, None), Some(RECORDING_POLL));
    let near = OPEN_TIMEOUT - Duration::from_millis(30);
    assert_eq!(wait_for(Phase::Recording, Some(near), None), Some(Duration::from_millis(30)));
    assert_eq!(wait_for(Phase::Recording, Some(OPEN_TIMEOUT * 2), None), Some(Duration::ZERO));
}

#[test]
fn the_error_hold_wakes_exactly_when_it_ends() {
    assert_eq!(wait_for(Phase::Error, None, Some(Duration::from_secs(2))), Some(ERROR_HOLD - Duration::from_secs(2)));
    assert_eq!(wait_for(Phase::Error, None, Some(ERROR_HOLD * 2)), Some(Duration::ZERO));
    assert_eq!(wait_for(Phase::Error, None, None), None);
}

#[test]
fn a_panicking_transcription_becomes_an_error() {
    let result = transcriber::guard(|| panic!("boom"));
    assert!(matches!(result, Err(GeminiError::Decode(_))));
    let result = transcriber::guard(|| Err(GeminiError::Timeout));
    assert!(matches!(result, Err(GeminiError::Timeout)));
}

#[test]
fn tap_gap_revokes_only_hold_and_allows_a_new_press_without_a_release() {
    for opened in [true, false] {
        let mut f = Fixture::new();
        let req = f.press();
        let cancelled = req.cancelled.clone();
        if opened {
            f.deliver(req, true);
        }
        f.runner.handle(Command::TapInterrupted(Modifiers::NONE));
        assert!(cancelled.load(Ordering::Acquire));
        assert_eq!(f.view().phase, Phase::Idle);
        assert!((f.audio)().is_none());
        let _next = f.press();
    }
    for toggle in [true, false] {
        let mut f = Fixture::new();
        if toggle {
            lock(&f.runner.shared.data).settings.hotkey_mode = HotkeyMode::Toggle;
            let _request = f.press();
        } else {
            f.runner.handle(Command::Start);
        }
        f.runner.handle(Command::TapInterrupted(Modifiers::NONE));
        assert_eq!(f.view().phase, Phase::Recording);
        assert!(!f.runner.matcher.is_held());
    }
}

#[test]
fn rejection_never_discards_a_rotated_client() {
    let f = Fixture::new();
    let shared = &f.runner.shared;
    let rotate = |key: &str| {
        let client = Arc::new(crate::gemini::Client::new(key, Default::default()).unwrap());
        *lock(&shared.client) =
            Some(super::super::CachedClient { client, secret: key.into(), checked: Instant::now() });
    };
    for rotated in [true, false] {
        rotate("old");
        let result = shared.with_client::<()>(|_| {
            if rotated {
                rotate("new");
            }
            Err(GeminiError::InvalidKey("fixture".into()))
        });
        assert!(result.is_err());
        assert_eq!(lock(&shared.client).is_some(), rotated);
    }
}

#[test]
fn monitor_failure_stops_the_meter_and_late_loss_cannot_close_a_new_stream() {
    for stale in [true, false] {
        for lost in [true, false] {
            let mut f = Fixture::new();
            f.runner.handle(Command::Monitor(true));
            let request = (f.audio)().unwrap();
            if stale {
                f.runner.handle(Command::Monitor(true));
                let _new = (f.audio)().unwrap();
            }
            if lost {
                request.monitor_lost.unwrap()();
                f.runner.handle(f.commands.try_recv().unwrap());
            } else {
                f.deliver(request, false);
            }
            assert_eq!(f.view().monitoring, stale);
            assert_eq!(f.view().message.is_none(), stale);
            if !stale {
                assert!((f.audio)().is_none());
            }
        }
    }
}

#[test]
fn history_accepts_edits_and_keeps_settings_readable_while_the_writer_waits() {
    use crate::history::{History, HistoryEntry};
    use crate::history_worker::HistoryWorker;

    let mut f = Fixture::new();
    let shared = Arc::get_mut(&mut f.runner.shared).unwrap();
    let (entered, writing) = mpsc::channel();
    let (release, held) = mpsc::channel();
    shared.history = HistoryWorker::spawn(
        History::default(),
        move |snapshot| {
            if snapshot.next_id == 1 {
                entered.send(()).unwrap();
                held.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            Ok(())
        },
        || {},
    );
    shared.append_history(HistoryEntry::default()).unwrap();
    writing.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(shared.data.try_lock().is_ok());
    shared.append_history(HistoryEntry::default()).unwrap();
    assert_eq!(shared.history.read(|entries, revision, _| (entries.len(), revision)), (2, 2));
    release.send(()).unwrap();
    assert!(shared.history.shutdown(Instant::now() + Duration::from_secs(5)));
}

#[test]
fn cancelled_key_prompt_frees_the_audio_owner_before_the_read_finishes() {
    let f = Fixture::new();
    let shared = f.runner.shared.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let (began, ready) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let (done, ended) = mpsc::channel();
    let token = cancel.clone();
    let resolver = shared.clone();
    let audio = std::thread::spawn(move || {
        let result = shared.preflight_with(&token, move || {
            let _lock = lock(&resolver.client);
            began.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(3));
            None
        });
        done.send(result.is_none()).unwrap();
    });
    ready.recv_timeout(Duration::from_secs(1)).unwrap();
    cancel.store(true, Ordering::Release);
    assert!(ended.recv_timeout(Duration::from_secs(1)).unwrap());
    assert!(f.runner.shared.client.try_lock().is_err());
    release.send(()).unwrap();
    audio.join().unwrap();
}

#[test]
fn a_fresh_preflight_needs_no_worker_and_a_cold_one_reports_missing_key() {
    let f = Fixture::new();
    let shared = &f.runner.shared;
    let token = AtomicBool::new(false);
    assert!(shared.preflight_with(&token, || None).is_none());
    let client = Arc::new(crate::gemini::Client::new("test", Default::default()).unwrap());
    *lock(&shared.client) =
        Some(super::super::CachedClient { client: client.clone(), secret: "test".into(), checked: Instant::now() });
    let cached = shared.preflight_with(&token, || panic!("no read")).unwrap();
    assert!(Arc::ptr_eq(&client, &cached));
}

#[test]
fn interrupted_modifier_chord_must_fully_release_before_a_real_tap() {
    let option = Modifiers { option: true, ..Modifiers::NONE };
    let chord = Modifiers { shift: true, ..option };
    for mode in [HotkeyMode::Toggle, HotkeyMode::Hold] {
        for interrupted in [chord, option] {
            let mut f = Fixture::new();
            lock(&f.runner.shared.data).settings.hotkey_mode = mode;
            f.runner.matcher = Matcher::new(crate::hotkey::Hotkey { key_code: None, modifiers: option });
            let flags = |modifiers| KeyInput::Flags { modifiers };
            f.key(flags(chord));
            f.runner.handle(Command::TapInterrupted(interrupted));
            f.key(flags(option));
            assert_eq!(f.view().phase, Phase::Idle);
            f.key(flags(Modifiers::NONE));
            assert_eq!(f.view().phase, Phase::Idle);
            f.key(flags(option));
            if mode == HotkeyMode::Toggle {
                f.key(flags(Modifiers::NONE));
            }
            assert_eq!(f.view().phase, Phase::Recording);
        }
    }
}

#[test]
fn option_chord_keeps_a_menu_bar_recording_but_cancels_its_own_hold() {
    let option = Modifiers { option: true, ..Modifiers::NONE };
    let flags = |modifiers| KeyInput::Flags { modifiers };
    let chord = KeyInput::Down { code: 123, modifiers: option, repeat: false };
    let mut f = Fixture::new();
    f.runner.matcher = Matcher::new(crate::hotkey::Hotkey::option());
    // Recording started from the menu bar, then Option+Left to move a word.
    f.runner.handle(Command::Start);
    assert_eq!(f.view().phase, Phase::Recording);
    f.key(flags(option));
    f.key(chord);
    assert_eq!(f.view().phase, Phase::Recording);
    f.key(flags(Modifiers::NONE));
    f.runner.handle(Command::Cancel(Instant::now()));

    // A recording started by the Option press itself is still cancelled by a chord.
    let mut f = Fixture::new();
    f.runner.matcher = Matcher::new(crate::hotkey::Hotkey::option());
    f.key(flags(option));
    assert_eq!(f.view().phase, Phase::Recording);
    f.key(chord);
    assert_eq!(f.view().phase, Phase::Idle);
}

#[test]
fn clicking_while_hold_is_down_keeps_the_dictation() {
    let option = Modifiers { option: true, ..Modifiers::NONE };
    let mut f = Fixture::new();
    f.runner.matcher = Matcher::new(crate::hotkey::Hotkey::option());
    f.key(KeyInput::Flags { modifiers: option });
    assert_eq!(f.view().phase, Phase::Recording);
    f.key(KeyInput::Mouse { modifiers: option, drag: false });
    assert_eq!(f.view().phase, Phase::Recording);
    f.key(KeyInput::Flags { modifiers: Modifiers::NONE });
    assert_ne!(f.view().phase, Phase::Recording);
}

#[test]
fn option_click_disarms_a_menu_bar_recording_and_option_drag_cancels_a_hold() {
    let option = Modifiers { option: true, ..Modifiers::NONE };
    let flags = |modifiers| KeyInput::Flags { modifiers };
    let mut f = Fixture::new();
    f.runner.matcher = Matcher::new(crate::hotkey::Hotkey::option());
    f.runner.handle(Command::Start);
    f.key(flags(option));
    f.key(KeyInput::Mouse { modifiers: option, drag: false });
    f.key(flags(Modifiers::NONE));
    assert_eq!(f.view().phase, Phase::Recording);

    let mut f = Fixture::new();
    f.runner.matcher = Matcher::new(crate::hotkey::Hotkey::option());
    f.key(flags(option));
    assert_eq!(f.view().phase, Phase::Recording);
    f.key(KeyInput::Mouse { modifiers: option, drag: true });
    assert_eq!(f.view().phase, Phase::Idle);
}

/// Puts the runner in Pasting for a new session, as a transcript would.
fn pasting(f: &mut Fixture) -> u64 {
    f.runner.machine.apply(Event::Start).unwrap();
    f.runner.machine.apply(Event::Stop).unwrap();
    let session = f.runner.machine.session();
    f.runner.machine.apply(Event::Transcribed { session }).unwrap();
    session
}

#[cfg(windows)]
#[test]
fn a_refused_insertion_shows_a_notice_and_a_cancel_or_insert_goes_idle() {
    let mut f = Fixture::new();
    let session = pasting(&mut f);
    f.runner.pasted(session, PasteOutcome::ReadOnly);
    let view = f.view();
    assert_eq!(view.phase, Phase::Error, "the HUD shows refusals");
    assert_eq!(view.error.as_deref(), Some(paste::message(PasteOutcome::ReadOnly)));
    assert!(f.runner.error_at.is_some(), "held, then idle");
    f.runner.handle(Command::Cancel(Instant::now()));
    assert_eq!(f.view().phase, Phase::Idle, "Escape dismisses the notice");

    for (outcome, line) in [
        (PasteOutcome::Cancelled, "Cancelled: nothing typed. The text is in History"),
        (PasteOutcome::Pasted, "Inserted into the app"),
    ] {
        let session = pasting(&mut f);
        f.runner.pasted(session, outcome);
        let view = f.view();
        assert_eq!((view.phase, view.error), (Phase::Idle, None));
        assert_eq!(view.message.as_deref(), Some(line));
    }
}

#[cfg(windows)]
#[test]
fn a_late_delivery_result_never_touches_the_next_session() {
    let mut f = Fixture::new();
    let old = pasting(&mut f);
    f.runner.pasted(old, PasteOutcome::Pasted);
    let new = pasting(&mut f);
    for outcome in [PasteOutcome::Cancelled, PasteOutcome::ReadOnly, PasteOutcome::Pasted] {
        f.runner.pasted(old, outcome);
        assert_eq!(f.view().phase, Phase::Idle, "{outcome:?}");
        assert_eq!(f.runner.machine.phase(), Phase::Pasting, "{outcome:?}");
    }
    f.runner.pasted(new, PasteOutcome::Pasted);
    assert_eq!(f.view().message.as_deref(), Some("Inserted into the app"));
}

#[cfg(windows)]
#[test]
fn history_only_persists_the_transcript_without_insertion() {
    let mut f = Fixture::new();
    let dir = tempfile::tempdir().unwrap();
    let shared = Arc::get_mut(&mut f.runner.shared).unwrap();
    shared.store = Store::new(dir.path());
    shared.history = crate::history_worker::HistoryWorker::start(&shared.store, Default::default(), || {});
    lock(&shared.data).settings.paste_method = PasteMethod::CopyOnly;

    f.runner.machine.apply(Event::Start).unwrap();
    f.runner.machine.apply(Event::Stop).unwrap();
    let session = f.runner.machine.session();
    let transcript = "History fixture Đà Nẵng 😀";
    f.runner.transcribed(
        session,
        Ok(Outcome {
            text: transcript.into(),
            mode: crate::gemini::Mode::Vocabulary,
            model: "fixture".into(),
            language_code: Some("vi".into()),
            duration_ms: 100,
            latency_ms: 0,
            audio_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            segments: vec![],
            truncated: false,
            transport: crate::history::Transport::Batch,
        }),
    );
    let command = f.commands.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(command, Command::Pasted { outcome: PasteOutcome::Kept, .. }));
    f.runner.handle(command);
    assert_eq!(f.view().phase, Phase::Idle);
    assert!(f.runner.shared.history.shutdown(Instant::now() + Duration::from_secs(5)));
    let saved = Store::new(dir.path()).load_history();
    assert_eq!(saved.entries.len(), 1);
    assert_eq!(saved.entries[0].transcript, transcript);
}

#[cfg(target_os = "macos")]
#[test]
fn missing_post_access_is_a_notice_not_a_paste_confirmation() {
    let mut f = Fixture::new();
    let session = pasting(&mut f);
    f.runner.pasted(session, PasteOutcome::PostDenied);
    assert_eq!(f.view().phase, Phase::Error);
    assert!(f.view().error.as_deref().unwrap().contains("Post Events"));
    assert!(f.view().message.is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn held_modifiers_show_recovery_notice_on_the_hud() {
    let mut f = Fixture::new();
    let session = pasting(&mut f);
    f.runner.pasted(session, PasteOutcome::ModifiersHeld);
    let view = f.view();
    assert_eq!(view.phase, Phase::Error);
    assert_eq!(view.error.as_deref(), Some("Release modifier keys to paste. Text is in History"));
    assert!(view.message.is_none());
    assert!(f.runner.error_at.is_some());
}

#[cfg(target_os = "macos")]
#[test]
fn escape_and_cancel_interrupt_only_the_active_paste() {
    for escape in [false, true] {
        let mut f = Fixture::new();
        let session = pasting(&mut f);
        let token = f.runner.cancel.clone();
        if escape {
            f.key(down(KEY_ESCAPE));
        } else {
            f.runner.handle(Command::Cancel(Instant::now()));
        }
        assert!(token.load(Ordering::Acquire));
        assert_eq!(f.runner.machine.phase(), Phase::Pasting);
        f.runner.pasted(session, PasteOutcome::Cancelled);
        assert_eq!(f.view().phase, Phase::Idle);
        assert!(f.view().message.unwrap().contains("History"));
        f.runner.handle(Command::Start);
        assert!(!f.runner.cancel.load(Ordering::Acquire));
        assert!(token.load(Ordering::Acquire));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn escape_and_cancel_stop_paced_paste_last_but_not_the_next_replay() {
    use crate::engine::Replay;

    for escape in [true, false] {
        let mut f = Fixture::new();
        let replay = Replay::register(f.runner.shared.clone());
        let mut sent = Vec::new();
        let completed = paste::guarded_chunks("a😀\nb", true, &replay.cancel, |units| {
            sent.extend_from_slice(units);
            if escape {
                f.key(down(KEY_ESCAPE));
            } else {
                f.runner.handle(Command::Cancel(Instant::now()));
            }
            true
        });
        assert!(!completed);
        assert_eq!(sent, [u16::from(b'a')]);
        assert_eq!(f.view().phase, Phase::Idle);
        assert!(!f.runner.cancel.load(Ordering::Acquire));
        replay.finish(Some("Cancelled"));
        assert!(f.view().replay.is_none());

        let next = Replay::register(f.runner.shared.clone());
        drop(replay); // The previous worker may still have been restoring.
        let mut count = 0;
        assert!(paste::guarded_chunks("x😀\ny", true, &next.cancel, |_| {
            count += 1;
            true
        }));
        assert_eq!(count, 4);
        f.key(down(KEY_ESCAPE));
        assert!(next.cancel.load(Ordering::Acquire));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn idle_escape_and_stale_replay_events_cannot_cancel_a_later_delivery() {
    use crate::engine::Replay;

    let mut f = Fixture::new();
    f.key(down(KEY_ESCAPE));
    assert_eq!(f.view().phase, Phase::Idle);
    assert!(f.view().replay.is_none() && f.wakes.try_recv().is_err());

    let old = Replay::register(f.runner.shared.clone());
    let current = Replay::register(f.runner.shared.clone());
    assert!(old.cancel.load(Ordering::Acquire));
    assert_eq!(f.wakes.try_iter().count(), 2);
    old.finish(Some("Stale"));
    drop(old);
    assert!(f.view().message.is_none() && f.wakes.try_recv().is_err());
    let before = f.view().replay.unwrap().0 - Duration::from_millis(1);
    f.runner.handle(Command::Key(down(KEY_ESCAPE), before));
    f.runner.handle(Command::Cancel(before));
    f.key(KeyInput::Down { code: KEY_ESCAPE, modifiers: Modifiers::NONE, repeat: true });
    assert!(!current.cancel.load(Ordering::Acquire));
    drop(current); // A failed spawn never gets a delivery callback.
    f.wakes.try_recv().unwrap();
    assert!(f.view().replay.is_none());
    assert!(f.wakes.try_recv().is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn replay_publishes_both_edges_while_idle_without_a_key_tap() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use crate::engine::Replay;

    for outcome in [Some("Pasted"), Some("Cancelled"), Some("Failed"), None] {
        let mut f = Fixture::new();
        let shared = f.runner.shared.clone();
        let snapshot = || shared.snapshot(shared.version.load(Ordering::SeqCst), false);
        let before = snapshot();
        assert!(!before.replaying);
        let replay = Replay::register(shared.clone());
        f.wakes.try_recv().unwrap();
        let active = snapshot();
        assert!(active.replaying && !active.key_tap_active);
        assert_eq!(active.phase, "idle");
        assert_eq!(active.version, before.version + 1);

        if outcome == Some("Cancelled") {
            f.runner.handle(Command::Cancel(Instant::now()));
            assert!(replay.cancel.load(Ordering::Acquire));
        }
        if let Some(message) = outcome {
            replay.finish(Some(message));
            drop(replay);
        } else {
            assert!(
                catch_unwind(AssertUnwindSafe(move || {
                    let _guard = replay;
                    panic!("delivery failed before callback");
                }))
                .is_err()
            );
        }
        assert_eq!(f.wakes.try_iter().count(), 1);
        let after = snapshot();
        assert_eq!(after.version, active.version + 1);
        assert_eq!(after.phase, "idle");
        assert!(!after.replaying);
        assert_eq!(after.message.as_deref(), outcome);
    }
}

#[cfg(not(windows))]
#[test]
fn right_option_hold_cancels_on_click_and_toggle_acts_on_release() {
    let option = Modifiers { option: true, ..Modifiers::NONE };
    let down = KeyInput::MacFlags { code: 61, flags: 0x0008_0040 };
    let up = KeyInput::MacFlags { code: 61, flags: 0 };
    for mode in [HotkeyMode::Hold, HotkeyMode::Toggle] {
        let mut f = Fixture::new();
        lock(&f.runner.shared.data).settings.hotkey_mode = mode;
        f.runner.matcher = Matcher::new(crate::hotkey::Hotkey::right_option());
        f.key(down);
        assert_eq!(f.view().phase, if mode == HotkeyMode::Hold { Phase::Recording } else { Phase::Idle });
        f.key(KeyInput::Mouse { modifiers: option, drag: false });
        f.key(up);
        assert_eq!(f.view().phase, Phase::Idle);

        f.key(down);
        if mode == HotkeyMode::Toggle {
            f.key(up);
            assert_eq!(f.view().phase, Phase::Recording);
            f.key(down);
        }
        assert_eq!(f.view().phase, Phase::Recording);
        f.key(up);
        assert_ne!(f.view().phase, Phase::Recording);
    }
}

#[cfg(not(windows))]
#[test]
fn selecting_right_option_during_capture_keeps_the_first_press_for_dictation() {
    let mut f = Fixture::new();
    let temp = tempfile::tempdir().unwrap();
    Arc::get_mut(&mut f.runner.shared).unwrap().store = Store::new(temp.path());
    let right = crate::hotkey::Hotkey::right_option();
    f.runner.handle(Command::CaptureHotkey(true));
    assert!(f.view().capturing_hotkey);
    f.save(Edit::Hotkey(right)).unwrap();
    assert!(!f.view().capturing_hotkey);

    f.key(KeyInput::MacFlags { code: 61, flags: 0x0008_0040 });
    assert_eq!(f.view().phase, Phase::Recording);
    assert!((f.audio)().unwrap().collect);
    f.key(KeyInput::MacFlags { code: 61, flags: 0 });
    assert_eq!(f.view().phase, Phase::Idle);
    assert_eq!(f.runner.shared.store.load_settings().hotkey, right);
}

#[test]
fn only_a_successful_hotkey_edit_ends_capture() {
    let mut f = Fixture::new();
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("not-a-directory");
    std::fs::write(&file, "").unwrap();
    let shared = Arc::get_mut(&mut f.runner.shared).unwrap();
    shared.store = Store::new(file);
    let current = f.runner.matcher.hotkey();
    f.runner.handle(Command::CaptureHotkey(true));
    assert!(f.save(Edit::Hotkey(current)).is_err());
    assert!(f.view().capturing_hotkey);

    Arc::get_mut(&mut f.runner.shared).unwrap().store = Store::new(temp.path());
    f.save(Edit::Hotkey(current)).unwrap();
    assert!(!f.view().capturing_hotkey);

    f.runner.handle(Command::CaptureHotkey(true));
    let settings = f.runner.shared.settings();
    let prefs = Preferences { history_limit: settings.history_limit + 1, ..Preferences::from(&settings) };
    f.save(Edit::Preferences(prefs)).unwrap();
    assert!(f.view().capturing_hotkey);

    let mut settings = f.runner.shared.settings();
    settings.hotkey = crate::hotkey::Hotkey::default();
    f.save(Edit::Replace(Box::new(settings))).unwrap();
    assert!(!f.view().capturing_hotkey);
}

#[test]
fn queued_preferences_save_preserves_a_just_captured_hotkey() {
    let mut f = Fixture::new();
    let temp = tempfile::tempdir().unwrap();
    Arc::get_mut(&mut f.runner.shared).unwrap().store = Store::new(temp.path());
    f.save(Edit::Hotkey(crate::hotkey::Hotkey::default())).unwrap();
    f.runner.handle(Command::CaptureHotkey(true));

    let (reply, saved) = mpsc::channel();
    f.runner.tx.send(Command::Key(down(KEY_F18), Instant::now())).unwrap();
    let snapshot = f.runner.shared.settings();
    assert_ne!(snapshot.hotkey, crate::hotkey::Hotkey::f18());
    let prefs = Preferences { hotkey_mode: HotkeyMode::Toggle, ..Preferences::from(&snapshot) };
    f.runner.tx.send(Command::SaveSettings(Edit::Preferences(prefs), reply)).unwrap();

    f.runner.handle(f.commands.try_recv().unwrap());
    assert_eq!(f.runner.shared.settings().hotkey, crate::hotkey::Hotkey::f18());
    f.runner.handle(f.commands.try_recv().unwrap());

    assert!(!f.view().capturing_hotkey);
    let saved = saved.try_recv().unwrap().unwrap();
    assert_eq!(f.runner.matcher.hotkey(), crate::hotkey::Hotkey::f18());
    assert_eq!(saved.hotkey, crate::hotkey::Hotkey::f18());
    assert_eq!(saved.hotkey_mode, HotkeyMode::Toggle);
    assert_eq!(f.runner.shared.store.load_settings(), saved);
}

mod client_cache {
    use crate::engine::*;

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

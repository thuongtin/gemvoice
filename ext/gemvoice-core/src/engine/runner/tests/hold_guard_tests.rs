//! A Hold release the key tap never delivers, with a scripted key state.
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;

use super::*;
use crate::hotkey::Hotkey;
use crate::platform::key_state::KeyState::{self, Down, Unknown, Up};

struct Guarded {
    f: Fixture,
    state: Arc<Mutex<KeyState>>,
    reads: Arc<AtomicUsize>,
    /// The instant of the last reading.
    now: Instant,
}

impl Guarded {
    fn new() -> Self {
        let mut f = Fixture::new();
        let (state, reads) = (Arc::new(Mutex::new(Down)), Arc::new(AtomicUsize::new(0)));
        let (source, count) = (state.clone(), reads.clone());
        f.runner.hold_guard = hold_guard::HoldGuard::new(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            *lock(&source)
        });
        Guarded { f, state, reads, now: Instant::now() }
    }

    /// Presses F18 and lets the microphone open.
    fn recording(&mut self) {
        let request = self.f.press();
        self.f.deliver(request, true);
        self.now = Instant::now();
    }

    /// One poll later, with the keyboard in `state`.
    fn poll(&mut self, state: KeyState) {
        *lock(&self.state) = state;
        self.now += RECORDING_POLL;
        self.f.runner.check_hold(self.now);
    }

    /// Whether the recording was told to end after its tail.
    fn releasing(&self) -> bool {
        self.f.runner.recorder.release_wait(Duration::MAX) < Duration::MAX
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::Relaxed)
    }
}

#[test]
fn a_missed_release_ends_the_recording_like_a_normal_one() {
    let mut g = Guarded::new();
    g.recording();
    let cancelled = g.f.runner.cancel.clone();
    g.poll(Down);
    g.poll(Up);
    assert!(!g.releasing(), "one reading is no proof");
    g.poll(Up);
    assert!(g.releasing());
    assert_eq!(g.f.view().phase, Phase::Recording, "the tail is still recorded");
    assert!(!cancelled.load(Ordering::Acquire));
    assert!(!g.f.runner.matcher.is_held());

    // The late release and further polls add nothing.
    let due = g.f.runner.recorder.release_wait(Duration::MAX);
    let reads = g.reads();
    g.f.runner.handle(Command::Key(UP, g.now + Duration::from_secs(5)));
    g.poll(Up);
    assert!(g.f.runner.recorder.release_wait(Duration::MAX) <= due);
    assert_eq!(g.reads(), reads);
    assert!(!cancelled.load(Ordering::Acquire));
}

#[test]
fn a_missed_release_while_the_microphone_opens_cancels_like_a_normal_one() {
    let mut g = Guarded::new();
    let request = g.f.press();
    g.now = Instant::now();
    g.poll(Up);
    g.poll(Up);
    assert!(request.cancelled.load(Ordering::Acquire));
    assert_eq!(g.f.view().phase, Phase::Idle);
}

#[test]
fn a_late_release_leaves_the_next_press_alone() {
    let mut g = Guarded::new();
    let _first = g.f.press();
    g.now = Instant::now();
    g.poll(Up);
    g.poll(Up);
    assert_eq!(g.f.view().phase, Phase::Idle);
    g.f.key(UP);
    assert_eq!(g.f.view().phase, Phase::Idle);
    assert!((g.f.audio)().is_none(), "the discard of the first press");
    *lock(&g.state) = Down;
    g.recording();
    g.poll(Down);
    g.poll(Up);
    g.poll(Down);
    assert!(!g.releasing());
    g.f.key(UP);
    assert!(g.releasing(), "the next press ends on its own release");
}

#[test]
fn a_long_hold_is_never_cut() {
    let mut g = Guarded::new();
    g.recording();
    for i in 0..4000 {
        // A single stray reading now and then must not add up.
        g.poll(match i % 5 {
            0 => Up,
            1 => Unknown,
            _ => Down,
        });
    }
    assert!(!g.releasing());
    assert_eq!(g.f.view().phase, Phase::Recording);
}

#[test]
fn an_unreadable_key_counts_as_held() {
    // Unknown throughout, before and between the ups, or never seen down.
    for (first, later) in [(Unknown, [Unknown; 2]), (Down, [Up, Unknown]), (Up, [Up; 2]), (Unknown, [Up; 2])] {
        let mut g = Guarded::new();
        *lock(&g.state) = first;
        g.recording();
        for _ in 0..50 {
            later.into_iter().for_each(|state| g.poll(state));
        }
        assert!(!g.releasing(), "{first:?} {later:?}");
        g.f.key(UP);
        assert!(g.releasing(), "the real release still works");
    }
}

#[test]
fn readings_closer_than_a_poll_do_not_count_twice() {
    let mut g = Guarded::new();
    g.recording();
    g.poll(Up);
    for _ in 0..20 {
        g.f.runner.check_hold(g.now + RECORDING_POLL / 2);
    }
    assert!(!g.releasing());
}

#[test]
fn only_a_hold_press_is_checked() {
    // Idle.
    let mut g = Guarded::new();
    g.poll(Up);
    assert_eq!(g.reads(), 0);

    // Toggle.
    lock(&g.f.runner.shared.data).settings.hotkey_mode = HotkeyMode::Toggle;
    g.recording();
    (0..10).for_each(|_| g.poll(Up));
    assert_eq!((g.reads(), g.releasing()), (0, false));

    // The menu bar and a phone, with Hold selected.
    for phone in [false, true] {
        let mut g = Guarded::new();
        let (reply, _answer) = mpsc::channel();
        g.f.runner.handle(if phone {
            Command::PhoneStart(crate::platform::audio::RemoteMic::new(), reply)
        } else {
            Command::Start
        });
        (0..10).for_each(|_| g.poll(Up));
        assert_eq!((g.reads(), g.f.view().phase), (0, Phase::Recording));
    }
}

#[test]
fn a_tap_gap_keeps_a_guarded_recording() {
    // Still held: the real release ends it. Released in the gap: the guard does.
    for released_in_gap in [false, true] {
        let mut g = Guarded::new();
        g.recording();
        g.f.runner.handle(Command::TapInterrupted(Modifiers::NONE));
        assert_eq!(g.f.view().phase, Phase::Recording);
        assert!(!g.releasing());
        if released_in_gap {
            g.poll(Up);
            g.poll(Up);
        } else {
            g.poll(Down);
            g.f.key(UP);
        }
        assert!(g.releasing());
    }
}

#[test]
fn every_shortcut_kind_accepts_a_fresh_press_after_a_missed_release() {
    let option = Modifiers { option: true, ..Modifiers::NONE };
    let flags = |code, flags| KeyInput::MacFlags { code, flags };
    let combo = Hotkey { key_code: Some(49), modifiers: option };
    let space = KeyInput::Down { code: 49, modifiers: option, repeat: false };
    for (hotkey, press, late) in [
        (Hotkey::option(), flags(58, 0x0008_0020), flags(58, 0)),
        (Hotkey::right_option(), flags(61, 0x0008_0040), flags(61, 0)),
        (combo, space, KeyInput::Up { code: 49, modifiers: Modifiers::NONE }),
    ] {
        for late_arrives in [true, false] {
            let mut g = Guarded::new();
            g.f.runner.matcher = Matcher::new(hotkey);
            g.f.key(press);
            g.now = Instant::now();
            g.poll(Up);
            g.poll(Up);
            assert_eq!(g.f.view().phase, Phase::Idle, "{hotkey:?}");
            if late_arrives {
                g.f.key(late);
                assert_eq!(g.f.view().phase, Phase::Idle, "{hotkey:?}");
            }
            g.f.key(press);
            assert_eq!(g.f.view().phase, Phase::Recording, "{hotkey:?}");
        }
    }
}

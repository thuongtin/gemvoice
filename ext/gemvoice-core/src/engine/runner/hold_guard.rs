//! Ends a Hold recording whose release never reached the key tap (macOS).
//!
//! It runs on the recording poll that already exists, so an idle app gets no
//! extra wake-up, and it only ever turns a missed release into a normal one:
//! anything unreadable or unproven counts as still held.

use std::time::Instant;

use serde_json::json;

use super::{RECORDING_POLL, Runner};
use crate::debug_log;
use crate::hotkey::{Hotkey, Modifiers};
use crate::platform::key_state::KeyState;
use crate::settings::HotkeyMode;
use crate::state_machine::Phase;

/// Consecutive `Up` readings, at least `RECORDING_POLL` apart, that prove a
/// release: found within about 0.3 s.
const UPS: u32 = 2;

pub(super) struct HoldGuard {
    read: Box<dyn Fn(Hotkey) -> KeyState + Send>,
    /// The shortcut as it was pressed; Settings may change it meanwhile.
    hotkey: Hotkey,
    /// Whether this press was ever read as down. Without that an `Up` may
    /// only mean that the key tables do not know the key's source.
    seen_down: bool,
    ups: u32,
    last: Option<Instant>,
}

impl HoldGuard {
    pub(super) fn new(read: impl Fn(Hotkey) -> KeyState + Send + 'static) -> HoldGuard {
        HoldGuard { read: Box::new(read), hotkey: Hotkey::default(), seen_down: false, ups: 0, last: None }
    }

    /// Starts over for a new press of `hotkey`.
    pub(super) fn arm(&mut self, hotkey: Hotkey) {
        self.hotkey = hotkey;
        self.seen_down = false;
        self.ups = 0;
        self.last = None;
    }

    /// Reads the shortcut when a reading is due; true once it is surely up.
    fn released(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|last| now.saturating_duration_since(last) < RECORDING_POLL) {
            return false;
        }
        self.last = Some(now);
        match (self.read)(self.hotkey) {
            KeyState::Down => {
                self.seen_down = true;
                self.ups = 0;
            }
            KeyState::Up if self.seen_down => self.ups += 1,
            KeyState::Up | KeyState::Unknown => self.ups = 0,
        }
        self.ups >= UPS
    }
}

impl Runner {
    /// Whether the recording belongs to a Hold press that is not released yet.
    fn holding(&self) -> bool {
        self.machine.phase() == Phase::Recording
            && self.held_session == Some(self.machine.session())
            && self.shared.settings().hotkey_mode == HotkeyMode::Hold
    }

    /// Whether the guard can be trusted to notice the release of this press.
    pub(super) fn hold_is_guarded(&self) -> bool {
        self.holding() && self.hold_guard.seen_down
    }

    pub(super) fn check_hold(&mut self, now: Instant) {
        if !self.holding() || !self.hold_guard.released(now) {
            return;
        }
        debug_log::event(
            "hotkey.release_missed",
            json!({ "session": self.machine.session(), "opening": self.opening.is_some() }),
        );
        // The matcher forgets the press, so a late release is no second edge.
        self.matcher.interrupt(Modifiers::NONE);
        self.held_session = None;
        if self.opening.is_some() {
            self.stop();
        } else {
            self.recorder.release(now);
        }
    }
}

//! macOS FlagsChanged reports the aggregate Option flag and, on hardware
//! events, the IOKit left/right device masks. The aggregate flag clears
//! only after both keys are up.

use super::{HotkeyEvent, KeyInput, Matcher, Modifiers};

pub(super) const KEY_RIGHT_OPTION: u16 = 61;
const LEFT_MASK: u64 = 0x20;
const RIGHT_MASK: u64 = 0x40;
const OPTION: Modifiers = Modifiers { option: true, ..Modifiers::NONE };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RightOptionState {
    Up,
    Down,
    // A tap interruption lost edges while Option was held. Do not infer a
    // press from a synthetic edge until we have seen a definite release.
    Unknown,
}

impl RightOptionState {
    fn after_flags(self, code: u16, flags: u64, modifiers: Modifiers) -> Self {
        if !modifiers.option || flags & (LEFT_MASK | RIGHT_MASK) == LEFT_MASK {
            return Self::Up;
        }
        if code != KEY_RIGHT_OPTION {
            return self;
        }
        if flags & RIGHT_MASK != 0 {
            return Self::Down;
        }
        // Synthetic events may omit both device bits. Only key 61 can
        // supply the missing edge; a left Option event cannot toggle it.
        match self {
            Self::Up => Self::Down,
            Self::Down => Self::Up,
            Self::Unknown => Self::Unknown,
        }
    }
}

impl Matcher {
    pub(super) fn feed_right_option(&mut self, input: KeyInput) -> Option<HotkeyEvent> {
        let (code, modifiers, next) = match input {
            KeyInput::MacFlags { code, flags } => {
                let modifiers = Modifiers::from_cg_flags(flags);
                (code, modifiers, self.right_option.after_flags(code, flags, modifiers))
            }
            KeyInput::Flags { modifiers } if !modifiers.option => (0, modifiers, RightOptionState::Up),
            KeyInput::Down { modifiers, .. } | KeyInput::Mouse { modifiers, .. }
                if modifiers.option && self.right_option != RightOptionState::Up =>
            {
                return self.abort();
            }
            _ => return None,
        };
        let previous = std::mem::replace(&mut self.right_option, next);
        match next {
            RightOptionState::Up => {
                self.spoiled = false;
                self.release()
            }
            RightOptionState::Down if modifiers != OPTION => self.abort(),
            RightOptionState::Down if code == KEY_RIGHT_OPTION && previous == RightOptionState::Up && !self.spoiled => {
                self.press()
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::{Capture, CaptureStep, Hotkey};
    use proptest::prelude::*;

    const LEFT: u16 = 58;
    const RIGHT: u16 = KEY_RIGHT_OPTION;
    const ALT: u64 = 0x0008_0000;

    fn flags(code: u16, flags: u64) -> KeyInput {
        KeyInput::MacFlags { code, flags }
    }

    #[test]
    fn right_does_not_wait_for_left_option_to_release() {
        for sides in [true, false] {
            let mask = |side| if sides { side } else { 0 };
            for left_first in [true, false] {
                let mut m = Matcher::new(Hotkey::right_option());
                if left_first {
                    assert_eq!(m.feed(flags(LEFT, ALT | mask(LEFT_MASK))), None);
                }
                let both = ALT | mask(LEFT_MASK | RIGHT_MASK);
                let press = if left_first { both } else { ALT | mask(RIGHT_MASK) };
                assert_eq!(m.feed(flags(RIGHT, press)), Some(HotkeyEvent::Pressed));
                if !left_first {
                    assert_eq!(m.feed(flags(LEFT, both)), None);
                }
                assert!(m.is_held());
                assert_eq!(m.feed(flags(RIGHT, ALT | mask(LEFT_MASK))), Some(HotkeyEvent::Released));
                assert_eq!(m.feed(flags(LEFT, 0)), None);
                assert!(!m.is_held());
            }
        }
    }

    #[test]
    fn chords_abort_and_a_fresh_press_works_with_left_still_down() {
        for chord in [
            KeyInput::Down { code: 14, modifiers: OPTION, repeat: false },
            KeyInput::Mouse { modifiers: OPTION, drag: false },
            KeyInput::Mouse { modifiers: OPTION, drag: true },
            flags(56, ALT | LEFT_MASK | RIGHT_MASK | 0x0002_0000),
        ] {
            let mut m = Matcher::new(Hotkey::right_option());
            let down = flags(RIGHT, ALT | LEFT_MASK | RIGHT_MASK);
            let up = flags(RIGHT, ALT | LEFT_MASK);
            assert_eq!(m.feed(down), Some(HotkeyEvent::Pressed));
            assert_eq!(m.feed(chord), Some(HotkeyEvent::Aborted));
            assert_eq!(m.feed(flags(56, ALT | LEFT_MASK | RIGHT_MASK)), None);
            assert_eq!(m.feed(up), None);
            assert_eq!(m.feed(down), Some(HotkeyEvent::Pressed));
            // Aggregate clear wins over even a contradictory device bit.
            assert_eq!(m.feed(flags(LEFT, RIGHT_MASK)), Some(HotkeyEvent::Released));
        }
    }

    #[test]
    fn tap_interrupt_disarms_ambiguous_synthetic_edges_until_option_clears() {
        let mut m = Matcher::new(Hotkey::right_option());
        m.interrupt(OPTION);
        assert_eq!(m.feed(flags(RIGHT, ALT)), None);
        assert_eq!(m.feed(flags(LEFT, 0)), None);
        assert_eq!(m.feed(flags(RIGHT, ALT)), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(flags(RIGHT, 0)), Some(HotkeyEvent::Released));
    }

    #[test]
    fn generic_option_matches_either_side_and_recorder_keeps_generic_option() {
        for (code, mask) in [(LEFT, LEFT_MASK), (RIGHT, RIGHT_MASK)] {
            let mut m = Matcher::new(Hotkey::option());
            let mut capture = Capture::default();
            assert_eq!(m.feed(flags(code, ALT | mask)), Some(HotkeyEvent::Pressed));
            assert_eq!(capture.feed(flags(code, ALT | mask)), CaptureStep::Pending);
            assert_eq!(m.feed(flags(code, 0)), Some(HotkeyEvent::Released));
            assert_eq!(capture.feed(flags(code, 0)), CaptureStep::Done(Hotkey::option()));
        }
    }

    proptest! {
        #[test]
        fn physical_edges_match_only_right_option(transitions in proptest::collection::vec(any::<bool>(), 0..128)) {
            let mut m = Matcher::new(Hotkey::right_option());
            let (mut left, mut right) = (false, false);
            for is_right in transitions {
                let code = if is_right { right = !right; RIGHT } else { left = !left; LEFT };
                let raw = if left || right { ALT } else { 0 }
                    | if left { LEFT_MASK } else { 0 }
                    | if right { RIGHT_MASK } else { 0 };
                let expected = is_right.then_some(if right { HotkeyEvent::Pressed } else { HotkeyEvent::Released });
                prop_assert_eq!(m.feed(flags(code, raw)), expected);
                prop_assert_eq!(m.is_held(), right);
            }
        }
    }
}

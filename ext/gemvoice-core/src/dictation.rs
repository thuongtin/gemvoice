//! What a hotkey event means in the current phase, for Hold and Toggle
//! modes. Kept pure so the mapping is property-tested.

use crate::hotkey::HotkeyEvent;
use crate::settings::HotkeyMode;
use crate::state_machine::Phase;

/// What the engine should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Cancel,
}

/// The action for a hotkey event, if any.
///
/// Hold: press starts, release stops, an aborted chord cancels. Toggle:
/// press starts when idle and stops while recording; release is ignored.
/// Presses while transcribing or pasting do nothing, so a dictation is never
/// started on top of another.
pub fn action_for(mode: HotkeyMode, phase: Phase, event: HotkeyEvent) -> Option<Action> {
    let can_start = matches!(phase, Phase::Idle | Phase::Error);
    let recording = phase == Phase::Recording;
    match (mode, event) {
        (_, HotkeyEvent::Pressed) if can_start => Some(Action::Start),
        (HotkeyMode::Toggle, HotkeyEvent::Pressed) if recording => Some(Action::Stop),
        (HotkeyMode::Hold, HotkeyEvent::Released) if recording => Some(Action::Stop),
        (_, HotkeyEvent::Aborted) if recording => Some(Action::Cancel),
        _ => None,
    }
}

/// Escape cancels while recording or waiting for the transcript.
pub fn escape_cancels(phase: Phase) -> bool {
    matches!(phase, Phase::Recording | Phase::Transcribing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state_machine::{Event, Machine};
    use proptest::prelude::*;

    #[test]
    fn hold_and_toggle() {
        assert_eq!(action_for(HotkeyMode::Hold, Phase::Idle, HotkeyEvent::Pressed), Some(Action::Start));
        assert_eq!(action_for(HotkeyMode::Hold, Phase::Recording, HotkeyEvent::Released), Some(Action::Stop));
        assert_eq!(action_for(HotkeyMode::Toggle, Phase::Recording, HotkeyEvent::Released), None);
        assert_eq!(action_for(HotkeyMode::Toggle, Phase::Recording, HotkeyEvent::Pressed), Some(Action::Stop));
        assert_eq!(action_for(HotkeyMode::Hold, Phase::Transcribing, HotkeyEvent::Pressed), None);
        assert_eq!(action_for(HotkeyMode::Hold, Phase::Recording, HotkeyEvent::Aborted), Some(Action::Cancel));
    }

    fn mode() -> impl Strategy<Value = HotkeyMode> {
        prop_oneof![Just(HotkeyMode::Hold), Just(HotkeyMode::Toggle)]
    }

    fn event() -> impl Strategy<Value = HotkeyEvent> {
        prop_oneof![Just(HotkeyEvent::Pressed), Just(HotkeyEvent::Released), Just(HotkeyEvent::Aborted)]
    }

    proptest! {
        /// Every action the mapping asks for is a valid transition.
        #[test]
        fn actions_are_valid_transitions(mode in mode(), events in proptest::collection::vec(event(), 0..60)) {
            let mut machine = Machine::default();
            for e in events {
                let phase = machine.phase();
                if let Some(action) = action_for(mode, phase, e) {
                    let result = match action {
                        Action::Start => machine.apply(Event::Start),
                        Action::Stop => machine.apply(Event::Stop),
                        Action::Cancel => machine.apply(Event::Cancel).and_then(|_| machine.apply(Event::Cancelled)),
                    };
                    prop_assert!(result.is_ok());
                }
                if machine.phase() == Phase::Transcribing {
                    let session = machine.session();
                    machine.apply(Event::Transcribed { session }).unwrap();
                    machine.apply(Event::Pasted { session }).unwrap();
                }
            }
        }
    }
}

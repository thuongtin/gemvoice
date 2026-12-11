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
/// A modifier-only hotkey (`modifier_only`) in Toggle mode acts on a clean
/// release instead, so a shortcut that begins with it (Cmd+Tab with Command)
/// neither starts nor stops a recording. Presses while transcribing or
/// pasting do nothing, so a dictation is never started on top of another.
pub fn action_for(mode: HotkeyMode, phase: Phase, event: HotkeyEvent, modifier_only: bool) -> Option<Action> {
    let can_start = matches!(phase, Phase::Idle | Phase::Error);
    let recording = phase == Phase::Recording;
    if mode == HotkeyMode::Toggle && modifier_only {
        return match event {
            HotkeyEvent::Released if can_start => Some(Action::Start),
            HotkeyEvent::Released if recording => Some(Action::Stop),
            _ => None,
        };
    }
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
        assert_eq!(action_for(HotkeyMode::Hold, Phase::Idle, HotkeyEvent::Pressed, false), Some(Action::Start));
        assert_eq!(action_for(HotkeyMode::Hold, Phase::Recording, HotkeyEvent::Released, false), Some(Action::Stop));
        assert_eq!(action_for(HotkeyMode::Toggle, Phase::Recording, HotkeyEvent::Released, false), None);
        assert_eq!(action_for(HotkeyMode::Toggle, Phase::Recording, HotkeyEvent::Pressed, false), Some(Action::Stop));
        assert_eq!(action_for(HotkeyMode::Hold, Phase::Transcribing, HotkeyEvent::Pressed, false), None);
        assert_eq!(action_for(HotkeyMode::Hold, Phase::Recording, HotkeyEvent::Aborted, false), Some(Action::Cancel));
    }

    #[test]
    fn modifier_only_toggle_acts_on_a_clean_release() {
        let toggle = |phase, event| action_for(HotkeyMode::Toggle, phase, event, true);
        assert_eq!(toggle(Phase::Idle, HotkeyEvent::Pressed), None);
        assert_eq!(toggle(Phase::Idle, HotkeyEvent::Released), Some(Action::Start));
        assert_eq!(toggle(Phase::Recording, HotkeyEvent::Pressed), None);
        // Cmd+Tab while recording: the chord aborts and the recording goes on.
        assert_eq!(toggle(Phase::Recording, HotkeyEvent::Aborted), None);
        assert_eq!(toggle(Phase::Recording, HotkeyEvent::Released), Some(Action::Stop));
        // Hold keeps acting on the press.
        assert_eq!(action_for(HotkeyMode::Hold, Phase::Idle, HotkeyEvent::Pressed, true), Some(Action::Start));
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
        fn actions_are_valid_transitions(
            mode in mode(),
            modifier_only in any::<bool>(),
            events in proptest::collection::vec(event(), 0..60),
        ) {
            let mut machine = Machine::default();
            for e in events {
                let phase = machine.phase();
                if let Some(action) = action_for(mode, phase, e, modifier_only) {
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

//! The dictation state machine:
//! `Idle -> Recording -> Transcribing -> Pasting -> Idle`, with `Cancelling`
//! and `Error`.
//!
//! It is fail-closed: an event that does not apply in the current state is
//! refused and leaves the state as it was, a fault from any active state lands
//! in `Error` (never back in `Recording`), and results of an older session
//! (one that was cancelled or failed) are refused as stale.

use serde::Serialize;
use thiserror::Error;

/// A dictation phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Idle,
    Recording,
    Transcribing,
    Pasting,
    Cancelling,
    Error,
}

impl Phase {
    /// Stable lowercase name, as the UI shows it.
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Recording => "recording",
            Phase::Transcribing => "transcribing",
            Phase::Pasting => "pasting",
            Phase::Cancelling => "cancelling",
            Phase::Error => "error",
        }
    }

    /// Whether the microphone may be open in this phase.
    pub fn mic_open(self) -> bool {
        self == Phase::Recording
    }
}

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The user asked to start recording.
    Start,
    /// The user asked to stop recording and transcribe.
    Stop,
    /// The user cancelled (Escape, the HUD, the menu).
    Cancel,
    /// The recording was too short or silent; nothing is sent.
    Rejected,
    /// The transcription of `session` arrived.
    Transcribed { session: u64 },
    /// The paste of `session` finished.
    Pasted { session: u64 },
    /// Cancellation finished: the microphone is closed and work dropped.
    Cancelled,
    /// Something failed (device, network, API, paste).
    Fault,
    /// The user dismissed the error.
    Reset,
}

/// Why an event was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TransitionError {
    #[error("{event:?} does not apply while {phase:?}")]
    Invalid { phase: Phase, event: Event },
    #[error("result of session {got} arrived after session {current} started")]
    Stale { got: u64, current: u64 },
}

/// The machine: a phase and the session it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Machine {
    phase: Phase,
    session: u64,
}

impl Default for Machine {
    fn default() -> Self {
        Machine { phase: Phase::Idle, session: 0 }
    }
}

impl Machine {
    /// The current phase.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The current session, incremented on every `Start`.
    pub fn session(&self) -> u64 {
        self.session
    }

    /// Applies `event`; on error the machine is unchanged.
    pub fn apply(&mut self, event: Event) -> Result<Phase, TransitionError> {
        use Phase::*;
        let current = self.session;
        let check = |got: u64| {
            if got == current { Ok(()) } else { Err(TransitionError::Stale { got, current }) }
        };
        let next = match (self.phase, event) {
            (Idle | Error, Event::Start) => {
                self.session += 1;
                Recording
            }
            (Recording, Event::Stop) => Transcribing,
            (Recording, Event::Rejected) => Idle,
            (Recording | Transcribing, Event::Cancel) => Cancelling,
            (Transcribing, Event::Transcribed { session }) => {
                check(session)?;
                Pasting
            }
            (Pasting, Event::Pasted { session }) => {
                check(session)?;
                Idle
            }
            (Cancelling, Event::Cancelled) => Idle,
            (Recording | Transcribing | Pasting | Cancelling, Event::Fault) => Error,
            (Error, Event::Reset | Event::Cancel) => Idle,
            (_, Event::Transcribed { session } | Event::Pasted { session }) if session != current => {
                return Err(TransitionError::Stale { got: session, current });
            }
            (phase, event) => return Err(TransitionError::Invalid { phase, event }),
        };
        self.phase = next;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn happy_path() {
        let mut m = Machine::default();
        assert_eq!(m.apply(Event::Start), Ok(Phase::Recording));
        let s = m.session();
        assert_eq!(m.apply(Event::Stop), Ok(Phase::Transcribing));
        assert_eq!(m.apply(Event::Transcribed { session: s }), Ok(Phase::Pasting));
        assert_eq!(m.apply(Event::Pasted { session: s }), Ok(Phase::Idle));
    }

    #[test]
    fn cancelled_session_results_are_stale() {
        let mut m = Machine::default();
        m.apply(Event::Start).unwrap();
        let old = m.session();
        m.apply(Event::Stop).unwrap();
        m.apply(Event::Cancel).unwrap();
        m.apply(Event::Cancelled).unwrap();
        m.apply(Event::Start).unwrap();
        m.apply(Event::Stop).unwrap();
        assert_eq!(
            m.apply(Event::Transcribed { session: old }),
            Err(TransitionError::Stale { got: old, current: old + 1 })
        );
        assert_eq!(m.phase(), Phase::Transcribing);
    }

    #[test]
    fn idle_refuses_stop_and_fault() {
        let mut m = Machine::default();
        assert!(matches!(m.apply(Event::Stop), Err(TransitionError::Invalid { .. })));
        assert!(matches!(m.apply(Event::Fault), Err(TransitionError::Invalid { .. })));
        assert_eq!(m.phase(), Phase::Idle);
    }

    fn event() -> impl Strategy<Value = Event> {
        prop_oneof![
            Just(Event::Start),
            Just(Event::Stop),
            Just(Event::Cancel),
            Just(Event::Rejected),
            (0u64..4).prop_map(|session| Event::Transcribed { session }),
            (0u64..4).prop_map(|session| Event::Pasted { session }),
            Just(Event::Cancelled),
            Just(Event::Fault),
            Just(Event::Reset),
        ]
    }

    proptest! {
        #[test]
        fn invariants_hold(events in proptest::collection::vec(event(), 0..64)) {
            let mut m = Machine::default();
            for event in events {
                let before = m;
                match m.apply(event) {
                    Ok(next) => {
                        prop_assert_eq!(next, m.phase());
                        if next == Phase::Recording {
                            prop_assert_eq!(event, Event::Start);
                            prop_assert_eq!(m.session(), before.session() + 1);
                        } else {
                            prop_assert_eq!(m.session(), before.session());
                        }
                        if next == Phase::Pasting {
                            prop_assert_eq!(before.phase(), Phase::Transcribing);
                            prop_assert_eq!(event, Event::Transcribed { session: m.session() });
                        }
                        if event == Event::Fault {
                            prop_assert_eq!(next, Phase::Error);
                        }
                    }
                    Err(_) => prop_assert_eq!(m, before),
                }
            }
        }

        #[test]
        fn always_recoverable_to_idle(events in proptest::collection::vec(event(), 0..64)) {
            let mut m = Machine::default();
            for event in events {
                let _ = m.apply(event);
            }
            let _ = m.apply(Event::Cancel);
            let _ = m.apply(Event::Cancelled);
            let _ = m.apply(Event::Fault);
            let _ = m.apply(Event::Reset);
            prop_assert_eq!(m.phase(), Phase::Idle);
        }
    }
}

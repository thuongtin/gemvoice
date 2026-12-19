//! Dictations a paired phone drives: it supplies the audio and the start,
//! stop and cancel; the Mac transcribes (Batch or Live, as set), pastes into
//! the focused field and keeps History as for its own microphone. The phone
//! link follows one session through [`Engine::phone_view`].

use std::sync::mpsc;
use std::time::Duration;

use super::{Command, Engine, lock};
use crate::platform::audio::RemoteMic;
use crate::state_machine::Phase;

/// How long a phone waits for the dictation thread to take its start.
const START_REPLY: Duration = Duration::from_secs(3);

/// The dictation a phone started and, once transcribed, its text.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PhoneSession {
    pub session: u64,
    pub result: Option<String>,
}

/// What a phone sees of its dictation.
#[derive(Debug, Clone, PartialEq)]
pub struct PhoneView {
    /// The session is still the engine's current dictation.
    pub current: bool,
    pub phase: Phase,
    /// The dictation streams to the Live API.
    pub live: bool,
    pub live_text: String,
    pub message: Option<String>,
    pub error: Option<String>,
    /// The transcript, once there is one.
    pub result: Option<String>,
}

impl Engine {
    /// Starts a dictation with `mic` as its microphone; its session, or
    /// `None` when a dictation is already running.
    pub fn phone_start(&self, mic: RemoteMic) -> Option<u64> {
        let (reply, rx) = mpsc::channel();
        self.send(Command::PhoneStart(mic, reply));
        rx.recv_timeout(START_REPLY).ok().flatten()
    }

    /// Ends the recording of `session` and transcribes it.
    pub fn phone_stop(&self, session: u64) {
        self.send(Command::PhoneStop(session));
    }

    /// Cancels `session`; nothing is pasted.
    pub fn phone_cancel(&self, session: u64) {
        self.send(Command::PhoneCancel(session));
    }

    /// Where `session` stands.
    pub fn phone_view(&self, session: u64) -> PhoneView {
        let view = lock(&self.shared.view);
        let mine = view.phone.as_ref().filter(|p| p.session == session);
        let current = view.session == session && mine.is_some();
        PhoneView {
            current,
            phase: view.phase,
            live: current && view.live,
            live_text: if current { view.live_text.text.clone() } else { String::new() },
            message: current.then(|| view.message.clone()).flatten(),
            error: current.then(|| view.error.clone()).flatten(),
            result: mine.and_then(|p| p.result.clone()),
        }
    }
}

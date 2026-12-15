//! The runner serializes settings writes with shortcut capture and key events.

use std::sync::mpsc;

use crate::{hotkey::Hotkey, settings::Settings};

use super::{Command, Engine};

pub(super) enum Edit {
    Replace(Box<Settings>),
    Hotkey(Hotkey),
}

impl Edit {
    pub(super) fn apply(self, settings: &mut Settings) {
        match self {
            Self::Replace(next) => *settings = *next,
            Self::Hotkey(hotkey) => settings.hotkey = hotkey,
        }
    }
}

impl Engine {
    /// Saves settings and returns the normalized values after the runner applies them.
    pub fn update_settings(&self, settings: Settings) -> Result<Settings, String> {
        self.save_settings(Edit::Replace(Box::new(settings)))
    }

    /// Selects a shortcut and exits capture, even if that shortcut was already selected.
    pub fn set_hotkey(&self, hotkey: Hotkey) -> Result<(), String> {
        self.save_settings(Edit::Hotkey(hotkey)).map(|_| ())
    }

    /// The next key combination pressed becomes the hotkey (Esc aborts).
    pub fn capture_hotkey(&self, on: bool) {
        self.send(Command::CaptureHotkey(on));
    }

    fn save_settings(&self, edit: Edit) -> Result<Settings, String> {
        let (reply, saved) = mpsc::channel();
        let stopped = || "The dictation engine is not running".to_owned();
        self.commands.send(Command::SaveSettings(edit, reply)).map_err(|_| stopped())?;
        saved.recv().map_err(|_| stopped())?
    }
}

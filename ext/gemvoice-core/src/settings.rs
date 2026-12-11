//! User settings. Every field has a default so older or partial files load.

use serde::{Deserialize, Serialize};

use crate::hotkey::Hotkey;

/// How the dictation hotkey behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyMode {
    /// Record while the key is held.
    #[default]
    Hold,
    /// Press once to start, again to stop.
    Toggle,
}

/// How a transcript reaches the focused app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PasteMethod {
    /// Put it on the clipboard and press Cmd+V.
    #[default]
    Paste,
    /// Only put it on the clipboard.
    CopyOnly,
}

/// Persisted settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub hotkey: Hotkey,
    pub hotkey_mode: HotkeyMode,
    /// Input device id (from the microphone list); `None` is the system default.
    pub microphone: Option<String>,
    pub paste_method: PasteMethod,
    pub restore_clipboard: bool,
    pub ducking: bool,
    /// Output volume while recording, in percent of the current volume.
    pub duck_percent: u8,
    pub launch_at_login: bool,
    pub smart_formatting: bool,
    pub language_codes: Vec<String>,
    pub silence_threshold_dbfs: f32,
    pub show_hud: bool,
    pub history_limit: usize,
    /// Write diagnostics (no keys or transcripts) to the logs folder.
    pub debug_logging: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hotkey: Hotkey::f18(),
            hotkey_mode: HotkeyMode::Hold,
            microphone: None,
            paste_method: PasteMethod::Paste,
            restore_clipboard: true,
            ducking: false,
            duck_percent: 30,
            launch_at_login: false,
            smart_formatting: false,
            language_codes: Vec::new(),
            silence_threshold_dbfs: -50.0,
            show_hud: true,
            history_limit: 500,
            debug_logging: true,
        }
    }
}

impl Settings {
    /// Clamps values a hand-edited file could put out of range.
    pub fn normalized(mut self) -> Settings {
        self.duck_percent = self.duck_percent.min(100);
        if !self.silence_threshold_dbfs.is_finite() {
            self.silence_threshold_dbfs = -50.0;
        }
        self.silence_threshold_dbfs = self.silence_threshold_dbfs.clamp(-90.0, -10.0);
        self.history_limit = self.history_limit.clamp(10, 5000);
        self.microphone = self.microphone.filter(|m| !m.trim().is_empty());
        self.language_codes.retain(|c| !c.trim().is_empty());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_loads_with_defaults() {
        let settings: Settings = serde_json::from_str(r#"{"hotkey_mode":"toggle","duck_percent":250}"#).unwrap();
        let settings = settings.normalized();
        assert_eq!(settings.hotkey_mode, HotkeyMode::Toggle);
        assert_eq!(settings.duck_percent, 100);
        assert_eq!(settings.hotkey, Hotkey::f18());
    }
}

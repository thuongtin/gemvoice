//! User settings. Every field has a default so older or partial files load.

use serde::{Deserialize, Serialize};

use crate::hotkey::Hotkey;
use crate::wav::SilenceGate;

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
    /// Deliver to the target: smart paste on macOS, direct insertion on Windows.
    #[default]
    Paste,
    /// Copy on macOS; keep in History without copying on Windows.
    CopyOnly,
}

/// How a dictation reaches Gemini.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DictationMode {
    /// Streams to `gemini-transcribe-live-1` while recording; the HUD shows
    /// the words as they arrive.
    Live,
    /// Sends the whole recording to `gemini-transcribe-1` after release; the
    /// HUD shows a waveform. The default: a file without the field gets it,
    /// a saved `live` stays.
    #[default]
    Batch,
}

/// Where the floating HUD appears, as in Hex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HudPosition {
    /// Just below the menu bar.
    Top,
    /// Above the Dock or the bottom edge.
    #[default]
    Bottom,
    /// Just below the mouse pointer, following it (Hex's `indicator_follows_mouse`).
    Pointer,
    /// No HUD.
    Hidden,
}

impl HudPosition {
    pub const fn as_str(self) -> &'static str {
        match self {
            HudPosition::Top => "top",
            HudPosition::Bottom => "bottom",
            HudPosition::Pointer => "pointer",
            HudPosition::Hidden => "hidden",
        }
    }

    /// Parses [`HudPosition::as_str`].
    pub fn parse(text: &str) -> Option<HudPosition> {
        [HudPosition::Top, HudPosition::Bottom, HudPosition::Pointer, HudPosition::Hidden]
            .into_iter()
            .find(|p| p.as_str() == text)
    }
}

/// Persisted settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub hotkey: Hotkey,
    pub hotkey_mode: HotkeyMode,
    pub dictation_mode: DictationMode,
    pub tiny_asr: bool,
    /// Empty selects Auto-detect among downloaded languages.
    pub tiny_language: String,
    /// Input device id (from the microphone list); `None` is the system default.
    pub microphone: Option<String>,
    pub paste_method: PasteMethod,
    pub restore_clipboard: bool,
    pub ducking: bool,
    /// Output volume while recording, in percent of the current volume.
    pub duck_percent: u8,
    pub launch_at_login: bool,
    pub smart_formatting: bool,
    pub field_context_enabled: bool,
    pub auto_learn_vocabulary: bool,
    #[serde(deserialize_with = "crate::app_context::read_rules")]
    pub smart_rules: Vec<crate::app_context::Rule>,
    pub language_codes: Vec<String>,
    pub silence_threshold_dbfs: f32,
    pub hud_position: HudPosition,
    /// The `show_hud` switch of older files, folded into `hud_position` on load.
    #[serde(rename = "show_hud", skip_serializing)]
    pub legacy_show_hud: Option<bool>,
    pub history_limit: usize,
    /// Write diagnostics (no keys or transcripts) to the logs folder.
    pub debug_logging: bool,
}

/// Editable UI preferences, deliberately excluding the shortcut binding and legacy fields.
#[derive(Debug, Clone, PartialEq)]
pub struct Preferences {
    pub hotkey_mode: HotkeyMode,
    pub dictation_mode: DictationMode,
    pub tiny_asr: bool,
    /// Empty selects Auto-detect among downloaded languages.
    pub tiny_language: String,
    pub microphone: Option<String>,
    pub paste_method: PasteMethod,
    pub restore_clipboard: bool,
    pub ducking: bool,
    pub duck_percent: u8,
    pub launch_at_login: bool,
    pub smart_formatting: bool,
    pub field_context_enabled: bool,
    pub auto_learn_vocabulary: bool,
    pub smart_rules: Vec<crate::app_context::Rule>,
    pub language_codes: Vec<String>,
    pub silence_threshold_dbfs: f32,
    pub hud_position: HudPosition,
    pub history_limit: usize,
    pub debug_logging: bool,
}

impl From<&Settings> for Preferences {
    fn from(settings: &Settings) -> Self {
        Self {
            hotkey_mode: settings.hotkey_mode,
            dictation_mode: settings.dictation_mode,
            tiny_asr: settings.tiny_asr,
            tiny_language: settings.tiny_language.clone(),
            microphone: settings.microphone.clone(),
            paste_method: settings.paste_method,
            restore_clipboard: settings.restore_clipboard,
            ducking: settings.ducking,
            duck_percent: settings.duck_percent,
            launch_at_login: settings.launch_at_login,
            smart_formatting: settings.smart_formatting,
            field_context_enabled: settings.field_context_enabled,
            auto_learn_vocabulary: settings.auto_learn_vocabulary,
            smart_rules: settings.smart_rules.clone(),
            language_codes: settings.language_codes.clone(),
            silence_threshold_dbfs: settings.silence_threshold_dbfs,
            hud_position: settings.hud_position,
            history_limit: settings.history_limit,
            debug_logging: settings.debug_logging,
        }
    }
}

impl Preferences {
    /// Applies only these fields to the settings the runner currently owns.
    pub fn apply(self, settings: &mut Settings) {
        *settings = Settings {
            hotkey_mode: self.hotkey_mode,
            dictation_mode: self.dictation_mode,
            tiny_asr: self.tiny_asr,
            tiny_language: self.tiny_language,
            microphone: self.microphone,
            paste_method: self.paste_method,
            restore_clipboard: self.restore_clipboard,
            ducking: self.ducking,
            duck_percent: self.duck_percent,
            launch_at_login: self.launch_at_login,
            smart_formatting: self.smart_formatting,
            field_context_enabled: self.field_context_enabled,
            auto_learn_vocabulary: self.auto_learn_vocabulary,
            smart_rules: self.smart_rules,
            language_codes: self.language_codes,
            silence_threshold_dbfs: self.silence_threshold_dbfs,
            hud_position: self.hud_position,
            history_limit: self.history_limit,
            debug_logging: self.debug_logging,
            hotkey: settings.hotkey,
            legacy_show_hud: settings.legacy_show_hud,
        };
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hotkey: Hotkey::default(),
            hotkey_mode: HotkeyMode::Hold,
            dictation_mode: DictationMode::Batch,
            tiny_asr: false,
            tiny_language: String::new(),
            microphone: None,
            paste_method: PasteMethod::Paste,
            restore_clipboard: true,
            ducking: false,
            duck_percent: 30,
            launch_at_login: false,
            smart_formatting: false,
            field_context_enabled: true,
            auto_learn_vocabulary: true,
            smart_rules: Vec::new(),
            language_codes: Vec::new(),
            silence_threshold_dbfs: -50.0,
            hud_position: HudPosition::Bottom,
            legacy_show_hud: None,
            history_limit: 500,
            debug_logging: true,
        }
    }
}

impl Settings {
    /// The gate a dictation must pass to be sent.
    pub fn silence_gate(&self) -> SilenceGate {
        SilenceGate { threshold_dbfs: self.silence_threshold_dbfs, ..SilenceGate::default() }
    }

    /// Clamps values a hand-edited file could put out of range.
    pub fn normalized(mut self) -> Settings {
        self.smart_rules = crate::app_context::sanitize(self.smart_rules);
        self.duck_percent = self.duck_percent.min(100);
        if !self.silence_threshold_dbfs.is_finite() {
            self.silence_threshold_dbfs = -50.0;
        }
        self.silence_threshold_dbfs = self.silence_threshold_dbfs.clamp(-90.0, -10.0);
        self.history_limit = self.history_limit.clamp(10, 5000);
        self.microphone = self.microphone.filter(|m| !m.trim().is_empty());
        self.language_codes.retain(|c| !c.trim().is_empty());
        if self.legacy_show_hud.take() == Some(false) {
            self.hud_position = HudPosition::Hidden;
        }
        // A shortcut saved on an unnamed key (an earlier Windows build could
        // record one) would fire on ordinary typing.
        if !self.hotkey.is_valid() {
            self.hotkey = Hotkey::default();
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_is_opt_in_and_does_not_overwrite_a_saved_gemini_mode() {
        for json in [r#"{}"#, r#"{"dictation_mode":"live"}"#] {
            let mut settings: Settings = serde_json::from_str(json).unwrap();
            assert!(!settings.tiny_asr);
            assert!(settings.tiny_language.is_empty());
            let original = settings.dictation_mode;
            let mut prefs = Preferences::from(&settings);
            prefs.tiny_asr = true;
            prefs.tiny_language = "vi".into();
            prefs.apply(&mut settings);
            let saved: Settings = serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
            assert!(saved.tiny_asr);
            assert_eq!(saved.tiny_language, "vi");
            assert_eq!(saved.dictation_mode, original);
        }
    }

    #[test]
    fn partial_file_loads_with_defaults() {
        let settings: Settings = serde_json::from_str(r#"{"hotkey_mode":"toggle","duck_percent":250}"#).unwrap();
        let settings = settings.normalized();
        assert_eq!(settings.hotkey_mode, HotkeyMode::Toggle);
        assert_eq!(settings.duck_percent, 100);
        assert_eq!(settings.hotkey, Hotkey::default());
        assert_eq!(settings.hud_position, HudPosition::Bottom);
        assert_eq!(settings.dictation_mode, DictationMode::Batch, "batch is the default, older files included");
        assert_eq!(Settings::default().dictation_mode, DictationMode::Batch);
        let live: Settings = serde_json::from_str(r#"{"dictation_mode":"live"}"#).unwrap();
        assert_eq!(live.normalized().dictation_mode, DictationMode::Live, "a saved live is kept");
    }

    #[test]
    fn an_old_clipboard_toggle_is_ignored() {
        for enabled in [true, false] {
            let old = serde_json::json!({ "clipboard_insert": enabled, "paste_method": "paste",
                                          "restore_clipboard": false });
            let settings: Settings = serde_json::from_value(old).unwrap();
            assert_eq!(settings.paste_method, PasteMethod::Paste);
            assert!(!settings.restore_clipboard, "the macOS preference is unchanged");
            assert!(serde_json::to_value(settings).unwrap().get("clipboard_insert").is_none());
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn right_option_round_trips_without_changing_legacy_option() {
        let right = Hotkey::preset("right_option").unwrap();
        let old = r#"{"hotkey":{"key_code":null,"modifiers":{"option":true}},"hotkey_mode":"toggle"}"#;
        let loaded: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(loaded.clone().normalized().hotkey, Hotkey::option());
        let saved = serde_json::to_string(&Settings { hotkey: right, ..loaded }).unwrap();
        let loaded: Settings = serde_json::from_str(&saved).unwrap();
        let loaded = loaded.normalized();
        assert_eq!(loaded.hotkey, right);
        assert_eq!(loaded.hotkey.label(), "Right Option");
        assert_eq!(loaded.hotkey_mode, HotkeyMode::Toggle);
    }

    #[test]
    fn saved_hotkey_survives_the_new_default() {
        let json = serde_json::to_string(&Settings { hotkey: Hotkey::f18(), ..Settings::default() }).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.normalized().hotkey, Hotkey::f18());
        let anonymous = Hotkey { key_code: Some(crate::hotkey::KEY_ANONYMOUS), modifiers: Default::default() };
        let saved = Settings { hotkey: anonymous, ..Settings::default() };
        assert_eq!(saved.normalized().hotkey, Hotkey::default(), "never a shortcut on an unnamed key");
    }

    #[test]
    fn hud_position_migrates_from_show_hud() {
        let off: Settings = serde_json::from_str(r#"{"show_hud":false}"#).unwrap();
        let off = off.normalized();
        assert_eq!(off.hud_position, HudPosition::Hidden);
        assert!(!serde_json::to_string(&off).unwrap().contains("show_hud"));
        let on: Settings = serde_json::from_str(r#"{"show_hud":true,"hud_position":"top"}"#).unwrap();
        assert_eq!(on.normalized().hud_position, HudPosition::Top);
        for p in [HudPosition::Top, HudPosition::Bottom, HudPosition::Pointer, HudPosition::Hidden] {
            assert_eq!(HudPosition::parse(p.as_str()), Some(p));
        }
        assert_eq!(HudPosition::parse("left"), None);
    }
}

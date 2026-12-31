//! Plain objects TSX receives from the engine, converted from the core's
//! types so the boundary stays typed in `.nsh/types`.

use gemvoice_core::engine::{FileResult, FileView, KeyStatus, Snapshot};
use gemvoice_core::history::{EntryKind, HistoryEntry, Transport};
use gemvoice_core::platform::audio::MicInfo;
use gemvoice_core::platform::permissions::{Access, Permissions};
use gemvoice_core::settings::{DictationMode, HotkeyMode, HudPosition, PasteMethod, Preferences, Settings};
use gemvoice_core::vocab::{ImportSummary, VocabEntry, VocabSource};
use gemvoice_core::wav::FLOOR_DBFS;
use nsh_core::prelude::*;

/// A transcript kept in the history.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct Entry {
    /// Stable id.
    pub id: String,
    /// When it finished, in milliseconds since 1970.
    pub timestamp_ms: f64,
    /// `dictation` or `file`.
    pub kind: String,
    /// `vocabulary` or `diarization`.
    pub mode: String,
    /// The model that transcribed it.
    pub model: String,
    /// Length of the audio in milliseconds.
    pub duration_ms: f64,
    /// Time from stop to transcript in milliseconds.
    pub latency_ms: f64,
    /// Audio tokens billed.
    pub audio_tokens: f64,
    /// Text tokens billed.
    pub output_tokens: f64,
    /// Estimated cost in US dollars.
    pub cost_usd: f64,
    /// The text.
    pub transcript: String,
    /// Detected language, when the model reported one.
    pub language_code: Option<String>,
    /// File name, for file transcriptions.
    pub source_name: Option<String>,
    /// True when the model stopped before the end of the audio.
    pub truncated: bool,
    /// `live` (streamed while speaking) or `batch`.
    pub transport: String,
}

impl From<&HistoryEntry> for Entry {
    fn from(e: &HistoryEntry) -> Self {
        Entry {
            id: e.id.clone(),
            timestamp_ms: e.timestamp_ms as f64,
            kind: match e.kind {
                EntryKind::Dictation => "dictation",
                EntryKind::File => "file",
            }
            .into(),
            mode: e.mode.clone(),
            model: e.model.clone(),
            duration_ms: e.duration_ms as f64,
            latency_ms: e.latency_ms as f64,
            audio_tokens: e.audio_tokens as f64,
            output_tokens: e.output_tokens as f64,
            cost_usd: e.cost_usd,
            transcript: e.transcript.clone(),
            language_code: e.language_code.clone(),
            source_name: e.source_name.clone(),
            truncated: e.truncated,
            transport: match e.transport {
                Transport::Live => "live",
                Transport::Batch => "batch",
            }
            .into(),
        }
    }
}

/// The finished result of a file transcription.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct FileOutput {
    /// File name.
    pub source_name: String,
    /// `vocabulary` or `diarization`.
    pub mode: String,
    /// Plain transcript.
    pub text: String,
    /// Transcript with `[mm:ss] Speaker:` lines (diarization mode).
    pub timed_text: String,
    /// SubRip subtitles (diarization mode).
    pub srt: String,
    /// The segments as JSON.
    pub json: String,
    /// Detected language.
    pub language_code: Option<String>,
    /// Length of the audio in milliseconds.
    pub duration_ms: f64,
    /// Time to transcribe in milliseconds.
    pub latency_ms: f64,
    /// Audio tokens billed.
    pub audio_tokens: f64,
    /// Text tokens billed.
    pub output_tokens: f64,
    /// Estimated cost in US dollars.
    pub cost_usd: f64,
    /// Number of timed segments.
    pub segments: u32,
    /// Gemini hit its output limit, so the end of the speech is missing.
    pub truncated: bool,
}

impl From<&FileResult> for FileOutput {
    fn from(r: &FileResult) -> Self {
        FileOutput {
            source_name: r.source_name.clone(),
            mode: r.mode.into(),
            text: r.text.clone(),
            timed_text: r.timed_text.clone(),
            srt: r.srt.clone(),
            json: r.json.clone(),
            language_code: r.language_code.clone(),
            duration_ms: r.duration_ms as f64,
            latency_ms: r.latency_ms as f64,
            audio_tokens: r.audio_tokens as f64,
            output_tokens: r.output_tokens as f64,
            cost_usd: r.cost_usd,
            segments: u32::try_from(r.segments).unwrap_or(u32::MAX),
            truncated: r.truncated,
        }
    }
}

/// The file transcription job.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct FileJob {
    /// A transcription is running.
    pub running: bool,
    /// The file being (or last) transcribed.
    pub source_name: Option<String>,
    /// What the job is doing now (`Uploading`, `Transcribing`).
    pub progress: Option<String>,
    /// Why the last job failed.
    pub error: Option<String>,
    /// The last result.
    pub result: Option<FileOutput>,
}

impl From<&FileView> for FileJob {
    fn from(v: &FileView) -> Self {
        FileJob {
            running: v.running,
            source_name: v.source_name.clone(),
            progress: v.progress.clone(),
            error: v.error.clone(),
            result: v.result.as_ref().map(FileOutput::from),
        }
    }
}

/// Everything the windows show about the engine, refreshed by Rust.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct Status {
    /// Increases on every change.
    pub version: f64,
    /// `idle`, `recording`, `transcribing`, `pasting`, `cancelling` or `error`.
    pub phase: String,
    /// Paste Last is running and can be cancelled even while idle.
    pub replaying: bool,
    /// Recording time in milliseconds.
    pub elapsed_ms: f64,
    /// Input level (RMS) in dBFS while recording or monitoring.
    pub rms_dbfs: f32,
    /// Input peak in dBFS.
    pub peak_dbfs: f32,
    /// Input level from 0 to 1, for meters.
    pub level: f32,
    /// The next key combination becomes the hotkey.
    pub capturing_hotkey: bool,
    /// The meter listens to the microphone outside a recording.
    pub monitoring: bool,
    /// This dictation streams to the live model and the pill shows its words.
    pub live: bool,
    /// The live transcript so far: committed words, then the running guess.
    pub live_text: String,
    /// How many characters at the start of `live_text` are committed.
    pub live_committed: u32,
    /// Name of the input device in use.
    pub device: Option<String>,
    /// The last error, shown until dismissed or the next recording.
    pub error: Option<String>,
    /// The last notice (`Pasted`, `Cancelled`).
    pub message: Option<String>,
    /// The hotkey, as text.
    pub hotkey_label: String,
    /// The global key listener runs (needs Input Monitoring).
    pub key_tap_active: bool,
    /// Where the floating pill appears: `top`, `bottom` or `hidden`.
    pub hud_position: String,
    /// The newest transcript.
    pub latest: Option<Entry>,
    /// Number of history entries.
    pub history_count: u32,
    /// Estimated cost of the whole history in US dollars.
    pub total_cost_usd: f64,
    /// Enabled vocabulary terms.
    pub vocabulary_active: u32,
    /// All vocabulary terms.
    pub vocabulary_total: u32,
    /// The file transcription job.
    pub file: FileJob,
}

impl Default for Status {
    fn default() -> Self {
        Status {
            version: 0.0,
            phase: "idle".into(),
            replaying: false,
            elapsed_ms: 0.0,
            rms_dbfs: FLOOR_DBFS,
            peak_dbfs: FLOOR_DBFS,
            level: 0.0,
            capturing_hotkey: false,
            monitoring: false,
            live: false,
            live_text: String::new(),
            live_committed: 0,
            device: None,
            error: None,
            message: None,
            hotkey_label: String::new(),
            key_tap_active: false,
            hud_position: HudPosition::Bottom.as_str().into(),
            latest: None,
            history_count: 0,
            total_cost_usd: 0.0,
            vocabulary_active: 0,
            vocabulary_total: 0,
            file: FileJob::default(),
        }
    }
}

/// A point on the screen, in points.
#[derive(Debug, Clone, Copy, Default, PartialEq, JsObject)]
pub struct ScreenPoint {
    pub x: f64,
    pub y: f64,
}

/// Maps dBFS to a 0..1 meter position over the bottom 60 dB.
pub fn meter_level(dbfs: f32) -> f32 {
    if !dbfs.is_finite() {
        return 0.0;
    }
    ((dbfs + 60.0) / 60.0).clamp(0.0, 1.0)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl From<&Snapshot> for Status {
    fn from(s: &Snapshot) -> Self {
        Status {
            version: s.version as f64,
            phase: s.phase.into(),
            replaying: s.replaying,
            elapsed_ms: s.elapsed_ms as f64,
            rms_dbfs: s.rms_dbfs,
            peak_dbfs: s.peak_dbfs,
            level: meter_level(s.rms_dbfs),
            capturing_hotkey: s.capturing_hotkey,
            monitoring: s.monitoring,
            live: s.live,
            live_text: s.live_text.text.clone(),
            live_committed: count(s.live_text.committed_chars),
            device: s.device.clone(),
            error: s.error.clone(),
            message: s.message.clone(),
            hotkey_label: s.hotkey_label.clone(),
            key_tap_active: s.key_tap_active,
            hud_position: s.hud_position.as_str().into(),
            latest: s.latest.as_ref().map(Entry::from),
            history_count: count(s.history_count),
            total_cost_usd: s.total_cost_usd,
            vocabulary_active: count(s.vocabulary_active),
            vocabulary_total: count(s.vocabulary_total),
            file: FileJob::from(&s.file),
        }
    }
}

/// A vocabulary term.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct Term {
    /// Stable id.
    pub id: String,
    /// The word or phrase.
    pub term: String,
    /// Sent to Gemini when on.
    pub enabled: bool,
    /// `manual` or `hex`.
    pub source: String,
    /// When it was added, in milliseconds since 1970.
    pub created_ms: f64,
    /// Misheard spellings replaced by the term after a transcription.
    pub sounds_like: Vec<String>,
}

impl From<&VocabEntry> for Term {
    fn from(e: &VocabEntry) -> Self {
        Term {
            id: e.id.clone(),
            term: e.term.clone(),
            enabled: e.enabled,
            source: match e.source {
                VocabSource::Manual => "manual",
                VocabSource::Hex => "hex",
            }
            .into(),
            created_ms: e.created_ms as f64,
            sounds_like: e.sounds_like.clone(),
        }
    }
}

/// What an import from Hex did.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct ImportReport {
    /// Terms added.
    pub added: u32,
    /// Terms already in the vocabulary.
    pub duplicates: u32,
    /// Empty or too long terms.
    pub invalid: u32,
    /// Terms beyond the 1000 term limit.
    pub over_limit: u32,
    /// "Sounds like" spellings added to terms that were already here.
    pub spellings_added: u32,
}

impl From<ImportSummary> for ImportReport {
    fn from(s: ImportSummary) -> Self {
        ImportReport {
            added: count(s.added),
            duplicates: count(s.duplicates),
            invalid: count(s.invalid),
            over_limit: count(s.over_limit),
            spellings_added: count(s.spellings_added),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SmartRule {
    pub target: String,
    pub enabled: bool,
}

#[derive(Clone, Default, PartialEq, JsObject)]
pub struct Suggestion {
    pub from: String,
    pub to: String,
}

/// Editable settings. The hotkey itself changes through capture.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct Prefs {
    /// `hold` or `toggle`.
    pub hotkey_mode: String,
    /// `live` (words on the HUD while speaking) or `batch`.
    pub dictation_mode: String,
    pub tiny_asr: bool,
    pub tiny_language: String,
    /// Input device id; `null` follows the system default.
    pub microphone: Option<String>,
    /// `paste` or `copy_only`.
    pub paste_method: String,
    /// Put the previous clipboard back after pasting.
    pub restore_clipboard: bool,
    /// Lower the output volume while recording.
    pub ducking: bool,
    /// Output volume while recording, in percent of the current one.
    pub duck_percent: u32,
    /// Start GemVoice when you log in.
    pub launch_at_login: bool,
    /// Ask Gemini for punctuation and formatting.
    pub smart_formatting: bool,
    pub field_context_enabled: bool,
    pub auto_learn_vocabulary: bool,
    pub smart_rules: Vec<SmartRule>,
    /// BCP-47 language hints (`vi-VN`, `en-US`).
    pub language_codes: Vec<String>,
    /// Recordings quieter than this (dBFS) are not sent.
    pub silence_threshold_dbfs: f32,
    /// Where the floating pill appears: `top`, `bottom` or `hidden`.
    pub hud_position: String,
    /// Number of history entries kept.
    pub history_limit: u32,
    /// Write diagnostics (no keys or transcripts) to the logs folder.
    pub debug_logging: bool,
}

impl From<&Settings> for Prefs {
    fn from(s: &Settings) -> Self {
        Prefs {
            hotkey_mode: match s.hotkey_mode {
                HotkeyMode::Hold => "hold",
                HotkeyMode::Toggle => "toggle",
            }
            .into(),
            dictation_mode: match s.dictation_mode {
                DictationMode::Live => "live",
                DictationMode::Batch => "batch",
            }
            .into(),
            tiny_asr: s.tiny_asr,
            tiny_language: s.tiny_language.clone(),
            microphone: s.microphone.clone(),
            paste_method: match s.paste_method {
                PasteMethod::Paste => "paste",
                PasteMethod::CopyOnly => "copy_only",
            }
            .into(),
            restore_clipboard: s.restore_clipboard,
            ducking: s.ducking,
            duck_percent: u32::from(s.duck_percent),
            launch_at_login: s.launch_at_login,
            smart_formatting: s.smart_formatting,
            field_context_enabled: s.field_context_enabled,
            auto_learn_vocabulary: s.auto_learn_vocabulary,
            smart_rules: s
                .smart_rules
                .iter()
                .map(|r| SmartRule { target: r.target.clone(), enabled: r.enabled })
                .collect(),
            language_codes: s.language_codes.clone(),
            silence_threshold_dbfs: s.silence_threshold_dbfs,
            hud_position: s.hud_position.as_str().into(),
            history_limit: count(s.history_limit),
            debug_logging: s.debug_logging,
        }
    }
}

impl Prefs {
    /// Parses only the fields editable by the preference form.
    pub fn into_values(self) -> Result<Preferences, String> {
        Ok(Preferences {
            hotkey_mode: match self.hotkey_mode.as_str() {
                "hold" => HotkeyMode::Hold,
                "toggle" => HotkeyMode::Toggle,
                other => return Err(format!("Unknown hotkey mode {other}")),
            },
            dictation_mode: match self.dictation_mode.as_str() {
                "live" => DictationMode::Live,
                "batch" => DictationMode::Batch,
                other => return Err(format!("Unknown dictation mode {other}")),
            },
            paste_method: match self.paste_method.as_str() {
                "paste" => PasteMethod::Paste,
                "copy_only" => PasteMethod::CopyOnly,
                other => return Err(format!("Unknown paste method {other}")),
            },
            tiny_asr: self.tiny_asr,
            tiny_language: self.tiny_language,
            microphone: self.microphone,
            restore_clipboard: self.restore_clipboard,
            ducking: self.ducking,
            duck_percent: u8::try_from(self.duck_percent.min(100)).unwrap_or(100),
            launch_at_login: self.launch_at_login,
            smart_formatting: self.smart_formatting,
            field_context_enabled: self.field_context_enabled,
            auto_learn_vocabulary: self.auto_learn_vocabulary,
            smart_rules: self
                .smart_rules
                .into_iter()
                .map(|r| gemvoice_core::app_context::Rule { target: r.target, enabled: r.enabled })
                .collect(),
            language_codes: self.language_codes,
            silence_threshold_dbfs: self.silence_threshold_dbfs,
            hud_position: HudPosition::parse(&self.hud_position)
                .ok_or_else(|| format!("Unknown HUD position {}", self.hud_position))?,
            history_limit: self.history_limit as usize,
            debug_logging: self.debug_logging,
        })
    }
}

/// An audio input device.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct Mic {
    /// Device id, stored in the settings.
    pub id: String,
    /// Name shown to the user.
    pub name: String,
    /// The system default input.
    pub is_default: bool,
}

impl From<&MicInfo> for Mic {
    fn from(m: &MicInfo) -> Self {
        Mic { id: m.id.clone(), name: m.name.clone(), is_default: m.is_default }
    }
}

/// Privacy permissions: `granted`, `denied` or `not_determined`.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct Perms {
    /// Microphone access.
    pub microphone: String,
    /// Accessibility, to press Cmd+V.
    pub accessibility: String,
    /// Input Monitoring, for the global hotkey.
    pub input_monitoring: String,
}

fn access(a: Access) -> String {
    match a {
        Access::Granted => "granted",
        Access::Denied => "denied",
        Access::NotDetermined => "not_determined",
    }
    .into()
}

impl From<Permissions> for Perms {
    fn from(p: Permissions) -> Self {
        Perms {
            microphone: access(p.microphone),
            accessibility: access(p.accessibility),
            input_monitoring: access(p.input_monitoring),
        }
    }
}

/// Where the Gemini API key comes from. Never the key itself.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct KeyInfo {
    /// `keychain`, `environment`, or `null` when there is none.
    pub source: Option<String>,
    /// The key with all but its ends hidden.
    pub masked: Option<String>,
}

impl From<KeyStatus> for KeyInfo {
    fn from(k: KeyStatus) -> Self {
        KeyInfo { source: k.source.map(Into::into), masked: k.masked }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_maps_the_bottom_sixty_db() {
        assert_eq!(meter_level(f32::NEG_INFINITY), 0.0);
        assert_eq!(meter_level(-90.0), 0.0);
        assert_eq!(meter_level(-30.0), 0.5);
        assert_eq!(meter_level(3.0), 1.0);
    }

    #[test]
    fn contextual_prefs_round_trip() {
        let mut out = Settings::default();
        let mut prefs = Prefs::from(&out);
        assert!(prefs.field_context_enabled && prefs.auto_learn_vocabulary);
        prefs.field_context_enabled = false;
        prefs.auto_learn_vocabulary = false;
        prefs.smart_rules.push(SmartRule { target: "Code.EXE".into(), enabled: true });
        prefs.into_values().unwrap().apply(&mut out);
        let saved = Prefs::from(&out.normalized());
        assert!(!saved.field_context_enabled && !saved.auto_learn_vocabulary);
        assert_eq!(saved.smart_rules[0].target, "code.exe");
    }

    #[test]
    fn prefs_round_trip_keeps_the_hotkey() {
        let base = Settings::default();
        let mut prefs = Prefs::from(&base);
        prefs.hotkey_mode = "toggle".into();
        prefs.paste_method = "copy_only".into();
        prefs.duck_percent = 250;
        prefs.hud_position = "top".into();
        assert_eq!(prefs.dictation_mode, "batch");
        prefs.dictation_mode = "live".into();
        let mut out = base.clone();
        prefs.into_values().unwrap().apply(&mut out);
        let out = out.normalized();
        assert_eq!(out.dictation_mode, DictationMode::Live);
        assert_eq!(out.hud_position, HudPosition::Top);
        assert_eq!(out.hotkey, base.hotkey);
        assert_eq!(out.hotkey_mode, HotkeyMode::Toggle);
        assert_eq!(out.paste_method, PasteMethod::CopyOnly);
        assert!(out.duck_percent <= 100);
    }

    #[cfg(not(windows))]
    #[test]
    fn prefs_round_trip_keeps_right_option() {
        let hotkey = gemvoice_core::hotkey::Hotkey::right_option();
        let base = Settings { hotkey, ..Settings::default() };
        let mut prefs = Prefs::from(&base);
        prefs.hotkey_mode = "toggle".into();
        let mut saved = base;
        prefs.into_values().unwrap().apply(&mut saved);
        let saved = saved.normalized();
        assert_eq!(saved.hotkey, hotkey);
        assert_eq!(saved.hotkey.label(), "Right Option");
        assert_eq!(Prefs::from(&saved).hotkey_mode, "toggle");
    }

    #[test]
    fn prefs_reject_unknown_modes() {
        let base = Settings::default();
        let mut prefs = Prefs::from(&base);
        prefs.hotkey_mode = "sometimes".into();
        assert!(prefs.into_values().is_err());
        let mut prefs = Prefs::from(&base);
        prefs.hud_position = "left".into();
        assert!(prefs.into_values().is_err());
        let mut prefs = Prefs::from(&base);
        prefs.dictation_mode = "fast".into();
        assert!(prefs.into_values().is_err());
    }
}

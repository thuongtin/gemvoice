//! The `gemini-transcribe-live-1` protocol, free of any I/O: the frames the
//! client sends, the events the server's messages carry, the transcript they
//! build up and the price of a session.

use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use super::cost::{Pricing, Usage};
use super::error::GeminiError;
use crate::vocab;

/// The streaming model.
pub const LIVE_MODEL: &str = "gemini-transcribe-live-1";

/// Path of the bidirectional streaming endpoint.
pub const LIVE_PATH: &str = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

/// Samples of 16 kHz mono audio in one 100 ms frame.
pub const FRAME_SAMPLES: usize = 1600;

/// Bytes of one frame of 16-bit PCM.
pub const FRAME_BYTES: usize = FRAME_SAMPLES * 2;

/// `gemini-transcribe-live-1` list prices.
pub const LIVE_PRICING: Pricing = Pricing { audio_in_per_million: 2.50, text_out_per_million: 15.00 };

/// The first message of a session: model, vocabulary and formatting. No
/// `languageCodes`, so the model detects the language and follows switches
/// between languages inside one dictation.
pub fn setup_frame(vocabulary: &[String], smart: bool) -> String {
    let mut transcription = serde_json::Map::new();
    let terms = vocab::sanitize(vocabulary).terms;
    if !terms.is_empty() {
        transcription.insert("customVocabulary".into(), json!(terms));
    }
    if smart {
        transcription.insert("mode".into(), json!("SMART"));
    }
    json!({ "setup": { "model": format!("models/{LIVE_MODEL}"), "inputAudioTranscription": transcription } })
        .to_string()
}

/// One frame of 16-bit little-endian PCM at 16 kHz.
pub fn audio_frame(samples: &[i16]) -> String {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    samples.iter().for_each(|s| bytes.extend_from_slice(&s.to_le_bytes()));
    let head = r#"{"realtimeInput":{"audio":{"mimeType":"audio/pcm;rate=16000","data":""#;
    let mut out = String::with_capacity(head.len() + bytes.len().div_ceil(3) * 4 + 4);
    out.push_str(head);
    base64::engine::general_purpose::STANDARD.encode_string(&bytes, &mut out);
    out.push_str(r#""}}}"#);
    out
}

/// Tells the server the audio is over.
pub fn end_frame() -> String {
    json!({ "realtimeInput": { "audioStreamEnd": true } }).to_string()
}

/// What one server message says.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerEvent {
    SetupComplete,
    /// The running hypothesis of the current utterance.
    Interim(String),
    /// Final text of an utterance. After the end of the audio the server
    /// sends the whole session again, earlier utterances included.
    Committed(String),
    /// The server heard speech start.
    SpeechStarted,
    /// The server heard speech end; its final text came before this.
    SpeechEnded,
    Usage(Usage),
    /// The server will close the session soon.
    GoAway,
}

/// Reads the events of one server message.
pub fn parse_message(text: &str) -> Result<Vec<ServerEvent>, GeminiError> {
    let value: Value = serde_json::from_str(text).map_err(|e| GeminiError::Decode(e.to_string()))?;
    if let Some(error) = value.get("error") {
        let status = error.get("code").and_then(Value::as_u64).unwrap_or(500) as u16;
        return Err(super::error::from_http(status, &json!({ "error": error }).to_string()));
    }
    let mut events = Vec::new();
    if value.get("setupComplete").is_some() {
        events.push(ServerEvent::SetupComplete);
    }
    if let Some(content) = value.get("serverContent") {
        let text_of = |key: &str| content.get(key).and_then(|t| t.get("text")).and_then(Value::as_str);
        if let Some(text) = text_of("interimInputTranscription") {
            events.push(ServerEvent::Interim(text.to_owned()));
        }
        if let Some(text) = text_of("inputTranscription") {
            events.push(ServerEvent::Committed(text.to_owned()));
        }
    }
    match value.get("voiceActivity").and_then(|v| v.get("type")).and_then(Value::as_str) {
        Some("ACTIVITY_START") => events.push(ServerEvent::SpeechStarted),
        Some("ACTIVITY_END") => events.push(ServerEvent::SpeechEnded),
        _ => {}
    }
    if let Some(usage) = value.get("usageMetadata") {
        events.push(ServerEvent::Usage(live_usage(usage)));
    }
    if value.get("goAway").is_some() {
        events.push(ServerEvent::GoAway);
    }
    Ok(events)
}

fn live_usage(usage: &Value) -> Usage {
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let audio = usage
        .get("promptTokensDetails")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|d| d.get("modality").and_then(Value::as_str) == Some("AUDIO"))
        .filter_map(|d| d.get("tokenCount").and_then(Value::as_u64))
        .sum();
    let output = count("responseTokenCount").max(count("candidatesTokenCount"));
    Usage { prompt_tokens: count("promptTokenCount"), audio_tokens: audio, output_tokens: output }
}

/// The transcript of a session: committed utterances plus the hypothesis
/// of the one still being spoken.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveTranscript {
    committed: Vec<String>,
    interim: String,
    usage: Usage,
}

impl LiveTranscript {
    /// Applies one event; whether the visible text changed.
    pub fn apply(&mut self, event: &ServerEvent) -> bool {
        match event {
            ServerEvent::Interim(text) => {
                let changed = self.interim != *text;
                self.interim = text.clone();
                changed
            }
            ServerEvent::Committed(text) => {
                let text = text.trim();
                if covers(text, &self.committed()) {
                    self.committed.clear();
                }
                if !text.is_empty() {
                    self.committed.push(text.to_owned());
                }
                self.interim.clear();
                true
            }
            ServerEvent::Usage(usage) => {
                self.usage = *usage;
                false
            }
            _ => false,
        }
    }

    /// Committed text only.
    pub fn committed(&self) -> String {
        join(self.committed.iter().map(String::as_str))
    }

    /// Committed text followed by the current hypothesis.
    pub fn display(&self) -> String {
        join(self.committed.iter().map(String::as_str).chain(std::iter::once(self.interim.trim())))
    }

    /// Number of committed characters at the start of [`Self::display`].
    pub fn committed_chars(&self) -> usize {
        self.committed().chars().count()
    }

    pub fn has_commit(&self) -> bool {
        !self.committed.is_empty()
    }

    pub fn usage(&self) -> Usage {
        self.usage
    }
}

/// Whether `text` repeats everything in `committed` first (letters and
/// digits compared without case, so re-punctuated text still matches).
fn covers(text: &str, committed: &str) -> bool {
    let key = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let earlier = key(committed);
    !earlier.is_empty() && key(text).starts_with(&earlier)
}

fn join<'a>(parts: impl Iterator<Item = &'a str>) -> String {
    parts.filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

/// How long the server must stay quiet after the end of the audio before a
/// transcript committed earlier is taken as final (speech it has not
/// reported yet would start a new utterance within this window).
pub const SETTLE: Duration = Duration::from_millis(300);

/// Decides when a session's transcript is final.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub transcript: LiveTranscript,
    pub setup: bool,
    speaking: bool,
    ended: Option<Instant>,
    last_event: Option<Instant>,
    committed_after_end: bool,
}

impl Progress {
    /// Applies one event received at `now`; whether the visible text changed.
    pub fn apply(&mut self, event: &ServerEvent, now: Instant) -> bool {
        self.last_event = Some(now);
        match event {
            ServerEvent::SetupComplete => self.setup = true,
            ServerEvent::SpeechStarted => self.speaking = true,
            ServerEvent::SpeechEnded => self.speaking = false,
            ServerEvent::Committed(_) if self.ended.is_some() => self.committed_after_end = true,
            _ => {}
        }
        self.transcript.apply(event)
    }

    /// The end of the audio was sent at `now`.
    pub fn end(&mut self, now: Instant) {
        self.ended.get_or_insert(now);
    }

    /// Whether the transcript is final: the audio is over, no utterance is
    /// open, and either the server answered the end or stayed quiet.
    pub fn finished(&self, now: Instant) -> bool {
        let Some(ended) = self.ended else {
            return false;
        };
        let open = self.speaking || !self.transcript.interim.trim().is_empty();
        let quiet = self.last_event.is_none_or(|at| now.duration_since(at.max(ended)) >= SETTLE);
        !open && (self.committed_after_end || quiet)
    }

    /// Time since the end of the audio.
    pub fn since_end(&self, now: Instant) -> Option<Duration> {
        self.ended.map(|at| now.duration_since(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(text: &str) -> Vec<ServerEvent> {
        parse_message(text).unwrap()
    }

    fn interim(text: &str) -> ServerEvent {
        ServerEvent::Interim(text.into())
    }

    fn committed(text: &str) -> ServerEvent {
        ServerEvent::Committed(text.into())
    }

    #[test]
    fn setup_names_the_model_and_omits_languages() {
        let frame: Value = serde_json::from_str(&setup_frame(&["GemVoice".into(), "  ".into()], true)).unwrap();
        let transcription = &frame["setup"]["inputAudioTranscription"];
        assert_eq!(frame["setup"]["model"], "models/gemini-transcribe-live-1");
        assert_eq!(transcription["customVocabulary"], json!(["GemVoice"]));
        assert_eq!(transcription["mode"], "SMART");
        assert!(transcription.get("languageCodes").is_none());
        let plain: Value = serde_json::from_str(&setup_frame(&[], false)).unwrap();
        assert_eq!(plain["setup"]["inputAudioTranscription"], json!({}));
    }

    #[test]
    fn audio_frames_carry_little_endian_pcm() {
        let frame: Value = serde_json::from_str(&audio_frame(&[1, -2, i16::MAX])).unwrap();
        assert_eq!(frame["realtimeInput"]["audio"]["mimeType"], "audio/pcm;rate=16000");
        let data = frame["realtimeInput"]["audio"]["data"].as_str().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
        assert_eq!(bytes, [1, 0, 0xFE, 0xFF, 0xFF, 0x7F]);
        let full = audio_frame(&[0; FRAME_SAMPLES]);
        let full: Value = serde_json::from_str(&full).unwrap();
        let data = full["realtimeInput"]["audio"]["data"].as_str().unwrap();
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(data).unwrap().len(), FRAME_BYTES);
        assert_eq!(end_frame(), r#"{"realtimeInput":{"audioStreamEnd":true}}"#);
    }

    #[test]
    fn parses_every_message_the_server_sends() {
        assert_eq!(events(r#"{"setupComplete":{}}"#), [ServerEvent::SetupComplete]);
        assert_eq!(events(r#"{"serverContent":{"interimInputTranscription":{"text":"Xin"}}}"#), [interim("Xin")]);
        assert_eq!(
            events(r#"{"serverContent":{"inputTranscription":{"text":"Xin chào."}}}"#),
            [committed("Xin chào.")]
        );
        assert_eq!(events(r#"{"voiceActivity":{"type":"ACTIVITY_START"}}"#), [ServerEvent::SpeechStarted]);
        assert_eq!(events(r#"{"voiceActivity":{"type":"ACTIVITY_END"}}"#), [ServerEvent::SpeechEnded]);
        assert_eq!(events(r#"{"goAway":{"timeLeft":"5s"}}"#), [ServerEvent::GoAway]);
        assert!(events(r#"{"serverContent":{"generationComplete":true}}"#).is_empty());
        let usage = events(
            r#"{"usageMetadata":{"promptTokenCount":120,"responseTokenCount":9,
            "promptTokensDetails":[{"modality":"AUDIO","tokenCount":100},{"modality":"TEXT","tokenCount":20}]}}"#,
        );
        assert_eq!(usage, [ServerEvent::Usage(Usage { prompt_tokens: 120, audio_tokens: 100, output_tokens: 9 })]);
    }

    #[test]
    fn server_errors_and_garbage_become_redacted_errors() {
        let error = parse_message(r#"{"error":{"code":403,"message":"key=AIzaSECRET denied"}}"#).unwrap_err();
        assert!(matches!(error, GeminiError::PermissionDenied(_)), "{error:?}");
        assert!(!format!("{error:?}").contains("AIzaSECRET"));
        assert!(matches!(parse_message("not json"), Err(GeminiError::Decode(_))));
    }

    #[test]
    fn turns_concatenate_and_the_final_replaces_them() {
        let mut t = LiveTranscript::default();
        assert!(t.apply(&interim("Phần")));
        assert!(t.apply(&interim("Phần một,")));
        assert!(!t.apply(&interim("Phần một,")));
        assert_eq!(t.display(), "Phần một,");
        assert_eq!(t.committed_chars(), 0);
        t.apply(&committed("Phần một: deploy."));
        t.apply(&interim(" Phần hai,"));
        assert_eq!(t.display(), "Phần một: deploy. Phần hai,");
        assert_eq!(t.committed_chars(), "Phần một: deploy.".chars().count());
        t.apply(&committed("Phần hai: review."));
        assert_eq!(t.committed(), "Phần một: deploy. Phần hai: review.");
        // After the end of the audio the server re-sends the whole session.
        t.apply(&committed("Phần một, deploy. Phần hai, review PR."));
        assert_eq!(t.committed(), "Phần một, deploy. Phần hai, review PR.");
        assert!(t.has_commit());
        t.apply(&ServerEvent::Usage(Usage { prompt_tokens: 5, audio_tokens: 5, output_tokens: 2 }));
        assert_eq!(t.usage().output_tokens, 2);
    }

    #[test]
    fn a_session_is_final_only_after_the_end_and_a_closed_utterance() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut p = Progress::default();
        p.apply(&ServerEvent::SetupComplete, ms(0));
        assert!(p.setup && !p.finished(ms(5000)));
        p.apply(&ServerEvent::SpeechStarted, ms(100));
        p.apply(&interim("Xin chào"), ms(200));
        p.end(ms(1000));
        assert!(!p.finished(ms(3000)), "open utterance waits for its final");
        p.apply(&committed("Xin chào."), ms(1400));
        assert!(!p.finished(ms(1400)), "still speaking");
        p.apply(&ServerEvent::SpeechEnded, ms(1410));
        assert!(p.finished(ms(1410)), "the answer to the end is final at once");
        assert_eq!(p.since_end(ms(1410)), Some(Duration::from_millis(410)));
    }

    #[test]
    fn a_transcript_committed_before_the_end_settles_after_silence() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut p = Progress::default();
        p.apply(&committed("Xin chào."), ms(500));
        p.end(ms(1000));
        assert!(!p.finished(ms(1000 + SETTLE.as_millis() as u64 - 1)));
        assert!(p.finished(ms(1000 + SETTLE.as_millis() as u64)));
    }

    #[test]
    fn live_prices_double_batch() {
        let usage = Usage { prompt_tokens: 1_000_000, audio_tokens: 0, output_tokens: 1_000_000 };
        assert!((LIVE_PRICING.cost_usd(&usage) - 17.50).abs() < 1e-9);
        assert!((super::super::cost::PRICING.cost_usd(&usage) - 8.75).abs() < 1e-9);
    }
}

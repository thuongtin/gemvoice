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

// LiveStream builds setup synchronously on the dedicated dictation thread.
// Scope one optional instruction to that call only, including early failures.
// Neither the pooled Client nor a file/CLI request ever owns field text.
thread_local! {
    static NEXT_SETUP:std::cell::Cell<Option<String>> = const {std::cell::Cell::new(None)};
}

#[cfg(any(target_os = "macos", windows, test))]
pub(crate) fn with_setup<T>(category: Option<crate::app_context::AppCategory>, run: impl FnOnce() -> T) -> T {
    // This boundary cannot accept text from the field, even for a hot mic.
    let instruction = super::prompt::instruction(category, None);
    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            NEXT_SETUP.set(self.0.take());
        }
    }
    let _restore = Restore(NEXT_SETUP.replace(instruction));
    run()
}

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
    let mut frame =
        json!({ "setup": { "model": format!("models/{LIVE_MODEL}"), "inputAudioTranscription": transcription } });
    if let Some(text) = NEXT_SETUP.take() {
        frame["setup"]["systemInstruction"] = json!({"parts":[{"text":text}]});
    }
    frame.to_string()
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
    /// Text the server committed when an utterance ended: the whole session
    /// so far with `mode: SMART`, otherwise only what is new (measured live:
    /// "Vâng." then "Vâng. Vâng." against "Vâng." twice).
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

/// The transcript of a session: the committed text plus the hypothesis of
/// the utterance still being spoken.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveTranscript {
    committed: String,
    interim: String,
    usage: Usage,
    /// Each commit repeats the session (`mode: SMART`) rather than adding to it.
    cumulative: bool,
}

impl LiveTranscript {
    pub fn new(smart: bool) -> LiveTranscript {
        LiveTranscript { cumulative: smart, ..LiveTranscript::default() }
    }

    /// Applies one event; whether the visible text changed.
    pub fn apply(&mut self, event: &ServerEvent) -> bool {
        match event {
            ServerEvent::Interim(text) => {
                let changed = self.interim != *text;
                self.interim = text.clone();
                changed
            }
            ServerEvent::Committed(text) if self.cumulative => {
                self.committed = text.trim().to_owned();
                self.interim.clear();
                true
            }
            ServerEvent::Committed(text) => {
                append(&mut self.committed, text);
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
        self.committed.clone()
    }

    /// Committed text followed by the current hypothesis.
    pub fn display(&self) -> String {
        let mut text = self.committed.clone();
        append(&mut text, &self.interim);
        text
    }

    /// Number of committed characters at the start of [`Self::display`].
    pub fn committed_chars(&self) -> usize {
        self.committed.chars().count()
    }

    pub fn has_commit(&self) -> bool {
        !self.committed.is_empty()
    }

    pub fn usage(&self) -> Usage {
        self.usage
    }
}

/// Adds the text of the next utterance, which the server may start with its
/// own space or with the punctuation that closes the previous one.
fn append(text: &mut String, next: &str) {
    let next = next.trim_end();
    if text.is_empty() || next.trim_start().is_empty() {
        text.push_str(next.trim_start());
        return;
    }
    let joined = next.starts_with(|c: char| {
        c.is_whitespace()
            || matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')' | '\u{2026}' | '\u{3002}' | '\u{FF0C}' | '\u{3001}')
    });
    if !joined {
        text.push(' ');
    }
    text.push_str(next);
}

/// How long the server must stay quiet after the end of the audio before a
/// transcript committed earlier is taken as final (speech it has not
/// reported yet would start a new utterance within this window).
pub const SETTLE: Duration = Duration::from_millis(300);

/// Audio sent faster than real time (queued while the socket connected) is
/// still being worked through when the end goes out. The server catches up
/// at least this many times faster than real time (measured live: 9.5 s sent
/// at once was transcribed 2.5 s after the end), so until `backlog / 2` has
/// passed a commit may be one of several still to come.
const CATCH_UP_SPEED: u32 = 2;

/// Decides when a session's transcript is final.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub transcript: LiveTranscript,
    pub setup: bool,
    speaking: bool,
    ended: Option<Instant>,
    last_event: Option<Instant>,
    first_sent: Option<Instant>,
    sent_samples: u64,
    /// How long after the end the server may still be catching up.
    hold: Duration,
}

impl Progress {
    pub fn new(smart: bool) -> Progress {
        Progress { transcript: LiveTranscript::new(smart), ..Progress::default() }
    }

    /// Applies one event received at `now`; whether the visible text changed.
    pub fn apply(&mut self, event: &ServerEvent, now: Instant) -> bool {
        self.last_event = Some(now);
        match event {
            ServerEvent::SetupComplete => self.setup = true,
            ServerEvent::SpeechStarted => self.speaking = true,
            ServerEvent::SpeechEnded => self.speaking = false,
            _ => {}
        }
        self.transcript.apply(event)
    }

    /// `samples` of 16 kHz audio were sent at `now`.
    pub fn sent(&mut self, samples: usize, now: Instant) {
        self.first_sent.get_or_insert(now);
        self.sent_samples += samples as u64;
    }

    /// The end of the audio was sent at `now`.
    pub fn end(&mut self, now: Instant) {
        if self.ended.is_some() {
            return;
        }
        self.ended = Some(now);
        let audio = Duration::from_millis(self.sent_samples * 100 / FRAME_SAMPLES as u64);
        let streamed = self.first_sent.map_or(Duration::ZERO, |at| now.duration_since(at));
        self.hold = audio.saturating_sub(streamed) / CATCH_UP_SPEED;
    }

    /// How long after the end the server may still be catching up.
    pub fn hold(&self) -> Duration {
        self.hold
    }

    fn caught_up(&self) -> Option<Instant> {
        self.ended.map(|at| at + self.hold)
    }

    /// Whether the transcript is final: the audio is over, the server has
    /// caught up with it, no utterance is open and the server stayed quiet.
    /// A commit alone is not enough: an earlier utterance's commit can
    /// arrive after the end with the next utterance's events right behind.
    pub fn finished(&self, now: Instant) -> bool {
        let (Some(ended), Some(caught_up)) = (self.ended, self.caught_up()) else {
            return false;
        };
        let open = self.speaking || !self.transcript.interim.trim().is_empty();
        let quiet = self.last_event.is_none_or(|at| now.duration_since(at.max(ended)) >= SETTLE);
        now >= caught_up && !open && quiet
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
    fn one_shot_setup_is_scoped_even_if_connect_fails() {
        with_setup(Some(crate::app_context::AppCategory::Code), || {
            let frame: Value = serde_json::from_str(&setup_frame(&[], true)).unwrap();
            let hint = frame["setup"]["systemInstruction"]["parts"][0]["text"].as_str().unwrap();
            assert!(hint.contains("identifiers") && !hint.contains("field_text"));
            assert!(!setup_frame(&[], true).contains("systemInstruction"));
        });
        with_setup(Some(crate::app_context::AppCategory::Chat), || {});
        assert!(!setup_frame(&[], false).contains("systemInstruction"));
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
    fn smart_commits_replace_the_session_text() {
        let mut t = LiveTranscript::new(true);
        assert!(t.apply(&interim("Phần")));
        assert!(t.apply(&interim("Phần một,")));
        assert!(!t.apply(&interim("Phần một,")));
        assert_eq!(t.display(), "Phần một,");
        assert_eq!(t.committed_chars(), 0);
        t.apply(&committed("Phần một: deploy."));
        t.apply(&interim(" Phần hai,"));
        assert_eq!(t.display(), "Phần một: deploy. Phần hai,");
        assert_eq!(t.committed_chars(), "Phần một: deploy.".chars().count());
        t.apply(&committed("Phần một: deploy. Phần hai: review."));
        assert_eq!(t.committed(), "Phần một: deploy. Phần hai: review.");
        assert_eq!(t.display(), t.committed());
        assert!(t.has_commit());
        t.apply(&ServerEvent::Usage(Usage { prompt_tokens: 5, audio_tokens: 5, output_tokens: 2 }));
        assert_eq!(t.usage().output_tokens, 2);
    }

    #[test]
    fn verbatim_commits_add_each_utterance() {
        let mut t = LiveTranscript::new(false);
        t.apply(&committed("Phần 1 employment production"));
        t.apply(&interim(". Phần 2"));
        assert_eq!(t.display(), "Phần 1 employment production. Phần 2");
        t.apply(&committed(". Phần 2 review to request rồi họp."));
        assert_eq!(t.committed(), "Phần 1 employment production. Phần 2 review to request rồi họp.");
        t.apply(&committed(" ba"));
        t.apply(&committed("bốn"));
        t.apply(&committed(""));
        assert_eq!(t.committed(), "Phần 1 employment production. Phần 2 review to request rồi họp. ba bốn");
    }

    #[test]
    fn a_phrase_said_twice_stays_twice() {
        let mut smart = LiveTranscript::new(true);
        smart.apply(&committed("Vâng."));
        smart.apply(&committed("Vâng. Vâng."));
        assert_eq!(smart.committed(), "Vâng. Vâng.");
        let mut verbatim = LiveTranscript::new(false);
        verbatim.apply(&committed("Vâng."));
        verbatim.apply(&committed("Vâng."));
        assert_eq!(verbatim.committed(), "Vâng. Vâng.");
    }

    /// Sends `ms` of audio in real time from `from`, in 100 ms frames.
    fn stream_audio(p: &mut Progress, from: Instant, ms: u64) {
        for i in 0..ms / 100 {
            p.sent(FRAME_SAMPLES, from + Duration::from_millis(i * 100));
        }
    }

    #[test]
    fn a_session_is_final_only_after_the_end_and_a_closed_utterance() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut p = Progress::new(true);
        p.apply(&ServerEvent::SetupComplete, ms(0));
        stream_audio(&mut p, ms(0), 1000);
        assert!(p.setup && !p.finished(ms(5000)));
        p.apply(&ServerEvent::SpeechStarted, ms(100));
        p.apply(&interim("Xin chào"), ms(200));
        p.end(ms(1000));
        assert!(!p.finished(ms(3000)), "open utterance waits for its final");
        p.apply(&committed("Xin chào."), ms(1400));
        assert!(!p.finished(ms(1400)), "still speaking");
        p.apply(&ServerEvent::SpeechEnded, ms(1410));
        assert!(!p.finished(ms(1500)), "the next utterance may follow");
        assert!(p.finished(ms(1710)));
        assert_eq!(p.since_end(ms(1710)), Some(Duration::from_millis(710)));
    }

    #[test]
    fn a_transcript_committed_before_the_end_settles_after_silence() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut p = Progress::new(true);
        stream_audio(&mut p, ms(0), 1000);
        p.apply(&committed("Xin chào."), ms(500));
        p.end(ms(1000));
        assert!(!p.finished(ms(1000 + SETTLE.as_millis() as u64 - 1)));
        assert!(p.finished(ms(1000 + SETTLE.as_millis() as u64)));
    }

    #[test]
    fn an_earlier_commit_after_the_end_waits_for_the_next_utterance() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut p = Progress::new(false);
        p.apply(&ServerEvent::SetupComplete, ms(0));
        stream_audio(&mut p, ms(0), 2000);
        p.apply(&ServerEvent::SpeechStarted, ms(100));
        p.end(ms(2000));
        p.apply(&committed("Một."), ms(2050));
        p.apply(&ServerEvent::SpeechEnded, ms(2050));
        assert!(!p.finished(ms(2100)));
        p.apply(&ServerEvent::SpeechStarted, ms(2150));
        p.apply(&committed(" Hai."), ms(2400));
        p.apply(&ServerEvent::SpeechEnded, ms(2400));
        assert!(p.finished(ms(2700)));
        assert_eq!(p.transcript.committed(), "Một. Hai.");
    }

    #[test]
    fn audio_sent_at_once_waits_for_the_server_to_catch_up() {
        // As measured: 9.5 s sent in one burst; the first turn's commit
        // comes 1 s after the end, the second 2.5 s after it.
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut p = Progress::new(true);
        p.apply(&ServerEvent::SetupComplete, ms(0));
        (0..95).for_each(|_| p.sent(FRAME_SAMPLES, ms(10)));
        p.end(ms(10));
        assert_eq!(p.hold(), Duration::from_millis(4750));
        p.apply(&ServerEvent::SpeechStarted, ms(50));
        p.apply(&committed("Phần một."), ms(1010));
        p.apply(&ServerEvent::SpeechEnded, ms(1010));
        assert!(!p.finished(ms(1300)), "more turns may still come");
        p.apply(&ServerEvent::SpeechStarted, ms(1210));
        p.apply(&committed("Phần một. Phần hai."), ms(2460));
        p.apply(&ServerEvent::SpeechEnded, ms(2460));
        assert!(!p.finished(ms(4000)));
        assert!(p.finished(ms(4760)), "quiet once caught up");
        assert_eq!(p.transcript.committed(), "Phần một. Phần hai.");
    }

    #[test]
    fn live_prices_double_batch() {
        let usage = Usage { prompt_tokens: 1_000_000, audio_tokens: 0, output_tokens: 1_000_000 };
        assert!((LIVE_PRICING.cost_usd(&usage) - 17.50).abs() < 1e-9);
        assert!((super::super::cost::PRICING.cost_usd(&usage) - 8.75).abs() < 1e-9);
    }
}

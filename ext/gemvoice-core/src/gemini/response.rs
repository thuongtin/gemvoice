//! Parsing `generateContent` responses of `gemini-transcribe-1`: the text,
//! speaker segments with word timings, language and token usage.

use serde::{Deserialize, Serialize};

use super::cost::Usage;
use super::error::GeminiError;

/// A word with its timing in milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Word {
    pub word: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// One part of the transcript, with a speaker when diarization was on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Segment {
    pub speaker: Option<String>,
    pub text: String,
    pub words: Vec<Word>,
}

/// A parsed transcription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Transcript {
    /// The transcript as text; diarized segments are one line per speaker turn.
    pub text: String,
    pub segments: Vec<Segment>,
    pub language_code: Option<String>,
    pub usage: Usage,
    pub finish_reason: Option<String>,
    pub model_version: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Wire {
    candidates: Vec<WireCandidate>,
    usage_metadata: Option<WireUsage>,
    model_version: Option<String>,
    prompt_feedback: Option<WireFeedback>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WireFeedback {
    block_reason: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WireCandidate {
    content: Option<WireContent>,
    finish_reason: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct WireContent {
    parts: Vec<WirePart>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WirePart {
    text: Option<String>,
    audio_transcription: Option<WireTranscription>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WireTranscription {
    text: Option<String>,
    speaker_label: Option<String>,
    words: Vec<WireWord>,
    language_code: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WireWord {
    word: String,
    start_offset: Option<String>,
    end_offset: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WireUsage {
    prompt_token_count: u64,
    candidates_token_count: u64,
    prompt_tokens_details: Vec<WireModality>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WireModality {
    modality: String,
    token_count: u64,
}

/// Parses a protobuf `Duration` string such as `"4.480s"` into milliseconds.
pub fn parse_offset_ms(text: &str) -> Option<u64> {
    let number = text.trim().strip_suffix('s').unwrap_or(text.trim());
    let seconds: f64 = number.parse().ok()?;
    if !seconds.is_finite() || seconds < 0.0 || seconds > 1e9 {
        return None;
    }
    Some((seconds * 1000.0).round() as u64)
}

/// `spk:0` becomes `Speaker 1`; other labels are kept.
pub fn speaker_name(label: &str) -> String {
    match label.strip_prefix("spk:").and_then(|n| n.parse::<u32>().ok()) {
        Some(n) => format!("Speaker {}", n.saturating_add(1)),
        None => label.to_owned(),
    }
}

/// Parses a successful response body.
pub fn parse(body: &str) -> Result<Transcript, GeminiError> {
    let wire: Wire = serde_json::from_str(body).map_err(|e| GeminiError::Decode(e.to_string()))?;
    let usage = wire.usage_metadata.map(|u| {
        let audio = u
            .prompt_tokens_details
            .iter()
            .filter(|m| m.modality == "AUDIO")
            .map(|m| m.token_count)
            .sum::<u64>();
        Usage {
            prompt_tokens: u.prompt_token_count,
            audio_tokens: if audio > 0 { audio } else { u.prompt_token_count },
            output_tokens: u.candidates_token_count,
        }
    });
    let Some(candidate) = wire.candidates.into_iter().next() else {
        let reason = wire
            .prompt_feedback
            .and_then(|f| f.block_reason)
            .unwrap_or_else(|| "no candidates".into());
        return Err(GeminiError::Empty(reason));
    };
    let mut segments = Vec::new();
    let mut language_code = None;
    for part in candidate.content.map(|c| c.parts).unwrap_or_default() {
        let transcription = part.audio_transcription.unwrap_or_default();
        let text = transcription.text.or(part.text).unwrap_or_default().trim().to_owned();
        if language_code.is_none() {
            language_code = transcription.language_code.filter(|c| !c.is_empty());
        }
        let words = transcription
            .words
            .into_iter()
            .map(|w| Word {
                start_ms: w.start_offset.as_deref().and_then(parse_offset_ms).unwrap_or(0),
                end_ms: w.end_offset.as_deref().and_then(parse_offset_ms).unwrap_or(0),
                word: w.word,
            })
            .collect::<Vec<_>>();
        if text.is_empty() && words.is_empty() {
            continue;
        }
        segments.push(Segment { speaker: transcription.speaker_label.map(|l| speaker_name(&l)), text, words });
    }
    let finish_reason = candidate.finish_reason;
    if segments.is_empty() {
        return Err(GeminiError::Empty(finish_reason.unwrap_or_else(|| "empty transcript".into())));
    }
    let text = render_text(&segments);
    Ok(Transcript {
        text,
        segments,
        language_code,
        usage: usage.unwrap_or_default(),
        finish_reason,
        model_version: wire.model_version,
    })
}

/// Joins segments: speaker turns on their own lines when there is more than
/// one speaker, otherwise one paragraph.
pub fn render_text(segments: &[Segment]) -> String {
    let speakers: std::collections::HashSet<_> = segments.iter().filter_map(|s| s.speaker.as_ref()).collect();
    if speakers.len() > 1 {
        segments
            .iter()
            .map(|s| match &s.speaker {
                Some(name) => format!("{name}: {}", s.text),
                None => s.text.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ")
    }
}

/// Formats milliseconds as `mm:ss.mmm` (or `h:mm:ss.mmm`).
pub fn format_timestamp(ms: u64) -> String {
    let (h, rest) = (ms / 3_600_000, ms % 3_600_000);
    let (m, rest) = (rest / 60_000, rest % 60_000);
    let (s, milli) = (rest / 1000, rest % 1000);
    if h > 0 { format!("{h}:{m:02}:{s:02}.{milli:03}") } else { format!("{m:02}:{s:02}.{milli:03}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const VOCAB: &str = r#"{"candidates":[{"content":{"parts":[{"text":"Xin chao Kubernetes.","audioTranscription":{"text":"Xin chao Kubernetes.","languageCode":"vi"}}],"role":"model"},"finishReason":"STOP","index":0}],"usageMetadata":{"promptTokenCount":163,"candidatesTokenCount":11,"totalTokenCount":174,"promptTokensDetails":[{"modality":"AUDIO","tokenCount":163}]},"modelVersion":"gemini-transcribe-1"}"#;

    const DIARIZED: &str = r#"{"candidates":[{"content":{"parts":[
        {"text":"Hello there.","audioTranscription":{"text":"Hello there.","speakerLabel":"spk:0","words":[{"word":"Hello","startOffset":"0.120s","endOffset":"0.360s"},{"word":"there.","startOffset":"0.360s","endOffset":"2s"}],"languageCode":"en"}},
        {"text":"Hi.","audioTranscription":{"text":"Hi.","speakerLabel":"spk:1","words":[{"word":"Hi.","startOffset":"2.5s","endOffset":"3s"}]}}
    ]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":80,"candidatesTokenCount":5}}"#;

    #[test]
    fn parses_vocabulary_response() {
        let t = parse(VOCAB).unwrap();
        assert_eq!(t.text, "Xin chao Kubernetes.");
        assert_eq!(t.language_code.as_deref(), Some("vi"));
        assert_eq!(t.usage, Usage { prompt_tokens: 163, audio_tokens: 163, output_tokens: 11 });
        assert_eq!(t.model_version.as_deref(), Some("gemini-transcribe-1"));
    }

    #[test]
    fn parses_diarized_response() {
        let t = parse(DIARIZED).unwrap();
        assert_eq!(t.text, "Speaker 1: Hello there.\nSpeaker 2: Hi.");
        assert_eq!(t.segments[0].words[1], Word { word: "there.".into(), start_ms: 360, end_ms: 2000 });
        assert_eq!(t.usage.audio_tokens, 80);
    }

    #[test]
    fn empty_and_blocked_responses_are_errors() {
        assert!(matches!(parse(r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#), Err(GeminiError::Empty(r)) if r == "SAFETY"));
        assert!(matches!(parse(r#"{"candidates":[{"finishReason":"OTHER"}]}"#), Err(GeminiError::Empty(r)) if r == "OTHER"));
        assert!(matches!(parse("not json"), Err(GeminiError::Decode(_))));
    }

    #[test]
    fn offsets_and_timestamps() {
        assert_eq!(parse_offset_ms("4.480s"), Some(4480));
        assert_eq!(parse_offset_ms("2s"), Some(2000));
        assert_eq!(parse_offset_ms("-1s"), None);
        assert_eq!(format_timestamp(3_723_004), "1:02:03.004");
        assert_eq!(format_timestamp(61_500), "01:01.500");
    }

    proptest! {
        #[test]
        fn parse_never_panics(body in ".{0,300}") {
            let _ = parse(&body);
        }

        #[test]
        fn parse_roundtrips_generated_segments(
            texts in proptest::collection::vec("[a-zA-Z ]{1,20}", 1..6),
            speakers in proptest::collection::vec(0u32..3, 1..6),
            prompt in 0u64..100_000, output in 0u64..10_000,
        ) {
            let parts: Vec<serde_json::Value> = texts.iter().zip(speakers.iter().cycle()).map(|(t, s)| serde_json::json!({
                "text": t, "audioTranscription": {"text": t, "speakerLabel": format!("spk:{s}")}
            })).collect();
            let body = serde_json::json!({
                "candidates": [{"content": {"parts": parts}, "finishReason": "STOP"}],
                "usageMetadata": {"promptTokenCount": prompt, "candidatesTokenCount": output},
            }).to_string();
            match parse(&body) {
                Ok(t) => {
                    prop_assert_eq!(t.usage.prompt_tokens, prompt);
                    prop_assert_eq!(t.usage.output_tokens, output);
                    prop_assert!(t.segments.iter().all(|s| !s.text.is_empty()));
                    prop_assert!(t.segments.iter().all(|s| s.speaker.as_deref().is_some_and(|n| n.starts_with("Speaker "))));
                }
                Err(e) => prop_assert!(texts.iter().all(|t| t.trim().is_empty()), "{e}"),
            }
        }

        #[test]
        fn offsets_parse_any_decimal(ms in 0u64..100_000_000) {
            let text = format!("{}.{:03}s", ms / 1000, ms % 1000);
            prop_assert_eq!(parse_offset_ms(&text), Some(ms));
        }
    }
}

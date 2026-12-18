//! `generateContent` request bodies for `gemini-transcribe-1`.
//!
//! `customVocabulary` cannot be combined with diarization or timestamps, so a
//! request is built from a [`Mode`] that holds one or the other, never both.

use base64::Engine as _;
use serde::Serialize;
use serde_json::{Value, json};

use crate::vocab;

/// What a transcription request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Plain transcript biased with the custom vocabulary.
    #[default]
    Vocabulary,
    /// Speaker labels and word timestamps, without vocabulary.
    Diarization,
}

impl Mode {
    /// Stable name used in history and the CLI.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Vocabulary => "vocabulary",
            Mode::Diarization => "diarization",
        }
    }

    /// Parses [`Mode::as_str`].
    pub fn parse(text: &str) -> Option<Mode> {
        match text {
            "vocabulary" => Some(Mode::Vocabulary),
            "diarization" => Some(Mode::Diarization),
            _ => None,
        }
    }
}

/// Options of one request.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TranscribeOptions {
    pub mode: Mode,
    /// Terms for [`Mode::Vocabulary`]; sanitized again before sending.
    pub vocabulary: Vec<String>,
    /// BCP-47 hints (empty: automatic detection).
    pub language_codes: Vec<String>,
    /// `SMART` mode (filler removal, formatting); vocabulary mode only.
    pub smart: bool,
}

/// Where the audio is.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioSource {
    Inline { mime: String, data: Vec<u8> },
    Uploaded { mime: String, uri: String },
}

/// Builds the JSON body of a `generateContent` call.
pub fn build_body(source: &AudioSource, options: &TranscribeOptions) -> Value {
    let part = match source {
        AudioSource::Inline { mime, data } => json!({
            "inlineData": {
                "mimeType": mime,
                "data": base64::engine::general_purpose::STANDARD.encode(data),
            }
        }),
        AudioSource::Uploaded { mime, uri } => json!({
            "fileData": { "mimeType": mime, "fileUri": uri }
        }),
    };
    json!({
        "contents": [{ "role": "user", "parts": [part] }],
        "generationConfig": generation_config(options),
    })
}

/// The serialized body of an inline request, byte for byte what
/// [`build_body`] gives, without its intermediate copies: the audio is
/// base64-encoded straight into the final buffer (one allocation of the
/// exact size) instead of through a `Value` and a second serialization.
pub fn inline_payload(mime: &str, data: &[u8], options: &TranscribeOptions) -> String {
    let head =
        format!(r#"{{"contents":[{{"role":"user","parts":[{{"inlineData":{{"mimeType":{},"data":""#, Value::from(mime));
    let tail = format!(r#""}}}}]}}],"generationConfig":{}}}"#, generation_config(options));
    let mut out = String::with_capacity(head.len() + data.len().div_ceil(3) * 4 + tail.len());
    out.push_str(&head);
    base64::engine::general_purpose::STANDARD.encode_string(data, &mut out);
    out.push_str(&tail);
    out
}

fn generation_config(options: &TranscribeOptions) -> Value {
    let mut config = serde_json::Map::new();
    match options.mode {
        Mode::Vocabulary => {
            let terms = vocab::sanitize(&options.vocabulary).terms;
            if !terms.is_empty() {
                config.insert("customVocabulary".into(), json!(terms));
            }
            if options.smart {
                config.insert("mode".into(), json!("SMART"));
            }
        }
        Mode::Diarization => {
            config.insert("diarization".into(), json!(true));
            config.insert("wordTimestamp".into(), json!(true));
        }
    }
    let languages: Vec<&str> =
        options.language_codes.iter().map(|c| c.trim()).filter(|c| !c.is_empty() && c.len() <= 35).collect();
    if !languages.is_empty() {
        config.insert("languageCodes".into(), json!(languages));
    }
    json!({ "audioTranscriptionConfig": Value::Object(config) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn assert_schema(body: &Value) {
        let top = body.as_object().unwrap();
        assert_eq!(top.len(), 2);
        assert!(body["contents"].is_array());
        let generation = body["generationConfig"].as_object().unwrap();
        assert_eq!(generation.len(), 1);
        let config = generation["audioTranscriptionConfig"].as_object().unwrap();
        assert!(config.keys().all(|key| {
            ["customVocabulary", "mode", "languageCodes", "diarization", "wordTimestamp"].contains(&key.as_str())
        }));
    }

    #[test]
    fn inline_audio_keeps_one_request_and_one_part() {
        let body: Value = serde_json::from_str(&inline_payload("audio/wav", &[1, 2, 3], &Default::default())).unwrap();
        assert_schema(&body);
        assert_eq!(body["contents"].as_array().unwrap().len(), 1);
        assert_eq!(body["contents"][0]["parts"].as_array().unwrap().len(), 1);
        assert_eq!(body["contents"][0]["parts"][0]["inlineData"]["data"], "AQID");
    }

    #[test]
    fn vocabulary_body_shape() {
        let body = build_body(
            &AudioSource::Inline { mime: "audio/wav".into(), data: vec![1, 2, 3] },
            &TranscribeOptions { vocabulary: vec![" Kubernetes ".into(), "kubernetes".into()], ..Default::default() },
        );
        assert_schema(&body);
        let config = &body["generationConfig"]["audioTranscriptionConfig"];
        assert_eq!(config["customVocabulary"], json!(["Kubernetes"]));
        assert_eq!(body["contents"][0]["parts"][0]["inlineData"]["data"], "AQID");
        assert!(config.get("diarization").is_none());
    }

    #[test]
    fn diarization_body_shape() {
        let body = build_body(
            &AudioSource::Uploaded { mime: "audio/mp3".into(), uri: "https://x/files/a".into() },
            &TranscribeOptions {
                mode: Mode::Diarization,
                smart: true,
                vocabulary: vec!["x".into()],
                ..Default::default()
            },
        );
        assert_schema(&body);
        let config = &body["generationConfig"]["audioTranscriptionConfig"];
        assert_eq!(config["diarization"], true);
        assert_eq!(config["wordTimestamp"], true);
        assert!(config.get("customVocabulary").is_none() && config.get("mode").is_none());
        assert_eq!(body["contents"][0]["parts"][0]["fileData"]["fileUri"], "https://x/files/a");
    }

    proptest! {
        #![proptest_config(ProptestConfig { rng_seed: proptest::test_runner::RngSeed::Fixed(42), ..ProptestConfig::default() })]
        #[test]
        fn inline_payload_is_the_same_json_as_build_body(
            data in proptest::collection::vec(any::<u8>(), 0..2048),
            mime in "[a-z]{1,8}/[a-z0-9.+-]{1,8}",
            terms in proptest::collection::vec(".{0,12}", 0..8),
            langs in proptest::collection::vec("[a-z]{2}", 0..3),
            smart in any::<bool>(),
            diarize in any::<bool>(),
        ) {
            let options = TranscribeOptions { mode: if diarize { Mode::Diarization } else { Mode::Vocabulary }, vocabulary: terms, language_codes: langs, smart };
            let payload = inline_payload(&mime, &data, &options);
            let parsed: Value = serde_json::from_str(&payload).expect("valid JSON");
            let expected = build_body(&AudioSource::Inline { mime, data }, &options);
            assert_schema(&parsed);
            prop_assert_eq!(parsed, expected);
        }

        #[test]
        fn vocabulary_never_mixes_with_diarization(
            terms in proptest::collection::vec(".{0,20}", 0..1200),
            diarize in any::<bool>(), smart in any::<bool>(),
            langs in proptest::collection::vec("[a-z]{2}(-[A-Z]{2})?", 0..3),
        ) {
            let options = TranscribeOptions {
                mode: if diarize { Mode::Diarization } else { Mode::Vocabulary },
                vocabulary: terms, language_codes: langs, smart,
            };
            let body = build_body(&AudioSource::Inline { mime: "audio/wav".into(), data: vec![] }, &options);
            let config = &body["generationConfig"]["audioTranscriptionConfig"];
            let has_vocab = config.get("customVocabulary").is_some();
            let has_timing = config.get("diarization").is_some() || config.get("wordTimestamp").is_some();
            prop_assert!(!(has_vocab && has_timing));
            prop_assert!(!(has_timing && config.get("mode").is_some()));
            if let Some(list) = config.get("customVocabulary").and_then(|v| v.as_array()) {
                prop_assert!(!list.is_empty() && list.len() <= vocab::MAX_TERMS);
            }
        }
    }
}

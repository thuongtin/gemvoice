//! Errors of the Gemini API, mapped from HTTP status and the JSON error body
//! into cases the UI can explain, with secrets redacted from every message.

use serde::Deserialize;
use thiserror::Error;

/// A failed transcription request.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GeminiError {
    #[error("No Gemini API key. Add one in Settings or set GEMINI_API_KEY.")]
    MissingKey,
    #[error("The Gemini API key was rejected: {0}")]
    InvalidKey(String),
    #[error("The key has no access to gemini-transcribe-1: {0}")]
    PermissionDenied(String),
    #[error("Gemini quota or rate limit reached: {0}")]
    RateLimited(String),
    #[error("Gemini rejected the request: {0}")]
    InvalidRequest(String),
    #[error("The audio is too large for one request: {0}")]
    TooLarge(String),
    #[error("Model or file not found: {0}")]
    NotFound(String),
    #[error("Gemini is unavailable (HTTP {status}): {message}")]
    Server { status: u16, message: String },
    #[error("The request timed out")]
    Timeout,
    #[error("Network error: {0}")]
    Network(String),
    #[error("Gemini returned no transcript ({0})")]
    Empty(String),
    #[error("Unexpected response from Gemini: {0}")]
    Decode(String),
    #[error("TinyASR: {0}")]
    Offline(String),
    #[error("Cancelled")]
    Cancelled,
    #[error("Could not read the audio: {0}")]
    Io(String),
    #[error("Nothing to transcribe: {0}")]
    NoSpeech(String),
}

impl GeminiError {
    /// Whether retrying the same request can succeed.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            GeminiError::RateLimited(_) | GeminiError::Server { .. } | GeminiError::Timeout | GeminiError::Network(_)
        )
    }

    /// Short machine-readable code for history and JSON output.
    pub fn code(&self) -> &'static str {
        match self {
            GeminiError::MissingKey => "missing_key",
            GeminiError::InvalidKey(_) => "invalid_key",
            GeminiError::PermissionDenied(_) => "permission_denied",
            GeminiError::RateLimited(_) => "rate_limited",
            GeminiError::InvalidRequest(_) => "invalid_request",
            GeminiError::TooLarge(_) => "too_large",
            GeminiError::NotFound(_) => "not_found",
            GeminiError::Server { .. } => "server",
            GeminiError::Timeout => "timeout",
            GeminiError::Network(_) => "network",
            GeminiError::Empty(_) => "empty",
            GeminiError::Decode(_) => "decode",
            GeminiError::Offline(_) => "tinyasr",
            GeminiError::Cancelled => "cancelled",
            GeminiError::Io(_) => "io",
            GeminiError::NoSpeech(_) => "no_speech",
        }
    }
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Deserialize, Default)]
struct ErrorBody {
    #[serde(default)]
    message: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    details: Vec<serde_json::Value>,
}

/// Maps an HTTP error status and body to a [`GeminiError`].
pub fn from_http(status: u16, body: &str) -> GeminiError {
    let parsed = serde_json::from_str::<ErrorEnvelope>(body).map(|e| e.error).unwrap_or_default();
    let reason = parsed
        .details
        .iter()
        .filter_map(|d| d.get("reason").and_then(|r| r.as_str()))
        .next()
        .unwrap_or_default()
        .to_owned();
    let message = {
        // Unstructured error bodies may be arbitrary content from a proxy.
        let short: String = redact_secrets(&parsed.message).chars().take(300).collect();
        if short.is_empty() { format!("HTTP {status}") } else { short }
    };
    if reason == "API_KEY_INVALID" || status == 401 {
        return GeminiError::InvalidKey(message);
    }
    match (status, parsed.status.as_str()) {
        (403, _) | (_, "PERMISSION_DENIED") => GeminiError::PermissionDenied(message),
        (429, _) | (_, "RESOURCE_EXHAUSTED") => GeminiError::RateLimited(message),
        (413, _) => GeminiError::TooLarge(message),
        (404, _) | (_, "NOT_FOUND") => GeminiError::NotFound(message),
        (408, _) | (504, _) | (_, "DEADLINE_EXCEEDED") => GeminiError::Timeout,
        (500..=599, _) => GeminiError::Server { status, message },
        _ if message.contains("API key not valid") => GeminiError::InvalidKey(message),
        _ => GeminiError::InvalidRequest(message),
    }
}

/// Replaces anything that looks like a Google API key (`AIza` or `AQ.`
/// followed by key characters) or a `key=` query value with `[redacted]`.
pub fn redact_secrets(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let is_key_char = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    while i < chars.len() {
        let rest = &chars[i..];
        if rest.len() >= 4 && rest[..4] == ['A', 'I', 'z', 'a'] {
            let run = rest.iter().take_while(|c| is_key_char(**c)).count();
            if run >= 20 {
                out.push_str("[redacted]");
                i += run;
                continue;
            }
        }
        if rest.len() >= 3 && rest[..3] == ['A', 'Q', '.'] && (i == 0 || !is_key_char(chars[i - 1])) {
            let run = rest[3..].iter().take_while(|c| is_key_char(**c)).count();
            if run >= 20 {
                out.push_str("[redacted]");
                i += 3 + run;
                continue;
            }
        }
        if rest.len() >= 4 && rest[..4] == ['k', 'e', 'y', '='] {
            let run = rest[4..].iter().take_while(|c| is_key_char(**c)).count();
            if run > 0 {
                out.push_str("key=[redacted]");
                i += 4 + run;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn both_key_formats_are_redacted() {
        for prefix in ["AIza", "AQ."] {
            let key = format!("{prefix}{}", "Ab8_-".repeat(8));
            assert_eq!(redact_secrets(&format!("bad \"{key}\"!")), "bad \"[redacted]\"!");
        }
        assert_eq!(redact_secrets("See the FAQ. AQ.short"), "See the FAQ. AQ.short");
    }

    #[test]
    fn maps_documented_errors() {
        let invalid = r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"API_KEY_INVALID"}]}}"#;
        assert!(matches!(from_http(400, invalid), GeminiError::InvalidKey(_)));
        let quota = r#"{"error":{"code":429,"message":"Resource has been exhausted","status":"RESOURCE_EXHAUSTED"}}"#;
        let err = from_http(429, quota);
        assert!(matches!(err, GeminiError::RateLimited(_)) && err.is_retryable());
        assert!(matches!(from_http(503, "oops"), GeminiError::Server { status: 503, .. }));
        assert!(
            matches!(from_http(400, r#"{"error":{"message":"bad","status":"INVALID_ARGUMENT"}}"#), GeminiError::InvalidRequest(m) if m == "bad")
        );
        assert!(!from_http(400, "{}").is_retryable());
        assert_eq!(from_http(400, "unstructured response"), GeminiError::InvalidRequest("HTTP 400".into()));
    }

    #[test]
    fn redacts_keys() {
        let key = format!("AIza{}", "x".repeat(35));
        let text = format!("bad key {key} in https://h/x?key=abc123&y=1");
        let red = redact_secrets(&text);
        assert!(!red.contains(&key) && !red.contains("abc123"));
        assert!(red.contains("[redacted]") && red.contains("&y=1"));
    }

    proptest! {
        #[test]
        fn from_http_never_panics_and_never_leaks(status in 100u16..600, body in ".{0,200}",
                                                  key in "[A-Za-z0-9_-]{35}") {
            let secret = format!("AIza{key}");
            let body = format!("{body}{secret}");
            let message = from_http(status, &body).to_string();
            prop_assert!(!message.contains(&secret));
        }

        #[test]
        fn redaction_is_idempotent(text in ".{0,120}") {
            let once = redact_secrets(&text);
            prop_assert_eq!(redact_secrets(&once), once.clone());
        }
    }
}

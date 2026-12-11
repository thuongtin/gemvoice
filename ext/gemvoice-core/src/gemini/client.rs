//! HTTP transport for `gemini-transcribe-1`: inline `generateContent` calls,
//! resumable Files API uploads for large audio, retries with backoff,
//! timeouts and cancellation. The API key travels only in the
//! `x-goog-api-key` header and is never formatted into messages.

use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::error::{GeminiError, from_http, redact_secrets};
use super::request::{AudioSource, TranscribeOptions, build_body};
use super::response::{Transcript, parse};
use super::{API_BASE, INLINE_MAX_BYTES, MODEL};
use crate::debug_log;

/// Largest response body read (word timings of long files are large).
const RESPONSE_LIMIT: u64 = 64 * 1024 * 1024;

/// Reports what a long request is doing ("Uploading 12 MB").
pub type Progress<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// Timeouts and retry policy.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub base_url: String,
    /// Whole-request timeout for inline calls.
    pub request_timeout: Duration,
    /// Whole-request timeout for uploads and long-file generation.
    pub long_timeout: Duration,
    /// Attempts per call, including the first.
    pub max_attempts: u32,
    /// Delay before the second attempt; doubles each time.
    pub backoff: Duration,
}

impl Default for ClientConfig {
    fn default() -> Self {
        ClientConfig {
            base_url: API_BASE.to_owned(),
            request_timeout: Duration::from_secs(60),
            long_timeout: Duration::from_secs(60 * 30),
            max_attempts: 3,
            backoff: Duration::from_millis(600),
        }
    }
}

/// A Gemini client bound to one API key.
pub struct Client {
    key: String,
    config: ClientConfig,
    agent: ureq::Agent,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").field("key", &"[redacted]").field("config", &self.config).finish()
    }
}

/// Runs `call` up to `attempts` times while it fails with a retryable error,
/// sleeping `backoff * 2^n` between attempts and stopping when `cancel` is set.
pub fn with_retry<T>(
    attempts: u32,
    backoff: Duration,
    cancel: &AtomicBool,
    mut call: impl FnMut(u32) -> Result<T, GeminiError>,
) -> Result<T, GeminiError> {
    let attempts = attempts.max(1);
    let mut attempt = 0;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(GeminiError::Cancelled);
        }
        match call(attempt) {
            Ok(value) => return Ok(value),
            Err(error) if error.is_retryable() && attempt + 1 < attempts => {
                let delay = backoff.saturating_mul(1 << attempt.min(8));
                debug_log::event(
                    "gemini.retry",
                    json!({ "attempt": attempt, "error": error.code(), "delay_ms": delay.as_millis() as u64 }),
                );
                let until = Instant::now() + delay;
                while Instant::now() < until {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(GeminiError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(25).min(delay));
                }
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

fn transport_error(error: ureq::Error) -> GeminiError {
    match error {
        ureq::Error::Timeout(_) => GeminiError::Timeout,
        ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::TimedOut => GeminiError::Timeout,
        other => GeminiError::Network(redact_secrets(&other.to_string())),
    }
}

/// MIME type Gemini expects for an audio file extension. Video containers
/// are not listed: the model ignores their audio, so callers extract it first.
pub fn mime_for_extension(ext: &str) -> Option<&'static str> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "wav" => "audio/wav",
        "mp3" => "audio/mp3",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "m4a" | "aac" => "audio/aac",
        "aif" | "aiff" => "audio/aiff",
        _ => return None,
    })
}

impl Client {
    /// A client for `key`; an empty key is [`GeminiError::MissingKey`].
    pub fn new(key: impl Into<String>, config: ClientConfig) -> Result<Client, GeminiError> {
        let key = key.into().trim().to_owned();
        if key.is_empty() {
            return Err(GeminiError::MissingKey);
        }
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .user_agent("GemVoice/0.1")
            .build()
            .new_agent();
        Ok(Client { key, config, agent })
    }

    /// The model's metadata: proves the key works without sending audio.
    pub fn test_connection(&self) -> Result<String, GeminiError> {
        let url = format!("{}/v1beta/models/{MODEL}", self.config.base_url);
        let never = AtomicBool::new(false);
        let body = with_retry(self.config.max_attempts, self.config.backoff, &never, |attempt| {
            exchange("model", attempt, 0, || {
                self.agent
                    .get(&url)
                    .config()
                    .timeout_global(Some(Duration::from_secs(20)))
                    .build()
                    .header("x-goog-api-key", &self.key)
                    .call()
            })
        })?;
        let value: Value = serde_json::from_str(&body).map_err(|e| GeminiError::Decode(e.to_string()))?;
        Ok(value.get("displayName").or_else(|| value.get("name")).and_then(Value::as_str).unwrap_or(MODEL).to_owned())
    }

    /// Transcribes in-memory audio sent inline.
    pub fn transcribe_inline(
        &self,
        mime: &str,
        data: Vec<u8>,
        options: &TranscribeOptions,
        cancel: &AtomicBool,
    ) -> Result<Transcript, GeminiError> {
        let source = AudioSource::Inline { mime: mime.to_owned(), data };
        let body = build_body(&source, options);
        self.generate(&body, self.config.request_timeout, cancel)
    }

    /// Transcribes a file: inline when small, through the Files API when
    /// large (the uploaded copy is deleted afterwards).
    pub fn transcribe_file(
        &self,
        path: &Path,
        mime: &str,
        options: &TranscribeOptions,
        cancel: &AtomicBool,
        progress: Progress<'_>,
    ) -> Result<Transcript, GeminiError> {
        let size = std::fs::metadata(path).map_err(|e| GeminiError::Io(e.to_string()))?.len();
        if size <= INLINE_MAX_BYTES {
            progress("Sending audio");
            let data = std::fs::read(path).map_err(|e| GeminiError::Io(e.to_string()))?;
            let timeout = self.config.request_timeout.max(Duration::from_secs(120));
            let body = build_body(&AudioSource::Inline { mime: mime.to_owned(), data }, options);
            return self.generate(&body, timeout, cancel);
        }
        progress(&format!("Uploading {} MB", size / (1024 * 1024)));
        let file = self.upload(path, mime, size, cancel)?;
        let result = (|| {
            progress("Waiting for Gemini to process the file");
            self.wait_active(&file.name, cancel)?;
            progress("Transcribing");
            let source = AudioSource::Uploaded { mime: mime.to_owned(), uri: file.uri.clone() };
            self.generate(&build_body(&source, options), self.config.long_timeout, cancel)
        })();
        self.delete_file(&file.name);
        result
    }

    fn generate(&self, body: &Value, timeout: Duration, cancel: &AtomicBool) -> Result<Transcript, GeminiError> {
        let url = format!("{}/v1beta/models/{MODEL}:generateContent", self.config.base_url);
        let payload = body.to_string();
        let text = with_retry(self.config.max_attempts, self.config.backoff, cancel, |attempt| {
            exchange("generateContent", attempt, payload.len(), || {
                self.agent
                    .post(&url)
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("x-goog-api-key", &self.key)
                    .header("content-type", "application/json")
                    .send(payload.as_bytes())
            })
        })?;
        if cancel.load(Ordering::SeqCst) {
            return Err(GeminiError::Cancelled);
        }
        let parsed = parse(&text);
        log_parsed(&parsed);
        parsed
    }

    /// Uploads `path` through a resumable session. A failed transfer is not
    /// resumed: each retry opens a new session and sends the whole file again.
    fn upload(&self, path: &Path, mime: &str, size: u64, cancel: &AtomicBool) -> Result<RemoteFile, GeminiError> {
        let body = with_retry(self.config.max_attempts, self.config.backoff, cancel, |attempt| {
            let upload_url = self.start_upload(path, mime, size)?;
            if cancel.load(Ordering::SeqCst) {
                return Err(GeminiError::Cancelled);
            }
            let mut reader = File::open(path).map_err(|e| GeminiError::Io(e.to_string()))?;
            exchange("upload.data", attempt, size as usize, || {
                self.agent
                    .post(&upload_url)
                    .config()
                    .timeout_global(Some(self.config.long_timeout))
                    .build()
                    .header("x-goog-api-key", &self.key)
                    .header("content-length", size.to_string())
                    .header("X-Goog-Upload-Offset", "0")
                    .header("X-Goog-Upload-Command", "upload, finalize")
                    .send(ureq::SendBody::from_reader(&mut reader))
            })
        })?;
        let value: Value = serde_json::from_str(&body).map_err(|e| GeminiError::Decode(e.to_string()))?;
        RemoteFile::from_json(value.get("file").unwrap_or(&value))
    }

    /// Opens a resumable upload session and returns its URL.
    fn start_upload(&self, path: &Path, mime: &str, size: u64) -> Result<String, GeminiError> {
        let start_url = format!("{}/upload/v1beta/files", self.config.base_url);
        let display = path.file_name().and_then(|n| n.to_str()).unwrap_or("audio");
        let meta = serde_json::json!({ "file": { "display_name": display } }).to_string();
        let response = self
            .agent
            .post(&start_url)
            .config()
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .header("x-goog-api-key", &self.key)
            .header("X-Goog-Upload-Protocol", "resumable")
            .header("X-Goog-Upload-Command", "start")
            .header("X-Goog-Upload-Header-Content-Length", size.to_string())
            .header("X-Goog-Upload-Header-Content-Type", mime)
            .header("content-type", "application/json")
            .send(meta.as_bytes())
            .map_err(transport_error)?;
        let url = response.headers().get("x-goog-upload-url").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let status = response.status().as_u16();
        let body = read_body(response);
        debug_log::event(
            "gemini.http",
            json!({ "endpoint": "upload.start", "status": status, "has_url": url.is_some(), "file_bytes": size }),
        );
        match (url, body) {
            (Some(url), Ok(_)) => Ok(url),
            (_, Err(e)) => Err(e),
            (None, Ok(_)) => {
                Err(GeminiError::Decode(format!("upload start returned HTTP {status} without an upload URL")))
            }
        }
    }

    fn wait_active(&self, name: &str, cancel: &AtomicBool) -> Result<(), GeminiError> {
        let url = format!("{}/v1beta/{name}", self.config.base_url);
        let deadline = Instant::now() + self.config.long_timeout;
        loop {
            let body = with_retry(self.config.max_attempts, self.config.backoff, cancel, |attempt| {
                exchange("files.get", attempt, 0, || {
                    self.agent
                        .get(&url)
                        .config()
                        .timeout_global(Some(Duration::from_secs(30)))
                        .build()
                        .header("x-goog-api-key", &self.key)
                        .call()
                })
            })?;
            let value: Value = serde_json::from_str(&body).map_err(|e| GeminiError::Decode(e.to_string()))?;
            let state = value.get("state").and_then(Value::as_str).unwrap_or("ACTIVE");
            debug_log::event("gemini.file_state", json!({ "state": state }));
            match state {
                "ACTIVE" => return Ok(()),
                "FAILED" => {
                    return Err(GeminiError::InvalidRequest("Gemini could not process the uploaded file".into()));
                }
                _ if Instant::now() > deadline => return Err(GeminiError::Timeout),
                _ => {
                    for _ in 0..40 {
                        if cancel.load(Ordering::SeqCst) {
                            return Err(GeminiError::Cancelled);
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        }
    }

    /// Best effort: uploaded audio is removed as soon as it is transcribed.
    fn delete_file(&self, name: &str) {
        let url = format!("{}/v1beta/{name}", self.config.base_url);
        let _ = exchange("files.delete", 0, 0, || {
            self.agent
                .delete(&url)
                .config()
                .timeout_global(Some(Duration::from_secs(15)))
                .build()
                .header("x-goog-api-key", &self.key)
                .call()
        });
    }
}

/// Sends one request with `send`, reads the body and logs the exchange
/// (endpoint, status, sizes, time and the error code; never headers, bodies
/// or the error's text, which comes from the response).
fn exchange(
    endpoint: &str,
    attempt: u32,
    request_bytes: usize,
    send: impl FnOnce() -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<String, GeminiError> {
    let started = Instant::now();
    let response = send().map_err(transport_error);
    let status = response.as_ref().ok().map(|r| r.status().as_u16());
    let body = response.and_then(read_body);
    debug_log::event(
        "gemini.http",
        json!({
            "endpoint": endpoint,
            "attempt": attempt,
            "status": status,
            "ms": started.elapsed().as_millis() as u64,
            "request_bytes": request_bytes,
            "response_bytes": body.as_ref().ok().map(String::len),
            "error": body.as_ref().err().map(GeminiError::code),
        }),
    );
    body
}

/// Logs what came back: sizes, tokens and finish reason, never the text.
fn log_parsed(parsed: &Result<Transcript, GeminiError>) {
    let fields = match parsed {
        Ok(t) => json!({
            "ok": true,
            "chars": t.text.chars().count(),
            "words": debug_log::word_count(&t.text),
            "segments": t.segments.len(),
            "language": t.language_code,
            "finish_reason": t.finish_reason,
            "model_version": t.model_version,
            "prompt_tokens": t.usage.prompt_tokens,
            "audio_tokens": t.usage.audio_tokens,
            "output_tokens": t.usage.output_tokens,
        }),
        Err(e) => json!({ "ok": false, "error": e.code() }),
    };
    debug_log::event("gemini.parsed", fields);
}

fn read_body(mut response: ureq::http::Response<ureq::Body>) -> Result<String, GeminiError> {
    let status = response.status().as_u16();
    let body = response.body_mut().with_config().limit(RESPONSE_LIMIT).read_to_string().map_err(transport_error)?;
    if (200..300).contains(&status) { Ok(body) } else { Err(from_http(status, &body)) }
}

/// A file stored by the Files API.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RemoteFile {
    name: String,
    uri: String,
}

impl RemoteFile {
    fn from_json(value: &Value) -> Result<RemoteFile, GeminiError> {
        let field = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        match (field("name"), field("uri")) {
            (Some(name), Some(uri)) if name.starts_with("files/") => Ok(RemoteFile { name, uri }),
            _ => Err(GeminiError::Decode("upload response has no file name and URI".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_only_retryable_errors() {
        let cancel = AtomicBool::new(false);
        let mut calls = 0;
        let result: Result<(), _> = with_retry(3, Duration::from_millis(1), &cancel, |_| {
            calls += 1;
            Err(GeminiError::Server { status: 503, message: "busy".into() })
        });
        assert!(matches!(result, Err(GeminiError::Server { .. })));
        assert_eq!(calls, 3);

        let mut calls = 0;
        let result: Result<(), _> = with_retry(3, Duration::from_millis(1), &cancel, |_| {
            calls += 1;
            Err(GeminiError::InvalidKey("no".into()))
        });
        assert!(matches!(result, Err(GeminiError::InvalidKey(_))));
        assert_eq!(calls, 1);

        let result = with_retry(3, Duration::from_millis(1), &cancel, |attempt| {
            if attempt == 0 { Err(GeminiError::Timeout) } else { Ok(attempt) }
        });
        assert_eq!(result, Ok(1));
    }

    #[test]
    fn cancel_stops_retrying() {
        let cancel = AtomicBool::new(true);
        let result: Result<(), _> = with_retry(3, Duration::from_millis(1), &cancel, |_| Ok(()));
        assert_eq!(result, Err(GeminiError::Cancelled));
    }

    #[test]
    fn empty_key_is_missing() {
        assert!(matches!(Client::new("  ", ClientConfig::default()), Err(GeminiError::MissingKey)));
        let client = Client::new("secret-value", ClientConfig::default()).unwrap();
        assert!(!format!("{client:?}").contains("secret-value"));
    }

    /// A one-thread HTTP server that answers each request with the next canned
    /// response and records each request line and body length.
    fn fake_server(
        responses: impl FnOnce(&str) -> Vec<String>,
    ) -> (String, std::thread::JoinHandle<Vec<(String, usize)>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let responses = responses(&base);
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for response in responses {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                seen.push((line.trim().to_owned(), length));
                reader.get_mut().write_all(response.as_bytes()).unwrap();
            }
            seen
        });
        (base, handle)
    }

    fn reply(status: &str, headers: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
    }

    #[test]
    fn upload_retries_a_failed_transfer_in_a_new_session() {
        let file = serde_json::json!({"file": {"name": "files/abc", "uri": "https://g/files/abc"}}).to_string();
        let (base, server) = fake_server(|base| {
            let started = reply("200 OK", &format!("x-goog-upload-url: {base}/data\r\n"), "{}");
            vec![started.clone(), reply("503 Service Unavailable", "", "{}"), started, reply("200 OK", "", &file)]
        });
        let dir = std::env::temp_dir().join(format!("gemvoice-upload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audio.wav");
        std::fs::write(&path, vec![7u8; 4096]).unwrap();
        let config = ClientConfig { base_url: base, backoff: Duration::from_millis(1), ..ClientConfig::default() };
        let client = Client::new("test-key", config).unwrap();
        let cancel = AtomicBool::new(false);
        let uploaded = client.upload(&path, "audio/wav", 4096, &cancel).unwrap();
        assert_eq!(uploaded.name, "files/abc");
        let seen = server.join().unwrap();
        let lines: Vec<&str> = seen.iter().map(|(line, _)| line.as_str()).collect();
        assert_eq!(
            lines,
            [
                "POST /upload/v1beta/files HTTP/1.1",
                "POST /data HTTP/1.1",
                "POST /upload/v1beta/files HTTP/1.1",
                "POST /data HTTP/1.1"
            ]
        );
        assert_eq!(seen[3].1, 4096, "the retry sends the whole file again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn upload_response_parsing() {
        let ok = serde_json::json!({"name": "files/abc", "uri": "https://g/v1beta/files/abc"});
        assert_eq!(RemoteFile::from_json(&ok).unwrap().name, "files/abc");
        assert!(RemoteFile::from_json(&serde_json::json!({"name": "other"})).is_err());
        assert_eq!(mime_for_extension("MP3"), Some("audio/mp3"));
        assert_eq!(mime_for_extension("txt"), None);
    }
}

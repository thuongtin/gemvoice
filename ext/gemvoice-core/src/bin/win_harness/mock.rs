//! A Gemini stand-in on 127.0.0.1 for the offline cycles. It answers
//! `generateContent` with a fixed synthetic transcript (never real speech),
//! counts the requests, and can delay or drop them to fake a slow or broken
//! network. Request bodies are read and thrown away, never stored or logged.
//! Results from it are offline results, not live API checks.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

/// The text every mocked transcription returns (synthetic, with diacritics
/// and two characters outside the BMP).
pub const TRANSCRIPT: &str = "Xin chào, đây là bài kiểm tra GemVoice trên Windows 😀𝄞.";

/// How the mock answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Answer = 0,
    /// Close the connection without an answer (a network error).
    Drop = 1,
}

#[derive(Default)]
struct State {
    mode: AtomicU8,
    delay_ms: AtomicU64,
    transcribe_requests: AtomicU32,
    keyed: AtomicU32,
}

/// A running mock; its thread lives until the process ends.
#[derive(Clone)]
pub struct Mock {
    pub base: String,
    state: Arc<State>,
}

impl Mock {
    /// Binds a free loopback port. The thread starts in [`Mock::serve`],
    /// after the caller has set the environment.
    pub fn bind() -> (Mock, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        (Mock { base: format!("http://127.0.0.1:{port}"), state: Arc::default() }, listener)
    }

    pub fn serve(&self, listener: TcpListener) {
        let state = self.state.clone();
        std::thread::Builder::new()
            .name("harness-mock".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let state = state.clone();
                    std::thread::spawn(move || connection(stream, &state));
                }
            })
            .expect("mock thread");
    }

    pub fn set(&self, mode: Mode, delay: Duration) {
        self.state.mode.store(mode as u8, Ordering::SeqCst);
        self.state.delay_ms.store(delay.as_millis() as u64, Ordering::SeqCst);
    }

    /// `generateContent` calls seen so far.
    pub fn requests(&self) -> u32 {
        self.state.transcribe_requests.load(Ordering::SeqCst)
    }

    /// How many of them carried an `x-goog-api-key` header.
    pub fn keyed(&self) -> u32 {
        self.state.keyed.load(Ordering::SeqCst)
    }
}

fn body() -> String {
    serde_json::json!({
        "candidates": [{
            "content": {"parts": [{"text": TRANSCRIPT, "audioTranscription": {"text": TRANSCRIPT, "languageCode": "vi"}}], "role": "model"},
            "finishReason": "STOP", "index": 0
        }],
        "usageMetadata": {"promptTokenCount": 50, "candidatesTokenCount": 14, "totalTokenCount": 64,
            "promptTokensDetails": [{"modality": "AUDIO", "tokenCount": 50}]},
        "modelVersion": "gemini-transcribe-1"
    })
    .to_string()
}

fn connection(stream: TcpStream, state: &State) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut writer = stream;
    loop {
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
            return;
        }
        let mut length = 0usize;
        let mut keyed = false;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(v) = lower.strip_prefix("content-length:") {
                length = v.trim().parse().unwrap_or(0);
            }
            keyed |= lower.starts_with("x-goog-api-key:");
        }
        let mut sink = vec![0u8; length];
        if reader.read_exact(&mut sink).is_err() {
            return;
        }
        drop(sink);
        let transcribe = request_line.starts_with("POST") && request_line.contains(":generateContent");
        let answer = if transcribe {
            state.transcribe_requests.fetch_add(1, Ordering::SeqCst);
            if keyed {
                state.keyed.fetch_add(1, Ordering::SeqCst);
            }
            if state.mode.load(Ordering::SeqCst) == Mode::Drop as u8 {
                return;
            }
            std::thread::sleep(Duration::from_millis(state.delay_ms.load(Ordering::SeqCst)));
            body()
        } else {
            r#"{"name":"models/gemini-transcribe-1","displayName":"mock"}"#.to_owned()
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
            answer.len(),
            answer
        );
        if writer.write_all(response.as_bytes()).is_err() {
            return;
        }
    }
}

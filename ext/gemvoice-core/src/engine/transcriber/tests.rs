//! The live worker against a loopback WebSocket server, and its fallback
//! to the batch endpoint of the same server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::Engine;
use serde_json::Value;
use tungstenite::handshake::server::{Request, Response};
use tungstenite::{Message, WebSocket};

use super::*;
use crate::engine::{CachedClient, View, lock};
use crate::gemini::live::LIVE_PATH;
use crate::gemini::{Client, ClientConfig};
use crate::live_stream::FINAL_TIMEOUT;
use crate::platform::audio::Recorder;
use crate::state_machine::Phase;

/// Plays the server's side of a session; returns the PCM it received.
type Script = Box<dyn FnOnce(&mut WebSocket<TcpStream>) -> Vec<i16> + Send>;

/// What the server saw: PCM samples in arrival order and whether the
/// batch endpoint was called.
struct Seen {
    pcm: Vec<i16>,
    batch: bool,
    payload: Option<Value>,
}

/// Serves one live session with `script`, then (when `batch` is set) one
/// batch request answered with `batch`.
fn serve(script: Script, batch: Option<&'static str>) -> (String, JoinHandle<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let check = |request: &Request, response: Response| {
            assert_eq!(request.uri().path(), LIVE_PATH);
            assert!(request.uri().query().is_none(), "no query string may carry the key");
            assert_eq!(request.headers()["x-goog-api-key"], "test-key");
            Ok(response)
        };
        let mut ws = tungstenite::accept_hdr(stream, check).unwrap();
        let pcm = script(&mut ws);
        let payload = batch.map(|text| answer_batch(&listener, text));
        Seen { pcm, batch: payload.is_some(), payload }
    });
    (base, handle)
}

fn answer_batch(listener: &TcpListener, text: &str) -> Value {
    let (stream, _) = listener.accept().unwrap();
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.contains(":generateContent"), "{line}");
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
    let mut data = vec![0; length];
    reader.read_exact(&mut data).unwrap();
    let body =
        json!({ "candidates": [{ "content": { "parts": [{ "text": text }] }, "finishReason": "STOP" }] }).to_string();
    let response = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    reader.get_mut().write_all(response.as_bytes()).unwrap();
    serde_json::from_slice(&data).unwrap()
}

fn send(ws: &mut WebSocket<TcpStream>, value: Value) {
    ws.send(Message::text(value.to_string())).unwrap();
}

/// Reads the setup, confirms it, then collects audio until the end frame.
fn accept_audio(ws: &mut WebSocket<TcpStream>) -> Vec<i16> {
    let mut received = Vec::new();
    let setup: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(setup["setup"]["model"], "models/gemini-transcribe-live-1");
    send(ws, json!({ "setupComplete": {} }));
    loop {
        let frame: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
        let input = &frame["realtimeInput"];
        if input["audioStreamEnd"] == true {
            return received;
        }
        let data = input["audio"]["data"].as_str().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
        received.extend(bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)));
        if received.len() == 1600 {
            send(ws, json!({ "serverContent": { "interimInputTranscription": { "text": "Xin" } } }));
        }
    }
}

/// Keeps the socket open until the client goes away.
fn linger(ws: &mut WebSocket<TcpStream>) -> Vec<i16> {
    while ws.read().is_ok() {}
    Vec::new()
}

struct Run {
    shared: Arc<Shared>,
    cancel: Arc<AtomicBool>,
    input: Sender<LiveInput>,
    worker: JoinHandle<Result<Outcome, GeminiError>>,
}

const SESSION: u64 = 7;

fn start(base: String, final_timeout: Duration) -> Run {
    start_with_context(base, final_timeout, Context::default())
}

fn start_with_context(base: String, final_timeout: Duration, context: Context) -> Run {
    let (recorder, _audio) = Recorder::deferred();
    let shared = crate::engine::test_shared(&recorder);
    let client = Client::new("test-key", ClientConfig { base_url: base, ..ClientConfig::default() }).unwrap();
    *lock(&shared.client) =
        Some(CachedClient { client: Arc::new(client), secret: "test-key".into(), checked: Instant::now() });
    shared.update_view(|v: &mut View| {
        v.live = true;
        v.session = SESSION;
        v.phase = Phase::Recording;
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let (input, rx) = mpsc::channel();
    let mut worker = Worker::new(SESSION, shared.clone(), cancel.clone(), rx);
    if context.app.is_some() {
        let mut data = lock(&shared.data);
        data.settings.smart_rules = vec![crate::app_context::Rule { target: "category:code".into(), enabled: true }];
        data.vocabulary.add("GemVoice", crate::vocab::VocabSource::Manual, 0).unwrap();
    }
    worker.pending = Some(observation::Pending::ready(context));
    worker.stream.final_timeout = final_timeout;
    let worker = std::thread::spawn(move || worker.run());
    Run { shared, cancel, input, worker }
}

/// 2.5 s of a quiet ramp, sent as PCM in uneven pieces, then released.
fn speak(run: &Run) -> Vec<i16> {
    speak_with_context(run, None)
}

fn speak_with_context(run: &Run, context: Option<Context>) -> Vec<i16> {
    let pcm: Vec<i16> = (0..40_000).map(|i| (i % 2000) as i16).collect();
    for piece in pcm.chunks(1234) {
        run.input.send(Input::Pcm(piece.to_vec())).unwrap();
    }
    let mono = pcm.iter().map(|&s| f32::from(s) / 32768.0).collect();
    let recording = Recording { mono, sample_rate: 16_000, channels: 1, device: "Fixture".into(), dropped_chunks: 0 };
    run.input
        .send(Input::End(Box::new(Released { recording, context: context.map(observation::Pending::ready) })))
        .unwrap();
    pcm
}

#[test]
fn streams_pcm_in_order_and_returns_the_final() {
    let script: Script = Box::new(|ws| {
        let pcm = accept_audio(ws);
        send(ws, json!({ "serverContent": { "inputTranscription": { "text": "Xin chào." } } }));
        send(ws, json!({ "voiceActivity": { "type": "ACTIVITY_END" } }));
        linger(ws);
        pcm
    });
    let (base, server) = serve(script, None);
    let run = start(base, FINAL_TIMEOUT);
    let sent = speak(&run);
    let outcome = run.worker.join().unwrap().unwrap();
    let seen = server.join().unwrap();
    assert_eq!(seen.pcm, sent, "every sample, in capture order");
    assert!(!seen.batch);
    assert_eq!(outcome.text, "Xin chào.");
    assert_eq!(outcome.transport, Transport::Live);
    assert_eq!(outcome.model, LIVE_MODEL);
    assert_eq!(outcome.duration_ms, 2500);
    // No usage from the server: 2.5 s at 25 tokens/s, 9 chars at 4 per token.
    assert_eq!((outcome.audio_tokens, outcome.output_tokens), (63, 3));
    assert!((outcome.cost_usd - (63.0 * 2.5 + 3.0 * 15.0) / 1e6).abs() < 1e-12);
    let live = lock(&run.shared.view).live_text.clone();
    assert_eq!(live, LiveText { text: "Xin chào.".into(), committed_chars: 9 });
}

fn falls_back(script: Script, final_timeout: Duration) {
    let (base, server) = serve(script, Some("from batch"));
    let run = start(base, final_timeout);
    speak(&run);
    let outcome = run.worker.join().unwrap().unwrap();
    assert!(server.join().unwrap().batch);
    assert_eq!(outcome.text, "from batch");
    assert_eq!(outcome.transport, Transport::Batch);
}

#[test]
fn live_has_no_field_terms_and_accepted_batch_fallback_sends_only_hints() {
    let (sent, received) = mpsc::channel();
    let (base, server) = serve(
        Box::new(move |ws| {
            let setup: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            sent.send(setup).unwrap();
            send(ws, json!({"error":{"code":500,"message":"fixture"}}));
            linger(ws)
        }),
        Some("This is the sentence I have already dictated."),
    );
    let raw = "This is the sentence about runner.rs and Mac Studio.";
    let run = start_with_context(base, FINAL_TIMEOUT, Context { app: Some("code.exe".into()), field: None });
    let frame = received.recv_timeout(Duration::from_secs(5)).unwrap();
    speak_with_context(&run, Some(Context { app: Some("code.exe".into()), field: Some(raw.into()) }));
    let result = run.worker.join().unwrap().unwrap();
    assert_eq!(result.transport, Transport::Batch);
    let batch = server.join().unwrap().payload.unwrap();
    let live = &frame["setup"];
    assert_eq!(live["inputAudioTranscription"]["mode"], "SMART");
    assert_eq!(batch["generationConfig"]["audioTranscriptionConfig"]["mode"], "SMART");
    assert_eq!(result.text, "This is the sentence I have already dictated.");
    assert_eq!(
        batch["generationConfig"]["audioTranscriptionConfig"]["customVocabulary"],
        json!(["GemVoice", "Mac Studio", "runner.rs"])
    );
    assert_eq!(live["inputAudioTranscription"]["customVocabulary"], json!(["GemVoice"]));
    for payload in [frame, batch] {
        let wire = payload.to_string();
        assert!(!wire.contains("systemInstruction"));
        assert!(!wire.contains(raw));
        assert!(!wire.contains("code.exe"));
    }
}

#[test]
fn a_server_error_falls_back_to_batch() {
    falls_back(
        Box::new(|ws| {
            let _ = accept_audio(ws);
            send(ws, json!({ "error": { "code": 500, "message": "internal" } }));
            linger(ws)
        }),
        FINAL_TIMEOUT,
    );
}

#[test]
fn a_dropped_connection_falls_back_to_batch() {
    falls_back(
        Box::new(|ws| {
            let _ = accept_audio(ws);
            ws.close(None).unwrap();
            linger(ws)
        }),
        FINAL_TIMEOUT,
    );
}

#[test]
fn an_empty_final_falls_back_to_batch() {
    falls_back(
        Box::new(|ws| {
            let _ = accept_audio(ws);
            send(ws, json!({ "serverContent": { "inputTranscription": { "text": "" } } }));
            linger(ws)
        }),
        FINAL_TIMEOUT,
    );
}

#[test]
fn a_missing_final_falls_back_after_the_timeout() {
    falls_back(
        Box::new(|ws| {
            let _ = accept_audio(ws);
            send(ws, json!({ "voiceActivity": { "type": "ACTIVITY_START" } }));
            linger(ws)
        }),
        Duration::from_millis(300),
    );
}

#[test]
fn cancel_closes_the_socket_without_a_result_or_batch() {
    let (tx, rx) = mpsc::channel();
    let script: Script = Box::new(move |ws| {
        let _ = ws.read();
        send(ws, json!({ "setupComplete": {} }));
        tx.send(()).unwrap();
        linger(ws)
    });
    let (base, server) = serve(script, None);
    let run = start(base, FINAL_TIMEOUT);
    rx.recv().unwrap();
    run.cancel.store(true, Ordering::Release);
    assert!(matches!(run.worker.join().unwrap(), Err(GeminiError::Cancelled)));
    assert!(!server.join().unwrap().batch);
}

#[test]
fn silence_sends_neither_field_text_nor_audio() {
    let (tx, rx) = mpsc::channel();
    let script: Script = Box::new(move |ws| {
        let clean = |message: &Message| {
            for marker in [b"field_text".as_slice(), b"private-fixture-phrase"] {
                assert!(!message.clone().into_data().windows(marker.len()).any(|bytes| bytes == marker));
            }
        };
        let setup = ws.read().unwrap();
        clean(&setup);
        let frame: Value = serde_json::from_str(setup.to_text().unwrap()).unwrap();
        assert_eq!(
            frame,
            json!({
                "setup": {
                    "model": format!("models/{LIVE_MODEL}"),
                    "inputAudioTranscription": {"mode": "SMART", "customVocabulary": ["GemVoice"]}
                }
            })
        );
        send(ws, json!({ "setupComplete": {} }));
        tx.send(()).unwrap();
        let mut frames = Vec::new();
        while let Ok(message) = ws.read() {
            clean(&message);
            if let Ok(text) = message.to_text() {
                frames.extend(text.contains("realtimeInput").then_some(0));
            }
        }
        frames
    });
    let (base, server) = serve(script, None);
    let run = start_with_context(
        base,
        FINAL_TIMEOUT,
        Context { app: Some("code.exe".into()), field: Some("private-fixture-phrase".into()) },
    );
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    // Two seconds of a microphone in a quiet room, then the gate rejects it.
    for piece in vec![3i16; 32_000].chunks(1600) {
        run.input.send(Input::Pcm(piece.to_vec())).unwrap();
    }
    std::thread::sleep(Duration::from_millis(300));
    run.cancel.store(true, Ordering::Release);
    assert!(matches!(run.worker.join().unwrap(), Err(GeminiError::Cancelled)));
    assert!(server.join().unwrap().pcm.is_empty(), "no audio frame reached the server");
}

#[test]
fn a_dropped_dictation_ends_the_worker() {
    let script: Script = Box::new(|ws| {
        let _ = ws.read();
        send(ws, json!({ "setupComplete": {} }));
        linger(ws)
    });
    let (base, server) = serve(script, None);
    let run = start(base, FINAL_TIMEOUT);
    drop(run.input);
    assert!(matches!(run.worker.join().unwrap(), Err(GeminiError::Cancelled)));
    assert!(!server.join().unwrap().batch);
}

#[test]
fn reported_usage_wins_over_the_estimate() {
    let reported = Usage { prompt_tokens: 10, audio_tokens: 8, output_tokens: 2 };
    assert_eq!(live_usage(reported, 60_000, "text"), reported);
    let estimate = live_usage(Usage::default(), 1_000, "abcde");
    assert_eq!(estimate, Usage { prompt_tokens: 25, audio_tokens: 0, output_tokens: 2 });
}

#[test]
fn local_diagnostics_keep_the_pinned_mode_even_on_failure_without_text() {
    let result = Err(GeminiError::Offline("private".into()));
    for transport in [Transport::Live, Transport::Batch] {
        let fields = result_fields(42, &result, Some(transport));
        assert_eq!(fields["engine"], "tinyasr");
        assert_eq!(fields["transport"], json!(transport));
        assert!(!fields.to_string().contains("private"));
    }
    assert_eq!(result_fields(42, &Err(GeminiError::Cancelled), None)["engine"], "gemini");
}

//! Run in a separate process: the debug logger is process-wide.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;

use gemvoice_core::debug_log;
use gemvoice_core::gemini::{Client, ClientConfig, TranscribeOptions};
use gemvoice_core::history::{History, HistoryEntry};
use gemvoice_core::storage::Store;
use serde_json::Value;

#[test]
fn http_diagnostics_keep_timing_and_codes_without_response_content() {
    let root = tempfile::tempdir().unwrap();
    let logs = root.path().join("logs");
    debug_log::init(&logs, true);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let bad_request = serde_json::json!({
            "error": {"status": "INVALID_ARGUMENT", "message": "Echo: private-person@example.test, PrivateFixtureTerm, resource/51a9"}
        })
        .to_string();
        let transcript = r#"{"candidates":[{"content":{"parts":[{"text":"private-body"}]},"finishReason":"STOP"}]}"#;
        for (status, body) in [("200 OK", transcript), ("400 Bad Request", bad_request.as_str())] {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut size = 0;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = n.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; size]).unwrap();
            write!(
                reader.get_mut(),
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\nX-Test: private-header\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let client = Client::new("private-fixture", ClientConfig { base_url, ..Default::default() }).unwrap();
    let transcript =
        client.transcribe_inline("audio/wav", &[1, 2], &TranscribeOptions::default(), &AtomicBool::new(false)).unwrap();
    let rejected =
        client.transcribe_inline("audio/wav", &[1, 2], &TranscribeOptions::default(), &AtomicBool::new(false));
    assert_eq!(rejected.unwrap_err().code(), "invalid_request");
    server.join().unwrap();
    let store = Store::new(root.path());
    let mut history = History::default();
    history.push(HistoryEntry { transcript: transcript.text, ..Default::default() }, 1);
    store.save_history(&history).unwrap();
    debug_log::set_enabled(false);
    let records: Vec<Value> = std::fs::read_dir(logs)
        .unwrap()
        .flat_map(|file| {
            let data = std::fs::read_to_string(file.unwrap().path()).unwrap();
            for marker in ["private-", "Echo:", "PrivateFixtureTerm", "resource/51a9"] {
                assert!(!data.contains(marker), "persisted response marker {marker}");
            }
            data.lines().map(|line| serde_json::from_str::<Value>(line).unwrap()).collect::<Vec<_>>()
        })
        .collect();
    let event = |name: &str| records.iter().find(|r| r["event"] == name).unwrap();
    let http = event("gemini.http");
    // Only the event envelope, fixed endpoint code, counts, status/error
    // codes, sizes and timings belong here.
    let allowed = [
        "ts",
        "event",
        "endpoint",
        "attempt",
        "status",
        "error",
        "request_bytes",
        "response_bytes",
        "ms",
        "headers_us",
        "body_us",
    ];
    assert!(http.as_object().unwrap().keys().all(|key| allowed.contains(&key.as_str())));
    let failure = records.iter().find(|r| r["event"] == "gemini.http" && r["status"] == 400).unwrap();
    assert!(failure.as_object().unwrap().keys().all(|key| allowed.contains(&key.as_str())));
    assert_eq!(failure["status"], 400);
    assert_eq!(failure["error"], "invalid_request");
    assert!(failure.get("error_detail").is_none());
    let total = http["ms"].as_u64().unwrap() * 1000;
    let sum = http["headers_us"].as_u64().unwrap() + http["body_us"].as_u64().unwrap();
    // Each interval rounds down separately to whole microseconds.
    assert!(sum + 1 >= total && sum < total + 1000);
    let saved = event("history.save");
    let allowed = ["ts", "event", "ok", "bytes", "encode_us", "write_sync_us"];
    assert!(saved.as_object().unwrap().keys().all(|key| allowed.contains(&key.as_str())));
    assert_eq!(saved["ok"], true);
    assert!(saved["encode_us"].is_u64() && saved["write_sync_us"].is_u64());
}

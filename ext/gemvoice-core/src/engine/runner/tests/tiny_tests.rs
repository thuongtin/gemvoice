use super::*;

#[test]
fn no_gemini_preflight_socket_or_batch_even_after_changing_engine_during_capture() {
    for (mode, code) in [(DictationMode::Batch, "vi"), (DictationMode::Live, "vi"), (DictationMode::Live, "")] {
        let mut f = Fixture::new();
        let dir = tempfile::tempdir().unwrap();
        Arc::get_mut(&mut f.runner.shared).unwrap().tiny = crate::tiny::Tiny::new(dir.path());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let config = crate::gemini::ClientConfig {
            base_url: format!("http://{}", listener.local_addr().unwrap()),
            max_attempts: 1,
            request_timeout: Duration::from_millis(100),
            ..Default::default()
        };
        let client = Arc::new(crate::gemini::Client::new("test", config).unwrap());
        *lock(&f.runner.shared.client) =
            Some(crate::engine::CachedClient { client, secret: "test".into(), checked: Instant::now() });
        lock(&f.runner.shared.data).settings =
            Settings { tiny_asr: true, tiny_language: code.into(), dictation_mode: mode, ..Default::default() };
        let request = f.press();
        assert!(f.runner.live.is_none());
        assert_eq!(request.live.is_some(), mode == DictationMode::Live && !code.is_empty());
        assert!((request.preflight)());
        let mut prefs = Preferences::from(&f.runner.shared.settings());
        prefs.tiny_asr = false;
        assert!(f.save(Edit::Preferences(prefs)).unwrap_err().contains("changing engines"));
        // Even a forced change outside the settings writer cannot reroute this session.
        lock(&f.runner.shared.data).settings.tiny_asr = false;
        f.runner.preview = None;
        f.runner
            .spawn_transcription(Recording { sample_rate: 16000, mono: vec![0.1; 16000], ..Default::default() }, false);
        let Command::Transcribed { result, .. } = f.commands.recv_timeout(Duration::from_secs(3)).unwrap() else {
            panic!("unexpected command")
        };
        assert!(matches!(*result, Err(GeminiError::Offline(_))));
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        let recovered = std::fs::read(f.runner.shared.tiny.recovery_path()).unwrap();
        assert_eq!(crate::wav::decode_wav(&recovered).unwrap().1.len(), 16000);
    }
}

#[test]
fn cancellation_never_keeps_audio_and_dropped_chunks_fail_loudly() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new();
    Arc::get_mut(&mut f.runner.shared).unwrap().tiny = crate::tiny::Tiny::new(dir.path());
    let shared = &f.runner.shared;
    let recording = Recording { sample_rate: 16000, mono: vec![0.3; 8000], dropped_chunks: 1, ..Default::default() };
    let run = |cancel| crate::engine::offline::transcribe(shared, "vi", &recording, &AtomicBool::new(cancel), false);
    assert!(matches!(run(true), Err(GeminiError::Cancelled)));
    assert!(!shared.tiny.recovery_path().exists());
    assert!(run(false).unwrap_err().to_string().contains("lost"));
    assert!(shared.tiny.recovery_path().is_file());
}

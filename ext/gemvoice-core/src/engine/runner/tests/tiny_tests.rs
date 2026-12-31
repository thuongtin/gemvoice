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
        assert_eq!(request.live.is_some(), mode == DictationMode::Live);

        let route = f.runner.local.as_ref().unwrap();
        assert_eq!(route.language, code);
        assert_eq!(route.transport == crate::history::Transport::Live, mode == DictationMode::Live);
        assert!((request.preflight)());
        let mut prefs = Preferences::from(&f.runner.shared.settings());
        prefs.tiny_asr = false;
        assert!(f.save(Edit::Preferences(prefs)).unwrap_err().contains("changing engines"));
        // Even a forced change outside the settings writer cannot reroute this session.
        lock(&f.runner.shared.data).settings.tiny_asr = false;
        f.runner.preview = None;
        f.runner.spawn_transcription(Recording { sample_rate: 16000, mono: vec![0.1; 16000], ..Default::default() });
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
    let route = crate::engine::offline::Route::new(&Settings::default());
    let run = |cancel| crate::engine::offline::transcribe(shared, &route, &recording, &AtomicBool::new(cancel));
    assert!(matches!(run(true), Err(GeminiError::Cancelled)));
    assert!(!shared.tiny.recovery_path().exists());
    assert!(run(false).unwrap_err().to_string().contains("lost"));
    assert!(shared.tiny.recovery_path().is_file());
}

#[test]
fn tiny_auto_and_explicit_live_open_the_hud_before_any_model_or_samples() {
    for (mode, language) in [(DictationMode::Live, ""), (DictationMode::Live, "vi"), (DictationMode::Batch, "")] {
        let mut f = Fixture::new();
        let dir = tempfile::tempdir().unwrap();
        Arc::get_mut(&mut f.runner.shared).unwrap().tiny = crate::tiny::Tiny::new(dir.path());
        lock(&f.runner.shared.data).settings = Settings {
            tiny_asr: true,
            tiny_language: language.into(),
            dictation_mode: mode,
            ducking: false,
            ..Default::default()
        };
        f.runner.start(Instant::now());
        let open = (f.audio)().unwrap();
        assert_eq!(open.live.is_some(), mode == DictationMode::Live);
        assert_eq!(f.view().live, mode == DictationMode::Live);
        assert!(f.view().recording_started.is_none());
        f.deliver(open, true);
        let before = f.view();
        f.runner.shared.set_live_text(before.session, LiveText { text: "sample".into(), committed_chars: 0 });
        assert_eq!(f.view().words_revision > before.words_revision, mode == DictationMode::Live);
        assert_eq!(f.view().live_text.text, if mode == DictationMode::Live { "sample" } else { "" });
    }
}

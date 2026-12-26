use super::*;
use proptest::prelude::*;

#[test]
fn ready_requires_a_nonempty_callback_and_short_peaks_survive_quiet_chunks() {
    let levels = Arc::new(Levels::new());
    let (tx, _rx) = mpsc::sync_channel(4);
    let (_return, spare) = mpsc::sync_channel(4);
    let mut feeder = Feeder::new(tx, spare, &levels);
    feeder.feed::<f32>(&[]);
    assert!(!levels.first_sample_seen());
    feeder.feed(&[0.25f32]);
    feeder.feed(&[0.0f32; 100]);
    assert!(levels.first_sample_seen());
    assert_eq!(levels.peak_dbfs(), FLOOR_DBFS);
    assert!((levels.take_window_peak() - peak_dbfs(&[0.25])).abs() < 0.001);
    assert_eq!(levels.take_window_peak(), FLOOR_DBFS);
    levels.stream_error(cpal::ErrorKind::DeviceNotAvailable);
    assert!(!levels.first_sample_seen());
    levels.reset();
    assert!(!levels.first_sample_seen());
}

#[test]
fn stalled_capture_fails_once_and_a_new_open_starts_clean() {
    let levels = Levels::new();
    assert!(!levels.check_stall(STALL_TIMEOUT - Duration::from_millis(1)));
    assert!(!levels.failed());
    assert!(levels.check_stall(STALL_TIMEOUT));
    assert!(levels.failed());
    assert!(!levels.check_stall(STALL_TIMEOUT * 2));
    levels.reset();
    assert!(!levels.failed());
}

#[test]
fn an_overrun_is_counted_and_only_a_lost_stream_fails() {
    let levels = Levels::new();
    // Remote Audio over RDP: an overrun right after the start, then more.
    assert_eq!(levels.stream_error(cpal::ErrorKind::Xrun), Some("audio.stream_glitch"));
    assert_eq!(levels.stream_error(cpal::ErrorKind::Xrun), None, "logged once per stream");
    assert_eq!(levels.stream_error(cpal::ErrorKind::DeviceChanged), None);
    assert_eq!(levels.stream_error(cpal::ErrorKind::RealtimeDenied), None);
    assert!(!levels.failed(), "the recording goes on");
    assert_eq!(levels.glitches(), 4);
    // An invalidated device (AUDCLNT_E_DEVICE_INVALIDATED) is a lost microphone.
    assert_eq!(levels.stream_error(cpal::ErrorKind::DeviceNotAvailable), Some("audio.stream_error"));
    assert!(levels.failed());
    assert_eq!(levels.stream_error(cpal::ErrorKind::StreamInvalidated), None, "logged once");
    levels.reset();
    assert_eq!((levels.failed(), levels.glitches()), (false, 0), "a new stream starts clean");
}

#[test]
fn every_error_that_ends_a_stream_loses_the_microphone() {
    use cpal::ErrorKind::*;
    for kind in [Xrun, DeviceChanged, RealtimeDenied] {
        assert_eq!(stream_fault(kind), StreamFault::Glitch, "{kind:?}");
    }
    for kind in [
        DeviceNotAvailable,
        StreamInvalidated,
        HostUnavailable,
        DeviceBusy,
        PermissionDenied,
        ResourceExhausted,
        BackendError,
        Other,
    ] {
        assert_eq!(stream_fault(kind), StreamFault::Lost, "{kind:?}");
    }
}

#[test]
fn capture_asks_for_room_on_windows_and_the_default_elsewhere() {
    let buffer = capture_buffer(44_100);
    if cfg!(windows) {
        assert_eq!(buffer, cpal::BufferSize::Fixed(8_820), "200 ms, never a small fixed size");
    } else {
        assert_eq!(buffer, cpal::BufferSize::Default);
    }
}

#[cfg(windows)]
#[test]
fn only_exact_zeros_are_digital_silence() {
    assert!(digital_silence(&[0.0; 480]));
    assert!(digital_silence(&[0.0, -0.0]), "negative zero is zero");
    assert!(!digital_silence(&[0.0, 1e-9, 0.0]), "a quiet room is not");
    assert!(!digital_silence(&[]), "no samples is no verdict");
}

#[test]
fn release_deadline_can_be_parameterized_and_cancel_drops_it() {
    let (recorder, pop) = Recorder::deferred();
    let at = Instant::now();
    recorder.release(at);
    assert_eq!(recorder.release_at.get(), Some(at + RELEASE_TAIL));
    recorder.discard();
    assert!(pop().is_none());
    assert!(!recorder.release_due());
    recorder.schedule_release(at, Duration::ZERO);
    assert!(recorder.release_due());
}

#[test]
fn a_recycled_chunk_keeps_its_allocation() {
    let mut chunk = Vec::new();
    fill_chunk(&mut chunk, &[0i16; 480]);
    let capacity = chunk.capacity();
    let pointer = chunk.as_ptr();
    chunk.clear();
    fill_chunk(&mut chunk, &[1i16; 480]);
    assert_eq!(chunk.capacity(), capacity);
    assert_eq!(chunk.as_ptr(), pointer);
}

/// Records `clip` for `secs` through the real owner thread, with the
/// stream errors scheduled; what the stop hands back and the levels.
#[cfg(feature = "test-hooks")]
fn record_injected(errors: Vec<(usize, cpal::ErrorKind)>, secs: f32) -> (Option<Recording>, u64) {
    let rate = 16_000u32;
    let clip: Vec<f32> = (0..(rate as f32 * secs) as usize).map(|n| ((n % 40) as f32 / 40.0) - 0.5).collect();
    inject(Some((clip, rate)));
    inject_errors(errors);
    let recorder = open_injected();
    std::thread::sleep(Duration::from_secs_f32(secs + 0.1));
    let glitches = recorder.levels().glitches();
    let failed = recorder.levels().failed();
    let recording = recorder.stop();
    assert_eq!(recording.is_none(), failed);
    (recording, glitches)
}

#[cfg(feature = "test-hooks")]
fn open_injected() -> Recorder {
    let recorder = Recorder::new();
    let (opened, wait) = mpsc::channel();
    recorder.open(Open {
        device: None,
        collect: true,
        requested: Instant::now(),
        cancelled: Arc::new(AtomicBool::new(false)),
        monitor_lost: None,
        preflight: Box::new(|| true),
        live: None,
        remote: None,
        reply: Box::new(move |r| {
            let _ = opened.send(r.is_ok());
        }),
    });
    assert_eq!(wait.recv_timeout(Duration::from_secs(5)), Ok(true));
    recorder
}

#[cfg(feature = "test-hooks")]
#[test]
fn a_recording_with_overruns_keeps_its_audio_and_a_lost_device_does_not() {
    // As Remote Audio over RDP did: an overrun about 150 ms in, then two more.
    let errors = vec![(15, cpal::ErrorKind::Xrun), (30, cpal::ErrorKind::Xrun), (40, cpal::ErrorKind::Xrun)];
    let (recording, glitches) = record_injected(errors, 0.6);
    let recording = recording.expect("an overrun does not end the recording");
    assert!(recording.mono.len() >= 16_000 / 2, "kept {} samples", recording.mono.len());
    assert_eq!(glitches, 3);
    // With repeated invalidation, release while no stream works hands nothing on.
    let (recording, _) = record_injected(vec![(15, cpal::ErrorKind::DeviceNotAvailable)], 0.4);
    assert!(recording.is_none(), "a lost microphone hands nothing on");
    inject(Some((vec![0.125; 16_000], 16_000)));
    inject_errors(vec![(30, cpal::ErrorKind::DeviceNotAvailable)]);
    let recorder = open_injected();
    inject(Some((vec![0.75; 16_000], 16_000)));
    inject_errors(Vec::new());
    let timeout = Instant::now() + Duration::from_secs(5);
    while recorder.levels().peak_dbfs() < -4.0 {
        assert!(Instant::now() < timeout, "the replacement stream never delivered samples");
        std::thread::sleep(Duration::from_millis(10));
    }
    let recovered = recorder.stop().expect("the live replacement is usable");
    assert!(recovered.mono.contains(&0.125) && recovered.mono.contains(&0.75));
    inject(None);
}

proptest! {
    #[test]
    fn partial_final_chunk_never_exceeds_the_recording_limit(
        cap in 0usize..4096, step in 1usize..1024,
    ) {
        let input: Vec<_> = (0..cap+step).map(|n| n as f32).collect();
        let mut buffer = Vec::new();
        for chunk in input.chunks(step) {
            append_capped(&mut buffer, chunk, cap);
        }
        prop_assert_eq!(buffer, &input[..cap]);
    }

    #[test]
    fn fill_chunk_matches_a_plain_conversion(data in proptest::collection::vec(any::<i16>(), 0..2048), stale in proptest::collection::vec(any::<f32>(), 0..64)) {
        let mut chunk = stale;
        fill_chunk(&mut chunk, &data);
        let expected: Vec<f32> = data.iter().map(|s| f32::from_sample(*s)).collect();
        prop_assert_eq!(chunk, expected);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn first_burst_uses_primed_storage_and_keeps_the_onset() {
    let levels = Arc::new(Levels::new());
    let (tx, rx) = mpsc::sync_channel(QUEUE_CHUNKS);
    let (recycle, spare) = mpsc::sync_channel(QUEUE_CHUNKS);
    prime_recycle(&recycle, 48_000, 2, 128);
    let primed: Vec<_> = spare.try_iter().collect();
    assert_eq!(primed.len(), 11);
    let pointers: Vec<_> = primed.iter().map(Vec::as_ptr).collect();
    for buffer in primed {
        recycle.try_send(buffer).unwrap();
    }
    let mut feeder = Feeder::new(tx, spare, &levels);
    for i in 0..12 {
        feeder.feed(&[i as f32 / 16.0 + 0.125; 256]);
    }
    for i in 0..12 {
        let chunk = rx.try_recv().unwrap();
        if let Some(pointer) = pointers.get(i) {
            assert_eq!(*pointer, chunk.samples.as_ptr());
        }
        assert_eq!(chunk.samples, [i as f32 / 16.0 + 0.125; 256]);
        assert_eq!(chunk.first.is_some(), i == 0);
    }
    assert_eq!(levels.dropped.load(Ordering::Relaxed), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn priming_is_bounded_and_an_unexpected_callback_size_still_works() {
    let (recycle, spare) = mpsc::sync_channel(QUEUE_CHUNKS);
    prime_recycle(&recycle, 48_000, 1, 0);
    prime_recycle(&recycle, 48_000, u16::MAX, u32::MAX);
    assert!(spare.try_recv().is_err());
    prime_recycle(&recycle, u32::MAX, 1, 1);
    assert_eq!(spare.try_iter().count(), 32);
    prime_recycle(&recycle, 192_000, 32, 1024);
    assert_eq!(spare.try_iter().count(), 2);
    prime_recycle(&recycle, 48_000, 1, 128);
    let (tx, rx) = mpsc::sync_channel(1);
    let mut feeder = Feeder::new(tx, spare, &Arc::new(Levels::new()));
    feeder.feed(&[0.5f32; 512]);
    assert_eq!(rx.try_recv().unwrap().samples, [0.5; 512]);
}

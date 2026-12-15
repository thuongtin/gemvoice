//! Microphone capture with cpal (CoreAudio).
//!
//! One dedicated thread owns the cpal stream: it is created, played and
//! dropped there, and no lock is held while doing so, which keeps CoreAudio
//! teardown from deadlocking against the callback. The realtime callback
//! never blocks: it converts samples, stores the level in atomics and hands
//! the chunk over with `try_send` (a full queue drops the chunk and counts
//! it). Multi-channel devices such as the reSpeaker XVF3800 or Blue Yeti X
//! are recorded interleaved and downmixed after recording.
//!
//! The same code runs on WASAPI on Windows. With the `test-hooks` feature a
//! WAV can stand in for the device ([`inject`]): it is fed in real time
//! through the very callback path a device uses, so tests never record the
//! room. [`open_streams`] counts live streams of either kind.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use serde::Serialize;
use serde_json::json;

use crate::debug_log;

use crate::live_pcm::{LiveSink, LiveTap};
use crate::wav::{FLOOR_DBFS, downmix_owned, peak_dbfs, rms_dbfs};

/// Chunks queued between the callback and the owner thread.
const QUEUE_CHUNKS: usize = 2048;
/// Seconds of audio reserved up front so a typical dictation never regrows.
const PREALLOCATED_SECS: usize = 20;
/// A lost USB device can stop calling back without reporting an error.
const STALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Hard cap of one recording (keeps a dictation under the inline limit).
pub const MAX_RECORDING_SECS: u64 = 420;

/// Streams (device or injected) that exist right now.
static OPEN_STREAMS: AtomicUsize = AtomicUsize::new(0);

/// How many input streams are open now: 0 whenever nothing records or
/// monitors, which is how a stuck microphone shows.
pub fn open_streams() -> usize {
    OPEN_STREAMS.load(Ordering::SeqCst)
}

/// Counts one live stream from creation to drop.
struct Gauge;

impl Gauge {
    fn new() -> Gauge {
        OPEN_STREAMS.fetch_add(1, Ordering::SeqCst);
        Gauge
    }
}

impl Drop for Gauge {
    fn drop(&mut self) {
        OPEN_STREAMS.fetch_sub(1, Ordering::SeqCst);
    }
}

enum Source {
    Device(cpal::Stream),
    #[cfg(feature = "test-hooks")]
    Injected(injected::Player),
}

/// An open input stream. The source is dropped before the gauge.
struct Stream {
    source: Source,
    _gauge: Gauge,
}

impl Stream {
    fn new(source: Source) -> Stream {
        Stream { source, _gauge: Gauge::new() }
    }

    fn play(&self) -> Result<(), String> {
        match &self.source {
            Source::Device(stream) => stream.play().map_err(|e| format!("could not start the microphone: {e}")),
            #[cfg(feature = "test-hooks")]
            Source::Injected(player) => {
                player.play();
                Ok(())
            }
        }
    }

    fn pause(&self) {
        match &self.source {
            Source::Device(stream) => {
                let _ = stream.pause();
            }
            #[cfg(feature = "test-hooks")]
            Source::Injected(player) => player.pause(),
        }
    }
}

/// An input device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MicInfo {
    /// Stable cpal device id, stored in settings.
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// Lists input devices, default first.
pub fn list_inputs() -> Vec<MicInfo> {
    let host = cpal::default_host();
    let default_id = host.default_input_device().and_then(|d| d.id().ok()).map(|id| id.to_string());
    let mut out: Vec<MicInfo> = host
        .input_devices()
        .map(|devices| {
            devices
                .filter_map(|d| {
                    let id = d.id().ok()?.to_string();
                    let name = d.description().map(|desc| desc.name().to_owned()).unwrap_or_else(|_| d.to_string());
                    Some(MicInfo { is_default: Some(&id) == default_id.as_ref(), id, name })
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|m| !m.is_default);
    out
}

/// Audio captured by one recording.
#[derive(Debug, Clone, Default)]
pub struct Recording {
    pub mono: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub device: String,
    /// Chunks dropped because the queue was full.
    pub dropped_chunks: u64,
}

/// Live level shared with the UI.
#[derive(Debug, Default)]
pub struct Levels {
    rms_bits: AtomicU32,
    peak_bits: AtomicU32,
    window_peak: AtomicU32,
    first_sample_seen: AtomicBool,
    dropped: AtomicU64,
    /// Overruns and other glitches the stream recovered from on its own.
    glitches: AtomicU64,
    failed: AtomicBool,
}

/// What one error from a running stream means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamFault {
    /// The stream goes on: a buffer overrun or underrun (WASAPI reports a
    /// data discontinuity, common on virtual endpoints such as RDP's Remote
    /// Audio), a route change cpal followed, a refused realtime priority.
    Glitch,
    /// The stream is gone: the device disappeared or was invalidated, the
    /// audio service stopped, or an error cpal cannot place.
    Lost,
}

/// Sorts a stream error: only an error that ends the stream loses the
/// microphone. Unknown kinds count as lost (fail closed).
fn stream_fault(kind: cpal::ErrorKind) -> StreamFault {
    match kind {
        cpal::ErrorKind::Xrun | cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied => StreamFault::Glitch,
        _ => StreamFault::Lost,
    }
}

/// The ring buffer a stream asks for. WASAPI's shared mode calls back every
/// device period whatever is asked; a larger buffer only gives a bursty
/// endpoint (RDP's Remote Audio) room before it overruns. Elsewhere the
/// host's default.
fn capture_buffer(sample_rate: u32) -> cpal::BufferSize {
    if cfg!(windows) { cpal::BufferSize::Fixed((sample_rate / 5).max(1)) } else { cpal::BufferSize::Default }
}

impl Levels {
    fn new() -> Levels {
        let levels = Levels::default();
        levels.reset();
        levels
    }

    fn reset(&self) {
        self.rms_bits.store(FLOOR_DBFS.to_bits(), Ordering::Relaxed);
        self.peak_bits.store(FLOOR_DBFS.to_bits(), Ordering::Relaxed);
        self.window_peak.store(0, Ordering::Relaxed);
        self.first_sample_seen.store(false, Ordering::Release);
        self.dropped.store(0, Ordering::Relaxed);
        self.glitches.store(0, Ordering::Relaxed);
        self.failed.store(false, Ordering::Relaxed);
    }

    /// Records one error of the running stream; the event to log, if any:
    /// the first glitch and the first loss of a stream are logged.
    fn stream_error(&self, kind: cpal::ErrorKind) -> Option<&'static str> {
        match stream_fault(kind) {
            StreamFault::Glitch => {
                (self.glitches.fetch_add(1, Ordering::Relaxed) == 0).then_some("audio.stream_glitch")
            }
            StreamFault::Lost => (!self.failed.swap(true, Ordering::Relaxed)).then_some("audio.stream_error"),
        }
    }

    /// Glitches the stream recovered from since it opened.
    pub fn glitches(&self) -> u64 {
        self.glitches.load(Ordering::Relaxed)
    }

    fn check_stall(&self, elapsed: Duration) -> bool {
        elapsed >= STALL_TIMEOUT && !self.failed.swap(true, Ordering::Relaxed)
    }

    /// RMS of the latest buffer in dBFS.
    pub fn rms_dbfs(&self) -> f32 {
        f32::from_bits(self.rms_bits.load(Ordering::Relaxed))
    }

    /// Peak of the latest buffer in dBFS.
    pub fn peak_dbfs(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Relaxed))
    }

    /// A real nonempty input callback has run on this stream.
    pub fn first_sample_seen(&self) -> bool {
        self.first_sample_seen.load(Ordering::Acquire) && !self.failed()
    }

    fn sample(&self, samples: &[f32], first: bool) {
        let peak = peak_dbfs(samples);
        self.rms_bits.store(rms_dbfs(samples).to_bits(), Ordering::Relaxed);
        self.peak_bits.store(peak.to_bits(), Ordering::Relaxed);
        // Nonnegative float bit order matches numeric order. The UI consumes
        // the maximum since its last tick; a quiet callback cannot erase it.
        self.window_peak.fetch_max((peak - FLOOR_DBFS).to_bits(), Ordering::Relaxed);
        if first {
            self.first_sample_seen.store(true, Ordering::Release);
        }
    }

    pub(crate) fn take_window_peak(&self) -> f32 {
        FLOOR_DBFS + f32::from_bits(self.window_peak.swap(0, Ordering::Relaxed))
    }

    /// Whether the device reported an error (for example it was unplugged).
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

/// Submitted in FIFO order by the sole engine owner. Preflight (e.g.
/// Keychain) and completion both run off the dictation and UI threads.
pub(crate) struct Open {
    pub device: Option<String>,
    pub collect: bool,
    pub requested: Instant,
    pub cancelled: Arc<AtomicBool>,
    pub monitor_lost: Option<Box<dyn FnOnce() + Send>>,
    pub preflight: Box<dyn FnOnce() -> bool + Send>,
    pub reply: Box<dyn FnOnce(Result<Opened, String>) + Send>,
    /// Live dictation: receives the audio as 16 kHz PCM while it records.
    pub live: Option<LiveSink>,
}

pub(crate) struct Opened {
    pub device: String,
    pub playing: Instant,
}

enum Command {
    Start(Open),
    Discard,
    Stop { requested: Instant, reply: Sender<Option<Recording>> },
    Shutdown,
}

/// Handle to the capture thread.
pub struct Recorder {
    commands: Sender<Command>,
    levels: Arc<Levels>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Recorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recorder").finish_non_exhaustive()
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Recorder::new()
    }
}

impl Recorder {
    /// Starts the (idle) capture thread.
    pub fn new() -> Recorder {
        let (commands, rx) = mpsc::channel();
        let levels = Arc::new(Levels::new());
        let thread_levels = levels.clone();
        let thread = std::thread::Builder::new()
            .name("gemvoice-audio".into())
            .spawn(move || owner_loop(&rx, &thread_levels))
            .ok();
        #[cfg(windows)]
        crate::platform::endpoint::watch();
        Recorder { commands, levels, thread }
    }

    pub fn levels(&self) -> &Arc<Levels> {
        &self.levels
    }

    pub(crate) fn open(&self, request: Open) {
        if let Err(mpsc::SendError(Command::Start(request))) = self.commands.send(Command::Start(request)) {
            (request.reply)(Err("audio thread stopped".into()));
        }
    }

    /// Queued before any subsequent open, including a resumed meter.
    pub(crate) fn discard(&self) {
        let _ = self.commands.send(Command::Discard);
    }

    #[cfg(test)]
    pub(crate) fn deferred() -> (Self, impl Fn() -> Option<Open>) {
        let (commands, rx) = mpsc::channel();
        let recorder = Recorder { commands, levels: Arc::new(Levels::new()), thread: None };
        (recorder, move || match rx.try_recv().unwrap() {
            Command::Start(request) => Some(request),
            Command::Discard => None,
            _ => panic!("unexpected audio command"),
        })
    }

    /// Stops and closes the device; the recording when one was collected.
    pub fn stop(&self) -> Option<Recording> {
        let (reply, rx) = mpsc::channel();
        self.commands.send(Command::Stop { requested: Instant::now(), reply }).ok()?;
        rx.recv_timeout(Duration::from_secs(10)).ok().flatten()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Chunk {
    samples: Vec<f32>,
    first: Option<Instant>,
}

/// Bound both the length and the requested growth of long multi-channel
/// recordings. Doubling a 320 s allocation would reserve 640 s at the end.
fn append_capped(buffer: &mut Vec<f32>, samples: &[f32], cap: usize) {
    let remaining = cap.saturating_sub(buffer.len());
    let n = remaining.min(samples.len());
    if buffer.len() + n > buffer.capacity() {
        let target = buffer.capacity().saturating_mul(2).max(buffer.len() + n).min(cap);
        buffer.reserve_exact(target - buffer.len());
    }
    buffer.extend_from_slice(&samples[..n]);
}

struct Active {
    last_chunk: Instant,
    monitor_lost: Option<Box<dyn FnOnce() + Send>>,
    configured: Instant,
    requested: Instant,
    stream: Stream,
    chunks: Receiver<Chunk>,
    /// Hands drained chunk buffers back to the realtime callback for reuse.
    recycle: SyncSender<Vec<f32>>,
    collect: bool,
    buffer: Vec<f32>,
    sample_rate: u32,
    channels: u16,
    device: String,
    live: Option<LiveTap>,
}

impl Active {
    fn drain(&mut self) {
        let cap = MAX_RECORDING_SECS as usize * self.sample_rate as usize * usize::from(self.channels);
        while let Ok(chunk) = self.chunks.try_recv() {
            self.last_chunk = Instant::now();
            if self.collect && self.buffer.len() < cap {
                if let Some(first) = chunk.first {
                    debug_log::event(
                        "audio.first_sample",
                        json!({
                            "from_request_us": first.duration_since(self.requested).as_micros(),
                        }),
                    );
                }
                append_capped(&mut self.buffer, &chunk.samples, cap);
                if let Some(live) = self.live.as_mut() {
                    live.push(&chunk.samples);
                }
            }
            let mut spent = chunk.samples;
            spent.clear();
            let _ = self.recycle.try_send(spent);
        }
    }
}

/// Whether a recording is digital silence: every sample exactly zero, which
/// a working microphone never delivers (Windows hands a blocked or stuck
/// endpoint's stream over as zeros).
#[cfg(windows)]
pub fn digital_silence(samples: &[f32]) -> bool {
    !samples.is_empty() && samples.iter().all(|s| *s == 0.0)
}

fn owner_loop(commands: &Receiver<Command>, levels: &Arc<Levels>) {
    let mut active: Option<Active> = None;
    let mut cache = DeviceCache::default();
    // Windows: the last recording was digital silence, so the next one
    // looks its device up afresh (once).
    #[cfg(windows)]
    let mut reopen = false;
    loop {
        let command = if active.is_none() {
            Some(commands.recv().unwrap_or(Command::Shutdown))
        } else {
            match commands.recv_timeout(Duration::from_millis(25)) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => Some(Command::Shutdown),
            }
        };
        let received = Instant::now();
        if let Some(current) = active.as_mut() {
            current.drain();
            if levels.check_stall(current.last_chunk.elapsed()) {
                debug_log::event("audio.stalled", json!({ "collect": current.collect }));
            }
            if levels.failed() {
                cache = DeviceCache::default();
                if let Some(lost) = current.monitor_lost.take() {
                    lost();
                }
            }
        }
        match command {
            None => {}
            Some(Command::Discard) => {
                drop(active.take());
                levels.reset();
            }
            Some(Command::Start(request)) => {
                drop(active.take());
                levels.reset();
                let Open { device, collect, requested, cancelled, monitor_lost, preflight, reply, live } = request;
                let stale = || cancelled.load(Ordering::Acquire);
                if stale() || !preflight() || stale() {
                    continue;
                }
                #[cfg(windows)]
                if std::mem::take(&mut reopen) {
                    cache = DeviceCache::default();
                    debug_log::event("audio.reopen_after_silence", json!({ "collect": collect }));
                }
                let begin = Instant::now();
                let result = open_stream(device.as_deref(), collect, levels, requested, &mut cache);
                let built = Instant::now();
                if stale() {
                    continue;
                }
                let result = result.and_then(|a| {
                    a.stream.play()?;
                    Ok(a)
                });
                let playing = Instant::now();
                if stale() {
                    continue;
                }
                match result {
                    Ok(mut a) => {
                        a.monitor_lost = monitor_lost;
                        a.live = live.map(|sink| sink.bind(a.sample_rate, a.channels));
                        a.last_chunk = playing;
                        reply(Ok(Opened { device: a.device.clone(), playing }));
                        debug_log::event(
                            "audio.open",
                            json!({
                                "collect": collect,
                                "sample_rate": a.sample_rate, "channels": a.channels,
                                "queue_preflight_us": begin.duration_since(requested).as_micros(),
                                "lookup_config_us": a.configured.duration_since(begin).as_micros(),
                                "build_us": built.duration_since(a.configured).as_micros(),
                                "play_us": playing.duration_since(built).as_micros(),
                                "from_request_us": playing.duration_since(requested).as_micros(),
                            }),
                        );
                        active = Some(a);
                    }
                    Err(e) => {
                        cache = DeviceCache::default();
                        reply(Err(e));
                        debug_log::event("audio.open_failed", json!({ "collect": collect }));
                    }
                }
            }
            Some(Command::Stop { requested, reply }) => {
                let mut pause = Duration::ZERO;
                let mut drain = Duration::ZERO;
                let mut mix = Duration::ZERO;
                let mut failed = levels.failed();
                let mut closing = None;
                let recording = active.take().map(|mut a| {
                    let start = Instant::now();
                    a.stream.pause();
                    pause = start.elapsed();
                    let start = Instant::now();
                    a.drain();
                    drain = start.elapsed();
                    failed |= levels.failed();
                    let Active { stream, buffer, sample_rate, channels, device, collect, .. } = a;
                    closing = Some(stream);
                    #[cfg(windows)]
                    if collect && digital_silence(&buffer) {
                        reopen = true;
                        debug_log::event("audio.digital_silence", json!({ "samples": buffer.len() }));
                    }
                    (collect && !failed).then(|| {
                        let start = Instant::now();
                        let mono = downmix_owned(buffer, usize::from(channels));
                        mix = start.elapsed();
                        Recording {
                            mono,
                            sample_rate,
                            channels,
                            device,
                            dropped_chunks: levels.dropped.load(Ordering::Relaxed),
                        }
                    })
                });
                let recording = recording.flatten();
                let collected = recording.is_some();
                let glitches = levels.glitches();
                levels.reset();
                // Neither device teardown nor diagnostic I/O gates transcription.
                let ready = Instant::now();
                let _ = reply.send(recording);
                let teardown = Instant::now();
                drop(closing);
                debug_log::event(
                    "audio.close",
                    json!({
                        "collected": collected, "stream_error": failed, "glitches": glitches,
                        "queue_us": received.duration_since(requested).as_micros(),
                        "pause_us": pause.as_micros(), "final_drain_us": drain.as_micros(),
                        "downmix_us": mix.as_micros(), "stop_to_ready_us": ready.duration_since(requested).as_micros(),
                        "teardown_us": teardown.elapsed().as_micros(),
                    }),
                );
            }
            Some(Command::Shutdown) => {
                drop(active.take());
                return;
            }
        }
    }
}

/// Only remember an explicitly selected device. A CoreAudio object ID
/// can be recycled: re-read its UID before every reuse. Never cache a
/// fallback, the system default, the stream, or the hardware format.
#[derive(Default)]
struct DeviceCache(Option<(cpal::Device, String)>);

impl DeviceCache {
    fn resolve(&mut self, id: Option<&str>) -> Result<(cpal::Device, String), String> {
        let wanted = id.and_then(|s| s.parse::<cpal::DeviceId>().ok());
        if let (Some(wanted), Some((device, name))) = (&wanted, &self.0)
            && device.id().ok().as_ref() == Some(wanted)
        {
            return Ok((device.clone(), name.clone()));
        }
        self.0 = None;
        let host = cpal::default_host();
        let selected = wanted.and_then(|id| host.device_by_id(&id));
        let cacheable = selected.is_some();
        if id.is_some() && !cacheable {
            debug_log::event("audio.device_missing", json!({}));
        }
        let device = selected.or_else(|| system_default(&host)).ok_or("no microphone found")?;
        let name = device.description().map(|d| d.name().to_owned()).unwrap_or_else(|_| "Microphone".into());
        if cacheable {
            self.0 = Some((device.clone(), name.clone()));
        }
        Ok((device, name))
    }
}

/// The system's default microphone. On Windows it is looked up by its
/// endpoint id from `IMMDeviceEnumerator`, so a default changed while the
/// app was idle is the one opened (and logged as followed).
#[cfg(windows)]
fn system_default(host: &cpal::Host) -> Option<cpal::Device> {
    use crate::platform::endpoint;
    let changes = endpoint::new_changes();
    if changes > 0 {
        debug_log::event("audio.default_followed", json!({ "changes": changes }));
    }
    endpoint::default_capture_id()
        .and_then(|id| id.parse::<cpal::DeviceId>().ok())
        .and_then(|id| host.device_by_id(&id))
        .or_else(|| host.default_input_device())
}

#[cfg(not(windows))]
fn system_default(host: &cpal::Host) -> Option<cpal::Device> {
    host.default_input_device()
}

fn open_stream(
    id: Option<&str>,
    collect: bool,
    levels: &Arc<Levels>,
    requested: Instant,
    cache: &mut DeviceCache,
) -> Result<Active, String> {
    #[cfg(feature = "test-hooks")]
    if let Some(source) = injected::current() {
        return Ok(injected::open(&source, collect, levels, requested));
    }
    let (device, name) = cache.resolve(id)?;
    let config = device.default_input_config().map_err(|e| format!("cannot read the microphone format: {e}"))?;
    let (tx, rx) = mpsc::sync_channel(QUEUE_CHUNKS);
    let (mut recycle, spare) = mpsc::sync_channel(QUEUE_CHUNKS);
    let format = config.sample_format();
    let configured = Instant::now();
    let mut stream_config: cpal::StreamConfig = config.into();
    let make = |config: &cpal::StreamConfig, feeder: Feeder| match format {
        SampleFormat::F32 => build::<f32>(&device, config, feeder, levels),
        SampleFormat::I16 => build::<i16>(&device, config, feeder, levels),
        SampleFormat::I32 => build::<i32>(&device, config, feeder, levels),
        SampleFormat::U16 => build::<u16>(&device, config, feeder, levels),
        SampleFormat::I8 => build::<i8>(&device, config, feeder, levels),
        other => Err(cpal::Error::with_message(cpal::ErrorKind::UnsupportedConfig, format!("sample format {other}"))),
    };
    stream_config.buffer_size = capture_buffer(stream_config.sample_rate);
    let stream = match make(&stream_config, Feeder::new(tx.clone(), spare, levels)) {
        Ok(stream) => Ok(stream),
        // A device that refuses the larger buffer opens with its default.
        Err(_) if stream_config.buffer_size != cpal::BufferSize::Default => {
            stream_config.buffer_size = cpal::BufferSize::Default;
            let (recycle_again, spare) = mpsc::sync_channel(QUEUE_CHUNKS);
            recycle = recycle_again;
            make(&stream_config, Feeder::new(tx, spare, levels))
        }
        Err(e) => Err(e),
    }
    .map_err(|e| format!("cannot open the microphone: {e}"))?;
    let stream = Stream::new(Source::Device(stream));
    Ok(Active {
        monitor_lost: None,
        last_chunk: configured,
        requested,
        configured,
        stream,
        chunks: rx,
        recycle,
        collect,
        buffer: if collect {
            Vec::with_capacity(
                PREALLOCATED_SECS * stream_config.sample_rate as usize * usize::from(stream_config.channels),
            )
        } else {
            Vec::new()
        },
        sample_rate: stream_config.sample_rate,
        channels: stream_config.channels,
        device: name,
        live: None,
    })
}

/// Converts one callback's samples into a (reused) chunk buffer.
fn fill_chunk<T>(chunk: &mut Vec<f32>, data: &[T])
where
    T: Sample,
    f32: FromSample<T>,
{
    chunk.clear();
    chunk.extend(data.iter().map(|s| f32::from_sample(*s)));
}

/// The realtime side of a stream: converts each buffer into a (reused)
/// chunk, stores the level and hands the chunk over without blocking.
struct Feeder {
    first_buffer: bool,
    tx: SyncSender<Chunk>,
    spare: Receiver<Vec<f32>>,
    levels: Arc<Levels>,
}

impl Feeder {
    fn new(tx: SyncSender<Chunk>, spare: Receiver<Vec<f32>>, levels: &Arc<Levels>) -> Feeder {
        Feeder { first_buffer: true, tx, spare, levels: levels.clone() }
    }

    fn feed<T>(&mut self, data: &[T])
    where
        T: Sample,
        f32: FromSample<T>,
    {
        if data.is_empty() {
            return;
        }
        let first = self.first_buffer.then(Instant::now);
        self.first_buffer = false;
        // Reuse a drained buffer; only the first few callbacks allocate.
        let mut chunk = self.spare.try_recv().unwrap_or_default();
        fill_chunk(&mut chunk, data);
        self.levels.sample(&chunk, first.is_some());
        if self.tx.try_send(Chunk { samples: chunk, first }).is_err() {
            self.levels.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut feeder: Feeder,
    levels: &Arc<Levels>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + Sample,
    f32: FromSample<T>,
{
    let error_levels = levels.clone();
    device.build_input_stream::<T, _, _>(
        *config,
        move |data: &[T], _| feeder.feed(data),
        move |err: cpal::Error| report_stream_error(&error_levels, err.kind()),
        None,
    )
}

/// cpal's error callback (not the realtime one): a glitch is counted and
/// recording goes on; only a lost stream fails it.
fn report_stream_error(levels: &Levels, kind: cpal::ErrorKind) {
    if let Some(event) = levels.stream_error(kind) {
        debug_log::event(event, json!({ "kind": format!("{kind:?}") }));
    }
}

#[cfg(feature = "test-hooks")]
pub use injected::{inject, inject_errors};

#[cfg(feature = "test-hooks")]
#[path = "audio_injected.rs"]
mod injected;

#[cfg(test)]
mod tests {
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
            reply: Box::new(move |r| {
                let _ = opened.send(r.is_ok());
            }),
        });
        assert_eq!(wait.recv_timeout(Duration::from_secs(5)), Ok(true));
        std::thread::sleep(Duration::from_secs_f32(secs + 0.1));
        let glitches = recorder.levels().glitches();
        let failed = recorder.levels().failed();
        let recording = recorder.stop();
        assert_eq!(recording.is_none(), failed);
        (recording, glitches)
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
        // An invalidated device ends it: nothing is handed on.
        let (recording, _) = record_injected(vec![(15, cpal::ErrorKind::DeviceNotAvailable)], 0.4);
        assert!(recording.is_none(), "a lost microphone hands nothing on");
        inject(None);
        inject_errors(Vec::new());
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
}

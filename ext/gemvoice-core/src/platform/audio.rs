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

use std::cell::Cell;
use std::sync::Arc;

#[path = "audio_recovery.rs"]
mod recovery;
use recovery::Recovery;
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
/// How often the active owner drains chunks in the absence of commands.
const DRAIN_MS: u64 = 25;
/// Seconds of audio reserved up front so a typical dictation never regrows.
const PREALLOCATED_SECS: usize = 20;
/// A lost USB device can stop calling back without reporting an error.
const STALL_TIMEOUT: Duration = Duration::from_secs(5);
const RELEASE_TAIL: Duration = Duration::from_millis(220);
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
    Closed,
    Device(cpal::Stream),
    #[cfg(feature = "test-hooks")]
    Injected(injected::Player),
    Remote(remote::Tap),
}

/// An open input stream. The source is dropped before the gauge.
struct Stream {
    source: Source,
    _gauge: Option<Gauge>,
}

impl Stream {
    fn new(source: Source) -> Stream {
        Stream { source, _gauge: Some(Gauge::new()) }
    }

    fn close(&mut self) {
        *self = Self { source: Source::Closed, _gauge: None };
    }

    fn play(&self) -> Result<(), String> {
        match &self.source {
            Source::Closed => Err("the microphone is closed".into()),
            Source::Device(stream) => stream.play().map_err(|e| format!("could not start the microphone: {e}")),
            #[cfg(feature = "test-hooks")]
            Source::Injected(player) => {
                player.play();
                Ok(())
            }
            Source::Remote(tap) => tap.play(),
        }
    }

    fn pause(&self) {
        match &self.source {
            Source::Closed => {}
            Source::Device(stream) => {
                let _ = stream.pause();
            }
            #[cfg(feature = "test-hooks")]
            Source::Injected(player) => player.pause(),
            Source::Remote(tap) => tap.pause(),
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
    recovering: AtomicBool,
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
        self.recovering.store(false, Ordering::Relaxed);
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
    /// A paired phone's audio instead of a local device.
    pub remote: Option<RemoteMic>,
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
    release_at: Cell<Option<Instant>>,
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
        Recorder { commands, levels, thread, release_at: Cell::new(None) }
    }

    pub(crate) fn capture_failed(&self) -> bool {
        // A loss stays actionable on stop, but the owner can recover it
        // while the current hold is still in progress.
        !self.levels.recovering.load(Ordering::Acquire) && self.levels.failed()
    }

    pub fn levels(&self) -> &Arc<Levels> {
        &self.levels
    }

    pub(crate) fn open(&self, request: Open) {
        self.release_at.set(None);
        if let Err(mpsc::SendError(Command::Start(request))) = self.commands.send(Command::Start(request)) {
            (request.reply)(Err("audio thread stopped".into()));
        }
    }

    /// Queued before any subsequent open, including a resumed meter.
    pub(crate) fn discard(&self) {
        self.release_at.set(None);
        let _ = self.commands.send(Command::Discard);
    }

    #[cfg(test)]
    pub(crate) fn deferred() -> (Self, impl Fn() -> Option<Open>) {
        let (commands, rx) = mpsc::channel();
        let recorder =
            Recorder { commands, levels: Arc::new(Levels::new()), thread: None, release_at: Cell::new(None) };
        (recorder, move || match rx.try_recv().unwrap() {
            Command::Start(request) => Some(request),
            Command::Discard => None,
            _ => panic!("unexpected audio command"),
        })
    }

    pub(crate) fn release(&self, at: Instant) {
        self.schedule_release(at, RELEASE_TAIL);
    }

    fn schedule_release(&self, at: Instant, tail: Duration) {
        if self.release_at.get().is_none() {
            self.release_at.set(Some(at + tail));
        }
    }

    pub(crate) fn release_due(&self) -> bool {
        self.release_wait(Duration::MAX).is_zero()
    }

    pub(crate) fn release_wait(&self, wait: Duration) -> Duration {
        self.release_at.get().map_or(wait, |at| wait.min(at.saturating_duration_since(Instant::now())))
    }

    /// Stops and closes the device; the recording when one was collected.
    pub fn stop(&self) -> Option<Recording> {
        self.release_at.set(None);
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
    device_id: Option<String>,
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
    let mut recovery = None;
    // Windows: the last recording was digital silence, so the next one
    // looks its device up afresh (once).
    #[cfg(windows)]
    let mut reopen = false;
    loop {
        let command = if active.is_none() {
            Some(commands.recv().unwrap_or(Command::Shutdown))
        } else {
            match commands.recv_timeout(Duration::from_millis(DRAIN_MS)) {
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
        }
        match command {
            None => {
                if let (Some(current), Some(recovery)) = (&mut active, &mut recovery) {
                    Recovery::service(recovery, current, levels, &mut cache);
                }
            }
            Some(Command::Discard) => {
                drop(active.take());
                recovery = None;
                levels.reset();
            }
            Some(Command::Start(request)) => {
                drop(active.take());
                recovery = None;
                levels.reset();
                let Open { device, collect, requested, cancelled, monitor_lost, preflight, reply, live, remote } =
                    request;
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
                let from_phone = remote.is_some();
                let result = match remote {
                    Some(mic) => Ok(remote::open(mic, collect, levels, requested)),
                    None => {
                        open_stream(DeviceSelection::Initial(device.as_deref()), collect, levels, requested, &mut cache)
                    }
                };
                let built = Instant::now();
                if stale() {
                    continue;
                }
                let result = result.and_then(|a| {
                    // Without a recovery a stalled phone would only be found
                    // out at the stop, with everything said since then lost.
                    levels.recovering.store(!from_phone, Ordering::Release);
                    a.stream.play()?;
                    Ok(a)
                });
                let playing = Instant::now();
                if stale() {
                    continue;
                }
                match result {
                    Ok(mut a) => {
                        // A phone has no device to recover.
                        recovery = (!from_phone).then(|| Recovery::new(device, cancelled));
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
                recovery = None;
                let mut pause = Duration::ZERO;
                let mut drain = Duration::ZERO;
                let mut mix = Duration::ZERO;
                let mut failed = levels.failed() || !levels.first_sample_seen();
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

enum DeviceSelection<'a> {
    Initial(Option<&'a str>),
    Exact(&'a str),
}

impl DeviceSelection<'_> {
    fn resolve<T>(self, selected: Option<T>, default: impl FnOnce() -> Option<T>) -> Option<T> {
        match self {
            Self::Initial(_) => selected.or_else(default),
            Self::Exact(_) => selected,
        }
    }
}

impl DeviceCache {
    fn resolve(&mut self, selection: DeviceSelection<'_>) -> Result<(cpal::Device, String), String> {
        let id = match selection {
            DeviceSelection::Initial(id) => id,
            DeviceSelection::Exact(id) => Some(id),
        };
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
        let device = selection.resolve(selected, || system_default(&host)).ok_or("no microphone found")?;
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
    selection: DeviceSelection<'_>,
    collect: bool,
    levels: &Arc<Levels>,
    requested: Instant,
    cache: &mut DeviceCache,
) -> Result<Active, String> {
    #[cfg(feature = "test-hooks")]
    if let Some(source) = injected::current() {
        return Ok(injected::open(&source, collect, levels, requested));
    }
    let (device, name) = cache.resolve(selection)?;
    let device_id = device.id().ok().map(|id| id.to_string());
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
    #[cfg(target_os = "macos")]
    if let Ok(frames) = stream.buffer_size() {
        prime_recycle(&recycle, stream_config.sample_rate, stream_config.channels, frames);
    }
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
        device_id,
        live: None,
    })
}

/// Seed the existing return queue on the owner before play, not on the
/// CoreAudio thread. Cover one drain interval plus a callback at the edge.
/// A missing or changing size, or a late drain, can still use the normal
/// growth path. Bound speculative storage even for unusual device formats.
#[cfg(target_os = "macos")]
fn prime_recycle(recycle: &SyncSender<Vec<f32>>, rate: u32, channels: u16, frames: u32) {
    const MAX_SAMPLES: usize = 256 * 1024 / size_of::<f32>();
    let samples = (frames as usize).saturating_mul(usize::from(channels));
    if samples == 0 || samples > MAX_SAMPLES {
        return;
    }
    let interval = (u64::from(rate) * DRAIN_MS).div_ceil(1000);
    let count = interval.div_ceil(u64::from(frames)) as usize + 1;
    for _ in 0..count.min(32).min(MAX_SAMPLES / samples) {
        if recycle.try_send(Vec::with_capacity(samples)).is_err() {
            break;
        }
    }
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
        // Prefer a primed or drained buffer, but never wait for one.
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
pub use remote::{REMOTE_RATE, RemoteMic};

#[path = "audio_remote.rs"]
mod remote;

#[cfg(feature = "test-hooks")]
#[path = "audio_injected.rs"]
mod injected;

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;

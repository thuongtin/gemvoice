//! Microphone capture with cpal (CoreAudio).
//!
//! One dedicated thread owns the cpal stream: it is created, played and
//! dropped there, and no lock is held while doing so, which keeps CoreAudio
//! teardown from deadlocking against the callback. The realtime callback
//! never blocks: it converts samples, stores the level in atomics and hands
//! the chunk over with `try_send` (a full queue drops the chunk and counts
//! it). Multi-channel devices such as the reSpeaker XVF3800 or Blue Yeti X
//! are recorded interleaved and downmixed after recording.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use serde::Serialize;
use serde_json::json;

use crate::debug_log;

use crate::wav::{FLOOR_DBFS, downmix, peak_dbfs, rms_dbfs};

/// Chunks queued between the callback and the owner thread.
const QUEUE_CHUNKS: usize = 2048;
/// Hard cap of one recording (keeps a dictation under the inline limit).
pub const MAX_RECORDING_SECS: u64 = 420;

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
    dropped: AtomicU64,
    failed: AtomicBool,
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
        self.dropped.store(0, Ordering::Relaxed);
        self.failed.store(false, Ordering::Relaxed);
    }

    /// RMS of the latest buffer in dBFS.
    pub fn rms_dbfs(&self) -> f32 {
        f32::from_bits(self.rms_bits.load(Ordering::Relaxed))
    }

    /// Peak of the latest buffer in dBFS.
    pub fn peak_dbfs(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Relaxed))
    }

    /// Whether the device reported an error (for example it was unplugged).
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

enum Command {
    Start { device: Option<String>, collect: bool, reply: Sender<Result<String, String>> },
    Stop { reply: Sender<Option<Recording>> },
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
        Recorder { commands, levels, thread }
    }

    pub fn levels(&self) -> &Arc<Levels> {
        &self.levels
    }

    /// Opens the device and starts recording; returns the device name.
    pub fn start(&self, device: Option<String>) -> Result<String, String> {
        self.open(device, true)
    }

    /// Opens the device for the level meter only.
    pub fn monitor(&self, device: Option<String>) -> Result<String, String> {
        self.open(device, false)
    }

    fn open(&self, device: Option<String>, collect: bool) -> Result<String, String> {
        let (reply, rx) = mpsc::channel();
        self.commands.send(Command::Start { device, collect, reply }).map_err(|_| "audio thread stopped".to_owned())?;
        rx.recv_timeout(Duration::from_secs(10)).map_err(|_| "the microphone did not respond".to_owned())?
    }

    /// Stops and closes the device; the recording when one was collected.
    pub fn stop(&self) -> Option<Recording> {
        let (reply, rx) = mpsc::channel();
        self.commands.send(Command::Stop { reply }).ok()?;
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

struct Active {
    stream: cpal::Stream,
    chunks: Receiver<Vec<f32>>,
    collect: bool,
    buffer: Vec<f32>,
    sample_rate: u32,
    channels: u16,
    device: String,
}

impl Active {
    fn drain(&mut self) {
        let cap = MAX_RECORDING_SECS as usize * self.sample_rate as usize * usize::from(self.channels);
        while let Ok(chunk) = self.chunks.try_recv() {
            if self.collect && self.buffer.len() < cap {
                self.buffer.extend_from_slice(&chunk);
            }
        }
    }
}

fn owner_loop(commands: &Receiver<Command>, levels: &Arc<Levels>) {
    let mut active: Option<Active> = None;
    loop {
        let command = match commands.recv_timeout(Duration::from_millis(25)) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Command::Shutdown),
        };
        if let Some(current) = active.as_mut() {
            current.drain();
        }
        match command {
            None => {}
            Some(Command::Start { device, collect, reply }) => {
                // Close any previous stream on this thread before opening.
                drop(active.take());
                levels.reset();
                // Start the stream before answering, so a device that opens but will not
                // play fails the recording instead of capturing silence.
                let result = open_stream(device.as_deref(), collect, levels).and_then(|a| match a.stream.play() {
                    Ok(()) => Ok(a),
                    Err(e) => Err(format!("could not start the microphone: {e}")),
                });
                match &result {
                    Ok(a) => debug_log::event(
                        "audio.open",
                        json!({
                            "device": a.device,
                            "requested": device,
                            "collect": collect,
                            "sample_rate": a.sample_rate,
                            "channels": a.channels,
                        }),
                    ),
                    Err(e) => debug_log::event("audio.open_failed", json!({ "requested": device, "error": e })),
                }
                let _ = reply.send(result.as_ref().map(|a| a.device.clone()).map_err(Clone::clone));
                active = result.ok();
            }
            Some(Command::Stop { reply }) => {
                let failed = levels.failed();
                let recording = active.take().map(|mut a| {
                    let _ = a.stream.pause();
                    a.drain();
                    let Active { stream, buffer, sample_rate, channels, device, collect, .. } = a;
                    drop(stream);
                    collect.then(|| Recording {
                        mono: downmix(&buffer, usize::from(channels)),
                        sample_rate,
                        channels,
                        device,
                        dropped_chunks: levels.dropped.load(Ordering::Relaxed),
                    })
                });
                debug_log::event(
                    "audio.close",
                    json!({ "collected": recording.as_ref().is_some_and(Option::is_some), "stream_error": failed }),
                );
                levels.reset();
                let _ = reply.send(recording.flatten());
            }
            Some(Command::Shutdown) => {
                drop(active.take());
                return;
            }
        }
    }
}

fn find_device(host: &cpal::Host, id: Option<&str>) -> Option<cpal::Device> {
    let wanted = id.and_then(|id| id.parse::<cpal::DeviceId>().ok()).and_then(|id| host.device_by_id(&id));
    if id.is_some() && wanted.is_none() {
        debug_log::event("audio.device_missing", json!({ "requested": id }));
    }
    wanted.or_else(|| host.default_input_device())
}

fn open_stream(id: Option<&str>, collect: bool, levels: &Arc<Levels>) -> Result<Active, String> {
    let host = cpal::default_host();
    let device = find_device(&host, id).ok_or("no microphone found")?;
    let name = device.description().map(|d| d.name().to_owned()).unwrap_or_else(|_| device.to_string());
    let config = device.default_input_config().map_err(|e| format!("cannot read the microphone format: {e}"))?;
    let (tx, rx) = mpsc::sync_channel(QUEUE_CHUNKS);
    let format = config.sample_format();
    debug_log::event(
        "audio.format",
        json!({
            "device": name,
            "sample_format": format.to_string(),
            "sample_rate": config.sample_rate(),
            "channels": config.channels(),
            "buffer": format!("{:?}", config.buffer_size()),
        }),
    );
    let stream_config: cpal::StreamConfig = config.into();
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, &stream_config, tx, levels),
        SampleFormat::I16 => build::<i16>(&device, &stream_config, tx, levels),
        SampleFormat::I32 => build::<i32>(&device, &stream_config, tx, levels),
        SampleFormat::U16 => build::<u16>(&device, &stream_config, tx, levels),
        SampleFormat::I8 => build::<i8>(&device, &stream_config, tx, levels),
        other => return Err(format!("unsupported sample format {other}")),
    }
    .map_err(|e| format!("cannot open the microphone: {e}"))?;
    Ok(Active {
        stream,
        chunks: rx,
        collect,
        buffer: Vec::new(),
        sample_rate: stream_config.sample_rate,
        channels: stream_config.channels,
        device: name,
    })
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    tx: SyncSender<Vec<f32>>,
    levels: &Arc<Levels>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + Sample,
    f32: FromSample<T>,
{
    let data_levels = levels.clone();
    let error_levels = levels.clone();
    device.build_input_stream::<T, _, _>(
        *config,
        move |data: &[T], _| {
            let chunk: Vec<f32> = data.iter().map(|s| f32::from_sample(*s)).collect();
            data_levels.rms_bits.store(rms_dbfs(&chunk).to_bits(), Ordering::Relaxed);
            data_levels.peak_bits.store(peak_dbfs(&chunk).to_bits(), Ordering::Relaxed);
            if tx.try_send(chunk).is_err() {
                data_levels.dropped.fetch_add(1, Ordering::Relaxed);
            }
        },
        move |err| {
            // The error callback is not the realtime one; log only the first.
            if !error_levels.failed.swap(true, Ordering::Relaxed) {
                debug_log::event("audio.stream_error", json!({ "error": err.to_string() }));
            }
        },
        None,
    )
}

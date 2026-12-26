//! A WAV standing in for the microphone (`test-hooks` only). A player
//! thread feeds 10 ms blocks in real time through the same [`Feeder`] a
//! device callback uses, then silence once the clip is over, until the
//! stream is paused or dropped. No device is opened. Stream errors can be
//! scheduled ([`inject_errors`]): they go through the same handler cpal's
//! error callback calls, so an overrun or a lost device can be played back.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{Active, Feeder, Levels, PREALLOCATED_SECS, QUEUE_CHUNKS, Source, Stream};

/// Mono samples and their rate.
pub(super) struct Clip {
    samples: Vec<f32>,
    rate: u32,
}

static CLIP: Mutex<Option<Arc<Clip>>> = Mutex::new(None);

/// Stream errors the next opens report, by the 10 ms block they come after.
static ERRORS: Mutex<Vec<(usize, cpal::ErrorKind)>> = Mutex::new(Vec::new());

/// Makes every following injected stream report `errors` (the block index
/// after which each comes, and its kind) as a device's callback would.
pub fn inject_errors(errors: Vec<(usize, cpal::ErrorKind)>) {
    *ERRORS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = errors;
}

/// Makes every following open play `clip` (mono samples, rate) instead of
/// a device; `None` goes back to real devices.
pub fn inject(clip: Option<(Vec<f32>, u32)>) {
    *CLIP.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
        clip.map(|(samples, rate)| Arc::new(Clip { samples, rate: rate.max(1) }));
}

pub(super) fn current() -> Option<Arc<Clip>> {
    CLIP.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

struct Flags {
    playing: AtomicBool,
    stop: AtomicBool,
}

/// The thread that plays one clip; dropping it stops and joins the thread.
pub(super) struct Player {
    flags: Arc<Flags>,
    thread: Option<JoinHandle<()>>,
}

impl Player {
    pub(super) fn play(&self) {
        self.flags.playing.store(true, Ordering::Release);
    }

    pub(super) fn pause(&self) {
        self.flags.playing.store(false, Ordering::Release);
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.flags.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

const BLOCK: Duration = Duration::from_millis(10);

fn run(clip: &Clip, mut feeder: Feeder, flags: &Flags, errors: &[(usize, cpal::ErrorKind)]) {
    let block = (clip.rate as usize / 100).max(1);
    let silence = vec![0.0f32; block];
    let mut position = 0usize;
    let mut blocks = 0usize;
    let mut next = Instant::now();
    while !flags.stop.load(Ordering::Acquire) {
        if !flags.playing.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(2));
            next = Instant::now();
            continue;
        }
        let end = (position + block).min(clip.samples.len());
        if position < end {
            feeder.feed(&clip.samples[position..end]);
            position = end;
        } else {
            feeder.feed(&silence);
        }
        blocks += 1;
        for (_, kind) in errors.iter().filter(|(after, _)| *after == blocks) {
            super::report_stream_error(&feeder.levels, *kind);
        }
        next += BLOCK;
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
}

pub(super) fn open(clip: &Arc<Clip>, collect: bool, levels: &Arc<Levels>, requested: Instant) -> Active {
    let (tx, rx) = mpsc::sync_channel(QUEUE_CHUNKS);
    let (recycle, spare) = mpsc::sync_channel(QUEUE_CHUNKS);
    #[cfg(target_os = "macos")]
    super::prime_recycle(&recycle, clip.rate, 1, (clip.rate / 100).max(1));
    let feeder = Feeder::new(tx, spare, levels);
    let flags = Arc::new(Flags { playing: AtomicBool::new(false), stop: AtomicBool::new(false) });
    let thread_flags = flags.clone();
    let thread_clip = clip.clone();
    let errors = ERRORS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let thread = std::thread::Builder::new()
        .name("gemvoice-injected-audio".into())
        .spawn(move || run(&thread_clip, feeder, &thread_flags, &errors))
        .ok();
    let configured = Instant::now();
    Active {
        monitor_lost: None,
        last_chunk: configured,
        requested,
        configured,
        stream: Stream::new(Source::Injected(Player { flags, thread })),
        chunks: rx,
        recycle,
        collect,
        buffer: if collect { Vec::with_capacity(PREALLOCATED_SECS * clip.rate as usize) } else { Vec::new() },
        sample_rate: clip.rate,
        channels: 1,
        device: "Injected test audio".into(),
        device_id: Some("fixture".into()),
        live: None,
    }
}

#[cfg(test)]
pub(super) fn recovery_fixture(collect: bool, levels: &Arc<Levels>) -> Active {
    open(&Arc::new(Clip { samples: Vec::new(), rate: 16_000 }), collect, levels, Instant::now())
}

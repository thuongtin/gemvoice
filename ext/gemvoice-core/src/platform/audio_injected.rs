//! A WAV standing in for the microphone (`test-hooks` only). A player
//! thread feeds 10 ms blocks in real time through the same [`Feeder`] a
//! device callback uses, then silence once the clip is over, until the
//! stream is paused or dropped. No device is opened.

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

fn run(clip: &Clip, mut feeder: Feeder, flags: &Flags) {
    let block = (clip.rate as usize / 100).max(1);
    let silence = vec![0.0f32; block];
    let mut position = 0usize;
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
        next += BLOCK;
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
}

pub(super) fn open(clip: &Arc<Clip>, collect: bool, levels: &Arc<Levels>, requested: Instant) -> Active {
    let (tx, rx) = mpsc::sync_channel(QUEUE_CHUNKS);
    let (recycle, spare) = mpsc::sync_channel(QUEUE_CHUNKS);
    let feeder = Feeder::new(tx, spare, levels);
    let flags = Arc::new(Flags { playing: AtomicBool::new(false), stop: AtomicBool::new(false) });
    let thread_flags = flags.clone();
    let thread_clip = clip.clone();
    let thread = std::thread::Builder::new()
        .name("gemvoice-injected-audio".into())
        .spawn(move || run(&thread_clip, feeder, &thread_flags))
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
    }
}

//! A paired phone standing in for the microphone. The phone link pushes
//! 16 kHz mono PCM16 into a [`RemoteMic`]; the stream it opens hands each
//! block to the same [`Feeder`] a device callback uses, so levels, the HUD
//! waveform, the Live tap and the recording are the ones a local microphone
//! gets. Blocks that arrive before the stream plays wait (at most
//! [`PENDING_SECS`]; more would leave a gap, so it fails the recording);
//! nothing is fed after the stream is dropped.

use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use super::{Active, Feeder, Levels, PREALLOCATED_SECS, QUEUE_CHUNKS, Source, Stream};

/// The phone's sample rate.
pub const REMOTE_RATE: u32 = 16_000;
/// Audio a phone may send before the stream plays.
const PENDING_SECS: usize = 2;

#[derive(Default)]
struct Inner {
    feeder: Option<Feeder>,
    playing: bool,
    /// The stream has played once: audio held back after that (a pause) is not part of the recording.
    started: bool,
    /// The stream was dropped, or the phone hung up.
    closed: bool,
    /// More audio arrived before the stream played than [`PENDING_SECS`] holds.
    overflowed: bool,
    pending: Vec<f32>,
    scratch: Vec<f32>,
}

/// Audio from a phone, shared by the link (writer) and the audio thread.
#[derive(Clone, Default)]
pub struct RemoteMic {
    inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for RemoteMic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteMic").finish_non_exhaustive()
    }
}

impl RemoteMic {
    pub fn new() -> RemoteMic {
        RemoteMic::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Feeds PCM16 little-endian mono samples; false once the stream is
    /// gone or the link closed it. An odd trailing byte is ignored.
    pub fn push_pcm16(&self, bytes: &[u8]) -> bool {
        let mut guard = self.lock();
        let inner = &mut *guard;
        if inner.closed {
            return false;
        }
        inner.scratch.clear();
        inner
            .scratch
            .extend(bytes.as_chunks::<2>().0.iter().map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32768.0));
        match (&mut inner.feeder, inner.playing) {
            (Some(feeder), true) => feeder.feed(&inner.scratch),
            _ if inner.started => {}
            _ => {
                let room = (PENDING_SECS * REMOTE_RATE as usize).saturating_sub(inner.pending.len());
                if inner.scratch.len() > room {
                    // Dropping the rest would paste a transcript with a gap: end the audio instead.
                    inner.overflowed = true;
                    inner.closed = true;
                    inner.pending = Vec::new();
                    return false;
                }
                inner.pending.extend_from_slice(&inner.scratch);
            }
        }
        true
    }

    /// Ends the audio: nothing more is accepted.
    pub fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.feeder = None;
        inner.pending = Vec::new();
    }

    /// Whether the audio has ended.
    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }
}

/// The audio thread's side of a [`RemoteMic`]; dropping it closes the mic.
pub(super) struct Tap(RemoteMic);

impl Tap {
    pub(super) fn play(&self) -> Result<(), String> {
        let mut guard = self.0.lock();
        let inner = &mut *guard;
        if inner.overflowed {
            return Err("the Mac was not ready for the phone's audio in time".into());
        }
        if inner.closed {
            return Err("the phone stopped sending audio".into());
        }
        inner.playing = true;
        inner.started = true;
        let pending = std::mem::take(&mut inner.pending);
        if let Some(feeder) = inner.feeder.as_mut()
            && !pending.is_empty()
        {
            feeder.feed(&pending);
        }
        Ok(())
    }

    pub(super) fn pause(&self) {
        self.0.lock().playing = false;
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Opens `mic` as the recording's stream (16 kHz mono).
pub(super) fn open(mic: RemoteMic, collect: bool, levels: &Arc<Levels>, requested: Instant) -> Active {
    let (tx, rx) = mpsc::sync_channel(QUEUE_CHUNKS);
    let (recycle, spare) = mpsc::sync_channel(QUEUE_CHUNKS);
    mic.lock().feeder = Some(Feeder::new(tx, spare, levels));
    let configured = Instant::now();
    Active {
        monitor_lost: None,
        last_chunk: configured,
        requested,
        configured,
        stream: Stream::new(Source::Remote(Tap(mic))),
        chunks: rx,
        recycle,
        collect,
        buffer: if collect { Vec::with_capacity(PREALLOCATED_SECS * REMOTE_RATE as usize) } else { Vec::new() },
        sample_rate: REMOTE_RATE,
        channels: 1,
        device: "Phone".into(),
        device_id: None,
        live: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn audio_waits_for_play_then_flows_in_order() {
        let levels = Arc::new(Levels::new());
        let mic = RemoteMic::new();
        assert!(mic.push_pcm16(&pcm(&[16384, -16384])));
        let mut active = open(mic.clone(), true, &levels, Instant::now());
        assert!(mic.push_pcm16(&pcm(&[8192])));
        active.stream.play().unwrap();
        assert!(mic.push_pcm16(&pcm(&[-8192, 0])));
        active.drain();
        assert_eq!(active.buffer, vec![0.5, -0.5, 0.25, -0.25, 0.0]);
        assert!(levels.first_sample_seen());
        drop(active);
        assert!(mic.is_closed());
        assert!(!mic.push_pcm16(&pcm(&[1])));
    }

    #[test]
    fn audio_past_the_pending_cap_fails_the_recording() {
        let mic = RemoteMic::new();
        let block = pcm(&vec![1i16; REMOTE_RATE as usize]);
        for _ in 0..PENDING_SECS {
            assert!(mic.push_pcm16(&block));
        }
        assert_eq!(mic.lock().pending.len(), PENDING_SECS * REMOTE_RATE as usize);
        assert!(!mic.push_pcm16(&pcm(&[1])), "one more sample would be dropped");
        assert!(mic.is_closed());
        let tap = Tap(mic.clone());
        assert!(tap.play().unwrap_err().contains("not ready"));
    }

    #[test]
    fn audio_after_a_pause_is_left_out_without_failing() {
        let levels = Arc::new(Levels::new());
        let mic = RemoteMic::new();
        let mut active = open(mic.clone(), true, &levels, Instant::now());
        active.stream.play().unwrap();
        assert!(mic.push_pcm16(&pcm(&[8192])));
        active.stream.pause();
        let block = pcm(&vec![1i16; REMOTE_RATE as usize]);
        for _ in 0..=PENDING_SECS {
            assert!(mic.push_pcm16(&block));
        }
        active.drain();
        assert_eq!(active.buffer, vec![0.25]);
    }

    #[test]
    fn a_closed_mic_refuses_play() {
        let mic = RemoteMic::new();
        let tap = Tap(mic.clone());
        mic.close();
        assert!(tap.play().unwrap_err().contains("stopped"));
    }
}

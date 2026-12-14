//! Audio for a live dictation: the capture's chunks turned into 16 kHz mono
//! 16-bit PCM as they arrive, and the bounded queue that holds them until
//! the socket is ready, cut into 100 ms frames.
//!
//! The conversion runs on the audio owner thread, never in the realtime
//! callback, so the callback stays allocation-free.

use std::collections::VecDeque;

use crate::gemini::live::FRAME_SAMPLES;
use crate::wav::{SilenceGate, TARGET_RATE, rms_dbfs};

/// Mixes interleaved chunks to mono the way [`crate::wav::downmix`] does a
/// whole recording, deciding from the energy heard so far: the average while
/// it keeps half the energy of the strongest channel, else that channel.
#[derive(Debug, Clone)]
pub struct Downmixer {
    channels: usize,
    channel_energy: Vec<f64>,
    average_energy: f64,
}

impl Downmixer {
    pub fn new(channels: usize) -> Downmixer {
        let channels = channels.max(1);
        Downmixer { channels, channel_energy: vec![0.0; channels], average_energy: 0.0 }
    }

    /// Appends the mono samples of `interleaved` (whole frames only) to `out`.
    pub fn push(&mut self, interleaved: &[f32], out: &mut Vec<f32>) {
        let clean = |s: f32| if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
        if self.channels == 1 {
            out.extend(interleaved.iter().map(|s| clean(*s)));
            return;
        }
        let start = out.len();
        for frame in interleaved.chunks_exact(self.channels) {
            let mut sum = 0.0f32;
            for (index, sample) in frame.iter().enumerate() {
                let sample = clean(*sample);
                self.channel_energy[index] += f64::from(sample) * f64::from(sample);
                sum += sample;
            }
            let mean = sum / self.channels as f32;
            self.average_energy += f64::from(mean) * f64::from(mean);
            out.push(mean);
        }
        let (strongest, energy) = self
            .channel_energy
            .iter()
            .copied()
            .enumerate()
            .fold((0, 0.0), |best, (index, e)| if e > best.1 { (index, e) } else { best });
        if energy > 0.0 && self.average_energy < energy * 0.5 {
            out.truncate(start);
            out.extend(interleaved.chunks_exact(self.channels).map(|frame| clean(frame[strongest])));
        }
    }
}

/// Streaming counterpart of [`crate::wav::resample`]: the same averaging
/// (downsampling) and linear interpolation (upsampling), carried across
/// chunk boundaries so the output does not depend on how input was cut.
#[derive(Debug, Clone)]
pub struct Resampler {
    ratio: f64,
    pending: Vec<f32>,
    /// Input index of `pending[0]`.
    base: u64,
    /// Index of the next output sample.
    next: u64,
}

impl Resampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Resampler {
        let ratio = if from_rate == 0 || to_rate == 0 { 1.0 } else { f64::from(from_rate) / f64::from(to_rate) };
        Resampler { ratio, pending: Vec::new(), base: 0, next: 0 }
    }

    /// Appends every output sample `input` completes to `out`.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.ratio == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        self.pending.extend_from_slice(input);
        let available = self.base + self.pending.len() as u64;
        loop {
            let position = self.next as f64 * self.ratio;
            let start = position.floor() as u64;
            let sample = if self.ratio > 1.0 {
                let end = (position + self.ratio).ceil() as u64;
                if end > available {
                    break;
                }
                let span = &self.pending[(start - self.base) as usize..(end.max(start + 1) - self.base) as usize];
                (span.iter().map(|s| f64::from(*s)).sum::<f64>() / span.len() as f64) as f32
            } else {
                if start + 2 > available {
                    break;
                }
                let at = (start - self.base) as usize;
                let (a, b) = (f64::from(self.pending[at]), f64::from(self.pending[at + 1]));
                (a + (b - a) * (position - start as f64)) as f32
            };
            out.push(sample);
            self.next += 1;
        }
        let keep_from = ((self.next as f64 * self.ratio).floor() as u64).min(available);
        self.pending.drain(..(keep_from - self.base) as usize);
        self.base = keep_from;
    }
}

/// Where converted audio goes, handed to the recorder with the open request.
pub struct LiveSink(Box<dyn FnMut(Vec<i16>) + Send>);

impl LiveSink {
    pub fn new(send: impl FnMut(Vec<i16>) + Send + 'static) -> LiveSink {
        LiveSink(Box::new(send))
    }

    /// The converter for a stream of `rate` Hz and `channels` channels.
    pub fn bind(self, rate: u32, channels: u16) -> LiveTap {
        LiveTap {
            send: self.0,
            downmix: Downmixer::new(usize::from(channels)),
            resample: Resampler::new(rate, TARGET_RATE),
            mono: Vec::new(),
            resampled: Vec::new(),
        }
    }
}

/// Converts a stream's chunks to 16 kHz mono PCM and passes each one on.
pub struct LiveTap {
    send: Box<dyn FnMut(Vec<i16>) + Send>,
    downmix: Downmixer,
    resample: Resampler,
    mono: Vec<f32>,
    resampled: Vec<f32>,
}

impl LiveTap {
    pub fn push(&mut self, interleaved: &[f32]) {
        self.mono.clear();
        self.resampled.clear();
        self.downmix.push(interleaved, &mut self.mono);
        self.resample.push(&self.mono, &mut self.resampled);
        if !self.resampled.is_empty() {
            (self.send)(crate::wav::to_i16(&self.resampled));
        }
    }
}

/// Seconds of audio the queue holds while the socket is not ready; more
/// means the connection is too slow to keep up, and the dictation goes
/// through the batch model instead.
pub const QUEUE_SECS: usize = 30;

/// PCM waiting to be sent, in arrival order, cut into 100 ms frames.
#[derive(Debug)]
pub struct PcmQueue {
    samples: VecDeque<i16>,
    cap: usize,
    overflowed: bool,
}

impl Default for PcmQueue {
    fn default() -> Self {
        PcmQueue::with_capacity(QUEUE_SECS * TARGET_RATE as usize)
    }
}

impl PcmQueue {
    pub fn with_capacity(cap: usize) -> PcmQueue {
        PcmQueue { samples: VecDeque::new(), cap, overflowed: false }
    }

    /// Queues `pcm`; past the capacity it is dropped and the queue marked
    /// overflowed for good (a gap would corrupt the transcript).
    pub fn push(&mut self, pcm: &[i16]) {
        if self.overflowed || self.samples.len() + pcm.len() > self.cap {
            self.overflowed = true;
            return;
        }
        self.samples.extend(pcm);
    }

    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// The oldest full frame.
    pub fn frame(&mut self) -> Option<Vec<i16>> {
        (self.samples.len() >= FRAME_SAMPLES).then(|| self.samples.drain(..FRAME_SAMPLES).collect())
    }

    /// Whatever is left (a final partial frame).
    pub fn rest(&mut self) -> Option<Vec<i16>> {
        (!self.samples.is_empty()).then(|| self.samples.drain(..).collect())
    }
}

/// The 20 ms frames [`SilenceGate`] measures, at 16 kHz.
const GATE_FRAME: usize = TARGET_RATE as usize / 50;

/// Follows 16 kHz PCM as it arrives until it would pass a [`SilenceGate`].
/// A live session sends nothing before then, so a dictation the gate turns
/// down on release has reached no server.
#[derive(Debug, Clone)]
pub struct VoiceGate {
    gate: SilenceGate,
    samples: u64,
    voiced_ms: u32,
    frame: Vec<f32>,
}

impl VoiceGate {
    pub fn new(gate: SilenceGate) -> VoiceGate {
        VoiceGate { gate, samples: 0, voiced_ms: 0, frame: Vec::with_capacity(GATE_FRAME) }
    }

    pub fn push(&mut self, pcm: &[i16]) {
        if self.open() {
            return;
        }
        self.samples += pcm.len() as u64;
        for &sample in pcm {
            self.frame.push(f32::from(sample) / 32768.0);
            if self.frame.len() == GATE_FRAME {
                if rms_dbfs(&self.frame) > self.gate.threshold_dbfs {
                    self.voiced_ms += 20;
                }
                self.frame.clear();
            }
        }
    }

    /// Long enough and voiced enough; stays open once it is.
    pub fn open(&self) -> bool {
        self.samples * 1000 >= u64::from(self.gate.min_duration_ms) * u64::from(TARGET_RATE)
            && self.voiced_ms >= self.gate.min_voiced_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_voice_gate_opens_on_enough_speech_and_stays_open() {
        let mut gate = VoiceGate::new(SilenceGate::default());
        gate.push(&[0; 16_000]);
        assert!(!gate.open(), "a second of silence");
        let tone: Vec<i16> = (0..3200).map(|i| if i % 20 < 10 { 3000 } else { -3000 }).collect();
        gate.push(&tone[..2000]);
        assert!(!gate.open(), "125 ms of speech is not enough");
        gate.push(&tone[2000..]);
        assert!(gate.open());
        gate.push(&[0; 16_000]);
        assert!(gate.open());
        let mut short = VoiceGate::new(SilenceGate::default());
        short.push(&tone);
        assert!(!short.open(), "shorter than the minimum length");
        short.push(&[0; 2400]);
        assert!(short.open());
    }
    use crate::wav::{downmix, resample};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn streaming_resample_matches_the_whole_recording(
            input in proptest::collection::vec(-1.0f32..1.0, 0..4000),
            cuts in proptest::collection::vec(1usize..700, 1..20),
            from in prop_oneof![Just(48_000u32), Just(44_100), Just(16_000), Just(8_000), Just(22_050)],
        ) {
            let whole = resample(&input, from, TARGET_RATE);
            let mut streaming = Resampler::new(from, TARGET_RATE);
            let mut out = Vec::new();
            let mut rest = &input[..];
            for cut in cuts.iter().cycle() {
                if rest.is_empty() { break; }
                let (head, tail) = rest.split_at((*cut).min(rest.len()));
                streaming.push(head, &mut out);
                rest = tail;
            }
            // The stream may hold back the last few samples a later chunk
            // would complete; everything it emitted matches.
            prop_assert!(whole.len() >= out.len() && whole.len() - out.len() <= 3);
            for (a, b) in out.iter().zip(&whole) {
                prop_assert!((a - b).abs() < 1e-5);
            }
        }

        #[test]
        fn the_queue_keeps_order_and_its_bound(
            chunks in proptest::collection::vec(proptest::collection::vec(any::<i16>(), 0..900), 0..40),
            cap in 1000usize..20_000,
        ) {
            let mut queue = PcmQueue::with_capacity(cap);
            let mut sent: Vec<i16> = Vec::new();
            let mut expected: Vec<i16> = Vec::new();
            for chunk in &chunks {
                let fits = !queue.overflowed() && queue.len() + chunk.len() <= cap;
                queue.push(chunk);
                if fits { expected.extend(chunk); }
                prop_assert!(queue.len() <= cap);
                while let Some(frame) = queue.frame() {
                    prop_assert_eq!(frame.len(), FRAME_SAMPLES);
                    sent.extend(frame);
                }
            }
            sent.extend(queue.rest().unwrap_or_default());
            prop_assert!(queue.is_empty());
            // Order kept, and once full nothing later sneaks in after a gap.
            prop_assert!(expected.starts_with(&sent) && sent.len() == expected.len());
        }
    }

    #[test]
    fn an_overflow_is_permanent() {
        let mut queue = PcmQueue::with_capacity(4);
        queue.push(&[1, 2, 3]);
        queue.push(&[4, 5]);
        queue.push(&[6]);
        assert!(queue.overflowed());
        assert_eq!(queue.rest(), Some(vec![1, 2, 3]));
    }

    #[test]
    fn chunked_downmix_follows_the_strongest_channel_like_the_whole_recording() {
        // Opposite polarity: the average cancels, so the strongest channel wins.
        let frames: Vec<f32> =
            (0..400).flat_map(|n| [0.5 * (n as f32 / 7.0).sin(), -0.5 * (n as f32 / 7.0).sin()]).collect();
        let mut mixer = Downmixer::new(2);
        let mut out = Vec::new();
        for chunk in frames.chunks(80) {
            mixer.push(chunk, &mut out);
        }
        assert_eq!(out, downmix(&frames, 2));
        let mut mono = Vec::new();
        Downmixer::new(1).push(&[f32::NAN, 2.0, -0.25], &mut mono);
        assert_eq!(mono, vec![0.0, 1.0, -0.25]);
    }

    #[test]
    fn a_tap_converts_48k_stereo_to_16k_pcm() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut tap = LiveSink::new(move |pcm| tx.send(pcm).unwrap()).bind(48_000, 2);
        tap.push(&vec![0.5; 2 * 4800]);
        let pcm: Vec<i16> = rx.try_iter().flatten().collect();
        assert!((1598..=1600).contains(&pcm.len()), "100 ms at 16 kHz, got {}", pcm.len());
        assert!(pcm.iter().all(|s| *s == 16_384));
    }
}

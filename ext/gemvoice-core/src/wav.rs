//! Sample processing for dictation audio: safe downmix to mono, resampling to
//! 16 kHz, level metering in dBFS, silence detection and 16-bit PCM WAV
//! encoding/decoding.
//!
//! Everything here is pure and allocation-bounded so the capture callback and
//! the tests can use it without touching any device.

use thiserror::Error;

/// Sample rate Gemini receives from dictation.
pub const TARGET_RATE: u32 = 16_000;

/// Level reported for digital silence.
pub const FLOOR_DBFS: f32 = -100.0;

/// Size of the canonical RIFF/WAVE header written by [`encode_wav`].
pub const WAV_HEADER_LEN: usize = 44;

/// Errors from [`decode_wav`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum WavError {
    #[error("not a RIFF/WAVE file")]
    NotWave,
    #[error("unsupported WAV format: {0}")]
    Unsupported(String),
    #[error("truncated WAV data")]
    Truncated,
}

/// Format of a decoded WAV file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
}

/// Downmixes interleaved frames to mono without phase cancellation.
///
/// Multi-channel USB arrays such as the reSpeaker XVF3800 expose a processed
/// beam on one channel and a different signal (or silence) on the others, and
/// stereo condensers such as the Blue Yeti X can carry channels with opposite
/// polarity. A plain average can then halve the level or cancel speech, so the
/// average is used only when it keeps at least half of the energy of the
/// strongest channel; otherwise the strongest channel is used as is.
///
/// A trailing partial frame is dropped. `channels == 0` is treated as mono.
pub fn downmix(interleaved: &[f32], channels: usize) -> Vec<f32> {
    let channels = channels.max(1);
    if channels == 1 {
        return interleaved.iter().map(|s| sanitize_sample(*s)).collect();
    }
    let frames = interleaved.len() / channels;
    let mut channel_energy = vec![0.0f64; channels];
    let mut average = Vec::with_capacity(frames);
    let mut average_energy = 0.0f64;
    for frame in interleaved.chunks_exact(channels) {
        let mut sum = 0.0f32;
        for (index, sample) in frame.iter().enumerate() {
            let sample = sanitize_sample(*sample);
            channel_energy[index] += f64::from(sample) * f64::from(sample);
            sum += sample;
        }
        let mean = sum / channels as f32;
        average_energy += f64::from(mean) * f64::from(mean);
        average.push(mean);
    }
    let (strongest, strongest_energy) = channel_energy.iter().copied().enumerate().fold(
        (0, 0.0),
        |best, (index, energy)| {
            if energy > best.1 { (index, energy) } else { best }
        },
    );
    if strongest_energy <= 0.0 || average_energy >= strongest_energy * 0.5 {
        return average;
    }
    interleaved.chunks_exact(channels).map(|frame| sanitize_sample(frame[strongest])).collect()
}

/// Reuse the capture allocation for mono devices instead of making a
/// second full recording at Stop. Multi-channel selection needs all frames.
pub(crate) fn downmix_owned(mut input: Vec<f32>, channels: usize) -> Vec<f32> {
    if channels > 1 {
        return downmix(&input, channels);
    }
    input.iter_mut().for_each(|s| *s = sanitize_sample(*s));
    input
}

/// Replaces NaN/inf with silence and clamps to [-1, 1].
fn sanitize_sample(sample: f32) -> f32 {
    if sample.is_finite() { sample.clamp(-1.0, 1.0) } else { 0.0 }
}

/// Resamples mono audio with linear interpolation, averaging the covered
/// input span when downsampling so high frequencies do not alias.
pub fn resample(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    let mut out = Vec::with_capacity(resampled_len(input.len(), from_rate, to_rate));
    resample_each(input, from_rate, to_rate, |sample| out.push(sample));
    out
}

/// Number of samples `resample` produces.
fn resampled_len(input_len: usize, from_rate: u32, to_rate: u32) -> usize {
    if input_len == 0 || from_rate == 0 || to_rate == 0 {
        return 0;
    }
    if from_rate == to_rate {
        return input_len;
    }
    let ratio = f64::from(from_rate) / f64::from(to_rate);
    ((input_len as f64) / ratio).floor() as usize
}

/// Streams the resampled samples to `emit` without building an intermediate buffer.
fn resample_each(input: &[f32], from_rate: u32, to_rate: u32, mut emit: impl FnMut(f32)) {
    if input.is_empty() || from_rate == 0 || to_rate == 0 {
        return;
    }
    if from_rate == to_rate {
        input.iter().for_each(|s| emit(*s));
        return;
    }
    let ratio = f64::from(from_rate) / f64::from(to_rate);
    let out_len = resampled_len(input.len(), from_rate, to_rate);
    let last = input.len() - 1;
    for index in 0..out_len {
        let position = index as f64 * ratio;
        let sample = if ratio > 1.0 {
            let start = position.floor() as usize;
            let end = ((position + ratio).ceil() as usize).min(input.len()).max(start + 1);
            let span = &input[start.min(last)..end];
            span.iter().map(|s| f64::from(*s)).sum::<f64>() / span.len() as f64
        } else {
            let base = position.floor() as usize;
            let frac = position - base as f64;
            let a = f64::from(input[base.min(last)]);
            let b = f64::from(input[(base + 1).min(last)]);
            a + (b - a) * frac
        };
        emit(sample as f32);
    }
}

/// Converts float samples to 16-bit PCM with clamping and rounding.
pub fn to_i16(samples: &[f32]) -> Vec<i16> {
    samples.iter().map(|s| pcm16(*s)).collect()
}

fn pcm16(sample: f32) -> i16 {
    (sanitize_sample(sample) * f32::from(i16::MAX)).round() as i16
}

/// RMS level of `samples` in dBFS, floored at [`FLOOR_DBFS`].
pub fn rms_dbfs(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return FLOOR_DBFS;
    }
    let energy: f64 = samples
        .iter()
        .map(|s| {
            let s = f64::from(sanitize_sample(*s));
            s * s
        })
        .sum();
    amplitude_to_dbfs((energy / samples.len() as f64).sqrt())
}

/// Peak level of `samples` in dBFS, floored at [`FLOOR_DBFS`].
pub fn peak_dbfs(samples: &[f32]) -> f32 {
    let peak = samples.iter().map(|s| f64::from(sanitize_sample(*s).abs())).fold(0.0, f64::max);
    amplitude_to_dbfs(peak)
}

fn amplitude_to_dbfs(amplitude: f64) -> f32 {
    if amplitude <= 0.0 {
        return FLOOR_DBFS;
    }
    ((20.0 * amplitude.log10()) as f32).max(FLOOR_DBFS)
}

/// Thresholds for rejecting recordings that contain no speech.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SilenceGate {
    /// A 20 ms frame counts as voiced above this RMS level.
    pub threshold_dbfs: f32,
    /// Minimum voiced time for the recording to be sent.
    pub min_voiced_ms: u32,
    /// Minimum total length for the recording to be sent.
    pub min_duration_ms: u32,
}

impl Default for SilenceGate {
    fn default() -> Self {
        SilenceGate { threshold_dbfs: -50.0, min_voiced_ms: 150, min_duration_ms: 300 }
    }
}

/// Why a recording was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    TooShort,
    Silent,
}

impl SilenceGate {
    /// Checks mono audio at `rate`; `Ok` carries the voiced milliseconds.
    pub fn check(&self, samples: &[f32], rate: u32) -> Result<u32, Rejection> {
        if rate == 0 {
            return Err(Rejection::TooShort);
        }
        let duration_ms = (samples.len() as u64 * 1000 / u64::from(rate)) as u32;
        if duration_ms < self.min_duration_ms {
            return Err(Rejection::TooShort);
        }
        let frame = (rate as usize / 50).max(1);
        let voiced_frames = samples.chunks(frame).filter(|chunk| rms_dbfs(chunk) > self.threshold_dbfs).count() as u32;
        let voiced_ms = voiced_frames * 20;
        if voiced_ms < self.min_voiced_ms { Err(Rejection::Silent) } else { Ok(voiced_ms) }
    }
}

/// Encodes 16-bit PCM samples as a canonical WAV file.
pub fn encode_wav(samples: &[i16], sample_rate: u32, channels: u16) -> Vec<u8> {
    let mut out = wav_header(samples.len(), sample_rate, channels);
    out.reserve(samples.len() * 2);
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// The 44-byte header for `sample_count` 16-bit samples, with room reserved for the data.
fn wav_header(sample_count: usize, sample_rate: u32, channels: u16) -> Vec<u8> {
    let channels = channels.max(1);
    let data_len = (sample_count * 2) as u32;
    let block_align = channels * 2;
    let byte_rate = sample_rate * u32::from(block_align);
    let mut out = Vec::with_capacity(WAV_HEADER_LEN + sample_count * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out
}

/// Turns captured mono float audio at `rate` into the 16 kHz mono WAV that
/// dictation uploads.
pub fn dictation_wav(mono: &[f32], rate: u32) -> Vec<u8> {
    let mut out = wav_header(resampled_len(mono.len(), rate, TARGET_RATE), TARGET_RATE, 1);
    let mut emit = |sample| out.extend_from_slice(&pcm16(sample).to_le_bytes());
    if rate == TARGET_RATE * 3 {
        // 48 kHz: exactly three input samples per output, no fractional
        // positions or variable-length spans. Preserve the f64 sum order.
        for &[a, b, c] in mono.as_chunks::<3>().0 {
            emit(((f64::from(a) + f64::from(b) + f64::from(c)) / 3.0) as f32);
        }
    } else {
        resample_each(mono, rate, TARGET_RATE, emit);
    }
    out
}

/// Decodes a 16-bit PCM WAV file, skipping unknown chunks.
pub fn decode_wav(bytes: &[u8]) -> Result<(WavInfo, Vec<i16>), WavError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WavError::NotWave);
    }
    let mut info = None;
    let mut cursor = 12usize;
    while cursor + 8 <= bytes.len() {
        let id = &bytes[cursor..cursor + 4];
        let len = u32::from_le_bytes(read4(bytes, cursor + 4)) as usize;
        let body_start = cursor + 8;
        let body_end = body_start.checked_add(len).ok_or(WavError::Truncated)?;
        if id == b"fmt " {
            if len < 16 || body_end > bytes.len() {
                return Err(WavError::Truncated);
            }
            let format = u16::from_le_bytes([bytes[body_start], bytes[body_start + 1]]);
            let channels = u16::from_le_bytes([bytes[body_start + 2], bytes[body_start + 3]]);
            let sample_rate = u32::from_le_bytes(read4(bytes, body_start + 4));
            let bits = u16::from_le_bytes([bytes[body_start + 14], bytes[body_start + 15]]);
            if format != 1 || bits != 16 || channels == 0 {
                return Err(WavError::Unsupported(format!("format {format}, {bits} bits, {channels} channels")));
            }
            info = Some(WavInfo { sample_rate, channels, bits_per_sample: bits });
        } else if id == b"data" {
            let info = info.ok_or(WavError::Unsupported("data before fmt".into()))?;
            let end = body_end.min(bytes.len());
            if end < body_end && len != u32::MAX as usize {
                return Err(WavError::Truncated);
            }
            let samples =
                bytes[body_start..end].as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair)).collect();
            return Ok((info, samples));
        }
        cursor = body_end + (len & 1);
    }
    Err(WavError::Truncated)
}

fn read4(bytes: &[u8], at: usize) -> [u8; 4] {
    [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]
}

/// Duration in milliseconds of `samples` mono samples at `rate`.
pub fn duration_ms(samples: usize, rate: u32) -> u64 {
    if rate == 0 { 0 } else { samples as u64 * 1000 / u64::from(rate) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn sine(freq: f32, rate: u32, ms: u32, amplitude: f32) -> Vec<f32> {
        let n = (rate as u64 * u64::from(ms) / 1000) as usize;
        (0..n).map(|i| amplitude * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin()).collect()
    }

    #[test]
    fn header_is_canonical() {
        let wav = encode_wav(&[0, 1, -1], 16_000, 1);
        assert_eq!(wav.len(), WAV_HEADER_LEN + 6);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(read4(&wav, 4)), 36 + 6);
        assert_eq!(u32::from_le_bytes(read4(&wav, 24)), 16_000);
        assert_eq!(u32::from_le_bytes(read4(&wav, 28)), 32_000);
    }

    #[test]
    fn inverted_stereo_does_not_cancel() {
        let left = sine(440.0, 48_000, 100, 0.5);
        let interleaved: Vec<f32> = left.iter().flat_map(|s| [*s, -*s]).collect();
        let mono = downmix(&interleaved, 2);
        assert!(rms_dbfs(&mono) > -10.0, "level {}", rms_dbfs(&mono));
    }

    #[test]
    fn beam_channel_survives_silent_siblings() {
        let beam = sine(300.0, 16_000, 100, 0.4);
        let interleaved: Vec<f32> = beam.iter().flat_map(|s| [0.0, *s, 0.0, 0.0]).collect();
        let mono = downmix(&interleaved, 4);
        assert!((rms_dbfs(&mono) - rms_dbfs(&beam)).abs() < 0.01);
    }

    #[test]
    fn silence_gate_rejects_silence_and_short_clips() {
        let gate = SilenceGate::default();
        assert_eq!(gate.check(&vec![0.0; 16_000], 16_000), Err(Rejection::Silent));
        assert_eq!(gate.check(&sine(200.0, 16_000, 100, 0.5), 16_000), Err(Rejection::TooShort));
        assert!(gate.check(&sine(200.0, 16_000, 800, 0.3), 16_000).is_ok());
    }

    #[test]
    fn resample_48k_to_16k_keeps_length_and_level() {
        let tone = sine(440.0, 48_000, 1000, 0.5);
        let out = resample(&tone, 48_000, 16_000);
        assert_eq!(out.len(), 16_000);
        assert!((rms_dbfs(&out) - rms_dbfs(&tone)).abs() < 1.0);
    }

    #[test]
    fn mono_capture_reuses_its_storage_and_sanitizes_non_finite_samples() {
        let input = vec![f32::NAN, 2.0, -2.0, 0.25];
        let ptr = input.as_ptr();
        let output = downmix_owned(input, 1);
        assert_eq!(output.as_ptr(), ptr);
        assert_eq!(output, [0.0, 1.0, -1.0, 0.25]);
    }

    #[test]
    fn decode_skips_unknown_chunks() {
        let mut wav = encode_wav(&[5, -5], 8_000, 1);
        let list = b"LIST\x04\x00\x00\x00abcd";
        wav.splice(36..36, list.iter().copied());
        let (info, samples) = decode_wav(&wav).unwrap();
        assert_eq!(info.sample_rate, 8_000);
        assert_eq!(samples, vec![5, -5]);
    }

    proptest! {
        #[test]
        fn wav_roundtrip(samples in proptest::collection::vec(any::<i16>(), 0..2048),
                         rate in 8_000u32..96_000, channels in 1u16..4) {
            let wav = encode_wav(&samples, rate, channels);
            prop_assert_eq!(wav.len(), WAV_HEADER_LEN + samples.len() * 2);
            let (info, decoded) = decode_wav(&wav).unwrap();
            prop_assert_eq!(info, WavInfo { sample_rate: rate, channels, bits_per_sample: 16 });
            prop_assert_eq!(decoded, samples);
        }

        #[test]
        fn decode_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _ = decode_wav(&bytes);
        }

        #[test]
        fn fused_dictation_wav_matches_the_staged_pipeline(
            samples in proptest::collection::vec(-1.5f32..1.5, 0..4096),
            rate in prop_oneof![Just(16_000u32), Just(44_100), Just(48_000), Just(8_000), 8_000u32..96_000],
        ) {
            let staged = encode_wav(&to_i16(&resample(&samples, rate, TARGET_RATE)), TARGET_RATE, 1);
            prop_assert_eq!(dictation_wav(&samples, rate), staged);
        }

        #[test]
        fn to_i16_is_bounded_and_monotonic(a in -4.0f32..4.0, b in -4.0f32..4.0) {
            let out = to_i16(&[a, b, f32::NAN, f32::INFINITY]);
            prop_assert!(out[2] == 0 && out[3] == 0);
            if a <= b { prop_assert!(out[0] <= out[1]); }
        }

        #[test]
        fn downmix_frame_count_and_range(samples in proptest::collection::vec(-2.0f32..2.0, 0..512),
                                         channels in 0usize..8) {
            let mono = downmix(&samples, channels);
            prop_assert_eq!(&mono, &downmix_owned(samples.clone(), channels));
            prop_assert_eq!(mono.len(), samples.len() / channels.max(1));
            prop_assert!(mono.iter().all(|s| s.is_finite() && (-1.0..=1.0).contains(s)));
        }

        #[test]
        fn downmix_keeps_half_of_strongest_energy(samples in proptest::collection::vec(-1.0f32..1.0, 2..512)) {
            let mono = downmix(&samples, 2);
            let mono_energy: f64 = mono.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
            let strongest = (0..2).map(|c| samples.as_chunks::<2>().0.iter().map(|f| f64::from(f[c]) * f64::from(f[c])).sum::<f64>())
                .fold(0.0, f64::max);
            prop_assert!(mono_energy + 1e-9 >= strongest * 0.5 - 1e-6);
        }

        #[test]
        fn resample_length_matches_ratio(len in 0usize..4096, from in 8_000u32..96_000, to in 8_000u32..48_000) {
            let input = vec![0.25f32; len];
            let out = resample(&input, from, to);
            let expected = if from == to { len } else { (len as f64 * f64::from(to) / f64::from(from)).floor() as usize };
            prop_assert!(out.len().abs_diff(expected) <= 1);
            prop_assert!(out.iter().all(|s| (s - 0.25).abs() < 1e-5));
        }

        #[test]
        fn levels_are_bounded(samples in proptest::collection::vec(-1.0f32..1.0, 0..512)) {
            let rms = rms_dbfs(&samples);
            let peak = peak_dbfs(&samples);
            prop_assert!((FLOOR_DBFS..=0.01).contains(&rms));
            prop_assert!(rms <= peak + 0.01);
        }
    }
}

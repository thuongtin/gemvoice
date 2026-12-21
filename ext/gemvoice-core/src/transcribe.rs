//! File transcription shared by the CLI and the app: picks the MIME type,
//! measures latency, prices the call, and renders TXT, SRT and JSON exports.

use std::io::Read;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde::Serialize;

use crate::gemini::client::mime_for_extension;
use crate::gemini::cost::{AUDIO_TOKENS_PER_SECOND, PRICING};
use crate::gemini::response::format_timestamp;
use crate::gemini::{Client, GeminiError, MODEL, Mode, Progress, Segment, TranscribeOptions, Transcript, Word};
use crate::history::{EntryKind, HistoryEntry, Transport};
use crate::sounds_like::Corrections;

/// Extensions the file picker offers.
pub const FILE_EXTENSIONS: [&str; 7] = ["wav", "m4a", "mp3", "flac", "ogg", "mp4", "mov"];

/// Gemini's finish reason when the output limit cut the transcript short.
pub const MAX_TOKENS: &str = "MAX_TOKENS";

/// A finished transcription with its measurements.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub text: String,
    pub mode: Mode,
    pub model: String,
    pub language_code: Option<String>,
    pub duration_ms: u64,
    pub latency_ms: u64,
    pub audio_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub segments: Vec<Segment>,
    /// Gemini stopped at its output limit (`MAX_TOKENS`): speech is missing
    /// from the end of the transcript.
    pub truncated: bool,
    pub transport: Transport,
}

impl Outcome {
    /// Builds an outcome; `duration_ms` falls back to the audio token count.
    pub fn new(transcript: Transcript, mode: Mode, duration_ms: Option<u64>, latency_ms: u64) -> Outcome {
        let usage = transcript.usage;
        let audio_tokens = if usage.audio_tokens > 0 { usage.audio_tokens } else { usage.prompt_tokens };
        let estimated = (audio_tokens as f64 / AUDIO_TOKENS_PER_SECOND * 1000.0).round() as u64;
        let truncated = transcript.finish_reason.as_deref() == Some(MAX_TOKENS);
        Outcome {
            text: transcript.text,
            mode,
            model: transcript.model_version.unwrap_or_else(|| MODEL.to_owned()),
            language_code: transcript.language_code,
            duration_ms: duration_ms.unwrap_or(estimated),
            latency_ms,
            audio_tokens,
            output_tokens: usage.output_tokens,
            cost_usd: PRICING.cost_usd(&usage),
            segments: transcript.segments,
            truncated,
            transport: Transport::Batch,
        }
    }

    /// Applies "sounds like" corrections to the text and every segment,
    /// its timed words included (a spelling spanning several words merges
    /// them, keeping the first start and the last end); returns how many
    /// spellings were replaced in the text.
    pub fn correct(&mut self, corrections: &Corrections) -> usize {
        if corrections.is_empty() {
            return 0;
        }
        for segment in &mut self.segments {
            segment.text = corrections.apply(&segment.text).text;
            let tokens: Vec<&str> = segment.words.iter().map(|w| w.word.as_str()).collect();
            let words = corrections
                .apply_tokens(&tokens)
                .into_iter()
                .map(|(range, word)| Word {
                    word,
                    start_ms: segment.words[range.start].start_ms,
                    end_ms: segment.words[range.end - 1].end_ms,
                })
                .collect();
            segment.words = words;
        }
        let corrected = corrections.apply(&self.text);
        self.text = corrected.text;
        corrected.replaced
    }

    /// The history record of this outcome.
    pub fn history_entry(&self, kind: EntryKind, timestamp_ms: i64, source_name: Option<String>) -> HistoryEntry {
        HistoryEntry {
            id: String::new(),
            timestamp_ms,
            kind,
            mode: self.mode.as_str().to_owned(),
            model: self.model.clone(),
            duration_ms: self.duration_ms,
            latency_ms: self.latency_ms,
            audio_tokens: self.audio_tokens,
            output_tokens: self.output_tokens,
            cost_usd: self.cost_usd,
            transcript: self.text.clone(),
            language_code: self.language_code.clone(),
            source_name,
            truncated: self.truncated,
            transport: self.transport,
        }
    }
}

/// Video containers whose audio track is extracted before upload: the model
/// returns an empty transcript for `video/*` input.
pub const VIDEO_EXTENSIONS: [&str; 3] = ["mp4", "m4v", "mov"];

/// MIME type of an audio path by extension.
pub fn mime_for_path(path: &Path) -> Result<&'static str, GeminiError> {
    path.extension().and_then(|e| e.to_str()).and_then(mime_for_extension).ok_or_else(|| {
        GeminiError::InvalidRequest("unsupported file type; use wav, m4a, mp3, flac, ogg, mp4 or mov".into())
    })
}

fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// A temporary file removed on drop.
struct TempAudio(std::path::PathBuf);

impl Drop for TempAudio {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Extracts the audio track of a video into 16 kHz mono WAV with Media
/// Foundation (Windows' counterpart of `afconvert`).
/// A cancel stops the decoding between samples, and the partial file goes.
#[cfg(windows)]
fn extract_audio(video: &Path, cancel: &AtomicBool) -> Result<TempAudio, GeminiError> {
    let name = format!("gemvoice-{}-{}.wav", std::process::id(), crate::storage::now_ms());
    let out = TempAudio(std::env::temp_dir().join(name));
    let cancelled = || cancel.load(std::sync::atomic::Ordering::Relaxed);
    crate::platform::media::extract_wav(video, &out.0, &cancelled).map_err(|e| {
        if cancelled() {
            GeminiError::Cancelled
        } else {
            GeminiError::InvalidRequest(format!("the video's audio could not be read: {e}"))
        }
    })?;
    Ok(out)
}

/// Extracts the audio track of a video into mono AAC with `afconvert`.
/// A cancel ends the conversion, and the partial file goes.
#[cfg(not(windows))]
fn extract_audio(video: &Path, cancel: &AtomicBool) -> Result<TempAudio, GeminiError> {
    let name = format!("gemvoice-{}-{}.m4a", std::process::id(), crate::storage::now_ms());
    let out = TempAudio(std::env::temp_dir().join(name));
    let mut command = std::process::Command::new("/usr/bin/afconvert");
    command
        .args(["-f", "m4af", "-d", "aac", "-c", "1", "-b", "64000"])
        .arg(video)
        .arg(&out.0)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if !run_cancellable(&mut command, cancel)? {
        return Err(GeminiError::InvalidRequest("the video has no readable audio track".into()));
    }
    Ok(out)
}

/// Runs `command` to its end, or kills it when `cancel` is set. True when it
/// succeeded.
#[cfg(not(windows))]
fn run_cancellable(command: &mut std::process::Command, cancel: &AtomicBool) -> Result<bool, GeminiError> {
    let failed = |e: std::io::Error| GeminiError::Io(format!("afconvert: {e}"));
    let mut child = command.spawn().map_err(failed)?;
    loop {
        if let Some(status) = child.try_wait().map_err(failed)? {
            return Ok(status.success());
        }
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(GeminiError::Cancelled);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Duration of a PCM WAV file from its header only.
pub fn wav_header_duration_ms(path: &Path) -> Option<u64> {
    let mut head = Vec::with_capacity(4096);
    std::fs::File::open(path).ok()?.take(4096).read_to_end(&mut head).ok()?;
    if head.len() < 12 || &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12;
    let mut byte_rate = None;
    while pos + 8 <= head.len() {
        let id = &head[pos..pos + 4];
        let size = u32::from_le_bytes(head[pos + 4..pos + 8].try_into().ok()?) as u64;
        if id == b"fmt " && pos + 20 <= head.len() {
            byte_rate = Some(u32::from_le_bytes(head[pos + 16..pos + 20].try_into().ok()?) as u64);
        } else if id == b"data" {
            let file_len = std::fs::metadata(path).ok()?.len();
            let available = file_len.saturating_sub(pos as u64 + 8);
            let rate = byte_rate.filter(|r| *r > 0)?;
            return Some(size.min(available) * 1000 / rate);
        }
        pos += 8 + size as usize + (size as usize & 1);
    }
    None
}

/// Largest WAV file checked for silence before upload; bigger files are sent
/// as they are rather than read into memory.
const SILENCE_CHECK_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Refuses a 16-bit PCM WAV file with no speech, so it is never billed.
/// Formats the decoder does not read are left to the model.
fn reject_silent_wav(path: &Path) -> Result<(), GeminiError> {
    let small = std::fs::metadata(path).is_ok_and(|m| m.len() <= SILENCE_CHECK_MAX_BYTES);
    if !small {
        return Ok(());
    }
    let bytes = std::fs::read(path).map_err(|e| GeminiError::Io(e.to_string()))?;
    let Ok((info, samples)) = crate::wav::decode_wav(&bytes) else {
        return Ok(());
    };
    let floats: Vec<f32> = samples.iter().map(|s| f32::from(*s) / 32768.0).collect();
    let mono = crate::wav::downmix(&floats, usize::from(info.channels));
    match crate::wav::SilenceGate::default().check(&mono, info.sample_rate) {
        Ok(_) => Ok(()),
        Err(crate::wav::Rejection::TooShort) => Err(GeminiError::NoSpeech("the audio is too short".into())),
        Err(crate::wav::Rejection::Silent) => Err(GeminiError::NoSpeech("the audio is silent".into())),
    }
}

/// Transcribes a file on disk.
pub fn transcribe_path(
    client: &Client,
    path: &Path,
    options: &TranscribeOptions,
    cancel: &AtomicBool,
    progress: Progress<'_>,
) -> Result<Outcome, GeminiError> {
    let started = Instant::now();
    let extracted = if is_video(path) {
        progress("Extracting audio");
        Some(extract_audio(path, cancel)?)
    } else {
        None
    };
    let audio = extracted.as_ref().map_or(path, |t| t.0.as_path());
    let mime = mime_for_path(audio)?;
    if mime == "audio/wav" {
        reject_silent_wav(audio)?;
    }
    let transcript = client.transcribe_file(audio, mime, options, cancel, progress)?;
    let latency = started.elapsed().as_millis() as u64;
    let duration = if mime == "audio/wav" { wav_header_duration_ms(audio) } else { None };
    Ok(Outcome::new(transcript, options.mode, duration, latency))
}

/// SubRip subtitles: one cue per segment, timed by its words. A segment
/// without word timings fills the gap between its timed neighbors; when no
/// segment has any (vocabulary mode), the whole file is one cue.
pub fn to_srt(outcome: &Outcome) -> String {
    let mut cues: Vec<(u64, u64, String)> = Vec::new();
    // Whether the last cue is untimed, so it still ends where the next begins.
    let mut open = false;
    for segment in &outcome.segments {
        let text = match &segment.speaker {
            Some(speaker) => format!("{speaker}: {}", segment.text.trim()),
            None => segment.text.trim().to_owned(),
        };
        if text.is_empty() {
            continue;
        }
        if let (Some(first), Some(last)) = (segment.words.first(), segment.words.last()) {
            if let Some(gap) = cues.last_mut().filter(|_| open) {
                gap.1 = first.start_ms.max(gap.0);
            }
            cues.push((first.start_ms, last.end_ms.max(first.start_ms), text));
            open = false;
        } else if let Some(gap) = cues.last_mut().filter(|_| open) {
            gap.2.push('\n');
            gap.2.push_str(&text);
        } else {
            let start = cues.last().map_or(0, |cue| cue.1);
            cues.push((start, outcome.duration_ms.max(start), text));
            open = true;
        }
    }
    cues.iter()
        .enumerate()
        .map(|(i, (start, end, text))| format!("{}\n{} --> {}\n{}\n", i + 1, srt_time(*start), srt_time(*end), text))
        .collect::<Vec<_>>()
        .join("\n")
}

fn srt_time(ms: u64) -> String {
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// Plain text with `[mm:ss]` stamps per speaker turn when timings exist.
pub fn to_text(outcome: &Outcome) -> String {
    let timed = outcome.segments.iter().any(|s| !s.words.is_empty());
    if !timed {
        return outcome.text.clone();
    }
    outcome
        .segments
        .iter()
        .map(|s| {
            let stamp = s.words.first().map(|w| format!("[{}] ", format_timestamp(w.start_ms))).unwrap_or_default();
            match &s.speaker {
                Some(speaker) => format!("{stamp}{speaker}: {}", s.text.trim()),
                None => format!("{stamp}{}", s.text.trim()),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gemini::Usage;

    fn outcome_with(segments: Vec<Segment>, finish_reason: Option<&str>) -> Outcome {
        let transcript = Transcript {
            text: "hello world".into(),
            segments,
            language_code: Some("en".into()),
            usage: Usage { prompt_tokens: 51, audio_tokens: 50, output_tokens: 4 },
            finish_reason: finish_reason.map(str::to_owned),
            model_version: None,
        };
        Outcome::new(transcript, Mode::Diarization, None, 900)
    }

    fn outcome(segments: Vec<Segment>) -> Outcome {
        outcome_with(segments, None)
    }

    #[test]
    fn output_limit_marks_the_outcome_truncated() {
        assert!(outcome_with(vec![], Some("MAX_TOKENS")).truncated);
        assert!(!outcome_with(vec![], Some("STOP")).truncated);
        assert!(!outcome(vec![]).truncated);
        let json = serde_json::to_value(outcome_with(vec![], Some("MAX_TOKENS"))).unwrap();
        assert_eq!(json["truncated"], true);
    }

    #[test]
    fn corrections_reach_the_timed_words() {
        let words = vec![
            Word { word: "Cooper".into(), start_ms: 0, end_ms: 300 },
            Word { word: "Netties".into(), start_ms: 310, end_ms: 700 },
            Word { word: "Orka.".into(), start_ms: 800, end_ms: 1_100 },
        ];
        let mut o = outcome(vec![Segment { speaker: None, text: "Cooper Netties Orka.".into(), words }]);
        let spellings = (vec!["Cooper Netties".to_owned()], vec!["Orka".to_owned()]);
        let corrections = Corrections::new([("Kubernetes", spellings.0.as_slice()), ("Orca", spellings.1.as_slice())]);
        o.correct(&corrections);
        let segment = &o.segments[0];
        assert_eq!(segment.text, "Kubernetes Orca.");
        assert_eq!(
            segment.words,
            vec![
                Word { word: "Kubernetes".into(), start_ms: 0, end_ms: 700 },
                Word { word: "Orca.".into(), start_ms: 800, end_ms: 1_100 },
            ]
        );
    }

    #[test]
    fn duration_falls_back_to_tokens() {
        let o = outcome(vec![]);
        assert_eq!(o.duration_ms, 2000);
        assert_eq!(o.model, MODEL);
        assert!(o.cost_usd > 0.0);
    }

    #[test]
    fn srt_and_text() {
        let words = vec![
            Word { word: "hello".into(), start_ms: 120, end_ms: 500 },
            Word { word: "world".into(), start_ms: 600, end_ms: 1_250 },
        ];
        let o = outcome(vec![Segment { speaker: Some("Speaker 1".into()), text: "hello world".into(), words }]);
        assert_eq!(to_srt(&o), "1\n00:00:00,120 --> 00:00:01,250\nSpeaker 1: hello world\n");
        assert!(to_text(&o).starts_with("[00:00.120] Speaker 1: hello world"));
    }

    #[cfg(not(windows))]
    #[test]
    fn a_cancel_ends_the_audio_extraction() {
        use std::process::Command;
        let running = AtomicBool::new(false);
        assert!(run_cancellable(&mut Command::new("/usr/bin/true"), &running).unwrap());
        assert!(!run_cancellable(&mut Command::new("/usr/bin/false"), &running).unwrap());
        let started = Instant::now();
        let cancelled = AtomicBool::new(true);
        let result = run_cancellable(Command::new("/bin/sleep").arg("30"), &cancelled);
        assert!(matches!(result, Err(GeminiError::Cancelled)));
        assert!(started.elapsed().as_secs() < 10);
    }

    #[test]
    fn silent_wav_is_refused_before_upload() {
        let dir = std::env::temp_dir().join(format!("gemvoice-silence-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let silent = dir.join("silent.wav");
        std::fs::write(&silent, crate::wav::encode_wav(&vec![0i16; 32_000], 16_000, 1)).unwrap();
        assert!(matches!(reject_silent_wav(&silent), Err(GeminiError::NoSpeech(_))));
        let tone: Vec<i16> = (0..32_000).map(|i| ((i as f32 * 0.1).sin() * 8000.0) as i16).collect();
        let voiced = dir.join("tone.wav");
        std::fs::write(&voiced, crate::wav::encode_wav(&tone, 16_000, 1)).unwrap();
        assert!(reject_silent_wav(&voiced).is_ok());
        let foreign = dir.join("float.wav");
        std::fs::write(&foreign, b"RIFF\0\0\0\0WAVEjunk").unwrap();
        assert!(reject_silent_wav(&foreign).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn untimed_segments_never_overlap_the_timed_ones() {
        let seg = |text: &str, times: Option<(u64, u64)>| Segment {
            speaker: None,
            text: text.into(),
            words: times.map(|(start_ms, end_ms)| Word { word: text.into(), start_ms, end_ms }).into_iter().collect(),
        };
        let mut all = outcome(vec![seg("a", None), seg("b", None)]);
        all.duration_ms = 9_000;
        assert_eq!(to_srt(&all), "1\n00:00:00,000 --> 00:00:09,000\na\nb\n");

        all.segments =
            vec![seg("a", Some((500, 1_000))), seg("b", None), seg("c", Some((3_000, 4_000))), seg("d", None)];
        let srt = to_srt(&all);
        let times: Vec<&str> = srt.lines().filter(|l| l.contains("-->")).collect();
        assert_eq!(
            times,
            [
                "00:00:00,500 --> 00:00:01,000",
                "00:00:01,000 --> 00:00:03,000",
                "00:00:03,000 --> 00:00:04,000",
                "00:00:04,000 --> 00:00:09,000",
            ]
        );
    }

    #[test]
    fn wav_header_duration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        std::fs::write(&path, crate::wav::encode_wav(&vec![0i16; 16_000 * 3], 16_000, 1)).unwrap();
        assert_eq!(wav_header_duration_ms(&path), Some(3000));
        assert_eq!(mime_for_path(&path).unwrap(), "audio/wav");
        assert!(mime_for_path(Path::new("x.txt")).is_err());
        assert!(is_video(Path::new("clip.MOV")) && !is_video(&path));
    }
}

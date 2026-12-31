//! Dictation workers. Batch sends the finished recording to
//! `gemini-transcribe-1`; live streams it to `gemini-transcribe-live-1`
//! while the user speaks and falls back to batch on the same recording
//! when the stream fails, times out or ends without text.
//!
//! The live worker never runs on the HUD, audio or dictation threads: the
//! recorder hands it PCM from the audio owner thread, the runner hands it
//! the full recording at release, and it reports one `Transcribed` result.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use serde_json::json;

use super::{Command, LiveText, Shared, observation};
use crate::ax_observe::Context;
use crate::debug_log;
use crate::field_terms;
use crate::gemini::cost::{AUDIO_TOKENS_PER_SECOND, Usage};
use crate::gemini::live::{LIVE_MODEL, LIVE_PRICING};
use crate::gemini::{GeminiError, Mode, TranscribeOptions};
use crate::history::Transport;
use crate::live_pcm::LiveSink;
use crate::live_stream::{Input, LiveStream, Stop};
use crate::platform::audio::Recording;
use crate::transcribe::Outcome;
use crate::wav::{dictation_wav, duration_ms};

/// Runs the transcription body; a panic becomes an error so the phase can
/// never stay stuck in Transcribing waiting for a result that will not come.
pub(super) fn guard(work: impl FnOnce() -> Result<Outcome, GeminiError>) -> Result<Outcome, GeminiError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| {
        debug_log::event("dictation.worker_panicked", serde_json::Value::Null);
        Err(GeminiError::Decode("internal error".into()))
    })
}

/// Transcribes a finished recording with `gemini-transcribe-1`.
pub(super) fn batch(
    shared: &Shared,
    session: u64,
    recording: Recording,
    cancel: &AtomicBool,
    context: &Context,
) -> Result<Outcome, GeminiError> {
    let preparing = Instant::now();
    let settings = shared.settings();
    let corrections = shared.corrections();
    let duration = duration_ms(recording.mono.len(), recording.sample_rate);
    let wav = dictation_wav(&recording.mono, recording.sample_rate);
    drop(recording);
    let (smart, _kind) = observation::formatting(shared, &settings, context.app.as_deref());
    let field_terms = context
        .field
        .as_deref()
        .filter(|_| settings.field_context_enabled)
        .map(field_terms::extract)
        .unwrap_or_default();
    let (vocabulary, field_terms_added) = field_terms::merge_vocabulary(shared.active_terms(), field_terms);
    let options = TranscribeOptions {
        mode: Mode::Vocabulary,
        vocabulary,
        language_codes: settings.language_codes.clone(),
        smart,
    };
    let prepared = Instant::now();
    shared.with_client(|client| {
        let acquired = Instant::now();
        debug_log::event(
            "dictation.request",
            json!({
                "session": session,
                "prepare_us": prepared.duration_since(preparing).as_micros(),
                "client_us": acquired.duration_since(prepared).as_micros(),
                "wav_bytes": wav.len(),
                "audio_ms": duration,
                "vocabulary_terms": options.vocabulary.len(),
                "field_terms": field_terms_added,
                "languages": options.language_codes,
                "smart": options.smart,
            }),
        );
        let started = Instant::now();
        let transcript = client.transcribe_inline("audio/wav", &wav, &options, cancel)?;
        let latency = started.elapsed().as_millis() as u64;
        let mut outcome = Outcome::new(transcript, Mode::Vocabulary, Some(duration), latency);
        log_corrections(session, outcome.correct(&corrections));
        Ok(outcome)
    })
}

fn log_corrections(session: u64, replaced: usize) {
    if replaced > 0 {
        debug_log::event("dictation.sounds_like", json!({ "session": session, "replaced": replaced }));
    }
}

/// Logs a dictation's result: sizes, timings and tokens, never the text.
pub(super) fn log_result(session: u64, result: &Result<Outcome, GeminiError>, local: Option<Transport>) {
    debug_log::event("dictation.result", result_fields(session, result, local));
}

fn result_fields(session: u64, result: &Result<Outcome, GeminiError>, local: Option<Transport>) -> serde_json::Value {
    let mut fields = match result {
        Ok(o) => json!({
            "session": session,
            "ok": true,
            "transport": o.transport,
            "latency_ms": o.latency_ms,
            "chars": o.text.chars().count(),
            "words": debug_log::word_count(&o.text),
            "language": o.language_code,
            "audio_tokens": o.audio_tokens,
            "output_tokens": o.output_tokens,
            "cost_usd": o.cost_usd,
            "truncated": o.truncated,
        }),
        Err(e) => json!({ "session": session, "ok": false, "error": e.code() }),
    };
    if let Some(transport) = local {
        fields["engine"] = json!("tinyasr");
        fields["transport"] = json!(transport);
    } else {
        fields["engine"] = json!("gemini");
    }
    fields
}

/// What the live worker receives: PCM, then the released recording (the
/// fallback's input) after its last PCM.
pub(super) type LiveInput = Input<Box<Released>>;

pub(super) struct Released {
    recording: Recording,
    context: Option<observation::Pending>,
}

/// The runner's end of a live worker. Dropping it without
/// [`LiveHandle::finish`] (cancel, fault, silence) ends the worker.
pub(super) struct LiveHandle {
    input: Sender<LiveInput>,
}

impl LiveHandle {
    /// Starts the worker for `session`; the sink goes to the recorder.
    pub(super) fn spawn(
        session: u64,
        shared: Arc<Shared>,
        tx: Sender<Command>,
        cancel: Arc<AtomicBool>,
        pending: observation::Pending,
    ) -> Option<(LiveHandle, LiveSink)> {
        let (input, rx) = mpsc::channel();
        let pcm = input.clone();
        let sink = LiveSink::new(move |samples| {
            let _ = pcm.send(Input::Pcm(samples));
        });
        std::thread::Builder::new()
            .name("gemvoice-live".into())
            .spawn(move || {
                let mut worker = Worker::new(session, shared, cancel, rx);
                worker.pending = Some(pending);
                let result = guard(|| worker.run());
                log_result(session, &result, None);
                let _ = tx.send(Command::Transcribed { session, result: Box::new(result) });
            })
            .ok()?;
        Some((LiveHandle { input }, sink))
    }

    pub(super) fn finish(self, recording: Recording, context: Option<observation::Pending>) {
        let _ = self.input.send(Input::End(Box::new(Released { recording, context })));
    }
}

pub(super) struct Worker {
    session: u64,
    shared: Arc<Shared>,
    cancel: Arc<AtomicBool>,
    stream: LiveStream<Box<Released>>,
    pending: Option<observation::Pending>,
    context: Context,
}

impl Worker {
    pub(super) fn new(session: u64, shared: Arc<Shared>, cancel: Arc<AtomicBool>, rx: Receiver<LiveInput>) -> Worker {
        let gate = shared.settings().silence_gate();
        Worker {
            session,
            shared,
            cancel,
            stream: LiveStream::new(rx, gate),
            pending: None,
            context: Context::default(),
        }
    }

    pub(super) fn run(&mut self) -> Result<Outcome, GeminiError> {
        let reason = match self.live() {
            Ok(outcome) => return Ok(outcome),
            Err(Stop::Cancelled) => return Err(GeminiError::Cancelled),
            Err(Stop::Fallback(reason)) => reason,
        };
        let released = self.stream.wait_end(&self.cancel).ok_or(GeminiError::Cancelled)?;
        debug_log::event(
            "live.fallback",
            json!({
                "session": self.session,
                "reason": reason,
                "frames": self.stream.frames,
                "interims": self.stream.interims,
            }),
        );
        if let Some(pending) = self.pending.take() {
            let context = pending.resolve();
            self.context.app = self.context.app.take().or(context.app);
        }
        if let Some(pending) = released.context {
            let context = pending.resolve();
            if self.context.app.is_some() && self.context.app == context.app {
                self.context.field = context.field;
            }
        }
        batch(&self.shared, self.session, released.recording, &self.cancel, &self.context)
    }

    fn live(&mut self) -> Result<Outcome, Stop> {
        let Some(client) = self.shared.preflight_client(&self.cancel) else {
            return Err(if self.cancel.load(Ordering::Acquire) {
                Stop::Cancelled
            } else {
                Stop::Fallback("missing_key")
            });
        };
        let terms = self.shared.active_terms();
        if let Some(pending) = &self.pending {
            self.context.app = pending.live_app();
        }
        if self.cancel.load(Ordering::Acquire) {
            return Err(Stop::Cancelled);
        }
        // Setup precedes the speech gate. Only an accepted recording can reach
        // batch fallback with field vocabulary; never pass it to Live.
        let (smart, _category) =
            observation::formatting(&self.shared, &self.shared.settings(), self.context.app.as_deref());
        let (session, shared) = (self.session, self.shared.clone());
        let done = self.stream.run(&client, &terms, smart, &self.cancel, |transcript| {
            let text = LiveText { text: transcript.display(), committed_chars: transcript.committed_chars() };
            shared.set_live_text(session, text);
        })?;
        // The final arrives only after the end, which carries the recording.
        let recording = self.stream.wait_end(&self.cancel).ok_or(Stop::Cancelled)?.recording;
        let duration = duration_ms(recording.mono.len(), recording.sample_rate);
        drop(recording);
        let text = done.transcript.committed();
        let usage = live_usage(done.transcript.usage(), duration, &text);
        debug_log::event(
            "live.final",
            json!({
                "session": self.session,
                "frames": self.stream.frames,
                "interims": self.stream.interims,
                "latency_ms": done.latency_ms,
                "reported_usage": done.transcript.usage() != Usage::default(),
            }),
        );
        let mut outcome = Outcome {
            text,
            mode: Mode::Vocabulary,
            model: LIVE_MODEL.to_owned(),
            language_code: None,
            duration_ms: duration,
            latency_ms: done.latency_ms,
            audio_tokens: usage.prompt_tokens.max(usage.audio_tokens),
            output_tokens: usage.output_tokens,
            cost_usd: LIVE_PRICING.cost_usd(&usage),
            segments: Vec::new(),
            truncated: false,
            transport: Transport::Live,
        };
        log_corrections(self.session, outcome.correct(&self.shared.corrections()));
        Ok(outcome)
    }
}

/// The server's `usageMetadata` when it sent one, else an estimate: audio
/// at the batch model's observed token rate and about four characters of
/// text per output token.
pub(super) fn live_usage(reported: Usage, duration_ms: u64, text: &str) -> Usage {
    if reported != Usage::default() {
        return reported;
    }
    Usage {
        prompt_tokens: (duration_ms as f64 / 1000.0 * AUDIO_TOKENS_PER_SECOND).ceil() as u64,
        audio_tokens: 0,
        output_tokens: text.chars().count().div_ceil(4) as u64,
    }
}

#[cfg(test)]
mod tests;

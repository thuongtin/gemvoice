//! Local dictations use the same completion command, History and delivery as
//! Gemini, but have neither a client preflight nor a cloud fallback.
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use super::{Engine, LiveText, Shared};
use crate::gemini::{GeminiError, Mode};
use crate::history::Transport;
use crate::live_pcm::LiveSink;
use crate::platform::audio::Recording;
use crate::settings::{DictationMode, Settings};
use crate::tiny::{Preview, Request, Tiny};
use crate::transcribe::Outcome;
use crate::wav::{self, TARGET_RATE};

impl Engine {
    pub fn tiny(&self) -> &Arc<Tiny> {
        &self.shared.tiny
    }
}

/// The empty language stays empty until final decoding, even after the
/// preview has settled on an installed language.
pub(super) struct Route {
    pub language: String,
    pub transport: Transport,
}

impl Route {
    pub fn new(settings: &Settings) -> Self {
        let transport = match settings.dictation_mode {
            DictationMode::Live => Transport::Live,
            DictationMode::Batch => Transport::Batch,
        };
        Self { language: settings.tiny_language.clone(), transport }
    }
}

pub(super) fn preview(shared: &Arc<Shared>, settings: &Settings, session: u64) -> Option<(Preview, LiveSink)> {
    if settings.dictation_mode != DictationMode::Live {
        return None;
    }
    let terms = shared.clone();
    let output = shared.clone();
    Preview::start(
        shared.tiny.clone(),
        settings.tiny_language.clone(),
        move || terms.active_terms(),
        move |text, committed_chars| output.set_live_text(session, LiveText { text, committed_chars }),
    )
}

pub(super) fn transcribe(
    shared: &Shared,
    route: &Route,
    recording: &Recording,
    cancel: &AtomicBool,
) -> Result<Outcome, GeminiError> {
    let started = Instant::now();
    let run = || {
        if recording.dropped_chunks != 0 {
            return Err("Some microphone audio was lost. Try again.".to_owned());
        }
        let pcm = wav::resample(&recording.mono, recording.sample_rate, TARGET_RATE);
        let result =
            shared.tiny.decode(&pcm, Request { language: &route.language, terms: &shared.active_terms(), cancel })?;
        let mut outcome = Outcome {
            text: result.text,
            model: "TinyASR".into(),
            language_code: Some(result.language),
            mode: Mode::Vocabulary,
            duration_ms: wav::duration_ms(pcm.len(), TARGET_RATE),
            latency_ms: started.elapsed().as_millis() as u64,
            audio_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            segments: Vec::new(),
            truncated: false,
            transport: route.transport,
        };
        outcome.correct(&shared.corrections());
        Ok(outcome)
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
        .unwrap_or_else(|_| Err("The local recognizer stopped unexpectedly.".into()));
    if cancel.load(Ordering::Acquire) {
        return Err(GeminiError::Cancelled);
    }
    result.map_err(|error| {
        let saved = save_failure(&shared.tiny, recording, cancel);
        if cancel.load(Ordering::Acquire) {
            return GeminiError::Cancelled;
        }
        let note =
            if saved.is_ok() { "Recording saved locally (Settings > TinyASR)." } else { "Could not save recording." };
        GeminiError::Offline(format!("{error} {note}"))
    })
}

fn save_failure(tiny: &Tiny, recording: &Recording, cancel: &AtomicBool) -> std::io::Result<()> {
    let path = tiny.recovery_path();
    let dir = path.parent().expect("recovery directory");
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&wav::dictation_wav(&recording.mono, recording.sample_rate))?;
    tmp.as_file().sync_all()?;
    if !cancel.load(Ordering::Acquire) {
        tmp.persist(path)?;
    }
    Ok(())
}

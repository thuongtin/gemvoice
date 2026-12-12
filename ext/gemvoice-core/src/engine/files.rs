//! Background file transcription for the Transcribe File screen.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use serde_json::json;

use super::{Shared, View};
use crate::debug_log;
use crate::gemini::{Mode, TranscribeOptions};
use crate::history::EntryKind;
use crate::storage::now_ms;
use crate::transcribe::{FILE_EXTENSIONS, Outcome, to_srt, to_text, transcribe_path};

/// A finished file transcription in every export format.
#[derive(Debug, Clone, Serialize)]
pub struct FileResult {
    pub source_name: String,
    pub mode: &'static str,
    pub text: String,
    /// Timestamped plain text (equal to `text` without timings).
    pub timed_text: String,
    pub srt: String,
    pub json: String,
    pub language_code: Option<String>,
    pub duration_ms: u64,
    pub latency_ms: u64,
    pub audio_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub segments: usize,
    /// The transcript stops early (see [`Outcome::truncated`]).
    pub truncated: bool,
}

impl FileResult {
    fn new(source_name: String, outcome: &Outcome) -> FileResult {
        FileResult {
            source_name,
            mode: outcome.mode.as_str(),
            text: outcome.text.clone(),
            timed_text: to_text(outcome),
            srt: to_srt(outcome),
            json: serde_json::to_string_pretty(outcome).unwrap_or_default(),
            language_code: outcome.language_code.clone(),
            duration_ms: outcome.duration_ms,
            latency_ms: outcome.latency_ms,
            audio_tokens: outcome.audio_tokens,
            output_tokens: outcome.output_tokens,
            cost_usd: outcome.cost_usd,
            segments: outcome.segments.len(),
            truncated: outcome.truncated,
        }
    }
}

/// State of the file job.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FileView {
    pub running: bool,
    pub source_name: Option<String>,
    pub progress: Option<String>,
    pub error: Option<String>,
    pub result: Option<FileResult>,
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| "audio".to_owned(), |n| n.to_string_lossy().into_owned())
}

/// Cancels the current job and detaches it from the view at once, so a new
/// file can start while a blocking request of the old one is still out.
pub(super) fn cancel(shared: &Shared) {
    shared.update_view(|v| {
        if let Some(flag) = v.file_cancel.take() {
            flag.store(true, Ordering::SeqCst);
            v.file.running = false;
            v.file.progress = None;
            v.file.error = Some("Cancelled".into());
        }
    });
}

/// Applies a job's final state to the view unless the job was cancelled
/// (and so detached); returns whether it applied. Runs under the view lock,
/// so it never races with [`cancel`].
fn finish(shared: &Shared, cancel: &AtomicBool, f: impl FnOnce(&mut FileView)) -> bool {
    let mut applied = false;
    shared.update_view(|v| {
        if v.file_cancel.as_deref().is_some_and(|active| std::ptr::eq(active, cancel)) {
            v.file_cancel = None;
            v.file.running = false;
            v.file.progress = None;
            f(&mut v.file);
            applied = true;
        }
    });
    applied
}

fn claim(view: &mut View, name: &str) -> Option<Arc<AtomicBool>> {
    if view.file_cancel.is_some() {
        return None;
    }
    let token = Arc::new(AtomicBool::new(false));
    view.file_cancel = Some(token.clone());
    view.file = FileView {
        running: true,
        source_name: Some(name.to_owned()),
        progress: Some("Starting".into()),
        ..FileView::default()
    };
    Some(token)
}

/// A failed spawn or an unwinding worker cannot strand the file screen.
/// A replacement job always has another token.
struct JobGuard(Arc<Shared>, Arc<AtomicBool>);

impl Drop for JobGuard {
    fn drop(&mut self) {
        if !self.1.load(Ordering::SeqCst) && std::thread::panicking() {
            finish(&self.0, &self.1, |file| file.error = Some("File worker stopped".into()));
        }
    }
}

/// Checks `path` and starts the job on its own thread.
pub(super) fn start(shared: &Arc<Shared>, path: &str, diarize: bool) -> Result<(), String> {
    let path = PathBuf::from(path);
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if !FILE_EXTENSIONS.contains(&ext.as_str()) {
        return Err(format!("Unsupported file type. Use one of: {}", FILE_EXTENSIONS.join(", ")));
    }
    if !path.is_file() {
        return Err("The file does not exist".into());
    }
    let name = file_name(&path);
    let mut token = None;
    shared.update_view(|v| token = claim(v, &name));
    let cancel = token.ok_or("A file is already being transcribed")?;
    let worker = shared.clone();
    let worker_cancel = cancel.clone();
    let result = std::thread::Builder::new().name("gemvoice-file".into()).spawn(move || {
        let shared = worker;
        let cancel = worker_cancel;
        let _guard = JobGuard(shared.clone(), cancel.clone());
        let mode = if diarize { Mode::Diarization } else { Mode::Vocabulary };
        let settings = shared.settings();
        let options = TranscribeOptions {
            mode,
            vocabulary: if diarize { Vec::new() } else { shared.active_terms() },
            language_codes: settings.language_codes,
            smart: settings.smart_formatting && !diarize,
        };
        debug_log::event(
            "file.start",
            json!({
                "extension": ext,
                "bytes": std::fs::metadata(&path).map_or(0, |m| m.len()),
                "diarize": diarize,
                "vocabulary_terms": options.vocabulary.len(),
                "languages": options.language_codes,
            }),
        );
        let corrections = shared.corrections();
        let progress_shared = shared.clone();
        let progress_cancel = cancel.clone();
        let progress = move |step: &str| {
            debug_log::event("file.progress", json!({ "step": step }));
            let step = step.to_owned();
            progress_shared.update_view(|v| {
                if !progress_cancel.load(Ordering::SeqCst) {
                    v.file.progress = Some(step);
                }
            });
        };
        let result = shared.with_client(|client| transcribe_path(client, &path, &options, &cancel, &progress));
        match result {
            Ok(mut outcome) => {
                let replaced = outcome.correct(&corrections);
                debug_log::event(
                    "file.result",
                    json!({
                        "ok": true,
                        "mode": outcome.mode.as_str(),
                        "audio_ms": outcome.duration_ms,
                        "latency_ms": outcome.latency_ms,
                        "chars": outcome.text.chars().count(),
                        "segments": outcome.segments.len(),
                        "audio_tokens": outcome.audio_tokens,
                        "output_tokens": outcome.output_tokens,
                        "cost_usd": outcome.cost_usd,
                        "sounds_like_replaced": replaced,
                        "truncated": outcome.truncated,
                    }),
                );
                let entry = outcome.history_entry(EntryKind::File, now_ms(), Some(name.clone()));
                let result = FileResult::new(name, &outcome);
                // A cancelled job's late result goes nowhere: not the screen, not history.
                if finish(&shared, &cancel, |file| file.result = Some(result)) {
                    shared.record(entry);
                }
            }
            Err(e) => {
                debug_log::event(
                    "file.result",
                    json!({ "ok": false, "error": e.code(), "cancelled": cancel.load(Ordering::SeqCst) }),
                );
                finish(&shared, &cancel, |file| file.error = Some(e.to_string()));
            }
        }
    });
    if result.is_err() {
        finish(shared, &cancel, |file| file.error = Some("Could not start file worker".into()));
        return Err("Could not start file worker".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_worker_ends_only_its_own_job() {
        for replace in [false, true] {
            let (recorder, _audio) = super::super::Recorder::deferred();
            let shared = super::super::test_shared(&recorder);
            let start = || claim(&mut super::super::lock(&shared.view), "file").unwrap();
            let old = start();
            if replace {
                cancel(&shared);
                let _new = start();
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = JobGuard(shared.clone(), old);
                panic!("fixture");
            }));
            assert!(result.is_err());
            let view = super::super::lock(&shared.view);
            assert_eq!(view.file.running, replace);
            assert_eq!(view.file.error.is_none(), replace);
        }
    }

    #[test]
    fn a_second_claim_cannot_detach_a_live_job() {
        let mut view = View::default();
        let token = claim(&mut view, "first").unwrap();
        assert!(claim(&mut view, "second").is_none());
        assert!(Arc::ptr_eq(view.file_cancel.as_ref().unwrap(), &token));
        assert_eq!(view.file.source_name.as_deref(), Some("first"));
    }
}

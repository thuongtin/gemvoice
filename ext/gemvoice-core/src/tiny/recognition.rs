use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tinyasr::{Event, Files, Models, Options, Session, Transcription, Word, lid};

use super::{PACKS, SHARED, Tiny, language, lock};
use crate::live_pcm::LiveSink;

#[cfg(not(panic = "unwind"))]
compile_error!("TinyASR worker panic guards require unwinding");

const SAMPLE_RATE: usize = tinyasr::SAMPLE_RATE as usize;
const IDLE: Duration = Duration::from_secs(300);
const SCORE: f32 = 1.5;
const LOAD: &str = "Could not load TinyASR. Download the pack again.";
const MISSING: &str = "Download the selected language in Settings or choose Auto-detect.";
const SPEECH: &str = "No speech recognized. Check the selected language.";
const WINDOW: usize = 8 * SAMPLE_RATE;
const FRAME: usize = SAMPLE_RATE / 10;

pub struct Request<'a> {
    /// Empty selects Auto-detect.
    pub language: &'a str,
    pub terms: &'a [String],
    pub cancel: &'a AtomicBool,
}

pub struct Decoded {
    pub text: String,
    pub language: String,
    pub load: Duration,
    pub inference: Duration,
}

struct Loaded {
    pack: String,
    model: Arc<Models>,
    used: Instant,
}

#[derive(Default)]
pub(super) struct Cache {
    loaded: Mutex<Option<Loaded>>,
    // A single reaper sleeps until the last use plus IDLE, never polling.
    reaping: AtomicBool,
}

impl Cache {
    pub(super) fn clear(&self) {
        *lock(&self.loaded) = None;
    }
}

fn phrases(terms: &[String]) -> Vec<&str> {
    terms.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).take(64).collect()
}

fn append(text: &mut String, words: &[Word]) {
    for w in words {
        if !text.is_empty() && !w.join && !text.ends_with('\n') && !w.text.starts_with('\n') {
            text.push(' ');
        }
        text.push_str(&w.text);
    }
}

impl Tiny {
    fn reap(self: &Arc<Self>) -> Result<(), String> {
        if self.cache.reaping.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let weak = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("tinyasr-idle".into())
            .spawn(move || {
                let mut delay = IDLE;
                loop {
                    std::thread::sleep(delay);
                    let Some(tiny) = weak.upgrade() else { break };
                    let mut loaded = lock(&tiny.cache.loaded);
                    if let Some(model) = loaded.as_ref()
                        && Arc::strong_count(&model.model) > 1
                    {
                        delay = IDLE;
                        continue;
                    }
                    if let Some(model) = loaded.as_ref()
                        && let Some(left) = IDLE.checked_sub(model.used.elapsed())
                    {
                        delay = left;
                        continue;
                    }
                    *loaded = None;
                    tiny.cache.reaping.store(false, Ordering::Release);
                    break;
                }
            })
            .map_err(|_| {
                self.cache.reaping.store(false, Ordering::Release);
                "Could not start the TinyASR cache timer."
            })?;
        Ok(())
    }

    // The model and all borrowed sessions stay inside this worker scope.
    fn using<T>(self: &Arc<Self>, code: &str, run: impl FnOnce(&Models) -> Result<T, String>) -> Result<T, String> {
        let pack = language(code).ok_or(MISSING)?;
        let mut slot = lock(&self.cache.loaded);
        if !pack.path(&self.root).is_file() {
            return Err(MISSING.into());
        }
        if slot.as_ref().is_none_or(|m| m.pack != pack.id) {
            *slot = None;
            let mut model = Models::load(Files { asr: &pack.asset().read(self)?, vad: &SHARED[0].read(self)? })
                .map_err(|_| LOAD)?;
            model.set_para(Some(&SHARED[1].read(self)?)).map_err(|_| LOAD)?;
            model.set_threads(4);
            self.reap()?;
            *slot = Some(Loaded { pack: pack.id.clone(), model: Arc::new(model), used: Instant::now() });
        }
        // Do not hold the cache lock during a session. Delete evicts the
        // cached model immediately; an existing borrow lives only to release.
        let model = slot.as_ref().ok_or(LOAD)?.model.clone();
        drop(slot);
        let result = run(&model);
        if let Some(loaded) = lock(&self.cache.loaded).as_mut()
            && Arc::ptr_eq(&model, &loaded.model)
        {
            loaded.used = Instant::now();
        }
        result
    }

    fn detect(&self, pcm: &[f32], cancel: &AtomicBool) -> Result<String, String> {
        let installed = self.status().installed;
        let candidates: Vec<_> = PACKS
            .iter()
            .filter(|p| installed.contains(&p.id))
            .flat_map(|p| p.languages.iter().map(|l| l[0].as_str()))
            .collect();
        match candidates.as_slice() {
            [] => return Err(MISSING.into()),
            [code] => return Ok((*code).into()),
            _ => {}
        }
        let mut detector = lid::Model::from_bytes(&SHARED[2].read(self)?).map_err(|_| LOAD)?;
        detector.set_vad(&SHARED[0].read(self)?).map_err(|_| LOAD)?;
        detector.set_threads(4);
        // No growing prefix or repeated VAD over previously scanned silence.
        for window in pcm.chunks(WINDOW) {
            if cancel.load(Ordering::Acquire) {
                return Err("Cancelled".into());
            }
            if let Some((code, _)) = detector.detect(window, &candidates) {
                return Ok(code);
            }
        }
        Err(SPEECH.into())
    }

    /// Decode a complete 16 kHz mono recording, never the preview's partial text.
    pub fn decode(self: &Arc<Self>, pcm: &[f32], req: Request<'_>) -> Result<Decoded, String> {
        if pcm.is_empty() || pcm.len() > 420 * SAMPLE_RATE {
            return Err("TinyASR needs a recording of up to seven minutes.".into());
        }
        if req.cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        let started = Instant::now();
        let code = if req.language.is_empty() { self.detect(pcm, req.cancel)? } else { req.language.to_owned() };
        self.using(&code, |models| {
            let load = started.elapsed();
            let inference = Instant::now();
            let mut pass = Transcription::new(models, &code, 4).map_err(|_| MISSING)?;
            pass.set_context_phrases(&phrases(req.terms), SCORE);
            let mut text = String::new();
            for part in pcm.chunks(SAMPLE_RATE) {
                if req.cancel.load(Ordering::Acquire) {
                    return Err("Cancelled".into());
                }
                pass.push(part);
                for words in pass.by_ref() {
                    append(&mut text, &words);
                }
            }
            pass.finish();
            for words in pass {
                if req.cancel.load(Ordering::Acquire) {
                    return Err("Cancelled".into());
                }
                append(&mut text, &words);
            }
            if text.trim().is_empty() {
                return Err(SPEECH.into());
            }
            Ok(Decoded { text: text.trim().to_owned(), language: code.clone(), load, inference: inference.elapsed() })
        })
    }
}

/// Preview is optional. The recorder still owns every sample for the final pass.
pub struct Preview {
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl Preview {
    fn channel() -> (Self, LiveSink, Receiver<Vec<i16>>) {
        let (tx, rx) = mpsc::sync_channel(80);
        let failed = Arc::new(AtomicBool::new(false));
        let fault = failed.clone();
        let mut frame = Vec::with_capacity(FRAME);
        let sink = LiveSink::new(move |samples| {
            if fault.load(Ordering::Acquire) {
                return;
            }
            for s in samples {
                frame.push(s);
                if frame.len() == FRAME
                    && tx.try_send(std::mem::replace(&mut frame, Vec::with_capacity(FRAME))).is_err()
                {
                    fault.store(true, Ordering::Release);
                    return;
                }
            }
        });
        (Self { stop: Default::default(), failed }, sink, rx)
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub fn start(
        tiny: Arc<Tiny>,
        code: String,
        terms: impl FnOnce() -> Vec<String> + Send + 'static,
        publish: impl Fn(String, usize) + Send + 'static,
    ) -> Option<(Self, LiveSink)> {
        let (preview, sink, rx) = Self::channel();
        let stop = preview.stop.clone();
        let failed = preview.failed.clone();
        std::thread::Builder::new()
            .name("tinyasr-preview".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let terms = terms();
                    tiny.using(&code, |models| {
                        let start = Instant::now();
                        let mut live = Session::new(
                            models,
                            &code,
                            Options {
                                low_cpu: true,
                                beam: 1,
                                clock: Some(Box::new(move || start.elapsed().as_secs_f64())),
                                ..Default::default()
                            },
                        )?;
                        live.set_context_phrases(&phrases(&terms), SCORE);
                        let mut committed = String::new();
                        while !stop.load(Ordering::Acquire) && !failed.load(Ordering::Acquire) {
                            let frame = match rx.recv_timeout(Duration::from_millis(100)) {
                                Ok(frame) => frame,
                                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                                Err(_) => break,
                            };
                            let pcm: Vec<_> = frame.iter().map(|&v| f32::from(v) / 32768.0).collect();
                            for event in live.push(&pcm) {
                                let mut text = String::new();
                                match event {
                                    Event::Commit(words) => append(&mut committed, &words),
                                    Event::Replace(words) => {
                                        committed.clear();
                                        append(&mut committed, &words);
                                    }
                                    Event::Partial { open, tail } => {
                                        text.clone_from(&committed);
                                        append(&mut text, &open);
                                        append(&mut text, &tail);
                                    }
                                    Event::Eou { .. } => continue,
                                }
                                if text.is_empty() {
                                    text.clone_from(&committed);
                                }
                                if !stop.load(Ordering::Acquire) {
                                    publish(text, committed.chars().count());
                                }
                            }
                        }
                        Ok(())
                    })
                }));
                if !matches!(result, Ok(Ok(()))) {
                    failed.store(true, Ordering::Release);
                }
            })
            .ok()?;
        Some((preview, sink))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_is_the_first_64_nonempty_terms_in_order() {
        let mut terms = vec![String::new()];
        terms.extend((0..100).map(|i| format!(" term{i} ")));
        let list = phrases(&terms);
        assert_eq!((list.len(), list[0], list[63]), (64, "term0", "term63"));
    }
    #[test]
    fn preview_backpressure_is_bounded_and_visible() {
        let (handle, sink, rx) = Preview::channel();
        let mut tap = sink.bind(16000, 1);
        tap.push(&vec![0.1; FRAME * 80]);
        assert!(!handle.failed());
        tap.push(&[0.1; FRAME]);
        assert!(handle.failed());
        assert_eq!(rx.try_iter().count(), 80);
    }
}

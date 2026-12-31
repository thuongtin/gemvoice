//! Reproducible offline smoke: use an isolated GEMVOICE_DATA_DIR, install
//! explicitly, then time a local 16 kHz mono WAV. No app, microphone or key.
use gemvoice_core::{
    tiny::{Preview, Request, Tiny},
    wav,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

fn main() -> Result<(), String> {
    let data = std::env::var_os("GEMVOICE_DATA_DIR").ok_or("Set GEMVOICE_DATA_DIR to a scratch directory")?;
    let tiny = Tiny::new(data.as_ref());
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [op, value] = args.as_slice() else {
        return Err("Expected install PACK or LANGUAGE|live:LANGUAGE|auto WAV".into());
    };
    if op == "install" {
        tiny.download(value)?;
        loop {
            let status = tiny.status();
            if let Some(error) = status.progress.error {
                return Err(error);
            }
            if status.progress.active.is_none() {
                if !status.installed.contains(value) {
                    return Err("Not installed".into());
                }
                println!("installed={value} disk_bytes={}", status.disk);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let (info, samples) =
        wav::decode_wav(&std::fs::read(value).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if info.channels != 1 || info.sample_rate != 16000 {
        return Err("Expected mono 16 kHz WAV".into());
    }
    let pcm: Vec<_> = samples.iter().map(|&s| f32::from(s) / 32768.0).collect();
    let language = op.strip_prefix("live:").unwrap_or(op);
    let language = if language == "auto" { "" } else { language };
    if op.starts_with("live:") {
        let updates = Arc::new(AtomicUsize::new(0));
        let count = updates.clone();
        let (handle, sink) = Preview::start(tiny.clone(), language.to_owned(), Vec::new, move |text, _| {
            if !text.is_empty() {
                count.fetch_add(1, Ordering::Relaxed);
            }
        })
        .ok_or("Could not start preview")?;
        let mut tap = sink.bind(16000, 1);
        for chunk in pcm.chunks(1600) {
            tap.push(chunk);
            std::thread::sleep(Duration::from_millis(100));
        }
        if handle.failed() || updates.load(Ordering::Relaxed) == 0 {
            return Err("No live preview".into());
        }
        println!("preview_updates={}", updates.load(Ordering::Relaxed));
    }
    let result = tiny.decode(&pcm, Request { language, terms: &[], cancel: &AtomicBool::new(false) })?;
    println!(
        "language={} audio_ms={} load_ms={} inference_ms={}",
        result.language,
        pcm.len() / 16,
        result.load.as_millis(),
        result.inference.as_millis()
    );
    println!("{}", result.text);
    Ok(())
}

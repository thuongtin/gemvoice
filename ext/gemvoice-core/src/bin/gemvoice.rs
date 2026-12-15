//! `gemvoice`: command-line transcription with the same core as the app.
//!
//! ```text
//! gemvoice transcribe <file> [--vocab | --diarize] [--json] [--hex-vocab]
//! gemvoice live <file.wav> [--json]
//! gemvoice test-connection
//! gemvoice import-hex
//! ```
//! The API key comes from the Keychain, then `GEMINI_API_KEY`; `--env-key`
//! reads only `GEMINI_API_KEY` (no Keychain prompt, for scripts).

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};
use gemvoice_core::gemini::cost::format_usd;
use gemvoice_core::gemini::live::LIVE_PRICING;
use gemvoice_core::gemini::{Client, ClientConfig, Mode, TranscribeOptions};
use gemvoice_core::live_pcm::LiveSink;
use gemvoice_core::live_stream::{Input, LiveStream, Stop};
use gemvoice_core::storage::{Store, now_ms};
use gemvoice_core::vocab::{self, NewTerm, VocabSource};
use gemvoice_core::{hex_import, keychain, transcribe, wav};

#[derive(Parser)]
#[command(name = "gemvoice", version, about = "GemVoice transcription with gemini-transcribe-1")]
struct Cli {
    /// Data directory (defaults to the app's Application Support folder).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// Read the API key from GEMINI_API_KEY only, never the Keychain.
    #[arg(long, global = true)]
    env_key: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Transcribe an audio or video file.
    Transcribe(TranscribeArgs),
    /// Stream a 16-bit WAV file to gemini-transcribe-live-1 in real time, the
    /// way dictation does, and report interim updates and final latency.
    Live(LiveArgs),
    /// Check that the API key works.
    TestConnection,
    /// Import Hex vocabulary into GemVoice (Hex settings are only read).
    ImportHex,
}

#[derive(Args)]
struct TranscribeArgs {
    /// wav, m4a, mp3, flac, ogg, mp4 or mov.
    file: PathBuf,
    /// Vocabulary mode (default): custom vocabulary, no timings.
    #[arg(long, conflicts_with = "diarize")]
    vocab: bool,
    /// Speaker labels and word timestamps (vocabulary is not sent).
    #[arg(long)]
    diarize: bool,
    /// Print JSON with usage, cost and latency.
    #[arg(long)]
    json: bool,
    /// Add the vocabulary from Hex settings (read-only).
    #[arg(long)]
    hex_vocab: bool,
    /// Extra vocabulary term (repeatable).
    #[arg(long = "term")]
    terms: Vec<String>,
    /// BCP-47 language hint (repeatable), e.g. vi or en.
    #[arg(long = "language")]
    languages: Vec<String>,
    /// SMART formatting (vocabulary mode only).
    #[arg(long, conflicts_with = "diarize")]
    smart: bool,
    /// Output format for non-JSON output.
    #[arg(long, value_parser = ["text", "srt"], default_value = "text")]
    format: String,
}

#[derive(Args)]
struct LiveArgs {
    /// 16-bit PCM WAV, any rate and channel count.
    file: PathBuf,
    /// Print JSON with timings instead of the transcript and a summary.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let store = Store::new(cli.data_dir.clone().unwrap_or_else(Store::default_dir));
    let result = match cli.command {
        Command::Transcribe(args) => run_transcribe(&store, args, cli.env_key),
        Command::Live(args) => run_live(&store, args, cli.env_key),
        Command::TestConnection => {
            client(cli.env_key).and_then(|c| c.test_connection().map_err(|e| e.to_string())).map(|name| {
                println!("Connected: {name}");
            })
        }
        Command::ImportHex => import_hex(&store),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("gemvoice: {message}");
            ExitCode::FAILURE
        }
    }
}

fn client(env_only: bool) -> Result<Client, String> {
    let key = if env_only { keychain::from_env() } else { keychain::resolve() };
    let key = key.ok_or("no API key: save one in GemVoice Settings or set GEMINI_API_KEY")?;
    Client::new(key.secret, ClientConfig::default()).map_err(|e| e.to_string())
}

fn hex_terms() -> Result<Vec<NewTerm>, String> {
    let path = hex_import::default_path().ok_or("HOME is not set")?;
    Ok(hex_import::read(&path).map_err(|e| e.to_string())?.terms)
}

fn run_transcribe(store: &Store, args: TranscribeArgs, env_key: bool) -> Result<(), String> {
    let mode = if args.diarize { Mode::Diarization } else { Mode::Vocabulary };
    // Hex terms join an in-memory copy only, so their sounds-like spellings
    // correct this transcript without touching the saved vocabulary.
    // Asking for them explicitly also re-enables any copies the saved
    // vocabulary has switched off, and `--term` values are kept as written.
    let mut profile = store.load_vocabulary();
    if args.hex_vocab {
        let hex = hex_terms()?;
        let names: Vec<String> = hex.iter().map(|t| t.term.clone()).collect();
        profile.import(hex, VocabSource::Hex, now_ms());
        profile.enable_terms(&names);
    }
    let corrections = profile.corrections_with(&args.terms);
    let mut terms = profile.active_terms();
    terms.extend(args.terms);
    let vocabulary = if mode == Mode::Vocabulary { vocab::sanitize(terms).terms } else { Vec::new() };
    let options = TranscribeOptions { mode, vocabulary, language_codes: args.languages, smart: args.smart };
    let client = client(env_key)?;
    let cancel = AtomicBool::new(false);
    let quiet = args.json;
    let progress = move |step: &str| {
        if !quiet {
            eprintln!("{step}...");
        }
    };
    let mut outcome =
        transcribe::transcribe_path(&client, &args.file, &options, &cancel, &progress).map_err(|e| e.to_string())?;
    let replaced = outcome.correct(&corrections);
    if outcome.truncated {
        eprintln!("gemvoice: warning: Gemini hit its output limit, the end of the transcript is missing");
    }
    if args.json {
        let mut value = serde_json::to_value(&outcome).map_err(|e| e.to_string())?;
        value["vocabulary_terms"] = options.vocabulary.len().into();
        value["sounds_like_replaced"] = replaced.into();
        println!("{}", serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?);
    } else {
        let body = if args.format == "srt" { transcribe::to_srt(&outcome) } else { transcribe::to_text(&outcome) };
        println!("{body}");
        eprintln!(
            "{} | {} ms audio | {} ms latency | {} audio + {} output tokens | {} | {} vocabulary terms | {} sounds-like replacements",
            outcome.mode.as_str(),
            outcome.duration_ms,
            outcome.latency_ms,
            outcome.audio_tokens,
            outcome.output_tokens,
            format_usd(outcome.cost_usd),
            options.vocabulary.len(),
            replaced,
        );
    }
    Ok(())
}

fn run_live(store: &Store, args: LiveArgs, env_key: bool) -> Result<(), String> {
    let bytes = std::fs::read(&args.file).map_err(|e| e.to_string())?;
    let (info, samples) = wav::decode_wav(&bytes).map_err(|e| e.to_string())?;
    let settings = store.load_settings();
    let profile = store.load_vocabulary();
    let client = client(env_key)?;
    let (tx, rx) = mpsc::channel();
    let pcm = tx.clone();
    let mut tap = LiveSink::new(move |chunk| {
        let _ = pcm.send(Input::Pcm(chunk));
    })
    .bind(info.sample_rate, info.channels);
    // Feed the file at the pace of a microphone, in 25 ms pieces as the recorder does.
    let step = (info.sample_rate as usize / 40) * usize::from(info.channels);
    let audio_ms = samples.len() as u64 * 1000 / (u64::from(info.sample_rate) * u64::from(info.channels));
    // Set once the session is over, so a failure does not wait out the file.
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let feeder = std::thread::spawn(move || {
        let start = Instant::now();
        for (i, piece) in samples.chunks(step.max(1)).enumerate() {
            if stopped.load(Ordering::Acquire) {
                return;
            }
            let floats: Vec<f32> = piece.iter().map(|&s| f32::from(s) / 32768.0).collect();
            tap.push(&floats);
            std::thread::sleep(
                (start + Duration::from_millis(25 * (i as u64 + 1))).saturating_duration_since(Instant::now()),
            );
        }
        drop(tap);
        let _ = tx.send(Input::End(()));
    });
    let mut stream = LiveStream::new(rx, settings.silence_gate());
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let mut first_text_ms = None;
    let quiet = args.json;
    let result = stream.run(&client, &profile.active_terms(), settings.smart_formatting, &cancel, |transcript| {
        first_text_ms.get_or_insert(started.elapsed().as_millis() as u64);
        if !quiet {
            eprintln!("  {}", transcript.display());
        }
    });
    stop.store(true, Ordering::Release);
    let _ = feeder.join();
    let done = result.map_err(|stop| match stop {
        Stop::Cancelled => "cancelled".to_owned(),
        Stop::Fallback(reason) => format!("live session failed ({reason}); the app would fall back to batch"),
    })?;
    let corrected = profile.corrections().apply(&done.transcript.committed());
    let (text, replaced) = (corrected.text, corrected.replaced);
    let cost = LIVE_PRICING.estimate_usd(audio_ms as f64 / 1000.0, text.chars().count().div_ceil(4) as u64);
    if args.json {
        let value = serde_json::json!({
            "text": text,
            "audio_ms": audio_ms,
            "frames": stream.frames,
            "interims": stream.interims,
            "first_text_ms": first_text_ms,
            "final_latency_ms": done.latency_ms,
            "estimated_cost_usd": cost,
            "sounds_like_replaced": replaced,
        });
        println!("{}", serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?);
    } else {
        println!("{text}");
        eprintln!(
            "live | {audio_ms} ms audio | {} frames | {} interim updates | first text at {} ms | final {} ms after the end | ~{}",
            stream.frames,
            stream.interims,
            first_text_ms.map_or("-".to_owned(), |ms| ms.to_string()),
            done.latency_ms,
            format_usd(cost),
        );
    }
    Ok(())
}

fn import_hex(store: &Store) -> Result<(), String> {
    let path = hex_import::default_path().ok_or("HOME is not set")?;
    let terms = hex_import::read(&path).map_err(|e| e.to_string())?.terms;
    let (_, summary) =
        store.update_vocabulary(|v| v.import(terms, VocabSource::Hex, now_ms())).map_err(|e| e.to_string())?;
    println!(
        "Imported {} terms ({} duplicates, {} invalid, {} over the limit, {} spellings added to existing terms)",
        summary.added, summary.duplicates, summary.invalid, summary.over_limit, summary.spellings_added
    );
    Ok(())
}

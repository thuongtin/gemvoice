//! `gemvoice`: command-line transcription with the same core as the app.
//!
//! ```text
//! gemvoice transcribe <file> [--vocab | --diarize] [--json] [--hex-vocab]
//! gemvoice test-connection
//! gemvoice import-hex
//! ```
//! The API key comes from the Keychain, then `GEMINI_API_KEY`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use clap::{Args, Parser, Subcommand};
use gemvoice_core::gemini::cost::format_usd;
use gemvoice_core::gemini::{Client, ClientConfig, Mode, TranscribeOptions};
use gemvoice_core::storage::{Store, now_ms};
use gemvoice_core::vocab::{self, NewTerm, VocabSource};
use gemvoice_core::{hex_import, keychain, transcribe};

#[derive(Parser)]
#[command(name = "gemvoice", version, about = "GemVoice transcription with gemini-transcribe-1")]
struct Cli {
    /// Data directory (defaults to the app's Application Support folder).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Transcribe an audio or video file.
    Transcribe(TranscribeArgs),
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

fn main() -> ExitCode {
    let cli = Cli::parse();
    let store = Store::new(cli.data_dir.clone().unwrap_or_else(Store::default_dir));
    let result = match cli.command {
        Command::Transcribe(args) => run_transcribe(&store, args),
        Command::TestConnection => client().and_then(|c| c.test_connection().map_err(|e| e.to_string())).map(|name| {
            println!("Connected: {name}");
        }),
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

fn client() -> Result<Client, String> {
    let key = keychain::resolve().ok_or("no API key: save one in GemVoice Settings or set GEMINI_API_KEY")?;
    Client::new(key.secret, ClientConfig::default()).map_err(|e| e.to_string())
}

fn hex_terms() -> Result<Vec<NewTerm>, String> {
    let path = hex_import::default_path().ok_or("HOME is not set")?;
    Ok(hex_import::read(&path).map_err(|e| e.to_string())?.terms)
}

fn run_transcribe(store: &Store, args: TranscribeArgs) -> Result<(), String> {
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
    let client = client()?;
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

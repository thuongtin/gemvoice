//! `gemvoice-win-harness`: the Windows spike's repeatable dictation check.
//!
//! ```text
//! gemvoice-win-harness --wav <speech.wav> --out <dir> [--cycles 10]
//! ```
//! Needs `GEMVOICE_DATA_DIR` (a throwaway folder). It drives the real
//! engine (state machine, key listener thread with its real low-level hook
//! installed, recorder, Gemini client, delivery) with: the WAV injected as
//! the microphone (no device is opened), key events fed through the hook
//! thread (no key reaches any other app), a mock Gemini on 127.0.0.1 with a
//! dummy key (offline, not a live check), and its own target window whose
//! Edit control is pinned as the target. Prints PASS/FAIL per check against
//! fixed thresholds and writes `harness-result.json` to `--out`.

#[cfg(windows)]
mod mock;
#[cfg(windows)]
mod run;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    run::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("gemvoice-win-harness runs on Windows only");
}

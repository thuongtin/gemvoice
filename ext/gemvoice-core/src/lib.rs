//! GemVoice core: everything the app and the `gemvoice` CLI share, free of
//! any UI framework so it is tested with plain `cargo test`.

pub mod debug_log;
pub mod dictation;
#[cfg(target_os = "macos")]
pub mod engine;
pub mod gemini;
pub mod hex_import;
pub mod history;
pub mod hotkey;
pub mod keychain;
#[cfg(target_os = "macos")]
pub mod platform;
pub mod settings;
pub mod sounds_like;
pub mod state_machine;
pub mod storage;
pub mod transcribe;
pub mod vocab;
pub mod wav;

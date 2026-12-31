//! GemVoice core: everything the app and the `gemvoice` CLI share, free of
//! any UI framework so it is tested with plain `cargo test`.

pub mod app_context;
#[cfg(any(target_os = "macos", windows))]
mod ax_observe;
pub mod debug_log;
pub mod dictation;
#[cfg(any(target_os = "macos", windows))]
pub mod engine;
pub mod field_terms;
pub mod gemini;
pub mod hex_import;
pub mod history;
#[cfg(any(target_os = "macos", windows))]
mod history_worker;
pub mod hotkey;
pub mod keychain;
pub mod live_pcm;
pub mod live_stream;
pub mod pe_imports;
#[cfg(any(target_os = "macos", windows))]
pub mod phones;
#[cfg(any(target_os = "macos", windows))]
pub mod platform;
pub mod settings;
pub mod sounds_like;
pub mod state_machine;
pub mod storage;
pub mod tiny;
pub mod transcribe;
pub mod vocab;
pub mod wav;

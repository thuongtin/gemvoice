//! The `gemini-transcribe-1` client: request bodies, response and error
//! parsing, cost accounting and the HTTP transport (inline audio and the
//! Files API for large files).

pub mod client;
pub mod cost;
pub mod error;
pub mod live;
pub mod live_socket;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) mod prompt;
pub mod request;
pub mod response;

pub use client::{Client, ClientConfig, Progress};
pub use cost::{Pricing, Usage};
pub use error::{GeminiError, redact_secrets};
pub use request::{AudioSource, Mode, TranscribeOptions};
pub use response::{Segment, Transcript, Word};

/// The model GemVoice uses.
pub const MODEL: &str = "gemini-transcribe-1";

/// Base URL of the Gemini Developer API.
pub const API_BASE: &str = "https://generativelanguage.googleapis.com";

/// Raw audio above this size goes through the Files API instead of inline
/// data (the inline request limit is 20 MB after base64's 4/3 growth).
pub const INLINE_MAX_BYTES: u64 = 14 * 1024 * 1024;

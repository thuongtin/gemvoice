//! macOS integrations: microphone capture, the global key tap, pasting,
//! the focused text field, privacy permissions, output-volume ducking, the pointer position,
//! the Dock icon and cleanup on SIGTERM.

pub mod app;
pub mod audio;
pub mod ducking;
pub mod focus;
pub mod key_tap;
pub mod login;
pub mod paste;
pub mod permissions;
pub mod pointer;
pub mod terminate;

/// Stamped into the `EVENT_SOURCE_USER_DATA` field of the keyboard events
/// GemVoice posts itself (the Cmd+V of a paste), so the key tap can tell
/// them from the user's keys ("GVPS" in ASCII).
pub(crate) const SYNTHETIC_EVENT_MARK: i64 = 0x4756_5053;

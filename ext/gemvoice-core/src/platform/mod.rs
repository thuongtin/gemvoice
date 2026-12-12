//! Operating system integrations: microphone capture, the global key
//! listener, pasting, the focused text field, privacy permissions,
//! output-volume ducking, the pointer position, launch at login, the Dock
//! icon and cleanup on SIGTERM.
//!
//! Every module has the same public API on macOS and Windows. The macOS
//! versions sit here; the Windows ones live in `win/` and replace them
//! through `#[path]`. Microphone capture (cpal) is shared.

#[cfg_attr(windows, path = "win/app.rs")]
pub mod app;
pub mod audio;
#[cfg_attr(windows, path = "win/ducking.rs")]
pub mod ducking;
#[cfg_attr(windows, path = "win/focus.rs")]
pub mod focus;
#[cfg_attr(windows, path = "win/key_tap.rs")]
pub mod key_tap;
#[cfg_attr(windows, path = "win/login.rs")]
pub mod login;
#[cfg_attr(windows, path = "win/paste.rs")]
pub mod paste;
#[cfg_attr(windows, path = "win/permissions.rs")]
pub mod permissions;
#[cfg_attr(windows, path = "win/pointer.rs")]
pub mod pointer;
#[cfg_attr(windows, path = "win/terminate.rs")]
pub mod terminate;
#[cfg(windows)]
mod win;

/// Stamped into the keyboard events GemVoice posts itself (the Cmd+V or
/// Ctrl+V of a paste): `EVENT_SOURCE_USER_DATA` on macOS, `dwExtraInfo` on
/// Windows. The key listener skips them, so a paste cannot spoil the
/// shortcut ("GVPS" in ASCII).
pub(crate) const SYNTHETIC_EVENT_MARK: i64 = 0x4756_5053;

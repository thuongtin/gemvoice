//! OS integrations: microphone capture, the global key listener, putting
//! text into the target app, the focused element, privacy permissions,
//! output-volume ducking, the pointer position, the app's presence (Dock)
//! and cleanup on termination.
//!
//! `audio` (cpal: CoreAudio on macOS, WASAPI on Windows) and `ducking` (with a
//! volume backend per platform) are shared. Every other module has a macOS file here and a Windows
//! adapter with the same public items under `windows/`, so the engine
//! compiles unchanged on both.

pub mod audio;
mod audio_reopen;
pub mod ducking;

#[cfg(target_os = "macos")]
pub mod app;
#[cfg(target_os = "macos")]
pub mod focus;
#[cfg(target_os = "macos")]
pub(crate) mod key_state;
#[cfg(target_os = "macos")]
pub mod key_tap;
#[cfg(target_os = "macos")]
pub mod login;
#[cfg(target_os = "macos")]
pub mod paste;
#[cfg(target_os = "macos")]
pub mod permissions;
#[cfg(target_os = "macos")]
pub mod pointer;
#[cfg(target_os = "macos")]
pub(crate) mod qos;
#[cfg(target_os = "macos")]
pub mod terminate;

#[cfg(windows)]
#[path = "windows/app.rs"]
pub mod app;
#[cfg(windows)]
#[path = "windows/clipboard.rs"]
pub mod clipboard;
#[cfg(windows)]
#[path = "windows/clipboard_policy.rs"]
pub mod clipboard_policy;
#[cfg(windows)]
#[path = "windows/diagnostics.rs"]
pub mod diagnostics;
#[cfg(windows)]
#[path = "windows/endpoint.rs"]
pub mod endpoint;
#[cfg(windows)]
#[path = "windows/focus.rs"]
pub mod focus;
#[cfg(windows)]
#[path = "windows/instance.rs"]
pub mod instance;
#[cfg(windows)]
#[path = "windows/key_tap.rs"]
pub mod key_tap;
#[cfg(windows)]
#[path = "windows/keys.rs"]
pub mod keys;
#[cfg(windows)]
#[path = "windows/login.rs"]
pub mod login;
#[cfg(windows)]
#[path = "windows/media.rs"]
pub mod media;
#[cfg(windows)]
#[path = "windows/paste.rs"]
pub mod paste;
#[cfg(windows)]
#[path = "windows/permissions.rs"]
pub mod permissions;
#[cfg(windows)]
#[path = "windows/pointer.rs"]
pub mod pointer;
#[cfg(windows)]
#[path = "windows/registry.rs"]
mod registry;
#[cfg(windows)]
#[path = "windows/terminate.rs"]
pub mod terminate;
#[cfg(windows)]
#[path = "windows/uninstall.rs"]
pub mod uninstall;
#[cfg(windows)]
#[path = "windows/uninstall_files.rs"]
mod uninstall_files;
#[cfg(windows)]
#[path = "windows/volume.rs"]
pub mod volume;

/// Stamped into the `EVENT_SOURCE_USER_DATA` field of the keyboard events
/// GemVoice posts itself (the Cmd+V of a paste), so the key tap can tell
/// them from the user's keys ("GVPS" in ASCII). On Windows the same value
/// goes into `dwExtraInfo` of the `SendInput` events.
pub(crate) const SYNTHETIC_EVENT_MARK: i64 = 0x4756_5053;

#[cfg(any(windows, test))]
#[path = "windows/paste/chord.rs"]
mod chord;
#[cfg(any(target_os = "macos", test))]
#[path = "paste/chromium.rs"]
mod chromium;
mod clipboard_restore;
#[cfg(any(target_os = "macos", test))]
#[path = "paste/pacing.rs"]
mod pacing;
#[cfg(any(windows, test))]
mod paste_target;
#[cfg(any(target_os = "macos", test))]
#[path = "paste/settle.rs"]
mod settle;

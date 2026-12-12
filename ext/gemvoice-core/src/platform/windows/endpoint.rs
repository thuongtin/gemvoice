//! The default microphone as Windows itself names it. A recording that
//! follows the system default asks `IMMDeviceEnumerator` for the default
//! capture endpoint each time it opens, and an `IMMNotificationClient`
//! (registered once, on a thread of its own) counts the changes of that
//! default, so a default switched while GemVoice was idle is the one the
//! next recording opens, and the log says it followed one. Nothing about a
//! device but the fact of a change is logged.

use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
    MMDeviceEnumerator, eCapture, eConsole,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::core::{PCWSTR, implement};

use crate::debug_log;

/// Changes of the default capture endpoint seen since the app started.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// The changes a recording has already followed.
static FOLLOWED: AtomicU64 = AtomicU64::new(0);

/// How many changes of the default microphone came since the last call
/// (the last recording that followed the default).
pub fn new_changes() -> u64 {
    let now = CHANGES.load(Ordering::Relaxed);
    now.saturating_sub(FOLLOWED.swap(now, Ordering::Relaxed))
}

/// Whether an endpoint notification is about the default microphone for
/// ordinary use (the role a recording opens).
pub fn is_default_capture(flow: EDataFlow, role: ERole) -> bool {
    flow == eCapture && role == eConsole
}

#[implement(IMMNotificationClient)]
struct Watcher;

impl IMMNotificationClient_Impl for Watcher_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> windows::core::Result<()> {
        if is_default_capture(flow, role) {
            let count = CHANGES.fetch_add(1, Ordering::Relaxed) + 1;
            debug_log::event("audio.default_changed", json!({ "count": count }));
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

fn enumerator() -> Option<IMMDeviceEnumerator> {
    // SAFETY: joining the MTA is allowed repeatedly on a thread; the
    // enumerator is an in-process COM object used on this thread.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()
    }
}

/// Starts counting default microphone changes (once per process). The
/// enumerator and the client live on a parked thread for the process's life.
pub fn watch() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("gemvoice-endpoints".into()).spawn(|| {
            let Some(enumerator) = enumerator() else {
                debug_log::event("audio.endpoint_watch", json!({ "ok": false }));
                return;
            };
            let client: IMMNotificationClient = Watcher.into();
            // SAFETY: a live enumerator and a client that outlives it (never unregistered).
            let ok = unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.is_ok();
            debug_log::event("audio.endpoint_watch", json!({ "ok": ok }));
            loop {
                std::thread::park();
            }
        });
        if spawned.is_err() {
            debug_log::event("audio.endpoint_watch", json!({ "ok": false }));
        }
    });
}

/// The endpoint id of the default microphone now, as cpal's device id
/// (`wasapi:<endpoint id>`); `None` when Windows has none.
pub fn default_capture_id() -> Option<String> {
    let enumerator = enumerator()?;
    // SAFETY: COM calls on a live enumerator; the id string is copied and
    // then freed with the allocator that made it.
    unsafe {
        let device = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole).ok()?;
        let id = device.GetId().ok()?;
        let text = id.to_string().ok();
        CoTaskMemFree(Some(id.0 as *const _));
        text.map(|t| format!("wasapi:{t}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::{eCommunications, eMultimedia, eRender};

    #[test]
    fn only_the_default_capture_for_ordinary_use_counts() {
        assert!(is_default_capture(eCapture, eConsole));
        assert!(!is_default_capture(eRender, eConsole), "speakers");
        assert!(!is_default_capture(eCapture, eCommunications), "the communications default");
        assert!(!is_default_capture(eCapture, eMultimedia));
    }

    #[test]
    fn the_default_microphone_id_reads_as_a_cpal_id_or_none() {
        // A machine may have no microphone; only the form is checked.
        if let Some(id) = default_capture_id() {
            assert!(id.starts_with("wasapi:{"), "{id}");
            assert!(id.parse::<cpal::DeviceId>().is_ok());
        }
    }
}

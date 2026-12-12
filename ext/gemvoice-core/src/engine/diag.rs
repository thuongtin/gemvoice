//! Diagnostics the engine writes through [`crate::debug_log`]: startup
//! facts and settings summaries. Nothing here reads a key or a transcript.

use serde_json::{Value, json};

use super::Data;
use crate::debug_log;
use crate::platform::audio::list_inputs;
use crate::platform::permissions;
use crate::settings::Settings;

/// The settings as logged: every field (none is secret) plus the hotkey label.
pub(super) fn settings_summary(settings: &Settings) -> Value {
    let mut value = serde_json::to_value(settings).unwrap_or(Value::Null);
    if let Value::Object(map) = &mut value {
        map.insert("hotkey_label".into(), Value::String(settings.hotkey.label()));
    }
    value
}

fn os_version() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Starts the log for the data in `dir` and records how the app starts.
pub(super) fn startup(dir: &std::path::Path, data: &Data) {
    debug_log::init(dir.join("logs"), data.settings.debug_logging);
    if !data.settings.debug_logging {
        return;
    }
    // Diagnostics must not prompt for a key or enumerate CoreAudio devices
    // before the app can show its first frame.
    debug_log::event(
        "app.start",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "arch": std::env::consts::ARCH,
            "exe": std::env::current_exe().ok().map(|p| p.display().to_string()),
            "pid": std::process::id(),
            "settings": settings_summary(&data.settings),
            "history_entries": data.history.entries.len(),
            "vocabulary_active": data.vocabulary.entries.iter().filter(|e| e.enabled).count(),
            "vocabulary_total": data.vocabulary.entries.len(),
        }),
    );
    let _ = std::thread::Builder::new().name("gemvoice-diagnostics".into()).spawn(|| {
        debug_log::event(
            "app.platform",
            json!({
                "os": os_version(),
                "permissions": permissions::check(),
                "microphone_count": list_inputs().len(),
            }),
        );
    });
}

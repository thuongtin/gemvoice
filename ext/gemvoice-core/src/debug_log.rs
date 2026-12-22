//! Structured diagnostics for real-world use: one JSON object per line in
//! `<data dir>/logs/gemvoice-YYYY-MM-DD.jsonl` (UTC dates).
//!
//! What is written: phases, timings, audio device facts and levels, HTTP
//! status and error codes, token counts, paste results, permission states
//! and settings. What is never written: API keys (every line also passes
//! [`redact_secrets`]), transcript text, vocabulary terms, clipboard
//! contents or typed keys other than the hotkey's own events.
//!
//! A day's file rolls over to `.old.jsonl` past [`MAX_FILE_BYTES`] and files
//! older than [`KEEP_DAYS`] are deleted. Logging is off until [`init`] runs
//! and can be switched off from the settings; failures to write are ignored
//! so diagnostics never break the app.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::gemini::redact_secrets;

/// Size at which a day's file rolls over.
pub const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// Days of logs kept.
pub const KEEP_DAYS: u64 = 7;
const PREFIX: &str = "gemvoice-";
const SUFFIX: &str = ".jsonl";

struct Logger {
    dir: PathBuf,
    enabled: bool,
    day: String,
    file: Option<File>,
    bytes: u64,
}

static LOGGER: OnceLock<Mutex<Option<Logger>>> = OnceLock::new();

fn slot() -> MutexGuard<'static, Option<Logger>> {
    LOGGER.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Starts logging into `dir` (created when needed) and removes old files.
/// Later calls only change the directory and the switch.
pub fn init(dir: impl Into<PathBuf>, enabled: bool) {
    let dir = dir.into();
    prune(&dir, SystemTime::now());
    *slot() = Some(Logger { dir, enabled, day: String::new(), file: None, bytes: 0 });
    install_panic_hook();
}

/// Turns logging on or off.
pub fn set_enabled(enabled: bool) {
    if let Some(logger) = slot().as_mut() {
        if logger.enabled && !enabled {
            logger.write(&line("log.disabled", Value::Null, SystemTime::now()));
        }
        logger.enabled = enabled;
        if !enabled {
            logger.file = None;
        }
    }
}

/// The log directory, once [`init`] ran.
pub fn dir() -> Option<PathBuf> {
    slot().as_ref().map(|l| l.dir.clone())
}

/// Appends one event. `fields` should be a JSON object; anything else is
/// stored under `"value"`.
pub fn event(name: &str, fields: Value) {
    let mut guard = slot();
    let Some(logger) = guard.as_mut().filter(|l| l.enabled) else {
        return;
    };
    logger.write(&line(name, fields, SystemTime::now()));
}

/// Appends one event unless the log is busy right now: for places that must
/// never wait (a crash, the process exiting, a panic while logging).
pub fn try_event(name: &str, fields: Value) -> bool {
    let Some(mutex) = LOGGER.get() else { return false };
    let Ok(mut guard) = mutex.try_lock() else { return false };
    let Some(logger) = guard.as_mut().filter(|l| l.enabled) else { return false };
    logger.write(&line(name, fields, SystemTime::now()));
    true
}

/// Number of words in `text`, for logging a transcript's size without it.
pub fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

fn line(name: &str, fields: Value, now: SystemTime) -> String {
    let mut map = Map::new();
    match fields {
        Value::Object(extra) => map.extend(extra),
        Value::Null => {}
        other => {
            map.insert("value".into(), other);
        }
    }
    // Inserted last, so a field of the same name can never hide them.
    map.insert("ts".into(), Value::String(timestamp(now)));
    map.insert("event".into(), Value::String(name.to_owned()));
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    redact_home(&redact_secrets(&Value::Object(map).to_string()), home.as_deref())
}

/// Replaces the home folder with `~`, so paths do not carry the account name.
/// `text` is JSON, where a Windows path has its backslashes escaped.
fn redact_home(text: &str, home: Option<&std::ffi::OsStr>) -> String {
    match home.and_then(|h| h.to_str()).map(|h| h.trim_end_matches(['/', '\\'])) {
        Some(home) if home.len() > 1 => text.replace(&home.replace('\\', r"\\"), "~"),
        _ => text.to_owned(),
    }
}

impl Logger {
    fn write(&mut self, line: &str) {
        let day = timestamp(SystemTime::now())[..10].to_owned();
        if day != self.day || self.file.is_none() {
            if !self.day.is_empty() && day != self.day {
                prune(&self.dir, SystemTime::now());
            }
            self.open(&day);
        }
        if self.bytes + line.len() as u64 + 1 > MAX_FILE_BYTES {
            let current = self.dir.join(file_name(&day));
            let _ = fs::rename(&current, self.dir.join(format!("{PREFIX}{day}.old{SUFFIX}")));
            self.open(&day);
        }
        if let Some(file) = self.file.as_mut()
            && file.write_all(format!("{line}\n").as_bytes()).is_ok()
        {
            self.bytes += line.len() as u64 + 1;
        }
    }

    fn open(&mut self, day: &str) {
        self.day = day.to_owned();
        let _ = fs::create_dir_all(&self.dir);
        let path = self.dir.join(file_name(day));
        self.file = OpenOptions::new().create(true).append(true).open(&path).ok();
        self.bytes = fs::metadata(&path).map_or(0, |m| m.len());
    }
}

fn file_name(day: &str) -> String {
    format!("{PREFIX}{day}{SUFFIX}")
}

/// Deletes log files last modified more than [`KEEP_DAYS`] before `now`.
fn prune(dir: &Path, now: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let keep = Duration::from_secs(KEEP_DAYS * 24 * 3600);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(PREFIX) || !name.ends_with(SUFFIX) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > keep);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn install_panic_hook() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // Only where it happened: the payload is free text that may carry
            // private values, and the location is enough to find the bug.
            let location = info.location().map(|l| format!("{}:{}", l.file(), l.line()));
            let thread = std::thread::current().name().map(str::to_owned);
            // A panic while logging must not deadlock.
            try_event("panic", serde_json::json!({ "location": location, "thread": thread }));
            previous(info);
        }));
    });
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` in UTC.
fn timestamp(now: SystemTime) -> String {
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs();
    let (year, month, day) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60,
        since.subsec_millis()
    )
}

/// Gregorian date of a day count since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_timestamps() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        let t = UNIX_EPOCH + Duration::from_millis(1_765_411_200_123);
        assert_eq!(timestamp(t), "2025-12-11T00:00:00.123Z");
    }

    #[test]
    fn fields_never_replace_the_event_name_or_time() {
        let line = line("phones.link", serde_json::json!({ "event": "close", "ts": "x" }), UNIX_EPOCH);
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["event"], "phones.link");
        assert_eq!(value["ts"], "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn lines_are_json_and_redacted() {
        let fake = format!("AIza{}", "x".repeat(30));
        let text = line("gemini.error", serde_json::json!({ "message": format!("bad {fake}") }), UNIX_EPOCH);
        assert!(!text.contains(&fake));
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["event"], "gemini.error");
        assert_eq!(value["ts"], "1970-01-01T00:00:00.000Z");
        assert!(value["message"].as_str().unwrap().contains("[redacted]"));
        let scalar: Value = serde_json::from_str(&line("n", Value::from(3), UNIX_EPOCH)).unwrap();
        assert_eq!(scalar["value"], 3);
    }

    #[test]
    fn home_folder_becomes_tilde() {
        let home = std::ffi::OsStr::new("/Users/someone/");
        let text = redact_home(r#"{"exe":"/Users/someone/Applications/GemVoice.app"}"#, Some(home));
        assert_eq!(text, r#"{"exe":"~/Applications/GemVoice.app"}"#);
        assert_eq!(redact_home("/Users/x", Some(std::ffi::OsStr::new("/"))), "/Users/x");
        assert_eq!(redact_home("/Users/x", None), "/Users/x");
        let line = serde_json::json!({ "exe": r"C:\Users\someone\GemVoice.exe" }).to_string();
        let text = redact_home(&line, Some(std::ffi::OsStr::new(r"C:\Users\someone")));
        assert_eq!(text, r#"{"exe":"~\\GemVoice.exe"}"#);
    }

    #[test]
    fn rolls_over_and_prunes() {
        let dir = tempfile::tempdir().unwrap();
        let mut logger = Logger { dir: dir.path().into(), enabled: true, day: String::new(), file: None, bytes: 0 };
        let big = "y".repeat(1024 * 1024);
        for _ in 0..6 {
            logger.write(&big);
        }
        let day = logger.day.clone();
        let current = fs::metadata(dir.path().join(file_name(&day))).unwrap().len();
        assert!(current <= MAX_FILE_BYTES);
        assert!(dir.path().join(format!("{PREFIX}{day}.old{SUFFIX}")).exists());

        let stale = dir.path().join(file_name("2000-01-01"));
        fs::write(&stale, b"{}\n").unwrap();
        let unrelated = dir.path().join("notes.txt");
        fs::write(&unrelated, b"keep").unwrap();
        prune(dir.path(), SystemTime::now() + Duration::from_secs((KEEP_DAYS + 1) * 24 * 3600));
        assert!(!stale.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn word_count_ignores_spacing() {
        assert_eq!(word_count("  xin   chao\nban "), 3);
        assert_eq!(word_count(""), 0);
    }
}

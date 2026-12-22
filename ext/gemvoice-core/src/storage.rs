//! Persistence as JSON files written atomically (temporary file, fsync,
//! rename) in the app's data directory: `settings.json`, `history.json` and
//! `vocabulary.json`. A corrupt file is moved aside and replaced by defaults
//! instead of failing the app. The app and the CLI both edit the vocabulary,
//! so its edits are transactions under a lock file (`update_vocabulary`).

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::history::History;
use crate::settings::Settings;
use crate::vocab::Vocabulary;

/// Writes `bytes` to `path` so readers see the old or the new file, never a
/// partial one.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    atomic_write(path, bytes, |tmp, path, dir| {
        fs::rename(tmp, path)?;
        if let Ok(dir_handle) = File::open(dir) {
            let _ = dir_handle.sync_all();
        }
        Ok(())
    })
}

fn atomic_write(
    path: &Path,
    bytes: &[u8],
    replace: impl FnOnce(&Path, &Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let commit = || {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        replace(&tmp, path, dir)
    };
    if let Err(error) = commit() {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_history(tmp: &Path, path: &Path, dir: &Path) -> std::io::Result<()> {
    fs::rename(tmp, path)?;
    File::open(dir)?.sync_all()
}

#[cfg(windows)]
fn replace_history(tmp: &Path, path: &Path, dir: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};

    let base = fs::canonicalize(dir)?;
    let encode = |file: &Path| {
        base.join(file.file_name().expect("History file name")).as_os_str().encode_wide().chain([0]).collect::<Vec<_>>()
    };
    let from = encode(tmp);
    let to = encode(path);
    // SAFETY: both paths are NUL-terminated and live for the synchronous call.
    let moved = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) };
    if moved == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}

/// Reads JSON from `path`; a missing file is the default, a corrupt one is
/// renamed to `<name>.corrupt` and also the default.
pub fn read_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    try_read_json(path).unwrap_or_default()
}

/// As [`read_json`], but a file that exists and cannot be read is an error,
/// so an edit never saves over data it did not see.
fn try_read_json<T: DeserializeOwned + Default>(path: &Path) -> std::io::Result<T> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e),
    };
    Ok(serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        let _ = fs::rename(path, path.with_extension("json.corrupt"));
        T::default()
    }))
}

/// Writes `value` as pretty JSON, atomically.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    write_atomic(path, &bytes)
}

/// The app's files in one directory.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// A store in `dir` (created on first write).
    pub fn new(dir: impl Into<PathBuf>) -> Store {
        Store { dir: dir.into() }
    }

    /// The shared directory of the app and the CLI:
    /// `~/Library/Application Support/com.thuongtin.gemvoice`, or
    /// `GEMVOICE_DATA_DIR` when set (tests, side-by-side profiles).
    pub fn default_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("GEMVOICE_DATA_DIR").filter(|d| !d.is_empty()) {
            return PathBuf::from(dir);
        }
        #[cfg(windows)]
        if let Some(app_data) = std::env::var_os("APPDATA").filter(|d| !d.is_empty()) {
            return PathBuf::from(app_data).join("com.thuongtin.gemvoice");
        }
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        home.join("Library/Application Support/com.thuongtin.gemvoice")
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn load_settings(&self) -> Settings {
        read_json::<Settings>(&self.path("settings.json")).normalized()
    }

    pub fn save_settings(&self, settings: &Settings) -> std::io::Result<()> {
        write_json(&self.path("settings.json"), &settings.clone().normalized())
    }

    pub fn load_history(&self) -> History {
        read_json(&self.path("history.json"))
    }

    pub fn save_history(&self, history: &History) -> std::io::Result<()> {
        // Keep both syncs and the atomic replacement without indenting every entry.
        let started = std::time::Instant::now();
        let bytes = serde_json::to_vec(history).map_err(std::io::Error::other)?;
        let encoded = std::time::Instant::now();
        let result = atomic_write(&self.path("history.json"), &bytes, replace_history);
        crate::debug_log::event(
            "history.save",
            serde_json::json!({
                "encode_us": encoded.duration_since(started).as_micros(),
                "write_sync_us": encoded.elapsed().as_micros(),
                "bytes": bytes.len(), "ok": result.is_ok(),
            }),
        );
        result
    }

    pub fn load_vocabulary(&self) -> Vocabulary {
        read_json(&self.path("vocabulary.json"))
    }

    pub fn save_vocabulary(&self, vocabulary: &Vocabulary) -> std::io::Result<()> {
        write_json(&self.path("vocabulary.json"), vocabulary)
    }

    /// Edits the vocabulary on disk as one transaction: under an exclusive
    /// lock shared with every other process (the app and the CLI), it reads
    /// the latest file, applies `f` and saves. Returns the saved list, so a
    /// copy held in memory never overwrites another process's edit.
    pub fn update_vocabulary<T>(&self, f: impl FnOnce(&mut Vocabulary) -> T) -> std::io::Result<(Vocabulary, T)> {
        fs::create_dir_all(&self.dir)?;
        let lock = File::options().create(true).truncate(false).write(true).open(self.path("vocabulary.lock"))?;
        lock.lock()?;
        let mut vocabulary: Vocabulary = try_read_json(&self.path("vocabulary.json"))?;
        let out = f(&mut vocabulary);
        self.save_vocabulary(&vocabulary)?;
        Ok((vocabulary, out))
    }
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vocab::VocabSource;

    #[cfg(unix)]
    #[test]
    fn an_unreadable_vocabulary_is_not_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        store.update_vocabulary(|v| v.add("Kubernetes", VocabSource::Manual, 1).map(|_| ())).unwrap().1.unwrap();
        let path = dir.path().join("vocabulary.json");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(store.update_vocabulary(|v| v.add("Orca", VocabSource::Manual, 2).map(|_| ())).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(store.load_vocabulary().entries.len(), 1);
    }

    #[test]
    fn roundtrip_and_corruption_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("nested"));
        let mut vocab = store.load_vocabulary();
        assert!(vocab.entries.is_empty());
        vocab.add("GemVoice", VocabSource::Manual, 1).unwrap();
        store.save_vocabulary(&vocab).unwrap();
        assert_eq!(store.load_vocabulary(), vocab);

        // A second store (the CLI) edits the file; the first one's update
        // starts from that edit instead of its own older copy.
        let other = Store::new(dir.path().join("nested"));
        other.update_vocabulary(|v| v.add("Orca", VocabSource::Hex, 2)).unwrap().1.unwrap();
        let (saved, _) = store.update_vocabulary(|v| v.add("Kubernetes", VocabSource::Manual, 3)).unwrap();
        let terms: Vec<&str> = saved.entries.iter().map(|e| e.term.as_str()).collect();
        assert_eq!(terms, ["GemVoice", "Orca", "Kubernetes"]);
        assert_eq!(store.load_vocabulary(), saved);

        fs::write(store.dir().join("history.json"), b"{not json").unwrap();
        assert!(store.load_history().entries.is_empty());
        assert!(store.dir().join("history.json.corrupt").exists());

        let leftovers: Vec<_> = fs::read_dir(store.dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn compact_history_roundtrips_old_and_new_writes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let path = dir.path().join("history.json");
        let mut history = History::default();
        history.push(crate::history::HistoryEntry { transcript: "a\nb".into(), ..Default::default() }, 5);
        write_json(&path, &history).unwrap();
        let old_size = fs::metadata(&path).unwrap().len();
        assert_eq!(store.load_history(), history);
        store.save_history(&history).unwrap();
        assert!(fs::metadata(&path).unwrap().len() < old_size);
        assert_eq!(store.load_history(), history);
    }

    #[test]
    fn settings_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let mut settings = store.load_settings();
        settings.restore_clipboard = false;
        store.save_settings(&settings).unwrap();
        assert!(!store.load_settings().restore_clipboard);
    }
}

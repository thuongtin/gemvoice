//! Offline dictation. The only HTTP client in this module is behind an explicit
//! pack install; recognition has no handle to Gemini or the credential store.

mod download;
mod recognition;
#[cfg(test)]
mod tests;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use serde::Deserialize;

pub use recognition::{Decoded, Preview, Request};

const REVISION: &str = "0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239";

#[derive(Deserialize)]
pub struct Pack {
    pub id: String,
    pub bytes: u64,
    sha256: String,
    /// Recognizer code, English name and native search name.
    pub languages: Vec<[String; 3]>,
}

pub static PACKS: LazyLock<Vec<Pack>> =
    LazyLock::new(|| serde_json::from_str(include_str!("packs.json")).expect("compiled pack catalog"));

struct Asset {
    name: String,
    bytes: u64,
    sha256: String,
}

impl Pack {
    fn asset(&self) -> Asset {
        Asset { name: format!("{}.tzf.gz", self.id), bytes: self.bytes, sha256: self.sha256.clone() }
    }

    fn path(&self, root: &Path) -> PathBuf {
        root.join(format!("{}.tzf.gz", self.id))
    }
}

static SHARED: LazyLock<[Asset; 3]> = LazyLock::new(|| {
    [
        Asset {
            name: "silero_vad.onnx.gz".into(),
            bytes: 1_936_861,
            sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13".into(),
        },
        Asset {
            name: "tinypar.tpar.gz".into(),
            bytes: 714_826,
            sha256: "cc84c450dd4e4fd84932e09f1e4154cced22ce2026a2e949d26ceeca072a4d50".into(),
        },
        Asset {
            name: "tinylid.bin.gz".into(),
            bytes: 3_877_996,
            sha256: "40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876".into(),
        },
    ]
});

pub fn language(code: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|p| p.languages.iter().any(|l| l[0] == code))
}

fn pack(id: &str) -> Result<&'static Pack, String> {
    PACKS.iter().find(|p| p.id == id).ok_or_else(|| "Unknown TinyASR pack".into())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default, Clone)]
pub struct Progress {
    pub active: Option<String>,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
}

pub struct Status {
    pub progress: Progress,
    pub disk: u64,
    pub installed: Vec<String>,
    pub incomplete: Vec<String>,
    pub recovery: bool,
}

#[derive(Default)]
struct Transfer {
    progress: Progress,
    cancel: Arc<AtomicBool>,
}

/// One cache and one download slot per profile.
pub struct Tiny {
    root: PathBuf,
    transfer: Mutex<Transfer>,
    cache: recognition::Cache,
}

impl Tiny {
    pub fn new(data: &Path) -> Arc<Self> {
        Arc::new(Self {
            root: data.join("tinyasr").join(REVISION),
            transfer: Mutex::default(),
            cache: Default::default(),
        })
    }

    pub fn recovery_path(&self) -> PathBuf {
        self.root.parent().expect("model directory").join("last-failed.wav")
    }

    pub fn status(&self) -> Status {
        let progress = lock(&self.transfer).progress.clone();
        let mut disk = 0;
        let mut ready = true;
        for file in SHARED.iter() {
            let size = fs::metadata(self.root.join(&file.name)).map_or(0, |m| m.len());
            disk += size;
            ready &= size == file.bytes;
        }
        let mut installed = Vec::new();
        let mut incomplete = Vec::new();
        for p in PACKS.iter() {
            if let Ok(m) = fs::metadata(p.path(&self.root)) {
                disk += m.len();
                if ready && m.len() == p.bytes {
                    installed.push(p.id.clone());
                } else {
                    incomplete.push(p.id.clone());
                }
            }
        }
        Status { progress, disk, installed, incomplete, recovery: self.recovery_path().is_file() }
    }

    pub fn cancel(&self) {
        lock(&self.transfer).cancel.store(true, Ordering::Release);
    }

    /// Called off the UI thread, including the cache eviction.
    pub fn delete(&self, id: &str) -> Result<(), String> {
        let p = pack(id)?;
        let _writer = self.writer()?;
        if lock(&self.transfer).progress.active.is_some() {
            return Err("Finish or cancel the download first".into());
        }
        let remove = |path| match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("Could not delete the TinyASR files".to_owned()),
        };
        remove(p.path(&self.root))?;
        self.cache.clear();
        if !PACKS.iter().any(|p| p.path(&self.root).exists()) {
            for a in SHARED.iter() {
                remove(self.root.join(&a.name))?;
            }
        }
        Ok(())
    }
}

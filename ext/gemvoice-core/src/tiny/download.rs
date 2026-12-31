//! Keep verified archives compressed on disk. Decode only the exact bytes
//! authenticated on cold load, never a second read of a checked path.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aws_lc_rs::digest::{Context, SHA256};

use super::{Asset, Progress, REVISION, SHARED, Tiny, Transfer, lock, pack};

const CORRUPT: &str = "TinyASR file damaged or incomplete. Delete the pack and download it again.";
const WRITE: &str = "Could not save TinyASR files. Check available disk space.";
const CANCEL: &str = "Download cancelled";

impl Asset {
    pub(super) fn copy(
        &self,
        mut input: impl Read,
        mut out: impl Write,
        cancel: &AtomicBool,
        mut progress: impl FnMut(u64),
    ) -> Result<(), String> {
        let mut hash = Context::new(&SHA256);
        let mut buf = [0; 32 * 1024];
        let mut total = 0;
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(CANCEL.into());
            }
            let n = input.read(&mut buf).map_err(|_| "Could not read TinyASR data. Try again.")?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > self.bytes {
                return Err(CORRUPT.into());
            }
            hash.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(|_| WRITE)?;
            progress(total);
        }
        let digest: String = hash.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        if total != self.bytes || digest != self.sha256 {
            return Err(CORRUPT.into());
        }
        Ok(())
    }

    pub(super) fn read(&self, tiny: &Tiny) -> Result<Vec<u8>, String> {
        let input =
            File::open(tiny.root.join(&self.name)).map_err(|_| "Download a language pack in Settings first.")?;
        let mut bytes = Vec::with_capacity(self.bytes as usize);
        self.copy(input, &mut bytes, &AtomicBool::new(false), |_| {})?;
        let mut output = Vec::new();
        flate2::read::GzDecoder::new(&bytes[..]).read_to_end(&mut output).map_err(|_| CORRUPT)?;
        Ok(output)
    }
}

impl Tiny {
    pub(super) fn writer(&self) -> Result<File, String> {
        fs::create_dir_all(&self.root).map_err(|_| WRITE)?;
        let f = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join("install.lock"))
            .map_err(|_| WRITE)?;
        f.try_lock().map_err(|_| "Another TinyASR install is in progress")?;
        // Only the writer owns staging files. Browsing never removes active downloads.
        for entry in fs::read_dir(&self.root).map_err(|_| WRITE)?.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".tiny-") && name.ends_with(".part") {
                fs::remove_file(entry.path()).map_err(|_| WRITE)?;
            }
        }
        Ok(f)
    }

    pub fn download(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let pack = pack(id)?;
        let cancel = Arc::new(AtomicBool::new(false));
        let mut slot = lock(&self.transfer);
        if slot.progress.active.is_some() {
            return Err("A download is already running".into());
        }
        let total = pack.bytes + SHARED.iter().map(|a| a.bytes).sum::<u64>();
        *slot = Transfer {
            progress: Progress { active: Some(id.into()), total, ..Default::default() },
            cancel: cancel.clone(),
        };
        let tiny = self.clone();
        let started = std::thread::Builder::new().name("tinyasr-download".into()).spawn(move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tiny.install(&pack.asset(), &cancel, fetch)))
                    .unwrap_or_else(|_| Err("TinyASR download failed".into()));
            let mut state = lock(&tiny.transfer);
            state.progress.active = None;
            state.progress.error = result.err().filter(|s| s != CANCEL);
        });
        if started.is_err() {
            slot.progress.active = None;
            return Err("Could not start the download".into());
        }
        Ok(())
    }

    pub(super) fn install<R: Read>(
        &self,
        pack: &Asset,
        cancel: &AtomicBool,
        fetch: impl Fn(&str) -> Result<R, String>,
    ) -> Result<(), String> {
        self.install_set(SHARED.iter().chain([pack]), cancel, fetch)
    }

    pub(super) fn install_set<'a, R: Read>(
        &self,
        assets: impl Iterator<Item = &'a Asset>,
        cancel: &AtomicBool,
        fetch: impl Fn(&str) -> Result<R, String>,
    ) -> Result<(), String> {
        let _writer = self.writer()?;
        let mut staged = Vec::new();
        let mut base = 0;
        for asset in assets {
            if cancel.load(Ordering::Acquire) {
                return Err(CANCEL.into());
            }
            let path = self.root.join(&asset.name);
            let progress = |n| lock(&self.transfer).progress.done = base + n;
            if !File::open(&path).is_ok_and(|f| asset.copy(f, std::io::sink(), cancel, progress).is_ok()) {
                if cancel.load(Ordering::Acquire) {
                    return Err(CANCEL.into());
                }
                let mut tmp = tempfile::Builder::new()
                    .prefix(".tiny-")
                    .suffix(".part")
                    .tempfile_in(&self.root)
                    .map_err(|_| WRITE)?;
                asset.copy(fetch(&asset.name)?, &mut tmp, cancel, progress)?;
                tmp.as_file().sync_all().map_err(|_| WRITE)?;
                staged.push((tmp, path));
            }
            base += asset.bytes;
        }
        // Commit shared dependencies first, then publish the pack in one rename.
        if cancel.load(Ordering::Acquire) {
            return Err(CANCEL.into());
        }
        for (tmp, path) in staged {
            tmp.persist(path).map_err(|_| WRITE)?;
        }
        Ok(())
    }
}

fn fetch(name: &str) -> Result<impl Read + use<>, String> {
    let url = format!("https://huggingface.co/TelegramMessenger/TinyASR/resolve/{REVISION}/models/{name}");
    let response = ureq::get(&url)
        .header("Accept-Encoding", "identity")
        .config()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .call()
        .map_err(|_| "Could not download from Hugging Face. Check the connection and retry.")?;
    Ok(response.into_body().into_reader())
}

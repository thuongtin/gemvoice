//! Optional ducking: lowers the system output volume while recording and
//! restores it afterwards, through AppleScript's `output volume` on macOS
//! and the default output endpoint's volume (Core Audio) on Windows.

use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;

#[cfg(windows)]
pub use super::volume::{output_volume, set_output_volume};

#[cfg(target_os = "macos")]
fn osascript(script: &str) -> Option<String> {
    let out = Command::new("/usr/bin/osascript").args(["-e", script]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Current output volume (0-100), when it can be read.
#[cfg(target_os = "macos")]
pub fn output_volume() -> Option<u8> {
    osascript("output volume of (get volume settings)")?.parse::<u8>().ok()
}

/// Sets the output volume (0-100).
#[cfg(target_os = "macos")]
pub fn set_output_volume(volume: u8) -> bool {
    osascript(&format!("set volume output volume {}", volume.min(100))).is_some()
}

/// The volume to duck to: `percent` of the current one.
pub fn ducked(current: u8, percent: u8) -> u8 {
    ((u16::from(current) * u16::from(percent.min(100))) / 100) as u8
}

/// Notes the volumes of a live duck on disk, so a crash or SIGKILL while
/// ducked cannot leave the Mac quiet: the next start puts the volume back.
#[derive(Clone, Debug, Default)]
pub(crate) struct Journal(Option<PathBuf>);

impl Journal {
    pub(crate) fn at(path: PathBuf) -> Journal {
        Journal(Some(path))
    }

    /// A second instance must not recover an active lease as if it crashed.
    /// The lock has a stable inode, unlike the atomically replaced journal.
    /// Read access lets Windows' `LockFileEx` lock an append-only handle.
    fn exclusive(&self, work: impl FnOnce()) {
        let Some(path) = &self.0 else { return work() };
        if let Some(dir) = path.parent()
            && std::fs::create_dir_all(dir).is_ok()
            && let Ok(file) =
                std::fs::OpenOptions::new().create(true).append(true).read(true).open(path.with_extension("lock"))
            && file.try_lock().is_ok()
        {
            work();
        }
    }

    fn write(&self, saved: u8, ducked: u8) -> bool {
        self.0
            .as_ref()
            .is_none_or(|path| crate::storage::write_atomic(path, format!("{saved} {ducked}").as_bytes()).is_ok())
    }

    fn clear(&self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }

    fn pending(&self) -> bool {
        self.0.as_ref().is_some_and(|path| path.exists())
    }

    /// Restores the saved volume of an interrupted duck, but only while the
    /// volume is still the ducked one: a volume the user moved since stays.
    fn recover(&self, read: impl FnOnce() -> Option<u8>, set: impl FnOnce(u8) -> bool) {
        let Some(path) = &self.0 else { return };
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let mut numbers = text.split_whitespace().map(str::parse::<u8>);
        let (Some(Ok(saved)), Some(Ok(ducked))) = (numbers.next(), numbers.next()) else {
            self.clear();
            return;
        };
        if saved > 100 || ducked > saved || numbers.next().is_some() {
            self.clear();
            return;
        }
        let current = read();
        let restored = if current == Some(ducked) && saved != ducked { set(saved) } else { true };
        // An unreadable volume or a failed restore keeps the note for the next start.
        if current.is_some() && restored {
            self.clear();
        }
    }
}

/// One serialized worker: a subsequent session cannot read a still-ducked
/// volume. Dropping the lease also revokes a request waiting on AppleScript.
#[derive(Default)]
pub(crate) struct Ducker {
    worker: Option<Sender<(u8, Receiver<()>)>>,
    lease: Option<Sender<()>>,
    join: Option<JoinHandle<()>>,
    journal: Journal,
}

impl Ducker {
    /// A ducker that restores the volume of an interrupted previous run
    /// before it ducks anything.
    pub(crate) fn with_journal(journal: Journal) -> Ducker {
        let mut ducker = Ducker::default();
        ducker.journal = journal;
        if ducker.journal.pending() {
            ducker.ensure_worker();
        }
        ducker
    }

    fn ensure_worker(&mut self) {
        if self.worker.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let journal = self.journal.clone();
        let worker = std::thread::Builder::new().name("gemvoice-volume".into()).spawn(move || {
            journal.exclusive(|| journal.recover(output_volume, set_output_volume));
            for (percent, lease) in rx {
                journal.exclusive(|| {
                    if journal.pending() {
                        journal.recover(output_volume, set_output_volume);
                    }
                    run_lease(percent, lease, &journal, output_volume, set_output_volume);
                });
            }
        });
        if let Ok(worker) = worker {
            self.join = Some(worker);
            self.worker = Some(tx);
        }
    }

    pub(crate) fn begin(&mut self, percent: u8) {
        self.end();
        self.ensure_worker();
        let (lease, rx) = mpsc::channel();
        if self.worker.as_ref().is_some_and(|tx| tx.send((percent, rx)).is_ok()) {
            self.lease = Some(lease);
        }
    }

    pub(crate) fn end(&mut self) {
        self.lease = None;
    }
}

impl Drop for Ducker {
    fn drop(&mut self) {
        self.end();
        self.worker = None;
        if let Some(thread) = self.join.take() {
            let _ = thread.join();
        }
    }
}

fn run_lease(
    percent: u8,
    lease: Receiver<()>,
    journal: &Journal,
    read: impl FnOnce() -> Option<u8>,
    mut set: impl FnMut(u8) -> bool,
) {
    let active = || lease.try_recv() == Err(TryRecvError::Empty);
    // Never overwrite the note of an interrupted duck: it holds the volume to restore.
    if !journal.pending()
        && active()
        && let Some(saved) = read()
        && active()
    {
        let target = ducked(saved, percent);
        if target == saved || !journal.write(saved, target) {
            return;
        }
        if active() && set(target) {
            let _ = lease.recv();
            // A failed restore keeps the note so the next start retries it.
            let started = std::time::Instant::now();
            let restored = set(saved);
            crate::debug_log::event(
                "duck.restore",
                serde_json::json!({
                    "ok": restored, "us": started.elapsed().as_micros(),
                }),
            );
            if !restored {
                return;
            }
        }
        journal.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ducked_volume() {
        assert_eq!(ducked(80, 30), 24);
        assert_eq!(ducked(100, 250), 100);
        assert_eq!(ducked(0, 30), 0);
    }

    #[test]
    fn release_during_read_skips_duck_and_release_during_set_restores_once() {
        let (tx, rx) = mpsc::channel();
        run_lease(
            30,
            rx,
            &Journal::default(),
            || {
                drop(tx);
                Some(80)
            },
            |_| panic!("expired lease"),
        );

        let (tx, rx) = mpsc::channel();
        let mut lease = Some(tx);
        let mut writes = Vec::new();
        run_lease(
            30,
            rx,
            &Journal::default(),
            || Some(80),
            |volume| {
                writes.push(volume);
                lease.take();
                true
            },
        );
        assert_eq!(writes, [24, 80]);
    }

    #[test]
    fn the_journal_exists_exactly_while_ducked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("duck.txt");
        let journal = Journal::at(path.clone());
        let (tx, rx) = mpsc::channel();
        let mut lease = Some(tx);
        run_lease(
            30,
            rx,
            &journal,
            || Some(80),
            |volume| {
                if volume == 24 {
                    assert_eq!(std::fs::read_to_string(&path).unwrap(), "80 24");
                    // Release the lease so the worker restores.
                    lease.take();
                }
                true
            },
        );
        assert!(!path.exists());
    }

    #[test]
    fn recovery_restores_only_a_still_ducked_volume() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::at(dir.path().join("duck.txt"));
        let mut set = Vec::new();

        journal.write(80, 24);
        journal.recover(
            || Some(24),
            |v| {
                set.push(v);
                true
            },
        );
        assert_eq!(set, [80]);
        assert!(!journal.pending());

        journal.write(80, 24);
        journal.recover(
            || Some(55),
            |v| {
                set.push(v);
                true
            },
        );
        assert_eq!(set, [80], "the user moved the volume");
        assert!(!journal.pending());

        journal.write(80, 24);
        journal.recover(
            || None,
            |v| {
                set.push(v);
                true
            },
        );
        assert!(journal.pending(), "an unreadable volume keeps the note");
    }

    #[test]
    fn a_failed_restore_keeps_the_note_for_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::at(dir.path().join("duck.txt"));
        journal.write(80, 24);
        journal.recover(|| Some(24), |_| false);
        assert!(journal.pending());
        journal.recover(|| Some(24), |_| true);
        assert!(!journal.pending());
    }

    #[test]
    fn a_lease_never_overwrites_an_unresolved_journal() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::at(dir.path().join("duck.txt"));
        journal.write(80, 24);
        let (tx, rx) = mpsc::channel();
        drop(tx);
        run_lease(30, rx, &journal, || panic!("never read"), |_| panic!("never set"));
        assert_eq!(std::fs::read_to_string(dir.path().join("duck.txt")).unwrap(), "80 24");
    }

    #[test]
    fn a_failed_restore_after_a_duck_keeps_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::at(dir.path().join("duck.txt"));
        let (tx, rx) = mpsc::channel::<()>();
        let mut lease = Some(tx);
        let mut calls = 0;
        run_lease(
            30,
            rx,
            &journal,
            || Some(80),
            |_| {
                calls += 1;
                lease.take();
                calls == 1
            },
        );
        assert_eq!(calls, 2);
        assert!(journal.pending());
    }

    #[test]
    fn a_live_journal_cannot_be_recovered_by_another_instance() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::at(dir.path().join("duck.txt"));
        let mut calls = 0;
        journal.exclusive(|| {
            calls += 1;
            journal.exclusive(|| panic!("lock contention must skip recovery"));
        });
        journal.exclusive(|| calls += 1);
        assert_eq!(calls, 2);
    }

    #[test]
    fn never_duck_without_a_durable_note() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("not-a-directory");
        std::fs::write(&parent, "fixture").unwrap();
        let journal = Journal::at(parent.join("duck.txt"));
        let (_lease, rx) = mpsc::channel();
        run_lease(30, rx, &journal, || Some(80), |_| panic!("no journal"));
    }

    #[test]
    fn a_corrupt_journal_is_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("duck.txt");
        for invalid in ["garbage", "255 20", "20 80", "80 24 extra"] {
            std::fs::write(&path, invalid).unwrap();
            Journal::at(path.clone()).recover(|| panic!("never read"), |_| panic!("never set"));
            assert!(!path.exists());
        }
    }
}

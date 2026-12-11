//! Optional ducking: lowers the system output volume while recording and
//! restores it afterwards, through AppleScript's `output volume`.

use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;

fn osascript(script: &str) -> Option<String> {
    let out = Command::new("/usr/bin/osascript").args(["-e", script]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Current output volume (0-100), when it can be read.
pub fn output_volume() -> Option<u8> {
    osascript("output volume of (get volume settings)")?.parse::<u8>().ok()
}

/// Sets the output volume (0-100).
pub fn set_output_volume(volume: u8) -> bool {
    osascript(&format!("set volume output volume {}", volume.min(100))).is_some()
}

/// The volume to duck to: `percent` of the current one.
pub fn ducked(current: u8, percent: u8) -> u8 {
    ((u16::from(current) * u16::from(percent.min(100))) / 100) as u8
}

/// One serialized worker: a subsequent session cannot read a still-ducked
/// volume. Dropping the lease also revokes a request waiting on AppleScript.
#[derive(Default)]
pub(crate) struct Ducker {
    worker: Option<Sender<(u8, Receiver<()>)>>,
    lease: Option<Sender<()>>,
    join: Option<JoinHandle<()>>,
}

impl Ducker {
    pub(crate) fn begin(&mut self, percent: u8) {
        self.end();
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel();
            let worker = std::thread::Builder::new().name("gemvoice-volume".into()).spawn(move || {
                for (percent, lease) in rx {
                    run_lease(percent, lease, output_volume, set_output_volume);
                }
            });
            let Ok(worker) = worker else { return };
            self.join = Some(worker);
            self.worker = Some(tx);
        }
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

fn run_lease(percent: u8, lease: Receiver<()>, read: impl FnOnce() -> Option<u8>, mut set: impl FnMut(u8) -> bool) {
    let active = || lease.try_recv() == Err(TryRecvError::Empty);
    if active()
        && let Some(saved) = read()
        && active()
        && set(ducked(saved, percent))
    {
        let _ = lease.recv();
        set(saved);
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
            || Some(80),
            |volume| {
                writes.push(volume);
                lease.take();
                true
            },
        );
        assert_eq!(writes, [24, 80]);
    }
}

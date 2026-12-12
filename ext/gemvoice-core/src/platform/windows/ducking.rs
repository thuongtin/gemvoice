//! Output-volume ducking is not ported to Windows in this spike (it would
//! go through the Core Audio endpoint volume API). The engine's calls are
//! accepted and do nothing, so the volume is never changed and there is no
//! journal to recover.

use std::path::PathBuf;

/// Where the macOS build notes a live duck; unused here.
#[derive(Clone, Debug, Default)]
pub(crate) struct Journal;

impl Journal {
    pub(crate) fn at(_path: PathBuf) -> Journal {
        Journal
    }
}

/// A ducker that never changes the volume.
#[derive(Default)]
pub(crate) struct Ducker;

impl Ducker {
    pub(crate) fn with_journal(_journal: Journal) -> Ducker {
        Ducker
    }

    /// Would lower the output volume to `percent`; a no-op on Windows.
    pub(crate) fn begin(&mut self, _percent: u8) {}

    /// Would restore the output volume; a no-op on Windows.
    pub(crate) fn end(&mut self) {}
}

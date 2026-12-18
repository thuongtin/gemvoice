//! Windows clipboard access for explicit Copy, transient pastes and snapshots.
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HWND};
use windows_sys::Win32::Graphics::Gdi::{DeleteEnhMetaFile, GetEnhMetaFileBits, SetEnhMetaFileBits};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, MSG, PM_REMOVE, PeekMessageW,
};

use super::clipboard_policy::{self, Save};

/// The most a fixture clipboard may hold before snapshotting is refused.
const MAX_SAVED_BYTES: usize = 64 * 1024 * 1024;
const SNAPSHOT_TIME_BUDGET: Duration = Duration::from_millis(150);

#[derive(Clone, Copy)]
pub(super) enum OpenPhase {
    Explicit,
    SnapshotPublish,
    Settle,
    Restore,
}

impl OpenPhase {
    pub(super) fn budget(self) -> Duration {
        Duration::from_millis(match self {
            Self::Explicit | Self::SnapshotPublish | Self::Settle => 180,
            Self::Restore => 350,
        })
    }

    pub(super) fn pumps_owner(self) -> bool {
        matches!(self, Self::Settle | Self::Restore)
    }
}

/// The first attempt is immediate, then 2, 4, 8, 16 and at most 20 ms
/// between attempts. No attempts after the deadline (including oversleep).
fn open_until<T>(
    phase: OpenPhase,
    mut cancelled: impl FnMut() -> bool,
    mut attempt: impl FnMut() -> Option<T>,
    elapsed: impl Fn() -> Duration,
    mut pause: impl FnMut(Duration),
) -> Option<T> {
    let mut backoff = Duration::from_millis(2);
    while !cancelled() && elapsed() <= phase.budget() {
        if let Some(session) = attempt() {
            return (!cancelled()).then_some(session);
        }
        let left = phase.budget().saturating_sub(elapsed());
        if left.is_zero() {
            break;
        }
        pause(left.min(backoff));
        backoff = (backoff * 2).min(Duration::from_millis(20));
    }
    None
}

/// The clipboard's sequence number now.
pub fn sequence() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetClipboardSequenceNumber() }
}

/// A message-only window of GemVoice's that owns the clipboard while it
/// writes (a clipboard opened without an owner cannot take data after it
/// was emptied).
pub struct Owner(HWND);

impl Owner {
    pub fn new() -> Owner {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: a message-only STATIC window, destroyed in Drop.
        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        Owner(window)
    }

    /// Opens the clipboard, retrying while another app holds it.
    pub fn open(&self) -> Option<Session<'_>> {
        self.open_for(OpenPhase::Explicit, || false)
    }

    pub(super) fn open_for(&self, phase: OpenPhase, cancelled: impl FnMut() -> bool) -> Option<Session<'_>> {
        if self.0.is_null() {
            return None;
        }
        let start = Instant::now();
        open_until(
            phase,
            cancelled,
            || {
                // SAFETY: our own live window.
                if unsafe { OpenClipboard(self.0) } != 0 { Some(Session { owner: self }) } else { None }
            },
            || start.elapsed(),
            |delay| {
                // Settle and Restore run on gemvoice-paste while our window can
                // still own the clipboard. Pump WM_DESTROYCLIPBOARD so another
                // app's EmptyClipboard can finish without stalling our retry.
                if phase.pumps_owner() {
                    self.wait(delay);
                } else {
                    std::thread::sleep(delay);
                }
            },
        )
    }

    pub(super) fn pump(&self) {
        if !self.0.is_null() {
            // SAFETY: only dispatch messages for this thread's private
            // window. PeekMessage also services pending sent messages,
            // including WM_DESTROYCLIPBOARD from a newer clipboard writer.
            unsafe {
                let mut message = MSG::default();
                for _ in 0..8 {
                    if PeekMessageW(&mut message, self.0, 0, 0, PM_REMOVE) == 0 {
                        break;
                    }
                    DispatchMessageW(&message);
                }
            }
        }
    }

    pub(super) fn wait(&self, duration: Duration) {
        let start = Instant::now();
        loop {
            self.pump();
            let left = duration.saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
    }

    #[cfg(test)]
    pub(super) fn inert() -> Self {
        Self(std::ptr::null_mut())
    }
}

impl Default for Owner {
    fn default() -> Owner {
        Owner::new()
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: our own window.
            unsafe { DestroyWindow(self.0) };
        }
    }
}

/// An open clipboard; closed when dropped.
pub struct Session<'a> {
    owner: &'a Owner,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // SAFETY: opened by this thread in `Owner::open`.
        unsafe { CloseClipboard() };
    }
}

/// One saved format.
#[derive(Clone, PartialEq, Eq)]
enum Data {
    Global(Vec<u8>),
    EnhMetafile(Vec<u8>),
}

impl Data {
    fn bytes(&self) -> &[u8] {
        match self {
            Data::Global(b) | Data::EnhMetafile(b) => b,
        }
    }
}

/// A saved clipboard: every format in its order (an empty clipboard saves
/// as none), and how many advertised formats rendered no data.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Snapshot(Vec<(u32, Data)>, usize);

impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Formats and sizes only: never the contents.
        f.debug_struct("Snapshot")
            .field("formats", &self.0.len())
            .field("bytes", &self.bytes())
            .field("unrendered", &self.1)
            .finish()
    }
}

impl Snapshot {
    pub fn formats(&self) -> usize {
        self.0.len()
    }

    pub fn bytes(&self) -> usize {
        self.0.iter().map(|(_, d)| d.bytes().len()).sum()
    }

    /// Advertised formats whose owner rendered no data (left out).
    pub fn unrendered(&self) -> usize {
        self.1
    }

    /// A fingerprint of every format and its bytes (FNV-1a), for tests that
    /// prove a clipboard came back unchanged without keeping its contents.
    pub fn fingerprint(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut eat = |bytes: &[u8]| {
            for b in bytes {
                hash ^= u64::from(*b);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        };
        for (format, data) in &self.0 {
            eat(&format.to_le_bytes());
            eat(&(data.bytes().len() as u64).to_le_bytes());
            eat(data.bytes());
        }
        hash
    }
}

/// Why the clipboard was not saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveError {
    /// Another app kept the clipboard open.
    Busy,
    Metadata,
    Concealed,
    /// A format is only a handle that cannot be copied.
    Unsupported,
    /// The owner did not render a format, or its data was unreadable.
    Unreadable,
    /// More than [`MAX_SAVED_BYTES`].
    TooLarge,
    TimedOut,
    Cancelled,
}

impl Session<'_> {
    pub(super) fn owns_clipboard(&self) -> bool {
        // SAFETY: only queries. The session keeps the window and lock alive.
        unsafe { GetClipboardOwner() == self.owner.0 }
    }

    /// The formats on the clipboard, in order.
    fn formats(&self) -> Result<Vec<u32>, (SaveError, Option<u32>)> {
        use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
        let mut formats = Vec::new();
        let mut format = 0;
        loop {
            // SAFETY: the clipboard is open on this thread.
            unsafe { SetLastError(0) };
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                // Zero is both end of enumeration and failure.
                return if unsafe { GetLastError() } == 0 { Ok(formats) } else { Err((SaveError::Unreadable, None)) };
            }
            formats.push(format);
        }
    }

    /// Saves every format. A delayed owner may block inside GetClipboardData;
    /// cancellation is checked between formats and before publication.
    pub(super) fn save_cancellable(
        &self,
        tiny: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Snapshot, (SaveError, Option<u32>)> {
        let started = Instant::now();
        let ids = self.formats().map_err(|_| (SaveError::Metadata, None))?;
        let markers = marker_blocks(register_format).ok_or((SaveError::Metadata, None))?;
        let budget = if tiny { 1 } else { MAX_SAVED_BYTES };
        capture_marked(
            ids,
            markers,
            budget,
            cancelled,
            || started.elapsed(),
            format_name,
            |format, how, left| match how {
                Save::Global => read_global(format, left).map(Data::Global),
                Save::EnhMetafile => read_metafile(left).map(Data::EnhMetafile),
                Save::OleMarker | Save::Synthesized => unreachable!("skipped before reading"),
            },
        )
    }

    /// Empties the clipboard and puts `snapshot` back. Every block is made
    /// before the clipboard is emptied. Whether every format went in.
    pub fn put_back(&self, snapshot: &Snapshot) -> bool {
        self.publish(snapshot, true, || true)
    }

    fn publish(&self, snapshot: &Snapshot, stop_on_error: bool, ready: impl FnOnce() -> bool) -> bool {
        let mut blocks: Vec<(u32, Option<HANDLE>, bool)> = snapshot
            .0
            .iter()
            .map(|(format, data)| match data {
                Data::Global(bytes) => (*format, global_from(bytes), false),
                Data::EnhMetafile(bytes) => (*format, metafile_from(bytes), true),
            })
            .collect();
        let prepared = blocks.iter().all(|(_, h, _)| h.is_some());
        // SAFETY: the clipboard is open on this thread.
        if !prepared || !ready() || unsafe { EmptyClipboard() } == 0 {
            blocks.drain(..).for_each(|(_, h, metafile)| drop_handle(h, metafile));
            return false;
        }
        let mut ok = true;
        for (format, handle, metafile) in blocks {
            let Some(handle) = handle else { continue };
            if stop_on_error && !ok {
                drop_handle(Some(handle), metafile);
                continue;
            }
            // SAFETY: on success the system owns the handle.
            let taken = unsafe { !SetClipboardData(format, handle).is_null() };
            if !taken {
                drop_handle(Some(handle), metafile);
            }
            ok &= taken;
        }
        ok
    }

    /// Publish exclusion formats first. A refused marker must never leave
    /// an unmarked transcript available to clipboard history or cloud sync.
    pub(super) fn put_transient(&self, text: &str, ready: impl FnOnce() -> bool) -> bool {
        transient(text, register_format).is_some_and(|snapshot| self.publish(&snapshot, true, ready))
    }

    /// Empties the clipboard and puts `text` there, unmarked (the Copy button).
    pub fn put_text(&self, text: &str) -> bool {
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: a plain byte view of `units`.
        let bytes = unsafe { std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2) };
        let Some(block) = global_from(bytes) else { return false };
        // SAFETY: the clipboard is open on this thread.
        if unsafe { EmptyClipboard() } == 0 {
            free(block);
            return false;
        }
        set(u32::from(CF_UNICODETEXT), block)
    }
}

fn capture_marked(
    mut ids: Vec<u32>,
    markers: Vec<(u32, Data)>,
    budget: usize,
    cancelled: impl Fn() -> bool,
    elapsed: impl Fn() -> Duration,
    name: impl Fn(u32) -> String,
    read: impl FnMut(u32, Save, usize) -> Read<Data>,
) -> Result<Snapshot, (SaveError, Option<u32>)> {
    let own = markers[3].0;
    if clipboard_policy::concealed(&ids, markers[2].0, own) {
        return Err((SaveError::Concealed, None)); // Not an empty, restorable clipboard.
    }
    let own = ids.contains(&own);
    if own {
        ids.retain(|id| !markers.iter().any(|(format, _)| id == format));
    }
    let plan = clipboard_policy::plan(&ids, |id| clipboard_policy::ole_marker(&name(id)))
        .map_err(|id| (SaveError::Unsupported, Some(id)))?;
    let mut saved = capture(plan, budget, cancelled, elapsed, read)?;
    if own {
        saved.0.splice(..0, markers);
    }
    Ok(saved)
}

fn capture(
    plan: Vec<(u32, Save)>,
    budget: usize,
    cancelled: impl Fn() -> bool,
    elapsed: impl Fn() -> Duration,
    mut read: impl FnMut(u32, Save, usize) -> Read<Data>,
) -> Result<Snapshot, (SaveError, Option<u32>)> {
    let mut saved = Vec::with_capacity(plan.len());
    let mut total = 0usize;
    let mut unrendered = 0usize;
    for (format, how) in plan {
        if cancelled() {
            return Err((SaveError::Cancelled, None));
        }
        if matches!(how, Save::Synthesized | Save::OleMarker) {
            continue;
        }
        if elapsed() >= SNAPSHOT_TIME_BUDGET {
            return Err((SaveError::TimedOut, None));
        }
        let read = read(format, how, budget - total);
        if elapsed() >= SNAPSHOT_TIME_BUDGET {
            return Err((SaveError::TimedOut, None));
        }
        let data = match read {
            Read::Data(data) => data,
            Read::Nothing => {
                unrendered += 1;
                continue;
            }
            Read::Failed => return Err((SaveError::Unreadable, Some(format))),
            Read::TooLarge => return Err((SaveError::TooLarge, None)),
        };
        total = total.checked_add(data.bytes().len()).filter(|n| *n <= budget).ok_or((SaveError::TooLarge, None))?;
        saved.push((format, data));
    }
    Ok(Snapshot(saved, unrendered))
}

fn register_format(name: &str) -> Option<u32> {
    use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
    let wide: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: name is NUL-terminated and lives through registration.
    let id = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
    (id != 0).then_some(id)
}

fn marker_blocks(mut register: impl FnMut(&str) -> Option<u32>) -> Option<Vec<(u32, Data)>> {
    let mut formats = Vec::new();
    for name in super::chord::MARKERS {
        formats.push((register(name)?, Data::Global(0u32.to_le_bytes().to_vec())));
    }
    // Older managers expect presence only. If registration fails, keep
    // the three mandatory Microsoft exclusions and deliver normally.
    if let Some(id) = register(super::chord::LEGACY_MARKER) {
        formats.push((id, Data::Global(0u32.to_le_bytes().to_vec())));
    }
    Some(formats)
}

fn transient(text: &str, register: impl FnMut(&str) -> Option<u32>) -> Option<Snapshot> {
    let mut formats = marker_blocks(register)?;
    let bytes = text.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect();
    formats.push((u32::from(CF_UNICODETEXT), Data::Global(bytes)));
    Some(Snapshot(formats, 0))
}

/// The formats that keep a clipboard entry out of the clipboard history
/// (Win+V), the cloud clipboard and clipboard monitors.
fn format_name(format: u32) -> String {
    use windows_sys::Win32::System::DataExchange::GetClipboardFormatNameW;
    let mut buffer = [0u16; 64];
    // SAFETY: the buffer and its length match.
    let len = unsafe { GetClipboardFormatNameW(format, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
}

fn set(format: u32, block: HANDLE) -> bool {
    // SAFETY: the clipboard is open on this thread; on success it owns the block.
    let taken = unsafe { !SetClipboardData(format, block).is_null() };
    if !taken {
        free(block);
    }
    taken
}

fn free(block: HANDLE) {
    // SAFETY: a block of ours the clipboard did not take.
    unsafe { GlobalFree(block) };
}

fn drop_handle(handle: Option<HANDLE>, metafile: bool) {
    let Some(handle) = handle else { return };
    if metafile {
        // SAFETY: a metafile of ours the clipboard did not take.
        unsafe { DeleteEnhMetaFile(handle as _) };
    } else {
        free(handle);
    }
}

/// A movable global block holding `bytes` (at least one byte, as an empty
/// block cannot be locked).
fn global_from(bytes: &[u8]) -> Option<HANDLE> {
    // SAFETY: a fresh block of the right size, filled while locked.
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
        if block.is_null() {
            return None;
        }
        let target = GlobalLock(block).cast::<u8>();
        if target.is_null() {
            GlobalFree(block);
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, bytes.len());
        GlobalUnlock(block);
        Some(block)
    }
}

/// What reading one format found.
enum Read<T> {
    Data(T),
    /// The owner rendered no data for it.
    Nothing,
    /// There was data, but it could not be copied.
    Failed,
    /// The data is larger than what may still be saved; nothing was copied.
    TooLarge,
}

impl<T> Read<T> {
    fn map<U>(self, f: impl FnOnce(T) -> U) -> Read<U> {
        match self {
            Read::Data(t) => Read::Data(f(t)),
            Read::Nothing => Read::Nothing,
            Read::Failed => Read::Failed,
            Read::TooLarge => Read::TooLarge,
        }
    }
}

/// The bytes of a format whose data is a global block, when at most `budget`.
fn read_global(format: u32, budget: usize) -> Read<Vec<u8>> {
    // SAFETY: the clipboard is open on this thread; the block belongs to the
    // clipboard and is only read while locked.
    unsafe {
        let block = GetClipboardData(format);
        if block.is_null() {
            return Read::Nothing;
        }
        let size = GlobalSize(block);
        if size > budget {
            return Read::TooLarge;
        }
        let source = GlobalLock(block).cast::<u8>();
        if source.is_null() {
            return Read::Failed;
        }
        let bytes = std::slice::from_raw_parts(source, size).to_vec();
        GlobalUnlock(block);
        Read::Data(bytes)
    }
}

/// The bytes of the enhanced metafile, when at most `budget`.
fn read_metafile(budget: usize) -> Read<Vec<u8>> {
    // SAFETY: the clipboard is open on this thread; the handle stays the clipboard's.
    unsafe {
        let handle = GetClipboardData(clipboard_policy::cf::ENHMETAFILE);
        if handle.is_null() {
            return Read::Nothing;
        }
        let size = GetEnhMetaFileBits(handle as _, 0, std::ptr::null_mut());
        if size == 0 {
            return Read::Failed;
        }
        if size as usize > budget {
            return Read::TooLarge;
        }
        let mut bytes = vec![0u8; size as usize];
        if GetEnhMetaFileBits(handle as _, size, bytes.as_mut_ptr()) == size { Read::Data(bytes) } else { Read::Failed }
    }
}

fn metafile_from(bytes: &[u8]) -> Option<HANDLE> {
    // SAFETY: the bytes came from GetEnhMetaFileBits.
    let handle = unsafe { SetEnhMetaFileBits(bytes.len() as u32, bytes.as_ptr()) };
    (!handle.is_null()).then_some(handle as HANDLE)
}

/// Why a Copy failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyError {
    /// Another app kept the clipboard open.
    Busy,
    /// The clipboard refused the text.
    Write,
}

/// Puts `text` on the clipboard (the Copy buttons).
pub fn copy(text: &str) -> Result<(), CopyError> {
    let owner = Owner::new();
    let session = owner.open().ok_or(CopyError::Busy)?;
    if session.put_text(text) { Ok(()) } else { Err(CopyError::Write) }
}

/// Leaves the transcript available for manual paste, without history or cloud sync.
pub(super) fn copy_private(text: &str) -> bool {
    let owner = Owner::new();
    owner.open().is_some_and(|session| session.put_transient(text, || true))
}

#[cfg(feature = "test-hooks")]
/// Reads the whole clipboard (tests and the harness: proving a clipboard
/// came back unchanged): why not, and which format, when it cannot.
pub fn read_snapshot() -> Result<Snapshot, (SaveError, Option<u32>)> {
    let owner = Owner::new();
    let session = owner.open().ok_or((SaveError::Busy, None))?;
    session.save_cancellable(false, || false)
}

#[cfg(feature = "test-hooks")]
/// Puts a saved clipboard back unconditionally (the harness's cleanup).
pub fn write_snapshot(snapshot: &Snapshot) -> bool {
    let owner = Owner::new();
    owner.open().is_some_and(|session| session.put_back(snapshot))
}

#[cfg(feature = "test-hooks")]
/// Builds a snapshot from raw formats (the harness's test clipboards).
pub fn snapshot_of(formats: Vec<(u32, Vec<u8>)>) -> Snapshot {
    Snapshot(formats.into_iter().map(|(f, b)| (f, Data::Global(b))).collect(), 0)
}

#[cfg(test)]
#[path = "paste/clipboard_tests.rs"]
mod tests;

//! The Windows clipboard, used in two places only: the Copy buttons (the
//! user asked for the text on the clipboard) and the clipboard insertion
//! into fields that take no write bound to them (see `paste.rs`).
//!
//! For an insertion the whole clipboard is saved first, every format byte
//! for byte, inside the same `OpenClipboard` session that then puts the
//! transcript there, so no other app can copy in between. A clipboard that
//! cannot be saved exactly (a format that is only a handle, data its owner
//! fails to lock) is left untouched and the insertion refused. A
//! delayed-rendered format whose owner renders nothing (`GetClipboardData`
//! gives no data, as the Remote Desktop clipboard does for a format the
//! other side cannot supply) holds nothing any app could paste, so it is
//! left out and counted. The transcript goes on the clipboard marked for no clipboard history, no
//! cloud sync and no clipboard monitors. Restoring checks the sequence
//! number before and inside its own session, so a newer copy by another
//! app is never overwritten.

use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HWND};
use windows_sys::Win32::Graphics::Gdi::{DeleteEnhMetaFile, GetEnhMetaFileBits, SetEnhMetaFileBits};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

use super::clipboard_policy::{self, Save};

/// The most a saved clipboard may hold; a larger one is not saved (and the
/// insertion refused) rather than doubled in memory.
const MAX_SAVED_BYTES: usize = 128 * 1024 * 1024;

/// How often and how long opening a busy clipboard is retried.
const OPEN_ATTEMPTS: u32 = 10;
const OPEN_RETRY: Duration = Duration::from_millis(20);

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
        if self.0.is_null() {
            return None;
        }
        for attempt in 0..OPEN_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(OPEN_RETRY);
            }
            // SAFETY: our own window.
            if unsafe { OpenClipboard(self.0) } != 0 {
                return Some(Session(std::marker::PhantomData));
            }
        }
        None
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
pub struct Session<'a>(std::marker::PhantomData<&'a Owner>);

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
    /// A format is only a handle that cannot be copied.
    Unsupported,
    /// The owner did not render a format, or its data was unreadable.
    Unreadable,
    /// More than [`MAX_SAVED_BYTES`].
    TooLarge,
}

impl Session<'_> {
    /// The formats on the clipboard, in order.
    fn formats(&self) -> Vec<u32> {
        let mut formats = Vec::new();
        let mut format = 0;
        loop {
            // SAFETY: the clipboard is open on this thread.
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                return formats;
            }
            formats.push(format);
        }
    }

    /// Saves every format. Reading a delayed-rendered format asks its owner
    /// to render it now.
    pub fn save(&self) -> Result<Snapshot, (SaveError, Option<u32>)> {
        let plan = clipboard_policy::plan(&self.formats(), |f| clipboard_policy::ole_marker(&format_name(f)))
            .map_err(|f| (SaveError::Unsupported, Some(f)))?;
        let mut saved = Vec::with_capacity(plan.len());
        let mut total = 0usize;
        let mut unrendered = 0usize;
        for (format, how) in plan {
            let read = match how {
                Save::Synthesized | Save::OleMarker => continue,
                // The size is checked before anything is copied, so an
                // oversized clipboard never costs its size in memory.
                Save::Global => read_global(format, MAX_SAVED_BYTES - total).map(Data::Global),
                Save::EnhMetafile => read_metafile(MAX_SAVED_BYTES - total).map(Data::EnhMetafile),
            };
            let data = match read {
                Read::Data(data) => data,
                Read::Nothing => {
                    unrendered += 1;
                    continue;
                }
                Read::Failed => return Err((SaveError::Unreadable, Some(format))),
                Read::TooLarge => return Err((SaveError::TooLarge, None)),
            };
            total += data.bytes().len();
            saved.push((format, data));
        }
        Ok(Snapshot(saved, unrendered))
    }

    /// Empties the clipboard and puts `text` there as Unicode text, marked
    /// for no clipboard history, no cloud clipboard and no clipboard
    /// monitors. Whether every part went in.
    pub fn put_private_text(&self, text: &str) -> bool {
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: plain byte views of the slices below.
        let bytes = unsafe { std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2) };
        let Some(text_block) = global_from(bytes) else { return false };
        let zero = 0u32.to_le_bytes();
        let marks: Vec<(u32, HANDLE)> =
            PRIVACY_FORMATS.iter().filter_map(|name| Some((register(name)?, global_from(&zero)?))).collect();
        let complete = marks.len() == PRIVACY_FORMATS.len();
        // SAFETY: the clipboard is open on this thread and owned by our window after emptying.
        if unsafe { EmptyClipboard() } == 0 {
            free(text_block);
            marks.into_iter().for_each(|(_, h)| free(h));
            return false;
        }
        // The marks go first so a monitor never sees the text unmarked.
        let mut ok = complete;
        for (format, block) in marks {
            ok &= set(format, block);
        }
        ok && set(u32::from(CF_UNICODETEXT), text_block)
    }

    /// Whether the clipboard holds what [`Session::put_private_text`] put
    /// there for `text`: the privacy marks and the same Unicode text.
    pub fn holds_private_text(&self, text: &str) -> bool {
        let formats = self.formats();
        let marked = PRIVACY_FORMATS.iter().all(|name| register(name).is_some_and(|f| formats.contains(&f)));
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: a plain byte view of `units`.
        let expected = unsafe { std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2) };
        marked
            && match read_global(u32::from(CF_UNICODETEXT), expected.len() + 64) {
                // A block may be rounded up past the text: compare the text itself.
                Read::Data(bytes) => bytes.get(..expected.len()) == Some(expected),
                Read::Nothing | Read::Failed | Read::TooLarge => false,
            }
    }

    /// Empties the clipboard and puts `snapshot` back. Every block is made
    /// before the clipboard is emptied. Whether every format went in.
    pub fn put_back(&self, snapshot: &Snapshot) -> bool {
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
        if !prepared || unsafe { EmptyClipboard() } == 0 {
            blocks.drain(..).for_each(|(_, h, metafile)| drop_handle(h, metafile));
            return false;
        }
        let mut ok = true;
        for (format, handle, metafile) in blocks {
            let Some(handle) = handle else { continue };
            // SAFETY: on success the system owns the handle.
            let taken = unsafe { !SetClipboardData(format, handle).is_null() };
            if !taken {
                drop_handle(Some(handle), metafile);
            }
            ok &= taken;
        }
        ok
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

/// The formats that keep a clipboard entry out of the clipboard history
/// (Win+V), the cloud clipboard and clipboard monitors.
const PRIVACY_FORMATS: [&str; 3] =
    ["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard", "ExcludeClipboardContentFromMonitorProcessing"];

/// The name of a registered format (empty for a standard one).
fn format_name(format: u32) -> String {
    use windows_sys::Win32::System::DataExchange::GetClipboardFormatNameW;
    let mut buffer = [0u16; 64];
    // SAFETY: the buffer and its length match.
    let len = unsafe { GetClipboardFormatNameW(format, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
}

fn register(name: &str) -> Option<u32> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated name.
    let id = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
    (id != 0).then_some(id)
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

#[cfg(feature = "test-hooks")]
/// Reads the whole clipboard (tests and the harness: proving a clipboard
/// came back unchanged): why not, and which format, when it cannot.
pub fn read_snapshot() -> Result<Snapshot, (SaveError, Option<u32>)> {
    let owner = Owner::new();
    let session = owner.open().ok_or((SaveError::Busy, None))?;
    session.save()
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

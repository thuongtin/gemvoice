//! Putting a transcript into the target app on Windows, without the
//! clipboard. The target (window and focused control) is armed when the
//! dictation starts; delivery takes it (so a session can insert at most
//! once), checks that the same target still has the focus and can take
//! typing, and only then types the text as `KEYEVENTF_UNICODE` input marked
//! as GemVoice's own (a classic Edit or RichEdit control, Notepad's among
//! them, gets the text in one `EM_REPLACESEL` message instead). A
//! cancelled or failed session disarms, so a late
//! delivery inserts nothing. Delivery never reads or writes the clipboard;
//! only [`copy`], run when the user presses a Copy button, writes it.
//!
//! `SendInput` reaches only the foreground window. A target pinned by the
//! test harness (one of its own Edit controls, never the foreground) gets
//! the text with `EM_REPLACESEL` instead, a single message to that handle.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Serialize;
use serde_json::json;
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW};

use super::SYNTHETIC_EVENT_MARK;
use super::focus::{self, Decision, Target};
use crate::debug_log;

/// What happened to the text. Every outcome but `Pasted` leaves the text
/// in History only, where the user can copy it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PasteOutcome {
    /// The text went into the captured target.
    Pasted,
    /// Kept the variant set of macOS; delivery on Windows never copies.
    Copied,
    /// Typing failed (Windows took fewer events than sent).
    Failed,
    /// "History only" is chosen in Settings: nothing is typed.
    Kept,
    /// No field had the focus when the dictation started or ended.
    NoTarget,
    /// The focus moved to another window or field.
    TargetChanged,
    /// The window that had the focus closed.
    TargetGone,
    /// The focused control does not take typing.
    ReadOnly,
    /// The target runs as administrator.
    Elevated,
    /// The focus moved, or Escape was pressed, while the text was being
    /// typed; the rest was not typed.
    Interrupted,
    /// The focused field could not be identified, so it was not trusted.
    Unverified,
}

/// The line shown after a dictation.
pub fn message(outcome: PasteOutcome) -> &'static str {
    match outcome {
        PasteOutcome::Pasted => "Typed into the app",
        PasteOutcome::Copied => "Copied to the clipboard",
        PasteOutcome::Kept => "Saved to History",
        PasteOutcome::Failed => "Could not type into that app. The text is in History",
        PasteOutcome::NoTarget => "Not typed: no text field had the focus. The text is in History",
        PasteOutcome::TargetChanged => "Not typed: the focus moved. The text is in History",
        PasteOutcome::TargetGone => "Not typed: that window closed. The text is in History",
        PasteOutcome::ReadOnly => "Not typed: that field is read-only. The text is in History",
        PasteOutcome::Elevated => "Not typed: that app runs as administrator. The text is in History",
        PasteOutcome::Interrupted => {
            "Partly typed: stopped when the focus moved or Escape was pressed. The text is in History"
        }
        PasteOutcome::Unverified => "Not typed: GemVoice could not identify the text field. The text is in History",
    }
}

/// The line shown after "Paste last transcript".
pub fn last_message(outcome: PasteOutcome) -> &'static str {
    match outcome {
        PasteOutcome::Pasted => "Typed the last transcript",
        other => message(other),
    }
}

/// `EM_REPLACESEL`.
const EM_REPLACESEL: u32 = 0x00C2;

/// How long a pinned target may take to accept the text.
const SEND_TIMEOUT: Duration = Duration::from_secs(2);

/// The target of the running session; `None` when nothing may be inserted.
static ARMED: Mutex<Option<Target>> = Mutex::new(None);

fn armed() -> std::sync::MutexGuard<'static, Option<Target>> {
    ARMED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Set by Escape while a long text is being typed: the rest is dropped.
static STOP: AtomicBool = AtomicBool::new(false);

/// Remembers where the session that starts now should insert.
pub fn arm(target: Option<Target>) {
    STOP.store(false, Ordering::SeqCst);
    *armed() = target;
}

/// Stops the typing in progress after the current character (Escape).
pub fn stop_typing() {
    STOP.store(true, Ordering::SeqCst);
}

/// Forgets the target: a cancelled or failed session inserts nothing.
pub fn disarm() {
    *armed() = None;
}

/// Why a Copy failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyError {
    /// The text could not be prepared (no memory).
    Alloc,
    /// Another app kept the clipboard open.
    Busy,
    /// The clipboard refused the text.
    Write,
}

/// The clipboard steps a Copy takes, so tests can stand in for Windows.
pub trait Clipboard {
    /// Prepares `units` (NUL-terminated UTF-16) as a block the clipboard can take.
    fn prepare(&mut self, units: &[u16]) -> bool;
    /// Opens the clipboard for this app's owner window.
    fn open(&mut self) -> bool;
    /// Empties it (this app becomes the owner).
    fn empty(&mut self) -> bool;
    /// Hands the prepared block over as `CF_UNICODETEXT`.
    fn set(&mut self) -> bool;
    /// Closes the clipboard.
    fn close(&mut self);
}

/// The Copy sequence: the text is prepared before the clipboard is
/// touched, so a failed allocation never empties it; every step is checked.
pub fn copy_with(clipboard: &mut impl Clipboard, text: &str) -> Result<(), CopyError> {
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    if !clipboard.prepare(&units) {
        return Err(CopyError::Alloc);
    }
    let opened = (0..10).any(|attempt| {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        clipboard.open()
    });
    if !opened {
        return Err(CopyError::Busy);
    }
    let result = if clipboard.empty() && clipboard.set() { Ok(()) } else { Err(CopyError::Write) };
    clipboard.close();
    result
}

/// The real clipboard, owned by a message-only window of GemVoice's (a
/// clipboard opened without an owner window cannot take data after it was
/// emptied).
struct SystemClipboard {
    owner: windows_sys::Win32::Foundation::HWND,
    block: HANDLE,
}

impl SystemClipboard {
    fn new() -> SystemClipboard {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, HWND_MESSAGE};
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: a message-only STATIC window, destroyed in Drop.
        let owner = unsafe {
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
        SystemClipboard { owner, block: std::ptr::null_mut() }
    }
}

impl Clipboard for SystemClipboard {
    fn prepare(&mut self, units: &[u16]) -> bool {
        // SAFETY: a fresh movable block of the right size, filled while locked.
        unsafe {
            let block = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(units));
            if block.is_null() {
                return false;
            }
            let target = GlobalLock(block).cast::<u16>();
            if target.is_null() {
                GlobalFree(block);
                return false;
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), target, units.len());
            GlobalUnlock(block);
            self.block = block;
        }
        true
    }

    fn open(&mut self) -> bool {
        // SAFETY: the owner is this app's window (null only if it could not be made).
        !self.owner.is_null() && unsafe { OpenClipboard(self.owner) } != 0
    }

    fn empty(&mut self) -> bool {
        // SAFETY: the clipboard is open for `owner`.
        unsafe { EmptyClipboard() != 0 }
    }

    fn set(&mut self) -> bool {
        // SAFETY: on success the system owns the block; it is not freed then.
        let ok = unsafe { !SetClipboardData(u32::from(CF_UNICODETEXT), self.block).is_null() };
        if ok {
            self.block = std::ptr::null_mut();
        }
        ok
    }

    fn close(&mut self) {
        // SAFETY: the clipboard was opened by this thread.
        unsafe { CloseClipboard() };
    }
}

impl Drop for SystemClipboard {
    fn drop(&mut self) {
        // SAFETY: a block the clipboard did not take is still ours; the window is ours.
        unsafe {
            if !self.block.is_null() {
                GlobalFree(self.block);
            }
            if !self.owner.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(self.owner);
            }
        }
    }
}

/// Puts `text` on the clipboard as Unicode text. Called only for a Copy
/// button the user pressed; whether it worked.
pub fn copy(text: &str) -> bool {
    let result = copy_with(&mut SystemClipboard::new(), text);
    debug_log::event(
        "clipboard.copy",
        json!({ "ok": result.is_ok(), "error": result.err(), "chars": text.chars().count() }),
    );
    result.is_ok()
}
/// UTF-16 units as key down/up pairs (the `KEYEVENTF_UNICODE` sequence).
pub fn unicode_events(text: &str) -> Vec<(u16, bool)> {
    text.encode_utf16().flat_map(|unit| [(unit, true), (unit, false)]).collect()
}

/// The pause after each character. Many apps (Windows 11 Notepad among
/// them) translate a `VK_PACKET` key only when they get to it, and then
/// read the character of the newest one: a burst types the last character
/// over and over. Measured on Notepad: a burst and 10 to 15 ms lose
/// characters every time, 25 ms now and then under load (`WaitForInputIdle`
/// does not help: the text service lags behind the message loop), so 40 ms.
const CHARACTER_PACE: Duration = Duration::from_millis(40);

/// The second look at the focus before a character, after this pause.
const FOCUS_SETTLE: Duration = Duration::from_millis(20);

/// The text in pieces of one character (one or two UTF-16 units).
pub fn characters(text: &str) -> Vec<String> {
    text.chars().map(String::from).collect()
}

/// Types `text` one character at a time, checking before each one that
/// `still_there` holds: when the user moves the focus mid-way, the rest is
/// not typed. Returns how many characters went in, or `None` when `send`
/// (Windows) refused one.
fn type_paced(text: &str, still_there: impl Fn() -> bool, mut send: impl FnMut(&str) -> bool) -> Option<usize> {
    let mut typed = 0;
    for (i, piece) in characters(text).iter().enumerate() {
        if i > 0 {
            std::thread::sleep(CHARACTER_PACE.saturating_sub(FOCUS_SETTLE));
            if !still_there() {
                return Some(typed);
            }
            // Browsers report a focus move to UI Automation a little after
            // the page made it: look again before each character.
            std::thread::sleep(FOCUS_SETTLE);
            if !still_there() {
                return Some(typed);
            }
        }
        if !send(piece) {
            return None;
        }
        typed += 1;
    }
    Some(typed)
}

fn send_unicode(text: &str) -> bool {
    let inputs: Vec<INPUT> = unicode_events(text)
        .into_iter()
        .map(|(unit, down)| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0,
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | if down { 0 } else { KEYEVENTF_KEYUP },
                    time: 0,
                    dwExtraInfo: SYNTHETIC_EVENT_MARK as usize,
                },
            },
        })
        .collect();
    if inputs.is_empty() {
        return true;
    }
    // SAFETY: `inputs` is a valid array of INPUT of the given length and size.
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    sent as usize == inputs.len()
}

fn replace_selection(control: isize, text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let mut result = 0usize;
    // SAFETY: `wide` is NUL-terminated and outlives the synchronous call;
    // the timeout keeps a hung target from blocking delivery.
    let ok = unsafe {
        SendMessageTimeoutW(
            control as _,
            EM_REPLACESEL,
            1,
            wide.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            SEND_TIMEOUT.as_millis() as u32,
            &mut result,
        )
    };
    ok != 0
}

fn insert(target: Target, text: &str) -> PasteOutcome {
    let ok = if target.pinned {
        replace_selection(target.control, text)
    } else {
        // Last check right before typing: SendInput goes to whatever is in front.
        if focus::capture() != Some(target) {
            return PasteOutcome::TargetChanged;
        }
        // A classic Edit or RichEdit control (Notepad) takes the whole text in
        // one message: exact, atomic and undoable in one step.
        if focus::takes_replace_selection(&target) {
            return if replace_selection(target.control, text) { PasteOutcome::Pasted } else { PasteOutcome::Failed };
        }
        let total = text.chars().count();
        match type_paced(text, || !STOP.load(Ordering::SeqCst) && focus::capture() == Some(target), send_unicode) {
            Some(typed) if typed == total => true,
            Some(typed) => {
                debug_log::event("paste.interrupted", json!({ "typed": typed, "chars": total }));
                return PasteOutcome::Interrupted;
            }
            None => false,
        }
    };
    if ok { PasteOutcome::Pasted } else { PasteOutcome::Failed }
}

/// Inserts `text` into the armed target, at most once per arming. `paste`
/// false ("History only") types nothing and is not an error; the clipboard
/// is never touched, so `restore_clipboard` has nothing to do.
pub fn deliver(text: &str, paste: bool, restore_clipboard: bool, done: impl FnOnce(PasteOutcome)) {
    let target = armed().take();
    deliver_to(target, text, paste, restore_clipboard, done);
}

/// What the decision means for the text, before typing.
fn outcome_of(decision: Decision) -> Result<Target, PasteOutcome> {
    match decision {
        Decision::Insert(t) => Ok(t),
        Decision::NoTarget => Err(PasteOutcome::NoTarget),
        Decision::TargetChanged => Err(PasteOutcome::TargetChanged),
        Decision::TargetGone => Err(PasteOutcome::TargetGone),
        Decision::ReadOnly => Err(PasteOutcome::ReadOnly),
        Decision::Elevated => Err(PasteOutcome::Elevated),
        Decision::Unverified => Err(PasteOutcome::Unverified),
    }
}

/// Inserts into `target` (already taken from the arming) when it still has the focus.
fn deliver_to(
    target: Option<Target>,
    text: &str,
    paste: bool,
    restore_clipboard: bool,
    done: impl FnOnce(PasteOutcome),
) {
    let outcome = if !paste {
        PasteOutcome::Kept
    } else {
        match outcome_of(focus::decide(target, focus::capture(), focus::probe)) {
            Ok(t) => insert(t, text),
            Err(skipped) => skipped,
        }
    };
    debug_log::event(
        "paste.deliver",
        json!({
            "outcome": outcome,
            "paste_wanted": paste,
            "restore_clipboard": restore_clipboard,
            "clipboard_touched": false,
            "pinned": target.is_some_and(|t| t.pinned),
            "chars": text.chars().count(),
        }),
    );
    done(outcome);
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn vietnamese_text_becomes_paired_unicode_events() {
        let events = unicode_events("Xin chào");
        assert_eq!(events.len(), 16);
        assert_eq!(events[0], ('X' as u16, true));
        assert_eq!(events[1], ('X' as u16, false));
    }

    /// Runs on the pure path: engine tests arm the shared slot concurrently.
    #[test]
    fn no_target_or_history_only_inserts_nothing_and_says_why() {
        let mut got = Vec::new();
        deliver_to(None, "x", true, true, |o| got.push(o));
        deliver_to(Some(Target { window: 0, control: 0, element: None, pinned: true }), "x", false, true, |o| {
            got.push(o)
        });
        assert_eq!(got, [PasteOutcome::NoTarget, PasteOutcome::Kept]);
        assert_eq!(message(PasteOutcome::Kept), "Saved to History", "History only is no error");
    }

    #[test]
    fn every_refusal_keeps_the_text_in_history() {
        for outcome in [
            PasteOutcome::Failed,
            PasteOutcome::NoTarget,
            PasteOutcome::TargetChanged,
            PasteOutcome::TargetGone,
            PasteOutcome::ReadOnly,
            PasteOutcome::Elevated,
            PasteOutcome::Interrupted,
            PasteOutcome::Unverified,
        ] {
            assert!(message(outcome).ends_with("The text is in History"), "{outcome:?}");
            assert!(!message(outcome).contains("clipboard"), "{outcome:?}");
        }
    }

    #[test]
    fn only_an_insert_decision_types() {
        let t = Target { window: 1, control: 2, element: Some(3), pinned: false };
        assert_eq!(outcome_of(Decision::Insert(t)), Ok(t));
        assert_eq!(outcome_of(Decision::ReadOnly), Err(PasteOutcome::ReadOnly));
        assert_eq!(outcome_of(Decision::Elevated), Err(PasteOutcome::Elevated));
    }

    #[test]
    fn typing_stops_when_the_focus_moves() {
        let sent = std::cell::RefCell::new(Vec::new());
        let record = |piece: &str| {
            sent.borrow_mut().push(piece.to_owned());
            true
        };
        assert_eq!(type_paced("", || false, record), Some(0));
        let checks = std::cell::Cell::new(0);
        let typed = type_paced(
            "ạb",
            || {
                checks.set(checks.get() + 1);
                false
            },
            record,
        );
        assert_eq!(typed, Some(1), "the focus left before the second character");
        assert_eq!(checks.get(), 1, "the first look already stops it");
        assert_eq!(*sent.borrow(), ["ạ"]);
        assert_eq!(type_paced("xy", || true, |_| false), None, "a refused event is a failure");
        sent.borrow_mut().clear();
        assert_eq!(type_paced("Đà", || true, record), Some(2));
        assert_eq!(*sent.borrow(), ["Đ", "à"]);
    }
    /// A clipboard in memory that fails at a chosen step.
    #[derive(Default)]
    struct FakeClipboard {
        fail: Option<&'static str>,
        steps: Vec<&'static str>,
        held: Option<Vec<u16>>,
        prepared: Option<Vec<u16>>,
        busy_for: u32,
    }

    impl Clipboard for FakeClipboard {
        fn prepare(&mut self, units: &[u16]) -> bool {
            self.steps.push("prepare");
            self.prepared = Some(units.to_vec());
            self.fail != Some("prepare")
        }
        fn open(&mut self) -> bool {
            self.steps.push("open");
            if self.busy_for > 0 {
                self.busy_for -= 1;
                return false;
            }
            self.fail != Some("open")
        }
        fn empty(&mut self) -> bool {
            self.steps.push("empty");
            self.held = None;
            self.fail != Some("empty")
        }
        fn set(&mut self) -> bool {
            self.steps.push("set");
            if self.fail == Some("set") {
                return false;
            }
            self.held = self.prepared.take();
            true
        }
        fn close(&mut self) {
            self.steps.push("close");
        }
    }

    #[test]
    fn copy_prepares_first_then_writes_unicode_and_closes() {
        let mut clip = FakeClipboard::default();
        assert_eq!(copy_with(&mut clip, "Đà Nẵng 😀"), Ok(()));
        assert_eq!(clip.steps, ["prepare", "open", "empty", "set", "close"]);
        let held = clip.held.unwrap();
        assert_eq!(String::from_utf16(&held[..held.len() - 1]).unwrap(), "Đà Nẵng 😀");
        assert_eq!(held.last(), Some(&0));
    }

    #[test]
    fn copy_failures_are_reported_and_never_empty_before_the_data_is_ready() {
        let mut clip = FakeClipboard { fail: Some("prepare"), ..FakeClipboard::default() };
        assert_eq!(copy_with(&mut clip, "x"), Err(CopyError::Alloc));
        assert_eq!(clip.steps, ["prepare"], "the clipboard is not touched");
        let mut clip = FakeClipboard { fail: Some("open"), ..FakeClipboard::default() };
        assert_eq!(copy_with(&mut clip, "x"), Err(CopyError::Busy));
        assert!(!clip.steps.contains(&"empty"));
        let mut clip = FakeClipboard { fail: Some("set"), ..FakeClipboard::default() };
        assert_eq!(copy_with(&mut clip, "x"), Err(CopyError::Write));
        assert_eq!(clip.steps.last(), Some(&"close"), "a failed write still closes");
        let mut clip = FakeClipboard { busy_for: 3, ..FakeClipboard::default() };
        assert_eq!(copy_with(&mut clip, "x"), Ok(()), "a briefly busy clipboard is retried");
    }

    #[test]
    fn a_surrogate_pair_stays_in_one_piece() {
        assert_eq!(characters("ạ😀b"), ["ạ", "😀", "b"]);
        assert_eq!(unicode_events("😀").len(), 4);
    }

    proptest! {
        #[test]
        fn every_unit_is_pressed_and_released_in_order(text in "\\PC{0,64}") {
            let events = unicode_events(&text);
            let units: Vec<u16> = text.encode_utf16().collect();
            prop_assert_eq!(events.len(), units.len() * 2);
            for (i, unit) in units.iter().enumerate() {
                prop_assert_eq!(events[2 * i], (*unit, true));
                prop_assert_eq!(events[2 * i + 1], (*unit, false));
            }
        }
    }
}

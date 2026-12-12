//! Putting a transcript into the target app on Windows, without the
//! clipboard and without global keystrokes. The target (window, focused
//! control and its UI Automation identity) is armed when the dictation
//! starts. Delivery checks that the same target still has the focus and
//! then writes the text with one `EM_REPLACESEL` message sent to that
//! control's own handle: the write is bound to the field, replaces only its
//! selection (text before and after the caret stays), and is one undo step.
//! Only classic Edit and RichEdit controls (Notepad's among them) take that
//! message. Every other field (web pages, apps that draw their own text
//! boxes) is refused: `SendInput` goes to whatever has the focus when the
//! app reads it, so a page that moves the focus mid-way would receive
//! characters meant for another field, and UI Automation can only replace a
//! field's whole value (no undo, the caret jumps to the end). The text then
//! stays in History for the user to copy.
//!
//! A Cancel (Escape, the menu bar item, the main window) that arrives before
//! the write stops it; once the slot is taken the single message is sent
//! and the result reported as it is. Delivery never reads or writes the
//! clipboard; only [`copy`], run when the user presses a Copy button,
//! writes it.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde_json::json;
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW};

use super::focus::{self, Decision, Probe, Target};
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
    /// The control did not take the text (it timed out or refused).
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
    /// The field takes no write bound to it (a web page, an app that draws
    /// its own text boxes), so nothing is inserted.
    Unsupported,
    /// The user cancelled before the text was written.
    Cancelled,
}

impl PasteOutcome {
    /// Whether GemVoice refused to insert, which the HUD shows as a notice
    /// (typed text, History only and a cancel are not refusals).
    pub fn refused(self) -> bool {
        !matches!(self, PasteOutcome::Pasted | PasteOutcome::Copied | PasteOutcome::Kept | PasteOutcome::Cancelled)
    }
}

/// The line shown after a dictation.
pub fn message(outcome: PasteOutcome) -> &'static str {
    match outcome {
        PasteOutcome::Pasted => "Inserted into the app",
        PasteOutcome::Copied => "Copied to the clipboard",
        PasteOutcome::Kept => "Saved to History",
        PasteOutcome::Failed => "Not typed: the field did not take the text. The text is in History",
        PasteOutcome::NoTarget => "Not typed: no text field had the focus. The text is in History",
        PasteOutcome::TargetChanged => "Not typed: the focus moved. The text is in History",
        PasteOutcome::TargetGone => "Not typed: that window closed. The text is in History",
        PasteOutcome::ReadOnly => "Not typed: that field is read-only. The text is in History",
        PasteOutcome::Elevated => "Not typed: that app runs as administrator. The text is in History",
        PasteOutcome::Unsupported => {
            "Not typed: GemVoice inserts only into classic text boxes (like Notepad), not this field. The text is in History"
        }
        PasteOutcome::Cancelled => "Cancelled: nothing typed. The text is in History",
    }
}

/// The line shown after "Paste last transcript".
pub fn last_message(outcome: PasteOutcome) -> &'static str {
    match outcome {
        PasteOutcome::Pasted => "Inserted the last transcript",
        other => message(other),
    }
}

/// `EM_REPLACESEL`.
const EM_REPLACESEL: u32 = 0x00C2;

/// How long the target control may take to accept the text.
const SEND_TIMEOUT: Duration = Duration::from_secs(2);

/// Where the running session may insert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Armed {
    /// Nothing may be inserted.
    Empty,
    /// The target captured at the start, not written yet.
    Ready(Target),
    /// The user cancelled before the write.
    Cancelled,
}

/// The insertion slot of one session: armed at the start, taken right
/// before the single write, so a write happens at most once and a cancel
/// either comes first (nothing written) or after the take (written, and
/// reported so).
pub struct Slot(Mutex<Armed>);

impl Slot {
    pub const fn new() -> Slot {
        Slot(Mutex::new(Armed::Empty))
    }

    fn state(&self) -> MutexGuard<'_, Armed> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers where the session that starts now should insert.
    pub fn arm(&self, target: Option<Target>) {
        *self.state() = target.map_or(Armed::Empty, Armed::Ready);
    }

    /// Forgets the target: a cancelled or failed session inserts nothing.
    pub fn disarm(&self) {
        *self.state() = Armed::Empty;
    }

    /// A cancel while the text is on its way: a target not written yet is
    /// cancelled. Whether it was (false: nothing armed, or already taken).
    pub fn cancel(&self) -> bool {
        let mut state = self.state();
        let ready = matches!(*state, Armed::Ready(_));
        if ready {
            *state = Armed::Cancelled;
        }
        ready
    }

    fn peek(&self) -> Armed {
        *self.state()
    }

    /// Ends a delivery that writes nothing, under one lock: a cancel that
    /// came first is what the user did last and wins over `refused`; a cancel
    /// after this finds nothing armed. The slot is empty afterwards.
    fn settle(&self, refused: PasteOutcome) -> PasteOutcome {
        let mut state = self.state();
        let outcome = if *state == Armed::Cancelled { PasteOutcome::Cancelled } else { refused };
        *state = Armed::Empty;
        outcome
    }

    /// Takes `target` for the write if it is still armed.
    fn take(&self, target: Target) -> Result<(), PasteOutcome> {
        let mut state = self.state();
        let taken = match *state {
            Armed::Ready(t) if t == target => Ok(()),
            Armed::Cancelled => Err(PasteOutcome::Cancelled),
            _ => Err(PasteOutcome::NoTarget),
        };
        *state = Armed::Empty;
        taken
    }
}

impl Default for Slot {
    fn default() -> Slot {
        Slot::new()
    }
}

/// The slot of the app's sessions.
static ARMED: Slot = Slot::new();

/// Remembers where the session that starts now should insert.
pub fn arm(target: Option<Target>) {
    ARMED.arm(target);
}

/// Forgets the target: a cancelled or failed session inserts nothing.
pub fn disarm() {
    ARMED.disarm();
}

/// Cancels the delivery in progress if its text is not written yet.
pub fn cancel() -> bool {
    ARMED.cancel()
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

/// What the decision means for the text, before writing.
fn outcome_of(decision: Decision) -> Result<Target, PasteOutcome> {
    match decision {
        Decision::Insert(t) => Ok(t),
        Decision::NoTarget => Err(PasteOutcome::NoTarget),
        Decision::TargetChanged => Err(PasteOutcome::TargetChanged),
        Decision::TargetGone => Err(PasteOutcome::TargetGone),
        Decision::ReadOnly => Err(PasteOutcome::ReadOnly),
        Decision::Elevated => Err(PasteOutcome::Elevated),
        Decision::Unsupported => Err(PasteOutcome::Unsupported),
    }
}

/// How one delivery ended, and whether its target was a pinned one, as the
/// delivery itself read the slot (`None`: History only, or nothing armed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Delivery {
    outcome: PasteOutcome,
    pinned: Option<bool>,
}

/// The delivery steps with Windows passed in, so tests can order a cancel
/// or a focus move against the write. `look` reads the focused target now,
/// `probe` what Windows says about the armed one, `write` sends the text
/// to the armed control (at most once).
fn deliver_with(
    slot: &Slot,
    text: &str,
    paste: bool,
    look: impl FnOnce() -> Option<Target>,
    probe: impl Fn(&Target) -> Probe,
    write: impl FnOnce(&Target, &str) -> bool,
) -> Delivery {
    if !paste {
        // History only: a cancel that came first is what the user did
        // last, as on the refusal path; one after this finds nothing armed.
        return Delivery { outcome: slot.settle(PasteOutcome::Kept), pinned: None };
    }
    let armed = match slot.peek() {
        Armed::Empty => None,
        Armed::Ready(target) => Some(target),
        Armed::Cancelled => return Delivery { outcome: slot.settle(PasteOutcome::Cancelled), pinned: None },
    };
    let pinned = armed.map(|t| t.pinned);
    let outcome = match outcome_of(focus::decide(armed, look(), probe)) {
        Ok(target) => match slot.take(target) {
            Ok(()) if write(&target, text) => PasteOutcome::Pasted,
            Ok(()) => PasteOutcome::Failed,
            Err(outcome) => outcome,
        },
        // A cancel that came while the checks ran is what the user did last.
        Err(refused) => slot.settle(refused),
    };
    Delivery { outcome, pinned }
}

/// Inserts `text` into the armed target, at most once per arming. `paste`
/// false ("History only") inserts nothing and is not an error; the clipboard
/// is never touched, so `restore_clipboard` has nothing to do.
pub fn deliver(text: &str, paste: bool, restore_clipboard: bool, done: impl FnOnce(PasteOutcome)) {
    let Delivery { outcome, pinned } =
        deliver_with(&ARMED, text, paste, focus::capture, focus::probe, |target, text| {
            replace_selection(target.control, text)
        });
    debug_log::event(
        "paste.deliver",
        json!({
            "outcome": outcome,
            "paste_wanted": paste,
            "restore_clipboard": restore_clipboard,
            "clipboard_touched": false,
            "pinned": pinned,
            "chars": text.chars().count(),
        }),
    );
    done(outcome);
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::cell::RefCell;

    fn field(element: u64) -> Target {
        Target { window: 1, control: 2, element: Some(element), pinned: false }
    }

    const EDIT: Probe = Probe { alive: true, bound: true, read_only: false, elevated: false };

    /// Runs one delivery on its own slot; returns the outcome and what was written.
    fn run(
        slot: &Slot,
        paste: bool,
        now: Option<Target>,
        probe: Probe,
        during_write: impl FnOnce(&Slot),
    ) -> (PasteOutcome, Vec<String>) {
        let written = RefCell::new(Vec::new());
        let delivery = deliver_with(
            slot,
            "Đà Nẵng 😀",
            paste,
            || now,
            |_| probe,
            |_, text| {
                during_write(slot);
                written.borrow_mut().push(text.to_owned());
                true
            },
        );
        (delivery.outcome, written.into_inner())
    }

    #[test]
    fn the_armed_classic_field_gets_the_text_once() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        let (outcome, written) = run(&slot, true, Some(field(7)), EDIT, |_| {});
        assert_eq!(outcome, PasteOutcome::Pasted);
        assert_eq!(written, ["Đà Nẵng 😀"]);
        let (again, written) = run(&slot, true, Some(field(7)), EDIT, |_| {});
        assert_eq!((again, written.len()), (PasteOutcome::NoTarget, 0), "a slot is written at most once");
    }

    #[test]
    fn fields_without_a_bound_write_are_refused_whatever_their_state() {
        for now in [Some(field(7)), Some(field(8)), None] {
            let slot = Slot::new();
            slot.arm(Some(field(7)));
            let web = Probe { bound: false, ..EDIT };
            let (outcome, written) = run(&slot, true, now, web, |_| {});
            assert_eq!(outcome, PasteOutcome::Unsupported, "{now:?}");
            assert!(written.is_empty());
        }
    }

    #[test]
    fn a_moved_closed_read_only_or_elevated_target_gets_nothing() {
        let cases = [
            (Some(field(8)), EDIT, PasteOutcome::TargetChanged),
            (None, EDIT, PasteOutcome::NoTarget),
            (Some(field(7)), Probe { alive: false, ..EDIT }, PasteOutcome::TargetGone),
            (Some(field(7)), Probe { read_only: true, ..EDIT }, PasteOutcome::ReadOnly),
            (Some(field(7)), Probe { elevated: true, ..EDIT }, PasteOutcome::Elevated),
        ];
        for (now, probe, expected) in cases {
            let slot = Slot::new();
            slot.arm(Some(field(7)));
            let (outcome, written) = run(&slot, true, now, probe, |_| {});
            assert_eq!(outcome, expected);
            assert!(written.is_empty(), "{expected:?}");
            assert!(outcome.refused() && message(outcome).starts_with("Not typed"));
        }
    }

    #[test]
    fn a_cancel_before_the_write_writes_nothing() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        assert!(slot.cancel());
        let (outcome, written) = run(&slot, true, Some(field(7)), EDIT, |_| {});
        assert_eq!((outcome, written.len()), (PasteOutcome::Cancelled, 0));
        assert!(!outcome.refused(), "a cancel is no failure notice");
    }

    #[test]
    fn a_cancel_during_the_checks_is_reported_over_the_refusal() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        let written = RefCell::new(0);
        let outcome = deliver_with(
            &slot,
            "x",
            true,
            || {
                assert!(slot.cancel());
                Some(field(8))
            },
            |_| EDIT,
            |_, _| {
                *written.borrow_mut() += 1;
                true
            },
        )
        .outcome;
        assert_eq!((outcome, *written.borrow()), (PasteOutcome::Cancelled, 0));
        assert!(!slot.cancel(), "nothing left armed");
    }

    #[test]
    fn a_refusal_and_a_cancel_agree_on_either_side_of_the_settle() {
        // Cancel first: the cancel stops the session and the delivery says so.
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        assert!(slot.cancel());
        assert_eq!(slot.settle(PasteOutcome::TargetChanged), PasteOutcome::Cancelled);
        assert!(!slot.cancel(), "settled: nothing left armed");
        // Settle first: the refusal stands and the cancel reports it came too late.
        slot.arm(Some(field(7)));
        assert_eq!(slot.settle(PasteOutcome::TargetChanged), PasteOutcome::TargetChanged);
        assert!(!slot.cancel(), "a cancel after the refusal stops nothing");
        assert_eq!(slot.peek(), Armed::Empty);
        // Either way the next session is armed as usual.
        slot.arm(Some(field(9)));
        let (outcome, written) = run(&slot, true, Some(field(9)), EDIT, |_| {});
        assert_eq!((outcome, written.len()), (PasteOutcome::Pasted, 1));
    }

    #[test]
    fn a_cancel_after_the_take_reports_the_write_it_could_not_stop() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        let (outcome, written) = run(&slot, true, Some(field(7)), EDIT, |slot| {
            assert!(!slot.cancel(), "already taken: nothing left to cancel");
        });
        assert_eq!(outcome, PasteOutcome::Pasted);
        assert_eq!(written.len(), 1, "written once, not undone, not retried");
    }

    #[test]
    fn a_late_cancel_does_not_reach_the_next_session() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        assert_eq!(run(&slot, true, Some(field(7)), EDIT, |_| {}).0, PasteOutcome::Pasted);
        assert!(!slot.cancel(), "the session is over");
        slot.arm(Some(field(9)));
        let (outcome, written) = run(&slot, true, Some(field(9)), EDIT, |_| {});
        assert_eq!((outcome, written.len()), (PasteOutcome::Pasted, 1));
        // A cancel of a refused session leaves nothing behind either.
        slot.arm(Some(field(9)));
        assert_eq!(run(&slot, true, Some(field(3)), EDIT, |_| {}).0, PasteOutcome::TargetChanged);
        assert!(!slot.cancel());
    }

    #[test]
    fn history_only_and_no_target_insert_nothing_and_say_why() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        let (outcome, written) = run(&slot, false, Some(field(7)), EDIT, |_| {});
        assert_eq!((outcome, written.len()), (PasteOutcome::Kept, 0));
        assert!(!slot.cancel(), "History only disarms");
        assert_eq!(run(&Slot::new(), true, Some(field(7)), EDIT, |_| {}).0, PasteOutcome::NoTarget);
        assert_eq!(message(PasteOutcome::Kept), "Saved to History", "History only is no error");
    }

    #[test]
    fn history_only_and_a_cancel_agree_on_either_side_of_the_settle() {
        let history_only = |slot: &Slot| {
            deliver_with(slot, "x", false, || unreachable!("not read"), |_| EDIT, |_, _| unreachable!("not written"))
        };
        // Cancel first: the cancel was accepted before the write, so the
        // delivery reports it, not "Saved to History".
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        assert!(slot.cancel());
        assert_eq!(history_only(&slot), Delivery { outcome: PasteOutcome::Cancelled, pinned: None });
        assert!(!slot.cancel(), "settled: nothing left armed");
        // Settle first: History only stands and the cancel says it came too late.
        slot.arm(Some(field(7)));
        assert_eq!(history_only(&slot), Delivery { outcome: PasteOutcome::Kept, pinned: None });
        assert!(!slot.cancel(), "a cancel after History only stops nothing");
        assert_eq!(slot.peek(), Armed::Empty);
        // The next session is armed as usual.
        slot.arm(Some(field(9)));
        assert_eq!(run(&slot, true, Some(field(9)), EDIT, |_| {}).0, PasteOutcome::Pasted);
    }

    #[test]
    fn the_logged_pin_is_the_one_the_delivery_decided_on() {
        let slot = Slot::new();
        let pinned = Target { pinned: true, ..field(7) };
        slot.arm(Some(pinned));
        let delivery = deliver_with(&slot, "x", true, || Some(pinned), |_| EDIT, |_, _| true);
        assert_eq!(delivery, Delivery { outcome: PasteOutcome::Pasted, pinned: Some(true) });
        let delivery = deliver_with(&slot, "x", true, || Some(pinned), |_| EDIT, |_, _| true);
        assert_eq!(delivery, Delivery { outcome: PasteOutcome::NoTarget, pinned: None }, "nothing armed");
        slot.arm(Some(field(7)));
        assert!(slot.cancel());
        let delivery = deliver_with(&slot, "x", true, || Some(field(7)), |_| EDIT, |_, _| true);
        assert_eq!(delivery, Delivery { outcome: PasteOutcome::Cancelled, pinned: None });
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
            PasteOutcome::Unsupported,
            PasteOutcome::Cancelled,
        ] {
            assert!(message(outcome).ends_with("The text is in History"), "{outcome:?}");
            assert!(!message(outcome).contains("clipboard"), "{outcome:?}");
        }
        assert!(!PasteOutcome::Pasted.refused() && !PasteOutcome::Kept.refused());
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

    proptest! {
        /// Whatever the state and the order of a cancel, the text is written
        /// at most once, only into the armed bound field that still has the
        /// focus, and only when no cancel came first.
        #[test]
        fn the_write_goes_only_to_the_armed_bound_field(
            armed in proptest::option::of(0u64..3),
            now in proptest::option::of(0u64..3),
            alive in any::<bool>(),
            bound in any::<bool>(),
            read_only in any::<bool>(),
            elevated in any::<bool>(),
            cancel_first in any::<bool>(),
            paste in any::<bool>(),
        ) {
            let slot = Slot::new();
            slot.arm(armed.map(field));
            if cancel_first {
                slot.cancel();
            }
            let probe = Probe { alive, bound, read_only, elevated };
            let (outcome, written) = run(&slot, paste, now.map(field), probe, |_| {});
            let allowed = paste && !cancel_first && armed.is_some() && armed == now
                && alive && bound && !read_only && !elevated;
            prop_assert_eq!(written.len(), usize::from(allowed));
            prop_assert_eq!(outcome == PasteOutcome::Pasted, allowed);
            prop_assert_eq!(run(&slot, true, now.map(field), probe, |_| {}).1.len(), 0, "never twice");
        }
    }
}

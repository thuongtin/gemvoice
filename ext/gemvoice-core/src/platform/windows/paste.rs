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
    /// The focus moved while the text was being typed; the rest was not typed.
    Interrupted,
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
        PasteOutcome::Interrupted => "Partly typed: the focus moved. The text is in History",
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

/// Remembers where the session that starts now should insert.
pub fn arm(target: Option<Target>) {
    *armed() = target;
}

/// Forgets the target: a cancelled or failed session inserts nothing.
pub fn disarm() {
    *armed() = None;
}

/// Puts `text` on the clipboard as Unicode text. Called only for a Copy
/// button the user pressed; whether it worked.
pub fn copy(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    // Another app may hold the clipboard for a moment.
    // SAFETY: a null owner window is allowed.
    let opened = (0..10).any(|attempt| {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        unsafe { OpenClipboard(std::ptr::null_mut()) != 0 }
    });
    if !opened {
        return false;
    }
    // SAFETY: the clipboard is open; the global block holds `wide` and is
    // handed to the system by SetClipboardData, or freed when that fails.
    let ok = unsafe {
        let ok = EmptyClipboard() != 0 && {
            let block = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
            let filled = !block.is_null() && {
                let target = GlobalLock(block).cast::<u16>();
                if target.is_null() {
                    false
                } else {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
                    GlobalUnlock(block);
                    true
                }
            };
            let set = filled && !SetClipboardData(u32::from(CF_UNICODETEXT), block as HANDLE).is_null();
            if !set && !block.is_null() {
                GlobalFree(block);
            }
            set
        };
        CloseClipboard();
        ok
    };
    debug_log::event("clipboard.copy", json!({ "ok": ok, "chars": text.chars().count() }));
    ok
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
            std::thread::sleep(CHARACTER_PACE);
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
        match type_paced(text, || focus::capture() == Some(target), send_unicode) {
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
        deliver_to(Some(Target { window: 0, control: 0, pinned: true }), "x", false, true, |o| got.push(o));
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
        ] {
            assert!(message(outcome).ends_with("The text is in History"), "{outcome:?}");
            assert!(!message(outcome).contains("clipboard"), "{outcome:?}");
        }
    }

    #[test]
    fn only_an_insert_decision_types() {
        let t = Target { window: 1, control: 2, pinned: false };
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
        assert_eq!(checks.get(), 1);
        assert_eq!(*sent.borrow(), ["ạ"]);
        assert_eq!(type_paced("xy", || true, |_| false), None, "a refused event is a failure");
        sent.borrow_mut().clear();
        assert_eq!(type_paced("Đà", || true, record), Some(2));
        assert_eq!(*sent.borrow(), ["Đ", "à"]);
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

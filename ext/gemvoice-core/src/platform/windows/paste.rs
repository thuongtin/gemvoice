//! Putting a transcript into the target app on Windows, without the
//! clipboard. The target (window and focused control) is armed when the
//! dictation starts; delivery takes it (so a session can insert at most
//! once), checks that the same target still has the focus, and only then
//! types the text as `KEYEVENTF_UNICODE` input marked as GemVoice's own.
//! A cancelled or failed session disarms, so a late delivery inserts
//! nothing. The clipboard is never read or written here.
//!
//! `SendInput` reaches only the foreground window. A target pinned by the
//! spike harness (one of its own Edit controls, never the foreground) gets
//! the text with `EM_REPLACESEL` instead, a single message to that handle.

use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde_json::json;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW};

use super::SYNTHETIC_EVENT_MARK;
use super::focus::{self, Decision, Target};
use crate::debug_log;

/// What happened to the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PasteOutcome {
    /// The text went into the captured target.
    Pasted,
    /// Kept the variant set of macOS; the Windows adapter never copies.
    Copied,
    /// Nothing was inserted (no target, the focus moved, or input failed).
    Failed,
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

/// The Windows adapter never writes the clipboard.
pub fn copy(_text: &str) -> bool {
    false
}

/// UTF-16 units as key down/up pairs (the `KEYEVENTF_UNICODE` sequence).
pub fn unicode_events(text: &str) -> Vec<(u16, bool)> {
    text.encode_utf16().flat_map(|unit| [(unit, true), (unit, false)]).collect()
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

fn insert(target: Target, text: &str) -> bool {
    if target.pinned {
        return replace_selection(target.control, text);
    }
    // Last check right before typing: SendInput goes to whatever is in front.
    focus::capture() == Some(target) && send_unicode(text)
}

/// Inserts `text` into the armed target, at most once per arming. `paste`
/// false (copy-only) is not supported here and inserts nothing; the
/// clipboard is never touched, so `restore_clipboard` has nothing to do.
pub fn deliver(text: &str, paste: bool, restore_clipboard: bool, done: impl FnOnce(PasteOutcome)) {
    let target = armed().take();
    deliver_to(target, text, paste, restore_clipboard, done);
}

/// Inserts into `target` (already taken from the arming) when it still has the focus.
fn deliver_to(
    target: Option<Target>,
    text: &str,
    paste: bool,
    restore_clipboard: bool,
    done: impl FnOnce(PasteOutcome),
) {
    let (outcome, reason) = if !paste {
        (PasteOutcome::Failed, "copy_unsupported")
    } else {
        match focus::decide(target, focus::capture(), focus::alive) {
            Decision::Insert(t) if insert(t, text) => (PasteOutcome::Pasted, "inserted"),
            Decision::Insert(_) => (PasteOutcome::Failed, "input_failed"),
            Decision::NoTarget => (PasteOutcome::Failed, "no_target"),
            Decision::TargetChanged => (PasteOutcome::Failed, "target_changed"),
            Decision::TargetGone => (PasteOutcome::Failed, "target_gone"),
        }
    };
    debug_log::event(
        "paste.deliver",
        json!({
            "outcome": outcome,
            "reason": reason,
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
    fn no_target_copy_only_or_a_dead_handle_inserts_nothing() {
        let mut got = Vec::new();
        deliver_to(None, "x", true, true, |o| got.push(o));
        deliver_to(Some(Target { window: 0, control: 0, pinned: true }), "x", false, true, |o| got.push(o));
        assert_eq!(got, [PasteOutcome::Failed, PasteOutcome::Failed]);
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

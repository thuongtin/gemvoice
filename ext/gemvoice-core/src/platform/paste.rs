//! Putting a transcript into the frontmost app: the text goes on the
//! general pasteboard and a synthetic Cmd+V is posted. Posting keys needs
//! Accessibility; without it the text is only copied (fail-closed: the
//! result says so instead of claiming it pasted). The previous clipboard can
//! be restored afterwards when nothing else changed it meanwhile and the
//! focused element is known to take text: otherwise the Cmd+V may have gone
//! nowhere, so the transcript stays on the clipboard to paste by hand.

use std::time::Duration;

use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation, EventField};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting, NSWorkspace};
use objc2_foundation::{NSArray, NSData, NSString};
use serde::Serialize;
use serde_json::json;

use super::SYNTHETIC_EVENT_MARK;
use super::focus::{self, Focus};
use super::permissions::accessibility_trusted;
use crate::debug_log;
use crate::hotkey::KEY_V;

/// What happened to the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PasteOutcome {
    /// Cmd+V was posted.
    Pasted,
    /// Copied only (by choice or because Accessibility is missing).
    Copied,
    /// The pasteboard refused the text.
    Failed,
}

/// Delay before restoring the clipboard, so the target app reads ours first.
const RESTORE_DELAY: Duration = Duration::from_millis(450);

/// A saved copy of every pasteboard item and type.
struct Snapshot(Vec<Vec<(Retained<NSString>, Retained<NSData>)>>);

fn snapshot(pasteboard: &NSPasteboard) -> Snapshot {
    let items = pasteboard.pasteboardItems().map(|items| items.to_vec()).unwrap_or_default();
    Snapshot(
        items
            .iter()
            .map(|item| {
                item.types().to_vec().into_iter().filter_map(|t| item.dataForType(&t).map(|d| (t, d))).collect()
            })
            .collect(),
    )
}

/// Prepare the saved items before taking ownership. Another application
/// can copy even while a large restore is being assembled.
fn restore(pasteboard: &NSPasteboard, saved: &Snapshot, expected: isize) -> bool {
    if pasteboard.changeCount() != expected {
        return false;
    }
    let items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = saved
        .0
        .iter()
        .map(|entries| {
            let item = NSPasteboardItem::new();
            for (kind, data) in entries {
                item.setData_forType(data, kind);
            }
            ProtocolObject::from_retained(item)
        })
        .collect();
    let items = NSArray::from_retained_slice(&items);
    if pasteboard.changeCount() != expected {
        return false;
    }
    pasteboard.clearContents();
    saved.0.is_empty() || pasteboard.writeObjects(&items)
}

/// Puts `text` on the general pasteboard; returns the new change count.
fn write_text(pasteboard: &NSPasteboard, text: &str) -> Option<isize> {
    pasteboard.clearContents();
    // SAFETY: NSPasteboardTypeString is an immutable framework constant.
    let ok = pasteboard.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
    ok.then(|| pasteboard.changeCount())
}

/// Copies `text` to the clipboard.
pub fn copy(text: &str) -> bool {
    write_text(&NSPasteboard::generalPasteboard(), text).is_some()
}

/// Posts Cmd+V to the frontmost app, marked as GemVoice's own so the key
/// tap does not read it as part of the user's shortcut.
fn post_command_v() -> bool {
    let Ok(source) = CGEventSource::new(CGEventSourceStateID::CombinedSessionState) else {
        return false;
    };
    let (Ok(down), Ok(up)) =
        (CGEvent::new_keyboard_event(source.clone(), KEY_V, true), CGEvent::new_keyboard_event(source, KEY_V, false))
    else {
        return false;
    };
    for event in [&down, &up] {
        event.set_flags(CGEventFlags::CGEventFlagCommand);
        event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, SYNTHETIC_EVENT_MARK);
    }
    down.post(CGEventTapLocation::HID);
    up.post(CGEventTapLocation::HID);
    true
}

/// Pastes `text` into the frontmost app, or only copies it when `paste` is
/// false or Accessibility is not granted. `done` receives the outcome as
/// soon as the keystroke is posted, so the caller never waits on the
/// clipboard restore. With `restore_clipboard`, the previous clipboard then
/// comes back after a short delay unless something else replaced ours first
/// or no text field has focus. Blocks for that delay; call off the main thread.
pub fn deliver(text: &str, paste: bool, restore_clipboard: bool, done: impl FnOnce(PasteOutcome)) {
    let trusted = accessibility_trusted();
    let can_paste = paste && trusted;
    let focus = can_paste.then(focus::focused);
    // Only a known text field may get the old clipboard back: after a Cmd+V
    // into nothing, the transcript must stay pasteable by hand.
    let may_restore = restore_clipboard && focus == Some(Focus::Editable);
    let pasteboard = NSPasteboard::generalPasteboard();
    let (outcome, pending) = deliver_inner(&pasteboard, text, can_paste, may_restore);
    debug_log::event(
        "paste.deliver",
        json!({
            "outcome": outcome,
            "paste_wanted": paste,
            "accessibility": trusted,
            "restore_clipboard": restore_clipboard,
            "focus": focus,
            "restoring": pending.is_some(),
            "chars": text.chars().count(),
            "frontmost": frontmost_bundle_id(),
        }),
    );
    done(outcome);
    if let Some((saved, count)) = pending {
        std::thread::sleep(RESTORE_DELAY);
        let restored = restore(&pasteboard, &saved, count);
        debug_log::event("paste.restore", json!({ "restored": restored }));
    }
}

/// Bundle id of the app that receives the paste (for "pasted into X but
/// nothing appeared" reports).
fn frontmost_bundle_id() -> Option<String> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    app.bundleIdentifier().map(|id| id.to_string())
}

/// Writes and pastes the text; the second value is the clipboard to put back
/// (with the change count of our write) once the target app has read it.
fn deliver_inner(
    pasteboard: &NSPasteboard,
    text: &str,
    can_paste: bool,
    restore_clipboard: bool,
) -> (PasteOutcome, Option<(Snapshot, isize)>) {
    let saved = if can_paste && restore_clipboard {
        let count = pasteboard.changeCount();
        let saved = snapshot(pasteboard);
        if pasteboard.changeCount() != count {
            return (PasteOutcome::Failed, None);
        }
        Some(saved)
    } else {
        None
    };
    let Some(count) = write_text(pasteboard, text) else {
        return (PasteOutcome::Failed, None);
    };
    if !can_paste || !post_command_v() {
        return (PasteOutcome::Copied, None);
    }
    (PasteOutcome::Pasted, saved.map(|saved| (saved, count)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_leaves_a_newer_copy_alone_on_a_private_pasteboard() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        write_text(&board, "initial").unwrap();
        let saved = snapshot(&board);
        let ours = write_text(&board, "fixture").unwrap();
        let newer = write_text(&board, "replacement").unwrap();
        assert!(!restore(&board, &saved, ours));
        assert_eq!(board.changeCount(), newer);
        assert!(restore(&board, &saved, newer));
        // SAFETY: immutable AppKit constant, read only on this private board.
        assert_eq!(board.stringForType(unsafe { NSPasteboardTypeString }).unwrap().to_string(), "initial");
        board.clearContents();
    }
}

//! Automatic delivery runs off the main thread. Only publication and final
//! replacement serialize; no clipboard lock is held while waiting for a read.

mod board;
mod keys;
mod layout;
mod promise;

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use objc2_app_kit::{NSPasteboard, NSWorkspace};
use serde::Serialize;
use serde_json::json;

use super::clipboard_restore::{ClipboardRestore, Decision};
use super::focus::{self, Focus};
use super::settle::PasteSettleGate;
use super::{chromium, pacing, permissions};
use crate::debug_log;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PasteOutcome {
    Pasted,
    Copied,
    Failed,
    PostDenied,
    Interrupted,
    Manual,
}

pub(crate) fn message(outcome: PasteOutcome, paste_wanted: bool) -> &'static str {
    match outcome {
        PasteOutcome::Pasted => "Pasted",
        PasteOutcome::Copied if paste_wanted => "Copied to the clipboard; allow Accessibility to paste automatically",
        PasteOutcome::Copied => "Copied to the clipboard",
        PasteOutcome::Failed => "Could not use the clipboard",
        PasteOutcome::PostDenied => {
            "Allow Accessibility and Post Events for GemVoice in System Settings. Text is in History"
        }
        PasteOutcome::Interrupted => "Typing stopped. Check the field before copying from History",
        PasteOutcome::Manual => "Paste shortcut not sent. Press Command+V to paste manually",
    }
}

static GATE: Mutex<PasteSettleGate> = Mutex::new(PasteSettleGate::new());
static RESTORE: Mutex<ClipboardRestore<board::Snapshot, isize>> = Mutex::new(ClipboardRestore::new());
static CHROMIUM: chromium::Cache = chromium::Cache::new();

pub fn copy(text: &str) -> bool {
    // This can be called on the main thread, which must stay available
    // to service a provider while a worker reads the board.
    let Ok(_lock) = RESTORE.try_lock() else { return false };
    let board = NSPasteboard::generalPasteboard();
    board::write_text(&board, text, false, board.changeCount()).is_some()
}

struct Pending {
    generation: u64,
    offer: Option<promise::Offer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterPaste {
    Restore,
    Materialize,
    Keep,
}

fn after_paste(lazy: bool, read: bool, posted: bool) -> AfterPaste {
    if lazy && (!read || !posted) {
        AfterPaste::Materialize
    } else if posted {
        AfterPaste::Restore
    } else {
        AfterPaste::Keep
    }
}

impl Pending {
    fn finish(self, board: &NSPasteboard, text: &str, posted: bool) {
        let read = posted && self.offer.as_ref().is_some_and(promise::Offer::read);
        let action = after_paste(self.offer.is_some(), read, posted);
        if action == AfterPaste::Restore {
            // Let AppKit finish the requesting callback before clearing the item.
            std::thread::sleep(Duration::from_millis(if read { 100 } else { 450 }));
        }
        let mut state = RESTORE.lock().unwrap_or_else(PoisonError::into_inner);
        let current = board.changeCount();
        let result = match state.finish(self.generation, current) {
            Decision::Superseded => "superseded",
            Decision::ChangedExternally => "changed",
            Decision::Restore(saved) => match action {
                AfterPaste::Restore if board::restore(board, saved, current) => "restored",
                AfterPaste::Materialize if board::write_text(board, text, true, current).is_some() => "kept",
                AfterPaste::Keep => "kept",
                _ => "failed",
            },
        };
        debug_log::event("paste.restore", json!({"result":result,"read":read}));
    }
}

fn clipboard_paste(
    text: &str,
    restore: bool,
    target: i32,
    gap: Duration,
    focus: Focus,
) -> (PasteOutcome, Option<Pending>) {
    let code = layout::key_code();
    let mut state = RESTORE.lock().unwrap_or_else(PoisonError::into_inner);
    let board = NSPasteboard::generalPasteboard();
    let before = board.changeCount();
    let can_offer = restore && promise::available();
    let snapshot_needed = can_offer || (restore && focus == Focus::Editable);
    let saved = if snapshot_needed && !state.owns(before) {
        let Some(snapshot) = board::snapshot(&board) else { return (PasteOutcome::Failed, None) };
        Some(snapshot)
    } else {
        None
    };
    if !keys::frontmost(target) {
        return (PasteOutcome::Interrupted, None);
    }
    // A provider may have spent time rendering the old clipboard.
    let lazy = can_offer && promise::available();
    let temporary = lazy || (restore && focus == Focus::Editable);
    let result = if lazy {
        promise::offer_lazily(&board, text, before).map(|(mark, offer)| (mark, Some(offer)))
    } else {
        board::write_text(&board, text, temporary, before).map(|mark| (mark, None))
    };
    let Some((mark, offer)) = result else { return (PasteOutcome::Failed, None) };
    let generation = state.publish(before, mark, saved);
    if !temporary {
        state.keep(generation);
    }
    let pending = temporary.then_some(Pending { generation, offer });
    std::thread::sleep(gap);
    let posted = board.changeCount() == mark && keys::command_v(code, gap, target);
    let outcome = if posted {
        PasteOutcome::Pasted
    } else if board.changeCount() == mark {
        PasteOutcome::Manual
    } else {
        PasteOutcome::Interrupted
    };
    (outcome, pending)
}

fn deliver_inner(text: &str, paste: bool, restore: bool) -> (PasteOutcome, Option<Pending>) {
    let trusted = permissions::accessibility_trusted();
    if paste && !permissions::automatic_allowed(trusted) {
        return (PasteOutcome::PostDenied, None);
    }
    if !paste || !trusted {
        return (if copy(text) { PasteOutcome::Copied } else { PasteOutcome::Failed }, None);
    }
    let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
        return (PasteOutcome::Interrupted, None);
    };
    let target = keys::pid(&app);
    let bundle = app.bundleIdentifier().map(|id| id.to_string()).unwrap_or_default();
    let paced = pacing::paced_typing(&bundle);
    let typing = paced
        || app
            .bundleURL()
            .and_then(|url| url.path())
            .is_some_and(|path| CHROMIUM.needs_typing(target, Path::new(&path.to_string())));
    let mut gate = GATE.lock().unwrap_or_else(PoisonError::into_inner);
    let wait = gate.remaining(Instant::now());
    if !wait.is_zero() {
        std::thread::sleep(wait);
    }
    let focus = if restore && !typing { focus::focused() } else { Focus::Unknown };
    let result = if typing {
        let typed = keys::type_text(text, target, paced);
        (if typed { PasteOutcome::Pasted } else { PasteOutcome::Interrupted }, None)
    } else {
        clipboard_paste(text, restore, target, pacing::gap(&bundle), focus)
    };
    if result.0 == PasteOutcome::Pasted {
        gate.posted(Instant::now());
    }
    debug_log::event("paste.target", json!({"focus":focus,"typing":typing,"paced":paced,"frontmost":bundle}));
    result
}

pub fn deliver(text: &str, paste: bool, restore_clipboard: bool, done: impl FnOnce(PasteOutcome)) {
    objc2::rc::autoreleasepool(|_| {
        let (outcome, pending) = deliver_inner(text, paste, restore_clipboard);
        debug_log::event(
            "paste.deliver",
            json!({
                "outcome":outcome,"paste_wanted":paste,"restore_clipboard":restore_clipboard,
                "restoring":pending.is_some(),"chars":text.chars().count()
            }),
        );
        done(outcome);
        if let Some(pending) = pending {
            pending.finish(&NSPasteboard::generalPasteboard(), text, outcome == PasteOutcome::Pasted);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn a_promise_never_restores_without_a_read(lazy: bool, read: bool, posted: bool) {
            let action = after_paste(lazy, read, posted);
            prop_assert_eq!(action == AfterPaste::Restore, posted && (!lazy || read));
            prop_assert_eq!(action == AfterPaste::Materialize, lazy && (!posted || !read));
            prop_assert_eq!(action == AfterPaste::Keep, !lazy && !posted);
        }
    }
}

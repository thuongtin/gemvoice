//! Automatic delivery runs off the main thread. Only publication and final
//! replacement serialize; no clipboard lock is held while waiting for a read.

mod board;
mod keys;
mod layout;
mod promise;

#[cfg(test)]
pub(crate) use keys::guarded_chunks;

use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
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
    FilePromise,
    Cancelled,
    Interrupted,
    Manual,
    ModifiersHeld,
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
        PasteOutcome::FilePromise => "Clipboard has a pending file transfer. Your dictation is in History",
        PasteOutcome::Cancelled => "Typing cancelled. Check the field for partial text. Full text is in History",
        PasteOutcome::Interrupted => "Typing stopped. Check the field before copying from History",
        PasteOutcome::ModifiersHeld => "Release modifier keys to paste. Text is in History",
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
    mark: isize,
    retention: Duration,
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
        let observation = self
            .offer
            .as_ref()
            .filter(|_| posted)
            .map_or(promise::Read::None, |offer| offer.read(self.generation, self.mark, board, self.retention));
        let read = observation == promise::Read::AfterPost;
        let rendered = read || observation == promise::Read::Ambiguous;
        let action = after_paste(self.offer.is_some(), rendered, posted);
        if action == AfterPaste::Restore && observation != promise::Read::Ambiguous {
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
        debug_log::event(
            "paste.restore",
            json!({"result":result,"read":read,"ambiguous_read":observation == promise::Read::Ambiguous}),
        );
    }
}

#[derive(Default)]
struct Preparation {
    layout_us: u128,
    snapshot_us: u128,
    focus_us: u128,
    focus: Option<Focus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Delivery {
    Lazy,
    Eager { temporary: bool },
}

impl Delivery {
    fn publish(self, board: &NSPasteboard, text: &str, before: isize) -> Option<(isize, Option<promise::Offer>)> {
        match self {
            Self::Lazy => promise::offer_lazily(board, text, before).map(|(mark, offer)| (mark, Some(offer))),
            Self::Eager { temporary } => board::write_text(board, text, temporary, before).map(|mark| (mark, None)),
        }
    }
}

impl Preparation {
    // Cache only the AX answer. A lazy offer restores on a read and
    // takes precedence over that answer whenever the run loop permits.
    fn delivery(&mut self, restore: bool, available: impl FnOnce() -> bool, probe: impl FnOnce() -> Focus) -> Delivery {
        if restore && available() {
            return Delivery::Lazy;
        }
        if restore && self.focus.is_none() {
            let start = Instant::now();
            self.focus = Some(probe());
            self.focus_us = start.elapsed().as_micros();
        }
        Delivery::Eager { temporary: restore && self.focus == Some(Focus::Editable) }
    }
}

fn clipboard_paste(
    text: &str,
    restore: bool,
    target: i32,
    gap: Duration,
    preparation: &mut Preparation,
    cancel: &AtomicBool,
) -> (PasteOutcome, Option<Pending>) {
    let start = Instant::now();
    let code = layout::key_code();
    preparation.layout_us = start.elapsed().as_micros();
    let identity = focus::TypingTarget::capture(target);
    let same_focus =
        || keys::frontmost(target) && focus::TypingTarget::capture(target) == identity && keys::frontmost(target);
    if !keys::wait_for_release(cancel) {
        return (
            if cancel.load(Ordering::Acquire) { PasteOutcome::Cancelled } else { PasteOutcome::ModifiersHeld },
            None,
        );
    }
    if !same_focus() {
        return (PasteOutcome::Interrupted, None);
    }
    if !keys::modifiers_released() {
        return (PasteOutcome::ModifiersHeld, None);
    }
    // Probe likely eager targets before locking. This is only a hint.
    preparation.delivery(restore, promise::available, focus::focused);
    let snapshot = Instant::now();
    let mut state = RESTORE.lock().unwrap_or_else(PoisonError::into_inner);
    let board = NSPasteboard::generalPasteboard();
    let before = board.changeCount();
    // The promise check applies even when AppKit cannot serve a lazy
    // offer or AX cannot classify the current field.
    let saved = if restore && !state.owns(before) {
        match board::snapshot(&board) {
            Ok(snapshot) => Some(snapshot),
            Err(board::SnapshotError::IncompleteFilePromise) => return (PasteOutcome::FilePromise, None),
            Err(board::SnapshotError::Unreadable) => return (PasteOutcome::Failed, None),
        }
    } else {
        None
    };
    preparation.snapshot_us = snapshot.elapsed().as_micros();
    // A menu may have closed or opened while rendering the old board.
    let delivery = preparation.delivery(restore, promise::available, focus::focused);
    let (mark, offer) = match publish_checked(same_focus, cancel, || delivery.publish(&board, text, before)) {
        Ok(published) => published,
        Err(outcome) => return (outcome, None),
    };
    let generation = state.publish(before, mark, saved);
    if let Some(offer) = &offer {
        offer.bind(generation);
    }
    std::thread::sleep(gap);
    let outcome = post_published(&board, &mut state, generation, mark, cancel, same_focus, |ready| {
        keys::command_v(code, gap, || {
            if !ready() || !keys::modifiers_released() {
                return false;
            }
            if let Some(offer) = &offer {
                offer.post_started();
            }
            true
        })
    });
    if outcome == PasteOutcome::Pasted
        && let Some(offer) = &offer
    {
        offer.post_completed();
    }
    if matches!(delivery, Delivery::Eager { temporary: false }) || !state.owns(mark) {
        state.keep(generation);
        return (outcome, None);
    }
    (
        outcome,
        Some(Pending {
            generation,
            mark,
            retention: Duration::from_millis(if gap.as_millis() > 3 { 2000 } else { 900 }),
            offer,
        }),
    )
}

fn publish_checked<T>(
    same_focus: impl FnOnce() -> bool,
    cancel: &AtomicBool,
    publish: impl FnOnce() -> Option<T>,
) -> Result<T, PasteOutcome> {
    if !same_focus() {
        return Err(PasteOutcome::Interrupted);
    }
    if cancel.load(Ordering::Acquire) {
        return Err(PasteOutcome::Cancelled);
    }
    publish().ok_or(PasteOutcome::Failed)
}

fn post_published(
    board: &NSPasteboard,
    state: &mut ClipboardRestore<board::Snapshot, isize>,
    generation: u64,
    mark: isize,
    cancel: &AtomicBool,
    same_focus: impl Fn() -> bool,
    post: impl FnOnce(&dyn Fn() -> bool) -> bool,
) -> PasteOutcome {
    // publish can carry over the previous dictation's original even if
    // restore was just turned off. Keep it until the key-down decision.
    let reversible = state.owns(mark);
    let cancelled = || cancel.load(Ordering::Acquire);
    let focus_refused = Cell::new(false);
    if post(&|| {
        let changed = !same_focus();
        focus_refused.set(changed);
        !changed && board.changeCount() == mark && !cancelled()
    }) {
        return PasteOutcome::Pasted;
    }
    let current = board.changeCount();
    if cancelled() || focus_refused.get() {
        let outcome = if focus_refused.get() { PasteOutcome::Interrupted } else { PasteOutcome::Cancelled };
        if !reversible {
            return outcome;
        }
        return match state.finish(generation, current) {
            Decision::Restore(saved) => {
                if board::restore(board, saved, mark) {
                    outcome
                } else {
                    PasteOutcome::Failed
                }
            }
            Decision::ChangedExternally | Decision::Superseded => PasteOutcome::Interrupted,
        };
    }
    if current == mark { PasteOutcome::Manual } else { PasteOutcome::Interrupted }
}

fn deliver_inner(text: &str, paste: bool, restore: bool, cancel: &AtomicBool) -> (PasteOutcome, Option<Pending>) {
    if cancel.load(Ordering::Acquire) {
        return (PasteOutcome::Cancelled, None);
    }
    let trusted = permissions::accessibility_trusted();
    if paste && !permissions::automatic_allowed(trusted) {
        return (PasteOutcome::PostDenied, None);
    }
    if (!paste || !trusted) && restore {
        // Legacy AX denial normally falls back to Copy, but this automatic
        // write must also leave an unfulfilled file promise untouched.
        let state = RESTORE.lock().unwrap_or_else(PoisonError::into_inner);
        let board = NSPasteboard::generalPasteboard();
        let before = board.changeCount();
        if !state.owns(before) {
            match board::snapshot(&board) {
                Ok(_) => {}
                Err(board::SnapshotError::IncompleteFilePromise) => return (PasteOutcome::FilePromise, None),
                Err(board::SnapshotError::Unreadable) => return (PasteOutcome::Failed, None),
            }
        }
        if cancel.load(Ordering::Acquire) {
            return (PasteOutcome::Cancelled, None);
        }
        let ok = board::write_text(&board, text, false, before).is_some();
        return (if ok { PasteOutcome::Copied } else { PasteOutcome::Failed }, None);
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
    let identity = if paced {
        let Some(identity) = focus::TypingTarget::capture(target) else { return (PasteOutcome::Interrupted, None) };
        Some(identity)
    } else {
        None
    };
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
    let mut preparation = Preparation::default();
    let result = if typing {
        let typed = keys::type_text(text, target, identity.as_ref(), cancel);
        let outcome = if typed {
            PasteOutcome::Pasted
        } else if cancel.load(Ordering::Acquire) {
            PasteOutcome::Cancelled
        } else {
            PasteOutcome::Interrupted
        };
        (outcome, None)
    } else {
        clipboard_paste(text, restore, target, pacing::gap(&bundle), &mut preparation, cancel)
    };
    if result.0 == PasteOutcome::Pasted {
        gate.posted(Instant::now());
    }
    drop(gate);
    debug_log::event(
        "paste.target",
        json!({
            "focus": preparation.focus.unwrap_or(Focus::Unknown), "typing": typing, "paced": paced,
            "preparation": {
                "layout_us": preparation.layout_us, "snapshot_us": preparation.snapshot_us, "focus_us": preparation.focus_us,
            },
            "settle_us": wait.as_micros(),
        }),
    );
    result
}

pub fn deliver(text: &str, paste: bool, restore_clipboard: bool, done: impl FnOnce(PasteOutcome)) {
    deliver_cancellable(text, paste, restore_clipboard, &AtomicBool::new(false), done);
}

pub(crate) fn deliver_cancellable(
    text: &str,
    paste: bool,
    restore_clipboard: bool,
    cancel: &AtomicBool,
    done: impl FnOnce(PasteOutcome),
) {
    objc2::rc::autoreleasepool(|_| {
        let start = Instant::now();
        let (outcome, pending) = deliver_inner(text, paste, restore_clipboard, cancel);
        debug_log::event(
            "paste.deliver",
            json!({
                "outcome":outcome,"paste_wanted":paste,"restore_clipboard":restore_clipboard,
                "deliver_us": start.elapsed().as_micros(),
                "restoring":pending.is_some(),
                "chars":text.chars().count()
            }),
        );
        done(outcome);
        if let Some(pending) = pending {
            pending.finish(&NSPasteboard::generalPasteboard(), text, outcome == PasteOutcome::Pasted);
        }
    });
}

// Carbon lazily initializes a process-wide flavor translation table even
// for distinct private boards. Mirror production's serialization in tests.
#[cfg(test)]
fn private_board_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn latest_mode_wins_and_ax_runs_at_most_once(
            restore: bool, initial: bool, after_snapshot: bool, editable: bool,
        ) {
            let mut prep = Preparation::default();
            let mut calls = 0;
            let answer = if editable { Focus::Editable } else { Focus::Unknown };
            let mut probe = || { calls += 1; answer };
            prep.delivery(restore, || initial, &mut probe);
            let delivery = prep.delivery(restore, || after_snapshot, probe);
            let expected = if restore && after_snapshot {
                Delivery::Lazy
            } else {
                Delivery::Eager { temporary: restore && editable }
            };
            prop_assert_eq!(delivery, expected);
            let needs_focus = restore && (!initial || !after_snapshot);
            prop_assert_eq!(calls, usize::from(needs_focus));
            prop_assert_eq!(prep.focus, needs_focus.then_some(answer));
        }
    }

    #[test]
    fn same_process_focus_change_during_snapshot_never_publishes() {
        let _guard = private_board_guard();
        let board = NSPasteboard::pasteboardWithUniqueName();
        let before = board::write_text(&board, "original", false, board.changeCount()).unwrap();
        let original = board::snapshot(&board).unwrap();
        let cancel = AtomicBool::new(false);
        let captured = (42, 1, 1);
        for current in [(42, 1, 2), (42, 2, 1)] {
            let result = publish_checked(
                || current == captured,
                &cancel,
                || Delivery::Eager { temporary: true }.publish(&board, "new", before),
            );
            assert!(matches!(result, Err(PasteOutcome::Interrupted)));
            assert_eq!(board.changeCount(), before);
        }
        use objc2_app_kit::NSPasteboardTypeString;
        // SAFETY: immutable AppKit constant on a private test pasteboard.
        assert_eq!(board.stringForType(unsafe { NSPasteboardTypeString }).unwrap().to_string(), "original");
        drop(original);
        board.clearContents();
    }

    #[test]
    fn focus_refusal_after_publish_restores_only_the_current_clipboard_generation() {
        use objc2_app_kit::NSPasteboardTypeString;
        let _guard = private_board_guard();
        for (external_copy, superseded) in [(false, false), (true, false), (false, true)] {
            let board = NSPasteboard::pasteboardWithUniqueName();
            let mut state = ClipboardRestore::new();
            let before = board::write_text(&board, "original", false, board.changeCount()).unwrap();
            let saved = board::snapshot(&board).unwrap();
            let mark = board::write_text(&board, "offer", true, before).unwrap();
            let generation = state.publish(before, mark, Some(saved));

            if external_copy {
                board::write_text(&board, "external", false, mark).unwrap();
            }
            if superseded {
                state.publish(mark, mark, None);
            }

            let captured = (42, 1, 1);
            let current = Cell::new(captured);
            let mut sent = true;
            let outcome = post_published(
                &board,
                &mut state,
                generation,
                mark,
                &AtomicBool::new(false),
                || current.get() == captured,
                |ready| {
                    current.set((42, 1, 2));
                    sent = ready();
                    sent
                },
            );
            assert!(!sent);
            assert_eq!(outcome, PasteOutcome::Interrupted);
            // SAFETY: immutable AppKit constant on a private test pasteboard.
            let content = board.stringForType(unsafe { NSPasteboardTypeString }).unwrap().to_string();
            assert_eq!(
                content,
                if external_copy {
                    "external"
                } else if superseded {
                    "offer"
                } else {
                    "original"
                }
            );
            assert_eq!(state.owns(mark), superseded);
            board.clearContents();
        }
    }

    #[test]
    fn escape_between_publish_and_key_down_stops_the_chord() {
        use objc2_app_kit::NSPasteboardTypeString;
        let _guard = private_board_guard();
        for (restore, inherited) in [(false, false), (true, false), (false, true)] {
            let board = NSPasteboard::pasteboardWithUniqueName();
            let mut state = ClipboardRestore::new();
            let cancel = AtomicBool::new(false);
            let mut before = board::write_text(&board, "original", false, board.changeCount()).unwrap();
            if inherited {
                let original = board::snapshot(&board).unwrap();
                let previous = board::write_text(&board, "previous", true, before).unwrap();
                state.publish(before, previous, Some(original));
                before = previous;
            }
            let saved = restore.then(|| board::snapshot(&board).unwrap());
            let mark = board::write_text(&board, "new", restore, before).unwrap();
            let generation = state.publish(before, mark, saved);
            let mut sent = false;
            let outcome = post_published(
                &board,
                &mut state,
                generation,
                mark,
                &cancel,
                || true,
                |ready| {
                    cancel.store(true, Ordering::Release);
                    sent = ready();
                    sent
                },
            );
            let reversible = restore || inherited;
            assert!(!sent);
            assert_eq!(outcome, PasteOutcome::Cancelled);
            // SAFETY: immutable AppKit constant on a private test pasteboard.
            let text = board.stringForType(unsafe { NSPasteboardTypeString }).unwrap();
            assert_eq!(text.to_string(), if reversible { "original" } else { "new" });
            assert!(!state.owns(mark));
            board.clearContents();
        }
    }

    #[test]
    fn escape_never_rolls_back_an_intervening_copy() {
        let _guard = private_board_guard();
        let board = NSPasteboard::pasteboardWithUniqueName();
        let mut state = ClipboardRestore::new();
        let cancel = AtomicBool::new(false);
        let before = board::write_text(&board, "original", false, board.changeCount()).unwrap();
        let saved = board::snapshot(&board).unwrap();
        let mark = board::write_text(&board, "offer", true, before).unwrap();
        let generation = state.publish(before, mark, Some(saved));
        let external = board::write_text(&board, "external", false, mark).unwrap();
        cancel.store(true, Ordering::Release);
        let outcome = post_published(&board, &mut state, generation, mark, &cancel, || true, |ready| ready());
        assert_eq!(outcome, PasteOutcome::Interrupted);
        assert_eq!(board.changeCount(), external);
        board.clearContents();
    }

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

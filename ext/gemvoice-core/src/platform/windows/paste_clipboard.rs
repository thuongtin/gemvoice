//! The clipboard insertion: for a field that takes no write bound to it (a
//! web page, an Electron or WinUI app, a terminal), when the user allows
//! it. Stricter than Hex's paste, which it follows (MIT):
//!
//! 1. One clipboard session saves every format and puts the transcript
//!    there, marked for no history, no cloud sync and no monitors. A
//!    clipboard that cannot be saved exactly is left alone and the text
//!    stays in History. A transcript of GemVoice's still on the clipboard
//!    (a paste moments ago) is not saved: that paste's original is kept.
//! 2. The paste waits (up to 2 s) for Shift, Alt and Windows to come up, and
//!    400 ms more for a Remote Desktop client.
//! 3. Right before the keys: the foreground window, its process, the focused
//!    control and element must be the ones captured at the start, the
//!    clipboard must still hold the transcript, and no cancel may have come.
//!    Otherwise no key is sent and the user's clipboard comes back at once.
//! 4. Ctrl+V (Ctrl+Shift+V for Windows Terminal) goes out. Windows taking only part
//!    of it (UIPI, an elevated window) releases what was pressed and the
//!    insertion counts as refused.
//! 5. After 500 ms (3 s for Remote Desktop) the user's clipboard comes back,
//!    only while the clipboard still holds this paste and no newer paste
//!    took over.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde_json::json;

use super::clipboard::{self, Owner, Snapshot};
use super::clipboard_policy::{Due, PutBack, Restorer, Timing, timing};
use super::focus::{Shape, Target};
use super::keystroke::{self, Sent};
use super::paste::{PasteOutcome, Slot};
use crate::debug_log;

/// Why the transcript never reached the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StageError {
    /// The clipboard stayed open in another app.
    Busy,
    /// The clipboard holds data that cannot be saved exactly.
    Unsaved,
    /// The clipboard refused the transcript (the user's clipboard was put back).
    Write,
    /// Another clipboard owner took over as the write session closed.
    Changed,
}

/// The transcript on the clipboard, and what to put back.
#[derive(Debug)]
pub struct Staged<S> {
    pub generation: u64,
    pub original: S,
    /// The sequence number with the transcript on the clipboard.
    pub ours: u32,
}

/// The Windows side of a clipboard insertion, so tests can stand in for it.
pub trait Desk {
    type Saved;
    /// One clipboard session: begins a restore generation, saves the
    /// clipboard (or takes over a pending original) and puts `text` there.
    fn stage(&mut self, text: &str) -> Result<Staged<Self::Saved>, StageError>;
    fn sequence(&mut self) -> u32;
    /// Waits for Shift, Alt and Windows to come up; false when they did not
    /// or `stop` said so.
    fn wait_modifiers(&mut self, stop: &dyn Fn() -> bool) -> bool;
    fn pause(&mut self, how_long: Duration);
    /// The target that has the focus now.
    fn look(&mut self) -> Option<Target>;
    fn send(&mut self, shape: &Shape) -> Sent;
    fn commit(&mut self, generation: u64, original: Self::Saved, ours: u32) -> bool;
    /// The restore of `generation` is due while the clipboard has sequence
    /// number `now`: puts the pending original back while still holding it.
    fn restore_due(&mut self, generation: u64, now: u32) -> Due<PutBack>;
    /// Puts `saved` back if the clipboard still has sequence number `ours`
    /// (checked again inside the session).
    fn put_back(&mut self, saved: &Self::Saved, ours: u32) -> PutBack;
}

/// How long a restore waits before trying a busy clipboard again, and how
/// often it tries.
const RETRY_AFTER: Duration = Duration::from_millis(250);
const RESTORE_ATTEMPTS: u32 = 4;

/// Puts the user's clipboard back right away. A busy clipboard is not a
/// reason to drop it: it becomes a pending restore a moment later.
fn put_back_now<D: Desk>(desk: &mut D, staged: Staged<D::Saved>, trace: &mut Trace) -> Option<Pending> {
    let result = desk.put_back(&staged.original, staged.ours);
    trace.restored_now = Some(result == PutBack::Restored);
    (result == PutBack::Busy && desk.commit(staged.generation, staged.original, staged.ours))
        .then_some(Pending { generation: staged.generation, after: RETRY_AFTER })
}

/// A restore to run after the outcome is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pending {
    pub generation: u64,
    pub after: Duration,
}

/// What the insertion did, for the log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Trace {
    pub stage_error: Option<StageError>,
    pub sent: Option<Sent>,
    pub restored_now: Option<bool>,
    pub remote: bool,
    pub shift: bool,
}

/// Steps 1 to 4 for the taken `target`; the slot is in its writing state.
pub fn insert<D: Desk>(
    desk: &mut D,
    slot: &Slot,
    target: Target,
    shape: Shape,
    text: &str,
) -> (PasteOutcome, Option<Pending>, Trace) {
    let Timing { before_keys, before_restore } = timing(shape.remote);
    let mut trace = Trace {
        remote: shape.remote,
        shift: shape.shortcut == super::clipboard_policy::Shortcut::ControlShiftV,
        ..Trace::default()
    };
    let staged = match desk.stage(text) {
        Ok(staged) => staged,
        Err(error) => {
            trace.stage_error = Some(error);
            let refused = match error {
                StageError::Unsaved => PasteOutcome::ClipboardKept,
                StageError::Changed => PasteOutcome::ClipboardChanged,
                StageError::Busy | StageError::Write => PasteOutcome::Failed,
            };
            return (slot.abandon(refused), None, trace);
        }
    };
    if !before_keys.is_zero() {
        desk.pause(before_keys);
    }
    let released = desk.wait_modifiers(&|| slot.cancel_requested());
    let refusal = if !released {
        Some(PasteOutcome::KeysHeld)
    } else if desk.look() != Some(target) {
        Some(PasteOutcome::TargetChanged)
    } else if desk.sequence() != staged.ours {
        Some(PasteOutcome::ClipboardChanged)
    } else {
        None
    };
    let committed = match refusal {
        Some(refused) => Err(slot.abandon(refused)),
        None => slot.commit(),
    };
    if let Err(outcome) = committed {
        let pending = put_back_now(desk, staged, &mut trace);
        return (outcome, pending, trace);
    }
    let sent = desk.send(&shape);
    trace.sent = Some(sent);
    if !sent.complete {
        // Nothing or only part went out: the keys pressed are released. With
        // no V the target never read the clipboard; with one it may still.
        if !sent.v_sent {
            let pending = put_back_now(desk, staged, &mut trace);
            return (PasteOutcome::Blocked, pending, trace);
        }
        let pending = desk
            .commit(staged.generation, staged.original, staged.ours)
            .then_some(Pending { generation: staged.generation, after: before_restore });
        return (PasteOutcome::Blocked, pending, trace);
    }
    let pending = desk
        .commit(staged.generation, staged.original, staged.ours)
        .then_some(Pending { generation: staged.generation, after: before_restore });
    (PasteOutcome::Pasted, pending, trace)
}

/// What a restore did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Restore {
    Restored,
    /// The clipboard changed inside the restore's own session.
    LostRace,
    ChangedExternally,
    Superseded,
    /// The clipboard stayed busy on every attempt; the original is still
    /// pending, for the next paste to carry on.
    Busy,
}

/// Step 5: waits, then puts the user's clipboard back if it may, trying a
/// busy clipboard again a few times.
pub fn restore<D: Desk>(desk: &mut D, pending: Pending) -> Restore {
    desk.pause(pending.after);
    for attempt in 0..RESTORE_ATTEMPTS {
        if attempt > 0 {
            desk.pause(RETRY_AFTER);
        }
        let now = desk.sequence();
        match desk.restore_due(pending.generation, now) {
            Due::Restore(PutBack::Restored) => return Restore::Restored,
            Due::Restore(PutBack::Changed) => return Restore::LostRace,
            Due::Restore(PutBack::Busy) => {}
            Due::ChangedExternally => return Restore::ChangedExternally,
            Due::Superseded => return Restore::Superseded,
        }
    }
    Restore::Busy
}

/// Puts `saved` back in a clipboard session of its own, only while the
/// clipboard still has sequence number `ours`.
fn put_back_session(saved: &Snapshot, ours: u32) -> PutBack {
    let owner = Owner::new();
    let Some(session) = owner.open() else { return PutBack::Busy };
    if clipboard::sequence() == ours && session.put_back(saved) { PutBack::Restored } else { PutBack::Changed }
}

/// The pending restore of the app's pastes.
static RESTORER: Mutex<Restorer<Snapshot>> = Mutex::new(Restorer::new());

/// The real Windows desk. Each clipboard session gets an owner window of
/// its own that is destroyed right after it closes: the paste thread pumps
/// no messages while it waits, and an owner window kept on it would stall
/// any app that empties the clipboard meanwhile (`EmptyClipboard` sends
/// the owner `WM_DESTROYCLIPBOARD` and waits for the answer), as the
/// harness found. A destroyed owner leaves the data and no owner behind.
pub struct SystemDesk {
    /// Formats, bytes and unrendered formats of the saved clipboard, and
    /// whether it was carried over from the previous paste, for the log.
    pub saved: Option<(usize, usize, usize, bool)>,
}

impl SystemDesk {
    pub fn new() -> SystemDesk {
        SystemDesk { saved: None }
    }
}

impl Default for SystemDesk {
    fn default() -> SystemDesk {
        SystemDesk::new()
    }
}

fn restorer() -> std::sync::MutexGuard<'static, Restorer<Snapshot>> {
    RESTORER.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk for SystemDesk {
    type Saved = Snapshot;

    fn stage(&mut self, text: &str) -> Result<Staged<Snapshot>, StageError> {
        let owner = Owner::new();
        let session = owner.open().ok_or(StageError::Busy)?;
        let (generation, carried) = restorer().begin(clipboard::sequence());
        let carried_over = carried.is_some();
        let original = match carried {
            Some(original) => original,
            None => session.save().map_err(|(error, format)| {
                debug_log::event("paste.clipboard_unsaved", json!({ "error": error, "format": format }));
                StageError::Unsaved
            })?,
        };
        self.saved = Some((original.formats(), original.bytes(), original.unrendered(), carried_over));
        if !session.put_private_text(text) {
            session.put_back(&original);
            return Err(StageError::Write);
        }
        drop(session);
        // Closing can advance the sequence as Windows synthesizes formats.
        // Do not reopen (a reader may be holding the clipboard) or adopt
        // another owner's sequence, even if its new copy matches our text.
        let ours = owner.owned_sequence().ok_or(StageError::Changed)?;
        drop(owner);
        Ok(Staged { generation, original, ours })
    }

    fn sequence(&mut self) -> u32 {
        clipboard::sequence()
    }

    fn wait_modifiers(&mut self, stop: &dyn Fn() -> bool) -> bool {
        keystroke::wait_for_modifiers(keystroke::MODIFIER_WAIT, stop)
    }

    fn pause(&mut self, how_long: Duration) {
        std::thread::sleep(how_long);
    }

    fn look(&mut self) -> Option<Target> {
        super::focus::capture()
    }

    fn send(&mut self, shape: &Shape) -> Sent {
        keystroke::send_paste(shape.shortcut, shape.thread)
    }

    fn commit(&mut self, generation: u64, original: Snapshot, ours: u32) -> bool {
        restorer().commit(generation, original, ours)
    }

    fn restore_due(&mut self, generation: u64, now: u32) -> Due<PutBack> {
        restorer().due_with(generation, now, |saved| put_back_session(saved, now))
    }

    fn put_back(&mut self, saved: &Snapshot, ours: u32) -> PutBack {
        put_back_session(saved, ours)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::clipboard_policy::Shortcut;

    fn field() -> Target {
        Target { window: 1, pid: 4, control: 2, element: Some(3), pinned: false }
    }

    const SHAPE: Shape = Shape { shortcut: Shortcut::ControlV, remote: false, thread: 0 };

    /// A clipboard and desktop in memory. `during` runs at a named step.
    struct Fake<'a> {
        clipboard: String,
        seq: u32,
        restorer: Restorer<String>,
        focus: Option<Target>,
        unsaved: bool,
        replaced_at_close: bool,
        held: bool,
        /// How many put-backs find the clipboard open in another app.
        busy: u32,
        sent: Option<usize>,
        log: Vec<String>,
        during: Option<(&'static str, Step<'a>)>,
    }

    /// Something another app or the user does at a named step.
    type Step<'a> = Box<dyn FnMut(&mut FakeState) + 'a>;

    struct FakeState {
        clipboard: String,
        seq: u32,
        focus: Option<Target>,
    }

    impl<'a> Fake<'a> {
        fn new(clipboard: &str) -> Fake<'a> {
            Fake {
                clipboard: clipboard.into(),
                seq: 100,
                restorer: Restorer::new(),
                focus: Some(field()),
                unsaved: false,
                replaced_at_close: false,
                held: false,
                busy: 0,
                sent: None,
                log: Vec::new(),
                during: None,
            }
        }

        fn at(&mut self, step: &'static str) {
            self.log.push(step.into());
            if let Some((when, f)) = self.during.as_mut()
                && *when == step
            {
                let mut state = FakeState { clipboard: self.clipboard.clone(), seq: self.seq, focus: self.focus };
                f(&mut state);
                (self.clipboard, self.seq, self.focus) = (state.clipboard, state.seq, state.focus);
            }
        }
    }

    impl Desk for Fake<'_> {
        type Saved = String;
        fn stage(&mut self, text: &str) -> Result<Staged<String>, StageError> {
            self.at("stage");
            let (generation, carried) = self.restorer.begin(self.seq);
            let original = match carried {
                Some(o) => o,
                None if self.unsaved => return Err(StageError::Unsaved),
                None => self.clipboard.clone(),
            };
            self.clipboard = text.into();
            self.seq += 1;
            if self.replaced_at_close {
                self.seq += 1;
                return Err(StageError::Changed);
            }
            Ok(Staged { generation, original, ours: self.seq })
        }
        fn sequence(&mut self) -> u32 {
            self.seq
        }
        fn wait_modifiers(&mut self, stop: &dyn Fn() -> bool) -> bool {
            self.at("wait");
            !self.held && !stop()
        }
        fn pause(&mut self, _: Duration) {
            self.at("pause");
        }
        fn look(&mut self) -> Option<Target> {
            self.at("look");
            self.focus
        }
        fn send(&mut self, _: &Shape) -> Sent {
            self.at("send");
            let total = 4;
            let sent = self.sent.unwrap_or(total);
            Sent { complete: sent == total, v_sent: sent >= 2, sent, total }
        }
        fn commit(&mut self, generation: u64, original: String, ours: u32) -> bool {
            self.restorer.commit(generation, original, ours)
        }
        fn restore_due(&mut self, generation: u64, now: u32) -> Due<PutBack> {
            let mut restorer = std::mem::take(&mut self.restorer);
            let due = restorer.due_with(generation, now, |saved| self.put_back(saved, now));
            self.restorer = restorer;
            due
        }
        fn put_back(&mut self, saved: &String, ours: u32) -> PutBack {
            self.at("put_back");
            if self.busy > 0 {
                self.busy -= 1;
                return PutBack::Busy;
            }
            if self.seq != ours {
                return PutBack::Changed;
            }
            self.clipboard = saved.clone();
            self.seq += 1;
            PutBack::Restored
        }
    }

    fn taken(slot: &Slot) {
        slot.arm(Some(field()));
        assert!(slot.take_for_clipboard(field()).is_ok());
    }

    #[test]
    fn a_normal_paste_sends_once_and_brings_the_clipboard_back() {
        let mut desk = Fake::new("user data");
        let slot = Slot::new();
        taken(&slot);
        let (outcome, pending, _) = insert(&mut desk, &slot, field(), SHAPE, "Đà Nẵng 😀");
        assert_eq!(outcome, PasteOutcome::Pasted);
        assert_eq!(desk.clipboard, "Đà Nẵng 😀", "the target reads the transcript");
        assert_eq!(restore(&mut desk, pending.unwrap()), Restore::Restored);
        assert_eq!(desk.clipboard, "user data");
        assert_eq!(desk.log.iter().filter(|s| *s == "send").count(), 1);
        assert!(!slot.cancel(), "nothing left to cancel");
    }

    #[test]
    fn a_focus_move_before_the_keys_sends_nothing_and_restores_at_once() {
        let mut desk = Fake::new("user data");
        desk.during = Some(("wait", Box::new(|s: &mut FakeState| s.focus = Some(Target { control: 9, ..field() }))));
        let slot = Slot::new();
        taken(&slot);
        let (outcome, pending, trace) = insert(&mut desk, &slot, field(), SHAPE, "x");
        assert_eq!((outcome, pending), (PasteOutcome::TargetChanged, None));
        assert!(!desk.log.contains(&"send".to_owned()));
        assert_eq!((desk.clipboard.as_str(), trace.restored_now), ("user data", Some(true)));
    }

    #[test]
    fn another_apps_copy_before_the_keys_stops_the_paste_and_stays() {
        let mut desk = Fake::new("user data");
        desk.during = Some((
            "look",
            Box::new(|s: &mut FakeState| {
                s.clipboard = "their copy".into();
                s.seq += 1;
            }),
        ));
        let slot = Slot::new();
        taken(&slot);
        let (outcome, _, trace) = insert(&mut desk, &slot, field(), SHAPE, "x");
        assert_eq!(outcome, PasteOutcome::ClipboardChanged);
        assert!(!desk.log.contains(&"send".to_owned()));
        assert_eq!((desk.clipboard.as_str(), trace.restored_now), ("their copy", Some(false)), "never overwritten");
    }

    #[test]
    fn a_replacement_owner_at_close_never_pastes_or_restores_even_with_identical_text() {
        let mut desk = Fake::new("user data");
        desk.replaced_at_close = true;
        let slot = Slot::new();
        taken(&slot);
        let (outcome, pending, trace) = insert(&mut desk, &slot, field(), SHAPE, "identical copy");
        assert_eq!((outcome, pending), (PasteOutcome::ClipboardChanged, None));
        assert_eq!(trace.stage_error, Some(StageError::Changed));
        assert_eq!(trace.restored_now, None);
        assert_eq!(desk.log, ["stage"]);
        assert_eq!(desk.clipboard, "identical copy");
    }

    #[test]
    fn another_apps_copy_after_the_paste_is_not_overwritten() {
        let mut desk = Fake::new("user data");
        desk.during = Some((
            "pause",
            Box::new(|s: &mut FakeState| {
                s.clipboard = "their copy".into();
                s.seq += 1;
            }),
        ));
        let slot = Slot::new();
        taken(&slot);
        let (outcome, pending, _) = insert(&mut desk, &slot, field(), SHAPE, "x");
        assert_eq!(outcome, PasteOutcome::Pasted);
        assert_eq!(restore(&mut desk, pending.unwrap()), Restore::ChangedExternally);
        assert_eq!(desk.clipboard, "their copy");
    }

    #[test]
    fn a_cancel_before_the_keys_sends_nothing_and_one_after_reports_the_paste() {
        let slot = Slot::new();
        let mut desk = Fake::new("user data");
        taken(&slot);
        assert!(slot.cancel(), "accepted while the keys are not out");
        let (outcome, _, _) = insert(&mut desk, &slot, field(), SHAPE, "x");
        assert_eq!(outcome, PasteOutcome::Cancelled);
        assert!(!desk.log.contains(&"send".to_owned()));
        assert_eq!(desk.clipboard, "user data");

        let mut desk = Fake::new("user data");
        taken(&slot);
        let (outcome, pending, _) = insert(&mut desk, &slot, field(), SHAPE, "x");
        assert!(!slot.cancel(), "too late once the keys are out");
        assert_eq!(outcome, PasteOutcome::Pasted);
        assert!(pending.is_some());
    }

    #[test]
    fn an_unsaved_clipboard_is_left_alone() {
        let mut desk = Fake::new("handle-only data");
        desk.unsaved = true;
        let slot = Slot::new();
        taken(&slot);
        let (outcome, pending, _) = insert(&mut desk, &slot, field(), SHAPE, "x");
        assert_eq!((outcome, pending), (PasteOutcome::ClipboardKept, None));
        assert_eq!((desk.clipboard.as_str(), desk.seq), ("handle-only data", 100), "untouched");
    }

    #[test]
    fn held_modifiers_and_a_blocked_send_refuse() {
        let mut desk = Fake::new("user data");
        desk.held = true;
        let slot = Slot::new();
        taken(&slot);
        assert_eq!(insert(&mut desk, &slot, field(), SHAPE, "x").0, PasteOutcome::KeysHeld);
        assert_eq!(desk.clipboard, "user data");

        let mut desk = Fake::new("user data");
        desk.sent = Some(1);
        taken(&slot);
        let (outcome, pending, _) = insert(&mut desk, &slot, field(), SHAPE, "x");
        assert_eq!((outcome, pending), (PasteOutcome::Blocked, None));
        assert_eq!(desk.clipboard, "user data", "no V went out: restored at once");

        let mut desk = Fake::new("user data");
        desk.sent = Some(2);
        taken(&slot);
        let (outcome, pending, _) = insert(&mut desk, &slot, field(), SHAPE, "x");
        assert_eq!(outcome, PasteOutcome::Blocked);
        assert_eq!(restore(&mut desk, pending.unwrap()), Restore::Restored, "V went out: restored after the delay");
        assert_eq!(desk.clipboard, "user data");
    }

    #[test]
    fn back_to_back_pastes_bring_back_the_users_clipboard_not_a_transcript() {
        let mut desk = Fake::new("user data");
        let slot = Slot::new();
        taken(&slot);
        let (_, first, _) = insert(&mut desk, &slot, field(), SHAPE, "one");
        taken(&slot);
        let (_, second, _) = insert(&mut desk, &slot, field(), SHAPE, "two");
        assert_eq!(restore(&mut desk, first.unwrap()), Restore::Superseded);
        assert_eq!(restore(&mut desk, second.unwrap()), Restore::Restored);
        assert_eq!(desk.clipboard, "user data");
    }

    #[test]
    fn a_busy_clipboard_is_retried_and_never_dropped() {
        let mut desk = Fake::new("user data");
        let slot = Slot::new();
        taken(&slot);
        let (_, pending, _) = insert(&mut desk, &slot, field(), SHAPE, "x");
        desk.busy = 2;
        assert_eq!(restore(&mut desk, pending.unwrap()), Restore::Restored, "third attempt");
        assert_eq!(desk.clipboard, "user data");

        let mut desk = Fake::new("user data");
        taken(&slot);
        let (_, pending, _) = insert(&mut desk, &slot, field(), SHAPE, "one");
        desk.busy = RESTORE_ATTEMPTS;
        assert_eq!(restore(&mut desk, pending.unwrap()), Restore::Busy);
        taken(&slot);
        let (_, second, _) = insert(&mut desk, &slot, field(), SHAPE, "two");
        assert_eq!(restore(&mut desk, second.unwrap()), Restore::Restored);
        assert_eq!(desk.clipboard, "user data", "the original came back, not the first transcript");
    }

    #[test]
    fn a_busy_clipboard_after_a_refusal_becomes_a_pending_restore() {
        let mut desk = Fake::new("user data");
        desk.held = true;
        desk.busy = 1;
        let slot = Slot::new();
        taken(&slot);
        let (outcome, pending, trace) = insert(&mut desk, &slot, field(), SHAPE, "x");
        assert_eq!((outcome, trace.restored_now), (PasteOutcome::KeysHeld, Some(false)));
        assert_eq!(restore(&mut desk, pending.expect("kept for later")), Restore::Restored);
        assert_eq!(desk.clipboard, "user data");
    }
}

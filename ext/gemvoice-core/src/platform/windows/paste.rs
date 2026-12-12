//! Putting a transcript into the target app on Windows. The target (window,
//! process, focused control and its UI Automation identity) is armed when
//! the dictation starts; delivery checks that the same target still has the
//! focus, then writes the text in one of two ways:
//!
//! - A classic Edit or RichEdit control (Notepad's among them) gets one
//!   `EM_REPLACESEL` message at its own handle: bound to the field, replaces
//!   only its selection, one undo step, the clipboard untouched.
//! - Any other field (web pages, Electron, WinUI, terminals) gets the
//!   clipboard and a paste chord when "Use the clipboard for apps that need
//!   it" is on (the default), with the guards of `paste_clipboard.rs`: the
//!   whole clipboard saved first or nothing done, the target and the
//!   clipboard checked again right before the keys, and the user's
//!   clipboard put back afterwards. With the switch off such fields are
//!   refused and the text stays in History.
//!
//! The text goes in at most once per session. A Cancel (Escape, the tray, the
//! main window) before the write (for the clipboard: before the paste keys)
//! stops it; one after it is reported as the insertion it could not stop.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::json;
use windows_sys::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW};

use super::focus::{self, Decision, Method, Probe, Target};
use super::paste_clipboard::{self, SystemDesk};
use crate::debug_log;

/// What happened to the text. Every outcome but `Pasted` leaves the text
/// in History only, where the user can copy it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PasteOutcome {
    /// The text went into the captured target.
    Pasted,
    /// Kept the variant set of macOS; delivery on Windows never only copies.
    Copied,
    /// The control or the clipboard did not take the text.
    Failed,
    /// "History only" is chosen in Settings: nothing is typed.
    Kept,
    /// No field had the focus when the dictation started or ended.
    NoTarget,
    /// The focus moved to another window, process or field.
    TargetChanged,
    /// The window that had the focus closed.
    TargetGone,
    /// The focused control does not take typing.
    ReadOnly,
    /// The target runs as administrator.
    Elevated,
    /// The field takes no write bound to it and the clipboard insertion is
    /// turned off, so nothing is inserted.
    Unsupported,
    /// The clipboard holds data GemVoice cannot put back exactly, so it was
    /// left alone.
    ClipboardKept,
    /// Another app wrote the clipboard before the paste keys went out.
    ClipboardChanged,
    /// Shift, Alt or Windows stayed down, which would change the paste keys.
    KeysHeld,
    /// Windows did not take the paste keys (an elevated window, security software).
    Blocked,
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
        PasteOutcome::Failed => "Not typed: the field or the clipboard did not take the text. The text is in History",
        PasteOutcome::NoTarget => "Not typed: no text field had the focus. The text is in History",
        PasteOutcome::TargetChanged => "Not typed: the focus moved. The text is in History",
        PasteOutcome::TargetGone => "Not typed: that window closed. The text is in History",
        PasteOutcome::ReadOnly => "Not typed: that field is read-only. The text is in History",
        PasteOutcome::Elevated => "Not typed: that app runs as administrator. The text is in History",
        PasteOutcome::Unsupported => {
            "Not typed: this field needs the clipboard, which is off in Settings. The text is in History"
        }
        PasteOutcome::ClipboardKept => {
            "Not typed: the clipboard holds data GemVoice could not put back, so it was left alone. The text is in History"
        }
        PasteOutcome::ClipboardChanged => "Not typed: another app changed the clipboard. The text is in History",
        PasteOutcome::KeysHeld => "Not typed: Shift, Alt or Windows was still held. The text is in History",
        PasteOutcome::Blocked => "Not typed: Windows blocked the paste keys. The text is in History",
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
    /// A clipboard insertion is under way and its keys are not out yet;
    /// `cancel` records a cancel that came meanwhile.
    Writing { cancel: bool },
}

/// The insertion slot of one session: armed at the start, taken right
/// before the write, so a write happens at most once and a cancel either
/// comes first (nothing written) or after the take (written, and reported
/// so). A clipboard insertion takes it in two steps: taken before the
/// clipboard is touched, committed right before the paste keys; a cancel in
/// between stops the keys.
pub struct Slot(Mutex<Armed>, AtomicU64);

impl Slot {
    pub const fn new() -> Slot {
        Slot(Mutex::new(Armed::Empty), AtomicU64::new(0))
    }

    fn state(&self) -> MutexGuard<'_, Armed> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers where the session that starts now should insert; returns
    /// this arming's generation, which a delayed update must name.
    pub fn arm(&self, target: Option<Target>) -> u64 {
        let mut state = self.state();
        *state = target.map_or(Armed::Empty, Armed::Ready);
        // Bumped under the state lock, so a settle that checks it there sees
        // either the old arming and its target or the new one and its own.
        self.1.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Forgets the target: a cancelled or failed session inserts nothing.
    pub fn disarm(&self) {
        *self.state() = Armed::Empty;
    }

    /// Takes the UI Automation element of `now` for the armed target when
    /// the window, its process and the focused control are the same and
    /// only the element differs. Whether it did.
    /// Only for the arming of `generation`: a worker of an earlier session
    /// never touches a later one's target.
    fn settle_element(&self, generation: u64, now: Target) -> bool {
        let mut state = self.state();
        if self.1.load(Ordering::SeqCst) != generation {
            return false;
        }
        match *state {
            Armed::Ready(t) if t.window == now.window && t.pid == now.pid && t.control == now.control => {
                let changed = t.element != now.element;
                *state = Armed::Ready(Target { element: now.element, ..t });
                changed
            }
            _ => false,
        }
    }

    /// A cancel while the text is on its way: a target not written yet is
    /// cancelled. Whether it was (false: nothing armed, or already written).
    pub fn cancel(&self) -> bool {
        let mut state = self.state();
        match *state {
            Armed::Ready(_) => *state = Armed::Cancelled,
            Armed::Writing { .. } => *state = Armed::Writing { cancel: true },
            Armed::Empty | Armed::Cancelled => return false,
        }
        true
    }

    fn peek(&self) -> Armed {
        *self.state()
    }

    /// Ends a delivery that writes nothing, under one lock: a cancel that
    /// came first is what the user did last and wins over `refused`; a cancel
    /// after this finds nothing armed. The slot is empty afterwards.
    fn settle(&self, refused: PasteOutcome) -> PasteOutcome {
        let mut state = self.state();
        let cancelled = matches!(*state, Armed::Cancelled | Armed::Writing { cancel: true });
        *state = Armed::Empty;
        if cancelled { PasteOutcome::Cancelled } else { refused }
    }

    /// Takes `target` for a single message write if it is still armed.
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

    /// Takes `target` for a clipboard insertion: the slot stays open to a
    /// cancel until [`Slot::commit`].
    pub(crate) fn take_for_clipboard(&self, target: Target) -> Result<(), PasteOutcome> {
        let mut state = self.state();
        match *state {
            Armed::Ready(t) if t == target => {
                *state = Armed::Writing { cancel: false };
                Ok(())
            }
            Armed::Cancelled => {
                *state = Armed::Empty;
                Err(PasteOutcome::Cancelled)
            }
            _ => {
                *state = Armed::Empty;
                Err(PasteOutcome::NoTarget)
            }
        }
    }

    /// Whether a cancel came while the clipboard insertion runs.
    pub(crate) fn cancel_requested(&self) -> bool {
        matches!(*self.state(), Armed::Writing { cancel: true })
    }

    /// The paste keys are about to go out: from now on a cancel is too late.
    pub(crate) fn commit(&self) -> Result<(), PasteOutcome> {
        let mut state = self.state();
        let committed = match *state {
            Armed::Writing { cancel: false } => Ok(()),
            _ => Err(PasteOutcome::Cancelled),
        };
        *state = Armed::Empty;
        committed
    }

    /// A clipboard insertion stops before its keys with `refused` (a cancel
    /// that came first wins, as in [`Slot::settle`]).
    pub(crate) fn abandon(&self, refused: PasteOutcome) -> PasteOutcome {
        self.settle(refused)
    }
}

impl Default for Slot {
    fn default() -> Slot {
        Slot::new()
    }
}

/// The slot of the app's sessions.
static ARMED: Slot = Slot::new();

/// Whether fields without a bound write get the clipboard insertion
/// (Settings, on by default).
static CLIPBOARD_ALLOWED: AtomicBool = AtomicBool::new(true);

/// How long after arming the focused element is read once more.
const SETTLE: Duration = Duration::from_millis(300);

/// Remembers where the session that starts now should insert. Chromium
/// builds its accessibility tree only once a UI Automation client asks, so
/// the element read at the start can be a placeholder that changes moments
/// later in the same field (seen in Edge); the element is read again after
/// [`SETTLE`] and taken over when nothing else about the target changed.
/// Only a placeholder is replaced (no element, or the window's own root
/// element): a real field read at the start stays the target, so moving to
/// another field of the same page within [`SETTLE`] is a target change.
pub fn arm(target: Option<Target>) {
    let generation = ARMED.arm(target);
    let placeholder = |t: &Target| t.element.is_none() || super::uia::focused_is_root(t.control);
    if target.is_some_and(|t| !t.pinned && placeholder(&t)) {
        let _ = std::thread::Builder::new().name("gemvoice-arm-settle".into()).spawn(move || {
            std::thread::sleep(SETTLE);
            if let Some(now) = focus::capture()
                && ARMED.settle_element(generation, now)
            {
                debug_log::event("paste.arm_settled", json!({}));
            }
        });
    }
}

/// Forgets the target: a cancelled or failed session inserts nothing.
pub fn disarm() {
    ARMED.disarm();
}

/// Cancels the delivery in progress if its text is not written yet.
pub fn cancel() -> bool {
    ARMED.cancel()
}

/// Turns the clipboard insertion for fields without a bound write on or off.
pub fn allow_clipboard(allowed: bool) {
    CLIPBOARD_ALLOWED.store(allowed, Ordering::Relaxed);
}

/// Puts `text` on the clipboard as Unicode text. Called only for a Copy
/// button the user pressed; whether it worked.
pub fn copy(text: &str) -> bool {
    let result = super::clipboard::copy(text);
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
fn outcome_of(decision: Decision) -> Result<(Target, Method), PasteOutcome> {
    match decision {
        Decision::Insert(t, method) => Ok((t, method)),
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
    method: Option<Method>,
}

/// The two ways of writing, with Windows passed in so tests can order a
/// cancel or a focus move against the write.
trait Write {
    /// One `EM_REPLACESEL` to the armed control.
    fn replace(&mut self, target: &Target, text: &str) -> bool;
    /// The clipboard insertion; the slot is taken for it.
    fn clipboard(&mut self, slot: &Slot, target: &Target, text: &str) -> PasteOutcome;
}

/// The delivery steps. `look` reads the focused target now, `probe` what
/// Windows says about the armed one; the text is written at most once.
fn deliver_with(
    slot: &Slot,
    text: &str,
    paste: bool,
    clipboard: bool,
    look: impl FnOnce() -> Option<Target>,
    probe: impl Fn(&Target) -> Probe,
    write: &mut impl Write,
) -> Delivery {
    if !paste {
        // History only: a cancel that came first is what the user did
        // last, as on the refusal path; one after this finds nothing armed.
        return Delivery { outcome: slot.settle(PasteOutcome::Kept), pinned: None, method: None };
    }
    let armed = match slot.peek() {
        Armed::Empty | Armed::Writing { .. } => None,
        Armed::Ready(target) => Some(target),
        Armed::Cancelled => {
            return Delivery { outcome: slot.settle(PasteOutcome::Cancelled), pinned: None, method: None };
        }
    };
    let pinned = armed.map(|t| t.pinned);
    let (outcome, method) = match outcome_of(focus::decide(armed, look(), probe, clipboard)) {
        Ok((target, Method::Replace)) => match slot.take(target) {
            Ok(()) if write.replace(&target, text) => (PasteOutcome::Pasted, Some(Method::Replace)),
            Ok(()) => (PasteOutcome::Failed, Some(Method::Replace)),
            Err(outcome) => (outcome, None),
        },
        Ok((target, Method::Clipboard)) => match slot.take_for_clipboard(target) {
            Ok(()) => (write.clipboard(slot, &target, text), Some(Method::Clipboard)),
            Err(outcome) => (outcome, None),
        },
        // A cancel that came while the checks ran is what the user did last.
        Err(refused) => (slot.settle(refused), None),
    };
    Delivery { outcome, pinned, method }
}

/// Windows' side of the two writes; the clipboard restore that follows a
/// paste is kept for after the outcome is reported.
#[derive(Default)]
struct SystemWrite {
    desk: SystemDesk,
    pending: Option<paste_clipboard::Pending>,
    trace: Option<paste_clipboard::Trace>,
}

impl Write for SystemWrite {
    fn replace(&mut self, target: &Target, text: &str) -> bool {
        replace_selection(target.control, text)
    }

    fn clipboard(&mut self, slot: &Slot, target: &Target, text: &str) -> PasteOutcome {
        let shape = focus::shape(target);
        let (outcome, pending, trace) = paste_clipboard::insert(&mut self.desk, slot, *target, shape, text);
        self.pending = pending;
        self.trace = Some(trace);
        outcome
    }
}

/// Inserts `text` into the armed target, at most once per arming. `paste`
/// false ("History only") inserts nothing and is not an error. `done` gets
/// the outcome as soon as it is known; a clipboard insertion then waits and
/// puts the user's clipboard back (`restore_clipboard` is the macOS switch
/// and has no say here: the clipboard is always restored when it may be).
pub fn deliver(text: &str, paste: bool, restore_clipboard: bool, done: impl FnOnce(PasteOutcome)) {
    // From before the clipboard can be touched until its restore is done.
    let _in_flight = InFlight::enter();
    let clipboard = CLIPBOARD_ALLOWED.load(Ordering::Relaxed);
    let mut write = SystemWrite::default();
    let Delivery { outcome, pinned, method } =
        deliver_with(&ARMED, text, paste, clipboard, focus::capture, focus::probe, &mut write);
    debug_log::event(
        "paste.deliver",
        json!({
            "outcome": outcome,
            "paste_wanted": paste,
            "restore_clipboard": restore_clipboard,
            "clipboard_allowed": clipboard,
            "method": method,
            "clipboard": write.trace,
            "saved_formats": write.desk.saved.map(|s| s.0),
            "saved_bytes": write.desk.saved.map(|s| s.1),
            "unrendered_formats": write.desk.saved.map(|s| s.2),
            "carried_over": write.desk.saved.map(|s| s.3),
            "pinned": pinned,
            "chars": text.chars().count(),
        }),
    );
    done(outcome);
    if let Some(pending) = write.pending {
        let restored = paste_clipboard::restore(&mut write.desk, pending);
        debug_log::event("paste.restore", json!({ "result": restored, "after_ms": pending.after.as_millis() }));
    }
}

/// Deliveries running now, each from before it can touch the clipboard
/// until the user's clipboard is back (500 ms, 3 s for Remote Desktop).
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Counts one delivery while it lives, also when it unwinds.
struct InFlight;

impl InFlight {
    fn enter() -> InFlight {
        IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        InFlight
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Quitting: cancels a delivery whose keys are not out yet (its clipboard
/// comes back at once) and waits up to `limit` for running deliveries and
/// their restores, so quitting right after a paste never leaves the
/// transcript where the user's clipboard was. Whether none is left.
pub fn finish_for_quit(limit: Duration) -> bool {
    cancel();
    let deadline = Instant::now() + limit;
    while IN_FLIGHT.load(Ordering::SeqCst) > 0 {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn field(element: u64) -> Target {
        Target { window: 1, pid: 4, control: 2, element: Some(element), pinned: false }
    }

    const EDIT: Probe = Probe { alive: true, bound: true, read_only: false, elevated: false };
    const WEB: Probe = Probe { bound: false, ..EDIT };

    /// Records writes; `during` runs inside the write (after the take).
    struct Recorder<'a> {
        slot: &'a Slot,
        written: Vec<(Method, String)>,
        during: Box<dyn FnMut(&Slot) + 'a>,
    }

    impl<'a> Recorder<'a> {
        fn new(slot: &'a Slot, during: impl FnMut(&Slot) + 'a) -> Recorder<'a> {
            Recorder { slot, written: Vec::new(), during: Box::new(during) }
        }
    }

    impl Write for Recorder<'_> {
        fn replace(&mut self, _: &Target, text: &str) -> bool {
            (self.during)(self.slot);
            self.written.push((Method::Replace, text.to_owned()));
            true
        }
        fn clipboard(&mut self, slot: &Slot, _: &Target, text: &str) -> PasteOutcome {
            (self.during)(slot);
            match slot.commit() {
                Ok(()) => {
                    self.written.push((Method::Clipboard, text.to_owned()));
                    PasteOutcome::Pasted
                }
                Err(outcome) => outcome,
            }
        }
    }

    /// Runs one delivery on `slot`; returns the outcome and what was written.
    fn run_with(
        slot: &Slot,
        paste: bool,
        clipboard: bool,
        now: Option<Target>,
        probe: Probe,
        during: impl FnMut(&Slot),
    ) -> (PasteOutcome, Vec<(Method, String)>) {
        let mut recorder = Recorder::new(slot, during);
        let delivery = deliver_with(slot, "Đà Nẵng 😀", paste, clipboard, || now, |_| probe, &mut recorder);
        (delivery.outcome, recorder.written)
    }

    fn run(slot: &Slot, paste: bool, now: Option<Target>, probe: Probe) -> (PasteOutcome, usize) {
        let (outcome, written) = run_with(slot, paste, false, now, probe, |_| {});
        (outcome, written.len())
    }

    #[test]
    fn the_armed_classic_field_gets_the_text_once() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        let (outcome, written) = run_with(&slot, true, true, Some(field(7)), EDIT, |_| {});
        assert_eq!(outcome, PasteOutcome::Pasted);
        assert_eq!(written, [(Method::Replace, "Đà Nẵng 😀".to_owned())], "classic fields never use the clipboard");
        assert_eq!(run(&slot, true, Some(field(7)), EDIT), (PasteOutcome::NoTarget, 0), "at most once");
    }

    #[test]
    fn other_fields_take_the_clipboard_once_when_allowed_and_nothing_otherwise() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        let (outcome, written) = run_with(&slot, true, true, Some(field(7)), WEB, |_| {});
        assert_eq!((outcome, written.len()), (PasteOutcome::Pasted, 1));
        assert_eq!(written[0].0, Method::Clipboard);
        let (again, written) = run_with(&slot, true, true, Some(field(7)), WEB, |_| {});
        assert_eq!((again, written.len()), (PasteOutcome::NoTarget, 0), "at most once");
        for now in [Some(field(7)), Some(field(8)), None] {
            slot.arm(Some(field(7)));
            assert_eq!(run(&slot, true, now, WEB), (PasteOutcome::Unsupported, 0), "{now:?}");
        }
    }

    #[test]
    fn a_cancel_during_a_clipboard_insertion_stops_it_until_the_keys_commit() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        let (outcome, written) = run_with(&slot, true, true, Some(field(7)), WEB, |slot| {
            assert!(slot.cancel(), "before the keys: accepted");
        });
        assert_eq!((outcome, written.len()), (PasteOutcome::Cancelled, 0));
        assert!(!slot.cancel(), "nothing left armed");
        assert_eq!(slot.abandon(PasteOutcome::TargetChanged), PasteOutcome::TargetChanged);
    }

    #[test]
    fn a_moved_closed_read_only_or_elevated_target_gets_nothing() {
        let cases = [
            (Some(field(8)), EDIT, PasteOutcome::TargetChanged),
            (None, EDIT, PasteOutcome::NoTarget),
            (Some(field(7)), Probe { alive: false, ..EDIT }, PasteOutcome::TargetGone),
            (Some(field(7)), Probe { read_only: true, ..EDIT }, PasteOutcome::ReadOnly),
            (Some(field(7)), Probe { elevated: true, ..EDIT }, PasteOutcome::Elevated),
            (Some(field(7)), Probe { elevated: true, ..WEB }, PasteOutcome::Elevated),
        ];
        for (now, probe, expected) in cases {
            let slot = Slot::new();
            slot.arm(Some(field(7)));
            let (outcome, written) = run_with(&slot, true, true, now, probe, |_| {});
            assert_eq!(outcome, expected);
            assert!(written.is_empty(), "{expected:?}");
            assert!(outcome.refused() && message(outcome).starts_with("Not typed"));
        }
    }

    #[test]
    fn a_settled_element_replaces_only_the_element_of_the_same_control() {
        let slot = Slot::new();
        let g = slot.arm(Some(field(7)));
        assert!(slot.settle_element(g, field(8)), "Chromium's real element after its placeholder");
        assert_eq!(slot.peek(), Armed::Ready(field(8)));
        assert!(!slot.settle_element(g, field(8)), "unchanged");
        for other in
            [Target { window: 9, ..field(8) }, Target { pid: 9, ..field(8) }, Target { control: 9, ..field(8) }]
        {
            assert!(!slot.settle_element(g, other));
            assert_eq!(slot.peek(), Armed::Ready(field(8)), "another window, process or control is not taken");
        }
        assert!(slot.cancel());
        assert!(!slot.settle_element(g, field(9)), "a cancelled session stays cancelled");
        assert_eq!(slot.peek(), Armed::Cancelled);
    }

    #[test]
    fn an_earlier_sessions_settle_never_touches_a_later_target() {
        let slot = Slot::new();
        let first = slot.arm(Some(field(7)));
        slot.disarm();
        let second = slot.arm(Some(field(5)));
        assert!(!slot.settle_element(first, field(8)), "the first session's worker woke late");
        assert_eq!(slot.peek(), Armed::Ready(field(5)));
        assert!(slot.settle_element(second, field(8)));
    }

    #[test]
    fn a_cancel_before_the_write_writes_nothing() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        assert!(slot.cancel());
        assert_eq!(run(&slot, true, Some(field(7)), EDIT), (PasteOutcome::Cancelled, 0));
        assert!(!PasteOutcome::Cancelled.refused(), "a cancel is no failure notice");
    }

    #[test]
    fn a_cancel_during_the_checks_is_reported_over_the_refusal() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        let mut recorder = Recorder::new(&slot, |_| {});
        let look = || {
            assert!(slot.cancel());
            Some(field(8))
        };
        let outcome = deliver_with(&slot, "x", true, true, look, |_| EDIT, &mut recorder).outcome;
        assert_eq!((outcome, recorder.written.len()), (PasteOutcome::Cancelled, 0));
        assert!(!slot.cancel(), "nothing left armed");
    }

    #[test]
    fn a_refusal_and_a_cancel_agree_on_either_side_of_the_settle() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        assert!(slot.cancel());
        assert_eq!(slot.settle(PasteOutcome::TargetChanged), PasteOutcome::Cancelled);
        assert!(!slot.cancel(), "settled: nothing left armed");
        slot.arm(Some(field(7)));
        assert_eq!(slot.settle(PasteOutcome::TargetChanged), PasteOutcome::TargetChanged);
        assert!(!slot.cancel(), "a cancel after the refusal stops nothing");
        assert_eq!(slot.peek(), Armed::Empty);
        slot.arm(Some(field(9)));
        assert_eq!(run(&slot, true, Some(field(9)), EDIT), (PasteOutcome::Pasted, 1));
    }

    #[test]
    fn a_cancel_after_the_take_reports_the_write_it_could_not_stop() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        let (outcome, written) = run_with(&slot, true, false, Some(field(7)), EDIT, |_| {
            assert!(!slot.cancel(), "already taken: nothing left to cancel");
        });
        assert_eq!((outcome, written.len()), (PasteOutcome::Pasted, 1), "written once, not undone, not retried");
    }

    #[test]
    fn a_late_cancel_does_not_reach_the_next_session() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        assert_eq!(run(&slot, true, Some(field(7)), EDIT).0, PasteOutcome::Pasted);
        assert!(!slot.cancel(), "the session is over");
        slot.arm(Some(field(9)));
        assert_eq!(run(&slot, true, Some(field(9)), EDIT), (PasteOutcome::Pasted, 1));
        slot.arm(Some(field(9)));
        assert_eq!(run(&slot, true, Some(field(3)), EDIT).0, PasteOutcome::TargetChanged);
        assert!(!slot.cancel());
    }

    #[test]
    fn history_only_and_no_target_insert_nothing_and_say_why() {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        assert_eq!(run(&slot, false, Some(field(7)), EDIT), (PasteOutcome::Kept, 0));
        assert!(!slot.cancel(), "History only disarms");
        assert_eq!(run(&Slot::new(), true, Some(field(7)), EDIT).0, PasteOutcome::NoTarget);
        assert_eq!(message(PasteOutcome::Kept), "Saved to History", "History only is no error");
    }

    #[test]
    fn history_only_and_a_cancel_agree_on_either_side_of_the_settle() {
        let history_only = |slot: &Slot| {
            let mut recorder = Recorder::new(slot, |_| unreachable!("not written"));
            deliver_with(slot, "x", false, true, || unreachable!("not read"), |_| EDIT, &mut recorder)
        };
        let none = |outcome| Delivery { outcome, pinned: None, method: None };
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        assert!(slot.cancel());
        assert_eq!(history_only(&slot), none(PasteOutcome::Cancelled));
        assert!(!slot.cancel(), "settled: nothing left armed");
        slot.arm(Some(field(7)));
        assert_eq!(history_only(&slot), none(PasteOutcome::Kept));
        assert!(!slot.cancel(), "a cancel after History only stops nothing");
        assert_eq!(slot.peek(), Armed::Empty);
        slot.arm(Some(field(9)));
        assert_eq!(run(&slot, true, Some(field(9)), EDIT).0, PasteOutcome::Pasted);
    }

    #[test]
    fn the_logged_pin_is_the_one_the_delivery_decided_on() {
        let slot = Slot::new();
        let pinned = Target { pinned: true, ..field(7) };
        let deliver = |now: Target| {
            let mut recorder = Recorder::new(&slot, |_| {});
            deliver_with(&slot, "x", true, false, || Some(now), |_| EDIT, &mut recorder)
        };
        slot.arm(Some(pinned));
        let pasted = Delivery { outcome: PasteOutcome::Pasted, pinned: Some(true), method: Some(Method::Replace) };
        assert_eq!(deliver(pinned), pasted);
        let none = Delivery { outcome: PasteOutcome::NoTarget, pinned: None, method: None };
        assert_eq!(deliver(pinned), none, "nothing armed");
        slot.arm(Some(field(7)));
        assert!(slot.cancel());
        assert_eq!(deliver(field(7)), Delivery { outcome: PasteOutcome::Cancelled, pinned: None, method: None });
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
            PasteOutcome::ClipboardKept,
            PasteOutcome::ClipboardChanged,
            PasteOutcome::KeysHeld,
            PasteOutcome::Blocked,
            PasteOutcome::Cancelled,
        ] {
            assert!(message(outcome).ends_with("The text is in History"), "{outcome:?}");
            assert_eq!(outcome.refused(), outcome != PasteOutcome::Cancelled, "{outcome:?}");
        }
        assert!(!PasteOutcome::Pasted.refused() && !PasteOutcome::Kept.refused());
    }

    proptest! {
        /// Whatever the state and the order of a cancel, the text is written
        /// at most once, only into the armed field that still has the focus,
        /// by the clipboard only for a field without a bound write and only
        /// when allowed, and only when no cancel came first.
        #[test]
        fn the_write_goes_only_to_the_armed_field(
            armed in proptest::option::of(0u64..3),
            now in proptest::option::of(0u64..3),
            alive in any::<bool>(),
            bound in any::<bool>(),
            read_only in any::<bool>(),
            elevated in any::<bool>(),
            cancel_first in any::<bool>(),
            cancel_inside in any::<bool>(),
            paste in any::<bool>(),
            clipboard in any::<bool>(),
        ) {
            let slot = Slot::new();
            slot.arm(armed.map(field));
            if cancel_first {
                slot.cancel();
            }
            let probe = Probe { alive, bound, read_only, elevated };
            let (outcome, written) = run_with(&slot, paste, clipboard, now.map(field), probe, |slot| {
                if cancel_inside {
                    slot.cancel();
                }
            });
            let reaches = paste && !cancel_first && armed.is_some() && armed == now
                && alive && (bound || clipboard) && !read_only && !elevated;
            let allowed = reaches && (bound || !cancel_inside);
            prop_assert_eq!(written.len(), usize::from(allowed));
            prop_assert_eq!(outcome == PasteOutcome::Pasted, allowed);
            if let Some((method, _)) = written.first() {
                prop_assert_eq!(*method == Method::Clipboard, !bound);
            }
            prop_assert_eq!(run_with(&slot, true, clipboard, now.map(field), probe, |_| {}).1.len(), 0, "never twice");
        }
    }
}

//! Putting a transcript into the target app on Windows. The target (window,
//! process, focused control and its UI Automation identity) is armed when
//! the dictation starts; delivery checks that the same target still has the
//! focus, then writes once with `EM_REPLACESEL` at an Edit or RichEdit
//! control's own handle. Other eligible targets use a temporary clipboard
//! and one chord, with the same cancellation and identity checks.

#[path = "paste/fallback.rs"]
mod fallback;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::json;
use windows_sys::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW};

use super::focus::{self, Decision, Probe, Target};
use crate::debug_log;

/// What happened to the text. History remains available on refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PasteOutcome {
    /// The text went into the captured target.
    Pasted,
    /// A partial or refused chord is never retried.
    ChordRefused,
    Shell,
    ModifiersHeld,
    ClipboardChanged,
    ClipboardUnsafe,
    /// Explicit clipboard copy.
    Copied,
    /// The control did not take the text.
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
    /// The field takes no direct write.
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
        PasteOutcome::ChordRefused => "Paste keys were blocked. Check the field before copying from History",
        PasteOutcome::ClipboardUnsafe => "Not typed: the clipboard could not be preserved. The text is in History",
        PasteOutcome::Shell => "Not typed on the desktop or taskbar. The text is in History",
        PasteOutcome::ModifiersHeld => "Not typed: release modifier keys. The text is in History",
        PasteOutcome::ClipboardChanged => "Not typed: the clipboard changed. The text is in History",
        PasteOutcome::Copied => "Copied to the clipboard",
        PasteOutcome::Kept => "Saved to History",
        PasteOutcome::Failed => "Not typed: the field did not take the text. The text is in History",
        PasteOutcome::NoTarget => "Not typed: no text field had the focus. The text is in History",
        PasteOutcome::TargetChanged => "Not typed: the focus moved. The text is in History",
        PasteOutcome::TargetGone => "Not typed: that window closed. The text is in History",
        PasteOutcome::ReadOnly => "Not typed: that field is read-only. The text is in History",
        PasteOutcome::Elevated => "Not typed: that app runs as administrator. The text is in History",
        PasteOutcome::Unsupported => "Not typed: this field does not support direct insertion. The text is in History",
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
/// before the write, so a write happens at most once and a cancel either
/// comes first (nothing written) or after the take (written, and reported
/// so).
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
        let cancelled = matches!(*state, Armed::Cancelled);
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
}

impl Default for Slot {
    fn default() -> Slot {
        Slot::new()
    }
}

/// The slot of the app's sessions.
static ARMED: Slot = Slot::new();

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
    method: Option<&'static str>,
}

/// The direct write, with Windows passed in so tests can order a
/// cancel or a focus move against the write.
trait Write {
    /// One `EM_REPLACESEL` to the armed control.
    fn replace(&mut self, target: &Target, text: &str) -> bool;

    fn fallback(&mut self, slot: &Slot, target: Target, text: &str) -> PasteOutcome;
}

/// The delivery steps. `look` reads the focused target now, `probe` what
/// Windows says about the armed one; the text is written at most once.
fn deliver_with(
    slot: &Slot,
    text: &str,
    paste: bool,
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
        Armed::Empty => None,
        Armed::Ready(target) => Some(target),
        Armed::Cancelled => {
            return Delivery { outcome: slot.settle(PasteOutcome::Cancelled), pinned: None, method: None };
        }
    };
    let pinned = armed.map(|t| t.pinned);
    let (outcome, method) = match outcome_of(focus::decide(armed, look(), probe)) {
        Ok(target) => match slot.take(target) {
            Ok(()) if write.replace(&target, text) => (PasteOutcome::Pasted, Some("replace")),
            Ok(()) => (PasteOutcome::Failed, Some("replace")),
            Err(outcome) => (outcome, None),
        },
        Err(PasteOutcome::Unsupported) => match armed {
            Some(target) => (write.fallback(slot, target, text), Some("clipboard")),
            None => (slot.settle(PasteOutcome::NoTarget), None),
        },
        // A cancel that came while the checks ran is what the user did last.
        Err(refused) => (slot.settle(refused), None),
    };
    Delivery { outcome, pinned, method }
}

/// Test-only restrictions can only make a delivery more conservative.
/// Production always uses the real surface and the normal snapshot budget.
#[derive(Clone, Copy, Default)]
pub(super) enum Restrictions {
    #[default]
    Normal,
    #[cfg(feature = "test-hooks")]
    Shell,
    #[cfg(feature = "test-hooks")]
    TinySnapshot,
}

#[derive(Default)]
struct SystemWrite {
    restrictions: Restrictions,
    pending: Option<fallback::Pending>,
    shortcut: Option<crate::hotkey::Hotkey>,
}

impl Write for SystemWrite {
    fn replace(&mut self, target: &Target, text: &str) -> bool {
        replace_selection(target.control, text)
    }

    fn fallback(&mut self, slot: &Slot, target: Target, text: &str) -> PasteOutcome {
        let (outcome, pending) = fallback::paste(slot, target, text, self.shortcut, self.restrictions);
        self.pending = pending;
        outcome
    }
}

/// Inserts `text` into the armed target, at most once per arming. `paste`
/// false ("History only") inserts nothing. Windows always tries to restore
/// after a temporary paste, independently of the macOS clipboard preference.
pub fn deliver(text: &str, paste: bool, _restore_clipboard: bool, done: impl FnOnce(PasteOutcome)) {
    deliver_with_shortcut(text, paste, None, done);
}

pub(crate) fn deliver_with_shortcut(
    text: &str,
    paste: bool,
    shortcut: Option<crate::hotkey::Hotkey>,
    done: impl FnOnce(PasteOutcome),
) {
    deliver_inner(text, paste, SystemWrite { shortcut, ..Default::default() }, done);
}

#[cfg(feature = "test-hooks")]
pub fn deliver_restricted(text: &str, shell: bool, done: impl FnOnce(PasteOutcome)) {
    let restrictions = if shell { Restrictions::Shell } else { Restrictions::TinySnapshot };
    deliver_inner(text, true, SystemWrite { restrictions, ..Default::default() }, done);
}

fn deliver_inner(text: &str, paste: bool, mut writer: SystemWrite, done: impl FnOnce(PasteOutcome)) {
    let _in_flight = InFlight::enter();
    let Delivery { outcome, pinned, method } =
        deliver_with(&ARMED, text, paste, focus::capture, focus::probe, &mut writer);
    debug_log::event(
        "paste.deliver",
        json!({
            "outcome": outcome,
            "paste_wanted": paste,
            "method": method,
            "pinned": pinned,
            "chars": text.chars().count(),
        }),
    );
    done(outcome);
    if let Some(pending) = writer.pending {
        pending.restore();
    }
}

/// Direct deliveries running now.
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

/// Cancels an armed delivery and waits up to `limit` for running writes.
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
#[path = "paste/tests.rs"]
mod tests;

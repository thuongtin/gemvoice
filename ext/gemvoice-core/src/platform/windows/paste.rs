//! Windows dictation delivery follows the foreground at paste time.
//! The starting window is only a recovery candidate from the Shell or no focus.

#[path = "paste/fallback.rs"]
mod fallback;

use std::sync::atomic::{AtomicUsize, Ordering};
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
    /// A direct write or the complete paste chord was accepted.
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
    /// No eligible window had focus at delivery.
    NoTarget,
    /// The focused control does not take typing.
    ReadOnly,
    /// The target has a confirmed higher integrity level.
    Elevated,
    IntegrityUnknown,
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
        PasteOutcome::ChordRefused => "Paste keys were not fully sent. Check the field before copying from History",
        PasteOutcome::Shell => "Not typed on the desktop or taskbar. The text is in History",
        PasteOutcome::ModifiersHeld => "Not typed: release modifier keys. The text is in History",
        PasteOutcome::ClipboardChanged => "Not typed: the clipboard changed. The text is in History",
        PasteOutcome::ClipboardUnsafe => "Not typed: the clipboard could not be preserved. The text is in History",
        PasteOutcome::Copied => "Copied to the clipboard",
        PasteOutcome::Kept => "Saved to History",
        PasteOutcome::Failed => "Not typed: the field did not take the text. The text is in History",
        PasteOutcome::NoTarget => "Not typed: no text field had the focus. The text is in History",
        PasteOutcome::ReadOnly => "Not typed: that field is read-only. The text is in History",
        PasteOutcome::Elevated => {
            "Not typed: that app runs at a higher Windows integrity level. The text is in History"
        }
        PasteOutcome::IntegrityUnknown => {
            "Not typed: could not verify the target app’s Windows integrity level. The text is in History"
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
    /// Delivery has not happened; the starting window may be absent.
    Ready(Option<Target>),
    /// The user cancelled before the write.
    Cancelled,
}

/// The insertion slot of one session: armed at the start, taken right
/// before the write, so a write happens at most once and a cancel either
/// comes first (nothing written) or after the take (written, and reported
/// so).
pub struct Slot(Mutex<Armed>);

impl Slot {
    pub const fn new() -> Slot {
        Slot(Mutex::new(Armed::Empty))
    }

    fn state(&self) -> MutexGuard<'_, Armed> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn arm(&self, return_to: Option<Target>) {
        *self.state() = Armed::Ready(return_to);
    }

    /// Forgets the target: a cancelled or failed session inserts nothing.
    pub fn disarm(&self) {
        *self.state() = Armed::Empty;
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

    /// Takes the slot for a single write if it is still armed.
    fn take(&self) -> Result<(), PasteOutcome> {
        let mut state = self.state();
        let taken = match *state {
            Armed::Ready(_) => Ok(()),
            Armed::Cancelled => Err(PasteOutcome::Cancelled),
            Armed::Empty => Err(PasteOutcome::NoTarget),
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

fn target_for_delivery(
    slot: &Slot,
    return_to: Option<Target>,
    look: impl Fn() -> Option<Target>,
    is_shell: impl Fn(&Target) -> bool,
    return_to_window: impl Fn(Target) -> bool,
) -> Result<Target, PasteOutcome> {
    let mut current = look();
    if (current.is_none() || current.as_ref().is_some_and(&is_shell))
        && matches!(slot.peek(), Armed::Ready(_))
        && let Some(candidate) = return_to.filter(|t| !t.pinned)
    {
        // A failed recall only means the starting window did not come forward.
        return_to_window(candidate);
        current = look();
    }
    match slot.peek() {
        Armed::Cancelled => return Err(PasteOutcome::Cancelled),
        Armed::Empty => return Err(PasteOutcome::NoTarget),
        Armed::Ready(_) => {}
    }
    let target = current.ok_or(PasteOutcome::NoTarget)?;
    if is_shell(&target) { Err(PasteOutcome::Shell) } else { Ok(target) }
}

fn system_target(slot: &Slot, return_to: Option<Target>, restrictions: Restrictions) -> Result<Target, PasteOutcome> {
    target_for_delivery(
        slot,
        return_to,
        focus::capture,
        |target| restrictions.blocks_shell() || focus::is_shell_target(target),
        |candidate| {
            !restrictions.blocks_shell() && focus::bring_to_front(candidate, || !matches!(slot.peek(), Armed::Ready(_)))
        },
    )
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
    /// One `EM_REPLACESEL` to the current control.
    fn replace(&mut self, target: &Target, text: &str) -> bool;

    fn private_copy(&mut self, text: &str) -> bool;

    fn fallback(&mut self, slot: &Slot, return_to: Option<Target>, target: Target, text: &str) -> PasteOutcome;
}

fn commit_private_copy(slot: &Slot, text: &str, copy: impl FnOnce(&str) -> bool) -> PasteOutcome {
    match slot.take() {
        Ok(()) if copy(text) => PasteOutcome::Copied,
        Ok(()) => PasteOutcome::Failed,
        Err(reason) => reason,
    }
}

/// The starting target only serves as a possible fallback during lookup.
fn deliver_with(
    slot: &Slot,
    text: &str,
    paste: bool,
    find: impl FnOnce(Option<Target>) -> Result<Target, PasteOutcome>,
    probe: impl Fn(&Target) -> Probe,
    write: &mut impl Write,
) -> Delivery {
    let finish = |reason| Delivery { outcome: slot.settle(reason), pinned: None, method: None };
    if !paste {
        return finish(PasteOutcome::Kept);
    }
    let return_to = match slot.peek() {
        Armed::Ready(target) => target,
        Armed::Empty => return finish(PasteOutcome::NoTarget),
        Armed::Cancelled => return finish(PasteOutcome::Cancelled),
    };
    let target = match find(return_to) {
        Ok(target) => target,
        Err(reason) => return finish(reason),
    };
    let (outcome, method) = match focus::decide(Some(target), probe) {
        Decision::Insert(target) => match slot.take() {
            Ok(()) if write.replace(&target, text) => (PasteOutcome::Pasted, Some("replace")),
            Ok(()) => (PasteOutcome::Failed, Some("replace")),
            Err(outcome) => (outcome, None),
        },
        Decision::HiddenOwn => (commit_private_copy(slot, text, |text| write.private_copy(text)), Some("private_copy")),
        Decision::Clipboard(target) => (write.fallback(slot, return_to, target, text), Some("clipboard")),
        Decision::NoTarget => (slot.settle(PasteOutcome::NoTarget), None),
        Decision::ReadOnly => (slot.settle(PasteOutcome::ReadOnly), None),
        Decision::Elevated => (slot.settle(PasteOutcome::Elevated), None),
        Decision::IntegrityUnknown => (slot.settle(PasteOutcome::IntegrityUnknown), None),
    };
    Delivery { outcome, pinned: Some(target.pinned), method }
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

impl Restrictions {
    fn blocks_shell(self) -> bool {
        match self {
            #[cfg(feature = "test-hooks")]
            Self::Shell => true,
            _ => false,
        }
    }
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

    fn private_copy(&mut self, text: &str) -> bool {
        crate::platform::clipboard::copy_private(text)
    }

    fn fallback(&mut self, slot: &Slot, return_to: Option<Target>, target: Target, text: &str) -> PasteOutcome {
        let (outcome, pending) = fallback::paste(slot, return_to, target, text, self.shortcut, self.restrictions);
        self.pending = pending;
        outcome
    }
}

/// Inserts `text` into the current target, at most once per arming. `paste`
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
    let restrictions = writer.restrictions;
    let find = |return_to| system_target(&ARMED, return_to, restrictions);
    let Delivery { outcome, pinned, method } = deliver_with(&ARMED, text, paste, find, focus::probe, &mut writer);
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

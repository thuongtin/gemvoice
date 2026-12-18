//! Windows clipboard fallback. The clipboard must be closed before the
//! shortcut, and the slot stays cancellable through the remote lead-in.
use std::sync::{Mutex, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use serde_json::json;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
    MapVirtualKeyExW, SendInput, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_V,
};

use super::{Armed, PasteOutcome, Restrictions, Slot, commit_private_copy, replace_selection, system_target};
use crate::debug_log;
use crate::hotkey::Hotkey;
use crate::platform::chord::{self, Key, Stroke};
use crate::platform::clipboard::{self, OpenPhase, Owner, Snapshot};
use crate::platform::clipboard_restore::{
    ClipboardRestore, Decision, SnapshotOutcome, resolve_snapshot, settled_mark_from,
};
use crate::platform::focus::{self, Decision as FocusDecision, Target};
use crate::platform::{SYNTHETIC_EVENT_MARK, keys};

static RESTORE: Mutex<ClipboardRestore<Snapshot, u32>> = Mutex::new(ClipboardRestore::new());

fn known_superseded<S, M: Eq + Copy>(state: &Mutex<ClipboardRestore<S, M>>, generation: u64) -> bool {
    match state.try_lock() {
        Ok(state) => !state.pending_generation(generation),
        Err(TryLockError::Poisoned(error)) => !error.into_inner().pending_generation(generation),
        // A newer writer can hold RESTORE inside EmptyClipboard, waiting
        // on our owner window. The retry must reach the next message pump.
        Err(TryLockError::WouldBlock) => false,
    }
}

fn abandon_restore<S, M: Eq + Copy>(
    state: &Mutex<ClipboardRestore<S, M>>,
    generation: u64,
    release_owner: impl FnOnce(),
) -> &'static str {
    // Never block on RESTORE while a newer writer can still reach this
    // owner window. Closing the window ends that dependency.
    release_owner();
    let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
    let result = if state.pending_generation(generation) { "busy" } else { "superseded" };
    state.keep(generation);
    result
}

pub(super) struct Pending {
    owner: Owner,
    generation: u64,
    delay: Duration,
}

impl Pending {
    pub(super) fn restore(self) {
        self.owner.wait(self.delay);
        // Cancellation before SendInput still owes a rollback. Never
        // consult the global slot here: it may belong to a new dictation.
        let superseded = || known_superseded(&RESTORE, self.generation);
        let Some(session) = self.owner.open_for(OpenPhase::Restore, superseded) else {
            let result = abandon_restore(&RESTORE, self.generation, || {
                self.owner.pump();
                drop(self.owner);
            });
            debug_log::event("paste.restore", json!({"result":result}));
            return;
        };
        // A new copy or generation disarms restore. Check all three under
        // the same open clipboard lock that protects the replacement.
        let mut state = RESTORE.lock().unwrap_or_else(PoisonError::into_inner);
        let result = match state.finish_owned(self.generation, clipboard::sequence(), session.owns_clipboard()) {
            Decision::Restore(saved) if session.put_back(&saved) => "restored",
            Decision::Restore(_) => "failed",
            Decision::ChangedExternally => "changed",
            Decision::Superseded => "superseded",
        };
        drop(state);
        drop(session);
        debug_log::event("paste.restore", json!({"result":result}));
    }
}

fn down(vk: u16) -> bool {
    // SAFETY: reads only the high bit for a known virtual key.
    unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
}

fn blocked(shortcut: Option<Hotkey>) -> bool {
    [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter().any(down)
        || shortcut.is_some_and(|h| {
            h.key_code.and_then(keys::virtual_key).is_some_and(|key| down(key as u16))
                || (h.key_code.is_none()
                    && h.modifiers == crate::hotkey::Modifiers { control: true, ..crate::hotkey::Modifiers::NONE }
                    && down(VK_CONTROL))
        })
}

enum Sent {
    Complete,
    Refused,
    PartialPaste,
}

fn send(thread: u32, shifted: bool) -> Sent {
    // SAFETY: the thread was just retrieved from the foreground window.
    let layout = unsafe { GetKeyboardLayout(thread) };
    let emit = |strokes: &[Stroke]| {
        let inputs: Vec<_> = strokes
            .iter()
            .map(|s| {
                let vk = match s.key {
                    Key::Control => VK_CONTROL,
                    Key::Shift => VK_SHIFT,
                    Key::V => VK_V,
                };
                // SAFETY: a known virtual key and the target's keyboard layout.
                let scan = unsafe { MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_VSC, layout) };
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk,
                            wScan: scan as u16,
                            dwFlags: if s.up { KEYEVENTF_KEYUP } else { 0 },
                            time: 0,
                            dwExtraInfo: SYNTHETIC_EVENT_MARK as usize,
                        },
                    },
                }
            })
            .collect();
        // SAFETY: exactly inputs.len() initialized keyboard records.
        unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) as usize }
    };
    let batch = chord::control_chord(down(VK_CONTROL), shifted);
    let sent = emit(&batch);
    let Some(cleanup) = chord::keystroke_refused(&batch, sent) else { return Sent::Complete };
    let released = if cleanup.is_empty() { 0 } else { emit(&cleanup) };
    debug_log::event(
        "paste.chord_refused",
        json!({"sent":sent,"expected":batch.len(),"cleanup":cleanup.len(),"released":released}),
    );
    if batch.iter().take(sent).any(|stroke| stroke.key == Key::V && !stroke.up) {
        Sent::PartialPaste
    } else {
        Sent::Refused
    }
}

/// Re-read and check the current target without trying to change focus.
fn checked_foreground() -> Result<Target, PasteOutcome> {
    let now = focus::capture().ok_or(PasteOutcome::NoTarget)?;
    if focus::is_shell_target(&now) {
        return Err(PasteOutcome::Shell);
    }
    match focus::decide(Some(now), focus::probe) {
        FocusDecision::Insert(now) | FocusDecision::Clipboard(now) => Ok(now),
        FocusDecision::NoTarget | FocusDecision::HiddenOwn => Err(PasteOutcome::NoTarget),
        FocusDecision::Elevated => Err(PasteOutcome::Elevated),
        FocusDecision::IntegrityUnknown => Err(PasteOutcome::IntegrityUnknown),
        FocusDecision::ReadOnly => Err(PasteOutcome::ReadOnly),
    }
}

fn require_ready(slot: &Slot) -> Result<(), PasteOutcome> {
    match slot.peek() {
        Armed::Ready(_) => Ok(()),
        Armed::Empty => Err(PasteOutcome::NoTarget),
        Armed::Cancelled => Err(PasteOutcome::Cancelled),
    }
}

struct ChordTarget {
    thread: u32,
    app: String,
}

struct ReversiblePaste {
    mark: u32,
    pending: Pending,
}

enum Prepared {
    Reversible(ReversiblePaste),
    Committed { mark: Option<u32> },
    Finished(PasteOutcome),
}

fn checked_chord_target() -> Result<ChordTarget, PasteOutcome> {
    let current = checked_foreground()?;
    let (thread, app) = focus::foreground_info(&current).ok_or(PasteOutcome::NoTarget)?;
    Ok(ChordTarget { thread, app })
}

fn checked_local_target(look: impl FnOnce() -> Result<ChordTarget, PasteOutcome>) -> Result<ChordTarget, PasteOutcome> {
    let target = look()?;
    if is_remote(&target.app) { Err(PasteOutcome::ClipboardUnsafe) } else { Ok(target) }
}

/// With no original to restore, take the slot before the only clipboard write.
/// An unsuccessful write is a committed failure, not a cancellable refusal.
fn commit_without_restore(
    slot: &Slot,
    look: impl FnOnce() -> Result<ChordTarget, PasteOutcome>,
    modifiers_blocked: impl FnOnce() -> bool,
    publish: impl FnOnce() -> Option<u32>,
) -> Result<Prepared, PasteOutcome> {
    checked_local_target(look)?;
    if modifiers_blocked() {
        return Err(PasteOutcome::ModifiersHeld);
    }
    if let Err(reason) = slot.take() {
        return Ok(Prepared::Finished(reason));
    }
    Ok(Prepared::Committed { mark: publish() })
}

fn publication_mode(
    owns: bool,
    saved: bool,
    outcome: &SnapshotOutcome<clipboard::SaveError>,
    restrictions: Restrictions,
) -> Result<bool, PasteOutcome> {
    use clipboard::SaveError;
    let tiny_fixture = match restrictions {
        #[cfg(feature = "test-hooks")]
        Restrictions::TinySnapshot => true,
        _ => false,
    };
    match outcome {
        SnapshotOutcome::Skipped(Some(SaveError::Metadata | SaveError::TimedOut)) => Err(PasteOutcome::ClipboardUnsafe),
        SnapshotOutcome::Skipped(Some(SaveError::TooLarge)) if !tiny_fixture => Err(PasteOutcome::ClipboardUnsafe),
        SnapshotOutcome::Skipped(Some(SaveError::Concealed)) => Ok(false),
        _ => Ok(owns || saved),
    }
}

fn prepare(
    slot: &Slot,
    text: &str,
    shortcut: Option<Hotkey>,
    restrictions: Restrictions,
) -> Result<Prepared, PasteOutcome> {
    let owner = Owner::new();
    let cancelled = || !matches!(slot.peek(), Armed::Ready(_));
    // Snapshot and publish share one exclusive session so the snapshot
    // cannot go stale between phases.
    let Some(session) = owner.open_for(OpenPhase::SnapshotPublish, cancelled) else {
        require_ready(slot)?;
        debug_log::event("paste.clipboard_busy", json!({"phase":"snapshot_publish"}));
        return Err(PasteOutcome::Failed);
    };
    let mut state = RESTORE.lock().unwrap_or_else(PoisonError::into_inner);
    let before = clipboard::sequence();
    if before == 0 {
        return Err(PasteOutcome::Failed);
    }
    let owns = state.owns(before);
    let (saved, outcome) = resolve_snapshot(owns, || {
        let result = match restrictions {
            Restrictions::Normal => session.save_cancellable(false, cancelled),
            #[cfg(feature = "test-hooks")]
            Restrictions::Shell => return Err(clipboard::SaveError::Unsupported),
            #[cfg(feature = "test-hooks")]
            Restrictions::TinySnapshot => session.save_cancellable(true, cancelled),
        };
        result
            .map(|snapshot| {
                let missing = snapshot.unrendered();
                (snapshot, missing)
            })
            .map_err(|(reason, _)| reason)
    });
    let reversible = publication_mode(owns, saved.is_some(), &outcome, restrictions)?;
    if let SnapshotOutcome::Skipped(reason) = outcome {
        debug_log::event(
            "paste.snapshot_skipped",
            json!({
                "reason": reason.map_or_else(|| json!("unrendered"), |error| json!(error))
            }),
        );
    }
    require_ready(slot)?;
    let publish = || {
        if !session.put_transient(text, || !reversible || !cancelled()) {
            let failed_mark = clipboard::sequence();
            if failed_mark != before {
                let generation = state.publish(before, failed_mark, saved);
                if let Decision::Restore(original) =
                    state.finish_owned(generation, failed_mark, session.owns_clipboard())
                {
                    session.put_back(&original);
                }
            }
            return None;
        }
        let mark = clipboard::sequence();
        let generation = state.publish(before, mark, saved);
        Some((mark, generation))
    };
    // Snapshotting can wait on delayed rendering. Recheck before publication.
    if !reversible {
        let prepared = commit_without_restore(
            slot,
            checked_chord_target,
            || blocked(shortcut),
            || publish().map(|(mark, _)| mark),
        );
        drop(state);
        drop(session);
        return prepared.map(|prepared| match prepared {
            Prepared::Committed { mark: Some(mark) } => Prepared::Committed { mark: Some(settled_mark(&owner, mark)) },
            other => other,
        });
    }
    if checked_foreground()?.pinned {
        return Err(PasteOutcome::NoTarget);
    }
    require_ready(slot)?;
    let (written, generation) = publish().ok_or(PasteOutcome::Failed)?;
    drop(state);
    drop(session);
    // RESTORE is not held while the clipboard opens again: a restore of an
    // older paste can hold the clipboard and wait for it.
    let mark = settled_mark(&owner, written);
    if mark != written {
        RESTORE.lock().unwrap_or_else(PoisonError::into_inner).remark(generation, mark);
    }
    Ok(Prepared::Reversible(ReversiblePaste { mark, pending: Pending { owner, generation, delay: Duration::ZERO } }))
}

/// `CloseClipboard` adds the formats Windows synthesizes from Unicode text
/// and moves the sequence number on (+3 on Windows 11), so a mark read
/// inside the publishing session never matches later. Read it again after
/// the close, in a read-only session (which leaves the number alone), and
/// only while our owner window still owns the clipboard; otherwise keep the
/// written mark, so another app's copy still refuses the paste.
fn settled_mark(owner: &Owner, written: u32) -> u32 {
    settled_mark_from(written, || {
        let session = owner.open_for(OpenPhase::Settle, || false)?;
        let owns = session.owns_clipboard();
        Some((owns, if owns { clipboard::sequence() } else { 0 }))
    })
}

fn is_remote(app: &str) -> bool {
    let app = app.to_ascii_lowercase();
    matches!(
        app.as_str(),
        "mstsc.exe"
            | "msrdc.exe"
            | "msrdcw.exe"
            | "windows365.exe"
            | "vmconnect.exe"
            | "vmware.exe"
            | "vmplayer.exe"
            | "virtualbox.exe"
            | "virtualboxvm.exe"
            | "cdviewer.exe"
            | "wfica32.exe"
            | "teamviewer.exe"
            | "anydesk.exe"
            | "vncviewer.exe"
            | "tvnviewer.exe"
            | "parsecd.exe"
    ) || ["vnc", "chromoting", "remotedesktop"].iter().any(|part| app.contains(part))
}

fn sent_outcome(sent: Sent, mark: u32, sequence: impl FnOnce() -> u32) -> PasteOutcome {
    if matches!(sent, Sent::Complete) {
        PasteOutcome::Pasted
    } else if matches!(sent, Sent::PartialPaste) || sequence() == mark {
        PasteOutcome::ChordRefused
    } else {
        PasteOutcome::ClipboardChanged
    }
}

fn finish_committed(
    mark: Option<u32>,
    look: impl FnOnce() -> Result<ChordTarget, PasteOutcome>,
    modifiers_blocked: impl FnOnce() -> bool,
    sequence: impl Fn() -> u32,
    emit: impl FnOnce(u32, bool) -> Sent,
) -> PasteOutcome {
    let Some(mark) = mark else { return PasteOutcome::Failed };
    if mark == 0 || sequence() != mark {
        return PasteOutcome::ClipboardChanged;
    }
    // Clipboard publication can wait on the previous owner. Check the live
    // destination and modifiers after the clipboard session has closed.
    if modifiers_blocked() {
        return PasteOutcome::ModifiersHeld;
    }
    let target = match checked_local_target(look) {
        Ok(target) => target,
        Err(reason) => return reason,
    };
    if sequence() != mark {
        return PasteOutcome::ClipboardChanged;
    }
    let sent = emit(target.thread, chord::terminal(&target.app));
    sent_outcome(sent, mark, sequence)
}

fn remote_lead_in(slot: &Slot, mut pause: impl FnMut(Duration)) -> Result<(), PasteOutcome> {
    for _ in 0..20 {
        require_ready(slot)?;
        pause(Duration::from_millis(20));
    }
    require_ready(slot)
}

fn finish_reversible(
    slot: &Slot,
    prepared: ReversiblePaste,
    mut look: impl FnMut() -> Result<ChordTarget, PasteOutcome>,
    mut pause: impl FnMut(Duration),
    modifiers_blocked: impl FnOnce() -> bool,
    sequence: impl Fn() -> u32,
    emit: impl FnOnce(u32, bool) -> Sent,
) -> (PasteOutcome, Option<Pending>) {
    let ReversiblePaste { mark, mut pending } = prepared;
    let live_target = look().and_then(|target| {
        if is_remote(&target.app) {
            remote_lead_in(slot, |delay| {
                pending.owner.pump();
                pause(delay);
            })?;
            pending.owner.pump();
            look()
        } else {
            Ok(target)
        }
    });
    let target = match live_target {
        Ok(target) => target,
        Err(reason) => return (slot.settle(reason), Some(pending)),
    };
    if modifiers_blocked() {
        return (slot.settle(PasteOutcome::ModifiersHeld), Some(pending));
    }
    if mark == 0 || sequence() != mark {
        return (slot.settle(PasteOutcome::ClipboardChanged), Some(pending));
    }
    if let Err(reason) = slot.take() {
        return (reason, Some(pending));
    }
    let sent = emit(target.thread, chord::terminal(&target.app));
    // A short batch can still have reached V-down. Do not retry.
    if !matches!(sent, Sent::Refused) {
        pending.delay = Duration::from_millis(if is_remote(&target.app) { 3000 } else { 500 });
    }
    (sent_outcome(sent, mark, sequence), Some(pending))
}

pub(super) fn paste(
    slot: &Slot,
    return_to: Option<Target>,
    target: Target,
    text: &str,
    shortcut: Option<Hotkey>,
    restrictions: Restrictions,
) -> (PasteOutcome, Option<Pending>) {
    let refuse = |reason| (slot.settle(reason), None);
    if restrictions.blocks_shell() || focus::is_shell_target(&target) {
        return refuse(PasteOutcome::Shell);
    }
    if target.pinned {
        return refuse(PasteOutcome::NoTarget);
    }
    let start = Instant::now();
    if !chord::wait_for_modifiers(
        || matches!(slot.peek(), Armed::Ready(_)) && blocked(shortcut),
        || start.elapsed(),
        std::thread::sleep,
    ) {
        return refuse(PasteOutcome::ModifiersHeld);
    }
    if let Err(reason) = require_ready(slot) {
        return refuse(reason);
    }
    let now = match system_target(slot, return_to, restrictions) {
        Ok(now) if !now.pinned => now,
        Ok(_) => return refuse(PasteOutcome::NoTarget),
        Err(reason) => return refuse(reason),
    };
    match focus::decide(Some(now), focus::probe) {
        FocusDecision::Insert(target) => {
            let outcome = match slot.take() {
                Ok(()) if replace_selection(target.control, text) => PasteOutcome::Pasted,
                Ok(()) => PasteOutcome::Failed,
                Err(reason) => reason,
            };
            return (outcome, None);
        }
        FocusDecision::Clipboard(_) => {}
        FocusDecision::HiddenOwn => return (commit_private_copy(slot, text, clipboard::copy_private), None),
        FocusDecision::NoTarget => return refuse(PasteOutcome::NoTarget),
        FocusDecision::Elevated => return refuse(PasteOutcome::Elevated),
        FocusDecision::IntegrityUnknown => return refuse(PasteOutcome::IntegrityUnknown),
        FocusDecision::ReadOnly => return refuse(PasteOutcome::ReadOnly),
    }
    match prepare(slot, text, shortcut, restrictions) {
        Err(reason) => refuse(reason),
        Ok(Prepared::Finished(reason)) => (reason, None),
        Ok(Prepared::Committed { mark }) => {
            (finish_committed(mark, checked_chord_target, || blocked(shortcut), clipboard::sequence, send), None)
        }
        Ok(Prepared::Reversible(prepared)) => finish_reversible(
            slot,
            prepared,
            checked_chord_target,
            std::thread::sleep,
            || blocked(shortcut),
            clipboard::sequence,
            send,
        ),
    }
}

#[cfg(test)]
#[path = "fallback_tests.rs"]
mod tests;

#[cfg(test)]
#[test]
fn remote_executables_match_case_insensitively() {
    for app in [
        "MSTSC.EXE",
        "MsRdcW.exe",
        "VMConnect.exe",
        "VirtualBoxVM.exe",
        "wfica32.exe",
        "ParsecD.exe",
        "customVNC.exe",
        "ChromeChromotingHost.exe",
        "remoteDesktopClient.exe",
    ] {
        assert!(is_remote(app), "{app}");
    }
    assert!(!is_remote("notmstsc.exe"));
    assert!(!is_remote("notepad.exe"));
}

//! Windows clipboard fallback. The clipboard must be closed before the
//! shortcut, and the slot stays cancellable through the remote lead-in.
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::json;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
    MapVirtualKeyExW, SendInput, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_V,
};

use super::{Armed, PasteOutcome, Restrictions, Slot, replace_selection, system_target};
use crate::debug_log;
use crate::hotkey::Hotkey;
use crate::platform::chord::{self, Key, Stroke};
use crate::platform::clipboard::{self, Owner, Snapshot};
use crate::platform::clipboard_restore::{ClipboardRestore, Decision, SnapshotOutcome, resolve_snapshot};
use crate::platform::focus::{self, Decision as FocusDecision, Target};
use crate::platform::{SYNTHETIC_EVENT_MARK, keys};

static RESTORE: Mutex<ClipboardRestore<Snapshot, u32>> = Mutex::new(ClipboardRestore::new());

pub(super) struct Pending {
    generation: u64,
    delay: Duration,
}

impl Pending {
    pub(super) fn restore(self) {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        let mut state = RESTORE.lock().unwrap_or_else(PoisonError::into_inner);
        let owner = Owner::new();
        let Some(session) = owner.open() else {
            state.keep(self.generation);
            debug_log::event("paste.restore_busy", json!({}));
            return;
        };
        // The exclusive session spans both sequence comparison and replacement.
        let result = match state.finish(self.generation, clipboard::sequence()) {
            Decision::Restore(saved) if session.put_back(&saved) => "restored",
            Decision::Restore(_) => "failed",
            Decision::ChangedExternally => "changed",
            Decision::Superseded => "superseded",
        };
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
        FocusDecision::NoTarget => Err(PasteOutcome::NoTarget),
        FocusDecision::Elevated => Err(PasteOutcome::Elevated),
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

fn prepare(slot: &Slot, text: &str, restrictions: Restrictions) -> Result<(u32, Option<Pending>), PasteOutcome> {
    let mut state = RESTORE.lock().unwrap_or_else(PoisonError::into_inner);
    let owner = Owner::new();
    let session = owner.open().ok_or(PasteOutcome::Failed)?;
    let before = clipboard::sequence();
    if before == 0 {
        return Err(PasteOutcome::Failed);
    }
    let (saved, outcome) = resolve_snapshot(state.owns(before), || {
        let result = match restrictions {
            Restrictions::Normal => session.save(),
            #[cfg(feature = "test-hooks")]
            Restrictions::Shell => return Err(clipboard::SaveError::Unsupported),
            #[cfg(feature = "test-hooks")]
            Restrictions::TinySnapshot => session.save_bounded(1),
        };
        result
            .map(|snapshot| {
                let missing = snapshot.unrendered();
                (snapshot, missing)
            })
            .map_err(|(reason, _)| reason)
    });
    if let SnapshotOutcome::Skipped(reason) = outcome {
        debug_log::event(
            "paste.snapshot_skipped",
            json!({
                "reason": reason.map_or_else(|| json!("unrendered"), |error| json!(error))
            }),
        );
    }
    // Snapshotting can wait on delayed rendering. Check again before writing.
    if checked_foreground()?.pinned {
        return Err(PasteOutcome::NoTarget);
    }
    require_ready(slot)?;
    if !session.put_transient(text) {
        let failed_mark = clipboard::sequence();
        if failed_mark != before {
            let generation = state.publish(before, failed_mark, saved);
            if let Decision::Restore(original) = state.finish(generation, failed_mark) {
                session.put_back(&original);
            }
        }
        return Err(PasteOutcome::Failed);
    }
    let mark = clipboard::sequence();
    let generation = state.publish(before, mark, saved);
    let pending = state.owns(mark).then_some(Pending { generation, delay: Duration::ZERO });
    Ok((mark, pending))
}

fn is_remote(app: &str) -> bool {
    matches!(app, "mstsc.exe" | "msrdc.exe")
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
        FocusDecision::NoTarget => return refuse(PasteOutcome::NoTarget),
        FocusDecision::Elevated => return refuse(PasteOutcome::Elevated),
        FocusDecision::ReadOnly => return refuse(PasteOutcome::ReadOnly),
    }
    let app = focus::application(now.pid).unwrap_or_default();
    let (mark, mut pending) = match prepare(slot, text, restrictions) {
        Ok(result) => result,
        Err(reason) => return refuse(reason),
    };
    if is_remote(&app) {
        for _ in 0..20 {
            if let Err(reason) = require_ready(slot) {
                return (slot.settle(reason), pending);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let (thread, app_now) =
        match checked_foreground().and_then(|current| focus::foreground_info(&current).ok_or(PasteOutcome::NoTarget)) {
            Ok(info) => info,
            Err(reason) => return (slot.settle(reason), pending),
        };
    if blocked(shortcut) {
        return (slot.settle(PasteOutcome::ModifiersHeld), pending);
    }
    if mark == 0 || clipboard::sequence() != mark {
        return (slot.settle(PasteOutcome::ClipboardChanged), pending);
    }
    if let Err(reason) = slot.take() {
        return (reason, pending);
    }
    let sent = send(thread, chord::terminal(&app_now));
    // A short batch can still have reached V-down. Do not retry.
    if !matches!(sent, Sent::Refused)
        && let Some(p) = &mut pending
    {
        p.delay = Duration::from_millis(if is_remote(&app_now) { 3000 } else { 500 });
    }
    let outcome = if matches!(sent, Sent::Complete) {
        PasteOutcome::Pasted
    } else if clipboard::sequence() == mark {
        PasteOutcome::ChordRefused
    } else {
        PasteOutcome::ClipboardChanged
    };
    (outcome, pending)
}

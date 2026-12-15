//! Windows clipboard fallback. The clipboard must be closed before the
//! shortcut, and the slot stays cancellable through the remote lead-in.
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::json;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
    MapVirtualKeyExW, SendInput, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_V,
};

use super::{Armed, PasteOutcome, Restrictions, Slot, outcome_of};
use crate::debug_log;
use crate::hotkey::Hotkey;
use crate::platform::chord::{self, Key, Stroke};
use crate::platform::clipboard::{self, Owner, Snapshot};
use crate::platform::clipboard_restore::{ClipboardRestore, Decision, with_preserved};
use crate::platform::focus::{self, Target};
use crate::platform::{SYNTHETIC_EVENT_MARK, keys, paste_target};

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

fn require_input(target: &Target, canvas: bool) -> Result<(), PasteOutcome> {
    match focus::clipboard_access(target, canvas) {
        paste_target::Access::Writable => Ok(()),
        paste_target::Access::ReadOnly => Err(PasteOutcome::ReadOnly),
        paste_target::Access::Unsupported => Err(PasteOutcome::Unsupported),
    }
}

fn validate(target: Target, canvas: bool) -> Result<u32, PasteOutcome> {
    // Only an unchanged, writable, non-classic control can reach this path.
    let access = require_input(&target, canvas);
    let probe = focus::probe(&target);
    match outcome_of(focus::decide(Some(target), focus::capture(), |_| probe)) {
        Err(PasteOutcome::Unsupported) => {
            access?;
            focus::foreground_thread(&target).ok_or(PasteOutcome::TargetChanged)
        }
        Ok(_) => Err(PasteOutcome::TargetChanged),
        Err(reason) => Err(reason),
    }
}

fn prepare(
    slot: &Slot,
    target: Target,
    text: &str,
    expected: u32,
    restrictions: Restrictions,
) -> Result<(u32, Option<Pending>), PasteOutcome> {
    let mut state = RESTORE.lock().unwrap_or_else(PoisonError::into_inner);
    let owner = Owner::new();
    let session = owner.open().ok_or(PasteOutcome::Failed)?;
    let before = clipboard::sequence();
    if before != expected {
        return Err(PasteOutcome::ClipboardChanged);
    }
    if before == 0 {
        return Err(PasteOutcome::Failed);
    }
    let save = || {
        let result = match restrictions {
            Restrictions::Normal => session.save(),
            #[cfg(feature = "test-hooks")]
            Restrictions::Shell => Err((clipboard::SaveError::Unsupported, None)),
            #[cfg(feature = "test-hooks")]
            Restrictions::TinySnapshot => session.save_bounded(1),
        };
        result
            .map(|snapshot| {
                let missing = snapshot.unrendered();
                (snapshot, missing)
            })
            .map_err(|(reason, _)| reason)
    };
    with_preserved(state.owns(before), save, |saved| {
        // Delayed rendering may have taken a long time. Do not publish
        // after cancellation or a move.
        if slot.peek() != Armed::Ready(target) || focus::foreground_thread(&target).is_none() {
            return Err(PasteOutcome::TargetChanged);
        }
        if !session.put_transient(text) {
            if clipboard::sequence() != before {
                let failed_mark = clipboard::sequence();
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
    })
    .map_err(|reason| {
        debug_log::event(
            "paste.snapshot_refused",
            json!({"reason":reason.unwrap_or(clipboard::SaveError::Unreadable)}),
        );
        PasteOutcome::ClipboardUnsafe
    })?
}

pub(super) fn paste(
    slot: &Slot,
    target: Target,
    text: &str,
    shortcut: Option<Hotkey>,
    restrictions: Restrictions,
) -> (PasteOutcome, Option<Pending>) {
    let refuse = |reason| (slot.settle(reason), None);
    let Some(app) = focus::application(target.pid) else { return refuse(PasteOutcome::Unsupported) };
    let class = focus::class_name(target.window);
    let control = focus::class_name(target.control);
    let shell = paste_target::is_shell_target(&class, &app, &control);
    #[cfg(feature = "test-hooks")]
    let shell = shell
        || (matches!(restrictions, Restrictions::Shell)
            && paste_target::is_shell_target("Shell_TrayWnd", "explorer.exe", &control));
    if shell {
        return refuse(PasteOutcome::Shell);
    }
    if target.pinned
        || target.element.is_none()
        || class.is_empty()
        || control.is_empty()
        || (control.starts_with("Chrome_") && crate::platform::uia::focused_is_root(target.control))
    {
        return refuse(PasteOutcome::Unsupported);
    }
    // Even the first sequence read follows the positive input check.
    // Recheck after the modifier wait and again just before SendInput.
    let canvas = paste_target::console_or_remote(&app, &class);
    if let Err(reason) = require_input(&target, canvas) {
        return refuse(reason);
    }
    let expected = clipboard::sequence();
    let start = Instant::now();
    if !chord::wait_for_modifiers(
        || matches!(slot.peek(), Armed::Ready(_)) && blocked(shortcut),
        || start.elapsed(),
        std::thread::sleep,
    ) {
        return refuse(PasteOutcome::ModifiersHeld);
    }
    if let Err(reason) = validate(target, canvas) {
        return refuse(reason);
    }
    if slot.peek() != Armed::Ready(target) {
        return refuse(PasteOutcome::TargetChanged);
    }
    let (mark, mut pending) = match prepare(slot, target, text, expected, restrictions) {
        Ok(result) => result,
        Err(reason) => return refuse(reason),
    };
    let remote = matches!(app.as_str(), "mstsc.exe" | "msrdc.exe");
    if remote {
        std::thread::sleep(Duration::from_millis(400));
    }
    let thread = match validate(target, canvas) {
        Ok(thread) => thread,
        Err(reason) => return (slot.settle(reason), pending),
    };
    if blocked(shortcut) {
        return (slot.settle(PasteOutcome::ModifiersHeld), pending);
    }
    if mark == 0 || clipboard::sequence() != mark {
        return (slot.settle(PasteOutcome::ClipboardChanged), pending);
    }
    if let Err(reason) = slot.take(target) {
        return (reason, pending);
    }
    let sent = send(thread, chord::terminal(&app));
    // A short batch can still have reached V-down. Give the target time
    // to consume that paste before restoring, never send the chord again.
    if !matches!(sent, Sent::Refused)
        && let Some(p) = &mut pending
    {
        p.delay = Duration::from_millis(if remote { 3000 } else { 500 });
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

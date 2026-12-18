use super::*;
use proptest::prelude::*;
use std::cell::Cell;

fn field(control: isize) -> Target {
    Target { window: 1, pid: 4, control, pinned: false }
}

const EDIT: Probe =
    Probe { alive: true, bound: true, read_only: false, hidden_own: false, integrity: focus::Integrity::Compatible };
const WEB: Probe = Probe { bound: false, ..EDIT };
const SHELL_CONTROL: isize = 9;

#[derive(Default)]
struct Recorder {
    written: Vec<(Target, String, bool)>,
    cancel_before_chord: bool,
    private_copies: Vec<String>,
}

impl Write for Recorder {
    fn replace(&mut self, target: &Target, text: &str) -> bool {
        self.written.push((*target, text.to_owned(), false));
        true
    }

    fn private_copy(&mut self, text: &str) -> bool {
        self.private_copies.push(text.to_owned());
        true
    }

    fn fallback(&mut self, slot: &Slot, _: Option<Target>, target: Target, text: &str) -> PasteOutcome {
        if self.cancel_before_chord {
            slot.cancel();
        }
        if let Err(reason) = slot.take() {
            return reason;
        }
        self.written.push((target, text.to_owned(), true));
        PasteOutcome::Pasted
    }
}

fn run(
    slot: &Slot,
    now: Option<Target>,
    paste: bool,
    probe: impl Fn(&Target) -> Probe,
    write: &mut impl Write,
) -> PasteOutcome {
    let find = |return_to| target_for_delivery(slot, return_to, || now, |t| t.control == SHELL_CONTROL, |_| false);
    deliver_with(slot, "Đà Nẵng 😀", paste, find, probe, write).outcome
}

#[test]
fn current_field_and_window_win_over_starting_focus() {
    let slot = Slot::new();
    for (target, probe) in [(field(2), EDIT), (Target { window: 2, pid: 5, ..field(3) }, WEB)] {
        let mut recorder = Recorder::default();
        slot.arm(Some(field(1)));
        assert_eq!(run(&slot, Some(target), true, |_| probe, &mut recorder), PasteOutcome::Pasted);
        assert_eq!(recorder.written, [(target, "Đà Nẵng 😀".into(), !probe.bound)]);
    }
}

#[test]
fn recover_only_from_shell_or_absent_foreground() {
    for (foreground, refused) in [(None, PasteOutcome::NoTarget), (Some(field(SHELL_CONTROL)), PasteOutcome::Shell)] {
        for (recovers, pinned) in [(true, false), (false, false), (true, true)] {
            let slot = Slot::new();
            let starting = Target { pinned, ..field(1) };
            let current = Cell::new(foreground);
            let attempts = Cell::new(0);
            slot.arm(Some(starting));
            let find = |return_to| {
                target_for_delivery(
                    &slot,
                    return_to,
                    || current.get(),
                    |t| t.control == SHELL_CONTROL,
                    |candidate| {
                        assert_eq!(candidate, starting);
                        attempts.set(attempts.get() + 1);
                        if recovers {
                            current.set(Some(starting));
                        }
                        recovers
                    },
                )
            };
            let mut recorder = Recorder::default();
            let outcome = deliver_with(&slot, "x", true, find, |_| EDIT, &mut recorder).outcome;
            let allowed = recovers && !pinned;
            assert_eq!(outcome, if allowed { PasteOutcome::Pasted } else { refused });
            assert_eq!(recorder.written.len(), usize::from(allowed));
            assert_eq!(attempts.get(), usize::from(!pinned));
        }
    }
}

#[test]
fn failed_recall_rereads_foreground_and_inserts_into_a_different_editor() {
    for initial in [None, Some(field(SHELL_CONTROL))] {
        let slot = Slot::new();
        let starting = field(1);
        let editor = Target { window: 8, pid: 7, ..field(5) };
        let current = Cell::new(initial);
        let captures = Cell::new(0);
        slot.arm(Some(starting));
        let find = |return_to| {
            target_for_delivery(
                &slot,
                return_to,
                || {
                    captures.set(captures.get() + 1);
                    current.get()
                },
                |t| t.control == SHELL_CONTROL,
                |candidate| {
                    assert_eq!(candidate, starting);
                    current.set(Some(editor));
                    false
                },
            )
        };
        let mut recorder = Recorder::default();
        let outcome = deliver_with(&slot, "sample", true, find, |_| EDIT, &mut recorder).outcome;
        assert_eq!(outcome, PasteOutcome::Pasted);
        assert_eq!(captures.get(), 2);
        assert_eq!(recorder.written, [(editor, "sample".into(), false)]);
    }
}

#[test]
fn armed_without_a_starting_window_still_pastes_and_can_cancel() {
    let slot = Slot::new();
    let mut recorder = Recorder::default();
    slot.arm(None);
    assert_eq!(run(&slot, Some(field(1)), true, |_| EDIT, &mut recorder), PasteOutcome::Pasted);
    slot.arm(None);
    assert!(slot.cancel());
    assert_eq!(run(&slot, Some(field(1)), true, |_| EDIT, &mut recorder), PasteOutcome::Cancelled);
    assert_eq!(recorder.written.len(), 1);
}

#[test]
fn cancellation_during_checks_or_before_a_chord_wins() {
    let slot = Slot::new();
    let mut recorder = Recorder::default();
    slot.arm(Some(field(1)));
    let probe = |_: &Target| {
        assert!(slot.cancel());
        EDIT
    };
    assert_eq!(run(&slot, Some(field(1)), true, probe, &mut recorder), PasteOutcome::Cancelled);
    slot.arm(None);
    recorder.cancel_before_chord = true;
    assert_eq!(run(&slot, Some(field(1)), true, |_| WEB, &mut recorder), PasteOutcome::Cancelled);
    assert!(recorder.written.is_empty());
}

#[test]
fn cancellation_after_take_cannot_change_delivery_or_retry() {
    struct LateCancel<'a>(&'a Slot);
    impl Write for LateCancel<'_> {
        fn replace(&mut self, _: &Target, _: &str) -> bool {
            assert!(!self.0.cancel());
            true
        }
        fn private_copy(&mut self, _: &str) -> bool {
            panic!("unexpected private copy")
        }

        fn fallback(&mut self, _: &Slot, _: Option<Target>, _: Target, _: &str) -> PasteOutcome {
            unreachable!("classic edit")
        }
    }
    let slot = Slot::new();
    slot.arm(None);
    let mut writer = LateCancel(&slot);
    assert_eq!(run(&slot, Some(field(1)), true, |_| EDIT, &mut writer), PasteOutcome::Pasted);
    assert_eq!(run(&slot, Some(field(1)), true, |_| EDIT, &mut writer), PasteOutcome::NoTarget);
}

#[test]
fn history_only_disarms_and_refusals_point_to_history() {
    let slot = Slot::new();
    slot.arm(None);
    let mut recorder = Recorder::default();
    assert_eq!(run(&slot, Some(field(1)), false, |_| EDIT, &mut recorder), PasteOutcome::Kept);
    assert_eq!(slot.peek(), Armed::Empty);
    assert!(recorder.written.is_empty());
    for outcome in [
        PasteOutcome::NoTarget,
        PasteOutcome::ReadOnly,
        PasteOutcome::Elevated,
        PasteOutcome::Shell,
        PasteOutcome::Failed,
        PasteOutcome::ModifiersHeld,
        PasteOutcome::ClipboardChanged,
    ] {
        assert!(outcome.refused());
        assert!(message(outcome).ends_with("The text is in History"));
    }
}

proptest! {
    #[test]
    fn at_most_one_write_to_the_current_eligible_target(
        starting in proptest::option::of(1isize..4),
        current in proptest::option::of(1isize..10),
        (alive, bound, read_only, elevated, cancelled, paste, armed) in any::<(bool, bool, bool, bool, bool, bool, bool)>(),
    ) {
        let slot = Slot::new();
        if armed {
            slot.arm(starting.map(field));
        }
        if cancelled {
            slot.cancel();
        }
        let mut recorder = Recorder::default();
        let now = current.map(field);
        let probe = |_: &Target| Probe { alive, bound, read_only, hidden_own: false, integrity: if elevated { focus::Integrity::Higher } else { focus::Integrity::Compatible } };
        let outcome = run(&slot, now, paste, probe, &mut recorder);
        let allowed = armed && paste && !cancelled && alive && !read_only && !elevated
            && current.is_some_and(|c| c != SHELL_CONTROL);
        prop_assert_eq!(outcome == PasteOutcome::Pasted, allowed);
        prop_assert_eq!(recorder.written.len(), usize::from(allowed));
        if let Some((target, _, clipboard)) = recorder.written.first() {
            prop_assert_eq!(Some(*target), now);
            prop_assert_eq!(*clipboard, !bound);
        }
        prop_assert_eq!(run(&slot, now, true, |_| EDIT, &mut recorder), PasteOutcome::NoTarget);
        prop_assert_eq!(recorder.written.len(), usize::from(allowed));
    }
}

#[test]
fn edit_and_rich_edit_replace_only_the_selection() {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE, SendMessageW, WM_GETTEXT, WM_SETTEXT, WS_CHILD,
    };

    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    // SAFETY: all strings are NUL-terminated and live through their calls.
    // Each control is created, messaged and destroyed on the calling thread.
    unsafe {
        let rich = LoadLibraryW(wide("Msftedit.dll").as_ptr());
        assert!(!rich.is_null());
        for class in ["Edit", "RICHEDIT50W"] {
            let window = CreateWindowExW(
                0,
                wide(class).as_ptr(),
                std::ptr::null(),
                WS_CHILD,
                0,
                0,
                200,
                30,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!window.is_null(), "{class}");
            SendMessageW(window, WM_SETTEXT, 0, wide("left SELECT right").as_ptr() as isize);
            SendMessageW(window, 0x00B1, 5, 11); // EM_SETSEL
            let inserted = replace_selection(window as isize, "Đà Nẵng 😀");
            let mut buffer = [0u16; 64];
            let len = SendMessageW(window, WM_GETTEXT, buffer.len(), buffer.as_mut_ptr() as isize);
            SendMessageW(window, 0x00CF, 1, 0); // EM_SETREADONLY
            let read_only = Target {
                window: window as isize,
                control: window as isize,
                pid: windows_sys::Win32::System::Threading::GetCurrentProcessId(),
                pinned: false,
            };
            let probe = focus::probe(&read_only);
            assert!(probe.hidden_own && probe.read_only, "{class}");
            assert_eq!(focus::decide(Some(read_only), focus::probe), Decision::ReadOnly);
            let slot = Slot::new();
            slot.arm(None);
            let mut recorder = Recorder::default();
            assert_eq!(run(&slot, Some(read_only), true, focus::probe, &mut recorder), PasteOutcome::ReadOnly);
            assert!(recorder.written.is_empty() && recorder.private_copies.is_empty());
            DestroyWindow(window);
            assert!(inserted, "{class}");
            assert_eq!(String::from_utf16_lossy(&buffer[..len as usize]), "left Đà Nẵng 😀 right", "{class}");
        }
        FreeLibrary(rich);
    }
}

#[test]
fn hidden_own_non_editor_uses_only_private_copy() {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

    let class: Vec<_> = "Static".encode_utf16().chain(Some(0)).collect();
    // SAFETY: NUL-terminated built-in class; the window is destroyed on this thread.
    let window = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    assert!(!window.is_null());
    let target = Target {
        window: window as isize,
        control: window as isize,
        // SAFETY: no arguments.
        pid: unsafe { GetCurrentProcessId() },
        pinned: false,
    };
    let decision = focus::decide(Some(target), focus::probe);
    let slot = Slot::new();
    slot.arm(None);
    let mut recorder = Recorder::default();
    let result = run(&slot, Some(target), true, focus::probe, &mut recorder);
    // SAFETY: this is the fixture HWND created above on the same thread.
    unsafe { DestroyWindow(window) };
    assert_eq!(decision, Decision::HiddenOwn);
    assert_eq!(result, PasteOutcome::Copied);
    assert_eq!(recorder.private_copies, ["Đà Nẵng 😀"]);
    assert!(recorder.written.is_empty(), "no direct write or Ctrl+V fallback");
}

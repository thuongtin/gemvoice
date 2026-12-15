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
    written: Vec<String>,
    during: Box<dyn FnMut(&Slot) + 'a>,
}

impl<'a> Recorder<'a> {
    fn new(slot: &'a Slot, during: impl FnMut(&Slot) + 'a) -> Recorder<'a> {
        Recorder { slot, written: Vec::new(), during: Box::new(during) }
    }
}

impl Write for Recorder<'_> {
    fn fallback(&mut self, slot: &Slot, _: Target, _: &str) -> PasteOutcome {
        // The recorder models only direct writes.
        slot.settle(PasteOutcome::Unsupported)
    }

    fn replace(&mut self, _: &Target, text: &str) -> bool {
        (self.during)(self.slot);
        self.written.push(text.to_owned());
        true
    }
}

/// Runs one delivery on `slot`; returns the outcome and what was written.
fn run_with(
    slot: &Slot,
    paste: bool,
    now: Option<Target>,
    probe: Probe,
    during: impl FnMut(&Slot),
) -> (PasteOutcome, Vec<String>) {
    let mut recorder = Recorder::new(slot, during);
    let delivery = deliver_with(slot, "Đà Nẵng 😀", paste, || now, |_| probe, &mut recorder);
    (delivery.outcome, recorder.written)
}

fn run(slot: &Slot, paste: bool, now: Option<Target>, probe: Probe) -> (PasteOutcome, usize) {
    let (outcome, written) = run_with(slot, paste, now, probe, |_| {});
    (outcome, written.len())
}

#[test]
fn the_armed_classic_field_gets_the_text_once() {
    let slot = Slot::new();
    slot.arm(Some(field(7)));
    let (outcome, written) = run_with(&slot, true, Some(field(7)), EDIT, |_| {});
    assert_eq!(outcome, PasteOutcome::Pasted);
    assert_eq!(written, ["Đà Nẵng 😀"], "classic fields never use the clipboard");
    assert_eq!(run(&slot, true, Some(field(7)), EDIT), (PasteOutcome::NoTarget, 0), "at most once");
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
            DestroyWindow(window);
            assert!(inserted, "{class}");
            assert_eq!(String::from_utf16_lossy(&buffer[..len as usize]), "left Đà Nẵng 😀 right", "{class}");
        }
        FreeLibrary(rich);
    }
}

#[test]
fn fields_without_a_direct_write_never_insert() {
    let slot = Slot::new();
    for (now, expected) in [
        (Some(field(7)), PasteOutcome::Unsupported),
        (Some(field(8)), PasteOutcome::TargetChanged),
        (None, PasteOutcome::NoTarget),
    ] {
        slot.arm(Some(field(7)));
        assert_eq!(run(&slot, true, now, WEB), (expected, 0), "{now:?}");
        assert_eq!(slot.peek(), Armed::Empty);
    }
}

#[test]
fn a_moved_closed_read_only_or_elevated_target_gets_nothing() {
    let cases = [
        (Some(field(8)), EDIT, PasteOutcome::TargetChanged),
        (None, EDIT, PasteOutcome::NoTarget),
        (Some(field(7)), Probe { alive: false, ..EDIT }, PasteOutcome::TargetGone),
        (Some(field(7)), Probe { read_only: true, ..EDIT }, PasteOutcome::ReadOnly),
        (Some(field(7)), Probe { elevated: true, ..EDIT }, PasteOutcome::Elevated),
    ];
    for (now, probe, expected) in cases {
        let slot = Slot::new();
        slot.arm(Some(field(7)));
        let (outcome, written) = run_with(&slot, true, now, probe, |_| {});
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
    for other in [Target { window: 9, ..field(8) }, Target { pid: 9, ..field(8) }, Target { control: 9, ..field(8) }] {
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
    let outcome = deliver_with(&slot, "x", true, look, |_| EDIT, &mut recorder).outcome;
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
    let (outcome, written) = run_with(&slot, true, Some(field(7)), EDIT, |_| {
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
        deliver_with(slot, "x", false, || unreachable!("not read"), |_| EDIT, &mut recorder)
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
        deliver_with(&slot, "x", true, || Some(now), |_| EDIT, &mut recorder)
    };
    slot.arm(Some(pinned));
    let pasted = Delivery { outcome: PasteOutcome::Pasted, pinned: Some(true), method: Some("replace") };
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
    /// and only when the field supports direct insertion and no cancel came first.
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
    ) {
        let slot = Slot::new();
        slot.arm(armed.map(field));
        if cancel_first {
            slot.cancel();
        }
        let probe = Probe { alive, bound, read_only, elevated };
        let (outcome, written) = run_with(&slot, paste, now.map(field), probe, |slot| {
            if cancel_inside {
                slot.cancel();
            }
        });
        let allowed = paste && !cancel_first && armed.is_some() && armed == now
            && alive && bound && !read_only && !elevated;
        prop_assert_eq!(written.len(), usize::from(allowed));
        prop_assert_eq!(outcome == PasteOutcome::Pasted, allowed);
        prop_assert_eq!(run_with(&slot, true, now.map(field), probe, |_| {}).1.len(), 0, "never twice");
    }
}

#[derive(Default)]
struct Modern {
    attempts: usize,
    cancel: bool,
}

impl Write for Modern {
    fn replace(&mut self, _: &Target, _: &str) -> bool {
        panic!("non-classic controls cannot receive a direct message")
    }

    fn fallback(&mut self, slot: &Slot, target: Target, _: &str) -> PasteOutcome {
        if self.cancel {
            slot.cancel();
        }
        if let Err(reason) = slot.take(target) {
            return reason;
        }
        self.attempts += 1;
        PasteOutcome::Pasted
    }
}

proptest! {
    #[test]
    fn only_a_stable_modern_target_reaches_one_chord(alive: bool, read_only: bool, elevated: bool,
        moved: bool, cancel: bool, paste: bool) {
        let slot = Slot::new();
        slot.arm(Some(field(1)));
        let mut writer = Modern { cancel, ..Default::default() };
        let probe = Probe { alive, read_only, elevated, bound: false };
        let current = Some(field(if moved { 2 } else { 1 }));
        let first = deliver_with(&slot, "sample", paste, || current, |_| probe, &mut writer);
        let allowed = paste && alive && !read_only && !elevated && !moved && !cancel;
        prop_assert_eq!(first.outcome == PasteOutcome::Pasted, allowed);
        let second = deliver_with(&slot, "sample", true, || current, |_| WEB, &mut writer);
        prop_assert_eq!(second.outcome, PasteOutcome::NoTarget);
        prop_assert_eq!(writer.attempts, usize::from(allowed));
    }
}

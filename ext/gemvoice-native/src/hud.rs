//! Fast first frame for the existing nsh overlay. No second panel, JS
//! access, window retention or recording on the AppKit main queue. While
//! the HUD shows, an activity keeps App Nap from slowing its frames.
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use gemvoice_core::{settings::HudPosition, state_machine::Phase};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{
    NSApplication, NSEvent, NSPanel, NSScreen, NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
};
use objc2_foundation::{NSActivityOptions, NSPoint, NSProcessInfo, NSRect, NSSize, NSString};

static PENDING: AtomicBool = AtomicBool::new(false);

pub(super) fn notify() {
    if !PENDING.swap(true, Ordering::AcqRel) {
        DispatchQueue::main().exec_async(|| {
            PENDING.store(false, Ordering::Release);
            if let Some(mtm) = MainThreadMarker::new() {
                present(mtm);
            }
        });
    }
}

thread_local! {
    /// The activity held while the HUD shows; none while it is hidden.
    static ACTIVITY: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(None) };
    /// Bumped on every change, so a release scheduled for an older change does nothing.
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    static REQUEST: Cell<Option<(Phase, HudPosition, u64)>> = const { Cell::new(None) };
    static PLACED: Cell<Option<(HudPosition, u64)>> = const { Cell::new(None) };
}

/// How long the frames stay fast after the paste: the pill confirms with a
/// check and folds away (`DONE_MS` 520 in hudMotion.ts) before Hud.tsx orders it out.
const FOLD_KEEP: Duration = Duration::from_millis(800);

/// What the HUD's frames need in a phase.
#[derive(Debug, PartialEq, Eq)]
enum Frames {
    /// The HUD shows: a dictation from the press to the paste, or a failure notice.
    Keep,
    /// A cancel or a hidden HUD: it goes at once.
    Release,
    /// Idle after a dictation: the pill still confirms and folds away.
    ReleaseAfterFold,
}

fn frames(phase: Phase, position: HudPosition) -> Frames {
    if position == HudPosition::Hidden || phase == Phase::Cancelling {
        Frames::Release
    } else if phase == Phase::Idle {
        Frames::ReleaseAfterFold
    } else {
        Frames::Keep
    }
}

/// Applies `frames` on the main thread: a fold keeps the activity a moment
/// longer, unless a new change comes first (a new press keeps it on).
fn follow(frames: Frames) {
    let generation = GENERATION.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    match frames {
        Frames::Keep => keep_frames(true),
        Frames::Release => keep_frames(false),
        Frames::ReleaseAfterFold => {
            if !ACTIVITY.with(|a| a.borrow().is_some()) {
                return;
            }
            match DispatchTime::try_from(FOLD_KEEP) {
                Ok(when) => {
                    let later = DispatchQueue::main().after(when, move || {
                        if GENERATION.with(Cell::get) == generation {
                            keep_frames(false);
                        }
                    });
                    if later.is_err() {
                        keep_frames(false);
                    }
                }
                Err(_) => keep_frames(false),
            }
        }
    }
}

/// Holds a latency-critical activity while the HUD shows, so App Nap never
/// throttles the menu bar app's display link (the live words glide at the
/// screen's rate), and ends it when the HUD goes: no wakeups while hidden.
fn keep_frames(on: bool) {
    ACTIVITY.with(|activity| {
        let mut activity = activity.borrow_mut();
        let info = NSProcessInfo::processInfo();
        match (on, activity.is_some()) {
            (true, false) => {
                let options =
                    NSActivityOptions::UserInitiatedAllowingIdleSystemSleep | NSActivityOptions::LatencyCritical;
                let reason = NSString::from_str("GemVoice HUD is showing");
                *activity = Some(info.beginActivityWithOptions_reason(options, &reason));
            }
            (false, true) => {
                if let Some(token) = activity.take() {
                    // SAFETY: the token came from `beginActivityWithOptions_reason` and ends once.
                    unsafe { info.endActivity(&token) };
                }
            }
            _ => {}
        }
    });
}

fn panel(mtm: MainThreadMarker) -> Option<Retained<NSWindow>> {
    NSApplication::sharedApplication(mtm).windows().iter().find(|w| {
        w.downcast_ref::<NSPanel>().is_some() && w.ignoresMouseEvents() && w.title().to_string() == "GemVoice HUD"
    })
}

pub(super) fn active_space_changed(mtm: MainThreadMarker) {
    let (phase, position, session) = super::engine().hud_presentation();
    let state = frames(phase, position);
    let placed = state == Frames::Keep && PLACED.with(Cell::get) == Some((position, session));
    if state != Frames::Release
        && let Some(panel) = panel(mtm).filter(|panel| panel.isVisible() || placed)
    {
        super::hud_spaces::rejoin_all(&panel);
        panel.orderFrontRegardless();
    }
}

pub(super) fn hide() -> bool {
    let (phase, position, _) = super::engine().hud_presentation();
    if frames(phase, position) == Frames::Keep {
        return true;
    }
    let Some(panel) = MainThreadMarker::new().and_then(panel) else { return false };
    if panel.isVisible() {
        panel.orderOut(None);
    }
    PLACED.with(|placed| placed.set(None));
    follow(Frames::Release);
    true
}

fn present(mtm: MainThreadMarker) {
    let state = super::engine().hud_presentation();
    if REQUEST.with(|last| last.replace(Some(state))) == Some(state) {
        return;
    }
    let (phase, position, _) = state;
    match frames(phase, position) {
        Frames::Release => {
            hide();
        }
        Frames::ReleaseAfterFold => follow(Frames::ReleaseAfterFold),
        Frames::Keep => {
            place(mtm, false);
        }
    }
}

/// One macOS placement path for the native first frame and JS reconciliation.
pub(super) fn place(mtm: MainThreadMarker, pointer_tick: bool) -> bool {
    let (phase, position, session) = super::engine().hud_presentation();
    if frames(phase, position) != Frames::Keep || (pointer_tick && position != HudPosition::Pointer) {
        return true;
    }
    let Some(panel) = panel(mtm) else { return false };
    let visible = panel.isVisible();
    if !pointer_tick && visible && PLACED.with(Cell::get) == Some((position, session)) {
        return true;
    }
    if pointer_tick && !visible {
        return true;
    }
    let pointer = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
    let screen = screens
        .iter()
        .find(|s| {
            let r = s.frame();
            pointer.x >= r.origin.x
                && pointer.x < r.origin.x + r.size.width
                && pointer.y >= r.origin.y
                && pointer.y < r.origin.y + r.size.height
        })
        .or_else(|| screens.firstObject());
    let Some(screen) = screen else { return false };
    let frame = panel.frame();
    let next = origin(position, usable_frame(&screen), pointer, frame.size);
    if frame.origin != next {
        panel.setFrameOrigin(next);
    }
    if !visible {
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        let current = panel.collectionBehavior();
        let wanted = hud_behavior(current);
        if wanted != current {
            panel.setCollectionBehavior(wanted);
        }
        panel.orderFrontRegardless();
    }
    if !pointer_tick {
        super::hud_spaces::observe(mtm);
        super::hud_spaces::rejoin_all(&panel);
        // A new generation can reuse the still-visible folding panel.
        // Invalidate the previous fold watchdog even without orderFront.
        follow(Frames::Keep);
    }
    PLACED.with(|last| last.set(Some((position, session))));
    true
}

fn usable_frame(screen: &NSScreen) -> NSRect {
    let r = screen.frame();
    let v = screen.visibleFrame();
    let insets = screen.safeAreaInsets();
    let left = v.origin.x.max(r.origin.x + insets.left);
    let bottom = v.origin.y.max(r.origin.y + insets.bottom);
    let right = (v.origin.x + v.size.width).min(r.origin.x + r.size.width - insets.right);
    let top = (v.origin.y + v.size.height).min(r.origin.y + r.size.height - insets.top);
    NSRect::new(NSPoint::new(left, bottom), NSSize::new((right - left).max(0.0), (top - bottom).max(0.0)))
}

/// The collection behavior the HUD panel needs. `CanJoinAllSpaces` and
/// `MoveToActiveSpace` exclude each other (AppKit asserts on both), as do
/// `FullScreenPrimary`, `FullScreenAuxiliary` and `FullScreenNone`, so the
/// conflicting bits are cleared before the right ones are set. Other bits
/// nsh set stay.
fn hud_behavior(current: NSWindowCollectionBehavior) -> NSWindowCollectionBehavior {
    let excluded = NSWindowCollectionBehavior::MoveToActiveSpace
        | NSWindowCollectionBehavior::FullScreenPrimary
        | NSWindowCollectionBehavior::FullScreenNone;
    (current - excluded)
        | NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary
        | NSWindowCollectionBehavior::IgnoresCycle
        | NSWindowCollectionBehavior::Stationary
}

/// `HUD_GAP`, `POINTER_BELOW` and `POINTER_ABOVE` of hudLayout.ts.
const GAP: f64 = 0.0;
const POINTER_BELOW: f64 = 0.0;
const POINTER_ABOVE: f64 = 0.0;

// Same geometry as hudLayout.ts, here in Cocoa coordinates (y up).
// Subsequent moves follow the pointer in Hud.tsx, not a native timer.
fn origin(position: HudPosition, r: NSRect, p: NSPoint, size: NSSize) -> NSPoint {
    let center = r.origin.x + (r.size.width - size.width) / 2.0;
    let top = r.origin.y + r.size.height - size.height;
    let (x, y) = match position {
        HudPosition::Pointer => {
            let below = p.y - POINTER_BELOW - size.height;
            let y = if below >= r.origin.y { below } else { p.y + POINTER_ABOVE };
            let right = r.origin.x + r.size.width - size.width;
            ((p.x - size.width / 2.0).min(right).max(r.origin.x), y.min(top).max(r.origin.y))
        }
        HudPosition::Top => (center, top - GAP),
        _ => (center, r.origin.y + GAP),
    };
    let bounded = |p: f64, low: f64, high: f64| {
        let (whole_low, whole_high) = (low.ceil(), high.floor());
        if whole_low <= whole_high { p.round().clamp(whole_low, whole_high) } else { p.clamp(low, high.max(low)) }
    };
    NSPoint::new(bounded(x, r.origin.x, r.origin.x + r.size.width - size.width), bounded(y, r.origin.y, top))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // hudLayout.test.ts checks the same cases in top-left coordinates.
    fn cocoa_placement_matches_the_overlay_on_a_secondary_display() {
        let r = NSRect::new(NSPoint::new(-1000., -100.), NSSize::new(1000., 800.));
        let size = NSSize::new(600., 88.);
        let at = |position, x, y| origin(position, r, NSPoint::new(x, y), size);
        assert_eq!(at(HudPosition::Bottom, -1., 0.), NSPoint::new(-800., -100.));
        assert_eq!(at(HudPosition::Top, -1., 0.), NSPoint::new(-800., 612.));
        assert_eq!(at(HudPosition::Pointer, -400., 350.), NSPoint::new(-700., 262.));
        assert_eq!(at(HudPosition::Pointer, -990., -95.), NSPoint::new(-1000., -95.));
        assert_eq!(at(HudPosition::Pointer, -10., 600.), NSPoint::new(-600., 512.));
    }

    #[test]
    fn the_hud_behavior_joins_every_space_and_never_clashes() {
        let wanted = NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::Stationary;
        for current in [
            NSWindowCollectionBehavior::empty(),
            NSWindowCollectionBehavior::MoveToActiveSpace | NSWindowCollectionBehavior::FullScreenNone,
            NSWindowCollectionBehavior::FullScreenPrimary | NSWindowCollectionBehavior::MoveToActiveSpace,
            wanted,
        ] {
            let got = hud_behavior(current);
            assert!(got.contains(wanted));
            assert!(!got.contains(NSWindowCollectionBehavior::MoveToActiveSpace));
            assert!(!got.contains(NSWindowCollectionBehavior::FullScreenPrimary));
            assert!(!got.contains(NSWindowCollectionBehavior::FullScreenNone));
            assert_eq!(hud_behavior(got), got);
        }
        // An unrelated bit stays.
        let kept = hud_behavior(NSWindowCollectionBehavior::Managed);
        assert!(kept.contains(NSWindowCollectionBehavior::Managed));
    }

    #[test]
    fn frames_are_kept_while_the_hud_shows_and_through_the_fold() {
        for position in [HudPosition::Bottom, HudPosition::Top, HudPosition::Pointer] {
            for phase in [Phase::Recording, Phase::Transcribing, Phase::Pasting, Phase::Error] {
                assert_eq!(frames(phase, position), Frames::Keep);
            }
            assert_eq!(frames(Phase::Idle, position), Frames::ReleaseAfterFold);
            assert_eq!(frames(Phase::Cancelling, position), Frames::Release);
        }
        for phase in [Phase::Recording, Phase::Idle] {
            assert_eq!(frames(phase, HudPosition::Hidden), Frames::Release);
        }
        // The fold outlasts the pill's confirmation (DONE_MS 520 plus Hud.tsx's 40 ms margin).
        assert!(FOLD_KEEP > Duration::from_millis(560));
    }

    #[test]
    fn a_fold_without_an_activity_schedules_nothing_and_a_cancel_releases_at_once() {
        let held = || ACTIVITY.with(|a| a.borrow().is_some());
        follow(Frames::Release);
        follow(Frames::ReleaseAfterFold);
        assert!(!held());
        follow(Frames::Keep);
        assert!(held());
        follow(Frames::Release);
        assert!(!held());
    }

    #[test]
    fn the_activity_begins_once_and_ends_on_hide() {
        let held = || ACTIVITY.with(|a| a.borrow().is_some());
        keep_frames(true);
        assert!(held());
        let first = ACTIVITY.with(|a| a.borrow().as_ref().map(|t| Retained::as_ptr(t) as usize));
        keep_frames(true);
        assert_eq!(ACTIVITY.with(|a| a.borrow().as_ref().map(|t| Retained::as_ptr(t) as usize)), first);
        keep_frames(false);
        assert!(!held());
        keep_frames(false);
        assert!(!held());
    }
}

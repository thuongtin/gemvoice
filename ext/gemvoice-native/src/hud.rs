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
use objc2_app_kit::{NSApplication, NSEvent, NSPanel, NSScreen, NSWindowAnimationBehavior, NSWindowCollectionBehavior};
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

fn present(mtm: MainThreadMarker) {
    // Read current state here, not in the notifier: the user can cancel
    // or hide the HUD while this block waits for the main queue.
    let (phase, position) = super::engine().hud_state();
    follow(frames(phase, position));
    let windows = NSApplication::sharedApplication(mtm).windows();
    let Some(panel) = windows.iter().find(|w| {
        w.downcast_ref::<NSPanel>().is_some() && w.ignoresMouseEvents() && w.title().to_string() == "GemVoice HUD"
    }) else {
        // Early app startup: Hud.tsx will also reconcile when its ref arrives.
        return;
    };
    // Idle is left to Hud.tsx, which folds the pill away before ordering
    // the panel out; a cancel or a hidden HUD goes at once.
    if position == HudPosition::Hidden || phase == Phase::Cancelling {
        if panel.isVisible() {
            panel.orderOut(None);
        }
    } else if phase == Phase::Recording && !panel.isVisible() {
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
        if let Some(screen) = screen {
            panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
            // Re-home on every show: the panel joins whichever Space is active, a full screen one
            // included, without ever activating the app that owns it.
            let current = panel.collectionBehavior();
            let wanted = hud_behavior(current);
            if wanted != current {
                panel.setCollectionBehavior(wanted);
            }
            panel.setFrameOrigin(origin(position, screen.visibleFrame(), pointer, panel.frame().size));
            panel.orderFrontRegardless();
        }
    }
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
    NSPoint::new(x.round(), y.round())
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

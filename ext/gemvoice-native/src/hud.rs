//! Fast first frame for the existing nsh overlay. No second panel, JS
//! access, window retention or recording on the AppKit main queue.
use std::sync::atomic::{AtomicBool, Ordering};

use dispatch2::DispatchQueue;
use gemvoice_core::{settings::HudPosition, state_machine::Phase};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSEvent, NSPanel, NSScreen, NSWindowAnimationBehavior};
use objc2_foundation::{NSPoint, NSRect, NSSize};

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

fn present(mtm: MainThreadMarker) {
    // Read current state here, not in the notifier: the user can cancel
    // or hide the HUD while this block waits for the main queue.
    let (phase, position) = super::engine().hud_state();
    let windows = NSApplication::sharedApplication(mtm).windows();
    let Some(panel) = windows.iter().find(|w| {
        w.downcast_ref::<NSPanel>().is_some() && w.ignoresMouseEvents() && w.title().to_string() == "GemVoice HUD"
    }) else {
        // Early app startup: Hud.tsx will also reconcile when its ref arrives.
        return;
    };
    if position == HudPosition::Hidden || matches!(phase, Phase::Idle | Phase::Cancelling) {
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
            panel.setFrameOrigin(origin(position, screen.visibleFrame(), pointer, panel.frame().size));
            panel.orderFrontRegardless();
        }
    }
}

// Same geometry as hudLayout.ts, here in Cocoa coordinates (y up).
// Subsequent moves follow the pointer in Hud.tsx, not a native timer.
fn origin(position: HudPosition, r: NSRect, p: NSPoint, size: NSSize) -> NSPoint {
    let center = r.origin.x + (r.size.width - size.width) / 2.0;
    let top = r.origin.y + r.size.height - size.height;
    let (x, y) = match position {
        HudPosition::Pointer => {
            let below = p.y - 12.0 - size.height;
            let y = if below >= r.origin.y { below } else { p.y + 4.0 };
            let right = r.origin.x + r.size.width - size.width;
            ((p.x - size.width / 2.0).min(right).max(r.origin.x), y.min(top).max(r.origin.y))
        }
        HudPosition::Top => (center, top - 14.0),
        _ => (center, r.origin.y + 14.0),
    };
    NSPoint::new(x.round(), y.round())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cocoa_placement_matches_the_overlay_on_a_secondary_display() {
        let r = NSRect::new(NSPoint::new(-1000., -100.), NSSize::new(1000., 800.));
        let size = NSSize::new(320., 56.);
        let at = |position, x, y| origin(position, r, NSPoint::new(x, y), size);
        assert_eq!(at(HudPosition::Bottom, -1., 0.), NSPoint::new(-660., -86.));
        assert_eq!(at(HudPosition::Top, -1., 0.), NSPoint::new(-660., 630.));
        assert_eq!(at(HudPosition::Pointer, -400., 350.), NSPoint::new(-560., 282.));
        assert_eq!(at(HudPosition::Pointer, -990., -95.), NSPoint::new(-1000., -91.));
        assert_eq!(at(HudPosition::Pointer, -10., 600.), NSPoint::new(-320., 532.));
    }
}

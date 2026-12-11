//! The mouse pointer's position, so the HUD opens on the display in use.

/// The pointer in Cocoa screen coordinates: points from the bottom left
/// corner of the primary display, y growing upward.
pub fn location() -> (f64, f64) {
    let point = objc2_app_kit::NSEvent::mouseLocation();
    (point.x, point.y)
}

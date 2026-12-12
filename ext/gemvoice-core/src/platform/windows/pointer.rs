//! The mouse pointer's position, so the HUD opens on the display in use.

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_CYSCREEN};

/// Converts a top-left screen point to the Cocoa convention the UI expects
/// (y up from the bottom of the primary display).
pub fn to_cocoa(x: i32, y: i32, primary_height: i32) -> (f64, f64) {
    (f64::from(x), f64::from(primary_height) - f64::from(y))
}

/// The pointer in Cocoa-style coordinates; the origin when unreadable.
pub fn location() -> (f64, f64) {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: `point` is a valid out pointer; GetSystemMetrics has no pointers.
    let (ok, height) = unsafe { (GetCursorPos(&mut point), GetSystemMetrics(SM_CYSCREEN)) };
    if ok == 0 {
        return (0.0, 0.0);
    }
    to_cocoa(point.x, point.y, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_top_left_corner_is_the_top_of_the_cocoa_space() {
        assert_eq!(to_cocoa(0, 0, 1080), (0.0, 1080.0));
        assert_eq!(to_cocoa(100, 1080, 1080), (100.0, 0.0));
    }
}

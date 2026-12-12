//! The mouse pointer's position, so the HUD opens on the display in use.
//!
//! The app is per-monitor DPI aware, so `GetCursorPos` reports physical
//! pixels, while the UI lays windows out in points (96 DPI pixels). The
//! position is scaled by the DPI of the monitor under the pointer and the
//! primary display's height by its own DPI.

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_CYSCREEN};

/// Converts a top-left point (in points) to the Cocoa convention the UI
/// expects (y up from the bottom of the primary display).
pub fn to_cocoa(x: f64, y: f64, primary_height: f64) -> (f64, f64) {
    (x, primary_height - y)
}

/// Physical pixels at `dpi` as points.
pub fn to_points(pixels: i32, dpi: u32) -> f64 {
    f64::from(pixels) * 96.0 / f64::from(dpi.max(1))
}

/// The effective DPI of the monitor nearest to `point` (96 when unknown).
fn dpi_at(point: POINT) -> u32 {
    // SAFETY: MonitorFromPoint takes a value; the out pointers are valid.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let (mut x, mut y) = (96u32, 96u32);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) == 0 { x } else { 96 }
    }
}

/// The pointer in Cocoa-style coordinates; the origin when unreadable.
pub fn location() -> (f64, f64) {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: `point` is a valid out pointer; GetSystemMetrics has no pointers.
    let (ok, height) = unsafe { (GetCursorPos(&mut point), GetSystemMetrics(SM_CYSCREEN)) };
    if ok == 0 {
        return (0.0, 0.0);
    }
    let dpi = dpi_at(point);
    let primary = to_points(height, dpi_at(POINT { x: 0, y: 0 }));
    to_cocoa(to_points(point.x, dpi), to_points(point.y, dpi), primary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_top_left_corner_is_the_top_of_the_cocoa_space() {
        assert_eq!(to_cocoa(0.0, 0.0, 1080.0), (0.0, 1080.0));
        assert_eq!(to_cocoa(100.0, 1080.0, 1080.0), (100.0, 0.0));
    }

    #[test]
    fn pixels_scale_to_points_by_dpi() {
        assert_eq!(to_points(3840, 192), 1920.0);
        assert_eq!(to_points(1500, 144), 1000.0);
        assert_eq!(to_points(800, 96), 800.0);
        assert_eq!(to_points(10, 0), 960.0, "a zero DPI is read as 1, never a division by zero");
    }

    #[test]
    fn the_pointer_reads_inside_the_virtual_screen() {
        let (x, y) = location();
        assert!(x.is_finite() && y.is_finite());
    }
}

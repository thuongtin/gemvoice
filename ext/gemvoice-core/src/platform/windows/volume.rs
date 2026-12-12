//! The volume of the default output device (`IAudioEndpointVolume`), for
//! ducking: the shared ducker reads it, lowers it while recording and puts
//! it back, with the same crash journal as on macOS. Calls run on the
//! ducker's own worker thread, which joins the multithreaded COM apartment.

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};

/// The endpoint volume of the default render device, when there is one.
fn endpoint() -> Option<IAudioEndpointVolume> {
    // SAFETY: joining the MTA is allowed repeatedly on a thread; an
    // already-initialized thread reports S_FALSE, which is fine.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

/// A scalar volume (0.0 to 1.0) in whole percent.
pub fn to_percent(scalar: f32) -> u8 {
    (scalar.clamp(0.0, 1.0) * 100.0).round() as u8
}

/// Whole percent as the scalar the endpoint takes.
pub fn to_scalar(percent: u8) -> f32 {
    f32::from(percent.min(100)) / 100.0
}

/// Current output volume (0-100), when it can be read.
pub fn output_volume() -> Option<u8> {
    // SAFETY: a plain getter on a live interface.
    endpoint().and_then(|v| unsafe { v.GetMasterVolumeLevelScalar() }.ok()).map(to_percent)
}

/// Sets the output volume (0-100).
pub fn set_output_volume(volume: u8) -> bool {
    // SAFETY: a plain setter on a live interface; a null event context is allowed.
    endpoint().is_some_and(|v| unsafe { v.SetMasterVolumeLevelScalar(to_scalar(volume), std::ptr::null()) }.is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_and_scalar_round_trip() {
        for percent in 0..=100u8 {
            assert_eq!(to_percent(to_scalar(percent)), percent);
        }
        assert_eq!(to_scalar(250), 1.0);
        assert_eq!(to_percent(-0.5), 0);
    }
}

//! The volume of the default output device (`IAudioEndpointVolume`), for
//! ducking: the shared ducker reads it, lowers it while recording and puts
//! it back, with the same crash journal as on macOS. Calls run on the
//! ducker's own worker thread, which joins the multithreaded COM apartment.
//!
//! A read remembers which device it read, and the sets that follow (the duck
//! and the restore) go to that device: switching the default output (to
//! headphones, say) while recording must not leave the speakers ducked or
//! give the headphones the speakers' volume.

use std::sync::{Mutex, PoisonError};

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::core::HSTRING;

/// The endpoint id of the device the last read came from.
static READ_FROM: Mutex<Option<String>> = Mutex::new(None);

fn devices() -> Option<IMMDeviceEnumerator> {
    // SAFETY: joining the MTA is allowed repeatedly on a thread; an
    // already-initialized thread reports S_FALSE, which is fine.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()
    }
}

fn id_of(device: &IMMDevice) -> Option<String> {
    // SAFETY: GetId returns a COM-allocated string, read once and freed.
    unsafe {
        let id = device.GetId().ok()?;
        let text = id.to_string().ok();
        CoTaskMemFree(Some(id.0 as *const _));
        text
    }
}

fn volume_of(device: &IMMDevice) -> Option<IAudioEndpointVolume> {
    // SAFETY: activating an interface on a live device.
    unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok() }
}

/// The device a set should change: the one last read, while it exists,
/// else the current default.
fn target_device() -> Option<IMMDevice> {
    let devices = devices()?;
    let remembered = READ_FROM.lock().unwrap_or_else(PoisonError::into_inner).clone();
    // SAFETY: plain lookups on a live enumerator.
    unsafe {
        remembered
            .and_then(|id| devices.GetDevice(&HSTRING::from(id)).ok())
            .or_else(|| devices.GetDefaultAudioEndpoint(eRender, eConsole).ok())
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

/// Current output volume (0-100) of the default output device, when it
/// can be read; that device is the one the next sets change.
pub fn output_volume() -> Option<u8> {
    let devices = devices()?;
    // SAFETY: a plain lookup on a live enumerator.
    let device = unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?;
    *READ_FROM.lock().unwrap_or_else(PoisonError::into_inner) = id_of(&device);
    // SAFETY: a plain getter on a live interface.
    volume_of(&device).and_then(|v| unsafe { v.GetMasterVolumeLevelScalar() }.ok()).map(to_percent)
}

/// Sets the output volume (0-100) of the device last read.
pub fn set_output_volume(volume: u8) -> bool {
    target_device().and_then(|d| volume_of(&d)).is_some_and(|v| {
        // SAFETY: a plain setter on a live interface; a null event context is allowed.
        unsafe { v.SetMasterVolumeLevelScalar(to_scalar(volume), std::ptr::null()) }.is_ok()
    })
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

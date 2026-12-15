//! Privacy permissions: Microphone, Accessibility (for synthetic Cmd+V) and
//! Input Monitoring (for the key tap), with System Settings deep links.

use serde::Serialize;

/// State of one permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Granted,
    Denied,
    NotDetermined,
}

/// The three permissions GemVoice needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Permissions {
    pub microphone: Access,
    pub accessibility: Access,
    pub input_monitoring: Access,
}

/// Which System Settings pane to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Microphone,
    Accessibility,
    InputMonitoring,
}

impl Pane {
    pub fn parse(text: &str) -> Option<Pane> {
        match text {
            "microphone" => Some(Pane::Microphone),
            "accessibility" => Some(Pane::Accessibility),
            "input_monitoring" => Some(Pane::InputMonitoring),
            _ => None,
        }
    }

    /// The `x-apple.systempreferences` deep link.
    pub fn url(self) -> &'static str {
        match self {
            Pane::Microphone => "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone",
            Pane::Accessibility => "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
            Pane::InputMonitoring => "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent",
        }
    }
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDCheckAccess(request: u32) -> u32;
    fn IOHIDRequestAccess(request: u32) -> bool;
}

/// `kIOHIDRequestTypeListenEvent`.
const LISTEN_EVENT: u32 = 1;

/// Whether this process may post synthetic key events.
pub fn accessibility_trusted() -> bool {
    // SAFETY: no arguments; reads the TCC state of this process.
    unsafe { AXIsProcessTrusted() }
}

fn microphone() -> Access {
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    // SAFETY: AVMediaTypeAudio is a framework constant that is always set.
    let Some(media) = (unsafe { AVMediaTypeAudio }) else {
        return Access::NotDetermined;
    };
    // SAFETY: class method without side effects.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) };
    match status {
        AVAuthorizationStatus::Authorized => Access::Granted,
        AVAuthorizationStatus::NotDetermined => Access::NotDetermined,
        _ => Access::Denied,
    }
}

fn input_monitoring() -> Access {
    // SAFETY: plain query of the TCC state.
    match unsafe { IOHIDCheckAccess(LISTEN_EVENT) } {
        0 => Access::Granted,
        1 => Access::Denied,
        _ => Access::NotDetermined,
    }
}

/// Current state of all three permissions.
pub fn check() -> Permissions {
    Permissions {
        microphone: microphone(),
        accessibility: if accessibility_trusted() && post_allowed() { Access::Granted } else { Access::Denied },
        input_monitoring: input_monitoring(),
    }
}

/// Asks for Input Monitoring (shows the system prompt the first time).
pub fn request_input_monitoring() -> bool {
    // SAFETY: plain TCC request.
    unsafe { IOHIDRequestAccess(LISTEN_EVENT) }
}

/// Asks for microphone access; the answer arrives later through [`check`].
pub fn request_microphone() {
    use objc2_av_foundation::{AVCaptureDevice, AVMediaTypeAudio};
    // SAFETY: framework constant.
    let Some(media) = (unsafe { AVMediaTypeAudio }) else {
        return;
    };
    let handler = block2::RcBlock::new(|_granted: objc2::runtime::Bool| {});
    // SAFETY: the handler is retained by AVFoundation until it runs.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &handler) };
}

/// Opens a System Settings pane.
pub fn open(pane: Pane) -> std::io::Result<()> {
    std::process::Command::new("/usr/bin/open").arg(pane.url()).spawn().map(|_| ())
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
}

// This crate does not enable objc2-foundation's NSProcessInfo feature.
// Mirror NSOperatingSystemVersion's three NSInteger fields for msg_send.
#[repr(C)]
#[derive(Clone, Copy)]
struct Version {
    major: isize,
    minor: isize,
    patch: isize,
}

// SAFETY: NSOperatingSystemVersion is an anonymous three-NSInteger struct.
unsafe impl objc2::Encode for Version {
    const ENCODING: objc2::Encoding = objc2::Encoding::Struct("?", &[isize::ENCODING; 3]);
}

fn split_accessibility(major: isize, minor: isize) -> bool {
    (major, minor) >= (27, 3)
}

fn split() -> bool {
    // SAFETY: processInfo is a singleton and operatingSystemVersion returns
    // NSOperatingSystemVersion by value.
    let version: Version = unsafe {
        let info: &objc2::runtime::AnyObject = objc2::msg_send![objc2::class!(NSProcessInfo), processInfo];
        objc2::msg_send![info, operatingSystemVersion]
    };
    split_accessibility(version.major, version.minor)
}

pub(super) fn automatic_allowed(trusted: bool) -> bool {
    !split() || (trusted && post_allowed())
}

fn post_allowed() -> bool {
    // SAFETY: preflight never prompts. Older systems use AX trust alone.
    !split() || unsafe { CGPreflightPostEventAccess() }
}

pub(crate) fn request_post_access() {
    if !post_allowed() {
        // SAFETY: only reached by an explicit Accessibility button press.
        unsafe { CGRequestPostEventAccess() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_is_only_a_gate_after_the_split() {
        for version in [(15, 6), (26, 9), (27, 0), (27, 2)] {
            assert!(!split_accessibility(version.0, version.1));
        }
        assert!(split_accessibility(27, 3));
        assert!(split_accessibility(28, 0));
        let _ = split();
    }
}

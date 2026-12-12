//! Helpers shared by the Windows integrations.

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

/// COM, initialised on the current thread for the guard's life.
pub(super) struct Com {
    initialised: bool,
}

impl Com {
    /// Joins the multithreaded apartment. A thread that already chose a
    /// single-threaded apartment keeps it; COM works there as well.
    pub(super) fn init() -> Com {
        // SAFETY: balanced by CoUninitialize in Drop when it succeeded.
        let initialised = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Com { initialised }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.initialised {
            // SAFETY: pairs the successful CoInitializeEx of `init`.
            unsafe { CoUninitialize() };
        }
    }
}

/// Opens a URL, a settings page (`ms-settings:`) or a folder with its
/// default handler.
pub(super) fn shell_open(target: &str) -> std::io::Result<()> {
    let target = HSTRING::from(target);
    // SAFETY: both strings outlive the call; no window owns the request.
    let result = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
    // ShellExecuteW reports success with a value above 32.
    if result.0 as usize > 32 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

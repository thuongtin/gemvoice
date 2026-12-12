//! Diagnostics for an app that ends without a word (seen twice on 0.2.1 and
//! M8b: no crash report, no quit request, no `app.stop`). They tell the
//! possible ends apart in the debug log, with counts and codes only:
//!
//! - `app.alive` every 10 minutes: uptime and the process's handle, USER
//!   and GDI object counts and private memory, so a leak or the time of
//!   death shows;
//! - `app.exit` from a TLS callback, which Windows runs for every
//!   `ExitProcess` (nsh ends the app that way, past the C runtime's
//!   `atexit`, as a test showed) but never for `TerminateProcess`: missing
//!   after a death means the process was ended from outside;
//! - `app.crash` from the unhandled exception filter: the exception code
//!   and its offset in the program (Windows Error Reporting still runs);
//! - `app.session`: session changes (lock, disconnect, logoff), shutdown
//!   queries and suspend or resume, through a hidden top-level window of its
//!   own (message-only windows hear no broadcasts).

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::json;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows_sys::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources, GetProcessHandleCount,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, RegisterClassW, WM_ENDSESSION,
    WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

use crate::debug_log;

/// How often `app.alive` is written.
const ALIVE_EVERY: Duration = Duration::from_secs(600);

static STARTED: OnceLock<Instant> = OnceLock::new();

fn uptime_s() -> u64 {
    STARTED.get().map_or(0, |t| t.elapsed().as_secs())
}

/// The process's resource counts, for `app.alive`.
pub fn resources() -> serde_json::Value {
    // SAFETY: queries about this process through its pseudo handle; the
    // counters structure is sized for the call.
    unsafe {
        let process = GetCurrentProcess();
        let mut handles = 0u32;
        GetProcessHandleCount(process, &mut handles);
        let mut memory: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        memory.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let private = (K32GetProcessMemoryInfo(process, (&raw mut memory).cast(), memory.cb) != 0)
            .then_some(memory.PrivateUsage / (1024 * 1024));
        json!({
            "uptime_s": uptime_s(),
            "handles": handles,
            "user_objects": GetGuiResources(process, GR_USEROBJECTS),
            "gdi_objects": GetGuiResources(process, GR_GDIOBJECTS),
            "private_mb": private,
        })
    }
}

/// What a session-change code means (`WTS_SESSION_*`), for the log.
pub fn session_change(code: usize) -> &'static str {
    match code {
        1 => "console_connect",
        2 => "console_disconnect",
        3 => "remote_connect",
        4 => "remote_disconnect",
        5 => "logon",
        6 => "logoff",
        7 => "lock",
        8 => "unlock",
        9 => "remote_control",
        10 => "create",
        11 => "terminate",
        _ => "other",
    }
}

/// What a power broadcast means (`PBT_*`), for the log.
pub fn power_event(code: usize) -> &'static str {
    match code {
        4 => "suspend",
        7 => "resume_suspend",
        18 => "resume_automatic",
        10 => "power_status_change",
        _ => "other",
    }
}

/// `DLL_PROCESS_DETACH`: the process is ending through `ExitProcess`.
const PROCESS_DETACH: u32 = 0;

/// Called by the loader for this program's TLS directory: on every thread
/// end and, with [`PROCESS_DETACH`], when the process exits. Other threads
/// are gone by then and may have left the log locked, so it never waits.
unsafe extern "system" fn on_tls(_module: *mut std::ffi::c_void, reason: u32, _reserved: *mut std::ffi::c_void) {
    if reason == PROCESS_DETACH && STARTED.get().is_some() {
        debug_log::try_event("app.exit", json!({ "uptime_s": uptime_s() }));
    }
}

/// Listed among the program's TLS callbacks (`.CRT$XL*`, which the linker
/// gathers between `XLA` and `XLZ`, as Rust's own thread-local cleanup).
#[used]
#[unsafe(link_section = ".CRT$XLB")]
static TLS_CALLBACK: unsafe extern "system" fn(*mut std::ffi::c_void, u32, *mut std::ffi::c_void) = on_tls;

unsafe extern "system" fn on_crash(info: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes valid exception pointers to the filter.
    let (code, address) = unsafe {
        let record = info.as_ref().and_then(|i| i.ExceptionRecord.as_ref());
        (record.map(|r| r.ExceptionCode as u32), record.map(|r| r.ExceptionAddress as usize))
    };
    // SAFETY: a null name is this program's module.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    let offset = address.and_then(|a| a.checked_sub(base));
    debug_log::try_event(
        "app.crash",
        json!({
            "code": code.map(|c| format!("{c:#010x}")),
            "offset": offset.map(|o| format!("{o:#x}")),
            "uptime_s": uptime_s(),
        }),
    );
    // EXCEPTION_CONTINUE_SEARCH: Windows Error Reporting still runs.
    0
}

unsafe extern "system" fn session_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_WTSSESSION_CHANGE => {
            debug_log::event("app.session", json!({ "change": session_change(wparam), "uptime_s": uptime_s() }));
        }
        WM_QUERYENDSESSION => {
            debug_log::event("app.session", json!({ "change": "query_end_session", "flags": lparam }));
            return 1;
        }
        WM_ENDSESSION => {
            debug_log::event("app.session", json!({ "change": "end_session", "ending": wparam != 0, "flags": lparam }));
            return 0;
        }
        WM_POWERBROADCAST => {
            debug_log::event("app.session", json!({ "change": power_event(wparam) }));
        }
        _ => {}
    }
    // SAFETY: default handling of our own window's messages.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// A hidden top-level window that hears session and power broadcasts.
fn watch_session() {
    let _ = std::thread::Builder::new().name("gemvoice-session".into()).spawn(|| {
        let class: Vec<u16> = "GemVoiceSessionWatch\0".encode_utf16().collect();
        // SAFETY: a window class and a never-shown window of this thread,
        // pumped below for the life of the process.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let mut window_class: WNDCLASSW = std::mem::zeroed();
            window_class.hInstance = instance;
            window_class.lpfnWndProc = Some(session_proc);
            window_class.lpszClassName = class.as_ptr();
            RegisterClassW(&window_class);
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                std::ptr::null(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            if window.is_null() {
                debug_log::event("app.session_watch", json!({ "ok": false }));
                return;
            }
            let registered = WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) != 0;
            debug_log::event("app.session_watch", json!({ "ok": true, "wts": registered }));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
        }
    });
}

/// Starts the diagnostics once per process (the engine's start).
pub fn start() {
    if STARTED.set(Instant::now()).is_err() {
        return;
    }
    // SAFETY: registers a plain function of this program.
    unsafe { SetUnhandledExceptionFilter(Some(on_crash)) };
    watch_session();
    let _ = std::thread::Builder::new().name("gemvoice-alive".into()).spawn(|| {
        loop {
            std::thread::sleep(ALIVE_EVERY);
            debug_log::event("app.alive", resources());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_and_power_codes_have_names() {
        assert_eq!(session_change(4), "remote_disconnect");
        assert_eq!(session_change(6), "logoff");
        assert_eq!(session_change(99), "other");
        assert_eq!(power_event(4), "suspend");
        assert_eq!(power_event(18), "resume_automatic");
    }

    #[test]
    fn resources_read_this_process() {
        let r = resources();
        assert!(r["handles"].as_u64().is_some_and(|h| h > 0));
        assert!(r["private_mb"].as_u64().is_some());
    }
}

//! One GemVoice per user and Windows session. The first process of the app
//! creates a named mutex in the session's `Local\` namespace, named with the
//! user's SID, and keeps it for its life: Windows closes it when the process
//! ends, so a crashed or killed instance never blocks the next one. A later
//! process finds the mutex and exits before it starts an engine, a key hook,
//! a tray icon or a log. Opened by the user, it first asks the running
//! instance to show its window: a message to a message-only window of that
//! instance (found by a class name that carries the same SID), after
//! `AllowSetForegroundWindow` for that process, the one right Windows lets a
//! process the user just started pass on. Started by the `Run` entry
//! (`--login`) it exits without a word. Other sessions have their own
//! `Local\` namespace and desktop, so they never meet.
//!
//! The same window hears a request to quit, sent by the installer before it
//! replaces the program files: the instance stops the engine (microphone
//! closed, ducked volume back, log written) and exits, so an update never
//! has to kill it.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND,
};
use windows_sys::Win32::Security::{
    GetSidIdentifierAuthority, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::K32EnumProcesses;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowExW, GetMessageW,
    GetWindowThreadProcessId, HWND_MESSAGE, MSG, RegisterClassW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_APP,
    WNDCLASSW,
};

/// The name every object of the app starts with (the app id).
pub const APP: &str = "com.thuongtin.gemvoice";

/// The message that asks the running instance to show its window.
const SHOW: u32 = WM_APP + 0x47;

/// What the running instance answers to [`SHOW`] ("GVSH").
const SHOWN: isize = 0x4756_5348;

/// The message that asks the running instance to quit. The installer sends
/// the same number (`scripts/windows/quit-running.ps1`).
pub const QUIT: u32 = WM_APP + 0x51;

/// What the running instance answers to [`QUIT`] ("GVQT").
pub const QUITTING: isize = 0x4756_5154;

/// How long a later launch looks for the running instance's window, which
/// may still be coming up.
pub const FIND_WAIT: Duration = Duration::from_secs(5);

/// How long the running instance may take to answer.
const ANSWER_WAIT_MS: u32 = 2_000;

/// The names of one user's instance objects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Names {
    /// The mutex in the session's namespace.
    pub mutex: String,
    /// The class of the message-only window that hears [`SHOW`].
    pub class: String,
}

impl Names {
    /// The names for `prefix` (the app id, or a test's own) and the user `sid`.
    pub fn new(prefix: &str, sid: &str) -> Names {
        Names { mutex: format!("Local\\{prefix}.instance.{sid}"), class: format!("{prefix}.instance.{sid}") }
    }

    /// The app's names for the user running this process.
    pub fn app() -> Names {
        Names::for_user(APP)
    }

    /// The names for `prefix` and the user running this process.
    pub fn for_user(prefix: &str) -> Names {
        Names::new(prefix, &current_sid().unwrap_or_else(|| "unknown-user".into()))
    }
}

/// What the attempt to create the mutex found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// This process made it: no instance runs.
    Created,
    /// It exists (or exists and refuses this process: one of the user's
    /// instances runs elevated).
    Exists,
    /// It could not be made for another reason.
    Failed,
}

/// What a starting process does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// It is the instance: run the app.
    Run,
    /// Another instance runs and the user opened the app: ask it to show its
    /// window, then exit.
    ShowRunning,
    /// Another instance runs and Windows started this one at login: exit
    /// without a word.
    Quit,
}

/// The decision of a starting process. A mutex that cannot be made for an
/// unknown reason runs the app: no lock is better than no app.
pub fn decide(found: Found, login: bool) -> Start {
    match found {
        Found::Created | Found::Failed => Start::Run,
        Found::Exists if login => Start::Quit,
        Found::Exists => Start::ShowRunning,
    }
}

/// The instance lock of this process: closing it (dropping, or the process
/// ending) lets the next process run.
#[derive(Debug)]
pub struct Lock(HANDLE);

// SAFETY: a kernel handle, usable from any thread.
unsafe impl Send for Lock {}

impl Drop for Lock {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle `claim` opened, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Tries to become the instance of `names`. The lock is held while the
/// returned value lives; on `Exists` nothing is held.
pub fn claim(names: &Names) -> (Found, Option<Lock>) {
    let name = wide(&names.mutex);
    // SAFETY: default security, not owned, a valid name; the last error is
    // read right after the call.
    let (handle, error) = unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        (handle, GetLastError())
    };
    match (handle.is_null(), error) {
        (false, ERROR_ALREADY_EXISTS) => {
            drop(Lock(handle));
            (Found::Exists, None)
        }
        (false, _) => (Found::Created, Some(Lock(handle))),
        (true, ERROR_ACCESS_DENIED) => (Found::Exists, None),
        (true, _) => (Found::Failed, None),
    }
}

/// The text form (`S-1-5-21-...`) of a SID's parts.
pub fn sid_text(authority: [u8; 6], subs: &[u32]) -> String {
    let value = authority.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
    let mut text = format!("S-1-{value}");
    for sub in subs {
        text.push_str(&format!("-{sub}"));
    }
    text
}

/// The start of a process of the app with `names`: claims the instance, and
/// either keeps the lock for the life of the process and hears later
/// launches (`Run`: go on) or asks the running instance to show its window
/// (`ShowRunning`) or does nothing (`Quit`, a login start); for those two the
/// caller exits at once, having started nothing.
pub fn enter(
    names: &Names,
    login: bool,
    on_show: impl Fn() + Send + Sync + 'static,
    on_quit: impl Fn() + Send + Sync + 'static,
) -> Start {
    let (found, lock) = claim(names);
    let start = decide(found, login);
    match start {
        Start::Run => {
            // Held for the life of the process; Windows closes it at exit.
            std::mem::forget(lock);
            listen(names, on_show, on_quit);
        }
        Start::ShowRunning => {
            show_running(names, FIND_WAIT);
        }
        Start::Quit => {}
    }
    start
}

/// The SID of the user this process runs as.
fn current_sid() -> Option<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is a valid out pointer; it is closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    // u64 cells: TOKEN_USER holds a pointer and needs its alignment.
    let mut buffer = [0u64; 32];
    let mut needed = 0u32;
    // SAFETY: the buffer and its size match; `needed` is a valid out pointer.
    let ok = unsafe {
        GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), size_of_val(&buffer) as u32, &mut needed)
    } != 0;
    let sid = ok.then(|| {
        // SAFETY: on success the buffer starts with a TOKEN_USER whose SID
        // points into the same buffer.
        unsafe {
            let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
            let sid = user.User.Sid;
            let authority = (*GetSidIdentifierAuthority(sid)).Value;
            let count = *GetSidSubAuthorityCount(sid);
            let subs: Vec<u32> = (0..u32::from(count)).map(|n| *GetSidSubAuthority(sid, n)).collect();
            sid_text(authority, &subs)
        }
    });
    // SAFETY: opened above.
    unsafe { CloseHandle(token) };
    sid
}

/// What the running instance does when a later launch asks it to show,
/// and when the installer asks it to quit.
static HANDLERS: OnceLock<(Handler, Handler)> = OnceLock::new();

/// A callback of the listener window.
type Handler = Box<dyn Fn() + Send + Sync>;

unsafe extern "system" fn listener_proc(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    if msg == SHOW {
        if let Some((show, _)) = HANDLERS.get() {
            show();
        }
        return SHOWN;
    }
    if msg == QUIT {
        crate::debug_log::event("app.quit_request", serde_json::Value::Null);
        // The answer goes back first; quitting runs on the app's own threads.
        if let Some((_, quit)) = HANDLERS.get() {
            quit();
        }
        return QUITTING;
    }
    // SAFETY: default handling of our own window's other messages.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Hears later launches of the instance of `names` and quit requests: a
/// message-only window on a thread of its own calls `on_show` or `on_quit`
/// for each. Once per process; whether the window is up.
pub fn listen(
    names: &Names,
    on_show: impl Fn() + Send + Sync + 'static,
    on_quit: impl Fn() + Send + Sync + 'static,
) -> bool {
    if HANDLERS.set((Box::new(on_show), Box::new(on_quit))).is_err() {
        return false;
    }
    let class = wide(&names.class);
    let (up, ready) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("gemvoice-instance".into()).spawn(move || {
        // SAFETY: a window class and a message-only window of this thread,
        // and the standard message loop that serves it.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let mut window_class: WNDCLASSW = std::mem::zeroed();
            window_class.hInstance = instance;
            window_class.lpfnWndProc = Some(listener_proc);
            window_class.lpszClassName = class.as_ptr();
            RegisterClassW(&window_class);
            let window = CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            let _ = up.send(!window.is_null());
            if window.is_null() {
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
        }
    });
    spawned.is_ok() && ready.recv().unwrap_or(false)
}

/// The running instance's window, if it is up.
fn find(class: &[u16]) -> Option<HWND> {
    // SAFETY: searches message-only windows by class; no pointers kept.
    let window = unsafe { FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), class.as_ptr(), std::ptr::null()) };
    (!window.is_null()).then_some(window)
}

/// Asks the running instance of `names` to show its window, looking for it
/// for up to `wait`. Whether it answered.
pub fn show_running(names: &Names, wait: Duration) -> bool {
    let class = wide(&names.class);
    let deadline = Instant::now() + wait;
    loop {
        if let Some(window) = find(&class) {
            let mut pid = 0u32;
            let mut answer = 0usize;
            // SAFETY: plain calls on a window handle; `pid` and `answer` are
            // valid out pointers for the synchronous send.
            unsafe {
                GetWindowThreadProcessId(window, &mut pid);
                // The user just started this process, which may hand its
                // right to come forward to the instance that shows.
                AllowSetForegroundWindow(pid);
                SendMessageTimeoutW(window, SHOW, 0, 0, SMTO_ABORTIFHUNG, ANSWER_WAIT_MS, &mut answer);
            }
            return answer as isize == SHOWN;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The last resort of a quit request: after `after`, `stop` runs (the
/// engine's shutdown) and the process ends, unless it ended before.
pub fn quit_later(after: Duration, stop: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("gemvoice-quit".into()).spawn(move || {
        std::thread::sleep(after);
        crate::debug_log::event("app.quit_fallback", serde_json::json!({ "after_ms": after.as_millis() }));
        stop();
        std::process::exit(0);
    });
}

/// Asks the running instance of `names` to quit (what the installer does,
/// for tests and the harness). Whether it agreed.
pub fn quit_running(names: &Names) -> bool {
    let class = wide(&names.class);
    let Some(window) = find(&class) else { return false };
    let mut answer = 0usize;
    // SAFETY: a synchronous send to a window handle; `answer` is a valid out pointer.
    unsafe { SendMessageTimeoutW(window, QUIT, 0, 0, SMTO_ABORTIFHUNG, ANSWER_WAIT_MS, &mut answer) };
    answer as isize == QUITTING
}

/// What asking the copy of the app that runs from one program file to quit came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyQuit {
    /// No instance of the app runs.
    NotRunning,
    /// The instance runs from another program file (another copy): not asked.
    Elsewhere,
    /// It was asked and ended.
    Quit,
    /// It was asked (or could not be checked, or runs where it cannot be
    /// asked, such as another session) and still runs.
    StillRunning,
}

/// Whether two program paths name the same file (Windows paths ignore case).
pub fn same_program(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The program file of process `pid`, when it can be read.
fn program_of(pid: u32) -> Option<(HANDLE, String)> {
    // SAFETY: a limited query handle, closed by the caller; the buffer
    // length is passed in and out in characters.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        if QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut len) == 0 {
            CloseHandle(process);
            return None;
        }
        Some((process, String::from_utf16_lossy(&buffer[..len as usize])))
    }
}

/// The other processes (any session, this one excluded) that run `exe`.
fn copies_of(exe: &str) -> Vec<u32> {
    let mut pids = vec![0u32; 4096];
    let mut bytes = 0u32;
    // SAFETY: the buffer length is passed in bytes; `bytes` is a valid out pointer.
    let listed = unsafe { K32EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut bytes) };
    if listed == 0 {
        return Vec::new();
    }
    pids.truncate(bytes as usize / 4);
    let own = std::process::id();
    pids.into_iter()
        .filter(|&pid| pid != own && pid != 0)
        .filter(|&pid| {
            program_of(pid).is_some_and(|(process, program)| {
                // SAFETY: opened in `program_of`.
                unsafe { CloseHandle(process) };
                same_program(&program, exe)
            })
        })
        .collect()
}

/// Asks the instance of `names` to quit, as the installer does, but only
/// when it runs from `exe` (another copy is left alone), and waits up to
/// `wait` until no process runs `exe` any more. A copy in another session
/// has no window this session can reach: it is not asked, and while it runs
/// the result is [`CopyQuit::StillRunning`]. Never kills anything.
pub fn quit_copy(names: &Names, exe: &std::path::Path, wait: Duration) -> CopyQuit {
    let deadline = Instant::now() + wait;
    let exe = exe.to_string_lossy();
    let mut found = CopyQuit::NotRunning;
    if let Some(window) = find(&wide(&names.class)) {
        let mut pid = 0u32;
        // SAFETY: a window handle and a valid out pointer.
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
        let Some((process, program)) = program_of(pid) else { return CopyQuit::StillRunning };
        // SAFETY: opened in `program_of`.
        unsafe { CloseHandle(process) };
        found = if same_program(&program, &exe) {
            let mut answer = 0usize;
            // SAFETY: a synchronous send to a window handle; `answer` is a valid out pointer.
            unsafe { SendMessageTimeoutW(window, QUIT, 0, 0, SMTO_ABORTIFHUNG, ANSWER_WAIT_MS, &mut answer) };
            CopyQuit::Quit
        } else {
            CopyQuit::Elsewhere
        };
    }
    loop {
        if copies_of(&exe).is_empty() {
            return found;
        }
        if found != CopyQuit::Quit || Instant::now() >= deadline {
            return CopyQuit::StillRunning;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn only_the_first_runs_and_a_login_start_stays_quiet() {
        assert_eq!(decide(Found::Created, false), Start::Run);
        assert_eq!(decide(Found::Created, true), Start::Run);
        assert_eq!(decide(Found::Exists, false), Start::ShowRunning);
        assert_eq!(decide(Found::Exists, true), Start::Quit);
        assert_eq!(decide(Found::Failed, false), Start::Run, "no lock is better than no app");
    }

    #[test]
    fn the_names_are_per_user_in_the_session_namespace() {
        let names = Names::new(APP, "S-1-5-21-1-2-3-1001");
        assert_eq!(names.mutex, r"Local\com.thuongtin.gemvoice.instance.S-1-5-21-1-2-3-1001");
        assert_eq!(names.class, "com.thuongtin.gemvoice.instance.S-1-5-21-1-2-3-1001");
        assert_ne!(Names::new(APP, "S-1-5-21-1-2-3-1002"), names);
        assert_eq!(sid_text([0, 0, 0, 0, 0, 5], &[21, 1, 2, 3, 1001]), "S-1-5-21-1-2-3-1001");
        assert_eq!(sid_text([0, 0, 0, 0, 0, 5], &[18]), "S-1-5-18");
        let app = Names::app();
        assert!(app.mutex.starts_with(r"Local\com.thuongtin.gemvoice.instance.S-1-"), "{}", app.mutex);
    }

    /// A test's own names, so the app's lock (a running GemVoice) is never touched.
    fn test_names(tag: &str) -> Names {
        Names::new(&format!("com.thuongtin.gemvoice.test.{tag}.{}", std::process::id()), "S-1-0-0")
    }

    #[test]
    fn the_lock_is_held_while_it_lives_and_free_after() {
        let names = test_names("lock");
        let (found, lock) = claim(&names);
        assert_eq!(found, Found::Created);
        assert_eq!(claim(&names).0, Found::Exists);
        assert_eq!(claim(&names).0, Found::Exists, "a refused claim holds nothing");
        drop(lock);
        let (found, _lock) = claim(&names);
        assert_eq!(found, Found::Created, "a closed (or dead) instance frees the name");
    }

    #[test]
    fn of_many_claims_at_once_exactly_one_wins() {
        let names = test_names("race");
        let start = Arc::new(std::sync::Barrier::new(16));
        let threads: Vec<_> = (0..16)
            .map(|_| {
                let (names, start) = (names.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    let (found, lock) = claim(&names);
                    // Keep the lock until every claim has run.
                    std::thread::sleep(Duration::from_millis(200));
                    drop(lock);
                    found
                })
            })
            .collect();
        let found: Vec<Found> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(found.iter().filter(|f| **f == Found::Created).count(), 1, "{found:?}");
        assert_eq!(found.iter().filter(|f| **f == Found::Exists).count(), 15);
    }

    #[test]
    fn a_later_launch_reaches_the_running_instance() {
        let names = test_names("show");
        assert!(!show_running(&names, Duration::from_millis(120)), "nobody listens yet");
        let shown = Arc::new(AtomicUsize::new(0));
        let quits = Arc::new(AtomicUsize::new(0));
        let (counter, quit_counter) = (shown.clone(), quits.clone());
        assert!(!quit_running(&names), "nobody listens yet");
        assert!(listen(
            &names,
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
            },
            move || {
                quit_counter.fetch_add(1, Ordering::SeqCst);
            }
        ));
        assert!(show_running(&names, FIND_WAIT));
        assert!(show_running(&names, FIND_WAIT));
        assert_eq!(shown.load(Ordering::SeqCst), 2);
        assert!(quit_running(&names), "the quit request is answered");
        assert_eq!(quits.load(Ordering::SeqCst), 1);
        assert!(!listen(&names, || {}, || {}), "one listener per process");
    }

    #[test]
    fn a_copy_is_asked_only_when_it_runs_from_the_same_program() {
        let exe = r"C:\Users\A\AppData\Local\Programs\GemVoice\GemVoice.exe";
        assert!(same_program(exe, &exe.to_ascii_uppercase()), "paths compare without case");
        assert!(!same_program(exe, r"C:\Users\A\Downloads\GemVoice\GemVoice.exe"), "a portable copy");
        let names = test_names("copy");
        let this = std::env::current_exe().unwrap();
        assert_eq!(quit_copy(&names, &this, Duration::from_millis(50)), CopyQuit::NotRunning);
    }
}

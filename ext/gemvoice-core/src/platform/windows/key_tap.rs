//! Global keyboard listening on Windows with low-level hooks
//! (`WH_KEYBOARD_LL`, plus `WH_MOUSE_LL` for modified clicks and drags), the
//! counterpart of the macOS `CGEventTap`s.
//!
//! The hooks are listen-only: they always call `CallNextHookEx` and never
//! swallow or change an event. Their callbacks run on the hook thread, do
//! no I/O and no logging, and pass every event through [`HookState`], which
//! keeps the identity of Escape, the modifiers and the configured shortcut
//! key only (see [`set_filter`]); any other key reaches the engine as the
//! anonymous `OTHER_KEY`. Events GemVoice injected itself (marked in
//! `dwExtraInfo`) are skipped. No Windows permission is needed.
//!
//! A modifier-only shortcut with Alt or Windows would open the focused
//! app's menu or Start on release, so when one is completed the thread
//! injects the unassigned key `0xE8` (marked as ours) between press and
//! release, as AutoHotkey does. Windows removes a hook whose callback
//! exceeds `LowLevelHooksTimeout` without telling it, and some apps (raw
//! input, games, other hook owners) make it stop calling ours, so both
//! hooks are reinstalled when the foreground window changes, again 1.5 s
//! later, and every 5 s (a watchdog), as Hex does; reinstalling costs
//! nothing while they work. A foreground window of an elevated process is
//! skipped: UIPI keeps its input from a non-elevated hook anyway.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::json;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, EVENT_SYSTEM_FOREGROUND, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, KillTimer, MSG, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_TIMER, WM_XBUTTONDOWN,
    WM_XBUTTONUP,
};

use super::SYNTHETIC_EVENT_MARK;
use super::keys::{Filter, HookState, MOUSE_BUTTONS, RawKey, RawMouse, needs_mask, sides_from, virtual_key};
use crate::debug_log;
use crate::hotkey::{Hotkey, KeyInput, Modifiers};

/// Receives every (filtered) keyboard event.
pub type KeySink = Arc<dyn Fn(KeyInput) + Send + Sync>;

/// Called whenever the hook becomes active or inactive.
pub type ChangeSink = Arc<dyn Fn() + Send + Sync>;

/// Called with the modifiers held when the hook (re)starts.
pub type GapSink = Arc<dyn Fn(Modifiers) + Send + Sync>;

/// Posted by the keyboard callback so the mask key is injected after it returns.
const WM_SEND_MASK: u32 = WM_APP + 0x48;

/// Posted by the foreground event hook; `lParam` is the new foreground window.
const WM_FOREGROUND: u32 = WM_APP + 0x49;

/// The second reinstall after a foreground change.
const SETTLE: Duration = Duration::from_millis(1500);

/// Why the hooks were reinstalled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Rearm {
    Foreground,
    Settle,
    Watchdog,
}

/// Counts reinstalls so the log gets a line per hundred, not per window switch.
#[derive(Debug, Default)]
struct RearmLog {
    count: u64,
    skipped_elevated: u64,
    failed: u64,
}

impl RearmLog {
    /// Records one reinstall; whether a summary line is due.
    fn record(&mut self, installed: bool) -> bool {
        self.count += 1;
        if !installed {
            self.failed += 1;
        }
        !installed || self.count.is_multiple_of(100)
    }

    /// Records a skip for an elevated foreground; whether it is the first (logged).
    fn skip(&mut self) -> bool {
        self.skipped_elevated += 1;
        self.skipped_elevated == 1
    }
}

/// A simulated key event posted to the hook thread (`test-hooks` only):
/// `wParam` is the virtual key, `lParam` 1 for down.
#[cfg(feature = "test-hooks")]
const WM_SIMULATED_KEY: u32 = WM_APP + 0x47;

/// Whether the test seam fed any key. Such a key has no physical state for
/// a reinstall's reconcile to read, so the watchdog must not cancel it.
#[cfg(feature = "test-hooks")]
static SIMULATED_KEYS: AtomicBool = AtomicBool::new(false);

/// The unassigned virtual key injected to mask a bare Alt or Windows release.
const MASK_KEY: u16 = 0xE8;

/// How often the hooks are reinstalled in case Windows dropped them.
const WATCHDOG: Duration = Duration::from_secs(5);

/// No shortcut key (a modifier-only shortcut).
const NO_KEY: u32 = u32::MAX;

/// The shortcut the filter lets through, shared with the hook thread.
static SHORTCUT_KEY: AtomicU32 = AtomicU32::new(NO_KEY);
/// The modifier bits of a modifier-only shortcut (for the mask key), or 0.
static MASK_MODIFIERS: AtomicU32 = AtomicU32::new(0);
static CAPTURING: AtomicBool = AtomicBool::new(false);

fn bits(m: Modifiers) -> u32 {
    u32::from(m.command) | u32::from(m.option) << 1 | u32::from(m.control) << 2 | u32::from(m.shift) << 3
}

fn from_bits(b: u32) -> Modifiers {
    Modifiers { command: b & 1 != 0, option: b & 2 != 0, control: b & 4 != 0, shift: b & 8 != 0 }
}

/// Tells the hook which key may keep its identity (the shortcut's) and
/// whether the user is recording a new shortcut.
pub fn set_filter(hotkey: Hotkey, capturing: bool) {
    SHORTCUT_KEY.store(hotkey.key_code.map_or(NO_KEY, u32::from), Ordering::Relaxed);
    let mask = if hotkey.key_code.is_none() { bits(hotkey.modifiers) } else { 0 };
    MASK_MODIFIERS.store(mask, Ordering::Relaxed);
    CAPTURING.store(capturing, Ordering::Relaxed);
}

fn filter() -> Filter {
    let key = SHORTCUT_KEY.load(Ordering::Relaxed);
    Filter {
        shortcut_key: u16::try_from(key).ok().filter(|_| key != NO_KEY),
        capturing: CAPTURING.load(Ordering::Relaxed),
    }
}

/// Delay before the next attempt to install a hook that failed.
fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs((2u64 << failures.min(3)).min(10))
}

/// The modifiers held right now, as the async key state reports them.
fn key_down(vk: u32) -> bool {
    // SAFETY: GetAsyncKeyState only reads the key state.
    (unsafe { GetAsyncKeyState(vk as i32) }) < 0
}

fn current_state() -> HookState {
    HookState::with_sides(sides_from(key_down))
}

/// After a reinstall: takes the physical key state where the hook may have
/// missed edges while Windows had removed it; the modifiers when it differed.
fn reconcile() -> Option<Modifiers> {
    #[cfg(feature = "test-hooks")]
    if SIMULATED_KEYS.load(Ordering::Relaxed) {
        return None;
    }
    CONTEXT.with(|c| {
        let mut context = c.borrow_mut();
        let state = &mut context.as_mut()?.state;
        let changed = state.reconcile(sides_from(key_down), MOUSE_BUTTONS.into_iter().any(key_down), |code| {
            virtual_key(code).is_some_and(key_down)
        });
        changed.then(|| state.modifiers())
    })
}

struct Control {
    stop: AtomicBool,
    active: AtomicBool,
    /// The hook thread's id, so `request_stop` can post `WM_QUIT`; 0 until known.
    thread_id: AtomicU32,
    /// Reinstalls after a foreground change (and its settle), for the harness.
    foreground_rearms: std::sync::atomic::AtomicU64,
}

impl Control {
    fn set_active(&self, active: bool, changed: &ChangeSink) {
        if self.active.swap(active, Ordering::Relaxed) != active {
            changed();
        }
    }

    fn pause(&self, delay: Duration) {
        let deadline = Instant::now() + delay;
        while !self.stop.load(Ordering::Relaxed) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
            std::thread::park_timeout(left);
        }
    }
}

/// What the hook callbacks need; lives in the hook thread only.
struct HookContext {
    sink: KeySink,
    state: HookState,
    thread_id: u32,
}

thread_local! {
    static CONTEXT: RefCell<Option<HookContext>> = const { RefCell::new(None) };
}

/// mask false for simulated keys, so a test never injects into the desktop.
fn dispatch(key: RawKey, mask: bool) {
    CONTEXT.with(|context| {
        let mut context = context.borrow_mut();
        let Some(context) = context.as_mut() else { return };
        let before = context.state.modifiers();
        let Some(input) = context.state.feed(key, filter()) else { return };
        if let KeyInput::Flags { modifiers } = input {
            let bits = MASK_MODIFIERS.load(Ordering::Relaxed);
            if mask && bits != 0 && before != modifiers && needs_mask(modifiers, from_bits(bits), true) {
                // SAFETY: posting to this thread's own queue.
                unsafe { PostThreadMessageW(context.thread_id, WM_SEND_MASK, 0, 0) };
            }
        }
        (context.sink)(input);
    });
}

fn dispatch_mouse(event: RawMouse) {
    CONTEXT.with(|context| {
        if let Some(context) = context.borrow_mut().as_mut()
            && let Some(input) = context.state.feed_mouse(event)
        {
            (context.sink)(input);
        }
    });
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        // SAFETY: for HC_ACTION, lParam points to a KBDLLHOOKSTRUCT.
        let event = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let message = wparam as u32;
        let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let ours = event.dwExtraInfo == SYNTHETIC_EVENT_MARK as usize;
        // Extended keys carry 0xE0 in front of the scan code (AltGr's fake Control is 0x21D).
        let scan = event.scanCode | if event.flags & 1 != 0 { 0x200 } else { 0 };
        dispatch(RawKey { vk: event.vkCode, scan, down, ours }, true);
    }
    // SAFETY: passing the event on unchanged, as every hook must.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = match wparam as u32 {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => Some(RawMouse::ButtonDown),
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => Some(RawMouse::ButtonUp),
            WM_MOUSEMOVE => Some(RawMouse::Move),
            _ => None,
        };
        if let Some(event) = event {
            dispatch_mouse(event);
        }
    }
    // SAFETY: as in `keyboard_proc`.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

thread_local! {
    /// The hook thread's id, read by the foreground event callback.
    static HOOK_THREAD: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

unsafe extern "system" fn foreground_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    window: windows_sys::Win32::Foundation::HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    let thread = HOOK_THREAD.with(std::cell::Cell::get);
    if thread != 0 {
        // SAFETY: posting to this thread's own queue; the reinstall runs
        // after this callback returns.
        unsafe { PostThreadMessageW(thread, WM_FOREGROUND, 0, window as LPARAM) };
    }
}

/// Listens for foreground changes (out of context: the callback runs on
/// this thread while it pumps messages). Null when it could not be set.
fn watch_foreground() -> HWINEVENTHOOK {
    // SAFETY: an out-of-context hook with a procedure of this module; it is
    // removed by the same thread in `run`.
    unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            std::ptr::null_mut(),
            Some(foreground_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    }
}

/// Injects the mask key, marked as ours so the hook skips it. Whether
/// Windows took it (UIPI refuses it in front of an elevated window; the
/// user's own key-up still goes through, as the hook never holds keys).
fn send_mask() -> bool {
    let input = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: MASK_KEY,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: SYNTHETIC_EVENT_MARK as usize,
            },
        },
    };
    let inputs = [input(0), input(KEYEVENTF_KEYUP)];
    // SAFETY: a valid array of two INPUTs of the stated size.
    unsafe { SendInput(2, inputs.as_ptr(), size_of::<INPUT>() as i32) == 2 }
}

/// A running hook thread; dropping it stops the thread.
pub struct KeyTap {
    control: Arc<Control>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for KeyTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyTap").field("active", &self.is_active()).finish()
    }
}

impl KeyTap {
    /// Starts listening; `sink` runs on the hook thread and must be quick.
    pub fn start(sink: KeySink, changed: ChangeSink, interrupted: GapSink) -> KeyTap {
        let control = Arc::new(Control {
            stop: AtomicBool::new(false),
            active: AtomicBool::new(false),
            thread_id: 0.into(),
            foreground_rearms: 0.into(),
        });
        let thread_control = control.clone();
        let thread = std::thread::Builder::new()
            .name("gemvoice-keyhook".into())
            .spawn(move || run(sink, &changed, &interrupted, &thread_control))
            .ok();
        KeyTap { control, thread }
    }

    /// Whether the keyboard hook is installed.
    pub fn is_active(&self) -> bool {
        self.control.active.load(Ordering::Relaxed)
    }

    /// How many times the hooks were reinstalled because the foreground
    /// window changed (each change and its 1.5 s settle count).
    pub fn foreground_rearms(&self) -> u64 {
        self.control.foreground_rearms.load(Ordering::Relaxed)
    }

    pub(crate) fn request_stop(&self) {
        self.control.stop.store(true, Ordering::Relaxed);
        let id = self.control.thread_id.load(Ordering::Acquire);
        if id != 0 {
            // SAFETY: posting to a thread id; a dead thread just fails.
            unsafe { PostThreadMessageW(id, WM_QUIT, 0, 0) };
        }
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Feeds a key event through the hook thread exactly as the hook
    /// callback would (same filtering, same sink), without the OS: the
    /// harness uses it so no key reaches another app. Returns false while
    /// the hook thread is not running.
    #[cfg(feature = "test-hooks")]
    pub fn simulate(&self, vk: u32, down: bool) -> bool {
        SIMULATED_KEYS.store(true, Ordering::Relaxed);
        let id = self.control.thread_id.load(Ordering::Acquire);
        // SAFETY: as in `request_stop`.
        id != 0 && unsafe { PostThreadMessageW(id, WM_SIMULATED_KEY, vk as WPARAM, LPARAM::from(down)) } != 0
    }
}

impl Drop for KeyTap {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Both hooks of one installation.
struct Hooks {
    keyboard: windows_sys::Win32::UI::WindowsAndMessaging::HHOOK,
    mouse: windows_sys::Win32::UI::WindowsAndMessaging::HHOOK,
}

impl Hooks {
    /// Installs both; `None` when the keyboard hook fails (the mouse hook
    /// is best effort, as on macOS).
    fn install() -> Option<Hooks> {
        // SAFETY: a null module name is this executable; the procedures live
        // in it and this thread pumps messages for them.
        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        // SAFETY: as above.
        let keyboard = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0) };
        if keyboard.is_null() {
            return None;
        }
        // SAFETY: as above.
        let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0) };
        Some(Hooks { keyboard, mouse })
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        // SAFETY: both were installed by this thread; a null hook is skipped.
        unsafe {
            UnhookWindowsHookEx(self.keyboard);
            if !self.mouse.is_null() {
                UnhookWindowsHookEx(self.mouse);
            }
        }
    }
}

fn run(sink: KeySink, changed: &ChangeSink, interrupted: &GapSink, control: &Control) {
    // SAFETY: creates this thread's message queue before its id is shared,
    // so a WM_QUIT posted right away is not lost.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    // SAFETY: no arguments.
    let thread_id = unsafe { GetCurrentThreadId() };
    control.thread_id.store(thread_id, Ordering::Release);
    HOOK_THREAD.with(|t| t.set(thread_id));
    let foreground = watch_foreground();
    let mut log = RearmLog::default();
    let mut masks_refused: u64 = 0;
    let mut failures: u32 = 0;
    while !control.stop.load(Ordering::Relaxed) {
        let Some(mut hooks) = Hooks::install() else {
            if failures == 0 || failures.is_multiple_of(60) {
                debug_log::event("keytap.unavailable", json!({ "failures": failures }));
            }
            control.set_active(false, changed);
            control.pause(retry_delay(failures));
            failures = failures.saturating_add(1);
            continue;
        };
        let state = current_state();
        let modifiers = state.modifiers();
        CONTEXT.with(|c| *c.borrow_mut() = Some(HookContext { sink: sink.clone(), state, thread_id }));
        interrupted(modifiers);
        control.set_active(true, changed);
        debug_log::event(
            "keytap.active",
            json!({
                "after_failures": failures,
                "kind": "wh_keyboard_ll",
                "mouse": !hooks.mouse.is_null(),
                "foreground_watch": !foreground.is_null(),
            }),
        );
        failures = 0;
        // SAFETY: a thread timer (null window); it posts WM_TIMER to this queue.
        let timer = unsafe { SetTimer(std::ptr::null_mut(), 0, WATCHDOG.as_millis() as u32, None) };
        let mut settle: usize = 0;
        let rearm = |hooks: &mut Hooks, reason: Rearm, log: &mut RearmLog| {
            // Reinstalling puts the new hooks first and replaces any that
            // Windows removed or stopped calling; held state stays.
            let fresh = Hooks::install();
            let installed = fresh.is_some();
            if let Some(fresh) = fresh {
                *hooks = fresh;
                // A released key the removed hook never saw would keep a
                // modifier or a Hold dictation down: tell the matcher.
                if let Some(modifiers) = reconcile() {
                    interrupted(modifiers);
                    debug_log::event("keytap.reconciled", json!({ "reason": reason }));
                }
            }
            if installed && reason != Rearm::Watchdog {
                control.foreground_rearms.fetch_add(1, Ordering::Relaxed);
            }
            if log.record(installed) {
                debug_log::event(
                    "keytap.rearm",
                    json!({ "reason": reason, "installed": installed, "count": log.count, "failed": log.failed,
                            "skipped_elevated": log.skipped_elevated }),
                );
            }
        };
        while !control.stop.load(Ordering::Relaxed) {
            // SAFETY: `msg` is a valid out pointer; a null window reads thread messages too.
            let got = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if got <= 0 {
                break;
            }
            match msg.message {
                WM_SEND_MASK => {
                    if !send_mask() {
                        masks_refused += 1;
                        if masks_refused == 1 || masks_refused.is_multiple_of(50) {
                            debug_log::event("keytap.mask_refused", json!({ "count": masks_refused }));
                        }
                    }
                }
                WM_FOREGROUND => {
                    if super::focus::elevated(msg.lParam) {
                        if log.skip() {
                            debug_log::event("keytap.rearm_skipped", json!({ "reason": "elevated_foreground" }));
                        }
                        continue;
                    }
                    rearm(&mut hooks, Rearm::Foreground, &mut log);
                    if settle != 0 {
                        // SAFETY: a timer of this thread.
                        unsafe { KillTimer(std::ptr::null_mut(), settle) };
                    }
                    // SAFETY: a thread timer (null window), as the watchdog.
                    settle = unsafe { SetTimer(std::ptr::null_mut(), 0, SETTLE.as_millis() as u32, None) };
                }
                WM_TIMER if settle != 0 && msg.wParam == settle => {
                    // SAFETY: a timer of this thread; it fires once.
                    unsafe { KillTimer(std::ptr::null_mut(), settle) };
                    settle = 0;
                    rearm(&mut hooks, Rearm::Settle, &mut log);
                }
                WM_TIMER => rearm(&mut hooks, Rearm::Watchdog, &mut log),
                #[cfg(feature = "test-hooks")]
                WM_SIMULATED_KEY => {
                    dispatch(RawKey { vk: msg.wParam as u32, scan: 0, down: msg.lParam != 0, ours: false }, false);
                }
                _ => {}
            }
        }
        // SAFETY: the timers were created above by this thread.
        unsafe {
            KillTimer(std::ptr::null_mut(), timer);
            if settle != 0 {
                KillTimer(std::ptr::null_mut(), settle);
            }
        }
        CONTEXT.with(|c| *c.borrow_mut() = None);
        drop(hooks);
        control.set_active(false, changed);
    }
    if !foreground.is_null() {
        // SAFETY: set by this thread above.
        unsafe { UnhookWinEvent(foreground) };
    }
    // Thread ids are reused system-wide once a thread ends: a later
    // `request_stop` (Drop after an explicit stop) must not post WM_QUIT to
    // whatever thread, in any process, gets this id next.
    control.thread_id.store(0, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_back_off_to_a_cap() {
        let delays: Vec<u64> = (0..6).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(delays, [2, 4, 8, 10, 10, 10]);
    }

    #[test]
    fn rearms_log_on_failure_and_every_hundredth_and_skips_once() {
        let mut log = RearmLog::default();
        let due: Vec<u64> = (1..=250u64).filter(|_| log.record(true)).collect();
        assert_eq!(due, [100, 200]);
        assert!(log.record(false), "a failed reinstall is always logged");
        assert!(log.skip());
        assert!(!log.skip(), "an elevated foreground is logged once");
        assert_eq!((log.failed, log.skipped_elevated), (1, 2));
    }

    #[test]
    fn modifier_bits_round_trip() {
        for b in 0..16 {
            assert_eq!(bits(from_bits(b)), b);
        }
    }

    /// Installs real hooks (no key is sent, and the sink keeps nothing),
    /// then stops them: the thread must come up, report active, and end
    /// promptly on request.
    #[test]
    fn the_hook_installs_and_stops() {
        let tap = KeyTap::start(Arc::new(|_| {}), Arc::new(|| {}), Arc::new(|_| {}));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !tap.is_active() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(tap.is_active());
        tap.request_stop();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !tap.stopped() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(tap.stopped());
        assert_eq!(tap.control.thread_id.load(Ordering::Acquire), 0, "no id of an ended thread is kept");
    }
}

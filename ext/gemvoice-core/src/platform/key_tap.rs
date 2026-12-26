//! Global keyboard listening with a listen-only `CGEventTap`.
//!
//! nsh's GlobalShortcut only reports presses, so Hold mode and bare F18
//! (Stream Deck Neo) need key-up events from a tap. The tap is listen-only:
//! it never drops or changes events. It needs Input Monitoring; until that
//! is granted, creation is retried with a growing delay (2 s up to 10 s).
//! The thread sleeps in the run loop and wakes only for a key event, a
//! disable notification, or a slow watchdog (`CGEventTapIsEnabled`, which
//! also catches a tap that sleep/wake left disabled without a callback). A
//! disabled tap is re-enabled at once, and recreated when that does not stick. GemVoice's own Cmd+V (marked with
//! `SYNTHETIC_EVENT_MARK`) is skipped, so a paste cannot spoil the shortcut.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use core_foundation::base::TCFType;
use core_foundation::mach_port::CFMachPortRef;
use core_foundation::runloop::{CFRunLoop, kCFRunLoopCommonModes, kCFRunLoopDefaultMode};
use core_graphics::event::{
    CGEvent, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
    CallbackResult, EventField,
};

use core_graphics::event_source::CGEventSourceStateID;
use serde_json::json;

use super::SYNTHETIC_EVENT_MARK;
use crate::debug_log;
use crate::hotkey::{KeyInput, Modifiers};

/// Receives every keyboard event.
pub type KeySink = Arc<dyn Fn(KeyInput) + Send + Sync>;

/// Called whenever the tap becomes active or inactive.
pub type ChangeSink = Arc<dyn Fn() + Send + Sync>;

/// How long the run loop may sleep before the tap is checked anyway.
const WATCHDOG: Duration = Duration::from_secs(5);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceFlagsState(state: CGEventSourceStateID) -> u64;
    fn CGEventTapIsEnabled(tap: CFMachPortRef) -> bool;
}

pub type GapSink = Arc<dyn Fn(Modifiers) + Send + Sync>;

fn session_modifiers() -> Modifiers {
    // SAFETY: querying an aggregate session state has no pointer arguments.
    Modifiers::from_cg_flags(unsafe { CGEventSourceFlagsState(CGEventSourceStateID::CombinedSessionState) })
}

/// Delay before the next attempt to create a tap that could not be created.
fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs((2u64 << failures.min(3)).min(10))
}

/// What the tap thread shares with its owner.
struct Control {
    stop: AtomicBool,
    active: AtomicBool,
    /// The tap thread's run loop, so `Drop` can wake it at once.
    run_loop: Mutex<Option<CFRunLoop>>,
}

impl Control {
    fn set_active(&self, active: bool, changed: &ChangeSink) {
        if self.active.swap(active, Ordering::Relaxed) != active {
            changed();
        }
    }

    /// Sleeps `delay` unless stopped (`Drop` unparks the thread).
    fn pause(&self, delay: Duration) {
        let deadline = Instant::now() + delay;
        while !self.stop.load(Ordering::Relaxed) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
            std::thread::park_timeout(left);
        }
    }
}

/// A running tap thread; dropping it stops the thread.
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
    /// Starts listening; `sink` runs on the tap thread and must be quick.
    /// `changed` runs when the tap becomes (in)active.
    pub fn start(sink: KeySink, changed: ChangeSink, interrupted: GapSink) -> KeyTap {
        let control = Arc::new(Control {
            stop: AtomicBool::new(false),
            active: AtomicBool::new(false),
            run_loop: Mutex::new(None),
        });
        let thread_control = control.clone();
        let thread = std::thread::Builder::new()
            .name("gemvoice-keytap".into())
            .spawn(move || {
                super::qos::user_interactive();
                run(&sink, &changed, &interrupted, &thread_control);
            })
            .ok();
        KeyTap { control, thread }
    }

    /// Whether the tap is installed (Input Monitoring is granted).
    pub fn is_active(&self) -> bool {
        self.control.active.load(Ordering::Relaxed)
    }

    /// The app's static engine is not dropped on quit or SIGTERM.
    pub(crate) fn request_stop(&self) {
        self.control.stop.store(true, Ordering::Relaxed);
        if let Some(run_loop) = self.control.run_loop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref()
        {
            run_loop.stop();
        }
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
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

fn to_input(kind: CGEventType, event: &CGEvent) -> Option<KeyInput> {
    if event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == SYNTHETIC_EVENT_MARK {
        return None;
    }
    let flags = event.get_flags().bits();
    let modifiers = Modifiers::from_cg_flags(flags);
    let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
    match kind {
        CGEventType::KeyDown => {
            let repeat = event.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0;
            Some(KeyInput::Down { code, modifiers, repeat })
        }
        CGEventType::KeyUp => Some(KeyInput::Up { code, modifiers }),
        CGEventType::FlagsChanged => Some(KeyInput::MacFlags { code, flags }),
        CGEventType::LeftMouseDown | CGEventType::RightMouseDown | CGEventType::OtherMouseDown => {
            // Only a modified mouse gesture can spoil a modifier-only shortcut.
            if modifiers.is_empty() { None } else { Some(KeyInput::Mouse { modifiers, drag: false }) }
        }
        CGEventType::LeftMouseDragged | CGEventType::RightMouseDragged | CGEventType::OtherMouseDragged => {
            if modifiers.is_empty() { None } else { Some(KeyInput::Mouse { modifiers, drag: true }) }
        }
        _ => None,
    }
}

fn run(sink: &KeySink, changed: &ChangeSink, interrupted: &GapSink, control: &Control) {
    let mut failures: u32 = 0;
    while !control.stop.load(Ordering::Relaxed) {
        let disabled = Arc::new(AtomicBool::new(false));
        let callback_disabled = disabled.clone();
        let callback_sink = sink.clone();
        let make_callback = || {
            let callback_disabled = callback_disabled.clone();
            let callback_sink = callback_sink.clone();
            move |_proxy: CGEventTapProxy, kind: CGEventType, event: &CGEvent| {
                match kind {
                    CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
                        callback_disabled.store(true, Ordering::Relaxed);
                        // Wake the run loop now instead of at the next watchdog.
                        CFRunLoop::get_current().stop();
                    }
                    _ => {
                        if let Some(input) = to_input(kind, event) {
                            callback_sink(input);
                        }
                    }
                }
                CallbackResult::Keep
            }
        };
        // The keyboard tap decides readiness: without Input Monitoring it
        // fails, while a mouse-only tap would still be created.
        let tap = CGEventTap::new(
            CGEventTapLocation::Session,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::ListenOnly,
            vec![CGEventType::KeyDown, CGEventType::KeyUp, CGEventType::FlagsChanged],
            make_callback(),
        );
        let Ok(tap) = tap else {
            // Logged on the first failure and then every ~10 minutes.
            if failures == 0 || failures.is_multiple_of(60) {
                debug_log::event("keytap.unavailable", json!({ "failures": failures }));
            }
            control.set_active(false, changed);
            control.pause(retry_delay(failures));
            failures = failures.saturating_add(1);
            continue;
        };
        let Ok(source) = tap.mach_port().create_runloop_source(0) else {
            debug_log::event("keytap.runloop_source_failed", serde_json::Value::Null);
            control.pause(retry_delay(failures));
            failures = failures.saturating_add(1);
            continue;
        };
        let run_loop = CFRunLoop::get_current();
        // SAFETY: reading an immutable CoreFoundation constant.
        run_loop.add_source(&source, unsafe { kCFRunLoopCommonModes });
        *control.run_loop.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(run_loop.clone());
        tap.enable();
        // Best effort: modified mouse gestures (Option-drag) spoil a
        // modifier-only shortcut. Without this tap everything else works.
        let mouse_tap = CGEventTap::new(
            CGEventTapLocation::Session,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::ListenOnly,
            vec![
                CGEventType::LeftMouseDown,
                CGEventType::RightMouseDown,
                CGEventType::OtherMouseDown,
                CGEventType::LeftMouseDragged,
                CGEventType::RightMouseDragged,
                CGEventType::OtherMouseDragged,
            ],
            make_callback(),
        )
        .ok();
        let mouse_source = mouse_tap.as_ref().and_then(|t| t.mach_port().create_runloop_source(0).ok());
        if let (Some(t), Some(src)) = (&mouse_tap, &mouse_source) {
            // SAFETY: reading an immutable CoreFoundation constant.
            run_loop.add_source(src, unsafe { kCFRunLoopCommonModes });
            t.enable();
        }
        interrupted(session_modifiers());
        control.set_active(true, changed);
        debug_log::event("keytap.active", json!({ "after_failures": failures }));
        failures = 0;
        let enabled = || {
            // SAFETY: the mach port is live for as long as `tap` is.
            unsafe { CGEventTapIsEnabled(tap.mach_port().as_concrete_TypeRef()) }
        };
        let mouse_enabled = || {
            // SAFETY: the mach port is live for as long as `mouse_tap` is.
            mouse_tap.as_ref().is_none_or(|t| unsafe { CGEventTapIsEnabled(t.mach_port().as_concrete_TypeRef()) })
        };
        while !control.stop.load(Ordering::Relaxed) {
            // SAFETY: reading an immutable CoreFoundation constant.
            CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, WATCHDOG, false);
            let notified = disabled.swap(false, Ordering::Relaxed);
            if control.stop.load(Ordering::Relaxed) || (!notified && enabled() && mouse_enabled()) {
                continue;
            }
            // The release edge may have been lost even if re-enabling succeeds.
            tap.enable();
            if let Some(t) = &mouse_tap {
                t.enable();
            }
            interrupted(session_modifiers());
            if enabled() && mouse_enabled() {
                debug_log::event("keytap.reenabled", json!({ "notified": notified }));
            } else {
                // Re-enabling did not stick: build a fresh tap.
                debug_log::event("keytap.recreate", serde_json::Value::Null);
                break;
            }
        }
        *control.run_loop.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        // SAFETY: as above.
        run_loop.remove_source(&source, unsafe { kCFRunLoopCommonModes });
        if let Some(src) = &mouse_source {
            run_loop.remove_source(src, unsafe { kCFRunLoopCommonModes });
        }
        control.set_active(false, changed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_changed_preserves_option_key_code_and_device_bits() {
        use core_graphics::event::CGEventFlags;
        use core_graphics::event_source::CGEventSource;

        let mut matcher = crate::hotkey::Matcher::new(crate::hotkey::Hotkey::right_option());
        for (code, flags, edge) in [
            (58, 0x0008_0020, None),
            (61, 0x0008_0060, Some(crate::hotkey::HotkeyEvent::Pressed)),
            (61, 0x0008_0020, Some(crate::hotkey::HotkeyEvent::Released)),
            (58, 0, None),
        ] {
            let source = CGEventSource::new(CGEventSourceStateID::Private).unwrap();
            let event = CGEvent::new_keyboard_event(source, code, true).unwrap();
            event.set_flags(CGEventFlags::from_bits_retain(flags));
            assert_ne!(event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA), SYNTHETIC_EVENT_MARK);
            let input = to_input(CGEventType::FlagsChanged, &event).unwrap();
            assert_eq!(input, KeyInput::MacFlags { code, flags });
            assert_eq!(matcher.feed(input), edge);
        }
    }

    #[test]
    fn retries_back_off_to_a_cap() {
        let delays: Vec<u64> = (0..8).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(delays, [2, 4, 8, 10, 10, 10, 10, 10]);
        assert_eq!(retry_delay(u32::MAX), Duration::from_secs(10));
    }

    #[test]
    fn a_change_is_reported_only_when_the_state_flips() {
        let control =
            Control { stop: AtomicBool::new(false), active: AtomicBool::new(false), run_loop: Mutex::new(None) };
        let count = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counter = count.clone();
        let changed: ChangeSink = Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        control.set_active(false, &changed);
        control.set_active(true, &changed);
        control.set_active(true, &changed);
        control.set_active(false, &changed);
        assert_eq!(count.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn explicit_shutdown_wakes_a_parked_tap_without_dropping_it() {
        let control = Arc::new(Control {
            stop: AtomicBool::new(false),
            active: AtomicBool::new(false),
            run_loop: Mutex::new(None),
        });
        let worker = control.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            worker.pause(Duration::from_secs(5));
            tx.send(()).unwrap();
        });
        let tap = KeyTap { control, thread: Some(thread) };
        tap.request_stop();
        tap.request_stop();
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn a_stopped_pause_returns_immediately() {
        let control =
            Control { stop: AtomicBool::new(true), active: AtomicBool::new(false), run_loop: Mutex::new(None) };
        let started = Instant::now();
        control.pause(Duration::from_secs(30));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}

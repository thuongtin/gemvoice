//! Global keyboard listening with a listen-only `CGEventTap`.
//!
//! nsh's GlobalShortcut only reports presses, so Hold mode and bare F18
//! (Stream Deck Neo) need key-up events from a tap. The tap is listen-only:
//! it never drops or changes events. It needs Input Monitoring; until that
//! is granted, creation is retried every two seconds. A tap disabled by a
//! timeout is re-enabled. GemVoice's own Cmd+V (marked with
//! `SYNTHETIC_EVENT_MARK`) is skipped, so a paste cannot spoil the shortcut.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use core_foundation::runloop::{CFRunLoop, kCFRunLoopCommonModes, kCFRunLoopDefaultMode};
use core_graphics::event::{
    CGEvent, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType, CallbackResult,
    EventField,
};

use serde_json::json;

use super::SYNTHETIC_EVENT_MARK;
use crate::debug_log;
use crate::hotkey::{KeyInput, Modifiers};

/// Receives every keyboard event.
pub type KeySink = Arc<dyn Fn(KeyInput) + Send + Sync>;

/// A running tap thread; dropping it stops the thread.
pub struct KeyTap {
    stop: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for KeyTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyTap").field("active", &self.is_active()).finish()
    }
}

impl KeyTap {
    /// Starts listening; `sink` runs on the tap thread and must be quick.
    pub fn start(sink: KeySink) -> KeyTap {
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicBool::new(false));
        let (thread_stop, thread_active) = (stop.clone(), active.clone());
        let thread = std::thread::Builder::new()
            .name("gemvoice-keytap".into())
            .spawn(move || run(&sink, &thread_stop, &thread_active))
            .ok();
        KeyTap { stop, active, thread }
    }

    /// Whether the tap is installed (Input Monitoring is granted).
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
}

impl Drop for KeyTap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn to_input(kind: CGEventType, event: &CGEvent) -> Option<KeyInput> {
    if event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == SYNTHETIC_EVENT_MARK {
        return None;
    }
    let modifiers = Modifiers::from_cg_flags(event.get_flags().bits());
    let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
    match kind {
        CGEventType::KeyDown => {
            let repeat = event.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0;
            Some(KeyInput::Down { code, modifiers, repeat })
        }
        CGEventType::KeyUp => Some(KeyInput::Up { code, modifiers }),
        CGEventType::FlagsChanged => Some(KeyInput::Flags { modifiers }),
        _ => None,
    }
}

fn run(sink: &KeySink, stop: &AtomicBool, active: &AtomicBool) {
    let mut failures: u32 = 0;
    while !stop.load(Ordering::Relaxed) {
        let disabled = Arc::new(AtomicBool::new(false));
        let callback_disabled = disabled.clone();
        let callback_sink = sink.clone();
        let tap = CGEventTap::new(
            CGEventTapLocation::Session,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::ListenOnly,
            vec![CGEventType::KeyDown, CGEventType::KeyUp, CGEventType::FlagsChanged],
            move |_proxy, kind, event| {
                match kind {
                    CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
                        callback_disabled.store(true, Ordering::Relaxed);
                    }
                    _ => {
                        if let Some(input) = to_input(kind, event) {
                            callback_sink(input);
                        }
                    }
                }
                CallbackResult::Keep
            },
        );
        let Ok(tap) = tap else {
            // Logged on the first failure and then every ~10 minutes.
            if failures.is_multiple_of(300) {
                debug_log::event("keytap.unavailable", json!({ "failures": failures }));
            }
            failures += 1;
            active.store(false, Ordering::Relaxed);
            std::thread::sleep(Duration::from_secs(2));
            continue;
        };
        let Ok(source) = tap.mach_port().create_runloop_source(0) else {
            debug_log::event("keytap.runloop_source_failed", serde_json::Value::Null);
            std::thread::sleep(Duration::from_secs(2));
            continue;
        };
        let run_loop = CFRunLoop::get_current();
        // SAFETY: reading an immutable CoreFoundation constant.
        run_loop.add_source(&source, unsafe { kCFRunLoopCommonModes });
        tap.enable();
        active.store(true, Ordering::Relaxed);
        debug_log::event("keytap.active", json!({ "after_failures": failures }));
        failures = 0;
        while !stop.load(Ordering::Relaxed) {
            // SAFETY: reading an immutable CoreFoundation constant.
            CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, Duration::from_millis(250), false);
            if disabled.swap(false, Ordering::Relaxed) {
                debug_log::event("keytap.reenabled", serde_json::Value::Null);
                tap.enable();
            }
        }
        // SAFETY: as above.
        run_loop.remove_source(&source, unsafe { kCFRunLoopCommonModes });
        active.store(false, Ordering::Relaxed);
    }
}

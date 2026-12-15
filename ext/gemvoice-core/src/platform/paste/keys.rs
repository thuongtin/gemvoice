//! One marked down/up pair per chord, Unicode burst or remote scalar.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation, EventField};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2_app_kit::{NSRunningApplication, NSWorkspace};

use crate::platform::SYNTHETIC_EVENT_MARK;
use crate::platform::focus::TypingTarget;

pub(super) fn pid(app: &NSRunningApplication) -> i32 {
    // SAFETY: processIdentifier returns pid_t (i32 on macOS).
    unsafe { objc2::msg_send![app, processIdentifier] }
}

pub(super) fn frontmost(expected: i32) -> bool {
    expected > 0 && NSWorkspace::sharedWorkspace().frontmostApplication().is_some_and(|app| pid(&app) == expected)
}

fn pair(
    source: &CGEventSource,
    code: u16,
    flags: CGEventFlags,
    units: &[u16],
    gap: Duration,
    ready: impl FnOnce() -> bool,
) -> bool {
    let (Ok(down), Ok(up)) = (
        CGEvent::new_keyboard_event(source.clone(), code, true),
        CGEvent::new_keyboard_event(source.clone(), code, false),
    ) else {
        return false;
    };
    for event in [&down, &up] {
        event.set_flags(flags);
        event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, SYNTHETIC_EVENT_MARK);
        if !units.is_empty() {
            event.set_string_from_utf16_unchecked(units);
        }
    }
    if !ready() {
        return false;
    }
    down.post(CGEventTapLocation::HID);
    if !gap.is_zero() {
        std::thread::sleep(gap);
    }
    up.post(CGEventTapLocation::HID);
    true
}

const RELEASE_LIMIT: Duration = Duration::from_millis(180);
const RELEASE_STABLE: Duration = Duration::from_millis(8);

unsafe extern "C" {
    fn CGEventSourceFlagsState(state: CGEventSourceStateID) -> u64;
}

pub(super) fn modifiers_released() -> bool {
    let blocked =
        CGEventFlags::CGEventFlagAlternate | CGEventFlags::CGEventFlagControl | CGEventFlags::CGEventFlagShift;
    // SAFETY: reads the HID flags table; no state is mutated. The aggregate
    // modifier flags are set if either physical side is down.
    let flags = unsafe { CGEventSourceFlagsState(CGEventSourceStateID::HIDSystemState) };
    flags & blocked.bits() == 0
}

fn release_gate(
    mut sample: impl FnMut() -> (bool, bool),
    elapsed: impl Fn() -> Duration,
    mut pause: impl FnMut(Duration),
) -> bool {
    let mut clean_since = None;
    loop {
        let (released, cancelled) = sample();
        let now = elapsed();
        if cancelled || now > RELEASE_LIMIT {
            return false;
        }
        if released {
            if now - *clean_since.get_or_insert(now) >= RELEASE_STABLE {
                return true;
            }
        } else {
            clean_since = None;
        }
        if now == RELEASE_LIMIT {
            return false;
        }
        pause((RELEASE_LIMIT - now).min(Duration::from_millis(4)));
    }
}

pub(super) fn wait_for_release(cancel: &AtomicBool) -> bool {
    let start = Instant::now();
    release_gate(|| (modifiers_released(), cancel.load(Ordering::Acquire)), || start.elapsed(), std::thread::sleep)
}

pub(super) fn command_v(code: u16, gap: Duration, target: i32, ready: impl FnOnce() -> bool) -> bool {
    let Ok(source) = CGEventSource::new(CGEventSourceStateID::CombinedSessionState) else { return false };
    pair(&source, code, CGEventFlags::CGEventFlagCommand, &[], gap, || frontmost(target) && ready())
}

/// Empty slices represent Shift+Return. Never split a surrogate pair.
fn chunks(text: &str, paced: bool, mut emit: impl FnMut(&[u16]) -> bool) -> bool {
    let mut buffer = [0u16; 20];
    let mut len = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let newline = matches!(c, '\r' | '\n');
        if len > 0 && (paced || newline || len + c.len_utf16() > buffer.len()) {
            if !emit(&buffer[..len]) {
                return false;
            }
            len = 0;
        }
        if newline {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if !emit(&[]) {
                return false;
            }
        } else {
            len += c.encode_utf16(&mut buffer[len..]).len();
        }
    }
    len == 0 || emit(&buffer[..len])
}

pub(crate) fn guarded_chunks(
    text: &str,
    paced: bool,
    cancel: &AtomicBool,
    mut emit: impl FnMut(&[u16]) -> bool,
) -> bool {
    chunks(text, paced, |units| !cancel.load(Ordering::Acquire) && emit(units))
}

pub(super) fn type_text(text: &str, target: i32, identity: Option<&TypingTarget>, cancel: &AtomicBool) -> bool {
    let paced = identity.is_some();
    let Ok(source) = CGEventSource::new(CGEventSourceStateID::CombinedSessionState) else { return false };
    if paced {
        std::thread::sleep(Duration::from_millis(50));
    }
    let gap = Duration::from_millis(if paced { 4 } else { 0 });
    guarded_chunks(text, paced, cancel, |units| {
        let (key, flags) =
            if units.is_empty() { (36, CGEventFlags::CGEventFlagShift) } else { (0, CGEventFlags::empty()) };
        let posted = pair(&source, key, flags, units, gap, || {
            // AX calls may block. Check both foreground and cancellation
            // again immediately before key-down. Always finish its key-up.
            identity.is_none_or(|original| TypingTarget::capture(target).as_ref() == Some(original))
                && frontmost(target)
                && !cancel.load(Ordering::Acquire)
        });
        if paced {
            std::thread::sleep(gap);
        }
        posted
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn cancel_mid_stream_stops_before_the_next_scalar_or_return() {
        for text in ["a😀b", "a\nb", "a\r\nb"] {
            let token = AtomicBool::new(false);
            let mut sent = Vec::new();
            assert!(!guarded_chunks(text, true, &token, |units| {
                sent.extend_from_slice(units);
                token.store(true, Ordering::Release);
                true
            }));
            assert_eq!(sent, [u16::from(b'a')]);
        }
    }

    #[test]
    fn a_focus_change_stops_the_stream_without_replaying_the_prefix() {
        let mut calls = 0;
        assert!(!chunks("a😀b", true, |_| {
            calls += 1;
            calls < 2
        }));
        assert_eq!(calls, 2);
    }

    #[test]
    fn a_repress_resets_the_clean_interval() {
        let clock = std::cell::Cell::new(Duration::ZERO);
        assert!(release_gate(
            || (clock.get().as_millis() != 4, false),
            || clock.get(),
            |step| clock.set(clock.get() + step)
        ));
        assert_eq!(clock.get(), Duration::from_millis(16));
    }

    proptest! {
        #[test]
        fn release_wait_times_out_or_cancels(release in 0..250u64, cancel in 0..250u64) {
            let clock = std::cell::Cell::new(Duration::ZERO);
            let ok = release_gate(|| (clock.get().as_millis() >= u128::from(release),
                clock.get().as_millis() >= u128::from(cancel)), || clock.get(),
                |step| clock.set(clock.get() + step));
            let clean_at = release.div_ceil(4) * 4 + 8;
            prop_assert_eq!(ok, clean_at <= 180 && clean_at < cancel);
            prop_assert!(clock.get() <= RELEASE_LIMIT);
        }
    }

    proptest! {
        #[test]
        fn bursts_round_trip_scalars_and_newlines(text in "[a-z😀à\\r\\n]{0,160}", paced: bool) {
            let mut actual = String::new();
            let ok = chunks(&text, paced, |units| {
                let part = String::from_utf16(units).unwrap();
                assert!(units.len() <= 20 && (!paced || part.chars().count() <= 1));
                if units.is_empty() { actual.push('\n'); } else { actual.push_str(&part); }
                true
            });
            prop_assert!(ok);
            prop_assert_eq!(actual, text.replace("\r\n", "\n").replace('\r', "\n"));
        }
    }
}

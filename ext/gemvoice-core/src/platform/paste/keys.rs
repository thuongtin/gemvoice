//! One marked down/up pair per chord, Unicode burst or remote scalar.
use std::time::Duration;

use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation, EventField};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2_app_kit::{NSRunningApplication, NSWorkspace};

use crate::platform::SYNTHETIC_EVENT_MARK;

pub(super) fn pid(app: &NSRunningApplication) -> i32 {
    // SAFETY: processIdentifier returns pid_t (i32 on macOS).
    unsafe { objc2::msg_send![app, processIdentifier] }
}

pub(super) fn frontmost(expected: i32) -> bool {
    expected > 0 && NSWorkspace::sharedWorkspace().frontmostApplication().is_some_and(|app| pid(&app) == expected)
}

fn pair(source: &CGEventSource, code: u16, flags: CGEventFlags, units: &[u16], gap: Duration, target: i32) -> bool {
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
    if !frontmost(target) {
        return false;
    }
    down.post(CGEventTapLocation::HID);
    if !gap.is_zero() {
        std::thread::sleep(gap);
    }
    up.post(CGEventTapLocation::HID);
    true
}

pub(super) fn command_v(code: u16, gap: Duration, target: i32) -> bool {
    let Ok(source) = CGEventSource::new(CGEventSourceStateID::CombinedSessionState) else { return false };
    pair(&source, code, CGEventFlags::CGEventFlagCommand, &[], gap, target)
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

pub(super) fn type_text(text: &str, target: i32, paced: bool) -> bool {
    let Ok(source) = CGEventSource::new(CGEventSourceStateID::CombinedSessionState) else { return false };
    if paced {
        std::thread::sleep(Duration::from_millis(50));
    }
    let gap = Duration::from_millis(if paced { 4 } else { 0 });
    chunks(text, paced, |units| {
        let (key, flags) =
            if units.is_empty() { (36, CGEventFlags::CGEventFlagShift) } else { (0, CGEventFlags::empty()) };
        let posted = pair(&source, key, flags, units, gap, target);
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
    fn a_focus_change_stops_the_stream_without_replaying_the_prefix() {
        let mut calls = 0;
        assert!(!chunks("a😀b", true, |_| {
            calls += 1;
            calls < 2
        }));
        assert_eq!(calls, 2);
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

//! Whether a shortcut is physically down right now, polled from the window
//! server's key tables instead of taken from the event stream. Public
//! CoreGraphics calls that need no permission and post nothing.
//!
//! The calls cannot report failure, so `Up` alone proves nothing: a tool that
//! posts events without touching these tables reads as up while it "holds" a
//! key. Callers must have seen `Down` for the same press first.

use core_graphics::event_source::CGEventSourceStateID;

use crate::hotkey::{Hotkey, Modifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyState {
    Down,
    Up,
    /// Another app has secure input on (a password field, Terminal's Secure
    /// Keyboard Entry): macOS documents no key state then.
    Unknown,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceFlagsState(state: CGEventSourceStateID) -> u64;
    fn CGEventSourceKeyState(state: CGEventSourceStateID, key: u16) -> bool;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

/// Reads `hotkey` from the hardware and the login session tables. A key
/// either of them holds counts as held.
pub(crate) fn read(hotkey: Hotkey) -> KeyState {
    // SAFETY: a query without arguments.
    if unsafe { IsSecureEventInputEnabled() } != 0 {
        return KeyState::Unknown;
    }
    let tables = || [CGEventSourceStateID::HIDSystemState, CGEventSourceStateID::CombinedSessionState].into_iter();
    // SAFETY: queries of shared state with plain value arguments.
    let flags = tables().fold(0, |all, table| all | unsafe { CGEventSourceFlagsState(table) });
    let key = hotkey.key_code.is_some_and(|code| {
        // SAFETY: as above.
        tables().any(|table| unsafe { CGEventSourceKeyState(table, code) })
    });
    if is_down(hotkey, Modifiers::from_cg_flags(flags), key) { KeyState::Down } else { KeyState::Up }
}

/// Mirrors what `Matcher` calls held: its key and all its modifiers. Right
/// Option also counts as held while only the left one is, because the
/// aggregate flag cannot tell the sides apart.
fn is_down(hotkey: Hotkey, modifiers: Modifiers, key: bool) -> bool {
    if hotkey.is_right_option() {
        return key || modifiers.option;
    }
    modifiers.contains(hotkey.modifiers) && (key || hotkey.key_code.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPTION: Modifiers = Modifiers { option: true, ..Modifiers::NONE };

    #[test]
    fn every_kind_of_shortcut_is_down_only_with_all_its_parts() {
        let extra = Modifiers { shift: true, ..OPTION };
        let combo = Hotkey { key_code: Some(49), modifiers: OPTION };
        for (hotkey, modifiers, key, down) in [
            (Hotkey::option(), OPTION, false, true),
            (Hotkey::option(), extra, false, true),
            (Hotkey::option(), Modifiers::NONE, false, false),
            (Hotkey::f18(), Modifiers::NONE, true, true),
            (Hotkey::f18(), OPTION, false, false),
            (combo, OPTION, true, true),
            (combo, OPTION, false, false),
            (combo, Modifiers::NONE, true, false),
            (Hotkey::right_option(), Modifiers::NONE, true, true),
            (Hotkey::right_option(), OPTION, false, true),
            (Hotkey::right_option(), Modifiers::NONE, false, false),
        ] {
            assert_eq!(is_down(hotkey, modifiers, key), down, "{hotkey:?} {modifiers:?} {key}");
        }
    }
}

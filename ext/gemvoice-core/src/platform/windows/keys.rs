//! Pure translation of Windows low-level keyboard events into the engine's
//! [`KeyInput`], with privacy built in: only the keys a GemVoice shortcut
//! can use (F13 to F20), Escape and the modifiers keep their identity. Every
//! other key becomes [`OTHER_KEY`], so the engine still learns that "some
//! key" was pressed (which spoils a modifier-only shortcut) but never which.
//! Nothing here logs.

use crate::hotkey::{KEY_ESCAPE, KeyInput, Modifiers};

/// The code every non-shortcut key is reported as. No macOS key code uses it.
pub const OTHER_KEY: u16 = 0xFFFF;

/// `VK_ESCAPE`.
pub const VK_ESCAPE: u32 = 0x1B;
/// `VK_F13`; F14 to F20 follow it.
pub const VK_F13: u32 = 0x7C;
/// `VK_F18`.
pub const VK_F18: u32 = 0x81;

/// macOS key codes of F13 to F20 (`kVK_F13` ...), in VK order.
const MAC_F13_TO_F20: [u16; 8] = [105, 107, 113, 106, 64, 79, 80, 90];

/// What one virtual key is to GemVoice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// A modifier; the bit it sets.
    Modifier(Modifier),
    /// A key a shortcut may use, as its macOS key code.
    Key(u16),
    /// Anything else: reported anonymously.
    Other,
}

/// The four modifiers, mapped onto the macOS names the hotkey uses:
/// Windows key = command, Alt = option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    Command,
    Option,
    Control,
    Shift,
}

/// Classifies a virtual key code.
pub fn classify(vk: u32) -> Class {
    match vk {
        0x5B | 0x5C => Class::Modifier(Modifier::Command),
        0x12 | 0xA4 | 0xA5 => Class::Modifier(Modifier::Option),
        0x11 | 0xA2 | 0xA3 => Class::Modifier(Modifier::Control),
        0x10 | 0xA0 | 0xA1 => Class::Modifier(Modifier::Shift),
        VK_ESCAPE => Class::Key(KEY_ESCAPE),
        f if (VK_F13..VK_F13 + 8).contains(&f) => Class::Key(MAC_F13_TO_F20[(f - VK_F13) as usize]),
        _ => Class::Other,
    }
}

fn set(modifiers: &mut Modifiers, which: Modifier, down: bool) {
    match which {
        Modifier::Command => modifiers.command = down,
        Modifier::Option => modifiers.option = down,
        Modifier::Control => modifiers.control = down,
        Modifier::Shift => modifiers.shift = down,
    }
}

/// The hook thread's view of the keyboard: held modifiers and held keys
/// (to flag autorepeat, which low-level hooks do not mark).
#[derive(Debug, Default, Clone)]
pub struct HookState {
    modifiers: Modifiers,
    /// Held shortcut keys (macOS codes); `OTHER_KEY` stands for any other.
    held: Vec<u16>,
}

impl HookState {
    /// Starts from the modifiers that are down right now.
    pub fn with_modifiers(modifiers: Modifiers) -> HookState {
        HookState { modifiers, held: Vec::new() }
    }

    pub fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    /// One event; `ours` is true for events GemVoice injected itself, which
    /// are ignored so an insertion cannot spoil the shortcut.
    pub fn feed(&mut self, vk: u32, down: bool, ours: bool) -> Option<KeyInput> {
        if ours {
            return None;
        }
        match classify(vk) {
            Class::Modifier(which) => {
                set(&mut self.modifiers, which, down);
                Some(KeyInput::Flags { modifiers: self.modifiers })
            }
            Class::Key(code) => Some(self.edge(code, down)),
            Class::Other => Some(self.edge(OTHER_KEY, down)),
        }
    }

    fn edge(&mut self, code: u16, down: bool) -> KeyInput {
        let modifiers = self.modifiers;
        if down {
            let repeat = self.held.contains(&code);
            if !repeat {
                self.held.push(code);
            }
            KeyInput::Down { code, modifiers, repeat }
        } else {
            self.held.retain(|&c| c != code);
            KeyInput::Up { code, modifiers }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::KEY_F18;
    use proptest::prelude::*;

    #[test]
    fn f18_and_escape_keep_their_identity() {
        assert_eq!(classify(VK_F18), Class::Key(KEY_F18));
        assert_eq!(classify(VK_ESCAPE), Class::Key(KEY_ESCAPE));
        assert_eq!(classify(VK_F13), Class::Key(105));
        assert_eq!(classify(VK_F13 + 7), Class::Key(90));
    }

    #[test]
    fn letters_digits_and_enter_are_anonymous() {
        for vk in [0x41u32, 0x5A, 0x30, 0x39, 0x0D, 0x20, 0x08, 0x70, VK_F13 + 8] {
            assert_eq!(classify(vk), Class::Other, "vk {vk:#x}");
        }
    }

    #[test]
    fn held_keys_report_autorepeat_and_modifiers_ride_along() {
        let mut state = HookState::default();
        assert_eq!(
            state.feed(0xA2, true, false),
            Some(KeyInput::Flags { modifiers: Modifiers { control: true, ..Modifiers::NONE } })
        );
        let ctrl = Modifiers { control: true, ..Modifiers::NONE };
        assert_eq!(
            state.feed(VK_F18, true, false),
            Some(KeyInput::Down { code: KEY_F18, modifiers: ctrl, repeat: false })
        );
        assert_eq!(
            state.feed(VK_F18, true, false),
            Some(KeyInput::Down { code: KEY_F18, modifiers: ctrl, repeat: true })
        );
        assert_eq!(state.feed(VK_F18, false, false), Some(KeyInput::Up { code: KEY_F18, modifiers: ctrl }));
        assert_eq!(state.feed(0xA2, false, false), Some(KeyInput::Flags { modifiers: Modifiers::NONE }));
    }

    #[test]
    fn our_own_injected_events_are_ignored() {
        let mut state = HookState::default();
        assert_eq!(state.feed(VK_F18, true, true), None);
        assert_eq!(state.feed(0x41, true, true), None);
        assert_eq!(state.modifiers(), Modifiers::NONE);
    }

    proptest! {
        /// Whatever is typed, no key outside the allowlist ever reaches the
        /// engine with its own code.
        #[test]
        fn no_other_key_code_leaks(events in proptest::collection::vec((0u32..256, any::<bool>()), 0..200)) {
            let mut state = HookState::default();
            for (vk, down) in events {
                let allowed = matches!(classify(vk), Class::Key(_) | Class::Modifier(_));
                match state.feed(vk, down, false) {
                    Some(KeyInput::Down { code, .. } | KeyInput::Up { code, .. }) => {
                        prop_assert!(allowed || code == OTHER_KEY);
                        prop_assert!(code == OTHER_KEY || code == KEY_ESCAPE || MAC_F13_TO_F20.contains(&code));
                    }
                    Some(KeyInput::Flags { .. }) => prop_assert!(matches!(classify(vk), Class::Modifier(_))),
                    Some(KeyInput::Mouse { .. }) => prop_assert!(false, "a key became a mouse event"),
                    None => prop_assert!(false, "a user event was dropped"),
                }
            }
        }
    }
}

//! Hotkeys: a key with modifiers (`Option+Space`), a single key such as F18
//! from a Stream Deck Neo, or modifiers alone (`Option`). The [`Matcher`]
//! turns raw key events into press and release of the hotkey, so both Hold
//! and Toggle modes are decided above it.
//!
//! Key codes are macOS virtual key codes on every platform: the Windows key
//! hook translates its virtual keys at the boundary, so saved hotkeys and
//! this module stay the same. There `command` is the Windows key and
//! `option` is Alt, and labels use the Windows names.

use serde::{Deserialize, Serialize};

/// `kVK_F18`, the key a Stream Deck Neo button sends by default here.
pub const KEY_F18: u16 = 79;
/// `kVK_Escape`.
pub const KEY_ESCAPE: u16 = 53;
/// `kVK_ANSI_V`.
pub const KEY_V: u16 = 9;

/// Modifier keys, ignoring Caps Lock and Fn (function keys carry Fn).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Modifiers {
    pub command: bool,
    pub option: bool,
    pub control: bool,
    pub shift: bool,
}

impl Modifiers {
    pub const NONE: Modifiers = Modifiers { command: false, option: false, control: false, shift: false };

    /// From `CGEventFlags` bits.
    pub fn from_cg_flags(flags: u64) -> Modifiers {
        Modifiers {
            shift: flags & 0x0002_0000 != 0,
            control: flags & 0x0004_0000 != 0,
            option: flags & 0x0008_0000 != 0,
            command: flags & 0x0010_0000 != 0,
        }
    }

    pub fn is_empty(self) -> bool {
        self == Modifiers::NONE
    }

    /// Whether every modifier of `other` is down in `self`.
    pub fn contains(self, other: Modifiers) -> bool {
        (!other.command || self.command)
            && (!other.option || self.option)
            && (!other.control || self.control)
            && (!other.shift || self.shift)
    }

    /// Whether any modifier of `other` is down in `self`.
    pub fn intersects(self, other: Modifiers) -> bool {
        (other.command && self.command)
            || (other.option && self.option)
            || (other.control && self.control)
            || (other.shift && self.shift)
    }

    fn labels(self) -> Vec<&'static str> {
        let [control, option, shift, command] = MODIFIER_NAMES;
        let mut out = Vec::new();
        if self.control {
            out.push(control);
        }
        if self.option {
            out.push(option);
        }
        if self.shift {
            out.push(shift);
        }
        if self.command {
            out.push(command);
        }
        out
    }
}

/// Names of Control, Option, Shift and Command, in label order.
#[cfg(not(windows))]
const MODIFIER_NAMES: [&str; 4] = ["Control", "Option", "Shift", "Command"];
#[cfg(windows)]
const MODIFIER_NAMES: [&str; 4] = ["Ctrl", "Alt", "Shift", "Win"];

/// A dictation hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkey {
    /// macOS virtual key code; `None` for a modifiers-only hotkey.
    pub key_code: Option<u16>,
    pub modifiers: Modifiers,
}

impl Default for Hotkey {
    /// Option alone on macOS. On Windows Alt alone would open the menu bar
    /// of the focused app on release, so the default is Ctrl+Win held, a
    /// pair no app or Windows shortcut uses on its own.
    fn default() -> Self {
        if cfg!(windows) { Hotkey::control_win() } else { Hotkey::option() }
    }
}

impl Hotkey {
    /// Option alone (a modifier-only hotkey); the default.
    pub fn option() -> Hotkey {
        Hotkey { key_code: None, modifiers: Modifiers { option: true, ..Modifiers::NONE } }
    }

    /// Control and Command (the Windows key) together, the Windows default.
    pub fn control_win() -> Hotkey {
        Hotkey { key_code: None, modifiers: Modifiers { control: true, command: true, ..Modifiers::NONE } }
    }

    /// F18 alone.
    pub fn f18() -> Hotkey {
        Hotkey { key_code: Some(KEY_F18), modifiers: Modifiers::NONE }
    }

    /// Whether it can ever match.
    pub fn is_valid(&self) -> bool {
        match self.key_code {
            Some(code) => !is_modifier_key(code) && code != KEY_ESCAPE,
            None => !self.modifiers.is_empty(),
        }
    }

    /// Human-readable label, such as `Option+Space` or `F18`.
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = self.modifiers.labels().into_iter().map(str::to_owned).collect();
        if let Some(code) = self.key_code {
            parts.push(key_name(code));
        }
        if parts.is_empty() { "None".to_owned() } else { parts.join("+") }
    }
}

/// Whether `code` is a modifier key itself.
pub fn is_modifier_key(code: u16) -> bool {
    (54..=63).contains(&code)
}

/// Name of a virtual key code.
pub fn key_name(code: u16) -> String {
    const LETTERS: [(u16, &str); 50] = [
        (0, "A"),
        (1, "S"),
        (2, "D"),
        (3, "F"),
        (4, "H"),
        (5, "G"),
        (6, "Z"),
        (7, "X"),
        (8, "C"),
        (9, "V"),
        (11, "B"),
        (12, "Q"),
        (13, "W"),
        (14, "E"),
        (15, "R"),
        (16, "Y"),
        (17, "T"),
        (18, "1"),
        (19, "2"),
        (20, "3"),
        (21, "4"),
        (22, "6"),
        (23, "5"),
        (24, "="),
        (25, "9"),
        (26, "7"),
        (27, "-"),
        (28, "8"),
        (29, "0"),
        (30, "]"),
        (31, "O"),
        (32, "U"),
        (33, "["),
        (34, "I"),
        (35, "P"),
        (36, "Return"),
        (37, "L"),
        (38, "J"),
        (39, "'"),
        (40, "K"),
        (41, ";"),
        (42, "\\"),
        (43, ","),
        (44, "/"),
        (45, "N"),
        (46, "M"),
        (47, "."),
        (48, "Tab"),
        (49, "Space"),
        (50, "`"),
    ];
    const SPECIAL: [(u16, &str); 34] = [
        (51, "Delete"),
        (53, "Escape"),
        (64, "F17"),
        (79, "F18"),
        (80, "F19"),
        (90, "F20"),
        (96, "F5"),
        (97, "F6"),
        (98, "F7"),
        (99, "F3"),
        (100, "F8"),
        (101, "F9"),
        (103, "F11"),
        (105, "F13"),
        (106, "F16"),
        (107, "F14"),
        (109, "F10"),
        (111, "F12"),
        (113, "F15"),
        (114, "Help"),
        (115, "Home"),
        (116, "Page Up"),
        (117, "Forward Delete"),
        (118, "F4"),
        (119, "End"),
        (120, "F2"),
        (121, "Page Down"),
        (122, "F1"),
        (123, "Left"),
        (124, "Right"),
        (125, "Down"),
        (126, "Up"),
        (55, "Command"),
        (58, "Option"),
    ];
    // Windows keyboards name these keys differently.
    #[cfg(windows)]
    const RENAMED: [(u16, &str); 6] =
        [(36, "Enter"), (51, "Backspace"), (114, "Insert"), (117, "Delete"), (55, "Win"), (58, "Alt")];
    if let Some(vk) = code.checked_sub(WINDOWS_KEY_BASE) {
        return match vk {
            0x84..=0x87 => format!("F{}", vk - 0x6F),
            _ => format!("Key {vk:#04x}"),
        };
    }
    #[cfg(not(windows))]
    const RENAMED: [(u16, &str); 0] = [];
    RENAMED
        .iter()
        .chain(LETTERS.iter())
        .chain(SPECIAL.iter())
        .find(|(c, _)| *c == code)
        .map(|(_, name)| (*name).to_owned())
        .unwrap_or_else(|| format!("Key {code}"))
}

/// Codes from here up are Windows virtual keys without a macOS twin
/// (`WINDOWS_KEY_BASE + vk`), such as F21 or the media keys.
pub const WINDOWS_KEY_BASE: u16 = 0x1000;

/// The macOS virtual key code for a Windows virtual key, so hotkeys are
/// stored and matched the same way on both systems. Left and right
/// modifiers keep their sides; keys macOS lacks get [`WINDOWS_KEY_BASE`]
/// added.
pub fn from_windows_vk(vk: u32) -> u16 {
    const LETTERS: [u16; 26] =
        [0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6];
    const DIGITS: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    // F1 to F20.
    const FUNCTION: [u16; 20] =
        [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90];
    const OTHER: [(u32, u16); 32] = [
        (0x08, 51),  // Backspace
        (0x09, 48),  // Tab
        (0x0D, 36),  // Enter
        (0x10, 56),  // Shift (injected input may not say which)
        (0x11, 59),  // Ctrl
        (0x12, 58),  // Alt
        (0x1B, 53),  // Escape
        (0x20, 49),  // Space
        (0x21, 116), // Page Up
        (0x22, 121), // Page Down
        (0x23, 119), // End
        (0x24, 115), // Home
        (0x25, 123), // Left
        (0x26, 126), // Up
        (0x27, 124), // Right
        (0x28, 125), // Down
        (0x2D, 114), // Insert, where Mac keyboards have Help
        (0x2E, 117), // Delete
        (0x5B, 55),  // Left Windows
        (0x5C, 54),  // Right Windows
        (0xA0, 56),  // Left Shift
        (0xA1, 60),  // Right Shift
        (0xA2, 59),  // Left Ctrl
        (0xA3, 62),  // Right Ctrl
        (0xA4, 58),  // Left Alt
        (0xA5, 61),  // Right Alt
        (0xBA, 41),  // ;
        (0xBB, 24),  // =
        (0xBC, 43),  // ,
        (0xBD, 27),  // -
        (0xBE, 47),  // .
        (0xBF, 44),  // /
    ];
    const PUNCTUATION: [(u32, u16); 5] = [(0xC0, 50), (0xDB, 33), (0xDC, 42), (0xDD, 30), (0xDE, 39)];
    let index = |base: u32| (vk - base) as usize;
    match vk {
        0x41..=0x5A => LETTERS[index(0x41)],
        0x30..=0x39 => DIGITS[index(0x30)],
        0x70..=0x83 => FUNCTION[index(0x70)],
        _ => OTHER
            .iter()
            .chain(PUNCTUATION.iter())
            .find(|(v, _)| *v == vk)
            .map_or(WINDOWS_KEY_BASE + (vk & 0xFF) as u16, |(_, code)| *code),
    }
}

/// A raw keyboard event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyInput {
    Down {
        code: u16,
        modifiers: Modifiers,
        repeat: bool,
    },
    Up {
        code: u16,
        modifiers: Modifiers,
    },
    Flags {
        modifiers: Modifiers,
    },
    /// A mouse button went down or the mouse dragged while modifiers were held
    /// (Option-drag in Finder): the modifier is part of another gesture.
    /// `drag` is true while a button is held and the pointer moves.
    Mouse {
        modifiers: Modifiers,
        drag: bool,
    },
}

/// What the hotkey did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    Pressed,
    Released,
    /// A modifiers-only hotkey became part of another shortcut.
    Aborted,
}

/// Tracks whether the hotkey is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Matcher {
    hotkey: Hotkey,
    held: bool,
    /// A modifiers-only hotkey became part of a chord (Cmd+Tab,
    /// Cmd+Shift): nothing counts until its modifiers are all released.
    spoiled: bool,
}

impl Matcher {
    pub fn new(hotkey: Hotkey) -> Matcher {
        Matcher { hotkey, held: false, spoiled: false }
    }

    pub fn hotkey(&self) -> Hotkey {
        self.hotkey
    }

    pub fn is_held(&self) -> bool {
        self.held
    }

    /// Reconcile lost edges with the current session. A modifier that
    /// survived a tap gap cannot be a new standalone press on release.
    pub fn interrupt(&mut self, current: Modifiers) {
        self.held = false;
        self.spoiled = self.hotkey.key_code.is_none() && current.intersects(self.hotkey.modifiers);
    }

    /// Changes the hotkey; a held one is released first.
    pub fn set_hotkey(&mut self, hotkey: Hotkey) -> Option<HotkeyEvent> {
        self.hotkey = hotkey;
        self.spoiled = false;
        self.release()
    }

    fn press(&mut self) -> Option<HotkeyEvent> {
        if self.held {
            return None;
        }
        self.held = true;
        Some(HotkeyEvent::Pressed)
    }

    fn release(&mut self) -> Option<HotkeyEvent> {
        if !self.held {
            return None;
        }
        self.held = false;
        Some(HotkeyEvent::Released)
    }

    /// Feeds one event.
    pub fn feed(&mut self, input: KeyInput) -> Option<HotkeyEvent> {
        if !self.hotkey.is_valid() {
            return self.release();
        }
        let required = self.hotkey.modifiers;
        match (self.hotkey.key_code, input) {
            (Some(key), KeyInput::Down { code, modifiers, repeat }) if code == key => {
                if !repeat && modifiers == required { self.press() } else { None }
            }
            (Some(key), KeyInput::Up { code, .. }) if code == key => self.release(),
            (Some(_), KeyInput::Flags { modifiers }) if !modifiers.contains(required) => self.release(),
            (Some(_), _) => None,
            (None, input) => self.feed_modifiers_only(required, input),
        }
    }

    /// A modifiers-only hotkey: pressed when exactly its modifiers are held,
    /// released when one of them goes up. Another key or an extra modifier
    /// while it is held makes it part of a chord: `Aborted`, and nothing more
    /// until its modifiers are all released, so Cmd+Shift+Tab with Command
    /// neither presses nor releases it.
    fn feed_modifiers_only(&mut self, required: Modifiers, input: KeyInput) -> Option<HotkeyEvent> {
        match input {
            KeyInput::Flags { modifiers } if !modifiers.contains(required) => {
                // A spoiled chord stays spoiled until none of its modifiers
                // is down, so lifting and re-pressing one is not a fresh tap.
                if !modifiers.intersects(required) {
                    self.spoiled = false;
                }
                self.release()
            }
            KeyInput::Flags { modifiers } if modifiers == required && !self.spoiled => self.press(),
            KeyInput::Flags { modifiers } if modifiers != required => self.abort(),
            KeyInput::Down { .. } | KeyInput::Mouse { .. } if modifiers_held(&input, required) => self.abort(),
            _ => None,
        }
    }

    fn abort(&mut self) -> Option<HotkeyEvent> {
        self.spoiled = true;
        if !self.held {
            return None;
        }
        self.held = false;
        Some(HotkeyEvent::Aborted)
    }
}

/// Whether a key down came while all of `required` were held.
fn modifiers_held(input: &KeyInput, required: Modifiers) -> bool {
    matches!(input, KeyInput::Down { modifiers, .. } | KeyInput::Mouse { modifiers, .. } if modifiers.contains(required))
}

/// Result of one event while recording a new hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureStep {
    Pending,
    Done(Hotkey),
    Cancelled,
}

/// Records a new hotkey from the next key press. A key with modifiers is
/// taken on key down; pressing and releasing modifiers alone records a
/// modifiers-only hotkey (Hex style `Option`); Escape cancels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capture {
    peak: Modifiers,
}

impl Capture {
    pub fn feed(&mut self, input: KeyInput) -> CaptureStep {
        match input {
            KeyInput::Down { code: KEY_ESCAPE, .. } => CaptureStep::Cancelled,
            KeyInput::Down { code, modifiers, .. } if !is_modifier_key(code) => {
                CaptureStep::Done(Hotkey { key_code: Some(code), modifiers })
            }
            KeyInput::Flags { modifiers } if modifiers.is_empty() && !self.peak.is_empty() => {
                CaptureStep::Done(Hotkey { key_code: None, modifiers: std::mem::take(&mut self.peak) })
            }
            KeyInput::Flags { modifiers } => {
                self.peak = Modifiers {
                    command: self.peak.command || modifiers.command,
                    option: self.peak.option || modifiers.option,
                    control: self.peak.control || modifiers.control,
                    shift: self.peak.shift || modifiers.shift,
                };
                CaptureStep::Pending
            }
            _ => CaptureStep::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const OPT: Modifiers = Modifiers { command: false, option: true, control: false, shift: false };

    #[test]
    fn f18_with_fn_flag_and_repeats() {
        let mut m = Matcher::new(Hotkey::f18());
        let fn_flags = Modifiers::from_cg_flags(0x0080_0000);
        assert_eq!(
            m.feed(KeyInput::Down { code: KEY_F18, modifiers: fn_flags, repeat: false }),
            Some(HotkeyEvent::Pressed)
        );
        assert_eq!(m.feed(KeyInput::Down { code: KEY_F18, modifiers: fn_flags, repeat: true }), None);
        assert_eq!(m.feed(KeyInput::Up { code: KEY_F18, modifiers: fn_flags }), Some(HotkeyEvent::Released));
    }

    #[test]
    fn combo_requires_exact_modifiers() {
        let mut m = Matcher::new(Hotkey { key_code: Some(49), modifiers: OPT });
        let both = Modifiers { shift: true, ..OPT };
        assert_eq!(m.feed(KeyInput::Down { code: 49, modifiers: both, repeat: false }), None);
        assert_eq!(m.feed(KeyInput::Down { code: 49, modifiers: OPT, repeat: false }), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers::NONE }), Some(HotkeyEvent::Released));
        assert_eq!(m.feed(KeyInput::Up { code: 49, modifiers: Modifiers::NONE }), None);
    }

    #[test]
    fn modifier_only_aborts_on_shortcut() {
        let mut m = Matcher::new(Hotkey { key_code: None, modifiers: OPT });
        assert_eq!(m.feed(KeyInput::Flags { modifiers: OPT }), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(KeyInput::Down { code: 48, modifiers: OPT, repeat: false }), Some(HotkeyEvent::Aborted));
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers::NONE }), None);
    }

    #[test]
    fn modifier_only_ignores_chords_with_extra_modifiers() {
        let cmd = Modifiers { command: true, ..Modifiers::NONE };
        let cmd_shift = Modifiers { shift: true, ..cmd };
        let mut m = Matcher::new(Hotkey { key_code: None, modifiers: cmd });
        // Cmd+Shift+Tab: Shift going down aborts instead of releasing.
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd }), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd_shift }), Some(HotkeyEvent::Aborted));
        assert_eq!(m.feed(KeyInput::Down { code: 48, modifiers: cmd_shift, repeat: false }), None);
        // Shift up with Command still held is not a fresh press.
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd }), None);
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers::NONE }), None);
        // After a full release, Command alone works again.
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd }), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers::NONE }), Some(HotkeyEvent::Released));
        // Shift first, then Command: a chord from the start, never pressed.
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers { shift: true, ..Modifiers::NONE } }), None);
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd_shift }), None);
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd }), None);
    }

    #[test]
    fn spoiled_multi_modifier_shortcut_needs_a_full_release() {
        let cmd = Modifiers { command: true, ..Modifiers::NONE };
        let cmd_opt = Modifiers { option: true, ..cmd };
        let mut m = Matcher::new(Hotkey { key_code: None, modifiers: cmd_opt });
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd }), None);
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd_opt }), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(KeyInput::Down { code: 48, modifiers: cmd_opt, repeat: false }), Some(HotkeyEvent::Aborted));
        // Lift Option and press it again with Command still down: no tap.
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd }), None);
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd_opt }), None);
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd }), None);
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers::NONE }), None);
        // Once both are up the shortcut works again.
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd_opt }), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(KeyInput::Flags { modifiers: cmd }), Some(HotkeyEvent::Released));
    }

    #[cfg(not(windows))]
    #[test]
    fn default_is_option_alone() {
        assert_eq!(Hotkey::default(), Hotkey::option());
        assert_eq!(Hotkey::option().label(), "Option");
        assert!(Hotkey::option().is_valid());
        let mut m = Matcher::new(Hotkey::default());
        assert_eq!(m.feed(KeyInput::Flags { modifiers: OPT }), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers::NONE }), Some(HotkeyEvent::Released));
    }

    #[test]
    fn option_drag_spoils_a_modifier_only_tap() {
        let mut m = Matcher::new(Hotkey::option());
        // Option down, then the drag starts: a chord, not a tap.
        assert_eq!(m.feed(KeyInput::Flags { modifiers: OPT }), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(KeyInput::Mouse { modifiers: OPT, drag: true }), Some(HotkeyEvent::Aborted));
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers::NONE }), None);
        // Drag first, Option pressed mid-drag: the next mouse event spoils it.
        assert_eq!(m.feed(KeyInput::Flags { modifiers: OPT }), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(KeyInput::Mouse { modifiers: OPT, drag: true }), Some(HotkeyEvent::Aborted));
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers::NONE }), None);
        // A plain tap still works afterwards.
        assert_eq!(m.feed(KeyInput::Flags { modifiers: OPT }), Some(HotkeyEvent::Pressed));
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers::NONE }), Some(HotkeyEvent::Released));
    }

    #[cfg(windows)]
    #[test]
    fn default_is_ctrl_win_held() {
        let hotkey = Hotkey::default();
        assert_eq!(hotkey, Hotkey::control_win());
        assert_eq!(hotkey.label(), "Ctrl+Win");
        assert!(hotkey.is_valid());
        let both = Modifiers { control: true, command: true, ..Modifiers::NONE };
        let mut m = Matcher::new(hotkey);
        assert_eq!(m.feed(KeyInput::Flags { modifiers: Modifiers { control: true, ..Modifiers::NONE } }), None);
        assert_eq!(m.feed(KeyInput::Flags { modifiers: both }), Some(HotkeyEvent::Pressed));
        assert_eq!(
            m.feed(KeyInput::Flags { modifiers: Modifiers { command: true, ..Modifiers::NONE } }),
            Some(HotkeyEvent::Released)
        );
    }

    #[test]
    fn windows_keys_map_to_mac_codes() {
        assert_eq!(from_windows_vk(0x41), 0); // A
        assert_eq!(from_windows_vk(0x56), KEY_V);
        assert_eq!(from_windows_vk(0x5A), 6); // Z
        assert_eq!(from_windows_vk(0x30), 29); // 0
        assert_eq!(from_windows_vk(0x39), 25); // 9
        assert_eq!(from_windows_vk(0x70), 122); // F1
        assert_eq!(from_windows_vk(0x81), KEY_F18);
        assert_eq!(from_windows_vk(0x1B), KEY_ESCAPE);
        assert_eq!(from_windows_vk(0x20), 49); // Space
        for modifier in [0x5B, 0x5C, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x10, 0x11, 0x12] {
            assert!(is_modifier_key(from_windows_vk(modifier)), "vk {modifier:#x}");
        }
        assert_eq!(from_windows_vk(0x84), WINDOWS_KEY_BASE + 0x84); // F21
        assert_eq!(key_name(from_windows_vk(0x84)), "F21");
        assert_eq!(key_name(from_windows_vk(0xAD)), "Key 0xad");
        assert!(Hotkey { key_code: Some(from_windows_vk(0x84)), modifiers: Modifiers::NONE }.is_valid());
    }

    #[test]
    fn labels_and_capture() {
        assert_eq!(Hotkey::f18().label(), "F18");
        let alt_space = if cfg!(windows) { "Alt+Space" } else { "Option+Space" };
        assert_eq!(Hotkey { key_code: Some(49), modifiers: OPT }.label(), alt_space);
        let mut c = Capture::default();
        assert_eq!(c.feed(KeyInput::Down { code: KEY_ESCAPE, modifiers: OPT, repeat: false }), CaptureStep::Cancelled);
        assert_eq!(
            c.feed(KeyInput::Down { code: KEY_F18, modifiers: Modifiers::NONE, repeat: false }),
            CaptureStep::Done(Hotkey::f18())
        );
        let both = Modifiers { command: true, ..OPT };
        assert_eq!(c.feed(KeyInput::Flags { modifiers: OPT }), CaptureStep::Pending);
        assert_eq!(c.feed(KeyInput::Flags { modifiers: both }), CaptureStep::Pending);
        assert_eq!(
            c.feed(KeyInput::Flags { modifiers: Modifiers::NONE }),
            CaptureStep::Done(Hotkey { key_code: None, modifiers: both })
        );
        assert!(!Hotkey { key_code: None, modifiers: Modifiers::NONE }.is_valid());
    }

    fn modifiers() -> impl Strategy<Value = Modifiers> {
        (any::<bool>(), any::<bool>(), any::<bool>(), any::<bool>())
            .prop_map(|(command, option, control, shift)| Modifiers { command, option, control, shift })
    }

    fn input() -> impl Strategy<Value = KeyInput> {
        let code = prop_oneof![Just(KEY_F18), Just(49u16), Just(48u16), 0u16..128];
        prop_oneof![
            (code.clone(), modifiers(), any::<bool>()).prop_map(|(code, modifiers, repeat)| KeyInput::Down {
                code,
                modifiers,
                repeat
            }),
            (code, modifiers()).prop_map(|(code, modifiers)| KeyInput::Up { code, modifiers }),
            modifiers().prop_map(|modifiers| KeyInput::Flags { modifiers }),
        ]
    }

    proptest! {
        #[test]
        fn press_and_release_alternate(key in prop::option::of(prop_oneof![Just(KEY_F18), Just(49u16)]),
                                       required in modifiers(),
                                       inputs in proptest::collection::vec(input(), 0..80)) {
            let mut m = Matcher::new(Hotkey { key_code: key, modifiers: required });
            let mut held = false;
            for input in inputs {
                match m.feed(input) {
                    Some(HotkeyEvent::Pressed) => { prop_assert!(!held); held = true; }
                    Some(HotkeyEvent::Released | HotkeyEvent::Aborted) => { prop_assert!(held); held = false; }
                    None => {}
                }
                prop_assert_eq!(held, m.is_held());
            }
        }
    }
}

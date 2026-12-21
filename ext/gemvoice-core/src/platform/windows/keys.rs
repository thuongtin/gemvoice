//! Pure translation of Windows low-level keyboard and mouse events into the
//! engine's [`KeyInput`], with privacy built in. Only Escape, the modifiers
//! and the key of the configured shortcut keep their identity; every other
//! key becomes [`OTHER_KEY`], so the engine still learns that "some key" was
//! pressed (which spoils a modifier-only shortcut) but never which. While
//! the user records a new shortcut in Settings ([`Filter::capturing`]), the
//! next key keeps its identity so it can become the shortcut. Nothing here
//! logs.
//!
//! Keys are reported with their macOS key codes, the code space the saved
//! hotkey uses on every platform.

use crate::hotkey::{KEY_ESCAPE, KeyInput, Modifiers};

/// The code every key outside the filter is reported as. No macOS key code uses it.
pub const OTHER_KEY: u16 = crate::hotkey::KEY_ANONYMOUS;

/// `VK_ESCAPE`.
pub const VK_ESCAPE: u32 = 0x1B;
/// `VK_F13`; F14 to F24 follow it.
pub const VK_F13: u32 = 0x7C;
/// `VK_F18`.
pub const VK_F18: u32 = 0x81;
/// `VK_LCONTROL`.
pub const VK_LCONTROL: u32 = 0xA2;
/// `VK_RMENU` (Right Alt, AltGr on some layouts).
pub const VK_RMENU: u32 = 0xA5;
/// The scan code of the Left Control that Windows synthesizes in front of
/// Right Alt on AltGr layouts; it is not a key the user pressed.
pub const ALTGR_FAKE_CONTROL_SCAN: u32 = 0x21D;

/// Virtual keys a shortcut may use and their macOS key codes.
const KEY_MAP: [(u32, u16); 70] = [
    // Letters A to Z.
    (0x41, 0),
    (0x42, 11),
    (0x43, 8),
    (0x44, 2),
    (0x45, 14),
    (0x46, 3),
    (0x47, 5),
    (0x48, 4),
    (0x49, 34),
    (0x4A, 38),
    (0x4B, 40),
    (0x4C, 37),
    (0x4D, 46),
    (0x4E, 45),
    (0x4F, 31),
    (0x50, 35),
    (0x51, 12),
    (0x52, 15),
    (0x53, 1),
    (0x54, 17),
    (0x55, 32),
    (0x56, 9),
    (0x57, 13),
    (0x58, 7),
    (0x59, 16),
    (0x5A, 6),
    // Digits 0 to 9.
    (0x30, 29),
    (0x31, 18),
    (0x32, 19),
    (0x33, 20),
    (0x34, 21),
    (0x35, 23),
    (0x36, 22),
    (0x37, 26),
    (0x38, 28),
    (0x39, 25),
    // Space, Enter, Tab, Backspace, Delete, Insert (Help).
    (0x20, 49),
    (0x0D, 36),
    (0x09, 48),
    (0x08, 51),
    (0x2E, 117),
    (0x2D, 114),
    // Home, End, Page Up, Page Down, arrows.
    (0x24, 115),
    (0x23, 119),
    (0x21, 116),
    (0x22, 121),
    (0x25, 123),
    (0x26, 126),
    (0x27, 124),
    (0x28, 125),
    // F1 to F20.
    (0x70, 122),
    (0x71, 120),
    (0x72, 99),
    (0x73, 118),
    (0x74, 96),
    (0x75, 97),
    (0x76, 98),
    (0x77, 100),
    (0x78, 101),
    (0x79, 109),
    (0x7A, 103),
    (0x7B, 111),
    (0x7C, 105),
    (0x7D, 107),
    (0x7E, 113),
    (0x7F, 106),
    (0x80, 64),
    (0x81, 79),
    (0x82, 80),
    (0x83, 90),
];

/// Punctuation keys of a US layout (`VK_OEM_*`) and their macOS key codes.
const OEM_MAP: [(u32, u16); 11] = [
    (0xBA, 41),
    (0xBB, 24),
    (0xBC, 43),
    (0xBD, 27),
    (0xBE, 47),
    (0xBF, 44),
    (0xC0, 50),
    (0xDB, 33),
    (0xDC, 42),
    (0xDD, 30),
    (0xDE, 39),
];

/// What one virtual key is to GemVoice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// A modifier (its side is read from the key itself, see [`side_bit`]).
    /// Windows key = command, Alt = option, as the hotkey names them.
    Modifier,
    /// A key a shortcut may use, as its macOS key code.
    Key(u16),
    /// Anything else (media keys, IME keys, numpad, ...).
    Other,
}

/// Classifies a virtual key code.
pub fn classify(vk: u32) -> Class {
    match vk {
        _ if side_bit(vk) != 0 => Class::Modifier,
        VK_ESCAPE => Class::Key(KEY_ESCAPE),
        _ => KEY_MAP.iter().chain(OEM_MAP.iter()).find(|(v, _)| *v == vk).map_or(Class::Other, |(_, c)| Class::Key(*c)),
    }
}

/// The virtual key of a macOS key code, for tests and diagnostics of the map.
pub fn virtual_key(code: u16) -> Option<u32> {
    if code == KEY_ESCAPE {
        return Some(VK_ESCAPE);
    }
    KEY_MAP.iter().chain(OEM_MAP.iter()).find(|(_, c)| *c == code).map(|(v, _)| *v)
}

/// One bit per physical modifier key, so releasing one side of a modifier
/// held on both sides keeps it down. The side-less codes (only injected
/// events carry them) count as the left key.
fn side_bit(vk: u32) -> u8 {
    match vk {
        0x5B => 1,
        0x5C => 1 << 1,
        0x12 | 0xA4 => 1 << 2,
        0xA5 => 1 << 3,
        0x11 | 0xA2 => 1 << 4,
        0xA3 => 1 << 5,
        0x10 | 0xA0 => 1 << 6,
        0xA1 => 1 << 7,
        _ => 0,
    }
}

/// The modifiers the held sides add up to.
fn from_sides(sides: u8) -> Modifiers {
    Modifiers {
        command: sides & 0b0000_0011 != 0,
        option: sides & 0b0000_1100 != 0,
        control: sides & 0b0011_0000 != 0,
        shift: sides & 0b1100_0000 != 0,
    }
}

/// The mouse buttons (`VK_LBUTTON`, `VK_RBUTTON`, `VK_MBUTTON`, `VK_XBUTTON1`, `VK_XBUTTON2`).
pub const MOUSE_BUTTONS: [u32; 5] = [0x01, 0x02, 0x04, 0x05, 0x06];

/// The physical modifier keys (left and right of each), in [`side_bit`] order.
pub const MODIFIER_KEYS: [u32; 8] = [0x5B, 0x5C, 0xA4, 0xA5, 0xA2, 0xA3, 0xA0, 0xA1];

/// The held sides given which of [`MODIFIER_KEYS`] are down, as Windows
/// reports them (AltGr's fake Left Control included).
pub fn sides_from(down: impl Fn(u32) -> bool) -> u8 {
    MODIFIER_KEYS.iter().filter(|&&vk| down(vk)).fold(0, |sides, &vk| sides | side_bit(vk))
}

/// The physical `sides` as the key filter counts them, given the sides it
/// `knew` were held: with Right Alt down, a Left Control it never saw go
/// down is the one AltGr layouts fake (which [`HookState::feed`] ignores)
/// and is left out; one it saw stays, and one that is up is up.
fn without_altgr_fake(sides: u8, knew: u8) -> u8 {
    let lctrl = side_bit(VK_LCONTROL);
    let fake = sides & side_bit(VK_RMENU) != 0 && knew & lctrl == 0;
    if fake { sides & !lctrl } else { sides }
}

/// Which keys keep their identity: Escape always, the configured
/// shortcut's key, and every mapped key while a new shortcut is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Filter {
    pub shortcut_key: Option<u16>,
    pub capturing: bool,
}

impl Filter {
    fn keeps(self, code: u16) -> bool {
        self.capturing || code == KEY_ESCAPE || self.shortcut_key == Some(code)
    }
}

/// One raw low-level keyboard event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawKey {
    pub vk: u32,
    pub scan: u32,
    pub down: bool,
    /// Injected by GemVoice itself (marked in `dwExtraInfo`).
    pub ours: bool,
}

/// A mouse button event or a move, as the low-level mouse hook sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawMouse {
    ButtonDown,
    ButtonUp,
    Move,
}

/// The hook thread's view of the keyboard: held modifiers and held keys
/// (to flag autorepeat, which low-level hooks do not mark), and mouse buttons.
#[derive(Debug, Default, Clone)]
pub struct HookState {
    modifiers: Modifiers,
    /// Held physical modifier keys ([`side_bit`]).
    sides: u8,
    /// Held keys (macOS codes); `OTHER_KEY` stands for any other.
    held: Vec<u16>,
    buttons: u8,
    /// A drag was already reported for the button press in progress.
    dragged: bool,
}

impl HookState {
    /// Starts from the physical modifier keys that are down right now
    /// ([`sides_from`]), so a right-side key held at the start is released
    /// by its own key-up.
    pub fn with_sides(sides: u8) -> HookState {
        let sides = without_altgr_fake(sides, 0);
        HookState { modifiers: from_sides(sides), sides, ..HookState::default() }
    }

    /// After a gap in which key edges may have been missed (Windows removed
    /// the hook for a while): takes the physical modifier keys `sides` and
    /// forgets held shortcut keys that `down` says are up. Whether any key
    /// differed, so the shortcut matcher can be told. With no mouse button
    /// down (`button_down`), a press whose release went unseen is over: left
    /// counted, every later move would read as a drag and spoil the shortcut.
    pub fn reconcile(&mut self, sides: u8, button_down: bool, down: impl Fn(u16) -> bool) -> bool {
        if !button_down {
            self.buttons = 0;
        }
        let sides = without_altgr_fake(sides, self.sides);
        let held = self.held.len();
        self.held.retain(|&code| code == OTHER_KEY || down(code));
        let changed = sides != self.sides || self.held.len() != held;
        self.sides = sides;
        self.modifiers = from_sides(sides);
        changed
    }

    pub fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    /// One keyboard event. GemVoice's own injected events and the Left
    /// Control that AltGr layouts fake in front of Right Alt are ignored.
    pub fn feed(&mut self, key: RawKey, filter: Filter) -> Option<KeyInput> {
        if key.ours || (key.vk == VK_LCONTROL && key.scan == ALTGR_FAKE_CONTROL_SCAN) {
            return None;
        }
        match classify(key.vk) {
            Class::Modifier => {
                let bit = side_bit(key.vk);
                self.sides = if key.down { self.sides | bit } else { self.sides & !bit };
                self.modifiers = from_sides(self.sides);
                Some(KeyInput::Flags { modifiers: self.modifiers })
            }
            Class::Key(code) if filter.keeps(code) => Some(self.edge(code, key.down)),
            Class::Key(_) | Class::Other => Some(self.edge(OTHER_KEY, key.down)),
        }
    }

    /// One mouse event: only a button press, or the first move of a drag,
    /// while a modifier is held can matter (it spoils a modifier-only
    /// shortcut), so everything else is dropped here.
    pub fn feed_mouse(&mut self, event: RawMouse) -> Option<KeyInput> {
        match event {
            RawMouse::ButtonDown => {
                self.buttons = self.buttons.saturating_add(1);
                self.dragged = false;
                (!self.modifiers.is_empty()).then_some(KeyInput::Mouse { modifiers: self.modifiers, drag: false })
            }
            RawMouse::ButtonUp => {
                self.buttons = self.buttons.saturating_sub(1);
                None
            }
            RawMouse::Move if self.buttons > 0 && !self.dragged && !self.modifiers.is_empty() => {
                self.dragged = true;
                Some(KeyInput::Mouse { modifiers: self.modifiers, drag: true })
            }
            RawMouse::Move => None,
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

/// Whether reaching `modifiers` completes a modifier-only shortcut that
/// holds Alt or Windows: then a neutral key is injected, so releasing Alt
/// does not open the focused app's menu and releasing Windows does not open
/// Start (AutoHotkey's "menu mask key").
pub fn needs_mask(modifiers: Modifiers, shortcut: Modifiers, modifier_only: bool) -> bool {
    modifier_only && modifiers == shortcut && (shortcut.option || shortcut.command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::KEY_F18;
    use proptest::prelude::*;

    fn key(vk: u32, down: bool) -> RawKey {
        RawKey { vk, scan: 0, down, ours: false }
    }

    const F18_ONLY: Filter = Filter { shortcut_key: Some(KEY_F18), capturing: false };

    #[test]
    fn f18_and_escape_map_to_their_macos_codes() {
        assert_eq!(classify(VK_F18), Class::Key(KEY_F18));
        assert_eq!(classify(VK_ESCAPE), Class::Key(KEY_ESCAPE));
        assert_eq!(classify(VK_F13), Class::Key(105));
        assert_eq!(classify(0x20), Class::Key(49));
        assert_eq!(classify(0xAD), Class::Other, "volume mute");
    }

    #[test]
    fn the_map_is_one_to_one() {
        for (vk, code) in KEY_MAP.iter().chain(OEM_MAP.iter()) {
            assert_eq!(virtual_key(*code), Some(*vk));
            assert_eq!(classify(*vk), Class::Key(*code));
        }
    }

    #[test]
    fn only_the_shortcut_key_and_escape_keep_their_identity() {
        let mut state = HookState::default();
        let space = Filter { shortcut_key: Some(49), capturing: false };
        assert_eq!(
            state.feed(key(0x20, true), space),
            Some(KeyInput::Down { code: 49, modifiers: Modifiers::NONE, repeat: false })
        );
        assert_eq!(
            state.feed(key(0x41, true), space),
            Some(KeyInput::Down { code: OTHER_KEY, modifiers: Modifiers::NONE, repeat: false })
        );
        assert_eq!(
            state.feed(key(VK_F18, true), space),
            Some(KeyInput::Down { code: OTHER_KEY, modifiers: Modifiers::NONE, repeat: true }),
            "a second unknown key looks like the same anonymous key"
        );
        assert_eq!(
            state.feed(key(VK_ESCAPE, true), space),
            Some(KeyInput::Down { code: KEY_ESCAPE, modifiers: Modifiers::NONE, repeat: false })
        );
    }

    #[test]
    fn capturing_lets_the_next_key_through() {
        let mut state = HookState::default();
        let capture = Filter { shortcut_key: None, capturing: true };
        assert_eq!(
            state.feed(key(0x4B, true), capture),
            Some(KeyInput::Down { code: 40, modifiers: Modifiers::NONE, repeat: false })
        );
        assert_eq!(
            state.feed(key(0xAD, true), capture),
            Some(KeyInput::Down { code: OTHER_KEY, modifiers: Modifiers::NONE, repeat: false }),
            "unmapped keys stay anonymous even then"
        );
    }

    #[test]
    fn held_keys_report_autorepeat_and_modifiers_ride_along() {
        let mut state = HookState::default();
        assert_eq!(
            state.feed(key(0xA2, true), F18_ONLY),
            Some(KeyInput::Flags { modifiers: Modifiers { control: true, ..Modifiers::NONE } })
        );
        let ctrl = Modifiers { control: true, ..Modifiers::NONE };
        assert_eq!(
            state.feed(key(VK_F18, true), F18_ONLY),
            Some(KeyInput::Down { code: KEY_F18, modifiers: ctrl, repeat: false })
        );
        assert_eq!(
            state.feed(key(VK_F18, true), F18_ONLY),
            Some(KeyInput::Down { code: KEY_F18, modifiers: ctrl, repeat: true })
        );
        assert_eq!(state.feed(key(VK_F18, false), F18_ONLY), Some(KeyInput::Up { code: KEY_F18, modifiers: ctrl }));
        assert_eq!(state.feed(key(0xA2, false), F18_ONLY), Some(KeyInput::Flags { modifiers: Modifiers::NONE }));
    }

    #[test]
    fn our_own_events_and_the_altgr_control_are_ignored() {
        let mut state = HookState::default();
        assert_eq!(state.feed(RawKey { vk: VK_F18, scan: 0, down: true, ours: true }, F18_ONLY), None);
        assert_eq!(
            state.feed(RawKey { vk: VK_LCONTROL, scan: ALTGR_FAKE_CONTROL_SCAN, down: true, ours: false }, F18_ONLY),
            None
        );
        assert_eq!(
            state.feed(key(0xA5, true), F18_ONLY),
            Some(KeyInput::Flags { modifiers: Modifiers { option: true, ..Modifiers::NONE } }),
            "AltGr reads as Alt alone"
        );
    }

    #[test]
    fn a_mouse_matters_only_with_a_modifier_and_drags_report_once() {
        let mut state = HookState::default();
        assert_eq!(state.feed_mouse(RawMouse::ButtonDown), None);
        assert_eq!(state.feed_mouse(RawMouse::Move), None);
        assert_eq!(state.feed_mouse(RawMouse::ButtonUp), None);
        state.feed(key(0xA2, true), F18_ONLY);
        let ctrl = Modifiers { control: true, ..Modifiers::NONE };
        assert_eq!(state.feed_mouse(RawMouse::Move), None, "a move without a button is no drag");
        assert_eq!(state.feed_mouse(RawMouse::ButtonDown), Some(KeyInput::Mouse { modifiers: ctrl, drag: false }));
        assert_eq!(state.feed_mouse(RawMouse::Move), Some(KeyInput::Mouse { modifiers: ctrl, drag: true }));
        assert_eq!(state.feed_mouse(RawMouse::Move), None);
        assert_eq!(state.feed_mouse(RawMouse::ButtonUp), None);
    }

    #[test]
    fn a_missed_button_release_does_not_turn_later_moves_into_drags() {
        let mut state = HookState::default();
        state.feed_mouse(RawMouse::ButtonDown);
        state.feed(key(0xA2, true), F18_ONLY);
        let held = sides_from(|vk| vk == 0xA2);
        let mut dragging = state.clone();
        dragging.reconcile(held, true, |_| true);
        assert!(dragging.feed_mouse(RawMouse::Move).is_some(), "a button still down is a drag");
        state.reconcile(held, false, |_| true);
        assert_eq!(state.feed_mouse(RawMouse::Move), None);
    }

    #[test]
    fn the_mask_key_covers_alt_and_windows_shortcuts_only() {
        let ctrl_win = Modifiers { control: true, command: true, ..Modifiers::NONE };
        let alt = Modifiers { option: true, ..Modifiers::NONE };
        let ctrl_shift = Modifiers { control: true, shift: true, ..Modifiers::NONE };
        assert!(needs_mask(ctrl_win, ctrl_win, true));
        assert!(needs_mask(alt, alt, true));
        assert!(!needs_mask(alt, alt, false), "Alt+Space types a key, so the app sees no bare Alt");
        assert!(!needs_mask(ctrl_shift, ctrl_shift, true));
        assert!(!needs_mask(Modifiers { control: true, ..Modifiers::NONE }, ctrl_win, true));
    }

    #[test]
    fn altgrs_fake_left_control_is_never_taken_for_a_held_control() {
        let altgr = |vk| vk == VK_RMENU || vk == VK_LCONTROL;
        assert_eq!(HookState::with_sides(sides_from(altgr)).modifiers(), Modifiers { option: true, ..Modifiers::NONE });
        let mut state = HookState::default();
        state.feed(key(VK_RMENU, true), F18_ONLY);
        assert!(!state.reconcile(sides_from(altgr), false, |_| true), "an Alt hold with AltGr stays as it is");
        let mut real = HookState::default();
        real.feed(key(VK_LCONTROL, true), F18_ONLY);
        real.feed(key(VK_RMENU, true), F18_ONLY);
        assert!(!real.reconcile(sides_from(altgr), false, |_| true), "a Left Control the hook saw is kept");
        assert!(real.reconcile(sides_from(|vk| vk == VK_RMENU), false, |_| true), "its missed release is taken");
        assert_eq!(real.modifiers(), Modifiers { option: true, ..Modifiers::NONE });
    }

    #[test]
    fn a_gap_with_missed_releases_is_reconciled_from_the_physical_keys() {
        let mut state = HookState::default();
        state.feed(key(0xA0, true), F18_ONLY);
        state.feed(key(VK_F18, true), F18_ONLY);
        assert!(!state.reconcile(sides_from(|vk| vk == 0xA0), false, |_| true), "nothing missed");
        assert!(state.reconcile(0, false, |_| false), "Shift and F18 went up unseen");
        assert_eq!(state.modifiers(), Modifiers::NONE);
        assert_eq!(
            state.feed(key(VK_F18, true), F18_ONLY),
            Some(KeyInput::Down { code: KEY_F18, modifiers: Modifiers::NONE, repeat: false }),
            "a new press, not a repeat"
        );
    }

    #[test]
    fn a_right_side_key_held_at_the_start_is_released_by_its_own_key_up() {
        let mut state = HookState::with_sides(sides_from(|vk| vk == 0xA3));
        assert_eq!(state.modifiers(), Modifiers { control: true, ..Modifiers::NONE });
        assert_eq!(state.feed(key(0xA3, false), F18_ONLY), Some(KeyInput::Flags { modifiers: Modifiers::NONE }));
    }

    #[test]
    fn releasing_one_side_keeps_a_modifier_held_on_the_other() {
        let mut state = HookState::default();
        state.feed(key(0xA2, true), F18_ONLY);
        state.feed(key(0xA3, true), F18_ONLY);
        state.feed(key(0x5B, true), F18_ONLY);
        let both = Modifiers { control: true, command: true, ..Modifiers::NONE };
        assert_eq!(
            state.feed(key(0xA2, false), F18_ONLY),
            Some(KeyInput::Flags { modifiers: both }),
            "Right Ctrl still down"
        );
        let win = Modifiers { command: true, ..Modifiers::NONE };
        assert_eq!(state.feed(key(0xA3, false), F18_ONLY), Some(KeyInput::Flags { modifiers: win }));
    }

    proptest! {
        /// Whatever is typed, no key outside the filter ever reaches the
        /// engine with its own code.
        #[test]
        fn no_other_key_code_leaks(
            events in proptest::collection::vec((0u32..256, any::<bool>()), 0..200),
            shortcut in proptest::option::of(0u16..128),
        ) {
            let filter = Filter { shortcut_key: shortcut, capturing: false };
            let mut state = HookState::default();
            for (vk, down) in events {
                match state.feed(key(vk, down), filter) {
                    Some(KeyInput::Down { code, .. } | KeyInput::Up { code, .. }) => {
                        prop_assert!(code == OTHER_KEY || code == KEY_ESCAPE || Some(code) == shortcut);
                    }
                    Some(KeyInput::Flags { .. }) => prop_assert!(matches!(classify(vk), Class::Modifier)),
                    Some(KeyInput::Mouse { .. }) => prop_assert!(false, "a key became a mouse event"),
                    None => prop_assert!(false, "a user event was dropped"),
                }
            }
        }
    }
}

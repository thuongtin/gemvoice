//! Plan a single input batch and, on short delivery, only the releases
//! corresponding to keys GemVoice actually pressed.
use std::time::Duration;

pub(super) const MODIFIER_WAIT_LIMIT: Duration = Duration::from_secs(2);
pub(super) const MARKERS: [&str; 4] = [
    "CanIncludeInClipboardHistory",
    "CanUploadToCloudClipboard",
    "ExcludeClipboardContentFromMonitorProcessing",
    "GemVoiceTransientDictation",
];

pub(super) const LEGACY_MARKER: &str = "Clipboard Viewer Ignore";

pub(super) fn terminal(application: &str) -> bool {
    let name = application.to_ascii_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    match stem {
        "javaw" | "java" => false,
        "windowsterminal" | "wezterm-gui" | "alacritty" | "mintty" => true,
        _ => stem.starts_with("conemu"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Key {
    Control,
    Shift,
    V,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stroke {
    pub key: Key,
    pub up: bool,
}

pub(super) fn control_chord(control_held: bool, shift: bool) -> Vec<Stroke> {
    let keys = [(!control_held).then_some(Key::Control), shift.then_some(Key::Shift), Some(Key::V)];
    let down = keys.into_iter().flatten().map(|key| Stroke { key, up: false });
    down.clone().chain(down.rev().map(|s| Stroke { up: true, ..s })).collect()
}

pub(super) fn keystroke_refused(batch: &[Stroke], sent: usize) -> Option<Vec<Stroke>> {
    if sent == batch.len() {
        return None;
    }
    let mut held = Vec::new();
    for s in batch.iter().take(sent) {
        if s.up {
            held.pop();
        } else {
            held.push(Stroke { up: true, ..*s });
        }
    }
    held.reverse();
    Some(held)
}

/// The clock is injected so tests can check timeouts without sleeping.
pub(super) fn wait_for_modifiers(
    mut held: impl FnMut() -> bool,
    mut elapsed: impl FnMut() -> Duration,
    mut pause: impl FnMut(Duration),
) -> bool {
    while held() {
        let left = MODIFIER_WAIT_LIMIT.saturating_sub(elapsed());
        if left.is_zero() {
            return false;
        }
        pause(left.min(Duration::from_millis(10)));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::cell::Cell;

    #[test]
    fn terminals_except_java_and_normal_editors() {
        for exe in ["WindowsTerminal.exe", "wezterm-gui", "Alacritty.exe", "mintty", "ConEmu64.exe"] {
            assert!(terminal(exe));
        }
        for exe in ["javaw.exe", "JAVA", "Code.exe", "chrome", ""] {
            assert!(!terminal(exe));
        }
        assert_eq!(MARKERS.len(), 4);
        assert!(!MARKERS.contains(&LEGACY_MARKER));
        assert!(MARKERS.iter().all(|s| !s.contains('\0') && !s.is_empty()));
    }

    proptest! {
        #[test]
        fn all_partial_writes_balance_only_our_keys(ctrl: bool, shifted: bool, count in 0usize..7) {
            let batch = control_chord(ctrl, shifted);
            prop_assert_eq!(batch.len(), 2 + 2 * usize::from(!ctrl) + 2 * usize::from(shifted));
            prop_assert_eq!(batch.iter().any(|s| s.key == Key::Control), !ctrl);
            prop_assert_eq!(batch.iter().any(|s| s.key == Key::Shift), shifted);
            prop_assert_eq!(batch[batch.len()/2-1], Stroke { key: Key::V, up: false });
            let sent = count.min(batch.len());
            let cleanup = keystroke_refused(&batch, sent);
            prop_assert_eq!(cleanup.is_none(), sent == batch.len());
            let mut down = Vec::new();
            for s in batch[..sent].iter().copied().chain(cleanup.unwrap_or_default()) {
                if s.up { prop_assert_eq!(down.pop(), Some(s.key)); } else { down.push(s.key); }
            }
            prop_assert!(down.is_empty());
        }

        #[test]
        fn modifier_wait_is_bounded(ms in 0..5000u64) {
            let clock = Cell::new(Duration::ZERO);
            let ok = wait_for_modifiers(|| clock.get() < Duration::from_millis(ms), || clock.get(), |d| clock.set(clock.get()+d));
            prop_assert_eq!(ok, ms <= 2000);
            prop_assert!(clock.get() <= MODIFIER_WAIT_LIMIT);
        }
    }
}

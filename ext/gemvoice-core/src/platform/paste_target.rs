//! Pure Windows target policy. Callers pass a process basename, not a title.

pub(super) fn is_edit(class: &str) -> bool {
    class.eq_ignore_ascii_case("Edit") || class.to_ascii_lowercase().starts_with("richedit")
}

pub(super) fn is_shell_target(class: &str, application: &str, focus_class: &str) -> bool {
    !is_edit(focus_class)
        && matches!(application.to_ascii_lowercase().as_str(), "explorer" | "explorer.exe")
        && ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "TopLevelWindowForOverflowXamlIsland"]
            .iter()
            .any(|shell| shell.eq_ignore_ascii_case(class))
}

/// UIA control type IDs. Keep the decision independent of COM for tests.
pub(super) const EDIT: i32 = 50004;
pub(super) const GROUP: i32 = 50026;
pub(super) const DOCUMENT: i32 = 50030;
const COMBO_BOX: i32 = 50003;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Input {
    pub kind: i32,
    pub enabled: bool,
    /// None means the provider does not expose this pattern.
    pub value_read_only: Option<bool>,
    pub text_read_only: Option<bool>,
    pub text_edit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Access {
    Writable,
    ReadOnly,
    Unsupported,
}

pub(super) fn console_or_remote(application: &str, class: &str) -> bool {
    let name = application.to_ascii_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    super::chord::terminal(application)
        || matches!(stem, "cmd" | "powershell" | "pwsh" | "mstsc" | "msrdc")
        || class.eq_ignore_ascii_case("ConsoleWindowClass")
        || class.eq_ignore_ascii_case("CASCADIA_HOSTING_WINDOW_CLASS")
}

impl Input {
    pub(super) fn access(self, console_or_remote: bool) -> Access {
        if !self.enabled {
            return Access::Unsupported;
        }
        // Button, CheckBox, Hyperlink, Image, ListItem, MenuItem, RadioButton,
        // Slider, TabItem, ToolBar and TreeItem are never input surfaces.
        if matches!(self.kind, 50000 | 50002 | 50005 | 50006 | 50007 | 50011 | 50013 | 50015 | 50019 | 50021 | 50024) {
            return Access::Unsupported;
        }
        // Firefox contenteditable can be a Group without TextEdit.
        // Only an explicitly writable text range identifies a Group editor.
        if self.kind == GROUP {
            return match self.text_read_only {
                None => Access::Unsupported,
                Some(false) if self.value_read_only != Some(true) => Access::Writable,
                Some(_) => Access::ReadOnly,
            };
        }
        if self.value_read_only == Some(true) || self.text_read_only == Some(true) {
            return Access::ReadOnly;
        }
        // Limit the process/class exception to the terminal or remote canvas
        // (Text, Custom, Document, Window, Pane), not its settings or toolbar.
        let canvas = console_or_remote && matches!(self.kind, 50020 | 50025 | DOCUMENT | 50032 | 50033);
        let writable = match self.kind {
            EDIT => true,
            COMBO_BOX => self.value_read_only == Some(false),
            // A browser page can be a Document with no ValuePattern.
            DOCUMENT => {
                self.value_read_only == Some(false) || self.text_read_only == Some(false) || self.text_edit || canvas
            }
            _ => self.text_edit || canvas,
        };
        if writable { Access::Writable } else { Access::Unsupported }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn only_shell_surfaces_are_blocked() {
        for class in
            ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "TopLevelWindowForOverflowXamlIsland"]
        {
            assert!(is_shell_target(class, "EXPLORER.EXE", "Desktop"));
            assert!(!is_shell_target(class, "other.exe", ""));
            assert!(!is_shell_target(class, "explorer.exe", "Edit"));
        }
        assert!(!is_shell_target("CabinetWClass", "explorer.exe", ""));
    }

    #[test]
    fn edge_requires_a_writable_field_not_just_an_identity() {
        let input = Input { kind: EDIT, enabled: true, ..Input::default() };
        let document = Input { kind: DOCUMENT, ..input };
        let combo = Input { kind: COMBO_BOX, ..input };
        let group = Input { kind: GROUP, ..input };
        assert_eq!(input.access(false), Access::Writable);
        assert_eq!(Input { value_read_only: Some(false), ..input }.access(false), Access::Writable);
        assert_eq!(Input { text_read_only: Some(false), ..document }.access(false), Access::Writable);
        assert_eq!(Input { text_edit: true, text_read_only: Some(false), ..group }.access(false), Access::Writable);
        assert_eq!(Input { value_read_only: Some(false), ..combo }.access(false), Access::Writable);
        assert_eq!(Input { text_read_only: Some(true), text_edit: true, ..document }.access(false), Access::ReadOnly);
        assert_eq!(Input { value_read_only: Some(true), ..combo }.access(false), Access::ReadOnly);
        for field in [document, group, combo, Input { text_edit: true, ..combo }] {
            assert_eq!(field.access(false), Access::Unsupported);
        }
        for kind in [50000, 50002, 50005, 50006, 50007, 50011, 50013, 50015, 50019, 50021, 50024] {
            let button = Input { kind, ..input };
            assert_eq!(button.access(false), Access::Unsupported);
            assert_eq!(button.access(true), Access::Unsupported);
        }
    }

    #[test]
    fn firefox_contenteditable_group_requires_writable_text() {
        let group = Input { kind: GROUP, enabled: true, ..Input::default() };
        let editor = Input { text_read_only: Some(false), ..group };
        assert_eq!(editor.access(false), Access::Writable);
        assert_eq!(Input { text_read_only: Some(true), ..group }.access(false), Access::ReadOnly);
        assert_eq!(group.access(false), Access::Unsupported);
        assert_eq!(Input { text_edit: true, ..group }.access(false), Access::Unsupported);
        assert_eq!(Input { enabled: false, ..editor }.access(false), Access::Unsupported);
        assert_eq!(Input { kind: 50000, ..editor }.access(false), Access::Unsupported);
        assert_eq!(Input { value_read_only: Some(true), ..editor }.access(false), Access::ReadOnly);
    }

    #[test]
    fn only_known_console_and_remote_canvases_bypass_missing_editor_patterns() {
        let pane = Input { kind: 50033, enabled: true, ..Input::default() };
        for app in [
            "WindowsTerminal.exe",
            "wezterm-gui",
            "alacritty",
            "mintty",
            "ConEmu64.exe",
            "cmd",
            "powershell.exe",
            "pwsh",
            "mstsc.exe",
            "msrdc",
        ] {
            assert_eq!(pane.access(console_or_remote(app, "window")), Access::Writable);
        }
        for class in ["ConsoleWindowClass", "CASCADIA_HOSTING_WINDOW_CLASS"] {
            assert_eq!(pane.access(console_or_remote("other.exe", class)), Access::Writable);
        }
        for app in ["msedge.exe", "cmd.exe.bak", "msrdc-helper.exe", "powershell_ise.exe"] {
            assert_eq!(pane.access(console_or_remote(app, "window")), Access::Unsupported);
        }
    }

    proptest! {
        #[test]
        fn missing_or_mixed_group_text_is_not_writable(text_edit: bool, canvas: bool, value in proptest::option::of(any::<bool>())) {
            let group = Input {
                kind: GROUP, enabled: true, text_edit, value_read_only: value,
                text_read_only: None,
            };
            prop_assert_eq!(group.access(canvas), Access::Unsupported);
        }

        #[test]
        fn disabled_or_read_only_never_receives_a_chord(kind in 50000..50041i32, canvas: bool, text_edit: bool) {
            let field = Input { kind, text_edit, ..Input::default() };
            prop_assert_eq!(field.access(canvas), Access::Unsupported);
            for field in [Input { enabled: true, value_read_only: Some(true), ..field },
                          Input { enabled: true, text_read_only: Some(true), ..field }] {
                prop_assert_ne!(field.access(canvas), Access::Writable);
            }
        }

        #[test]
        fn a_runtime_id_alone_does_not_establish_editability(kind in 50000..50041i32) {
            let field = Input { kind, enabled: true, ..Input::default() };
            prop_assert_eq!(field.access(false) == Access::Writable, kind == EDIT);
        }

        #[test]
        fn desktop_rename_is_not_a_shell_paste(suffix in "[A-Za-z0-9]{0,20}") {
            let class = format!("RichEdit{suffix}");
            prop_assert!(!is_shell_target("workerw", "Explorer", &class));
        }
    }
}

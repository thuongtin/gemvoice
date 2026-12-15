//! Pure Windows target policy. Callers pass a process basename, not a title.

pub(super) fn is_edit(class: &str) -> bool {
    class.eq_ignore_ascii_case("Edit") || class.to_ascii_lowercase().starts_with("richedit")
}

const SHELL_CLASSES: [&str; 5] =
    ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "TopLevelWindowForOverflowXamlIsland"];

pub(super) fn is_shell_class(class: &str) -> bool {
    SHELL_CLASSES.iter().any(|shell| shell.eq_ignore_ascii_case(class))
}

pub(super) fn is_shell_target(class: &str, application: &str, focus_class: &str) -> bool {
    is_shell_class(class)
        && matches!(application.to_ascii_lowercase().as_str(), "explorer" | "explorer.exe")
        && !is_edit(focus_class)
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

    proptest! {
        #[test]
        fn only_explorer_shell_classes_are_skipped(index in 0..SHELL_CLASSES.len(), suffix in "[a-z]{1,12}") {
            let class = SHELL_CLASSES[index].to_ascii_lowercase();
            prop_assert!(is_shell_class(&class));
            let different_class = format!("{class}{suffix}");
            prop_assert!(!is_shell_class(&different_class));
            prop_assert!(is_shell_target(&class, "Explorer", "Other"));
            let other_app = format!("explorer-{suffix}.exe");
            prop_assert!(!is_shell_target(&class, &other_app, "Other"));
            prop_assert!(is_edit("eDiT"));
            let not_edit = format!("Edit{suffix}");
            prop_assert!(!is_edit(&not_edit));
        }

        #[test]
        fn desktop_rename_is_not_a_shell_paste(suffix in "[A-Za-z0-9]{0,20}") {
            let class = format!("RichEdit{suffix}");
            prop_assert!(!is_shell_target("workerw", "Explorer", &class));
        }
    }
}

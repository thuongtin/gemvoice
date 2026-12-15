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
        fn desktop_rename_is_not_a_shell_paste(suffix in "[A-Za-z0-9]{0,20}") {
            let class = format!("RichEdit{suffix}");
            prop_assert!(!is_shell_target("workerw", "Explorer", &class));
        }
    }
}

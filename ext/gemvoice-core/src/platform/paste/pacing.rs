use std::time::Duration;

const LOCAL_GAP: Duration = Duration::from_millis(3);
const REMOTE_GAP: Duration = Duration::from_millis(15);

pub(super) fn paced_typing(bundle: &str) -> bool {
    matches!(bundle.to_ascii_lowercase().as_str(), "com.microsoft.rdc.macos" | "com.microsoft.windowsapp")
}

pub(super) fn gap(bundle: &str) -> Duration {
    let id = bundle.to_ascii_lowercase();
    if id.is_empty()
        || paced_typing(&id)
        || [
            "com.microsoft.rdc",
            "com.philandro.anydesk",
            "com.realvnc.",
            "com.apple.screensharing",
            "com.google.chrome.app.",
            "com.jumpdesktop.",
            "com.p5sys.jump",
            "parsec",
            "com.vmware.",
            "com.omnissa.",
            "com.parallels.",
            "com.utmapp.",
            "org.virtualbox.",
            "com.citrix.",
            "com.teamviewer.",
            "tv.parsec.",
            "com.splashtop.",
            "com.moonlight-stream.",
        ]
        .iter()
        .any(|p| id.starts_with(p))
    {
        REMOTE_GAP
    } else {
        LOCAL_GAP
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn unknown_and_remote_clients_are_conservative() {
        for id in [
            "",
            "com.apple.ScreenSharing",
            "com.google.chrome.app.fixture",
            "com.realvnc.viewer",
            "com.jumpdesktop.connect",
            "com.p5sys.jump.mac",
            "parsec.client",
            "com.philandro.anydesk",
            "com.microsoft.rdc.macos",
            "com.microsoft.windowsapp",
        ] {
            assert_eq!(gap(id), REMOTE_GAP);
        }
        assert!(paced_typing("com.microsoft.WindowsApp"));
        assert!(!paced_typing("com.apple.ScreenSharing"));
    }

    proptest! {
        #[test]
        fn match_namespaces_not_lookalikes(suffix in "[a-z]{1,20}") {
            let remote = format!("com.VMware.{suffix}");
            let local = format!("com.vmwarex.{suffix}");
            prop_assert_eq!(gap(&remote), REMOTE_GAP);
            prop_assert_eq!(gap(&local), LOCAL_GAP);
        }
    }
}

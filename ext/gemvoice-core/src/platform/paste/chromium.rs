//! Inspect the installed framework, not the marketing version of the app.
use std::path::{Path, PathBuf};
use std::sync::Mutex;

fn affected(version: &str) -> bool {
    let mut parts = version.split('.');
    matches!(parts.next(), Some("155" | "156"))
        && (0..3).all(|_| {
            parts
                .next()
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u32>().is_ok())
        })
        && parts.next().is_none()
}

fn scan(bundle: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(bundle.join("Contents/Frameworks")) else { return false };
    entries.flatten().any(|entry| {
        entry.file_name().to_string_lossy().ends_with("Framework.framework")
            && std::fs::read_dir(entry.path().join("Versions")).is_ok_and(|versions| {
                versions.flatten().any(|v| affected(&v.file_name().to_string_lossy()) && v.path().is_dir())
            })
    })
}

#[derive(Default)]
pub(super) struct Cache(Mutex<Option<(i32, PathBuf, bool)>>);

impl Cache {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub fn needs_typing(&self, pid: i32, bundle: &Path) -> bool {
        let mut cached = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((id, path, answer)) = &*cached
            && *id == pid
            && path == bundle
        {
            return *answer;
        }
        let answer = scan(bundle);
        *cached = (pid > 0).then(|| (pid, bundle.to_owned(), answer));
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn cached_by_process_and_bundle_with_staged_upgrades() {
        let dir = tempfile::tempdir().unwrap();
        let versions = dir.path().join("Contents/Frameworks/Browser Framework.framework/Versions");
        let cache = Cache::new();
        for name in ["A", "Current", "155.1", "156.0.0.0.0", "157.0.1.1", "155.0.x.1"] {
            std::fs::create_dir_all(versions.join(name)).unwrap();
        }
        assert!(!cache.needs_typing(1, dir.path()));
        std::fs::create_dir_all(versions.join("156.0.1.2")).unwrap();
        assert!(!cache.needs_typing(1, dir.path()));
        assert!(cache.needs_typing(2, dir.path()));
        assert!(!cache.needs_typing(2, &versions));
    }

    proptest! {
        #[test]
        fn only_two_majors(major in 150..160u32, patch: u32) {
            let version = format!("{major}.0.1.{patch}");
            prop_assert_eq!(affected(&version), (155..=156).contains(&major));
        }
    }
}

//! Clearing the program folder during `--uninstall`, by the uninstaller
//! itself, so it can say truthfully whether the folder is gone.
//!
//! A running program file can be renamed but not deleted, and a file whose
//! process just ended can stay delete-pending for a few seconds (a scanner
//! still holds it: 0.2.3 left `nsh\`, the folder and the entry behind that
//! way). So each program item is moved, whole, into a trash folder on the
//! same volume (`nsh\` first, `GemVoice.exe` last), each move retried until
//! a deadline; then the folder is removed when it is empty. When anything
//! is still held at the deadline, every moved item goes back (retried for a
//! few more seconds), so the copy stays complete and its uninstall entry can
//! run again. The trash folder goes after this process has ended.

use std::io;
use std::path::{Path, PathBuf};

/// What Setup and updates put in the program folder, in the order they
/// move: the running program last, so a failure before it keeps a copy that
/// still runs.
pub const ITEMS: [&str; 3] = ["nsh", "Uninstall.exe", "GemVoice.exe"];
/// Rounds of putting moved items back, each after a pause.
pub const RESTORE_TRIES: u32 = 20;

/// The file operations the clearing needs (real ones, or a test's).
pub trait Files {
    /// Whether a path exists; `None` when it cannot be told (access denied,
    /// a sharing error): only a definite "not found" counts as gone.
    fn exists(&self, path: &Path) -> Option<bool>;
    /// Moves a file or folder (same volume).
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// Removes a folder only when it is empty.
    fn remove_empty_dir(&self, path: &Path) -> io::Result<()>;
    /// Whether a folder holds anything; `None` when it cannot be listed.
    fn has_entries(&self, path: &Path) -> Option<bool>;
}

/// The real file system.
pub struct Disk;

impl Files for Disk {
    fn exists(&self, path: &Path) -> Option<bool> {
        match path.symlink_metadata() {
            Ok(_) => Some(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(false),
            Err(_) => None,
        }
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }
    fn remove_empty_dir(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_dir(path)
    }
    fn has_entries(&self, path: &Path) -> Option<bool> {
        std::fs::read_dir(path).ok().map(|mut d| d.next().is_some())
    }
}

/// How the clearing ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cleared {
    /// Every program item is in the trash; `folder_kept` when the folder
    /// stays because it holds files that are not the app's.
    Done { folder_kept: bool },
    /// `blocked` (an item of [`ITEMS`] or `"folder"`) was still held at the
    /// deadline. Everything moved went back unless `restored` is false.
    Incomplete { blocked: &'static str, restored: bool },
}

/// Moves the program items of `folder` into `trash` and removes `folder`.
/// `wait` is called after each failed attempt: it pauses and says whether
/// to try again (false once the deadline has passed). `pause` waits between
/// two rounds of putting items back.
pub fn clear(
    files: &impl Files,
    folder: &Path,
    trash: &Path,
    mut wait: impl FnMut() -> bool,
    mut pause: impl FnMut(),
) -> Cleared {
    let mut moved: Vec<&'static str> = Vec::new();
    for item in ITEMS {
        let (from, to) = (folder.join(item), trash.join(item));
        while files.exists(&from) != Some(false) {
            if files.rename(&from, &to).is_ok() {
                moved.push(item);
                break;
            }
            if !wait() {
                return Cleared::Incomplete {
                    blocked: item,
                    restored: put_back(files, folder, trash, &moved, &mut pause),
                };
            }
        }
    }
    loop {
        if files.exists(folder) == Some(false) || files.remove_empty_dir(folder).is_ok() {
            return Cleared::Done { folder_kept: false };
        }
        // Files that are not the app's keep the folder; a folder that cannot
        // be listed is still held, and is waited for.
        if files.has_entries(folder) == Some(true) {
            return Cleared::Done { folder_kept: true };
        }
        if !wait() {
            return Cleared::Incomplete {
                blocked: "folder",
                restored: put_back(files, folder, trash, &moved, &mut pause),
            };
        }
    }
}

/// Moves `moved` back from `trash` into `folder`, up to [`RESTORE_TRIES`]
/// rounds; whether all of them went.
fn put_back(files: &impl Files, folder: &Path, trash: &Path, moved: &[&str], pause: &mut impl FnMut()) -> bool {
    let mut left: Vec<&str> = moved.iter().rev().copied().collect();
    for round in 0..RESTORE_TRIES {
        if round > 0 {
            pause();
        }
        left.retain(|item| files.rename(&trash.join(item), &folder.join(item)).is_err());
        if left.is_empty() {
            return true;
        }
    }
    false
}

/// Where the trash folder goes: in `temp` when it is on the folder's volume
/// (a move cannot cross volumes), else beside the folder.
pub fn trash_dir(folder: &Path, temp: &Path, same_volume: bool, unique: &str) -> PathBuf {
    let name = format!("GemVoice-uninstall-{unique}");
    match folder.parent() {
        Some(parent) if !same_volume => parent.join(format!(".{name}")),
        _ => temp.join(name),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    use super::*;

    /// Paths that exist, and paths that refuse to move or go (held open).
    #[derive(Default)]
    struct Fake {
        paths: RefCell<BTreeSet<PathBuf>>,
        held: RefCell<BTreeSet<PathBuf>>,
        unlistable: RefCell<BTreeSet<PathBuf>>,
    }

    impl Fake {
        fn with(paths: &[&str]) -> Self {
            let fake = Fake::default();
            fake.paths.borrow_mut().extend(paths.iter().map(PathBuf::from));
            fake
        }
        fn hold(&self, path: &str) {
            self.held.borrow_mut().insert(PathBuf::from(path));
        }
        fn release(&self) {
            self.held.borrow_mut().clear();
        }
        fn has(&self, path: &str) -> bool {
            self.paths.borrow().contains(Path::new(path))
        }
    }

    impl Files for Fake {
        fn exists(&self, path: &Path) -> Option<bool> {
            if self.unlistable.borrow().contains(path) {
                return None;
            }
            Some(self.paths.borrow().contains(path))
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            if self.held.borrow().contains(from) || !self.paths.borrow_mut().remove(from) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.paths.borrow_mut().insert(to.to_path_buf());
            Ok(())
        }
        fn remove_empty_dir(&self, path: &Path) -> io::Result<()> {
            if self.held.borrow().contains(path) || self.has_entries(path) != Some(false) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.paths.borrow_mut().remove(path);
            Ok(())
        }
        fn has_entries(&self, path: &Path) -> Option<bool> {
            if self.unlistable.borrow().contains(path) {
                return None;
            }
            Some(self.paths.borrow().iter().any(|p| p.parent() == Some(path)))
        }
    }

    const F: &str = r"C:\P\GemVoice";
    const T: &str = r"C:\T\GemVoice-uninstall-1";

    fn installed() -> Fake {
        Fake::with(&[F, r"C:\P\GemVoice\GemVoice.exe", r"C:\P\GemVoice\nsh"])
    }

    #[test]
    fn everything_moves_and_the_folder_goes() {
        let fake = installed();
        assert_eq!(
            clear(&fake, Path::new(F), Path::new(T), || panic!("nothing waits"), || ()),
            Cleared::Done { folder_kept: false }
        );
        assert!(!fake.has(F));
        assert!(fake.has(r"C:\T\GemVoice-uninstall-1\GemVoice.exe") && fake.has(r"C:\T\GemVoice-uninstall-1\nsh"));
    }

    #[test]
    fn a_file_held_for_a_moment_is_waited_for() {
        let fake = installed();
        fake.hold(r"C:\P\GemVoice\GemVoice.exe");
        let mut waits = 0;
        let cleared = clear(
            &fake,
            Path::new(F),
            Path::new(T),
            || {
                waits += 1;
                if waits == 3 {
                    fake.release();
                }
                true
            },
            || (),
        );
        assert_eq!(cleared, Cleared::Done { folder_kept: false });
        assert_eq!(waits, 3);
        assert!(!fake.has(F));
    }

    #[test]
    fn held_past_the_deadline_everything_goes_back() {
        for (held, blocked) in
            [(r"C:\P\GemVoice\nsh", "nsh"), (r"C:\P\GemVoice\GemVoice.exe", "GemVoice.exe"), (F, "folder")]
        {
            let fake = installed();
            fake.hold(held);
            let mut waits = 0;
            let cleared = clear(
                &fake,
                Path::new(F),
                Path::new(T),
                || {
                    waits += 1;
                    waits < 5
                },
                || (),
            );
            assert_eq!(cleared, Cleared::Incomplete { blocked, restored: true }, "{held}");
            for path in [F, r"C:\P\GemVoice\GemVoice.exe", r"C:\P\GemVoice\nsh"] {
                assert!(fake.has(path), "{path} is back, so the uninstall can run again");
            }
            assert!(!fake.has(r"C:\T\GemVoice-uninstall-1\nsh"));
        }
    }

    #[test]
    fn other_files_keep_the_folder_but_the_app_is_gone() {
        let fake = installed();
        fake.paths.borrow_mut().insert(PathBuf::from(r"C:\P\GemVoice\notes.txt"));
        assert_eq!(clear(&fake, Path::new(F), Path::new(T), || false, || ()), Cleared::Done { folder_kept: true });
        assert!(fake.has(r"C:\P\GemVoice\notes.txt") && !fake.has(r"C:\P\GemVoice\GemVoice.exe"));
    }

    #[test]
    fn a_folder_that_cannot_be_listed_is_waited_for_not_taken_as_kept() {
        let fake = installed();
        fake.hold(F);
        fake.unlistable.borrow_mut().insert(PathBuf::from(F));
        let cleared = clear(&fake, Path::new(F), Path::new(T), || false, || ());
        assert_eq!(cleared, Cleared::Incomplete { blocked: "folder", restored: true });
        assert!(fake.has(r"C:\P\GemVoice\GemVoice.exe"));
    }

    #[test]
    fn an_item_that_cannot_be_checked_is_held_not_gone() {
        let fake = installed();
        let nsh = r"C:\P\GemVoice\nsh";
        fake.hold(nsh);
        fake.unlistable.borrow_mut().insert(PathBuf::from(nsh));
        let cleared = clear(&fake, Path::new(F), Path::new(T), || false, || ());
        assert_eq!(cleared, Cleared::Incomplete { blocked: "nsh", restored: true });
        assert!(fake.has(r"C:\P\GemVoice\GemVoice.exe") && fake.has(nsh));
    }

    #[test]
    fn putting_back_retries_a_moment_then_says_so() {
        let fake = installed();
        fake.hold(F);
        let trash_exe = r"C:\T\GemVoice-uninstall-1\GemVoice.exe";
        let mut waits = 0;
        let mut pauses = 0;
        let cleared = clear(
            &fake,
            Path::new(F),
            Path::new(T),
            || {
                waits += 1;
                // At the deadline a scanner opens the moved program.
                if waits == 2 {
                    fake.hold(trash_exe);
                }
                waits < 2
            },
            || {
                pauses += 1;
                if pauses == 3 {
                    fake.release();
                }
            },
        );
        assert_eq!(cleared, Cleared::Incomplete { blocked: "folder", restored: true });
        assert!(fake.has(r"C:\P\GemVoice\GemVoice.exe") && fake.has(r"C:\P\GemVoice\nsh"));

        let fake = installed();
        fake.hold(F);
        let cleared = clear(
            &fake,
            Path::new(F),
            Path::new(T),
            || {
                fake.hold(trash_exe);
                false
            },
            || (),
        );
        assert_eq!(cleared, Cleared::Incomplete { blocked: "folder", restored: false }, "held for good");
        assert!(fake.has(r"C:\P\GemVoice\nsh"), "what could go back did");
    }

    #[test]
    fn the_running_program_moves_last() {
        assert_eq!(ITEMS.last(), Some(&"GemVoice.exe"));
    }

    #[test]
    fn the_trash_stays_on_the_folders_volume() {
        let folder = Path::new(r"C:\Users\A\AppData\Local\Programs\GemVoice");
        let temp = Path::new(r"C:\Users\A\AppData\Local\Temp");
        assert_eq!(trash_dir(folder, temp, true, "7"), temp.join("GemVoice-uninstall-7"));
        assert_eq!(
            trash_dir(folder, temp, false, "7"),
            PathBuf::from(r"C:\Users\A\AppData\Local\Programs\.GemVoice-uninstall-7"),
            "another volume, even under the same drive letter (a mounted folder)"
        );
    }
}

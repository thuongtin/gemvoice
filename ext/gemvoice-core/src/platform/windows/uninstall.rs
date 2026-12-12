//! The uninstall entry of a copy installed by Setup, kept by the app itself.
//!
//! nsh's self-update replaces the whole program folder with the update's
//! files, so an uninstaller written there by Setup does not survive an
//! update (0.2.2 lost `Uninstall.exe` that way). The uninstall entry now
//! names the app: `"<folder>\GemVoice.exe" --uninstall`, a file every update
//! brings. At each start the app brings its own entry (the one whose
//! `InstallLocation` is its folder) up to date: a command whose program is
//! missing is pointed at `--uninstall`, and `DisplayVersion` follows the
//! running version. Other entries and other copies are never touched.
//!
//! `--uninstall` asks a copy running from this program file to quit (never
//! kills it; when it, or a copy in another session, does not end in time
//! nothing is removed), then clears the program folder itself, waiting up
//! to [`FILES_WAIT`] for files a scanner still holds (see
//! `uninstall_files`). Only once the folder is clear does it remove the
//! Start menu shortcut, this copy's `Run` value and the uninstall entry and
//! say "removed"; otherwise everything stays, it says the uninstall is not
//! finished, and it can run again from Installed apps. History, vocabulary,
//! settings and the API key stay unless the user chooses to remove them
//! (`--delete-data` when quiet). `--quiet` asks nothing.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::json;
use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_YESNO, MessageBoxW,
};

use super::instance::{self, CopyQuit, Names};
use super::login;
use super::registry::{self, Hive};
use super::uninstall_files::{self, Cleared, Disk};
use crate::debug_log;

/// The argument that runs the uninstall instead of the app.
pub const UNINSTALL_ARG: &str = "--uninstall";
/// With [`UNINSTALL_ARG`]: no questions, the data stays.
pub const QUIET_ARG: &str = "--quiet";
/// With [`QUIET_ARG`]: also remove the data and the API key.
pub const DELETE_DATA_ARG: &str = "--delete-data";

const ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

/// Setup's entries: the app's, and the install test's (scratch folders only,
/// which never touches the user's data or login value).
const ENTRIES: [(&str, bool); 2] = [("com.thuongtin.gemvoice", false), ("com.thuongtin.gemvoice.installtest", true)];

/// How long a running copy gets to quit, as Setup gives it.
const QUIT_WAIT: Duration = Duration::from_secs(10);
/// How long the program files may stay held (a scanner reading the program
/// that just quit) before the uninstall gives up and keeps everything.
pub const FILES_WAIT: Duration = Duration::from_secs(15);
/// Pause between two attempts to move a held file.
const FILES_RETRY: Duration = Duration::from_millis(250);

/// An uninstall entry as Setup wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub test: bool,
    pub install_location: Option<String>,
    pub uninstall_string: Option<String>,
    pub display_version: Option<String>,
    pub display_name: Option<String>,
}

/// The uninstall command of `exe`.
pub fn command(exe: &str, quiet: bool) -> String {
    if quiet { format!("\"{exe}\" {UNINSTALL_ARG} {QUIET_ARG}") } else { format!("\"{exe}\" {UNINSTALL_ARG}") }
}

/// The program a command line starts: the quoted first part, or the text up
/// to the first space.
pub fn program(command: &str) -> Option<&str> {
    let command = command.trim();
    let program = match command.strip_prefix('"') {
        Some(rest) => rest.split_once('"').map(|(p, _)| p)?,
        None => command.split(' ').next()?,
    };
    (!program.is_empty()).then_some(program)
}

/// Whether two folder paths name the same folder (case, separators and a
/// trailing backslash do not matter).
pub fn same_folder(a: &str, b: &str) -> bool {
    let norm = |p: &str| p.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
    norm(a) == norm(b)
}

/// What a start writes to bring its own entry up to date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Repair {
    /// The uninstall command names a program that is gone: point it at the app.
    pub uninstaller: bool,
    /// `DisplayVersion` to write.
    pub version: Option<String>,
}

/// The repair `entry` needs, when it belongs to the copy at `exe` (its
/// `InstallLocation` is that folder); `exists` checks a program file.
pub fn plan(entry: &Entry, exe: &str, version: &str, exists: impl Fn(&str) -> bool) -> Option<Repair> {
    let folder = Path::new(exe).parent()?.to_string_lossy().into_owned();
    if !entry.install_location.as_deref().is_some_and(|l| same_folder(l, &folder)) {
        return None;
    }
    let uninstaller = entry.uninstall_string.as_deref().and_then(program).is_none_or(|p| !exists(p));
    let version = (entry.display_version.as_deref() != Some(version)).then(|| version.to_owned());
    (uninstaller || version.is_some()).then_some(Repair { uninstaller, version })
}

fn key(id: &str) -> String {
    format!(r"{ROOT}\{id}")
}

fn read_entry(id: &str, test: bool) -> Entry {
    let value = |name| registry::read(Hive::CurrentUser, &key(id), name);
    Entry {
        id: id.to_owned(),
        test,
        install_location: value("InstallLocation"),
        uninstall_string: value("UninstallString"),
        display_version: value("DisplayVersion"),
        display_name: value("DisplayName"),
    }
}

/// The entry Setup wrote for the copy at `exe`, if any.
pub fn own_entry(exe: &Path) -> Option<Entry> {
    let folder = exe.parent()?.to_string_lossy().into_owned();
    ENTRIES
        .iter()
        .map(|(id, test)| read_entry(id, *test))
        .find(|e| e.install_location.as_deref().is_some_and(|l| same_folder(l, &folder)))
}

/// At start: brings this copy's uninstall entry up to date (see the module
/// notes); a copy that Setup did not install has none and nothing happens.
/// Logs what it changed, without paths.
pub fn keep_entry_current(version: &str) {
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(entry) = own_entry(&exe) else { return };
    let exe_text = exe.to_string_lossy().into_owned();
    let Some(repair) = plan(&entry, &exe_text, version, |p| Path::new(p).is_file()) else { return };
    let path = key(&entry.id);
    let mut ok = true;
    if repair.uninstaller {
        ok &= registry::write_user(&path, "UninstallString", &command(&exe_text, false)).is_ok();
        ok &= registry::write_user(&path, "QuietUninstallString", &command(&exe_text, true)).is_ok();
    }
    if let Some(version) = &repair.version {
        ok &= registry::write_user(&path, "DisplayVersion", version).is_ok();
    }
    debug_log::event(
        "install.entry_updated",
        json!({
            "test_entry": entry.test,
            "uninstaller_restored": repair.uninstaller,
            "version_from": entry.display_version,
            "version_to": repair.version,
            "ok": ok,
        }),
    );
}

/// How `--uninstall` was asked to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub quiet: bool,
    pub delete_data: bool,
}

/// The uninstall options in `args` (the program's arguments), when it was
/// started to uninstall.
pub fn options(args: &[String]) -> Option<Options> {
    let has = |flag: &str| args.iter().any(|a| a.eq_ignore_ascii_case(flag));
    has(UNINSTALL_ARG).then(|| Options { quiet: has(QUIET_ARG), delete_data: has(QUIET_ARG) && has(DELETE_DATA_ARG) })
}

/// The exit code of an uninstall.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Exit {
    Removed = 0,
    Cancelled = 1,
    NotInstalled = 2,
    /// A copy running from this program file did not quit: nothing removed.
    StillRunning = 3,
    Failed = 4,
    /// Program files stayed in use past [`FILES_WAIT`]: the copy and its
    /// entry are kept, so the uninstall can run again.
    Incomplete = 5,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn ask(text: &str, style: u32) -> i32 {
    let (text, title) = (wide(text), wide("Uninstall GemVoice"));
    // SAFETY: NUL-terminated strings; no owner window.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), style) }
}

fn tell(options: Options, text: &str, style: u32) {
    if !options.quiet {
        ask(text, MB_OK | style);
    }
}

/// The Start menu shortcut Setup made, named after the entry.
fn shortcut(entry: &Entry) -> Option<PathBuf> {
    let programs = std::env::var_os("APPDATA")?;
    let name = entry.display_name.clone().unwrap_or_else(|| "GemVoice".into());
    Some(PathBuf::from(programs).join(r"Microsoft\Windows\Start Menu\Programs").join(format!("{name}.lnk")))
}

/// The app's data folder (never a test entry's business).
fn data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join(instance::APP))
}

/// The environment variable that carries the trash folder to the cleanup
/// `cmd`: expanded once, so a path with `%` in it stays literal.
const TRASH_VAR: &str = "GEMVOICE_UNINSTALL_TRASH";

/// The command line that removes the trash folder once this process has
/// ended: up to 30 tries a second apart, each skipped once it is gone.
fn trash_script() -> String {
    let t = format!("%{TRASH_VAR}%");
    format!(
        "/d /v:off /c for /l %i in (1,1,30) do @(if exist \"{t}\" (ping -n 2 127.0.0.1 >nul & rmdir /s /q \"{t}\" 2>nul))"
    )
}

/// Starts [`trash_script`] for `trash`, detached.
fn remove_trash_later(trash: &Path) -> bool {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    std::process::Command::new("cmd.exe")
        .raw_arg(trash_script())
        .env(TRASH_VAR, trash)
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn()
        .is_ok()
}

/// The volume mount point that holds `path` (a drive root, or a folder a
/// volume is mounted on), lower case; `None` when Windows cannot tell.
fn volume(path: &Path) -> Option<String> {
    let path = wide(&path.to_string_lossy());
    let mut buffer = [0u16; 1024];
    // SAFETY: a NUL-terminated path; the buffer length is given in UTF-16 units.
    let ok = unsafe { GetVolumePathNameW(path.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    (ok != 0).then(|| String::from_utf16_lossy(&buffer[..end]).to_lowercase())
}

/// Clears `folder` (see `uninstall_files`), waiting up to [`FILES_WAIT`];
/// logs the outcome with the time it took. What was moved out goes now,
/// except the running program; when the folder is clear, the trash folder
/// that still holds it comes back, for [`remove_trash_later`].
fn clear_folder(folder: &Path) -> Result<PathBuf, Cleared> {
    let temp = std::env::temp_dir();
    // Nothing of this process may hold the folder.
    let _ = std::env::set_current_dir(&temp);
    let unique = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
    let same_volume = volume(folder).is_some_and(|v| Some(v) == volume(&temp));
    let trash = uninstall_files::trash_dir(folder, &temp, same_volume, &format!("{}-{unique}", std::process::id()));
    let started = Instant::now();
    let mut retries = 0u32;
    let cleared = if std::fs::create_dir_all(&trash).is_ok() {
        uninstall_files::clear(
            &Disk,
            folder,
            &trash,
            || {
                retries += 1;
                let more = started.elapsed() + FILES_RETRY < FILES_WAIT;
                if more {
                    std::thread::sleep(FILES_RETRY);
                }
                more
            },
            || std::thread::sleep(FILES_RETRY),
        )
    } else {
        Cleared::Incomplete { blocked: "trash", restored: true }
    };
    let (done, folder_kept, blocked, restored) = match &cleared {
        Cleared::Done { folder_kept } => (true, *folder_kept, None, None),
        Cleared::Incomplete { blocked, restored } => (false, false, Some(*blocked), Some(*restored)),
    };
    if done {
        let _ = std::fs::remove_dir_all(trash.join("nsh"));
        let _ = std::fs::remove_file(trash.join("Uninstall.exe"));
    } else {
        let _ = std::fs::remove_dir(&trash);
    }
    debug_log::event(
        "uninstall.files",
        json!({
            "done": done,
            "folder_kept": folder_kept,
            "blocked": blocked,
            "restored": restored,
            "retries": retries,
            "ms": started.elapsed().as_millis() as u64,
        }),
    );
    if done { Ok(trash) } else { Err(cleared) }
}

/// Runs `--uninstall`; the process's exit code. Logs into `log_dir`,
/// except for an install test's entry without `GEMVOICE_DATA_DIR`, which
/// leaves the user's data folder alone.
pub fn run(options: Options, log_dir: impl FnOnce() -> PathBuf) -> Exit {
    let Ok(exe) = std::env::current_exe() else { return Exit::Failed };
    let entry = own_entry(&exe);
    if !entry.as_ref().is_some_and(|e| e.test) || std::env::var_os("GEMVOICE_DATA_DIR").is_some() {
        debug_log::init(log_dir(), true);
    }
    let exit = uninstall(options, &exe, entry);
    debug_log::event("uninstall.run", json!({ "quiet": options.quiet, "exit": exit }));
    exit
}

fn uninstall(options: Options, exe: &Path, entry: Option<Entry>) -> Exit {
    let Some(entry) = entry else {
        tell(
            options,
            "This GemVoice was not installed by Setup here. To remove it, delete its folder.",
            MB_ICONWARNING,
        );
        return Exit::NotInstalled;
    };
    let mut delete_data = options.delete_data && !entry.test;
    if !options.quiet {
        let confirm = ask("Remove GemVoice from this computer?", MB_YESNO | MB_ICONQUESTION);
        if confirm != IDYES {
            return Exit::Cancelled;
        }
        if !entry.test {
            let data = ask(
                "Also remove your GemVoice history, vocabulary, settings and the saved API key?\n\nChoose No to keep them for a reinstall.",
                MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
            );
            delete_data = data == IDYES;
        }
    }
    match instance::quit_copy(&Names::app(), exe, QUIT_WAIT) {
        CopyQuit::StillRunning => {
            tell(
                options,
                "GemVoice is still running. Quit it from the tray icon (in every signed-in session) and try again.",
                MB_ICONWARNING,
            );
            return Exit::StillRunning;
        }
        CopyQuit::NotRunning | CopyQuit::Elsewhere | CopyQuit::Quit => {}
    }
    // The program folder first, while nothing else is changed yet: when it
    // cannot be cleared, the copy stays whole and can uninstall again.
    let Some(folder) = entry.install_location.as_deref().map(PathBuf::from) else {
        tell(options, "GemVoice could not find its program folder. Nothing was removed.", MB_ICONWARNING);
        return Exit::Failed;
    };
    let Ok(trash) = clear_folder(&folder) else {
        tell(
            options,
            "GemVoice is not fully removed: another program is still using its files.\n\nClose that program (or wait a moment), then choose Uninstall for GemVoice in Installed apps again.",
            MB_ICONWARNING,
        );
        return Exit::Incomplete;
    };
    let exe_text = exe.to_string_lossy().into_owned();
    let mut ok = registry::delete_user_key(&key(&entry.id)).is_ok();
    if !entry.test {
        ok &= login::forget_copy(&exe_text).is_ok();
    }
    if let Some(link) = shortcut(&entry)
        && link.exists()
    {
        ok &= std::fs::remove_file(&link).is_ok();
    }
    if delete_data {
        debug_log::event("uninstall.data", json!({ "removed": true }));
        if let Some(dir) = data_dir() {
            ok &= std::fs::remove_dir_all(&dir).is_ok() || !dir.exists();
        }
        ok &= crate::keychain::clear().is_ok();
    }
    tell(
        options,
        if ok { "GemVoice was removed." } else { "GemVoice was removed, but some settings may be left." },
        MB_ICONINFORMATION,
    );
    // Last, once no dialog is open: the trash folder holds this running
    // program and can go only after this process has ended, which a dialog
    // left open would delay past the cleanup's tries.
    let later = remove_trash_later(&trash);
    debug_log::event("uninstall.trash", json!({ "later": later }));
    if !later {
        tell(
            options,
            &format!(
                "GemVoice could not start removing its temporary folder. You can delete it yourself:

{}",
                trash.display()
            ),
            MB_ICONWARNING,
        );
    }
    if ok && later { Exit::Removed } else { Exit::Failed }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Users\A\AppData\Local\Programs\GemVoice\GemVoice.exe";

    fn entry(location: &str, uninstall: &str, version: &str) -> Entry {
        Entry {
            id: "com.thuongtin.gemvoice".into(),
            install_location: Some(location.into()),
            uninstall_string: Some(uninstall.into()),
            display_version: Some(version.into()),
            ..Entry::default()
        }
    }

    #[test]
    fn a_lost_uninstaller_points_at_the_app_and_the_version_follows() {
        let old = entry(
            r"C:\Users\A\AppData\Local\Programs\GemVoice",
            r#""C:\Users\A\AppData\Local\Programs\GemVoice\Uninstall.exe""#,
            "0.2.2",
        );
        assert_eq!(
            plan(&old, EXE, "0.2.3", |_| false),
            Some(Repair { uninstaller: true, version: Some("0.2.3".into()) }),
            "0.2.2 installed, then updated: Uninstall.exe is gone"
        );
        assert_eq!(plan(&old, EXE, "0.2.2", |_| true), None, "an intact 0.2.2 entry stays");
        let current = entry(r"c:\users\a\appdata\local\programs\gemvoice\", &command(EXE, false), "0.2.3");
        assert_eq!(plan(&current, EXE, "0.2.3", |p| p.eq_ignore_ascii_case(EXE)), None);
        assert_eq!(
            plan(&current, EXE, "0.2.4", |_| true),
            Some(Repair { uninstaller: false, version: Some("0.2.4".into()) }),
            "after the next self-update only the version moves"
        );
    }

    #[test]
    fn another_copys_entry_is_never_touched() {
        let other = entry(r"D:\Apps\GemVoice", r#""D:\Apps\GemVoice\Uninstall.exe""#, "0.1.0");
        assert_eq!(plan(&other, EXE, "0.2.3", |_| false), None, "a portable copy elsewhere");
        let none = Entry { install_location: None, ..other };
        assert_eq!(plan(&none, EXE, "0.2.3", |_| false), None);
    }

    #[test]
    fn commands_and_programs() {
        assert_eq!(command(EXE, false), format!("\"{EXE}\" --uninstall"));
        assert_eq!(command(EXE, true), format!("\"{EXE}\" --uninstall --quiet"));
        assert_eq!(program(&command(EXE, true)), Some(EXE));
        assert_eq!(program(r"C:\Tools\un.exe /S"), Some(r"C:\Tools\un.exe"));
        assert_eq!(program("  "), None);
        assert!(same_folder(r"C:\A\B\", "c:/a/b"));
        assert!(!same_folder(r"C:\A\B", r"C:\A\BC"));
    }

    #[test]
    fn the_trash_cleanup_keeps_its_path_literal_and_retries() {
        let script = trash_script();
        assert!(!script.contains(r"C:\"), "the path never enters the command text");
        assert!(script.contains("/v:off"), "no delayed expansion of `!`");
        assert!(script.contains("for /l %i in (1,1,30)"), "bounded retries");
        assert!(script.contains(r#"rmdir /s /q "%GEMVOICE_UNINSTALL_TRASH%""#));
        assert!(!script.contains("reg.exe"), "the entry is the uninstaller's business, not the cleanup's");
    }

    #[test]
    fn temp_and_its_parent_share_a_volume() {
        let temp = std::env::temp_dir();
        let v = volume(&temp).expect("the temp folder has a volume");
        assert!(v.ends_with('\\'), "{v}");
        assert_eq!(volume(temp.parent().unwrap()), Some(v));
    }

    #[test]
    fn options_read_the_flags_and_data_goes_only_when_quiet_and_asked() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(options(&args(&["--login"])), None);
        assert_eq!(options(&args(&["--uninstall"])), Some(Options { quiet: false, delete_data: false }));
        assert_eq!(options(&args(&["--uninstall", "--quiet"])), Some(Options { quiet: true, delete_data: false }));
        assert_eq!(
            options(&args(&["--uninstall", "--quiet", "--delete-data"])),
            Some(Options { quiet: true, delete_data: true })
        );
        assert_eq!(
            options(&args(&["--uninstall", "--delete-data"])),
            Some(Options { quiet: false, delete_data: false }),
            "the dialog asks instead"
        );
    }
}

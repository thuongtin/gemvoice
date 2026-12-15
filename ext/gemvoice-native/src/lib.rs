//! GemVoice's nshm: the TSX UI reaches the dictation engine of
//! `gemvoice-core` only through the `GemVoice` module below.

#[cfg(target_os = "macos")]
mod hud;
mod types;

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

use gemvoice_core::engine::Engine;
use gemvoice_core::hotkey::Hotkey;
use gemvoice_core::storage::Store;
use gemvoice_core::transcribe::FILE_EXTENSIONS;
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::prelude::*;

pub use types::{Entry, FileJob, FileOutput, ImportReport, KeyInfo, Mic, Perms, Prefs, ScreenPoint, Status, Term};

/// Continuous levels and the recording clock, only while one is moving.
const PUMP_PERIOD: Duration = Duration::from_millis(50);

/// How long quitting waits for the engine to restore volume.
const SHUTDOWN_LIMIT: Duration = Duration::from_millis(150);

/// How long a SIGTERM waits for the same; nothing else is waiting on it.
const TERMINATE_LIMIT: Duration = Duration::from_secs(1);

static ENGINE: OnceLock<Engine> = OnceLock::new();

/// Whether macOS opened the app as a login item, read once as the app starts.
static LAUNCHED_AT_LOGIN: OnceLock<bool> = OnceLock::new();

/// A start counts as the login item when launch at login is on and the
/// user's session began moments ago.
#[cfg(not(windows))]
fn read_launched_at_login() -> bool {
    use gemvoice_core::platform::{app, login};
    let started = std::time::SystemTime::now();
    login::enabled() && app::console_login_time().is_some_and(|at| app::soon_after_login(at, started))
}

/// On Windows the `Run` entry starts the app with `--login`.
#[cfg(windows)]
fn read_launched_at_login() -> bool {
    gemvoice_core::platform::login::started_at_login()
}

/// Later launches of the app that asked this instance to show its window
/// (Windows): at most one waits, as one show covers any number.
static SHOW_REQUESTS: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
    LazyLock::new(|| async_channel::bounded(1));

/// Quit requests from the installer (Windows): the window quits the app the
/// way the tray's Quit does.
static QUIT_REQUESTS: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
    LazyLock::new(|| async_channel::bounded(1));

/// How long a quit request waits for the window's own quit before the
/// engine is stopped here and the process ends (the installer waits 10 s).
#[cfg(windows)]
const QUIT_FALLBACK: Duration = Duration::from_secs(5);

/// A quit request from the installer: the window quits as the tray's Quit
/// does; should it not within [`QUIT_FALLBACK`] (a busy or hung UI), the
/// engine is stopped here (microphone closed, ducked volume back) and the
/// process ends, so the installer never needs to kill it.
#[cfg(windows)]
fn quit_requested() {
    let _ = QUIT_REQUESTS.0.try_send(());
    gemvoice_core::platform::instance::quit_later(QUIT_FALLBACK, || {
        if let Some(engine) = ENGINE.get() {
            engine.shutdown(TERMINATE_LIMIT);
        }
    });
}

/// One GemVoice per user and session (Windows): a later launch of the app
/// exits here, before an engine, a key hook, a tray icon or a log exists.
/// Opened by the user it first has the running instance show its window;
/// started at login it exits quietly. nsh's own tools and `nsh run` load this
/// module too, under another program name: only `GemVoice.exe` takes part.
#[cfg(windows)]
fn one_instance() {
    use gemvoice_core::platform::instance::{self, Names, Start};
    use gemvoice_core::platform::login;
    if !std::env::current_exe().is_ok_and(|exe| login::is_app(&exe)) {
        return;
    }
    // The uninstall entry runs the app with `--uninstall` (Settings > Apps):
    // it removes this copy and ends here, without the instance lock, an
    // engine or a window.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(options) = gemvoice_core::platform::uninstall::options(&args) {
        let exit = gemvoice_core::platform::uninstall::run(options, || Store::default_dir().join("logs"));
        std::process::exit(exit as i32);
    }
    let show = || {
        let _ = SHOW_REQUESTS.0.try_send(());
    };
    let start = instance::enter(&Names::app(), login::started_at_login(), show, quit_requested);
    if start != Start::Run {
        std::process::exit(0);
    }
}

thread_local! {
    /// Keep the change listener handle as a once-per-thread registration guard.
    static PUMP: RefCell<Option<Spawned<()>>> = const { RefCell::new(None) };
    /// The meter timer; it exists only while recording or monitoring, so an
    /// idle app has no timer at all.
    static METER: RefCell<Option<Spawned<()>>> = const { RefCell::new(None) };
}

/// The engine shared by every window, started on first use with the data
/// directory the CLI uses too. A SIGTERM (`kill`, an install) skips the
/// app's quit listeners, so it stops the engine on its own.
fn engine() -> &'static Engine {
    ENGINE.get_or_init(|| {
        let engine = Engine::start(Store::new(Store::default_dir()));
        // An installed copy keeps its uninstall entry current (a self-update
        // replaces the folder Setup wrote it for).
        #[cfg(windows)]
        if let Some(version) = app_version() {
            gemvoice_core::platform::uninstall::keep_entry_current(&version);
        }
        let stop = || {
            if let Some(engine) = ENGINE.get() {
                engine.shutdown(TERMINATE_LIMIT);
            }
        };
        gemvoice_core::platform::terminate::on_terminate(stop);
        engine
    })
}

/// The packaged app's version, from `nshpp.json` beside the program.
#[cfg(windows)]
fn app_version() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let text = fs::read_to_string(exe.parent()?.join("nsh").join("app.json")).ok()?;
    version_in(&text)
}

/// The `"version"` string of an `app.json` (flat, as nsh writes it).
#[cfg(windows)]
fn version_in(manifest: &str) -> Option<String> {
    let after = manifest.split_once("\"version\"")?.1;
    let value = after.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    value.split_once('"').map(|(v, _)| v.to_owned())
}

/// Runs `f` on a worker thread so the UI never waits on I/O.
async fn off_main<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
    blocking(f).await.map_err(|e| format!("Background task failed: {e}"))
}

/// Keeps the `Status` global in step with the engine: on every change
/// (the key listener coming up or going down included) and, through a timer
/// that runs only meanwhile, continuously while the meter or the recording
/// clock moves.
fn start_pump(state: Signal<Status>) {
    if PUMP.with(|p| p.borrow().is_some()) {
        return;
    }
    let (wake, changes) = async_channel::bounded(1);
    engine().on_view_change(move || {
        // A pending wake already covers every newer snapshot. Never queue
        // snapshots: a delayed wake must not revive a cancelled recording.
        #[cfg(target_os = "macos")]
        hud::notify();
        let _ = wake.try_send(());
    });
    let edges = Owner::detached().run(|| {
        spawn(async move {
            while changes.recv().await.is_ok() {
                refresh(state, false);
                sync_meter(state);
            }
        })
    });
    PUMP.with(|p| *p.borrow_mut() = Some(edges));
}

/// Whether the status moves on its own, so the meter timer must run: the
/// recording clock and level, the microphone test, or live words still
/// arriving after the release.
fn meter_needed(s: &Status) -> bool {
    match s.phase.as_str() {
        "recording" => s.device.is_some(),
        "transcribing" => s.live,
        _ => s.monitoring,
    }
}

/// Starts or stops the meter timer to match the status. Called from the
/// change listener, never from inside the tick itself.
fn sync_meter(state: Signal<Status>) {
    let needed = state.with(meter_needed);
    METER.with(|m| {
        sync_interval(
            &mut m.borrow_mut(),
            needed,
            || Owner::detached().run(|| set_interval(PUMP_PERIOD, move || refresh(state, true))),
            Spawned::cancel,
        );
    });
}

/// nsh 0.9 spawn_future detaches its tasks. Dropping the handle alone
/// leaves another 20 Hz interval running after every microphone session.
fn sync_interval<T>(slot: &mut Option<T>, needed: bool, start: impl FnOnce() -> T, cancel: impl FnOnce(T)) {
    if needed {
        slot.get_or_insert_with(start);
    } else if let Some(handle) = slot.take() {
        cancel(handle);
    }
}

fn refresh(state: Signal<Status>, tick: bool) {
    let engine = engine();
    let (version, active, moving) = state.with(|s| (s.version as u64, s.key_tap_active, meter_needed(s)));
    if version == engine.version() && active == engine.key_tap_active() {
        if !tick || !moving {
            return;
        }
        if let Some(meter) = engine.meter(version) {
            // Equal samples still advance the rolling waveform.
            state.update(|s| apply_meter(s, meter));
            return;
        }
    }
    state.set(Status::from(&engine.snapshot()));
}

fn apply_meter(status: &mut Status, meter: gemvoice_core::engine::Meter) {
    status.elapsed_ms = meter.elapsed_ms as f64;
    status.rms_dbfs = meter.rms_dbfs;
    status.peak_dbfs = meter.peak_dbfs;
    status.level = types::meter_level(meter.rms_dbfs);
    if status.live_text != meter.live_text.text {
        status.live_text = meter.live_text.text;
    }
    status.live_committed = u32::try_from(meter.live_text.committed_chars).unwrap_or(u32::MAX);
}

/// GemVoice's dictation engine: recording, transcription, history,
/// vocabulary and settings.
#[module]
pub struct GemVoice;

#[module]
impl GemVoice {
    /// The engine's live status; updates by itself.
    pub async fn status() -> Signal<Status> {
        let state = global::<Status>();
        start_pump(state);
        state.set(Status::from(&engine().snapshot()));
        sync_meter(state);
        state
    }

    /// Stops the engine before the app quits: ducked volume comes back and
    /// the microphone closes. nsh waits 200 ms for quit listeners, so this
    /// waits a little less. A static engine is never dropped, so without
    /// this a quit while recording would leave other audio turned down.
    pub fn shutdown() {
        if let Some(engine) = ENGINE.get() {
            engine.shutdown(SHUTDOWN_LIMIT);
        }
    }

    /// Starts recording, as pressing the hotkey would.
    pub fn start_dictation() {
        engine().start_dictation();
    }

    /// Stops recording and transcribes.
    pub fn stop_dictation() {
        engine().stop_dictation();
    }

    /// Starts or stops recording.
    pub fn toggle_dictation() {
        engine().toggle_dictation();
    }

    /// Cancels the recording or the transcription in flight.
    pub fn cancel_dictation() {
        engine().cancel_dictation();
    }

    /// Clears the error or notice.
    pub fn dismiss_message() {
        engine().dismiss_message();
    }

    /// The editable settings.
    pub fn prefs() -> Prefs {
        Prefs::from(&engine().settings())
    }

    /// Saves the settings; returns them as stored.
    pub fn save_prefs(prefs: Prefs) -> Result<Prefs, String> {
        let engine = engine();
        let next = prefs.apply(&engine.settings())?;
        engine.update_settings(next).map(|s| Prefs::from(&s))
    }

    /// While on, the next key combination becomes the hotkey (Esc cancels).
    pub fn capture_hotkey(on: bool) {
        engine().capture_hotkey(on);
    }

    /// Puts the hotkey back to the default (Option on macOS, Ctrl+Win on Windows).
    pub fn reset_hotkey() -> Result<(), String> {
        let engine = engine();
        let mut settings = engine.settings();
        settings.hotkey = Hotkey::default();
        engine.update_settings(settings).map(|_| ())
    }

    /// Sets a ready-made hotkey: `ctrl_space`, `alt`, `f18` or `default`.
    pub fn set_hotkey_preset(id: String) -> Result<(), String> {
        let hotkey = Hotkey::preset(&id).ok_or_else(|| format!("Unknown shortcut {id}"))?;
        let engine = engine();
        let mut settings = engine.settings();
        settings.hotkey = hotkey;
        engine.update_settings(settings).map(|_| ())
    }

    /// Listens to the microphone for the level meter outside a recording.
    pub fn set_monitor(on: bool) {
        engine().set_monitor(on);
    }

    /// History entries whose text or file name contains `query`, newest first.
    pub fn history(query: String) -> Vec<Entry> {
        engine().history(&query).iter().map(Entry::from).collect()
    }

    /// Three earlier Home entries without transferring the entire history.
    pub fn earlier_entries() -> Vec<Entry> {
        engine().earlier_entries().iter().map(Entry::from).collect()
    }

    /// Deletes one history entry.
    pub fn delete_entry(id: String) -> Result<bool, String> {
        engine().delete_history(&id)
    }

    /// Deletes the whole history.
    pub fn clear_history() -> Result<(), String> {
        engine().clear_history()
    }

    /// Puts `text` on the clipboard; whether it worked.
    pub fn copy(text: String) -> bool {
        engine().copy_text(&text)
    }

    /// Pastes the newest transcript into the focused app.
    pub fn paste_last() -> Result<(), String> {
        engine().paste_last()
    }

    /// Vocabulary terms containing `query`.
    pub fn vocabulary(query: String) -> Vec<Term> {
        engine().vocabulary(&query).iter().map(Term::from).collect()
    }

    /// The most terms the vocabulary holds.
    pub fn vocabulary_limit() -> u32 {
        u32::try_from(engine().vocabulary_limit()).unwrap_or(u32::MAX)
    }

    /// Adds a term; returns its id.
    pub fn add_term(term: String) -> Result<String, String> {
        engine().add_term(&term)
    }

    /// Changes a term's text.
    pub fn rename_term(id: String, term: String) -> Result<(), String> {
        engine().rename_term(&id, &term)
    }

    /// Turns a term on or off.
    pub fn set_term_enabled(id: String, enabled: bool) -> Result<(), String> {
        engine().set_term_enabled(&id, enabled)
    }

    /// Replaces a term's "sounds like" spellings; returns the kept ones.
    pub fn set_term_sounds_like(id: String, spellings: Vec<String>) -> Result<Vec<String>, String> {
        engine().set_term_sounds_like(&id, &spellings)
    }

    /// Removes a term.
    pub fn remove_term(id: String) -> Result<(), String> {
        engine().remove_term(&id)
    }

    /// Imports the vocabulary of Hex (read only).
    pub async fn import_hex() -> Result<ImportReport, String> {
        off_main(|| engine().import_hex()).await?.map(ImportReport::from)
    }

    /// Lets the user choose an audio or video file; its path, or `null`.
    pub async fn pick_audio_file() -> Result<Option<String>, String> {
        let dialog = OpenDialog::files()
            .filter(FileFilter::new("Audio or video", FILE_EXTENSIONS))
            .title("Choose a file to transcribe")
            .button_label("Transcribe");
        let picked = pick_paths(dialog).await?;
        Ok(picked.and_then(|paths| paths.into_iter().next()).map(|p| p.to_string_lossy().into_owned()))
    }

    /// Starts transcribing `path`; `diarize` picks timestamps and speakers
    /// over the vocabulary.
    pub fn transcribe_file(path: String, diarize: bool) -> Result<(), String> {
        engine().transcribe_file(&path, diarize)
    }

    /// Stops the file transcription.
    pub fn cancel_file() {
        engine().cancel_file();
    }

    /// Asks where to save `text` (suggesting `file_name`) and writes it;
    /// the saved path, or `null` when cancelled.
    pub async fn export_text(text: String, file_name: String) -> Result<Option<String>, String> {
        let extension = file_name.rsplit_once('.').map(|(_, e)| e.to_owned()).unwrap_or_else(|| "txt".into());
        let dialog =
            SaveDialog::new().file_name(file_name).filter(FileFilter::new(extension.to_uppercase(), [extension]));
        let Some(path) = pick_save_path(dialog).await? else {
            return Ok(None);
        };
        let shown = path.to_string_lossy().into_owned();
        off_main(move || write_text(path, &text)).await??;
        Ok(Some(shown))
    }

    /// Checks the API key against Gemini.
    pub async fn test_connection() -> Result<String, String> {
        off_main(|| engine().test_connection()).await?
    }

    /// Where the API key comes from, masked.
    pub async fn key_info() -> Result<KeyInfo, String> {
        off_main(|| KeyInfo::from(engine().key_status())).await
    }

    /// Stores the API key in the Keychain (Credential Manager on Windows); returns it masked.
    pub async fn save_key(key: String) -> Result<String, String> {
        off_main(move || engine().save_key(&key)).await?
    }

    /// Removes the API key from the Keychain (Credential Manager on Windows).
    pub async fn clear_key() -> Result<(), String> {
        off_main(|| engine().clear_key()).await?
    }

    /// Microphone, Accessibility and Input Monitoring states.
    pub async fn permissions() -> Result<Perms, String> {
        off_main(|| Perms::from(engine().permissions())).await
    }

    /// Asks for a permission and opens its System Settings pane
    /// (`microphone`, `accessibility` or `input_monitoring`).
    pub async fn open_permission(pane: String) -> Result<(), String> {
        off_main(move || engine().open_permission(&pane)).await?
    }

    /// Audio input devices, default first.
    pub async fn microphones() -> Result<Vec<Mic>, String> {
        off_main(|| engine().microphones().iter().map(Mic::from).collect()).await
    }

    /// Whether GemVoice starts at login.
    pub async fn launch_at_login() -> Result<bool, String> {
        off_main(|| engine().launch_at_login()).await
    }

    /// Whether the login entry exists but is turned off in Windows' Startup
    /// apps (always false on macOS).
    pub async fn launch_at_login_blocked() -> Result<bool, String> {
        #[cfg(windows)]
        let blocked = off_main(gemvoice_core::platform::login::blocked).await;
        #[cfg(not(windows))]
        let blocked = Ok(false);
        blocked
    }

    /// Marks the HUD window as one the taskbar must not treat as a
    /// full-screen app (Windows' `NonRudeHWND`; nothing on macOS).
    pub fn hud_ready() {
        #[cfg(windows)]
        gemvoice_core::platform::app::mark_non_rude("GemVoice HUD");
    }

    /// Starts GemVoice at login, or stops doing so.
    pub async fn set_launch_at_login(enable: bool) -> Result<(), String> {
        off_main(move || engine().set_launch_at_login(enable)).await?
    }

    /// Whether macOS opened the app as a login item, so it can start in the
    /// menu bar without a window.
    pub fn launched_at_login() -> bool {
        *LAUNCHED_AT_LOGIN.get_or_init(read_launched_at_login)
    }

    /// Shows or hides the Dock icon: hidden while only the menu bar item
    /// is left. AppKit's activation policy is set on the main thread.
    pub async fn set_dock_icon_visible(visible: bool) -> Result<(), String> {
        run_on_main_thread(move || gemvoice_core::platform::app::set_dock_icon_visible(visible))
            .await
            .map_err(|e| format!("Could not change the Dock icon: {e}"))
    }

    /// Resolves when a later launch of the app asks this instance to show
    /// its window (Windows; never on macOS, where the system reopens the app).
    pub async fn next_show_request() -> bool {
        SHOW_REQUESTS.1.recv().await.is_ok()
    }

    /// Resolves when the installer asks this instance to quit (Windows;
    /// never on macOS).
    pub async fn next_quit_request() -> bool {
        QUIT_REQUESTS.1.recv().await.is_ok()
    }

    /// The mouse pointer in Cocoa screen coordinates (from the primary
    /// display's bottom left corner, y up), to place the HUD.
    pub fn pointer_location() -> ScreenPoint {
        let (x, y) = gemvoice_core::platform::pointer::location();
        ScreenPoint { x, y }
    }

    /// The folder holding the diagnostics logs.
    pub fn log_folder() -> String {
        engine().log_dir().to_string_lossy().into_owned()
    }

    /// Shows the diagnostics folder in Finder or File Explorer (created when missing).
    pub async fn open_log_folder() -> Result<(), String> {
        off_main(|| {
            let dir = engine().log_dir();
            fs::create_dir_all(&dir).map_err(|e| format!("Could not create the log folder: {e}"))?;
            #[cfg(not(windows))]
            let opener = "/usr/bin/open";
            #[cfg(windows)]
            let opener = "explorer.exe";
            std::process::Command::new(opener)
                .arg(&dir)
                .status()
                .map_err(|e| format!("Could not open the log folder: {e}"))
                .map(|_| ())
        })
        .await?
    }

    /// The file types Transcribe File accepts.
    pub fn file_extensions() -> Vec<String> {
        FILE_EXTENSIONS.iter().map(|e| (*e).to_owned()).collect()
    }
}

fn write_text(path: PathBuf, text: &str) -> Result<(), String> {
    fs::write(&path, text).map_err(|e| format!("Could not save the file: {e}"))
}

#[native_module("gemvoice-native")]
fn native(registry: &mut Registry) {
    #[cfg(windows)]
    one_instance();
    LAUNCHED_AT_LOGIN.get_or_init(read_launched_at_login);
    registry.module::<GemVoice>();
}

#[cfg(test)]
mod tests {
    use gemvoice_core::engine::{LiveText, Meter};

    use super::{Status, apply_meter, meter_needed};

    #[cfg(windows)]
    #[test]
    fn the_app_version_is_read_from_app_json() {
        use super::version_in;
        let manifest = r#"{"name":"GemVoice","id":"com.thuongtin.gemvoice","version":"0.2.3","appearance":"dark"}"#;
        assert_eq!(version_in(manifest).as_deref(), Some("0.2.3"));
        assert_eq!(version_in(r#"{ "version" : "1.0.0" }"#).as_deref(), Some("1.0.0"));
        assert_eq!(version_in("{}"), None);
    }

    #[test]
    fn every_active_run_has_exactly_one_explicit_cancel() {
        for pattern in 0u16..256 {
            let mut slot = None;
            let mut starts = 0;
            let mut cancels = 0;
            for bit in 0..=8 {
                let active = pattern & (1 << bit) != 0;
                super::sync_interval(
                    &mut slot,
                    active,
                    || {
                        starts += 1;
                        starts
                    },
                    |id| {
                        cancels += 1;
                        assert_eq!(id, cancels);
                    },
                );
                assert_eq!(starts - cancels, i32::from(active));
            }
            assert!(slot.is_none());
        }
    }

    #[test]
    fn meter_updates_keep_the_published_view_intact() {
        let mut status = Status { version: 42., phase: "recording".into(), ..Status::default() };
        let live_text = LiveText { text: "Xin chào".into(), committed_chars: 3 };
        apply_meter(&mut status, Meter { elapsed_ms: 123, rms_dbfs: -30., peak_dbfs: -10., live_text });
        assert_eq!((status.elapsed_ms, status.rms_dbfs, status.peak_dbfs, status.level), (123., -30., -10., 0.5));
        assert_eq!((status.live_text.as_str(), status.live_committed), ("Xin chào", 3));
        assert_eq!(status.version, 42.);
        assert_eq!(status.phase, "recording");
    }

    #[test]
    fn the_meter_runs_only_while_something_moves() {
        let at = |phase: &str, monitoring, opened: bool, live| Status {
            phase: phase.into(),
            monitoring,
            device: opened.then(|| "Mic".into()),
            live,
            ..Status::default()
        };
        assert!(!meter_needed(&at("recording", false, false, true)));
        assert!(!meter_needed(&at("recording", true, false, false)));
        assert!(meter_needed(&at("recording", false, true, false)));
        assert!(meter_needed(&at("idle", true, false, false)));
        assert!(meter_needed(&at("transcribing", false, true, true)), "live words still arrive");
        for phase in ["idle", "transcribing", "pasting", "cancelling", "error"] {
            assert!(!meter_needed(&at(phase, false, true, false)), "{phase}");
        }
        for phase in ["idle", "pasting", "cancelling", "error"] {
            assert!(!meter_needed(&at(phase, false, true, true)), "{phase}");
        }
    }
}

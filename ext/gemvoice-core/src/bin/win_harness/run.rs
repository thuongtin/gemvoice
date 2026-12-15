//! The cycles, their checks and the result file.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gemvoice_core::engine::Engine;
use gemvoice_core::hotkey::Hotkey;
use gemvoice_core::platform::{audio, focus, keys};
use gemvoice_core::settings::Settings;
use gemvoice_core::state_machine::Phase;
use gemvoice_core::storage::Store;
use gemvoice_core::wav::decode_wav;
use serde::Serialize;
use serde_json::json;
use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;

use crate::mock::{Mock, Mode, TRANSCRIPT};
use crate::ui::{self, Ui};

/// VK_LWIN.
const VK_LWIN: u32 = 0x5B;

/// Fixed thresholds, decided before the run.
const HUD_MAX_MS: f64 = 250.0;
/// How long past the end of the clip the shortcut stays held, so the whole clip is recorded.
const HOLD_PAST_CLIP: Duration = Duration::from_millis(700);
const PHASE_TIMEOUT: Duration = Duration::from_secs(20);

static ENGINE: OnceLock<Engine> = OnceLock::new();
/// How long each cycle holds the shortcut (clip length plus HOLD_PAST_CLIP).
static HOLD: OnceLock<Duration> = OnceLock::new();
/// The virtual keys of the shortcut under test, pressed in order and released in reverse.
static SHORTCUT: OnceLock<Vec<u32>> = OnceLock::new();
/// `--foreground <hwnd>`: a window the tester opened and put in front (Notepad). Then the text goes
/// through the real focus capture and `SendInput` instead of the harness's pinned Edit control,
/// and a cycle is skipped unless that window is in the foreground.
static FOREGROUND: OnceLock<Option<isize>> = OnceLock::new();

fn foreground_target() -> Option<isize> {
    FOREGROUND.get().copied().flatten()
}

/// The control that has the focus in the tester's window, when that window is in front.
fn foreground_control(window: isize) -> Option<isize> {
    (ui::foreground() == window).then(focus::capture).flatten().filter(|t| t.window == window).map(|t| t.control)
}

fn engine() -> &'static Engine {
    ENGINE.get().expect("engine started")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Normal,
    /// The target takes no bound write: nothing inserted, a notice shown.
    Refused,
    EscWhileRecording,
    EscWhileTranscribing,
    /// Escape while the text is on its way (the tester's target app stays
    /// busy on `GV_RELEASE_FLAG`, so delivery lasts long enough): nothing
    /// inserted.
    EscWhilePasting,
    /// Escape after the session ended: the text stays, nothing else changes.
    EscAfterDone,
    FocusMoved,
    FocusLost,
    Silence,
    NetworkError,
}

impl Kind {
    fn expected_inserts(self) -> (usize, usize) {
        (usize::from(matches!(self, Kind::Normal | Kind::EscAfterDone)), usize::from(self == Kind::FocusMoved))
    }

    fn parse(name: &str) -> Option<Kind> {
        Some(match name {
            "normal" => Kind::Normal,
            "refused" => Kind::Refused,
            "esc-recording" => Kind::EscWhileRecording,
            "esc-transcribing" => Kind::EscWhileTranscribing,
            "esc-pasting" => Kind::EscWhilePasting,
            "esc-late" => Kind::EscAfterDone,
            _ => return None,
        })
    }
}

#[derive(Debug, Serialize)]
struct Cycle {
    n: usize,
    kind: Kind,
    hud_ms: Option<f64>,
    hud_kept_foreground: bool,
    streams_while_recording: usize,
    streams_after: usize,
    inserted_a: usize,
    inserted_b: usize,
    expected: usize,
    requests: u32,
    release_to_idle_ms: f64,
    final_phase: String,
    message: Option<String>,
    /// The notice a refused insertion showed (HUD and Home).
    notice: Option<String>,
    pass: bool,
    skipped: bool,
}

fn phase() -> String {
    engine().snapshot().phase.to_owned()
}

fn wait_phase(want: &[&str], timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if want.contains(&phase().as_str()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    false
}

fn wait_streams_closed() -> usize {
    let deadline = Instant::now() + Duration::from_secs(2);
    while audio::open_streams() != 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    audio::open_streams()
}

fn wait_requests(mock: &Mock, at_least: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if mock.requests() >= at_least {
            return true;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    false
}

fn count(text: &str) -> usize {
    text.matches(TRANSCRIPT).count()
}

fn key(vk: u32, down: bool) {
    assert!(engine().simulate_key(vk, down), "key listener thread is not running");
}

fn press_shortcut() {
    for vk in SHORTCUT.get().expect("shortcut set") {
        key(*vk, true);
    }
}

fn release_shortcut() {
    for vk in SHORTCUT.get().expect("shortcut set").iter().rev() {
        key(*vk, false);
    }
}

fn tap(vk: u32) {
    key(vk, true);
    key(vk, false);
}

fn run_cycle(n: usize, kind: Kind, ui: &Ui, mock: &Mock, shots: Option<&Path>) -> Cycle {
    // In foreground mode the target is the tester's focused control, read through the real capture.
    let target_a = match foreground_target() {
        Some(window) => {
            focus::pin(None);
            match foreground_control(window) {
                Some(control) => control,
                None => return Cycle::skipped(n, kind),
            }
        }
        None => {
            focus::pin(Some(Some(ui.edit_a)));
            ui.edit_a
        }
    };
    mock.set(
        if kind == Kind::NetworkError { Mode::Drop } else { Mode::Answer },
        if kind == Kind::EscWhileTranscribing { Duration::from_millis(1500) } else { Duration::from_millis(120) },
    );
    let (a0, b0, r0) = (count(&Ui::text(target_a)), count(&Ui::text(ui.edit_b)), mock.requests());
    *ui.shown.lock().unwrap() = None;
    let pressed = Instant::now();
    press_shortcut();
    let hud_deadline = pressed + Duration::from_secs(2);
    let mut hud = None;
    while Instant::now() < hud_deadline {
        if let Some((at, same)) = *ui.shown.lock().unwrap()
            && at >= pressed
        {
            hud = Some((at.duration_since(pressed).as_secs_f64() * 1000.0, same && ui.hud_visible()));
            break;
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    std::thread::sleep(Duration::from_millis(300));
    let streams_while_recording = audio::open_streams();
    if let Some(dir) = shots {
        let _ = ui::snapshot(ui.hud, &dir.join("hud-recording.bmp"));
    }
    match kind {
        Kind::EscWhileRecording => {
            std::thread::sleep(Duration::from_millis(500));
            tap(keys::VK_ESCAPE);
        }
        Kind::FocusMoved => {
            std::thread::sleep(Duration::from_millis(500));
            focus::pin(Some(Some(ui.edit_b)));
        }
        Kind::FocusLost => {
            std::thread::sleep(Duration::from_millis(500));
            focus::pin(Some(None));
        }
        _ => {}
    }
    let hold = *HOLD.get().expect("hold set");
    std::thread::sleep(hold.saturating_sub(pressed.elapsed()));
    // The tester's target app may act on the release (flip the focus, stay busy).
    if let Some(flag) = std::env::var_os("GV_RELEASE_FLAG") {
        let _ = std::fs::write(flag, b"released");
    }
    let released = Instant::now();
    release_shortcut();
    if kind == Kind::EscWhileTranscribing {
        wait_phase(&["transcribing"], Duration::from_secs(5));
        // Transcribing starts before the upload reaches the server. Escape only
        // after it does, so the cycle always covers a cancelled in-flight request.
        wait_requests(mock, r0 + 1, Duration::from_secs(5));
        tap(keys::VK_ESCAPE);
    }
    if kind == Kind::EscWhilePasting {
        wait_phase(&["pasting"], Duration::from_secs(10));
        tap(keys::VK_ESCAPE);
    }
    let mut notice = None;
    if kind != Kind::NetworkError && wait_phase(&["idle", "error"], PHASE_TIMEOUT) && phase() == "error" {
        notice = engine().snapshot().error;
        engine().cancel_dictation();
    }
    if kind == Kind::NetworkError && wait_phase(&["error"], PHASE_TIMEOUT) {
        // The error notice holds for 5 s; dismiss it as Esc would.
        engine().cancel_dictation();
    }
    wait_phase(&["idle"], PHASE_TIMEOUT);
    let release_to_idle_ms = released.elapsed().as_secs_f64() * 1000.0;
    if kind == Kind::EscAfterDone {
        tap(keys::VK_ESCAPE);
        std::thread::sleep(Duration::from_millis(200));
    }
    if kind == Kind::EscWhileTranscribing {
        // Let the slow mock answer: the late result must be dropped.
        std::thread::sleep(Duration::from_millis(1800));
    }
    let snapshot = engine().snapshot();
    let streams_after = wait_streams_closed();
    let inserted_a = count(&Ui::text(target_a)).saturating_sub(a0);
    let inserted_b = count(&Ui::text(ui.edit_b)).saturating_sub(b0);
    let requests = mock.requests() - r0;
    let (expected_a, expected_b) = kind.expected_inserts();
    let hud_ok = hud.is_some_and(|(ms, kept)| ms <= HUD_MAX_MS && kept);
    let requests_ok = match kind {
        Kind::Silence | Kind::EscWhileRecording => requests == 0,
        Kind::Normal
        | Kind::Refused
        | Kind::FocusMoved
        | Kind::FocusLost
        | Kind::EscWhileTranscribing
        | Kind::EscWhilePasting
        | Kind::EscAfterDone => requests == 1,
        Kind::NetworkError => requests >= 1,
    };
    let pass = hud_ok
        && streams_while_recording <= 1
        && streams_after == 0
        && (inserted_a, inserted_b) == (expected_a, expected_b)
        && requests_ok
        && (kind != Kind::Refused || notice.is_some())
        && snapshot.phase == "idle";
    if let Some(dir) = shots {
        let _ = ui::snapshot(ui.target, &dir.join("target-after-cycle.bmp"));
    }
    Cycle {
        n,
        kind,
        hud_ms: hud.map(|(ms, _)| ms),
        hud_kept_foreground: hud.is_some_and(|(_, kept)| kept),
        streams_while_recording,
        streams_after,
        inserted_a,
        inserted_b,
        expected: expected_a + expected_b,
        requests,
        release_to_idle_ms,
        final_phase: snapshot.phase.to_owned(),
        message: snapshot.message,
        notice,
        pass,
        skipped: false,
    }
}

impl Cycle {
    /// The tester's window was not in front: nothing was pressed or typed.
    fn skipped(n: usize, kind: Kind) -> Cycle {
        Cycle {
            n,
            kind,
            hud_ms: None,
            hud_kept_foreground: false,
            streams_while_recording: 0,
            streams_after: 0,
            inserted_a: 0,
            inserted_b: 0,
            expected: {
                let (a, b) = kind.expected_inserts();
                a + b
            },
            requests: 0,
            release_to_idle_ms: 0.0,
            final_phase: "skipped".into(),
            message: Some("the test window was not in the foreground".into()),
            notice: None,
            pass: false,
            skipped: true,
        }
    }
}

fn load_clip(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let (info, samples) = decode_wav(&bytes).map_err(|e| e.to_string())?;
    let floats: Vec<f32> = samples.iter().map(|s| f32::from(*s) / 32768.0).collect();
    Ok((gemvoice_core::wav::downmix(&floats, usize::from(info.channels)), info.sample_rate))
}

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn hud_state(phase: Phase) -> u8 {
    match phase {
        Phase::Recording => 1,
        Phase::Transcribing | Phase::Pasting => 2,
        Phase::Error => 3,
        Phase::Idle | Phase::Cancelling => 0,
    }
}

/// Neither the transcript nor the dummy key may appear in the debug log.
fn logs_are_clean(dir: &Path, key: &str) -> (bool, usize) {
    let mut lines = 0;
    let mut clean = true;
    for entry in std::fs::read_dir(dir.join("logs")).into_iter().flatten().flatten() {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        lines += text.lines().count();
        clean &= !text.contains(TRANSCRIPT) && !text.contains("Xin ch") && !text.contains(key);
    }
    (clean, lines)
}

pub fn main() -> ExitCode {
    let (Some(wav), Some(out)) = (arg("--wav"), arg("--out")) else {
        eprintln!(
            "usage: gemvoice-win-harness --wav <speech.wav> --out <dir> [--cycles 10] [--hotkey default|f18] [--foreground <hwnd>] [--plan normal,refused,esc-recording,esc-transcribing,esc-pasting,esc-late]"
        );
        return ExitCode::FAILURE;
    };
    let cycles: usize = arg("--cycles").and_then(|c| c.parse().ok()).unwrap_or(10);
    let Some(data_dir) = std::env::var_os("GEMVOICE_DATA_DIR").map(PathBuf::from) else {
        eprintln!("set GEMVOICE_DATA_DIR to a throwaway folder");
        return ExitCode::FAILURE;
    };
    let out = PathBuf::from(out);
    let _ = std::fs::create_dir_all(&out);
    let speech = match load_clip(Path::new(&wav)) {
        Ok(clip) => clip,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let clip = Duration::from_secs_f64(speech.0.len() as f64 / f64::from(speech.1));
    let _ = HOLD.set(clip + HOLD_PAST_CLIP);
    // --hotkey f18 writes F18 into the fresh profile first; the default
    // leaves the profile empty and presses the Windows default, Ctrl+Win.
    let f18 = arg("--hotkey").as_deref() == Some("f18");
    if f18 {
        let settings = Settings { hotkey: Hotkey::f18(), ..Settings::default() };
        if let Err(e) = Store::new(&data_dir).save_settings(&settings) {
            eprintln!("could not write the F18 fixture: {e}");
            return ExitCode::FAILURE;
        }
    }
    let _ =
        FOREGROUND.set(arg("--foreground").and_then(|h| isize::from_str_radix(h.trim_start_matches("0x"), 16).ok()));
    let _ = SHORTCUT.set(if f18 { vec![keys::VK_F18] } else { vec![keys::VK_LCONTROL, VK_LWIN] });
    let silence = (vec![0.0f32; speech.1 as usize * 3], speech.1);
    let dummy_key = "offline-dummy-key-not-a-real-key";
    let (mock, listener) = Mock::bind();
    // SAFETY: set before any other thread of this process exists.
    unsafe {
        std::env::set_var("GEMVOICE_API_BASE", &mock.base);
        std::env::set_var("GEMINI_API_KEY", dummy_key);
    }
    mock.serve(listener);
    let clipboard_before = unsafe { GetClipboardSequenceNumber() };
    let foreground_before = ui::foreground();
    audio::inject(Some(speech.clone()));
    let ui = Ui::start();
    let engine = ENGINE.get_or_init(|| Engine::start(Store::new(&data_dir)));
    engine.on_view_change(|| {
        let (phase, _) = ENGINE.get().map_or((Phase::Idle, Default::default()), Engine::hud_state);
        Ui::sync_hud(hud_state(phase));
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !engine.key_tap_active() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let hook_installed = engine.key_tap_active();
    let hotkey_label = engine.snapshot().hotkey_label;
    println!("shortcut under test: {hotkey_label} (hold {} ms)", HOLD.get().map_or(0, Duration::as_millis));
    println!("hook installed (WH_KEYBOARD_LL): {hook_installed}");
    println!("HUD never activates (NOACTIVATE|TRANSPARENT|TOOLWINDOW): {}", ui.hud_never_activates());

    // A real window has one field and is never moved by the harness, so the target and focus
    // cases stay with the pinned controls.
    let foreground = foreground_target().is_some();
    let chosen: Option<Vec<Kind>> = arg("--plan").map(|p| p.split(',').filter_map(Kind::parse).collect());
    let cycles = chosen.as_ref().map_or(cycles, Vec::len);
    let plan = |n: usize| match n % 10 {
        _ if chosen.is_some() => chosen.as_ref().map_or(Kind::Normal, |c| c[n - 1]),
        6 => Kind::EscWhileRecording,
        7 => Kind::EscWhileTranscribing,
        8 if !foreground => Kind::FocusMoved,
        9 if !foreground => Kind::FocusLost,
        _ => Kind::Normal,
    };
    let mut results = Vec::new();
    for n in 1..=cycles {
        let kind = plan(n);
        let cycle = run_cycle(n, kind, &ui, &mock, (n == 1).then_some(out.as_path()));
        println!(
            "cycle {:>2} {:<22} hud {:>6} ms  inserted A {} B {} (want A {} B {})  requests {}  streams after {}  -> {}",
            cycle.n,
            format!("{:?}", cycle.kind),
            cycle.hud_ms.map_or("-".into(), |ms| format!("{ms:.1}")),
            cycle.inserted_a,
            cycle.inserted_b,
            kind.expected_inserts().0,
            kind.expected_inserts().1,
            cycle.requests,
            cycle.streams_after,
            if cycle.pass { "PASS" } else { "FAIL" }
        );
        results.push(cycle);
    }
    audio::inject(Some(silence));
    let silent = run_cycle(cycles + 1, Kind::Silence, &ui, &mock, None);
    audio::inject(Some(speech));
    let network = run_cycle(cycles + 2, Kind::NetworkError, &ui, &mock, None);
    for extra in [&silent, &network] {
        println!(
            "extra    {:<22} requests {}  inserted {}  message {:?} -> {}",
            format!("{:?}", extra.kind),
            extra.requests,
            extra.inserted_a + extra.inserted_b,
            extra.message,
            if extra.pass { "PASS" } else { "FAIL" }
        );
    }
    let _ = ui::snapshot(ui.target, &out.join("target-final.bmp"));
    engine.shutdown(Duration::from_secs(3));
    let streams_end = audio::open_streams();
    let clipboard_after = unsafe { GetClipboardSequenceNumber() };
    let (logs_clean, log_lines) = logs_are_clean(&data_dir, dummy_key);
    ui.close();

    let hud: Vec<f64> = results.iter().filter_map(|c| c.hud_ms).collect();
    let mut sorted = hud.clone();
    sorted.sort_by(f64::total_cmp);
    let p = |q: f64| sorted.get(((sorted.len() as f64 - 1.0) * q).round() as usize).copied();
    let normal_inserts: usize = results.iter().filter(|c| c.kind == Kind::Normal).map(|c| c.inserted_a).sum();
    let normal_cycles = results.iter().filter(|c| c.kind == Kind::Normal).count();
    let duplicates = results
        .iter()
        .filter(|c| {
            let (a, b) = c.kind.expected_inserts();
            c.inserted_a > a || c.inserted_b > b
        })
        .count();
    let checks = [
        ("hook installed", hook_installed),
        ("HUD styles never activate", ui.hud_never_activates()),
        ("all cycles pass", results.iter().all(|c| c.pass)),
        ("HUD max <= 250 ms", hud.len() == cycles && sorted.last().is_some_and(|m| *m <= HUD_MAX_MS)),
        ("duplicate or stray insertions == 0", duplicates == 0),
        ("one insertion per normal cycle", normal_inserts == normal_cycles),
        ("streams closed after every cycle", results.iter().all(|c| c.streams_after == 0) && streams_end == 0),
        ("silence: no request, no insertion", silent.pass),
        ("network error: no insertion", network.pass),
        ("clipboard sequence unchanged", clipboard_before == clipboard_after),
        ("foreground window unchanged", ui::foreground() == foreground_before),
        ("logs hold no transcript or key", logs_clean),
    ];
    let mut all = true;
    for (name, ok) in checks {
        all &= ok;
        println!("{} {name}", if ok { "PASS" } else { "FAIL" });
    }
    let result = json!({
        "hotkey": hotkey_label,
        "hold_ms": HOLD.get().map(Duration::as_millis),
        "cycles": results,
        "silence": silent,
        "network_error": network,
        "hud_ms": { "min": sorted.first(), "p50": p(0.5), "p95": p(0.95), "max": sorted.last() },
        "keyed_requests": mock.keyed(),
        "requests_total": mock.requests(),
        "clipboard_sequence": [clipboard_before, clipboard_after],
        "log_lines": log_lines,
        "checks": checks.iter().map(|(n, ok)| json!({ "check": n, "pass": ok })).collect::<Vec<_>>(),
        "pass": all,
        "note": "offline: mock Gemini on 127.0.0.1 with a dummy key, injected WAV, simulated keys through the hook thread",
    });
    let _ = std::fs::write(out.join("harness-result.json"), serde_json::to_string_pretty(&result).unwrap_or_default());
    println!("{}", if all { "HARNESS PASS" } else { "HARNESS FAIL" });
    if all { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

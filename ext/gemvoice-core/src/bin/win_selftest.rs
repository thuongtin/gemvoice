//! Windows self test on real apps (`test-hooks` only): one case per run
//! against a window the tester opened (Notepad, Edge, a terminal), through
//! the app's real engine or its real delivery, with a test clipboard whose
//! fingerprint must be the same before and after.
//!
//! ```text
//! gemvoice-win-selftest hold-clipboard --out <dir>
//! gemvoice-win-selftest shot --out <dir> --name <case> --target <hwnd hex>
//!     [--wav <file> [--real-keys]] [--text <text>] [--move-to <hwnd hex>]
//!     [--copy-during] [--cancel]
//! ```
//! `hold-clipboard` saves the user's clipboard (refusing to run when it
//! cannot be saved exactly, a format that renders no data included), writes
//! `held.json` and waits for a `release` file in `--out`; then it puts the
//! clipboard back and writes `restored.json`. The clipboard stays in memory
//! only. `shot` refuses to run unless that hold is active in the same `--out`.
//! Reports and output give the text of a case as counts only, and stuck keys
//! as a count, never which keys.
//!
//! `shot` with `--wav` starts the engine on a throwaway `GEMVOICE_DATA_DIR`
//! with the WAV injected as the microphone; the Gemini key is the one the
//! app reads (Credential Manager, then `GEMINI_API_KEY`), never printed or
//! written. The shortcut (Ctrl+Win) goes through the hook thread, or with
//! `--real-keys` through `SendInput` as a user's keys would. Without
//! `--wav`, `--text` goes through `paste::arm` and `paste::deliver` as a
//! dictation's would. Writes `<case>.json`.

#[cfg(not(windows))]
fn main() {
    eprintln!("gemvoice-win-selftest runs on Windows only");
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows_main::main()
}

#[cfg(windows)]
mod windows_main {
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use gemvoice_core::engine::Engine;
    use gemvoice_core::platform::clipboard::{self, Snapshot};
    use gemvoice_core::platform::paste::{self, PasteOutcome};
    use gemvoice_core::platform::{audio, focus, keys};
    use gemvoice_core::settings::Settings;
    use gemvoice_core::storage::Store;
    use gemvoice_core::wav::decode_wav;
    use serde_json::{Value, json};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
        SendInput, SetFocus,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, SW_RESTORE,
        SetForegroundWindow, ShowWindow,
    };

    const VK_LWIN: u32 = 0x5B;

    fn arg(name: &str) -> Option<String> {
        let args: Vec<String> = std::env::args().collect();
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
    }

    fn flag(name: &str) -> bool {
        std::env::args().any(|a| a == name)
    }

    fn hwnd(text: &str) -> Option<HWND> {
        isize::from_str_radix(text.trim_start_matches("0x"), 16).ok().map(|h| h as HWND)
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn register(name: &str) -> u32 {
        let name = wide(name);
        // SAFETY: a NUL-terminated name.
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    /// Five formats: text, HTML, a 2x2 DIB, a file list, a private format.
    fn test_clipboard(tag: &str) -> Snapshot {
        let text: Vec<u8> = format!("GemVoice selftest clipboard {tag}")
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let html = format!(
            "Version:0.9\r\nStartHTML:-1\r\nEndHTML:-1\r\nStartFragment:0\r\nEndFragment:0\r\n<b>GemVoice selftest {tag}</b>\0"
        )
        .into_bytes();
        let mut dib = Vec::new();
        for v in [40u32, 2, 2] {
            dib.extend_from_slice(&v.to_le_bytes());
        }
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&[0u8; 24]);
        dib.extend_from_slice(&[0x10, 0x20, 0x30, 0xFF].repeat(4));
        let mut drop = Vec::new();
        drop.extend_from_slice(&20u32.to_le_bytes());
        drop.extend_from_slice(&[0u8; 12]);
        drop.extend_from_slice(&1u32.to_le_bytes());
        drop.extend(format!(r"C:\GemVoiceSelftest\{tag}.txt").encode_utf16().chain([0, 0]).flat_map(u16::to_le_bytes));
        clipboard::snapshot_of(vec![
            (13, text),
            (register("HTML Format"), html),
            (8, dib),
            (15, drop),
            (register("GemVoice.Selftest.Private"), format!("private {tag}").into_bytes()),
        ])
    }

    fn fingerprint() -> Option<u64> {
        clipboard::read_snapshot().ok().map(|s| s.fingerprint())
    }

    /// The fingerprint `snapshot` reads back with (Windows adds synthesized formats).
    fn put(snapshot: &Snapshot) -> Option<u64> {
        clipboard::write_snapshot(snapshot);
        fingerprint()
    }

    fn class(window: HWND) -> String {
        let mut buffer = [0u16; 256];
        // SAFETY: the buffer and its length match.
        let len = unsafe { GetClassNameW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
        String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
    }

    fn foreground() -> HWND {
        // SAFETY: no arguments.
        unsafe { GetForegroundWindow() }
    }

    fn bring_front(window: HWND) -> bool {
        // SAFETY: plain window calls; the input attachment is undone right away.
        unsafe {
            let ours = GetCurrentThreadId();
            let theirs = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
            let attached = theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, 1) != 0;
            ShowWindow(window, SW_RESTORE);
            BringWindowToTop(window);
            SetForegroundWindow(window);
            SetFocus(window);
            if attached {
                AttachThreadInput(ours, theirs, 0);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if foreground() == window {
                std::thread::sleep(Duration::from_millis(400));
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// One key through `SendInput`, unmarked, as the user's own keyboard would send it.
    fn send_key(vk: u16, scan: u16, extended: bool, down: bool) -> u32 {
        let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        };
        // SAFETY: one valid INPUT.
        unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) }
    }

    /// How many of the paste's keys (Shift, Ctrl, Alt, Windows, V) Windows
    /// still sees down: a stuck key after a paste. Only the count is kept,
    /// never which keys.
    fn keys_down() -> usize {
        [0x10, 0x11, 0x12, 0x5B, 0x5C, 0x56]
            .into_iter()
            // SAFETY: a plain virtual-key query.
            .filter(|vk| unsafe { GetAsyncKeyState(*vk) } as u16 & 0x8000 != 0)
            .count()
    }

    /// The text of a case as counts only, never the text itself.
    fn text_summary(text: Option<&str>) -> Value {
        text.map_or(Value::Null, |t| json!({ "chars": t.chars().count(), "words": t.split_whitespace().count() }))
    }

    /// Whether a `hold-clipboard` for `out` holds the user's clipboard now
    /// (saved, not yet released or restored).
    fn clipboard_held(out: &Path) -> bool {
        out.join("held.json").exists() && !out.join("release").exists() && !out.join("restored.json").exists()
    }

    fn load_clip(path: &Path) -> Result<(Vec<f32>, u32), String> {
        let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let (info, samples) = decode_wav(&bytes).map_err(|e| e.to_string())?;
        let floats: Vec<f32> = samples.iter().map(|s| f32::from(*s) / 32768.0).collect();
        Ok((gemvoice_core::wav::downmix(&floats, usize::from(info.channels)), info.sample_rate))
    }

    /// The last value of `field` in `event` lines of the throwaway profile's log.
    fn last_logged(data_dir: &Path, event: &str, field: &str) -> Option<Value> {
        let mut found = None;
        for entry in std::fs::read_dir(data_dir.join("logs")).into_iter().flatten().flatten() {
            for line in std::fs::read_to_string(entry.path()).unwrap_or_default().lines() {
                if let Ok(v) = serde_json::from_str::<Value>(line)
                    && v["event"] == event
                {
                    found = Some(v[field].clone());
                }
            }
        }
        found
    }

    /// Log lines that would leak a key or a transcript.
    fn log_leaks(data_dir: &Path, transcript: &str) -> (usize, usize) {
        let mut lines = 0;
        let mut leaks = 0;
        for entry in std::fs::read_dir(data_dir.join("logs")).into_iter().flatten().flatten() {
            for line in std::fs::read_to_string(entry.path()).unwrap_or_default().lines() {
                lines += 1;
                let leaked = line.contains("AIza") || (transcript.len() > 8 && line.contains(transcript));
                leaks += usize::from(leaked);
            }
        }
        (lines, leaks)
    }

    fn hold_clipboard(out: &Path) -> ExitCode {
        let users = match clipboard::read_snapshot() {
            Ok(users) if users.unrendered() == 0 => users,
            Ok(users) => {
                eprintln!(
                    "{} clipboard format(s) gave no data and could not be saved; nothing was run",
                    users.unrendered()
                );
                return ExitCode::FAILURE;
            }
            Err(why) => {
                eprintln!("the clipboard cannot be saved exactly ({why:?}); nothing was run");
                return ExitCode::FAILURE;
            }
        };
        let held = json!({
            "fingerprint": format!("{:016x}", users.fingerprint()),
            "formats": users.formats(),
            "bytes": users.bytes(),
            "unrendered": users.unrendered(),
        });
        let _ = std::fs::write(out.join("held.json"), held.to_string());
        println!("held {held}");
        while !out.join("release").exists() {
            std::thread::sleep(Duration::from_millis(250));
        }
        let restored = clipboard::write_snapshot(&users);
        std::thread::sleep(Duration::from_millis(500));
        let after = clipboard::read_snapshot().ok();
        // Windows adds synthesized formats on read, so compare a read of what was put back
        // with a fresh read: put back again and read once more.
        let again = after.as_ref().map(Snapshot::fingerprint);
        let result = json!({
            "restored": restored,
            "fingerprint_saved": format!("{:016x}", users.fingerprint()),
            "fingerprint_after": again.map(|f| format!("{f:016x}")),
            "formats_after": after.as_ref().map(Snapshot::formats),
            "same": again == Some(users.fingerprint()),
        });
        let _ = std::fs::write(out.join("restored.json"), result.to_string());
        println!("restored {result}");
        if restored { ExitCode::SUCCESS } else { ExitCode::FAILURE }
    }

    /// One delivery of `text` into the foreground window, as a dictation's.
    fn direct(text: &str, move_to: Option<HWND>, copy_during: Option<Snapshot>, cancel: bool) -> PasteOutcome {
        paste::arm(focus::capture());
        std::thread::sleep(Duration::from_millis(500));
        if let Some(window) = move_to {
            bring_front(window);
        }
        let (tx, rx) = mpsc::channel();
        let owned = text.to_owned();
        let worker = std::thread::spawn(move || {
            paste::deliver(&owned, true, true, |outcome| {
                let _ = tx.send(outcome);
            });
        });
        if let Some(theirs) = copy_during {
            std::thread::sleep(Duration::from_millis(40));
            clipboard::write_snapshot(&theirs);
        }
        if cancel {
            std::thread::sleep(Duration::from_millis(20));
            paste::cancel();
        }
        let outcome = rx.recv_timeout(Duration::from_secs(15)).unwrap_or(PasteOutcome::Failed);
        let _ = worker.join();
        outcome
    }

    struct Dictation {
        phase: String,
        error: Option<String>,
        message: Option<String>,
        transcript: Option<String>,
        history_persisted: bool,
        outcome: Option<Value>,
        hold_ms: u128,
        release_to_idle_ms: u128,
        requests: Option<Value>,
        log_lines: usize,
        log_leaks: usize,
        mask: Option<Value>,
    }

    fn wait_phase(engine: &Engine, want: &[&str], timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if want.contains(&engine.snapshot().phase) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// One dictation through the engine: the WAV as the microphone, the
    /// default shortcut (Ctrl+Win) held for the clip and released.
    fn dictation(data_dir: &Path, wav: &Path, move_to: Option<HWND>, cancel: bool) -> Result<Dictation, String> {
        let clip = load_clip(wav)?;
        let length = Duration::from_secs_f64(clip.0.len() as f64 / f64::from(clip.1));
        let settings = Settings { language_codes: vec!["vi".into()], ..Settings::default() };
        Store::new(data_dir).save_settings(&settings).map_err(|e| e.to_string())?;
        audio::inject(Some(clip));
        let engine = Engine::start(Store::new(data_dir));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !engine.key_tap_active() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !engine.key_tap_active() {
            return Err("the key hook did not start".into());
        }
        let real = flag("--real-keys");
        let press = |down: bool| {
            if real {
                if down {
                    send_key(0xA2, 0x1D, false, true);
                    send_key(VK_LWIN as u16, 0x5B, true, true);
                } else {
                    send_key(VK_LWIN as u16, 0x5B, true, false);
                    send_key(0xA2, 0x1D, false, false);
                }
            } else if down {
                engine.simulate_key(keys::VK_LCONTROL, true);
                engine.simulate_key(VK_LWIN, true);
            } else {
                engine.simulate_key(VK_LWIN, false);
                engine.simulate_key(keys::VK_LCONTROL, false);
            }
        };
        let pressed = Instant::now();
        press(true);
        let hold = length + Duration::from_millis(700);
        if let Some(window) = move_to {
            std::thread::sleep(Duration::from_millis(800));
            bring_front(window);
        }
        std::thread::sleep(hold.saturating_sub(pressed.elapsed()));
        let released = Instant::now();
        press(false);
        if cancel {
            std::thread::sleep(Duration::from_millis(60));
            if real {
                send_key(0x1B, 0x01, false, true);
                send_key(0x1B, 0x01, false, false);
            } else {
                engine.simulate_key(keys::VK_ESCAPE, true);
                engine.simulate_key(keys::VK_ESCAPE, false);
            }
        }
        let mut error = None;
        if wait_phase(&engine, &["idle", "error"], Duration::from_secs(40)) && engine.snapshot().phase == "error" {
            error = engine.snapshot().error;
            engine.cancel_dictation();
        }
        wait_phase(&engine, &["idle"], Duration::from_secs(10));
        let release_to_idle_ms = released.elapsed().as_millis();
        let snapshot = engine.snapshot();
        engine.shutdown(Duration::from_secs(3));
        let transcript = snapshot.latest.as_ref().map(|e| e.transcript.clone());
        let history_persisted = snapshot.latest.as_ref().is_some_and(|latest| {
            Store::new(data_dir)
                .load_history()
                .entries
                .iter()
                .any(|saved| saved.id == latest.id && saved.transcript == latest.transcript)
        });
        let (log_lines, log_leaks) = log_leaks(data_dir, transcript.as_deref().unwrap_or(""));
        Ok(Dictation {
            phase: snapshot.phase.to_owned(),
            error,
            message: snapshot.message,
            transcript,
            history_persisted,
            outcome: last_logged(data_dir, "paste.deliver", "outcome"),
            hold_ms: hold.as_millis(),
            release_to_idle_ms,
            requests: last_logged(data_dir, "gemini.http", "status"),
            log_lines,
            log_leaks,
            mask: last_logged(data_dir, "keytap.mask_refused", "error"),
        })
    }

    fn shot(out: &Path) -> ExitCode {
        let (Some(name), Some(target)) = (arg("--name"), arg("--target").as_deref().and_then(hwnd)) else {
            eprintln!("shot needs --name and --target");
            return ExitCode::FAILURE;
        };
        // A shot replaces the clipboard with test data: only while
        // hold-clipboard keeps the user's own clipboard safe.
        if !clipboard_held(out) {
            eprintln!("run hold-clipboard --out {} first; nothing was run", out.display());
            return ExitCode::FAILURE;
        }
        let move_to = arg("--move-to").as_deref().and_then(hwnd);
        let started = Instant::now();
        let before = put(&test_clipboard(&name));
        let front = bring_front(target);
        let target_class = class(target);
        let mut result = json!({
            "case": name,
            "target": format!("{:x}", target as isize),
            "target_class": target_class,
            "front": front,
        });
        let theirs = flag("--copy-during").then(|| test_clipboard(&format!("{name}-other-app")));
        let theirs_print = theirs.as_ref().map(|s| {
            // The fingerprint the other app's copy reads back with, then the test clipboard again.
            let print = put(s);
            put(&test_clipboard(&name));
            print
        });
        if !front {
            result["error"] = json!("the target did not come to the front");
        } else if let Some(wav) = arg("--wav") {
            let data_dir = match std::env::var_os("GEMVOICE_DATA_DIR") {
                Some(dir) => PathBuf::from(dir),
                None => {
                    eprintln!("set GEMVOICE_DATA_DIR to a throwaway folder");
                    return ExitCode::FAILURE;
                }
            };
            match dictation(&data_dir, Path::new(&wav), move_to, flag("--cancel")) {
                Ok(d) => {
                    result["mode"] =
                        json!(if flag("--real-keys") { "engine, SendInput keys" } else { "engine, hook-thread keys" });
                    result["phase"] = json!(d.phase);
                    result["error"] = json!(d.error);
                    result["message"] = json!(d.message);
                    result["transcript"] = text_summary(d.transcript.as_deref());
                    result["history_persisted"] = json!(d.history_persisted);
                    result["outcome"] = d.outcome.unwrap_or(Value::Null);
                    result["hold_ms"] = json!(d.hold_ms);
                    result["release_to_idle_ms"] = json!(d.release_to_idle_ms);
                    result["gemini_status"] = d.requests.unwrap_or(Value::Null);
                    result["log_lines"] = json!(d.log_lines);
                    result["log_leaks"] = json!(d.log_leaks);
                    result["mask_refused"] = d.mask.unwrap_or(Value::Null);
                }
                Err(e) => result["error"] = json!(e),
            }
        } else {
            let text = arg("--text").unwrap_or_else(|| "GemVoice selftest".into());
            gemvoice_core::debug_log::init(out.join("logs"), true);
            let outcome = direct(&text, move_to, theirs.clone(), flag("--cancel"));
            result["mode"] = json!("direct delivery");
            result["outcome"] = json!(outcome);
            result["transcript"] = text_summary(Some(&text));
        }
        let after = fingerprint();
        result["foreground_after_is_target"] = json!(foreground() == target);
        result["clipboard_before"] = json!(before.map(|f| format!("{f:016x}")));
        result["clipboard_after"] = json!(after.map(|f| format!("{f:016x}")));
        result["clipboard_same"] = json!(before.is_some() && before == after);
        if let Some(print) = theirs_print {
            result["other_app_copy_kept"] = json!(print.is_some() && print == after);
        }
        result["keys_down_after"] = json!(keys_down());
        result["seconds"] = json!(started.elapsed().as_secs_f32());
        let _ =
            std::fs::write(out.join(format!("{name}.json")), serde_json::to_string_pretty(&result).unwrap_or_default());
        println!("{}", serde_json::to_string(&result).unwrap_or_default());
        ExitCode::SUCCESS
    }

    pub fn main() -> ExitCode {
        let Some(out) = arg("--out").map(PathBuf::from) else {
            eprintln!("usage: gemvoice-win-selftest hold-clipboard|shot --out <dir> ...");
            return ExitCode::FAILURE;
        };
        let _ = std::fs::create_dir_all(&out);
        match std::env::args().nth(1).as_deref() {
            Some("hold-clipboard") => hold_clipboard(&out),
            Some("shot") => shot(&out),
            _ => {
                eprintln!("usage: gemvoice-win-selftest hold-clipboard|shot --out <dir> ...");
                ExitCode::FAILURE
            }
        }
    }
}

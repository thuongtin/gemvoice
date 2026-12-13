//! Windows clipboard insertion harness (`test-hooks` only): drives the
//! app's real delivery (`platform::paste::arm` and `deliver`, with the
//! clipboard insertion on) into fields of a local test page shown by Edge in
//! app mode with a throwaway profile, and into classic Edit and RichEdit
//! controls of a window of its own. The page writes every field's value
//! into its window title, so results are read without UI Automation.
//!
//! The user's clipboard is saved first (the harness refuses to start when
//! it cannot be saved exactly) and put back at the end; every case runs on
//! a test clipboard of several formats (Unicode text, HTML, a DIB image, a
//! file list, a private format), whose fingerprint must be the same before
//! and after each paste. Only test data is ever put on the clipboard.
//!
//! gemvoice-win-clipboard --out <dir>
//!
//! Cases: each field type; the focus moved to another window before the
//! paste; another app copying while the paste waits (before the keys) and
//! right after it (during the restore delay); a cancel while it waits;
//! text outside the Basic Multilingual Plane. Writes `clipboard-result.json`
//! to `--out`; exit code 0 when every case that ran passes.

#[cfg(not(windows))]
fn main() {
    eprintln!("gemvoice-win-clipboard runs on Windows only");
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows_main::main()
}

#[cfg(windows)]
mod windows_main {
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use gemvoice_core::platform::clipboard::{self, Snapshot};
    use gemvoice_core::platform::focus;
    use gemvoice_core::platform::key_tap::KeyTap;
    use gemvoice_core::platform::paste::{self, PasteOutcome};
    use serde_json::{Value, json};
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, SetFocus,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, PostMessageW,
        SW_RESTORE, SetForegroundWindow, ShowWindow, WM_CLOSE,
    };

    const EDGE: &str = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";

    /// The test page: three fields; every change goes into the title as
    /// `GVT|<field>|<a>|<b>|<c>`, with the field named in the hash focused.
    const PAGE: &str = r##"<!doctype html><meta charset="utf-8"><title>GVT|load</title>
<body style="font:16px sans-serif">
<input id="a" style="width:90%"><br><textarea id="b" style="width:90%"></textarea>
<div id="c" contenteditable="true" style="border:1px solid #888;min-height:2em;width:90%"></div>
<script>
const f = (location.hash || "#a").slice(1);
const show = () => { document.title = ["GVT", f, a.value, b.value, c.innerText.trim()].join("|"); };
for (const el of [a, b, c]) el.addEventListener("input", show);
window.addEventListener("load", () => { document.getElementById(f).focus(); show(); });
</script>"##;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn register(name: &str) -> u32 {
        let name = wide(name);
        // SAFETY: a NUL-terminated name.
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    /// A test clipboard of five formats: text, HTML, a 2x2 DIB, a file list
    /// and a private format.
    fn test_clipboard(tag: &str) -> Snapshot {
        let text: Vec<u8> = format!("GemVoice harness clipboard {tag}")
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let html = format!(
            "Version:0.9\r\nStartHTML:-1\r\nEndHTML:-1\r\nStartFragment:0\r\nEndFragment:0\r\n<b>GemVoice harness {tag}</b>\0"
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
        // DROPFILES: offset 20, wide names, one name, double NUL.
        let mut drop = Vec::new();
        drop.extend_from_slice(&20u32.to_le_bytes());
        drop.extend_from_slice(&[0u8; 12]);
        drop.extend_from_slice(&1u32.to_le_bytes());
        let name = format!(r"C:\GemVoiceHarness\{tag}.txt");
        drop.extend(name.encode_utf16().chain([0, 0]).flat_map(u16::to_le_bytes));
        let private = format!("private bytes {tag}").into_bytes();
        clipboard::snapshot_of(vec![
            (13, text),
            (register("HTML Format"), html),
            (8, dib),
            (15, drop),
            (register("GemVoice.Harness.Private"), private),
        ])
    }

    fn title(window: HWND) -> String {
        let mut buffer = [0u16; 512];
        // SAFETY: the buffer and its length match.
        let len = unsafe { GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
        String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
    }

    /// Top-level windows whose title starts with `prefix`.
    fn windows_titled(prefix: &str) -> Vec<HWND> {
        struct Found(Vec<HWND>, String);
        unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> i32 {
            // SAFETY: `data` is the `Found` below, alive for the call.
            let found = unsafe { &mut *(data as *mut Found) };
            if title(window).starts_with(&found.1) {
                found.0.push(window);
            }
            1
        }
        let mut found = Found(Vec::new(), prefix.to_owned());
        // SAFETY: the callback only uses `found` during the call.
        unsafe { EnumWindows(Some(visit), &mut found as *mut Found as LPARAM) };
        found.0
    }

    /// Brings `window` to the front (attaching to the foreground thread's
    /// input for the call, the usual way a test driver gets the right).
    fn bring_front(window: HWND) -> bool {
        // SAFETY: plain window calls; the attachment is undone right away.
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
            // SAFETY: no arguments.
            if unsafe { GetForegroundWindow() } == window {
                // Let the page settle its focus before the target is armed.
                std::thread::sleep(Duration::from_millis(400));
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Presses or releases Shift (marked as GemVoice's, so its hook would skip it).
    fn shift(down: bool) {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0x10,
                    wScan: 0x2A,
                    dwFlags: if down { 0 } else { KEYEVENTF_KEYUP },
                    time: 0,
                    dwExtraInfo: 0x4756_5053,
                },
            },
        };
        // SAFETY: one valid INPUT.
        unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
    }

    /// Opens the page in Edge app mode with the field `field` focused; its window.
    fn open_page(edge_profile: &Path, page: &Path, field: &str) -> Option<HWND> {
        let before = windows_titled("GVT|");
        let url = format!("file:///{}#{field}", page.to_string_lossy().replace('\\', "/"));
        Command::new(EDGE)
            .arg(format!("--user-data-dir={}", edge_profile.display()))
            .args(["--no-first-run", "--no-default-browser-check", "--disable-sync", "--new-window"])
            .arg(format!("--app={url}"))
            .spawn()
            .ok()?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let prefix = format!("GVT|{field}|");
            if let Some(window) = windows_titled(&prefix).into_iter().find(|w| !before.contains(w)) {
                return Some(window);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    /// The value of `field` the page reports in its title.
    fn field_value(window: HWND, field: &str) -> Option<String> {
        let t = title(window);
        let parts: Vec<&str> = t.split('|').collect();
        let index = match field {
            "a" => 2,
            "b" => 3,
            _ => 4,
        };
        parts.get(index).map(|s| (*s).to_owned())
    }

    /// One delivery into whatever has the focus now, armed now.
    fn deliver(text: &str, during: impl FnOnce() + Send + 'static) -> PasteOutcome {
        paste::allow_clipboard(true);
        paste::arm(focus::capture());
        // A dictation lasts longer than the arm's settle read (300 ms).
        std::thread::sleep(Duration::from_millis(500));
        let (tx, rx) = mpsc::channel();
        let owned = text.to_owned();
        let worker = std::thread::spawn(move || {
            paste::deliver(&owned, true, true, |outcome| {
                let _ = tx.send(outcome);
            });
        });
        during();
        let outcome = rx.recv_timeout(Duration::from_secs(15)).unwrap_or(PasteOutcome::Failed);
        let _ = worker.join();
        outcome
    }

    fn fingerprint() -> Option<u64> {
        clipboard::read_snapshot().ok().map(|s| s.fingerprint())
    }

    /// The fingerprint `snapshot` reads back with once on the clipboard
    /// (Windows adds the formats it makes from text and images).
    fn read_back(snapshot: &Snapshot) -> Option<u64> {
        clipboard::write_snapshot(snapshot);
        fingerprint()
    }

    struct Run {
        cases: Vec<Value>,
        failed: usize,
    }

    impl Run {
        fn case(&mut self, name: &str, pass: bool, detail: Value) {
            if !pass {
                self.failed += 1;
            }
            println!("{} {name}", if pass { "PASS" } else { "FAIL" });
            self.cases.push(json!({ "case": name, "pass": pass, "detail": detail }));
        }
    }

    fn check_ownership_at_close(run: &mut Run) {
        let writer = clipboard::Owner::new();
        let other = clipboard::Owner::new();
        let text = "same marked clipboard text";
        let written = writer.open().is_some_and(|session| session.put_private_text(text));
        let reader = other.open();
        let expected = clipboard::sequence();
        let observed = writer.owned_sequence();
        run.case(
            "C3 clipboard held by a reader: the writer can identify its closed write",
            written && reader.is_some() && observed == Some(expected),
            json!({ "written": written, "reader_open": reader.is_some(), "sequence_matches": observed == Some(expected) }),
        );
        let copied = reader.is_some_and(|session| session.put_private_text(text));
        let old_rejected = writer.owned_sequence().is_none();
        let new_accepted = other.owned_sequence() == Some(clipboard::sequence());
        run.case(
            "C4 another owner copies identical marked text: its sequence is not adopted",
            copied && old_rejected && new_accepted,
            json!({ "copied": copied, "old_rejected": old_rejected, "new_accepted": new_accepted }),
        );
    }

    pub fn main() -> ExitCode {
        let Some(out) = std::env::args().skip_while(|a| a != "--out").nth(1).map(PathBuf::from) else {
            eprintln!("usage: gemvoice-win-clipboard --out <dir>");
            return ExitCode::FAILURE;
        };
        let _ = std::fs::create_dir_all(&out);
        // The delivery's own diagnostics go next to the result, never to the app's data folder.
        gemvoice_core::debug_log::init(out.join("logs"), true);
        // The user's clipboard comes back at the end; a clipboard that cannot
        // be saved exactly is never touched.
        let users = match clipboard::read_snapshot() {
            Ok(users) => users,
            Err(why) => {
                eprintln!("the clipboard cannot be saved exactly ({why:?}); nothing was run");
                return ExitCode::FAILURE;
            }
        };
        let scratch = std::env::temp_dir().join(format!("gv-clipboard-harness-{}", std::process::id()));
        let profile = scratch.join("edge-profile");
        let page = scratch.join("page.html");
        let _ = std::fs::create_dir_all(&profile);
        let _ = std::fs::write(&page, PAGE);
        let mut run = Run { cases: Vec::new(), failed: 0 };
        let started = Instant::now();
        check_ownership_at_close(&mut run);
        // The app's key hook, listening only (its events are dropped), to see
        // it reinstalled as the harness brings windows to the front.
        let tap = KeyTap::start(Arc::new(|_| {}), Arc::new(|| {}), Arc::new(|_| {}));

        let mut opened = Vec::new();
        for field in ["a", "b", "c"] {
            let Some(window) = open_page(&profile, &page, field) else {
                run.case(&format!("open Edge field {field}"), false, json!({ "error": "no window" }));
                continue;
            };
            opened.push(window);
            std::thread::sleep(Duration::from_millis(1500));
            // A. Normal paste into the field, with text outside the BMP (E).
            let test = test_clipboard(field);
            clipboard::write_snapshot(&test);
            let before = fingerprint();
            let front = bring_front(window);
            let text = format!("Đà Nẵng 😀 𝔾 {field}");
            let outcome = deliver(&text, || {});
            std::thread::sleep(Duration::from_millis(900));
            let value = field_value(window, field);
            let after = fingerprint();
            run.case(
                &format!("A/E Edge field {field}: inserted once, clipboard back"),
                front && outcome == PasteOutcome::Pasted && value.as_deref() == Some(text.as_str()) && before == after,
                json!({ "front": front, "outcome": outcome, "value_matches": value.as_deref() == Some(text.as_str()),
                        "clipboard_same": before == after, "before": before, "after": after }),
            );
        }

        if let [first, second, ..] = opened[..] {
            // B. The focus moves to another window between start and paste.
            clipboard::write_snapshot(&test_clipboard("B"));
            let before = fingerprint();
            bring_front(first);
            let old = title(first);
            paste::allow_clipboard(true);
            paste::arm(focus::capture());
            let moved = bring_front(second);
            let (tx, rx) = mpsc::channel();
            paste::deliver("must not appear", true, true, |o| {
                let _ = tx.send(o);
            });
            let outcome = rx.recv().unwrap_or(PasteOutcome::Failed);
            std::thread::sleep(Duration::from_millis(700));
            run.case(
                "B focus moved to another window: nothing pasted, clipboard untouched",
                moved
                    && outcome == PasteOutcome::TargetChanged
                    && title(first) == old
                    && !title(second).contains("must not")
                    && before == fingerprint(),
                json!({ "outcome": outcome, "clipboard_same": before == fingerprint() }),
            );

            // C1. Another app copies while the paste waits for Shift: no keys, theirs stays.
            let theirs = test_clipboard("C1-other-app");
            let theirs_print = read_back(&theirs);
            clipboard::write_snapshot(&test_clipboard("C1"));
            bring_front(first);
            let old = title(first);
            shift(true);
            let outcome = deliver("must not appear", move || {
                std::thread::sleep(Duration::from_millis(300));
                let t = Instant::now();
                let wrote = clipboard::write_snapshot(&theirs);
                println!("  C1 other app wrote={wrote} in {} ms", t.elapsed().as_millis());
                shift(false);
            });
            std::thread::sleep(Duration::from_millis(700));
            run.case(
                "C1 another app copies before the keys: nothing pasted, its copy stays",
                outcome == PasteOutcome::ClipboardChanged && title(first) == old && fingerprint() == theirs_print,
                json!({ "outcome": outcome, "theirs_kept": fingerprint() == theirs_print }),
            );

            // C2. Another app copies right after the paste: the restore leaves it alone.
            let theirs = test_clipboard("C2-other-app");
            let theirs_print = read_back(&theirs);
            clipboard::write_snapshot(&test_clipboard("C2"));
            bring_front(first);
            let (tx, rx) = mpsc::channel();
            paste::allow_clipboard(true);
            paste::arm(focus::capture());
            let worker = std::thread::spawn(move || {
                paste::deliver(" c2", true, true, |o| {
                    let _ = tx.send(o);
                });
            });
            let outcome = rx.recv().unwrap_or(PasteOutcome::Failed);
            std::thread::sleep(Duration::from_millis(100));
            let wrote = clipboard::write_snapshot(&theirs);
            println!("  C2 other app wrote={wrote}");
            let _ = worker.join();
            run.case(
                "C2 another app copies during the restore delay: not overwritten",
                outcome == PasteOutcome::Pasted && fingerprint() == theirs_print,
                json!({ "outcome": outcome, "theirs_kept": fingerprint() == theirs_print }),
            );

            // D. Escape (the app's cancel) while the paste waits: nothing pasted.
            clipboard::write_snapshot(&test_clipboard("D"));
            let before = fingerprint();
            bring_front(first);
            let old = title(first);
            shift(true);
            let outcome = deliver("must not appear", || {
                std::thread::sleep(Duration::from_millis(300));
                paste::cancel();
                shift(false);
            });
            std::thread::sleep(Duration::from_millis(700));
            run.case(
                "D cancel before the keys: nothing pasted, clipboard back",
                outcome == PasteOutcome::Cancelled && title(first) == old && before == fingerprint(),
                json!({ "outcome": outcome, "clipboard_same": before == fingerprint() }),
            );
        }

        let rearms = tap.foreground_rearms();
        run.case(
            "H the key hook is reinstalled when the foreground window changes",
            tap.is_active() && rearms >= 4,
            json!({ "foreground_rearms": rearms, "active": tap.is_active() }),
        );
        drop(tap);
        for window in &opened {
            // SAFETY: closing the harness's own Edge windows.
            unsafe { PostMessageW(*window, WM_CLOSE, 0, 0) };
        }
        let restored = clipboard::write_snapshot(&users);
        std::thread::sleep(Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(&scratch);
        let result = json!({
            "cases": run.cases,
            "failed": run.failed,
            "seconds": started.elapsed().as_secs_f32(),
            "users_clipboard_restored": restored,
            "users_clipboard_formats": users.formats(),
        });
        let _ = std::fs::write(
            out.join("clipboard-result.json"),
            serde_json::to_string_pretty(&result).unwrap_or_default(),
        );
        if run.failed == 0 && restored { ExitCode::SUCCESS } else { ExitCode::FAILURE }
    }
}

//! Windows delivery regression harness (`test-hooks` only). Exercises real
//! delivery into Edge app mode with a disposable profile. Edge reports its
//! field values and input, keydown and paste counts in the window title.
//! Clipboard sequence and fingerprint must stay unchanged even transiently.
//!
//! Run on a disposable Windows desktop: gemvoice-win-clipboard --out <dir>
//! The harness saves and restores the clipboard around its own test writes.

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
    use std::time::{Duration, Instant};

    use gemvoice_core::platform::clipboard::{self, Snapshot};
    use gemvoice_core::platform::focus;
    use gemvoice_core::platform::paste::{self, PasteOutcome};
    use serde_json::{Value, json};
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, PostMessageW,
        SW_RESTORE, SetForegroundWindow, ShowWindow, WM_CLOSE,
    };

    const EDGE: &str = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";

    /// The test page: three fields; every change goes into the title as
    /// `GVT|<field>|<a>|<b>|<c>|<events>|<focus>`, with the field named in the hash focused.
    const PAGE: &str = r##"<!doctype html><meta charset="utf-8"><title>GVT|load</title>
<body style="font:16px sans-serif">
<input id="a" style="width:90%"><br><textarea id="b" style="width:90%"></textarea>
<div id="c" contenteditable="true" style="border:1px solid #888;min-height:2em;width:90%"></div>
<script>
const f = (location.hash || "#a").slice(1);
let events = 0;
const show = () => { document.title = ["GVT", f, a.value, b.value, c.innerText.trim(), events, document.activeElement.id, "END"].join("|"); };
for (const event of ["input", "keydown", "keyup", "paste"]) {
  document.addEventListener(event, () => { events++; show(); }, true);
}
document.addEventListener("focusin", show);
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

    fn deliver(text: &str, target: focus::Target) -> PasteOutcome {
        paste::arm(Some(target));
        std::thread::sleep(Duration::from_millis(500));
        let mut result = PasteOutcome::Failed;
        paste::deliver(text, true, true, |outcome| result = outcome);
        result
    }

    fn fingerprint() -> Option<u64> {
        clipboard::read_snapshot().ok().map(|s| s.fingerprint())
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
        let mut opened = Vec::new();
        for field in ["a", "b", "c"] {
            let Some(window) = open_page(&profile, &page, field) else {
                run.case(&format!("open Edge field {field}"), false, json!({ "error": "no window" }));
                continue;
            };
            opened.push(window);
            let front = bring_front(window);
            let Some(target) = focus::capture().filter(|target| front && target.window == window as isize) else {
                run.case(&format!("focus Edge field {field}"), false, json!({}));
                continue;
            };
            let staged = clipboard::write_snapshot(&test_clipboard(field));
            let before = fingerprint();
            let sequence = clipboard::sequence();
            let initial = title(window);
            let outcome = deliver("Đà Nẵng 😀 𝔾", target);
            std::thread::sleep(Duration::from_millis(700));
            let final_title = title(window);
            let page_expected = format!("GVT|{field}||||0|{field}|END");
            let fields_and_events_same = initial.starts_with(&page_expected) && final_title == initial;
            let sequence_same = sequence == clipboard::sequence();
            let contents_same = before.is_some() && before == fingerprint();
            // Chromium may describe a contenteditable element as read-only via UIA.
            let refused = outcome == PasteOutcome::Unsupported || (field == "c" && outcome == PasteOutcome::ReadOnly);
            run.case(
                &format!("Edge field {field}: no clipboard write or paste keys"),
                staged && refused && fields_and_events_same && sequence_same && contents_same,
                json!({ "outcome": outcome, "field_values_and_event_count_same": fields_and_events_same,
                        "clipboard_sequence_same": sequence_same, "clipboard_contents_same": contents_same }),
            );
        }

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

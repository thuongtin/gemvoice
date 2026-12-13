//! Windows delivery regression harness (`test-hooks` only). Exercises real
//! delivery into Edge app mode with a disposable profile. Edge reports its
//! field values and input, keydown and paste counts in the window title.
//! The cold Edge case goes straight from the first capture to arming.
//! Separate cases require an identified, stable field before arming.
//! Clipboard sequence and exact snapshot bytes must stay unchanged.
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
const show = () => { document.title = ["GVT", f, encodeURIComponent(a.value), encodeURIComponent(b.value), encodeURIComponent(c.textContent), events, document.activeElement.id, "END"].join("|"); };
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

    #[derive(Clone, Copy)]
    enum Scenario {
        Cold,
        Identified,
    }

    impl Scenario {
        fn name(self) -> &'static str {
            match self {
                Self::Cold => "cold",
                Self::Identified => "identified",
            }
        }

        fn accepts(self, field: &str, outcome: PasteOutcome) -> bool {
            match self {
                // The first UIA answer can change after the app's own settle
                // read, or it can stabilize in time to reach Unsupported.
                Self::Cold => matches!(outcome, PasteOutcome::TargetChanged | PasteOutcome::Unsupported),
                // Chromium may describe a contenteditable element as read-only.
                Self::Identified => {
                    outcome == PasteOutcome::Unsupported || (field == "c" && outcome == PasteOutcome::ReadOnly)
                }
            }
        }
    }

    fn capture(window: HWND) -> Option<focus::Target> {
        focus::capture().filter(|target| target.window == window as isize)
    }

    fn wait_for_identified(window: HWND) -> Option<focus::Target> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut previous = None;
        while Instant::now() < deadline {
            let now = capture(window).filter(|target| focus::identified_field(*target));
            if now.is_some() && now == previous {
                return now;
            }
            previous = now;
            std::thread::sleep(Duration::from_millis(250));
        }
        None
    }

    #[derive(PartialEq, Eq)]
    struct PageState<'a> {
        field: &'a str,
        values: [&'a str; 3],
        events: u32,
        focus: &'a str,
    }

    fn page_state(title: &str) -> Option<PageState<'_>> {
        let mut parts = title.split('|');
        if parts.next()? != "GVT" {
            return None;
        }
        let field = parts.next()?;
        let values = [parts.next()?, parts.next()?, parts.next()?];
        let events = parts.next()?.parse().ok()?;
        let focus = parts.next()?;
        parts.next()?.starts_with("END").then_some(PageState { field, values, events, focus })
    }

    fn check_case(run: &mut Run, window: HWND, field: &str, case: Scenario) {
        let label = format!("{} Edge field {field}: no clipboard write or paste keys", case.name());
        if !bring_front(window) {
            run.case(&label, false, json!({ "error": "window did not take foreground" }));
            return;
        }
        let staged = clipboard::write_snapshot(&test_clipboard(&format!("{}-{field}", case.name())));
        let before = clipboard::read_snapshot().ok();
        let sequence = clipboard::sequence();
        let initial = title(window);
        // The first capture is the start of the cold test. No repeat,
        // identity probe, or harness-driven warm-up before arming.
        let target = match case {
            Scenario::Cold => capture(window),
            Scenario::Identified => wait_for_identified(window),
        };
        let Some(target) = target else {
            run.case(&label, false, json!({ "error": "required target capture missing" }));
            return;
        };
        let outcome = deliver("Đà Nẵng 😀 𝔾", target);
        std::thread::sleep(Duration::from_millis(700));
        let final_title = title(window);
        let start = page_state(&initial);
        let end = page_state(&final_title);
        let page_ready = start
            .as_ref()
            .is_some_and(|s| s.field == field && s.focus == field && s.events == 0 && s.values == ["", "", ""]);
        let fields_same = matches!((&start, &end), (Some(a), Some(b)) if a.values == b.values && a.focus == b.focus);
        let no_paste_keys = matches!((&start, &end), (Some(a), Some(b)) if a.events == b.events);
        // SAFETY: no arguments; do not query UIA again to check foreground.
        let foreground_same = unsafe { GetForegroundWindow() } == window;
        let after = clipboard::read_snapshot().ok();
        let sequence_same = sequence == clipboard::sequence();
        let bytes_same = matches!((&before, &after), (Some(a), Some(b)) if a == b);
        run.case(
            &label,
            case.accepts(field, outcome)
                && foreground_same
                && page_ready
                && fields_same
                && no_paste_keys
                && staged
                && sequence_same
                && bytes_same,
            json!({
                "outcome": outcome, "initial_element_present": target.element.is_some(),
                "received_stable_identity": matches!(case, Scenario::Identified),
                "foreground_same": foreground_same, "page_ready": page_ready,
                "fields_same": fields_same, "no_input_key_or_paste_events": no_paste_keys,
                "clipboard_staged": staged, "clipboard_sequence_same": sequence_same,
                "clipboard_bytes_same": bytes_same,
            }),
        );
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
        // A new profile and first window keep this case cold. Even the
        // identified case for the same field opens a separate window.
        for (case, field) in [
            (Scenario::Cold, "a"),
            (Scenario::Identified, "a"),
            (Scenario::Identified, "b"),
            (Scenario::Identified, "c"),
        ] {
            let Some(window) = open_page(&profile, &page, field) else {
                run.case(&format!("open {} Edge field {field}", case.name()), false, json!({ "error": "no window" }));
                continue;
            };
            opened.push(window);
            check_case(&mut run, window, field, case);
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
        let receipt = std::fs::write(
            out.join("clipboard-result.json"),
            serde_json::to_string_pretty(&result).unwrap_or_default(),
        );
        if let Err(error) = receipt {
            eprintln!("could not write clipboard-result.json: {error}");
            return ExitCode::FAILURE;
        }
        if run.failed == 0 && restored { ExitCode::SUCCESS } else { ExitCode::FAILURE }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn cold_identity_drift_is_not_a_pass_for_an_identified_field() {
            assert!(Scenario::Cold.accepts("a", PasteOutcome::TargetChanged));
            assert!(Scenario::Cold.accepts("a", PasteOutcome::Unsupported));
            assert!(!Scenario::Identified.accepts("a", PasteOutcome::TargetChanged));
            assert!(Scenario::Identified.accepts("a", PasteOutcome::Unsupported));
            for case in [Scenario::Cold, Scenario::Identified] {
                assert!(!case.accepts("a", PasteOutcome::Pasted));
                assert!(!case.accepts("a", PasteOutcome::Copied));
            }
        }

        #[test]
        fn page_receipt_retains_escaped_values_and_event_count() {
            let state = page_state("GVT|b||%20%7C|%0A|2|b|END - Microsoft Edge").unwrap();
            assert_eq!(state.field, "b");
            assert_eq!(state.values, ["", "%20%7C", "%0A"]);
            assert_eq!(state.events, 2);
            assert_eq!(state.focus, "b");
            assert!(page_state("GVT|b||||0|b").is_none());
        }
    }
}

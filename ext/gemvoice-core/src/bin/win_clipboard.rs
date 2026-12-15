//! Windows delivery regression harness (`test-hooks` only). Exercises real
//! delivery into Edge app mode with a disposable profile. Edge reports its
//! field values and input, keydown and paste counts in the window title.
//! The cold Edge case goes straight from the first capture to arming.
//! Separate cases require an identified, stable field before arming.
//! A successful paste must change the sequence twice and restore all bytes.
//! Refusals must leave field state, events, bytes and sequence untouched.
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

    use super::receipt::{SAMPLE, page_state, pasted_once, sequence_ok};

    /// Synthetic values are escaped so even delimiters survive the title.
    /// Readonly and button cases use real DOM controls, not probe overrides.
    const PAGE: &str = r##"<!doctype html><meta charset="utf-8"><title>GVT|load</title>
<body style="font:16px sans-serif">
<input id="a" style="width:90%"><br><textarea id="b" style="width:90%"></textarea>
<div id="c" contenteditable="true" style="border:1px solid #888;min-height:2em;width:90%"></div>
<input id="d" readonly style="width:90%">
<button id="e" type="button">Not an editor</button>
<script>
const f = (location.hash || "#a").slice(1);
let events = 0, pastes = 0, inputs = 0, chords = 0;
const show = () => {
  const values = ["a","b","c","d","e"].map(id => {
    const node = document.getElementById(id);
    return encodeURIComponent(node.value ?? node.textContent);
  });
  document.title = ["GVT", f, ...values, events, pastes, inputs, chords, document.activeElement.id, "END"].join("|");
};
for (const event of ["input", "keydown", "keyup", "paste"]) {
  document.addEventListener(event, e => {
    events++;
    if (event === "paste") pastes++;
    if (event === "input") inputs++;
    if (event === "keydown" && e.ctrlKey && e.code === "KeyV") chords++;
    show();
  }, true);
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

    fn deliver(case: Scenario, target: focus::Target) -> (PasteOutcome, u32) {
        paste::arm(Some(target));
        std::thread::sleep(Duration::from_millis(500));
        if case == Scenario::Cancelled && !paste::cancel() {
            paste::disarm();
            return (PasteOutcome::Failed, 0);
        }
        let mut result = (PasteOutcome::Failed, 0);
        // The callback runs after SendInput and before the delayed restore.
        let done = |outcome| result = (outcome, clipboard::sequence());
        match case {
            Scenario::Shell | Scenario::Unpreservable => {
                paste::deliver_restricted(SAMPLE, case == Scenario::Shell, done);
            }
            _ => paste::deliver(SAMPLE, case != Scenario::HistoryOnly, true, done),
        }
        result
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Scenario {
        Cold,
        Identified,
        HistoryOnly,
        ReadOnly,
        Button,
        Shell,
        Cancelled,
        Unpreservable,
    }

    impl Scenario {
        fn accepts(self, outcome: PasteOutcome) -> bool {
            match self {
                // A cold UIA tree can change while the first field settles.
                Self::Cold => {
                    matches!(outcome, PasteOutcome::Pasted | PasteOutcome::TargetChanged | PasteOutcome::Unsupported)
                }
                Self::Identified => outcome == PasteOutcome::Pasted,
                Self::HistoryOnly => outcome == PasteOutcome::Kept,
                Self::ReadOnly => outcome == PasteOutcome::ReadOnly,
                Self::Button => outcome == PasteOutcome::Unsupported,
                Self::Shell => outcome == PasteOutcome::Shell,
                Self::Cancelled => outcome == PasteOutcome::Cancelled,
                Self::Unpreservable => outcome == PasteOutcome::ClipboardUnsafe,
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

    fn check_case(run: &mut Run, window: HWND, field: &str, case: Scenario) {
        let label = format!("{case:?} Edge field {field}");
        if !bring_front(window) {
            run.case(&label, false, json!({ "error": "window did not take foreground" }));
            return;
        }
        let staged = clipboard::write_snapshot(&test_clipboard(&format!("{case:?}-{field}")));
        let before = clipboard::read_snapshot().ok();
        let sequence = clipboard::sequence();
        let initial = title(window);
        let Some(start) = page_state(&initial) else {
            run.case(&label, false, json!({"error":"missing initial receipt"}));
            return;
        };
        if !staged
            || before.as_ref().is_none_or(|s| s.formats() < 5 || s.unrendered() != 0)
            || start.field != field
            || start.focus != field
            || start.events != 0
            || start.values != [""; 5]
        {
            run.case(&label, false, json!({"error":"invalid field or clipboard fixture"}));
            return;
        }
        // No identity probe before the cold capture. Every other case
        // requires a real stable non-root UIA identity, even refusals.
        let target = if case == Scenario::Cold { capture(window) } else { wait_for_identified(window) };
        let Some(target) = target else {
            run.case(&label, false, json!({ "error": "required target capture missing" }));
            return;
        };
        let (outcome, offered) = deliver(case, target);
        let restored = clipboard::sequence();
        std::thread::sleep(Duration::from_millis(700));
        let final_title = title(window);
        let end = page_state(&final_title);
        let pasted = outcome == PasteOutcome::Pasted;
        let page_ok = end.is_some_and(|state| if pasted { pasted_once(&state, field) } else { state == start });
        // SAFETY: no arguments; do not query UIA again to check foreground.
        let foreground_same = unsafe { GetForegroundWindow() } == window;
        let after = clipboard::read_snapshot().ok();
        let marks_ok = sequence_ok(pasted, sequence, offered, restored, clipboard::sequence());
        let bytes_same = before == after;
        run.case(
            &label,
            case.accepts(outcome) && foreground_same && page_ok && marks_ok && bytes_same,
            json!({
                "outcome": outcome, "initial_element_present": target.element.is_some(),
                "foreground_same": foreground_same, "field_and_events_ok": page_ok,
                "clipboard_sequence_ok": marks_ok, "clipboard_bytes_same": bytes_same,
                "shell_class_fixture":case == Scenario::Shell,
                "one_byte_snapshot_budget":case == Scenario::Unpreservable,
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
            Ok(users) if users.unrendered() == 0 => users,
            Ok(_) => {
                eprintln!("the clipboard has unrendered formats; nothing was run");
                return ExitCode::FAILURE;
            }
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
            (Scenario::HistoryOnly, "a"),
            (Scenario::ReadOnly, "d"),
            (Scenario::Button, "e"),
            (Scenario::Shell, "a"),
            (Scenario::Cancelled, "b"),
            (Scenario::Unpreservable, "c"),
        ] {
            let Some(window) = open_page(&profile, &page, field) else {
                run.case(&format!("open {case:?} Edge field {field}"), false, json!({ "error": "no window" }));
                continue;
            };
            opened.push(window);
            check_case(&mut run, window, field, case);
        }

        for window in &opened {
            // SAFETY: closing the harness's own Edge windows.
            unsafe { PostMessageW(*window, WM_CLOSE, 0, 0) };
        }
        let restored = clipboard::write_snapshot(&users) && clipboard::read_snapshot().as_ref() == Ok(&users);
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
        fn stable_fields_must_paste_and_refusals_cannot_pass_as_success() {
            assert!(Scenario::Cold.accepts(PasteOutcome::TargetChanged));
            assert!(!Scenario::Identified.accepts(PasteOutcome::TargetChanged));
            assert!(!Scenario::Identified.accepts(PasteOutcome::Unsupported));
            assert!(Scenario::Identified.accepts(PasteOutcome::Pasted));
            for case in [
                Scenario::HistoryOnly,
                Scenario::ReadOnly,
                Scenario::Button,
                Scenario::Cancelled,
                Scenario::Shell,
                Scenario::Unpreservable,
            ] {
                assert!(!case.accepts(PasteOutcome::Pasted));
                assert!(!case.accepts(PasteOutcome::Copied));
            }
        }
    }
}

#[cfg(any(windows, test))]
mod receipt {
    pub(super) const SAMPLE: &str = "Đà Nẵng 😀 𝔾";

    #[derive(PartialEq, Eq)]
    pub(super) struct PageState<'a> {
        pub(super) field: &'a str,
        pub(super) values: [&'a str; 5],
        pub(super) events: u32,
        pub(super) pastes: u32,
        pub(super) inputs: u32,
        pub(super) chords: u32,
        pub(super) focus: &'a str,
    }

    pub(super) fn page_state(title: &str) -> Option<PageState<'_>> {
        let mut parts = title.split('|');
        if parts.next()? != "GVT" {
            return None;
        }
        let state = PageState {
            field: parts.next()?,
            values: [parts.next()?, parts.next()?, parts.next()?, parts.next()?, parts.next()?],
            events: parts.next()?.parse().ok()?,
            pastes: parts.next()?.parse().ok()?,
            inputs: parts.next()?.parse().ok()?,
            chords: parts.next()?.parse().ok()?,
            focus: parts.next()?,
        };
        parts.next()?.starts_with("END").then_some(state)
    }

    pub(super) fn pasted_once(state: &PageState<'_>, field: &str) -> bool {
        use std::fmt::Write;
        let mut expected = String::new();
        for byte in SAMPLE.bytes() {
            if byte.is_ascii_alphanumeric() {
                expected.push(char::from(byte));
            } else {
                write!(expected, "%{byte:02X}").unwrap();
            }
        }
        state.field == field
            && state.focus == field
            && state.pastes == 1
            && state.chords == 1
            && state.inputs > 0
            && ["a", "b", "c", "d", "e"]
                .into_iter()
                .zip(state.values)
                .all(|(id, value)| if id == field { value == expected } else { value.is_empty() })
    }

    pub(super) fn sequence_ok(pasted: bool, before: u32, offered: u32, restored: u32, final_mark: u32) -> bool {
        before != 0
            && offered != 0
            && restored != 0
            && restored == final_mark
            && if pasted {
                before != offered && offered != restored && before != restored
            } else {
                before == offered && offered == restored
            }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn exact_refusal_requires_identical_field_focus_and_event_receipts() {
            let before = page_state("GVT|a||||||0|0|0|0|a|END").unwrap();
            for changed in ["GVT|a||||||1|0|0|0|a|END", "GVT|a||||||0|0|0|0|b|END", "GVT|a|x|||||0|0|0|0|a|END"] {
                assert!(before != page_state(changed).unwrap());
            }
        }
        #[test]
        fn button_refusal_detects_a_chord_even_if_no_value_changes() {
            let initial = page_state("GVT|e||||||0|0|0|0|e|END").unwrap();
            let injected = page_state("GVT|e||||||4|0|0|1|e|END").unwrap();
            assert_eq!(initial.focus, "e");
            assert_eq!(initial.values, injected.values);
            assert!(initial != injected);
            assert!(!pasted_once(&injected, "e"));
        }

        #[test]
        fn receipts_require_exact_field_chord_paste_and_restore() {
            let sample = "%C4%90%C3%A0%20N%E1%BA%B5ng%20%F0%9F%98%80%20%F0%9D%94%BE";
            let title = format!("GVT|b||{sample}||||5|1|1|1|b|END - Microsoft Edge");
            let mut state = page_state(&title).unwrap();
            assert!(pasted_once(&state, "b"));
            assert!(!pasted_once(&state, "c"));
            state.pastes = 2;
            assert!(!pasted_once(&state, "b"));
            assert!(page_state("GVT|b||||0|b").is_none());
            assert!(sequence_ok(true, 1, 2, 3, 3));
            assert!(!sequence_ok(true, 1, 2, 2, 2));
            assert!(!sequence_ok(true, 1, 2, 3, 4));
            assert!(sequence_ok(false, 1, 1, 1, 1));
            assert!(!sequence_ok(false, 1, 2, 3, 3));
        }
    }
}

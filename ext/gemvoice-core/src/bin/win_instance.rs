//! Windows single-instance harness (`test-hooks` only): starts real
//! processes of itself that run the app's start decision
//! (`platform::instance::enter`, the code `GemVoice.exe` runs before its
//! engine) under a test's own names, so the lock of a GemVoice already
//! running for the user is never touched, and no hook, window or engine is
//! made: a process that would run the app records `run` (where the app would
//! start its engine and its key hook) and each show request it hears.
//!
//! gemvoice-win-instance --out <dir>
//! gemvoice-win-instance --hold-app <dir> [--secs 60]
//!
//! gemvoice-win-instance --quit-target <dir> --prefix <id> [--stubborn] [--secs 60]
//!
//! `--quit-target` stands in for a running GemVoice under the test id
//! `<id>` (the user's SID appended, as the app does) for the installer's
//! quit request: it records `quit` and exits when asked, or with
//! `--stubborn` records `ignored` and stays, until `--secs` end.
//!
//! `--hold-app` holds the app's own lock and hears its show requests,
//! recording them in `<dir>/holder.txt`, for up to `--secs` or until
//! `<dir>/holder.quit` exists, so a packaged `GemVoice.exe` can be seen to
//! stop before it starts anything. It refuses when an instance holds the
//! lock already.
//!
//! Cases: N simultaneous starts, a reopen while the instance runs, a login
//! start while it runs, a reopen after it quit, a start after it was killed.
//! Writes `instance-result.json` to `--out`; exit code 0 when every case passes.

#[cfg(not(windows))]
fn main() {
    eprintln!("gemvoice-win-instance runs on Windows only");
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows_main::main()
}

#[cfg(windows)]
mod windows_main {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitCode};
    use std::time::{Duration, Instant};

    use gemvoice_core::platform::instance::{self, Names, Start};
    use serde_json::json;

    /// Simultaneous starts in the first case.
    const STARTS: usize = 8;

    fn arg(name: &str) -> Option<String> {
        let args: Vec<String> = std::env::args().collect();
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
    }

    fn names(tag: &str) -> Names {
        Names::new(&format!("com.thuongtin.gemvoice.harness.{tag}"), "S-1-0-0")
    }

    /// One started process: what the app's start decided, written to its own
    /// file `<dir>/<pid>.txt` (one line per event).
    fn child(dir: &Path, tag: &str, login: bool, life: Duration) -> ExitCode {
        let file = dir.join(format!("{}.txt", std::process::id()));
        let note = move |line: &str| {
            use std::io::Write;
            if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&file) {
                let _ = writeln!(f, "{line}");
            }
        };
        let shows = note.clone();
        let start = instance::enter(&names(tag), login, move || shows("show"), || {});
        match start {
            // Where GemVoice.exe goes on to its engine and its key hook.
            Start::Run => note("run"),
            Start::ShowRunning => note("asked"),
            Start::Quit => note("quiet"),
        }
        // The instance lives until the driver asks it to quit (or `life` ends).
        let quit = dir.join(format!("{}.quit", std::process::id()));
        let end = Instant::now() + life;
        while start == Start::Run && Instant::now() < end && !quit.exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
        ExitCode::SUCCESS
    }

    /// What one process recorded.
    fn lines(dir: &Path, pid: u32) -> Vec<String> {
        fs::read_to_string(dir.join(format!("{pid}.txt"))).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    fn spawn(dir: &Path, tag: &str, login: bool, life_ms: u64) -> Child {
        let exe = std::env::current_exe().expect("own path");
        let mut command = Command::new(exe);
        command.args(["--child", tag, "--dir"]).arg(dir).args(["--life", &life_ms.to_string()]);
        if login {
            command.arg("--login");
        }
        command.spawn().expect("start a child")
    }

    /// Asks a running child to quit as the app does (a clean exit) and waits.
    fn quit(dir: &Path, child: Child) -> u32 {
        let _ = fs::write(dir.join(format!("{}.quit", child.id())), "");
        finish(child)
    }

    fn finish(mut child: Child) -> u32 {
        let pid = child.id();
        let _ = child.wait();
        pid
    }

    /// Waits until the process `pid` recorded its decision, up to `limit`.
    fn decision(dir: &Path, pid: u32, limit: Duration) -> Option<String> {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if let Some(first) = lines(dir, pid).into_iter().find(|l| l != "show") {
                return Some(first);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    /// Waits until the process `pid` recorded `line`, up to `limit`.
    fn wait_for(dir: &Path, pid: u32, line: &str, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if lines(dir, pid).iter().any(|l| l == line) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn count(lines: &[String], line: &str) -> usize {
        lines.iter().filter(|l| *l == line).count()
    }

    /// Holds the app's lock as a running GemVoice would, without its engine.
    fn hold_app(dir: &Path, secs: u64) -> ExitCode {
        let file = dir.join("holder.txt");
        let note = move |line: &str| {
            use std::io::Write;
            if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&file) {
                let _ = writeln!(f, "{line}");
            }
        };
        let names = Names::app();
        let (found, lock) = instance::claim(&names);
        if found != instance::Found::Created {
            note(&format!("refused {found:?}"));
            return ExitCode::FAILURE;
        }
        let shows = note.clone();
        let listening = instance::listen(&names, move || shows("show"), || {});
        note(&format!("holding listening={listening}"));
        let quit = dir.join("holder.quit");
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end && !quit.exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(lock);
        note("released");
        ExitCode::SUCCESS
    }

    /// Stands in for a running GemVoice (test id `prefix`) for the installer.
    fn quit_target(dir: &Path, prefix: &str, stubborn: bool, secs: u64) -> ExitCode {
        let file = dir.join(format!("quit-target-{}.txt", std::process::id()));
        let note = move |line: &str| {
            use std::io::Write;
            if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&file) {
                let _ = writeln!(f, "{line}");
            }
        };
        let names = Names::for_user(prefix);
        let (found, _lock) = instance::claim(&names);
        if found != instance::Found::Created {
            note(&format!("refused {found:?}"));
            return ExitCode::FAILURE;
        }
        let quits = note.clone();
        let listening = instance::listen(
            &names,
            || {},
            move || {
                if stubborn {
                    quits("ignored");
                } else {
                    quits("quit");
                    // As the app: stop the engine, then end the process.
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(300));
                        std::process::exit(0);
                    });
                }
            },
        );
        note(&format!("holding listening={listening} pid={}", std::process::id()));
        std::thread::sleep(Duration::from_secs(secs));
        note("timeout");
        ExitCode::SUCCESS
    }

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().collect();
        if let (Some(dir), Some(prefix)) = (arg("--quit-target"), arg("--prefix")) {
            let secs = arg("--secs").and_then(|s| s.parse().ok()).unwrap_or(60);
            return quit_target(Path::new(&dir), &prefix, args.iter().any(|a| a == "--stubborn"), secs);
        }
        if let Some(dir) = arg("--hold-app") {
            return hold_app(Path::new(&dir), arg("--secs").and_then(|s| s.parse().ok()).unwrap_or(60));
        }
        if let (Some(tag), Some(dir)) = (arg("--child"), arg("--dir")) {
            let life = Duration::from_millis(arg("--life").and_then(|l| l.parse().ok()).unwrap_or(0));
            return child(Path::new(&dir), &tag, args.iter().any(|a| a == "--login"), life);
        }
        let Some(out) = arg("--out").map(PathBuf::from) else {
            eprintln!("usage: gemvoice-win-instance --out <dir>");
            return ExitCode::FAILURE;
        };
        let dir = out.join("instance-records");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("records folder");
        let tag = format!("{}", std::process::id());
        let mut cases = Vec::new();

        // 1. N processes at once: one runs, every other asks it to show and exits.
        let children: Vec<Child> = (0..STARTS).map(|_| spawn(&dir, &tag, false, 60_000)).collect();
        let pids: Vec<u32> = children.iter().map(Child::id).collect();
        let started = Instant::now();
        let mut running = Vec::new();
        for child in children {
            let pid = child.id();
            // The instance lives on; the others end by themselves.
            if decision(&dir, pid, Duration::from_secs(10)).as_deref() == Some("run") {
                running.push(child);
            } else {
                finish(child);
            }
        }
        let others_done_ms = started.elapsed().as_millis();
        let records: Vec<(u32, Vec<String>)> = pids.iter().map(|p| (*p, lines(&dir, *p))).collect();
        let runs = records.iter().filter(|(_, l)| l.contains(&"run".into())).count();
        let asked = records.iter().filter(|(_, l)| l.contains(&"asked".into())).count();
        let shows: usize = records.iter().map(|(_, l)| count(l, "show")).sum();
        let pass = runs == 1 && asked == STARTS - 1 && shows == STARTS - 1;
        println!("simultaneous {STARTS}: run {runs}, asked {asked}, shows heard {shows} -> {}", verdict(pass));
        cases.push(json!({ "case": "simultaneous", "starts": STARTS, "run": runs, "asked": asked,
            "shows_heard": shows, "others_done_ms": others_done_ms, "pass": pass }));
        let Some(instance) = running.pop() else {
            return report(&out, cases, false);
        };
        let instance_pid = instance.id();
        for extra in running {
            quit(&dir, extra);
        }

        // 2. A reopen while it runs (hidden in the tray): it is asked to show.
        let before = count(&lines(&dir, instance_pid), "show");
        let reopen = finish(spawn(&dir, &tag, false, 0));
        let heard = count(&lines(&dir, instance_pid), "show") - before;
        let pass = lines(&dir, reopen) == ["asked"] && heard == 1;
        println!("reopen while running: {:?}, shows heard {heard} -> {}", lines(&dir, reopen), verdict(pass));
        cases.push(
            json!({ "case": "reopen_running", "second": lines(&dir, reopen), "shows_heard": heard, "pass": pass }),
        );

        // 3. A login start while it runs: quiet, no show.
        let before = count(&lines(&dir, instance_pid), "show");
        let login = finish(spawn(&dir, &tag, true, 0));
        std::thread::sleep(Duration::from_millis(300));
        let heard = count(&lines(&dir, instance_pid), "show") - before;
        let pass = lines(&dir, login) == ["quiet"] && heard == 0;
        println!("login start while running: {:?}, shows heard {heard} -> {}", lines(&dir, login), verdict(pass));
        cases
            .push(json!({ "case": "login_running", "second": lines(&dir, login), "shows_heard": heard, "pass": pass }));

        // 4. After the instance quits, the next start runs.
        quit(&dir, instance);
        let next = spawn(&dir, &tag, false, 60_000);
        let next_pid = next.id();
        let pass = wait_for(&dir, next_pid, "run", Duration::from_secs(3));
        println!("start after quit: {:?} -> {}", lines(&dir, next_pid), verdict(pass));
        cases.push(json!({ "case": "after_quit", "start": lines(&dir, next_pid), "pass": pass }));

        // 5. Killed (no clean exit): the next start runs, and only one does.
        let mut killed = next;
        let _ = killed.kill();
        let _ = killed.wait();
        let after: Vec<Child> = (0..3).map(|_| spawn(&dir, &tag, false, 60_000)).collect();
        let after_pids: Vec<u32> = after.iter().map(Child::id).collect();
        for pid in &after_pids {
            decision(&dir, *pid, Duration::from_secs(10));
        }
        for child in after {
            quit(&dir, child);
        }
        let runs = after_pids.iter().filter(|p| lines(&dir, **p).contains(&"run".into())).count();
        let pass = runs == 1;
        println!("starts after a kill: run {runs} of 3 -> {}", verdict(pass));
        cases.push(json!({ "case": "after_kill", "starts": 3, "run": runs, "pass": pass }));

        // 6. A login start with no instance runs (the Run entry at sign-in).
        let first_login = spawn(&dir, &tag, true, 300);
        let pid = first_login.id();
        finish(first_login);
        let pass = lines(&dir, pid) == ["run"];
        println!("login start alone: {:?} -> {}", lines(&dir, pid), verdict(pass));
        cases.push(json!({ "case": "login_alone", "start": lines(&dir, pid), "pass": pass }));

        let all = cases.iter().all(|c| c["pass"] == true);
        report(&out, cases, all)
    }

    fn verdict(pass: bool) -> &'static str {
        if pass { "PASS" } else { "FAIL" }
    }

    fn report(out: &Path, cases: Vec<serde_json::Value>, all: bool) -> ExitCode {
        let result = json!({ "pass": all, "cases": cases });
        let _ = fs::write(out.join("instance-result.json"), serde_json::to_string_pretty(&result).unwrap_or_default());
        println!("overall: {}", verdict(all));
        if all { ExitCode::SUCCESS } else { ExitCode::FAILURE }
    }
}

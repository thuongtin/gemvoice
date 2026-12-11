//! Cleanup on SIGTERM. `kill`, `pkill` and the release script's install end
//! the app with SIGTERM, which skips the app's quit listeners; without this a
//! SIGTERM while recording would leave other audio turned down.

use std::io;
use std::sync::Once;
use std::sync::atomic::{AtomicI32, Ordering};

/// The pipe end the signal handler writes to; -1 until installed.
static WAKE_FD: AtomicI32 = AtomicI32::new(-1);

static INSTALL: Once = Once::new();

/// Wakes the cleanup thread. Only async-signal-safe calls belong here.
extern "C" fn on_sigterm(_: libc::c_int) {
    let fd = WAKE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte = 1u8;
        // SAFETY: write(2) is async-signal-safe and `byte` outlives the call.
        unsafe { libc::write(fd, (&raw const byte).cast(), 1) };
    }
}

/// Runs `cleanup` on a thread of its own when the process gets SIGTERM, then
/// lets the signal end the process as it would have (killed by SIGTERM).
/// Only the first call installs anything; a failure to install goes to the
/// debug log, and SIGTERM then ends the process without the cleanup.
pub fn on_terminate(cleanup: impl FnOnce() + Send + 'static) {
    INSTALL.call_once(|| {
        if let Err(error) = install(Box::new(cleanup)) {
            crate::debug_log::event("app.sigterm_unavailable", serde_json::json!({ "errno": error.raw_os_error() }));
        }
    });
}

fn install(cleanup: Box<dyn FnOnce() + Send>) -> io::Result<()> {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors pipe(2) writes.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let [read_fd, write_fd] = fds;
    for fd in fds {
        // SAFETY: `fd` was just opened; FD_CLOEXEC keeps it out of child processes.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    WAKE_FD.store(write_fd, Ordering::Relaxed);
    std::thread::Builder::new().name("gemvoice-sigterm".into()).spawn(move || {
        if wait_for_byte(read_fd) {
            crate::debug_log::event("app.sigterm", serde_json::Value::Null);
            cleanup();
            // SAFETY: restores the default action, so raising the signal ends
            // the process with SIGTERM's usual status.
            unsafe {
                libc::signal(libc::SIGTERM, libc::SIG_DFL);
                libc::raise(libc::SIGTERM);
            }
        }
    })?;
    // SAFETY: a zeroed sigaction is a valid starting value; the fields that
    // matter are set below before it is used.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = on_sigterm as *const () as libc::sighandler_t;
    action.sa_flags = libc::SA_RESTART;
    // SAFETY: `action` and its mask are valid for these calls.
    unsafe {
        libc::sigemptyset(&raw mut action.sa_mask);
        if libc::sigaction(libc::SIGTERM, &raw const action, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Blocks until one byte arrives; false when the pipe fails or closes.
fn wait_for_byte(fd: libc::c_int) -> bool {
    let mut byte = 0u8;
    loop {
        // SAFETY: `byte` has room for the one byte requested.
        match unsafe { libc::read(fd, (&raw mut byte).cast(), 1) } {
            1 => return true,
            -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => continue,
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    const CHILD_ENV: &str = "GEMVOICE_SIGTERM_CHILD_DIR";

    /// Runs only as the child of `sigterm_runs_cleanup_then_ends_the_process`.
    #[test]
    fn sigterm_child() {
        let Some(dir) = std::env::var_os(CHILD_ENV) else {
            return;
        };
        let dir = Path::new(&dir).to_path_buf();
        let marker = dir.join("cleaned");
        on_terminate(move || std::fs::write(marker, b"ok").expect("write marker"));
        std::fs::write(dir.join("ready"), b"").expect("write ready");
        std::thread::sleep(Duration::from_secs(30));
        panic!("SIGTERM never ended the child");
    }

    #[test]
    fn sigterm_runs_cleanup_then_ends_the_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut child = Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", "platform::terminate::tests::sigterm_child", "--nocapture"])
            .env(CHILD_ENV, dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child");
        let deadline = Instant::now() + Duration::from_secs(20);
        while !dir.path().join("ready").exists() {
            assert!(Instant::now() < deadline, "child never installed the handler");
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid = libc::pid_t::try_from(child.id()).expect("pid");
        // SAFETY: signals the child this test spawned.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
        let status = child.wait().expect("wait child");
        assert_eq!(status.signal(), Some(libc::SIGTERM), "status {status:?}");
        assert_eq!(std::fs::read(dir.path().join("cleaned")).expect("cleanup ran"), b"ok");
    }
}

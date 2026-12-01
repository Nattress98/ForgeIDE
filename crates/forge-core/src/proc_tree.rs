//! Shared child-process plumbing for `build` and `run`: spawn with piped
//! output, stream lines, and kill the whole process tree (no `unsafe`).

use std::io::{self, BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Grace period between SIGTERM and SIGKILL on Unix.
#[cfg(unix)]
const KILL_GRACE: Duration = Duration::from_secs(3);
/// How long to wait for the output pipes to close after the child exits
/// (a lingering build server can keep an inherited pipe open).
const PIPE_DRAIN: Duration = Duration::from_secs(3);

/// Windows `CREATE_NO_WINDOW`.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Suppress the console window a child would otherwise flash on Windows
/// (no-op elsewhere). Do not use for ConPTY or intentionally visible programs.
pub fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Configure a command: piped output, no stdin, own process group (Unix) or
/// no console window (Windows).
pub(crate) fn prepare(cmd: &mut Command) {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

/// A spawned, streaming process.
#[derive(Debug, Clone)]
pub(crate) struct Running {
    pub pid: u32,
    cancelled: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
}

impl Running {
    /// Kill the whole process tree. Safe to call repeatedly or after exit.
    pub fn kill(&self) {
        if self.done.load(Ordering::SeqCst) {
            return;
        }
        self.cancelled.store(true, Ordering::SeqCst);
        kill_tree(self.pid);
    }
}

fn pump<R: Read + Send + 'static>(
    r: R,
    on_line: Arc<dyn Fn(String) + Send + Sync>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(r);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let s = String::from_utf8_lossy(&buf);
                    on_line(s.trim_end_matches(['\r', '\n']).to_string());
                }
            }
        }
    })
}

/// Spawn `cmd` (already prepared by [`prepare`]), stream every stdout/stderr
/// line to `on_line`, and call `on_exit(exit_code, cancelled)` from a
/// background thread once the process has exited and its output is drained.
pub(crate) fn spawn_streaming(
    cmd: &mut Command,
    on_line: impl Fn(String) + Send + Sync + 'static,
    on_exit: impl FnOnce(Option<i32>, bool) + Send + 'static,
) -> io::Result<Running> {
    prepare(cmd);
    let mut child: Child = cmd.spawn()?;
    let pid = child.id();
    let on_line: Arc<dyn Fn(String) + Send + Sync> = Arc::new(on_line);
    let mut pumps = Vec::new();
    if let Some(o) = child.stdout.take() {
        pumps.push(pump(o, on_line.clone()));
    }
    if let Some(e) = child.stderr.take() {
        pumps.push(pump(e, on_line));
    }
    let running = Running {
        pid,
        cancelled: Arc::new(AtomicBool::new(false)),
        done: Arc::new(AtomicBool::new(false)),
    };
    let r2 = running.clone();
    thread::spawn(move || {
        let code = child.wait().ok().and_then(|s| s.code());
        r2.done.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + PIPE_DRAIN;
        for p in pumps {
            while !p.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
            if p.is_finished() {
                let _ = p.join();
            }
        }
        on_exit(code, r2.cancelled.load(Ordering::SeqCst));
    });
    Ok(running)
}

/// Kill a process and all its descendants.
#[cfg(windows)]
pub(crate) fn kill_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

/// Kill a process group: SIGTERM, then SIGKILL after a grace period if any
/// member is still alive. The child was started with `process_group(0)`, so
/// its pgid equals its pid.
#[cfg(unix)]
pub(crate) fn kill_tree(pid: u32) {
    fn signal(sig: &str, group: &str) -> bool {
        Command::new("kill")
            .args([&format!("-{sig}"), "--", group])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    let group = format!("-{pid}");
    if !signal("TERM", &group) {
        return;
    }
    thread::spawn(move || {
        let deadline = Instant::now() + KILL_GRACE;
        while Instant::now() < deadline {
            thread::sleep(Duration::from_millis(100));
            if !signal("0", &group) {
                return;
            }
        }
        signal("KILL", &group);
    });
}

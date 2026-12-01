//! PTY terminal sessions (SLICE-08).
//!
//! A [`TerminalManager`] owns [`TerminalSession`]s keyed by [`SessionId`].
//! Each session runs a child process on a pseudo-terminal (`portable-pty`:
//! ConPTY on Windows, `openpty` on Unix) and offers:
//!
//! * byte-stream output through [`TerminalSession::subscribe`],
//! * [`write`](TerminalSession::write) / [`resize`](TerminalSession::resize)
//!   in,
//! * [`kill`](TerminalSession::kill) for the whole process tree,
//! * a bounded replay buffer of recent output ([`REPLAY_CAPACITY`]) so a
//!   hidden or reopened panel can redraw.
//!
//! Sessions survive UI detach: dropping a [`Subscription`] only detaches that
//! subscriber. Only `kill()`, the process exiting, or dropping the manager
//! ends a session.
//!
//! # Flow-control policy
//!
//! The reader thread never blocks on a slow consumer and never buffers
//! without bound. Each subscriber has a bounded channel
//! ([`SUBSCRIBER_QUEUE`] chunks). When it is full the chunk is *dropped for
//! that subscriber* (counted in [`Subscription::dropped`]); the chunk is
//! still appended to the replay buffer, so a lagging consumer can resync by
//! subscribing again and redrawing from the replay snapshot. The replay
//! buffer itself is a ring that discards the oldest bytes beyond
//! [`REPLAY_CAPACITY`]. (True back-pressure to the child via acks is a later
//! UI-side refinement; see docs/research/05-terminal.md section 3.4.)

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// Maximum bytes kept in a session's replay buffer.
pub const REPLAY_CAPACITY: usize = 256 * 1024;
/// Chunks queued per subscriber before new chunks are dropped for it.
pub const SUBSCRIBER_QUEUE: usize = 256;
/// Size of a single PTY read.
const READ_CHUNK: usize = 16 * 1024;
/// After the child exits, how long to let the reader drain before the PTY is
/// closed (needed on Windows, where the reader only sees EOF on close).
const DRAIN_GRACE: Duration = Duration::from_millis(400);

/// Errors from terminal operations.
#[derive(Debug, thiserror::Error)]
pub enum TermError {
    /// Opening the PTY or spawning the child failed.
    #[error("pty error: {0}")]
    Pty(String),
    /// No session with this id.
    #[error("unknown terminal session {0:?}")]
    UnknownSession(SessionId),
    /// I/O error on the PTY.
    #[error("terminal I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Identifier of a terminal session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub u64);

/// What a terminal session runs.
#[derive(Debug, Clone)]
pub enum TerminalProfile {
    /// The platform default shell: `$SHELL` or `/bin/sh` on Unix; `pwsh` if
    /// on `PATH`, else `COMSPEC`, else `cmd.exe` on Windows.
    Shell,
    /// An explicit program.
    Command {
        /// Program name or path.
        program: String,
        /// Arguments.
        args: Vec<String>,
        /// Extra environment variables.
        env: Vec<(String, String)>,
    },
}

/// Find an executable on `PATH` (honouring `PATHEXT`-style `.exe` on Windows).
pub(crate) fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let candidates: Vec<String> = if cfg!(windows) && Path::new(name).extension().is_none() {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_string()]
    };
    for dir in std::env::split_paths(&path) {
        for c in &candidates {
            let p = dir.join(c);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// The platform default shell program.
pub fn default_shell() -> String {
    #[cfg(windows)]
    {
        if let Some(p) = find_on_path("pwsh") {
            return p.to_string_lossy().into_owned();
        }
        std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string())
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/sh".to_string())
    }
}

impl TerminalProfile {
    fn command(&self, cwd: &Path) -> CommandBuilder {
        let mut cmd = match self {
            TerminalProfile::Shell => CommandBuilder::new(default_shell()),
            TerminalProfile::Command { program, args, env } => {
                let mut c = CommandBuilder::new(program);
                c.args(args);
                for (k, v) in env {
                    c.env(k, v);
                }
                c
            }
        };
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd
    }
}

#[derive(Default)]
struct Output {
    replay: VecDeque<u8>,
    subscribers: Vec<Subscriber>,
}

struct Subscriber {
    tx: SyncSender<Vec<u8>>,
    dropped: Arc<AtomicU64>,
}

struct Shared {
    output: Mutex<Output>,
    last_output: Mutex<Option<Instant>>,
    exit: Mutex<Option<u32>>,
    exit_cv: Condvar,
    reader_done: AtomicBool,
    writer: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A live output subscription.
#[derive(Debug)]
pub struct Subscription {
    /// Snapshot of the replay buffer at subscribe time. Everything received
    /// on `rx` is strictly newer than this (no gap, no overlap).
    pub replay: Vec<u8>,
    /// Raw output chunks. Disconnects when the session's output ends.
    pub rx: Receiver<Vec<u8>>,
    dropped: Arc<AtomicU64>,
}

impl Subscription {
    /// Chunks dropped for this subscriber because its queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// One PTY session.
pub struct TerminalSession {
    id: SessionId,
    pid: Option<u32>,
    shared: Arc<Shared>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
}

impl std::fmt::Debug for TerminalSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalSession")
            .field("id", &self.id)
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

impl TerminalSession {
    /// This session's id.
    pub fn id(&self) -> SessionId {
        self.id
    }

    /// Process id of the child, if known.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Send input bytes (keystrokes, paste) to the child.
    pub fn write(&self, bytes: &[u8]) -> Result<(), TermError> {
        let mut w = lock(&self.shared.writer);
        w.write_all(bytes)?;
        w.flush()?;
        Ok(())
    }

    /// Resize the pseudo-terminal. A no-op once the session has exited.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), TermError> {
        if let Some(m) = lock(&self.shared.master).as_ref() {
            m.resize(size(cols, rows))
                .map_err(|e| TermError::Pty(e.to_string()))?;
        }
        Ok(())
    }

    /// Kill the child and all its descendants. Safe to call repeatedly.
    pub fn kill(&self) {
        if self.exit_status().is_some() {
            return;
        }
        if let Some(pid) = self.pid {
            crate::proc_tree::kill_tree(pid);
        }
        let _ = lock(&self.killer).kill();
    }

    /// Attach a subscriber: returns the replay snapshot plus a live channel.
    /// Dropping the [`Subscription`] detaches; the session keeps running.
    pub fn subscribe(&self) -> Subscription {
        let (tx, rx) = sync_channel(SUBSCRIBER_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut out = lock(&self.shared.output);
        let replay: Vec<u8> = out.replay.iter().copied().collect();
        out.subscribers.push(Subscriber {
            tx,
            dropped: dropped.clone(),
        });
        Subscription {
            replay,
            rx,
            dropped,
        }
    }

    /// Snapshot of the recent-output replay buffer.
    pub fn replay(&self) -> Vec<u8> {
        lock(&self.shared.output).replay.iter().copied().collect()
    }

    /// Exit code once the child has exited.
    pub fn exit_status(&self) -> Option<u32> {
        *lock(&self.shared.exit)
    }

    /// Block until the child exits or `timeout` elapses.
    pub fn wait_exit(&self, timeout: Duration) -> Option<u32> {
        let deadline = Instant::now() + timeout;
        let mut g = lock(&self.shared.exit);
        while g.is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            g = self
                .shared
                .exit_cv
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        *g
    }

    /// When the last output chunk arrived, if any.
    pub fn last_output_at(&self) -> Option<Instant> {
        *lock(&self.shared.last_output)
    }
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Owns terminal sessions.
#[derive(Default)]
pub struct TerminalManager {
    sessions: Mutex<HashMap<SessionId, Arc<TerminalSession>>>,
    next: AtomicU64,
}

impl std::fmt::Debug for TerminalManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalManager").finish_non_exhaustive()
    }
}

impl TerminalManager {
    /// An empty manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a session running `profile` in `cwd` with the given size.
    pub fn spawn(
        &self,
        profile: TerminalProfile,
        cwd: &Path,
        cols: u16,
        rows: u16,
    ) -> Result<SessionId, TermError> {
        fn pty<E: std::fmt::Display>(e: E) -> TermError {
            TermError::Pty(format!("{e:#}"))
        }
        let pair = native_pty_system().openpty(size(cols, rows)).map_err(pty)?;
        let mut child = pair
            .slave
            .spawn_command(profile.command(cwd))
            .map_err(pty)?;
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(pty)?;
        let writer = pair.master.take_writer().map_err(pty)?;
        let pid = child.process_id();
        let killer = child.clone_killer();

        let shared = Arc::new(Shared {
            output: Mutex::new(Output::default()),
            last_output: Mutex::new(None),
            exit: Mutex::new(None),
            exit_cv: Condvar::new(),
            reader_done: AtomicBool::new(false),
            writer: Mutex::new(writer),
            master: Mutex::new(Some(pair.master)),
        });

        let s = shared.clone();
        thread::spawn(move || read_loop(reader, &s));

        let s = shared.clone();
        thread::spawn(move || {
            let code = child.wait().map(|st| st.exit_code()).unwrap_or(1);
            // Let the reader drain, then close the PTY so it sees EOF.
            let deadline = Instant::now() + DRAIN_GRACE;
            while !s.reader_done.load(Ordering::SeqCst) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            thread::sleep(Duration::from_millis(50));
            drop(lock(&s.master).take());
            *lock(&s.exit) = Some(code);
            s.exit_cv.notify_all();
        });

        let id = SessionId(self.next.fetch_add(1, Ordering::SeqCst) + 1);
        let session = Arc::new(TerminalSession {
            id,
            pid,
            shared,
            killer: Mutex::new(killer),
        });
        lock(&self.sessions).insert(id, session);
        Ok(id)
    }

    /// Look up a session.
    pub fn session(&self, id: SessionId) -> Option<Arc<TerminalSession>> {
        lock(&self.sessions).get(&id).cloned()
    }

    fn get(&self, id: SessionId) -> Result<Arc<TerminalSession>, TermError> {
        self.session(id).ok_or(TermError::UnknownSession(id))
    }

    /// Ids of all known sessions (alive or exited).
    pub fn ids(&self) -> Vec<SessionId> {
        let mut v: Vec<_> = lock(&self.sessions).keys().copied().collect();
        v.sort();
        v
    }

    /// See [`TerminalSession::write`].
    pub fn write(&self, id: SessionId, bytes: &[u8]) -> Result<(), TermError> {
        self.get(id)?.write(bytes)
    }

    /// See [`TerminalSession::resize`].
    pub fn resize(&self, id: SessionId, cols: u16, rows: u16) -> Result<(), TermError> {
        self.get(id)?.resize(cols, rows)
    }

    /// See [`TerminalSession::kill`].
    pub fn kill(&self, id: SessionId) -> Result<(), TermError> {
        self.get(id)?.kill();
        Ok(())
    }

    /// See [`TerminalSession::subscribe`].
    pub fn subscribe(&self, id: SessionId) -> Result<Subscription, TermError> {
        Ok(self.get(id)?.subscribe())
    }

    /// See [`TerminalSession::exit_status`].
    pub fn exit_status(&self, id: SessionId) -> Result<Option<u32>, TermError> {
        Ok(self.get(id)?.exit_status())
    }

    /// Kill (if alive) and forget a session.
    pub fn remove(&self, id: SessionId) {
        if let Some(s) = lock(&self.sessions).remove(&id) {
            s.kill();
        }
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        for s in lock(&self.sessions).values() {
            s.kill();
        }
    }
}

/// Windows ConPTY is spawned with `INHERIT_CURSOR`, so it sends a cursor
/// position query (`ESC [ 6 n`) at startup and waits for a reply. A real
/// terminal view would answer, but the session must not depend on one being
/// attached, so the reader answers the first query itself and strips it.
#[cfg(windows)]
fn answer_startup_cpr(chunk: &mut Vec<u8>, shared: &Shared) {
    const QUERY: &[u8] = b"\x1b[6n";
    if let Some(pos) = chunk.windows(QUERY.len()).position(|w| w == QUERY) {
        chunk.drain(pos..pos + QUERY.len());
        let mut w = lock(&shared.writer);
        let _ = w.write_all(b"\x1b[1;1R");
        let _ = w.flush();
    }
}

/// Append to the replay ring, discarding the oldest bytes beyond capacity.
fn push_replay(replay: &mut VecDeque<u8>, chunk: &[u8]) {
    replay.extend(chunk.iter().copied());
    let excess = replay.len().saturating_sub(REPLAY_CAPACITY);
    if excess > 0 {
        replay.drain(..excess);
    }
}

fn read_loop(mut reader: Box<dyn Read + Send>, shared: &Shared) {
    let mut buf = vec![0u8; READ_CHUNK];
    #[cfg(windows)]
    let mut startup_chunks = 4;
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        #[allow(unused_mut)]
        let mut chunk = buf[..n].to_vec();
        #[cfg(windows)]
        if startup_chunks > 0 {
            startup_chunks -= 1;
            answer_startup_cpr(&mut chunk, shared);
            if chunk.is_empty() {
                continue;
            }
        }
        *lock(&shared.last_output) = Some(Instant::now());
        let mut out = lock(&shared.output);
        push_replay(&mut out.replay, &chunk);
        out.subscribers
            .retain(|s| match s.tx.try_send(chunk.clone()) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    s.dropped.fetch_add(1, Ordering::Relaxed);
                    true
                }
                Err(TrySendError::Disconnected(_)) => false,
            });
    }
    // End of output: disconnect subscribers.
    lock(&shared.output).subscribers.clear();
    shared.reader_done.store(true, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(15);

    fn cwd() -> PathBuf {
        std::env::temp_dir()
    }

    fn marker_cmd(text: &str) -> TerminalProfile {
        #[cfg(windows)]
        let (program, args) = ("cmd.exe", vec!["/c".into(), format!("echo {text}")]);
        #[cfg(not(windows))]
        let (program, args) = ("sh", vec!["-c".into(), format!("printf '{text}\\n'")]);
        TerminalProfile::Command {
            program: program.into(),
            args,
            env: vec![],
        }
    }

    fn interactive() -> TerminalProfile {
        #[cfg(windows)]
        let program = "cmd.exe";
        #[cfg(not(windows))]
        let program = "cat";
        TerminalProfile::Command {
            program: program.into(),
            args: vec![],
            env: vec![],
        }
    }

    /// Collect output until `needle` appears (or timeout).
    fn read_until(sub: &Subscription, needle: &str) -> String {
        let mut acc = String::from_utf8_lossy(&sub.replay).into_owned();
        let deadline = Instant::now() + WAIT;
        while !acc.contains(needle) && Instant::now() < deadline {
            if let Ok(c) = sub.rx.recv_timeout(Duration::from_millis(100)) {
                acc.push_str(&String::from_utf8_lossy(&c));
            }
        }
        acc
    }

    #[test]
    fn spawn_prints_marker() {
        let m = TerminalManager::new();
        let id = m
            .spawn(marker_cmd("forge_marker_1"), &cwd(), 80, 24)
            .unwrap();
        let sub = m.subscribe(id).unwrap();
        let out = read_until(&sub, "forge_marker_1");
        assert!(out.contains("forge_marker_1"), "output: {out:?}");
        let s = m.session(id).unwrap();
        assert_eq!(s.wait_exit(WAIT), Some(0));
    }

    #[test]
    fn write_is_echoed() {
        let m = TerminalManager::new();
        let id = m.spawn(interactive(), &cwd(), 80, 24).unwrap();
        let sub = m.subscribe(id).unwrap();
        m.write(id, b"forge_echo_42\r").unwrap();
        let out = read_until(&sub, "forge_echo_42");
        assert!(out.contains("forge_echo_42"), "output: {out:?}");
        m.kill(id).unwrap();
    }

    #[test]
    fn resize_does_not_error() {
        let m = TerminalManager::new();
        let id = m.spawn(interactive(), &cwd(), 80, 24).unwrap();
        m.resize(id, 120, 40).unwrap();
        m.resize(id, 40, 10).unwrap();
        m.kill(id).unwrap();
    }

    #[test]
    fn kill_ends_process() {
        let m = TerminalManager::new();
        let id = m.spawn(interactive(), &cwd(), 80, 24).unwrap();
        let s = m.session(id).unwrap();
        assert_eq!(s.exit_status(), None);
        s.kill();
        assert!(s.wait_exit(WAIT).is_some(), "process did not exit");
        // Idempotent, and writes after exit do not panic.
        s.kill();
        let _ = s.write(b"x");
        m.remove(id);
        assert!(m.session(id).is_none());
    }

    #[test]
    fn replay_survives_detach() {
        let m = TerminalManager::new();
        let id = m.spawn(interactive(), &cwd(), 80, 24).unwrap();
        let sub = m.subscribe(id).unwrap();
        m.write(id, b"forge_replay_7\r").unwrap();
        read_until(&sub, "forge_replay_7");
        // Detach: the session must keep running.
        drop(sub);
        std::thread::sleep(Duration::from_millis(200));
        let s = m.session(id).unwrap();
        assert_eq!(s.exit_status(), None);
        let again = m.subscribe(id).unwrap();
        let replay = String::from_utf8_lossy(&again.replay).into_owned();
        assert!(replay.contains("forge_replay_7"), "replay: {replay:?}");
        m.kill(id).unwrap();
    }

    #[test]
    fn replay_is_bounded() {
        let mut q: VecDeque<u8> = VecDeque::new();
        push_replay(&mut q, &vec![b'a'; REPLAY_CAPACITY]);
        push_replay(&mut q, b"tail");
        assert_eq!(q.len(), REPLAY_CAPACITY);
        assert_eq!(q.iter().last(), Some(&b'l'));
    }

    #[test]
    fn unknown_session_errors() {
        let m = TerminalManager::new();
        assert!(matches!(
            m.write(SessionId(99), b"x"),
            Err(TermError::UnknownSession(_))
        ));
    }
}

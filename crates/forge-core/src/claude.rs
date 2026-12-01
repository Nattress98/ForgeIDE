//! The managed Claude Code session (SLICE-08): a profile on top of [`term`].
//!
//! * [`find_claude`] locates the installed `claude` CLI.
//! * [`ClaudeSession::start`] launches it on a PTY with `--session-id` /
//!   `--resume` and a Forge-generated `--settings` file registering hooks.
//! * Hook events arrive at a loopback-only [`HookReceiver`] (Claude Code's
//!   native `http` hook type; a command-hook relay, the `forge-claude-hook`
//!   binary, is available as an alternative [`HookTransport`]).
//! * A [`StateMachine`] turns hook events, user input and PTY quiet periods
//!   into [`ClaudeState`] updates delivered on a channel.
//!
//! Hook facts used here come from <https://code.claude.com/docs/en/hooks>:
//! handler type `http` POSTs the event JSON (with `hook_event_name`) to a
//! URL; 2xx with an empty body is success; any failure is non-blocking.
//! `Stop` "does not run if the stoppage occurred due to a user interrupt",
//! hence the interrupt fallback below.
//!
//! Security: the receiver binds `127.0.0.1` only, on a random port, and every
//! request must carry the session's random 128-bit token in the URL path.
//! The generated settings file lives in a Forge-owned directory (never the
//! user's repo or `~/.claude`) and Forge never writes
//! `.claude/settings.local.json`.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::term::{self, SessionId, TermError, TerminalManager, TerminalProfile, TerminalSession};

/// After a user interrupt (Esc / Ctrl+C) while `Running`, how long both the
/// input and the PTY output must be quiet before assuming `AwaitingInput`
/// (Claude Code's `Stop` hook does not fire on interrupt).
pub const INTERRUPT_QUIET: Duration = Duration::from_millis(1500);
/// While `Starting` with no `SessionStart` hook yet (trust dialog, login),
/// how long the PTY must be quiet before reporting `AwaitingInput`.
pub const STARTUP_QUIET: Duration = Duration::from_millis(1500);
/// Poll interval of the monitor thread.
pub const TICK: Duration = Duration::from_millis(100);

/// Hook events Forge registers for (names per the Claude Code hooks docs).
///
/// Verified live (docs/research/05-terminal.md, "Live verification"): `http`
/// hooks deliver `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Stop` and
/// `PermissionRequest`. `SessionStart` was never delivered over `http`, so
/// start-up relies on the [`STARTUP_QUIET`] fallback.
pub const HOOK_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Stop",
    "StopFailure",
    "Notification",
    "PermissionRequest",
    "Elicitation",
    "SessionEnd",
];

/// Largest hook body the receiver accepts.
const MAX_BODY: usize = 1024 * 1024;
const MAX_HEADERS: usize = 16 * 1024;

/// Errors from the Claude session layer.
#[derive(Debug, thiserror::Error)]
pub enum ClaudeError {
    /// The `claude` CLI was not found.
    #[error("Claude Code is not installed (searched: {})", .searched.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "))]
    NotInstalled {
        /// Locations that were checked.
        searched: Vec<PathBuf>,
    },
    /// Terminal layer failure.
    #[error(transparent)]
    Term(#[from] TermError),
    /// I/O failure (settings file, listener).
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// The OS entropy source failed.
    #[error("entropy source failed: {0}")]
    Entropy(String),
}

/// High-level state of the Claude session shown in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeState {
    /// Launched; nothing known yet.
    Starting,
    /// Claude is working (prompt submitted or a tool running).
    Running,
    /// Claude is waiting for the user (prompt, permission, dialog).
    AwaitingInput,
    /// The process exited with this code.
    Exited(u32),
}

// ---------------------------------------------------------------- discovery

/// Locate the installed `claude` CLI: `PATH`, then `~/.local/bin/claude`
/// (`%USERPROFILE%\.local\bin\claude.exe` on Windows).
pub fn find_claude() -> Result<PathBuf, ClaudeError> {
    if let Some(p) = term::find_on_path("claude") {
        return Ok(p);
    }
    let mut searched = vec![PathBuf::from("PATH")];
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    if let Some(home) = home {
        let name = if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        };
        let p = PathBuf::from(home).join(".local").join("bin").join(name);
        if p.is_file() {
            return Ok(p);
        }
        searched.push(p);
    }
    Err(ClaudeError::NotInstalled { searched })
}

/// Run `claude --version` and return its trimmed output.
pub fn claude_version(claude: &Path) -> io::Result<String> {
    let mut cmd = std::process::Command::new(claude);
    cmd.arg("--version").stdin(std::process::Stdio::null());
    let out = crate::proc_tree::no_window(&mut cmd).output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

// ----------------------------------------------------------------- headroom

/// Locate the optional `headroom` CLI: `PATH`, `~/.local/bin` (uv tool), then
/// the pipx venv.
pub fn find_headroom() -> Option<PathBuf> {
    if let Some(p) = term::find_on_path("headroom") {
        return Some(p);
    }
    let home = PathBuf::from(std::env::var_os(if cfg!(windows) {
        "USERPROFILE"
    } else {
        "HOME"
    })?);
    let name = if cfg!(windows) {
        "headroom.exe"
    } else {
        "headroom"
    };
    let bin = if cfg!(windows) { "Scripts" } else { "bin" };
    [
        home.join(".local").join("bin").join(name),
        home.join(".local")
            .join("pipx")
            .join("venvs")
            .join("headroom-ai")
            .join(bin)
            .join(name),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// Run `headroom --version` and return its trimmed output.
pub fn headroom_version(headroom: &Path) -> io::Result<String> {
    let mut cmd = std::process::Command::new(headroom);
    cmd.arg("--version").stdin(std::process::Stdio::null());
    let out = crate::proc_tree::no_window(&mut cmd).output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A free loopback port (bind port 0, read it, release it).
pub fn free_loopback_port() -> io::Result<u16> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port())
}

/// `wrap claude --port <port> -- <claude args>` (arguments after the
/// `headroom` program). Never adds permission-skipping flags.
pub fn headroom_wrap_args(port: u16, claude_args: Vec<String>) -> Vec<String> {
    let mut a = vec![
        "wrap".to_string(),
        "claude".to_string(),
        "--port".to_string(),
        port.to_string(),
        "--".to_string(),
    ];
    a.extend(claude_args);
    a
}

/// Environment for the wrapped child: Headroom's telemetry stays off.
pub fn headroom_env() -> Vec<(String, String)> {
    vec![
        ("HEADROOM_TELEMETRY".into(), "off".into()),
        ("HEADROOM_BEACON".into(), "off".into()),
    ]
}

/// Savings reported by the Headroom proxy's `/stats`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeadroomStats {
    /// `tokens.saved`
    pub tokens_saved: Option<u64>,
    /// `tokens.savings_percent`
    pub savings_percent: Option<f64>,
    /// `cost.total_savings_usd`
    pub savings_usd: Option<f64>,
}

/// Extract the stats fields from a `/stats` JSON body, tolerating gaps.
pub fn parse_headroom_stats(body: &str) -> Option<HeadroomStats> {
    let v: Value = serde_json::from_str(body).ok()?;
    Some(HeadroomStats {
        tokens_saved: v["tokens"]["saved"]
            .as_u64()
            .or_else(|| v["tokens"]["saved"].as_f64().map(|f| f as u64)),
        savings_percent: v["tokens"]["savings_percent"].as_f64(),
        savings_usd: v["cost"]["total_savings_usd"].as_f64(),
    })
}

/// `GET http://127.0.0.1:<port>/stats` (1 s timeouts); `None` if the proxy is
/// not up or answers something unusable.
pub fn fetch_headroom_stats(port: u16) -> Option<HeadroomStats> {
    let t = Duration::from_secs(1);
    let mut s =
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), t).ok()?;
    s.set_read_timeout(Some(t)).ok()?;
    s.set_write_timeout(Some(t)).ok()?;
    write!(
        s,
        "GET /stats HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut resp = Vec::new();
    let _ = s.read_to_end(&mut resp);
    let resp = String::from_utf8_lossy(&resp);
    let (head, body) = resp.split_once("\r\n\r\n")?;
    if head.split(' ').nth(1)? != "200" {
        return None;
    }
    // Connection: close; tolerate chunked framing by slicing to the JSON object.
    let start = body.find('{')?;
    let end = body.rfind('}')?;
    parse_headroom_stats(body.get(start..=end)?)
}

// ------------------------------------------------------------------ entropy

fn random_bytes<const N: usize>() -> Result<[u8; N], ClaudeError> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| ClaudeError::Entropy(e.to_string()))?;
    Ok(b)
}

/// A fresh random 128-bit token as 32 lowercase hex characters.
pub fn new_token() -> Result<String, ClaudeError> {
    Ok(random_bytes::<16>()?
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// A fresh random (version 4) UUID string for `--session-id`.
pub fn new_session_uuid() -> Result<String, ClaudeError> {
    let mut b = random_bytes::<16>()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ----------------------------------------------------------------- settings

/// How hook events reach Forge.
#[derive(Debug, Clone)]
pub enum HookTransport {
    /// Claude Code's native `http` hook handler POSTs straight to the receiver.
    Http,
    /// A `command` hook runs the `forge-claude-hook` relay at this path,
    /// which forwards its stdin to the receiver.
    Command {
        /// Path to the relay executable.
        relay: PathBuf,
    },
}

/// The URL hooks post to.
pub fn hook_url(port: u16, token: &str) -> String {
    format!("http://127.0.0.1:{port}/hook/{token}")
}

/// Build the settings JSON passed via `--settings`: one hook group per
/// event in [`HOOK_EVENTS`], schema per the Claude Code hooks docs
/// (`hooks.<Event>[].hooks[]` with `type` `http` / `command`).
pub fn hook_settings(url: &str, transport: &HookTransport) -> Value {
    let handler = match transport {
        HookTransport::Http => json!({ "type": "http", "url": url, "timeout": 5 }),
        HookTransport::Command { relay } => json!({
            "type": "command",
            "command": relay.to_string_lossy(),
            "args": [url],
            "timeout": 5
        }),
    };
    let mut hooks = serde_json::Map::new();
    for ev in HOOK_EVENTS {
        hooks.insert((*ev).to_string(), json!([{ "hooks": [handler.clone()] }]));
    }
    json!({ "hooks": Value::Object(hooks) })
}

/// Write the settings file (owner-only on Unix) into Forge's own `state_dir`.
fn write_settings(state_dir: &Path, token: &str, settings: &Value) -> io::Result<PathBuf> {
    std::fs::create_dir_all(state_dir)?;
    let path = state_dir.join(format!("claude-{}.settings.json", &token[..12]));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&path)?;
    f.write_all(serde_json::to_string_pretty(settings)?.as_bytes())?;
    Ok(path)
}

// ----------------------------------------------------------------- receiver

/// A hook event as seen by Forge (only the fields the state machine needs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookEvent {
    /// `hook_event_name`, e.g. `Stop`.
    pub name: String,
    /// Claude's `session_id`, if present.
    pub session_id: Option<String>,
    /// `notification_type` for `Notification` events.
    pub notification_type: Option<String>,
}

impl HookEvent {
    /// Parse a hook payload; `None` if it is not JSON with `hook_event_name`.
    pub fn parse(body: &[u8]) -> Option<HookEvent> {
        let v: Value = serde_json::from_slice(body).ok()?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        Some(HookEvent {
            name: s("hook_event_name")?,
            session_id: s("session_id"),
            notification_type: s("notification_type"),
        })
    }
}

/// Loopback HTTP listener for hook events. Dropping it stops the listener.
#[derive(Debug)]
pub struct HookReceiver {
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
}

impl HookReceiver {
    /// Bind `127.0.0.1:<random port>`; events with a valid token are sent on
    /// the returned channel (the channel closes when the receiver stops).
    pub fn start(token: String) -> io::Result<(HookReceiver, Receiver<HookEvent>)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (stop2, token2) = (stop.clone(), token.clone());
        thread::spawn(move || {
            for conn in listener.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(conn) = conn {
                    let (tx, token) = (tx.clone(), token2.clone());
                    thread::spawn(move || {
                        let _ = handle_conn(conn, &token, &tx);
                    });
                }
            }
        });
        Ok((HookReceiver { port, token, stop }, rx))
    }

    /// The bound port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The URL hooks must POST to (includes the token).
    pub fn url(&self) -> String {
        hook_url(self.port, &self.token)
    }
}

impl Drop for HookReceiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept().
        let _ = TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)));
    }
}

fn respond(conn: &mut TcpStream, status: &str) -> io::Result<()> {
    write!(
        conn,
        "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )?;
    conn.flush()?;
    // Graceful close: early rejections (403/404/405/413) don't read the body.
    // Closing a socket with unread input makes Windows send RST, so the client
    // can see "connection reset" instead of our status. Half-close, then drain
    // briefly (bounded in time and size) so the close is orderly.
    let _ = conn.shutdown(std::net::Shutdown::Write);
    let _ = conn.set_read_timeout(Some(Duration::from_millis(200)));
    let mut sink = [0u8; 4096];
    let mut drained = 0;
    while drained < MAX_BODY {
        match conn.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(n) => drained += n,
        }
    }
    Ok(())
}

fn handle_conn(mut conn: TcpStream, token: &str, tx: &Sender<HookEvent>) -> io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(5)))?;
    // Read until the end of the headers.
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let head_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        if buf.len() > MAX_HEADERS {
            return respond(&mut conn, "431 Request Header Fields Too Large");
        }
        let n = conn.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut req = lines.next().unwrap_or("").split(' ');
    let (method, path) = (req.next().unwrap_or(""), req.next().unwrap_or(""));
    let len = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    if method != "POST" {
        return respond(&mut conn, "405 Method Not Allowed");
    }
    let Some(given) = path.strip_prefix("/hook/") else {
        return respond(&mut conn, "404 Not Found");
    };
    if !ct_eq(given.as_bytes(), token.as_bytes()) {
        return respond(&mut conn, "403 Forbidden");
    }
    if len > MAX_BODY {
        return respond(&mut conn, "413 Payload Too Large");
    }
    let mut body = buf[head_end..].to_vec();
    while body.len() < len {
        let n = conn.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    match HookEvent::parse(&body) {
        Some(ev) => {
            let _ = tx.send(ev);
            respond(&mut conn, "200 OK")
        }
        None => respond(&mut conn, "400 Bad Request"),
    }
}

/// Minimal HTTP/1.1 POST used by the `forge-claude-hook` relay. `url` must be
/// `http://127.0.0.1:<port>/<path>`; returns the HTTP status code.
pub fn post_to_receiver(url: &str, body: &[u8]) -> io::Result<u16> {
    let bad = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected http://127.0.0.1:PORT/PATH",
        )
    };
    let rest = url.strip_prefix("http://127.0.0.1:").ok_or_else(bad)?;
    let (port, path) = rest.split_once('/').ok_or_else(bad)?;
    let port: u16 = port.parse().map_err(|_| bad())?;
    let mut s = TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Duration::from_secs(2),
    )?;
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(
        s,
        "POST /{path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    s.write_all(body)?;
    let mut resp = String::new();
    let _ = s.read_to_string(&mut resp);
    resp.split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad HTTP response"))
}

// ------------------------------------------------------------ state machine

/// Pure state machine; time is passed in so it can be tested deterministically.
#[derive(Debug)]
pub struct StateMachine {
    state: ClaudeState,
    interrupt_at: Option<Instant>,
    saw_session_start: bool,
}

impl Default for StateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl StateMachine {
    /// A machine in `Starting`.
    pub fn new() -> Self {
        StateMachine {
            state: ClaudeState::Starting,
            interrupt_at: None,
            saw_session_start: false,
        }
    }

    /// Current state.
    pub fn state(&self) -> ClaudeState {
        self.state
    }

    fn set(&mut self, s: ClaudeState) -> Option<ClaudeState> {
        if matches!(self.state, ClaudeState::Exited(_)) || self.state == s {
            return None;
        }
        self.state = s;
        Some(s)
    }

    /// Apply a hook event; returns the new state if it changed.
    pub fn on_hook(&mut self, ev: &HookEvent) -> Option<ClaudeState> {
        self.interrupt_at = None;
        match ev.name.as_str() {
            "SessionStart" => {
                self.saw_session_start = true;
                self.set(ClaudeState::AwaitingInput)
            }
            "UserPromptSubmit" | "PreToolUse" | "PostToolUse" => self.set(ClaudeState::Running),
            "Stop" | "StopFailure" | "PermissionRequest" | "Elicitation" => {
                self.set(ClaudeState::AwaitingInput)
            }
            "Notification" => match ev.notification_type.as_deref() {
                Some(
                    "permission_prompt" | "idle_prompt" | "agent_needs_input"
                    | "elicitation_dialog",
                ) => self.set(ClaudeState::AwaitingInput),
                _ => None,
            },
            // The process exit is authoritative; SessionEnd is only a hint.
            _ => None,
        }
    }

    /// Note bytes the user sent to the PTY. A bare Esc or a Ctrl+C while
    /// `Running` arms the interrupt fallback.
    pub fn on_input(&mut self, bytes: &[u8], now: Instant) {
        if self.state == ClaudeState::Running && (bytes == [0x1b] || bytes.contains(&0x03)) {
            self.interrupt_at = Some(now);
        }
    }

    /// Time-based fallbacks; `last_output` is when the PTY last produced output.
    pub fn on_tick(&mut self, now: Instant, last_output: Option<Instant>) -> Option<ClaudeState> {
        let quiet_for = |t: Instant, min: Duration| now.saturating_duration_since(t) >= min;
        match self.state {
            ClaudeState::Running => {
                let at = self.interrupt_at?;
                if quiet_for(at, INTERRUPT_QUIET)
                    && last_output.is_none_or(|t| quiet_for(t, INTERRUPT_QUIET))
                {
                    self.interrupt_at = None;
                    return self.set(ClaudeState::AwaitingInput);
                }
                None
            }
            ClaudeState::Starting if !self.saw_session_start => {
                let t = last_output?;
                if quiet_for(t, STARTUP_QUIET) {
                    return self.set(ClaudeState::AwaitingInput);
                }
                None
            }
            _ => None,
        }
    }

    /// The process exited.
    pub fn on_exit(&mut self, code: u32) -> Option<ClaudeState> {
        self.set(ClaudeState::Exited(code))
    }
}

// ------------------------------------------------------------------ monitor

/// Drives a [`StateMachine`] from hook events plus a terminal's activity and
/// publishes state changes on a channel.
pub struct ClaudeMonitor {
    machine: Arc<Mutex<StateMachine>>,
    stop: Arc<AtomicBool>,
}

impl ClaudeMonitor {
    /// Start monitoring `terminal`, consuming `events` (from a
    /// [`HookReceiver`]). The returned channel first yields `Starting`, then
    /// every change. It closes once `Exited` was sent.
    pub fn start(
        terminal: Arc<TerminalSession>,
        events: Receiver<HookEvent>,
    ) -> (ClaudeMonitor, Receiver<ClaudeState>) {
        let machine = Arc::new(Mutex::new(StateMachine::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let _ = tx.send(ClaudeState::Starting);

        let (m, t) = (machine.clone(), tx.clone());
        thread::spawn(move || {
            for ev in events {
                let ch = m.lock().unwrap_or_else(|e| e.into_inner()).on_hook(&ev);
                if let Some(s) = ch {
                    let _ = t.send(s);
                }
            }
        });

        let (m, s) = (machine.clone(), stop.clone());
        thread::spawn(move || {
            while !s.load(Ordering::SeqCst) {
                thread::sleep(TICK);
                let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
                let ch = match terminal.exit_status() {
                    Some(code) => g.on_exit(code),
                    None => g.on_tick(Instant::now(), terminal.last_output_at()),
                };
                drop(g);
                if let Some(st) = ch {
                    let _ = tx.send(st);
                    if matches!(st, ClaudeState::Exited(_)) {
                        break;
                    }
                }
            }
        });
        (ClaudeMonitor { machine, stop }, rx)
    }

    /// Record user input (call before/after writing it to the PTY).
    pub fn note_input(&self, bytes: &[u8]) {
        self.machine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_input(bytes, Instant::now());
    }

    /// Current state.
    pub fn state(&self) -> ClaudeState {
        self.machine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state()
    }
}

impl Drop for ClaudeMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

// ------------------------------------------------------------------ session

/// Parameters for [`ClaudeSession::start`].
#[derive(Debug, Clone)]
pub struct ClaudeLaunch {
    /// Path to the `claude` executable (see [`find_claude`]).
    pub claude_path: PathBuf,
    /// Workspace directory (the PTY's cwd).
    pub workspace: PathBuf,
    /// Claude session UUID ([`new_session_uuid`] for new sessions).
    pub session_id: String,
    /// `true` reopens an existing conversation (`--resume`), `false`
    /// creates it (`--session-id`).
    pub resume: bool,
    /// Forge-owned directory for the generated settings file.
    pub state_dir: PathBuf,
    /// Hook transport.
    pub transport: HookTransport,
    /// Initial terminal columns.
    pub cols: u16,
    /// Initial terminal rows.
    pub rows: u16,
    /// Run through `headroom wrap claude` using this executable and proxy port.
    pub headroom: Option<(PathBuf, u16)>,
}

/// Arguments passed to `claude` for `settings_path`.
pub fn claude_args(session_id: &str, resume: bool, settings_path: &Path) -> Vec<String> {
    vec![
        if resume { "--resume" } else { "--session-id" }.to_string(),
        session_id.to_string(),
        "--settings".to_string(),
        settings_path.to_string_lossy().into_owned(),
    ]
}

/// A running managed Claude Code session.
pub struct ClaudeSession {
    terminal: Arc<TerminalSession>,
    terminal_id: SessionId,
    monitor: ClaudeMonitor,
    _receiver: HookReceiver,
    settings_path: PathBuf,
    claude_session_id: String,
}

impl ClaudeSession {
    /// Launch Claude Code on a new PTY in `manager`. Returns the session and
    /// the `claude_session_state` channel for the UI.
    pub fn start(
        manager: &TerminalManager,
        launch: ClaudeLaunch,
    ) -> Result<(ClaudeSession, Receiver<ClaudeState>), ClaudeError> {
        let token = new_token()?;
        let (receiver, events) = HookReceiver::start(token.clone())?;
        let settings = hook_settings(&receiver.url(), &launch.transport);
        let settings_path = write_settings(&launch.state_dir, &token, &settings)?;
        let args = claude_args(&launch.session_id, launch.resume, &settings_path);

        let (exe, args, env) = match &launch.headroom {
            Some((hr, port)) => (hr, headroom_wrap_args(*port, args), headroom_env()),
            None => (&launch.claude_path, args, vec![]),
        };
        let is_script = exe
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
        let path = exe.to_string_lossy().into_owned();
        let (program, args) = if is_script {
            let mut a = vec!["/c".to_string(), path];
            a.extend(args);
            ("cmd.exe".to_string(), a)
        } else {
            (path, args)
        };
        let profile = TerminalProfile::Command { program, args, env };
        let id = match manager.spawn(profile, &launch.workspace, launch.cols, launch.rows) {
            Ok(id) => id,
            Err(e) => {
                let _ = std::fs::remove_file(&settings_path);
                return Err(e.into());
            }
        };
        let terminal = manager.session(id).expect("session just spawned");
        let (monitor, rx) = ClaudeMonitor::start(terminal.clone(), events);
        Ok((
            ClaudeSession {
                terminal,
                terminal_id: id,
                monitor,
                _receiver: receiver,
                settings_path,
                claude_session_id: launch.session_id,
            },
            rx,
        ))
    }

    /// The underlying terminal session (subscribe, resize, replay, ...).
    pub fn terminal(&self) -> &Arc<TerminalSession> {
        &self.terminal
    }

    /// Id in the [`TerminalManager`].
    pub fn terminal_id(&self) -> SessionId {
        self.terminal_id
    }

    /// The Claude conversation UUID (persist it to resume later).
    pub fn claude_session_id(&self) -> &str {
        &self.claude_session_id
    }

    /// Current state.
    pub fn state(&self) -> ClaudeState {
        self.monitor.state()
    }

    /// Send user input to Claude (also feeds the interrupt detector).
    pub fn write(&self, bytes: &[u8]) -> Result<(), TermError> {
        self.monitor.note_input(bytes);
        self.terminal.write(bytes)
    }

    /// Kill Claude and its process tree immediately. Prefer [`Self::stop`].
    pub fn kill(&self) {
        self.terminal.kill();
    }

    /// Stop Claude gracefully: Ctrl+C twice (Claude's own exit gesture), then
    /// kill the tree if it hasn't exited within `timeout`. Killing Claude
    /// mid-start-up makes it fall back to its classic renderer on the next
    /// launch, so graceful exit is the default for closing a session.
    pub fn stop(&self, timeout: Duration) {
        let _ = self.terminal.write(b"\x03");
        std::thread::sleep(Duration::from_millis(500));
        let _ = self.terminal.write(b"\x03");
        if self.terminal.wait_exit(timeout).is_none() {
            self.terminal.kill();
        }
    }
}

impl Drop for ClaudeSession {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.settings_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(name: &str) -> HookEvent {
        HookEvent {
            name: name.into(),
            session_id: Some("abc123".into()),
            notification_type: None,
        }
    }

    fn notif(t: &str) -> HookEvent {
        HookEvent {
            notification_type: Some(t.into()),
            ..ev("Notification")
        }
    }

    #[test]
    fn hook_transitions() {
        let mut m = StateMachine::new();
        assert_eq!(m.state(), ClaudeState::Starting);
        assert_eq!(
            m.on_hook(&ev("SessionStart")),
            Some(ClaudeState::AwaitingInput)
        );
        assert_eq!(
            m.on_hook(&ev("UserPromptSubmit")),
            Some(ClaudeState::Running)
        );
        assert_eq!(m.on_hook(&ev("PreToolUse")), None);
        assert_eq!(
            m.on_hook(&ev("PermissionRequest")),
            Some(ClaudeState::AwaitingInput)
        );
        assert_eq!(m.on_hook(&ev("PostToolUse")), Some(ClaudeState::Running));
        assert_eq!(m.on_hook(&ev("Stop")), Some(ClaudeState::AwaitingInput));
        assert_eq!(m.on_hook(&ev("PreToolUse")), Some(ClaudeState::Running));
        assert_eq!(
            m.on_hook(&ev("StopFailure")),
            Some(ClaudeState::AwaitingInput)
        );
        assert_eq!(
            m.on_hook(&ev("UserPromptSubmit")),
            Some(ClaudeState::Running)
        );
        assert_eq!(m.on_hook(&notif("auth_success")), None);
        assert_eq!(
            m.on_hook(&notif("permission_prompt")),
            Some(ClaudeState::AwaitingInput)
        );
        assert_eq!(m.on_hook(&ev("SessionEnd")), None);
        assert_eq!(m.on_exit(0), Some(ClaudeState::Exited(0)));
        // Exited is terminal.
        assert_eq!(m.on_hook(&ev("UserPromptSubmit")), None);
        assert_eq!(m.state(), ClaudeState::Exited(0));
    }

    #[test]
    fn interrupt_fallback() {
        let t0 = Instant::now();
        let mut m = StateMachine::new();
        m.on_hook(&ev("UserPromptSubmit"));
        // Plain typing does not arm it.
        m.on_input(b"hello", t0);
        assert_eq!(m.on_tick(t0 + INTERRUPT_QUIET * 2, None), None);
        // Esc arms it; still busy output keeps it Running.
        m.on_input(&[0x1b], t0);
        let busy = Some(t0 + INTERRUPT_QUIET);
        assert_eq!(
            m.on_tick(t0 + INTERRUPT_QUIET + Duration::from_millis(100), busy),
            None
        );
        // Quiet for long enough -> AwaitingInput.
        assert_eq!(
            m.on_tick(t0 + INTERRUPT_QUIET * 2 + Duration::from_millis(10), busy),
            Some(ClaudeState::AwaitingInput)
        );
        // Ctrl+C works too, and a hook event cancels the pending fallback.
        m.on_hook(&ev("UserPromptSubmit"));
        m.on_input(&[0x03], t0);
        m.on_hook(&ev("PreToolUse"));
        assert_eq!(m.on_tick(t0 + INTERRUPT_QUIET * 5, None), None);
        // Arrow keys (ESC [ A) are not an interrupt.
        m.on_input(b"\x1b[A", t0);
        assert_eq!(m.on_tick(t0 + INTERRUPT_QUIET * 5, None), None);
    }

    #[test]
    fn startup_fallback() {
        let t0 = Instant::now();
        let mut m = StateMachine::new();
        assert_eq!(
            m.on_tick(t0 + STARTUP_QUIET * 3, None),
            None,
            "no output yet"
        );
        assert_eq!(m.on_tick(t0 + Duration::from_millis(500), Some(t0)), None);
        assert_eq!(
            m.on_tick(t0 + STARTUP_QUIET + Duration::from_millis(1), Some(t0)),
            Some(ClaudeState::AwaitingInput)
        );
    }

    #[test]
    fn parses_documented_payloads() {
        let prompt = br#"{"session_id":"abc123","transcript_path":"/Users/x/.claude/projects/p/0089.jsonl","cwd":"/Users/x","permission_mode":"default","hook_event_name":"UserPromptSubmit","prompt":"Write a function"}"#;
        let e = HookEvent::parse(prompt).unwrap();
        assert_eq!(
            (e.name.as_str(), e.session_id.as_deref()),
            ("UserPromptSubmit", Some("abc123"))
        );
        let perm = br#"{"session_id":"abc123","cwd":"/x","permission_mode":"default","hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"rm -rf node_modules"},"permission_suggestions":[]}"#;
        assert_eq!(HookEvent::parse(perm).unwrap().name, "PermissionRequest");
        let n = br#"{"session_id":"abc123","hook_event_name":"Notification","notification_type":"permission_prompt","message":"Claude needs your permission"}"#;
        assert_eq!(
            HookEvent::parse(n).unwrap().notification_type.as_deref(),
            Some("permission_prompt")
        );
        assert!(HookEvent::parse(b"not json").is_none());
        assert!(HookEvent::parse(b"{}").is_none());
    }

    #[test]
    fn settings_match_documented_schema() {
        let url = "http://127.0.0.1:1234/hook/tok";
        let s = hook_settings(url, &HookTransport::Http);
        let hooks = s["hooks"].as_object().unwrap();
        assert_eq!(hooks.len(), HOOK_EVENTS.len());
        for ev in HOOK_EVENTS {
            let h = &hooks[*ev][0]["hooks"][0];
            assert_eq!(h["type"], "http");
            assert_eq!(h["url"], url);
            assert!(h["timeout"].is_number());
        }
        let c = hook_settings(
            url,
            &HookTransport::Command {
                relay: "/x/relay".into(),
            },
        );
        let h = &c["hooks"]["Stop"][0]["hooks"][0];
        assert_eq!(h["type"], "command");
        assert_eq!(h["command"], "/x/relay");
        assert_eq!(h["args"][0], url);
    }

    #[test]
    fn args_and_ids() {
        let p = Path::new("/s/x.json");
        let a = claude_args("u-1", false, p);
        assert_eq!(&a[..3], ["--session-id", "u-1", "--settings"]);
        assert_eq!(claude_args("u-1", true, p)[0], "--resume");
        let u = new_session_uuid().unwrap();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        let (t1, t2) = (new_token().unwrap(), new_token().unwrap());
        assert_eq!(t1.len(), 32);
        assert_ne!(t1, t2);
    }

    #[test]
    fn headroom_argv_wraps_claude_args() {
        let inner = claude_args("u-1", false, Path::new("/s/x.json"));
        let a = headroom_wrap_args(4242, inner.clone());
        assert_eq!(&a[..5], ["wrap", "claude", "--port", "4242", "--"]);
        assert_eq!(&a[5..], inner.as_slice());
        assert!(a.iter().all(|x| !x.contains("dangerously")));
        let env = headroom_env();
        assert!(env.contains(&("HEADROOM_TELEMETRY".into(), "off".into())));
        assert!(env.contains(&("HEADROOM_BEACON".into(), "off".into())));
        assert_ne!(free_loopback_port().unwrap(), 0);
    }

    #[test]
    fn headroom_stats_parse_tolerates_gaps() {
        let s = parse_headroom_stats(
            r#"{"tokens":{"saved":1200,"savings_percent":41.5},"cost":{"total_savings_usd":0.07}}"#,
        )
        .unwrap();
        assert_eq!(s.tokens_saved, Some(1200));
        assert_eq!(s.savings_percent, Some(41.5));
        assert_eq!(s.savings_usd, Some(0.07));
        assert_eq!(
            parse_headroom_stats("{}").unwrap(),
            HeadroomStats::default()
        );
        assert!(parse_headroom_stats("nope").is_none());
    }

    /// Send a raw HTTP POST and return the status line's code.
    fn raw_post(port: u16, path: &str, body: &str) -> u16 {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        write!(
            s,
            "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut r = String::new();
        s.read_to_string(&mut r).unwrap();
        r.split(' ').nth(1).unwrap().parse().unwrap()
    }

    #[test]
    fn receiver_checks_token() {
        let (rx, events) = HookReceiver::start("goodtoken".into()).unwrap();
        let body = r#"{"hook_event_name":"Stop","session_id":"s"}"#;
        assert_eq!(raw_post(rx.port(), "/hook/badtoken", body), 403);
        assert_eq!(raw_post(rx.port(), "/hook/", body), 403);
        assert_eq!(raw_post(rx.port(), "/other/goodtoken", body), 404);
        assert_eq!(raw_post(rx.port(), "/hook/goodtoken", "garbage"), 400);
        assert!(events.recv_timeout(Duration::from_millis(200)).is_err());
        assert_eq!(raw_post(rx.port(), "/hook/goodtoken", body), 200);
        let e = events.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(e.name, "Stop");
        // The relay client helper agrees.
        assert_eq!(post_to_receiver(&rx.url(), body.as_bytes()).unwrap(), 200);
        assert_eq!(
            post_to_receiver(&hook_url(rx.port(), "nope"), body.as_bytes()).unwrap(),
            403
        );
    }

    #[test]
    fn receiver_is_loopback_only() {
        let (rx, _events) = HookReceiver::start("t".into()).unwrap();
        assert!(rx.url().starts_with("http://127.0.0.1:"));
    }

    fn wait_state(rx: &Receiver<ClaudeState>, want: ClaudeState) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(s) if s == want => return,
                Ok(_) => {}
                Err(_) => panic!("never reached {want:?}"),
            }
        }
    }

    /// End to end without Claude: a plain interactive program stands in for
    /// the PTY, and hook events arrive over real HTTP.
    #[test]
    fn monitor_end_to_end() {
        let mgr = TerminalManager::new();
        #[cfg(windows)]
        let program = "cmd.exe";
        #[cfg(not(windows))]
        let program = "cat";
        let id = mgr
            .spawn(
                TerminalProfile::Command {
                    program: program.into(),
                    args: vec![],
                    env: vec![],
                },
                &std::env::temp_dir(),
                80,
                24,
            )
            .unwrap();
        let term = mgr.session(id).unwrap();
        let (recv, events) = HookReceiver::start(new_token().unwrap()).unwrap();
        let (mon, states) = ClaudeMonitor::start(term.clone(), events);
        assert_eq!(states.recv().unwrap(), ClaudeState::Starting);

        let post = |name: &str| {
            let body = format!(r#"{{"hook_event_name":"{name}","session_id":"s"}}"#);
            assert_eq!(post_to_receiver(&recv.url(), body.as_bytes()).unwrap(), 200);
        };
        post("SessionStart");
        wait_state(&states, ClaudeState::AwaitingInput);
        post("UserPromptSubmit");
        wait_state(&states, ClaudeState::Running);
        post("PermissionRequest");
        wait_state(&states, ClaudeState::AwaitingInput);
        post("PreToolUse");
        wait_state(&states, ClaudeState::Running);

        // Interrupt fallback: Esc while Running, then the PTY goes quiet.
        mon.note_input(&[0x1b]);
        term.write(&[0x1b]).unwrap();
        wait_state(&states, ClaudeState::AwaitingInput);

        term.kill();
        let code = term.wait_exit(Duration::from_secs(15)).expect("exit");
        wait_state(&states, ClaudeState::Exited(code));
    }

    #[test]
    fn not_installed_error_is_clear() {
        let e = ClaudeError::NotInstalled {
            searched: vec!["PATH".into(), "/h/.local/bin/claude".into()],
        };
        assert!(e.to_string().contains("not installed"));
    }
}

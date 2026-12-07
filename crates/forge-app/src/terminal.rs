//! Integrated terminal and the managed Claude Code session (brief §11).
//!
//! Sessions live in the Rust core and outlive their panels: closing a panel
//! only detaches it (`term_detach`); reopening attaches again and replays
//! recent output. Only `term_close` (or the process exiting) ends a session.
//! Output goes to xterm.js as raw bytes over a Tauri `Channel`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use forge_core::claude::{
    ClaudeLaunch, ClaudeSession, ClaudeState, HookTransport, fetch_headroom_stats, find_claude,
    find_headroom, free_loopback_port, headroom_version, new_session_uuid,
};
use forge_core::term::{SessionId, TerminalManager, TerminalProfile, default_shell};
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Manager, State};

/// How long a graceful Claude stop may take before the tree is killed.
const CLAUDE_STOP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct TermState {
    pub(crate) manager: TerminalManager,
    /// The managed Claude session (at most one per window for now).
    claude: Mutex<Option<ClaudeSession>>,
    /// Headroom proxy port of the live Claude session, if it is wrapped.
    headroom_port: Mutex<Option<u16>>,
    /// Attachments: token -> stop flag of its forwarding thread.
    attachments: Mutex<HashMap<u32, Arc<AtomicBool>>>,
    next_token: AtomicU32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub session: u64,
    pub attachment: u32,
    /// Whether Claude was launched through Headroom, and its proxy port.
    headroom: bool,
    headroom_port: Option<u16>,
}

/// `Starting` | `Running` | `AwaitingInput` | `Exited`.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct StateDto {
    state: &'static str,
    exit_code: Option<u32>,
}

impl From<ClaudeState> for StateDto {
    fn from(s: ClaudeState) -> Self {
        match s {
            ClaudeState::Starting => StateDto {
                state: "starting",
                exit_code: None,
            },
            ClaudeState::Running => StateDto {
                state: "running",
                exit_code: None,
            },
            ClaudeState::AwaitingInput => StateDto {
                state: "awaitingInput",
                exit_code: None,
            },
            ClaudeState::Exited(c) => StateDto {
                state: "exited",
                exit_code: Some(c),
            },
        }
    }
}

fn attach(
    state: &TermState,
    id: SessionId,
    on_data: Channel<InvokeResponseBody>,
) -> Result<u32, String> {
    let sub = state.manager.subscribe(id).map_err(|e| e.to_string())?;
    let token = state.next_token.fetch_add(1, Ordering::SeqCst) + 1;
    let stop = Arc::new(AtomicBool::new(false));
    state
        .attachments
        .lock()
        .map_err(|e| e.to_string())?
        .insert(token, stop.clone());
    std::thread::spawn(move || {
        if !sub.replay.is_empty() && on_data.send(InvokeResponseBody::Raw(sub.replay)).is_err() {
            return;
        }
        while !stop.load(Ordering::SeqCst) {
            match sub.rx.recv_timeout(Duration::from_millis(250)) {
                Ok(chunk) => {
                    if on_data.send(InvokeResponseBody::Raw(chunk)).is_err() {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    Ok(token)
}

/// Gracefully stop the managed Claude session (workspace switch).
pub fn shutdown_claude(app: &AppHandle) {
    let state = app.state::<TermState>();
    let claude = state.claude.lock().ok().and_then(|mut s| s.take());
    if let Some(c) = claude {
        let id = c.terminal_id();
        c.stop(CLAUDE_STOP_TIMEOUT);
        state.manager.remove(id);
    }
}

/// Open a shell terminal in `cwd`.
#[tauri::command]
pub fn term_open_shell(
    state: State<'_, TermState>,
    cwd: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<Opened, String> {
    let profile = TerminalProfile::Command {
        program: default_shell(),
        args: vec![],
        env: vec![],
    };
    let id = state
        .manager
        .spawn(profile, &PathBuf::from(cwd), cols.max(2), rows.max(2))
        .map_err(|e| e.to_string())?;
    let attachment = attach(&state, id, on_data)?;
    Ok(Opened {
        session: id.0,
        attachment,
        headroom: false,
        headroom_port: None,
    })
}

/// Spawn `profile` in `cwd` and attach `on_data` (shared by shell-like launchers).
pub(crate) fn attach_session(
    state: &TermState,
    profile: TerminalProfile,
    cwd: &std::path::Path,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<Opened, String> {
    let id = state
        .manager
        .spawn(profile, cwd, cols.max(2), rows.max(2))
        .map_err(|e| e.to_string())?;
    let attachment = attach(state, id, on_data)?;
    Ok(Opened {
        session: id.0,
        attachment,
        headroom: false,
        headroom_port: None,
    })
}

/// Exit code of a session's process, or `None` while it runs (or the session
/// is gone). Used by script tabs to show Running / Exited and enable Restart.
#[tauri::command]
pub fn term_status(state: State<'_, TermState>, session: u64) -> Option<u32> {
    state.manager.exit_status(SessionId(session)).ok().flatten()
}

/// Open (or re-attach to) the managed Claude Code session for `workspace`.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // each arg is a field of the JS invoke payload
pub fn claude_open(
    app: AppHandle,
    state: State<'_, TermState>,
    workspace: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
    on_state: Channel<StateDto>,
    headroom: Option<bool>,
) -> Result<Opened, String> {
    let mut slot = state.claude.lock().map_err(|e| e.to_string())?;
    // Re-attach if a live session exists.
    if let Some(s) = slot.as_ref()
        && s.terminal().exit_status().is_none()
    {
        let _ = on_state.send(s.state().into());
        let attachment = attach(&state, s.terminal_id(), on_data)?;
        let port = *state.headroom_port.lock().map_err(|e| e.to_string())?;
        return Ok(Opened {
            session: s.terminal_id().0,
            attachment,
            headroom: port.is_some(),
            headroom_port: port,
        });
    }
    let claude_path = find_claude().map_err(|e| e.to_string())?;
    let state_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| e.to_string())?
        .join("claude");
    // Headroom is opt-in; if requested but missing, run plain Claude and
    // report `headroom: false` so the UI can say so.
    let headroom_launch = match headroom {
        Some(true) => match find_headroom() {
            Some(p) => Some((p, free_loopback_port().map_err(|e| e.to_string())?)),
            None => None,
        },
        _ => None,
    };
    let port = headroom_launch.as_ref().map(|(_, p)| *p);
    let launch = ClaudeLaunch {
        claude_path,
        workspace: PathBuf::from(workspace),
        session_id: new_session_uuid().map_err(|e| e.to_string())?,
        resume: false,
        state_dir,
        transport: HookTransport::Http,
        cols: cols.max(2),
        rows: rows.max(2),
        headroom: headroom_launch,
    };
    let (session, states) =
        ClaudeSession::start(&state.manager, launch).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        for s in states {
            if on_state.send(s.into()).is_err() {
                break;
            }
        }
    });
    let id = session.terminal_id();
    *slot = Some(session);
    *state.headroom_port.lock().map_err(|e| e.to_string())? = port;
    drop(slot);
    let attachment = attach(&state, id, on_data)?;
    Ok(Opened {
        session: id.0,
        attachment,
        headroom: port.is_some(),
        headroom_port: port,
    })
}

#[derive(Serialize)]
pub struct HeadroomStatus {
    installed: bool,
    path: Option<String>,
    version: Option<String>,
}

/// Is the optional `headroom` CLI installed (and which version)?
#[tauri::command]
pub async fn headroom_status() -> HeadroomStatus {
    let none = || HeadroomStatus {
        installed: false,
        path: None,
        version: None,
    };
    tauri::async_runtime::spawn_blocking(|| match find_headroom() {
        Some(p) => HeadroomStatus {
            version: headroom_version(&p).ok().filter(|v| !v.is_empty()),
            path: Some(p.to_string_lossy().into_owned()),
            installed: true,
        },
        None => HeadroomStatus {
            installed: false,
            path: None,
            version: None,
        },
    })
    .await
    .unwrap_or_else(|_| none())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeadroomStatsDto {
    tokens_saved: Option<u64>,
    savings_percent: Option<f64>,
    savings_usd: Option<f64>,
}

/// Open the running proxy's dashboard: prefer `headroom dashboard` (it detects
/// the live proxy and serves/opens the page); fall back to the URL directly.
#[tauri::command]
pub fn headroom_open_dashboard(port: u16) -> Result<(), String> {
    if let Some(exe) = forge_core::claude::find_headroom() {
        let mut c = std::process::Command::new(exe);
        c.arg("dashboard")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if forge_core::no_window(&mut c).spawn().is_ok() {
            return Ok(());
        }
    }
    let url = format!("http://127.0.0.1:{port}/dashboard");
    #[cfg(windows)]
    let mut cmd = {
        let mut c = std::process::Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", &url]);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(&url);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(&url);
        c
    };
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Savings from the running proxy's `/stats`; `None` while it is not up.
#[tauri::command]
pub async fn headroom_stats(port: u16) -> Option<HeadroomStatsDto> {
    tauri::async_runtime::spawn_blocking(move || fetch_headroom_stats(port))
        .await
        .ok()
        .flatten()
        .map(|s| HeadroomStatsDto {
            tokens_saved: s.tokens_saved,
            savings_percent: s.savings_percent,
            savings_usd: s.savings_usd,
        })
}

/// Keystrokes from xterm.js. Claude input also feeds its interrupt detector.
/// Off the main thread: a large paste blocks until the child reads it. The UI
/// sends one write at a time, so order is preserved.
#[tauri::command(async)]
pub fn term_write(state: State<'_, TermState>, session: u64, data: String) -> Result<(), String> {
    let id = SessionId(session);
    if let Some(c) = state.claude.lock().map_err(|e| e.to_string())?.as_ref()
        && c.terminal_id() == id
    {
        return c.write(data.as_bytes()).map_err(|e| e.to_string());
    }
    state
        .manager
        .write(id, data.as_bytes())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn term_resize(
    state: State<'_, TermState>,
    session: u64,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    state
        .manager
        .resize(SessionId(session), cols.max(2), rows.max(2))
        .map_err(|e| e.to_string())
}

/// Panel closed: stop forwarding output; the session keeps running.
#[tauri::command]
pub fn term_detach(state: State<'_, TermState>, attachment: u32) {
    if let Some(stop) = state
        .attachments
        .lock()
        .expect("attachments lock")
        .remove(&attachment)
    {
        stop.store(true, Ordering::SeqCst);
    }
}

/// End a session. Claude is stopped gracefully (Ctrl+C twice, then kill).
#[tauri::command]
pub async fn term_close(state: State<'_, TermState>, session: u64) -> Result<(), String> {
    let id = SessionId(session);
    let claude = {
        let mut slot = state.claude.lock().map_err(|e| e.to_string())?;
        if slot.as_ref().is_some_and(|c| c.terminal_id() == id) {
            slot.take()
        } else {
            None
        }
    };
    match claude {
        Some(c) => {
            tauri::async_runtime::spawn_blocking(move || c.stop(CLAUDE_STOP_TIMEOUT))
                .await
                .map_err(|e| e.to_string())?;
        }
        None => {
            let _ = state.manager.kill(id);
        }
    }
    state.manager.remove(id);
    Ok(())
}

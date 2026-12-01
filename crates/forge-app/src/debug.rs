//! Debugger host (SLICE-07): netcoredbg driven over DAP by `forge_core::dap`.
//!
//! `debug_start` builds, installs netcoredbg into Forge's app data on first
//! use, prepares the launch recipe and starts the session on a worker thread
//! (the command returns immediately). Everything the adapter reports reaches
//! the UI as [`DebugEvent`]s on one Tauri `Channel`; the UI then pulls stack,
//! scopes and variables on demand with the `debug_*` query commands.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use forge_core::build::{
    BuildEvent, BuildRequest, BuildVerb, Canceller, select_msbuild_with_reason,
    start_build_with_reason,
};
use forge_core::dap::{DapClient, DapEvent, SessionConfig, SessionStart, SourceBreakpoint};
use forge_core::fssync::normalize_path;
use forge_core::launch_settings::read_profiles;
use forge_core::netcoredbg;
use forge_core::project::read_project_static;
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use crate::{lsp, workspace};

struct Session {
    id: u64,
    client: DapClient,
    /// Thread of the last `stopped` event (the one stepping commands target).
    thread: AtomicI64,
}

/// Debugger state: breakpoints (kept across sessions) and the live session.
#[derive(Default)]
pub struct DebugState {
    next_id: AtomicU64,
    starting: AtomicBool,
    /// Normalised path -> 1-based lines.
    breakpoints: Mutex<HashMap<String, Vec<i64>>>,
    session: Mutex<Option<Arc<Session>>>,
    build: Mutex<Option<Canceller>>,
    stop_requested: AtomicBool,
}

impl DebugState {
    /// End any build, session, debuggee and adapter (workspace switch).
    pub fn stop_now(&self) {
        self.stop_requested.store(true, Ordering::SeqCst);
        if let Some(c) = self.build.lock().expect("debug build").take() {
            c.cancel();
        }
        let live = self.session.lock().expect("debug session").clone();
        if let Some(s) = live {
            let _ = s.client.disconnect(true);
            s.client.kill();
        }
    }

    fn session(&self) -> Result<Arc<Session>, String> {
        self.session
            .lock()
            .expect("debug session")
            .clone()
            .ok_or_else(|| "no active debug session".to_owned())
    }
}

/// Event streamed to the UI.
#[derive(Serialize, Clone)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DebugEvent {
    /// Progress before the debuggee runs: `building`, `installing`, `starting`.
    Status {
        state: String,
        message: String,
    },
    Output {
        category: String,
        text: String,
    },
    Started,
    Stopped {
        reason: String,
        thread_id: Option<i64>,
        description: Option<String>,
        text: Option<String>,
    },
    Continued,
    Exited {
        exit_code: i64,
    },
    Terminated,
    Error {
        message: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BreakpointDto {
    line: i64,
    verified: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameDto {
    id: i64,
    name: String,
    path: Option<String>,
    line: i64,
    column: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeDto {
    name: String,
    reference: i64,
    expensive: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VariableDto {
    name: String,
    value: String,
    type_name: Option<String>,
    reference: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalDto {
    result: String,
    type_name: Option<String>,
    reference: i64,
}

fn key(path: &str) -> (PathBuf, String) {
    let p = normalize_path(Path::new(path));
    let k = p.to_string_lossy().into_owned();
    (p, k)
}

fn source_breakpoints(lines: &[i64]) -> Vec<SourceBreakpoint> {
    lines.iter().map(|l| SourceBreakpoint::at(*l)).collect()
}

/// Run the whole start sequence; `Err` is shown to the user.
fn start_session(
    app: &AppHandle,
    project: &str,
    configuration: &str,
    ch: &Channel<DebugEvent>,
) -> Result<(), String> {
    let state = app.state::<DebugState>();
    let project_path = PathBuf::from(project);
    let say = |state: &str, message: &str| {
        let _ = ch.send(DebugEvent::Status {
            state: state.into(),
            message: message.into(),
        });
    };

    // D6: .NET Framework targets cannot be debugged.
    let info = read_project_static(&project_path).ok();
    if let Some(i) = &info
        && i.targets_net_framework()
        && !i.targets_modern_dotnet()
    {
        let tfm = i
            .target_frameworks
            .first()
            .cloned()
            .or_else(|| i.target_framework_version.clone())
            .unwrap_or_else(|| "net48".into());
        let tfm = if tfm.starts_with('v') {
            format!("net{}", tfm.trim_start_matches('v').replace('.', ""))
        } else {
            tfm
        };
        return Err(netcoredbg::check_framework(&tfm)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_else(|| "debugging .NET Framework is not supported (D6)".into()));
    }

    // 1. build
    say("building", &format!("Building {project}"));
    let mut req = BuildRequest::new(&project_path, BuildVerb::Build);
    req.configuration = configuration.to_owned();
    let (choice, reason) = select_msbuild_with_reason(&req, workspace::toolchain(), info.as_ref());
    let handle = start_build_with_reason(&req, &choice, &reason).map_err(|e| e.to_string())?;
    *state.build.lock().expect("debug build") = Some(handle.canceller());
    let mut outcome = None;
    for ev in handle.events() {
        match ev {
            BuildEvent::Output(line) => {
                let _ = ch.send(DebugEvent::Output {
                    category: "build".into(),
                    text: line,
                });
            }
            BuildEvent::Diagnostic(_) => {}
            BuildEvent::Finished(o) => {
                outcome = Some(o);
                break;
            }
        }
    }
    *state.build.lock().expect("debug build") = None;
    let outcome = outcome.ok_or("build ended unexpectedly")?;
    if state.stop_requested.load(Ordering::SeqCst) || outcome.cancelled {
        return Err("Debugging cancelled".into());
    }
    if !outcome.success {
        return Err("Build failed; not starting the debugger".into());
    }

    // 2. engine
    let tool_dir = lsp::data_dir(app)?.join("netcoredbg");
    let exe = match netcoredbg::installed(&tool_dir) {
        Some(e) => e,
        None => {
            say("installing", "Downloading netcoredbg (first use)");
            netcoredbg::install(&tool_dir).map_err(|e| e.to_string())?
        }
    };

    // 3. launch recipe
    say("starting", "Starting the debugger");
    let profile = read_profiles(&project_path)
        .ok()
        .and_then(|p| p.into_iter().next());
    let launch = netcoredbg::prepare_launch(&project_path, configuration, profile.as_ref())
        .map_err(|e| e.to_string())?;

    // 4. session
    let (client, rx) = DapClient::start(&exe, &netcoredbg::adapter_args(), Some(&launch.cwd), &[])
        .map_err(|e| format!("could not start netcoredbg: {e}"))?;
    let session = Arc::new(Session {
        id: state.next_id.fetch_add(1, Ordering::SeqCst) + 1,
        client,
        thread: AtomicI64::new(0),
    });
    *state.session.lock().expect("debug session") = Some(session.clone());
    spawn_event_pump(app.clone(), session.clone(), rx, ch.clone());

    let breakpoints: Vec<(PathBuf, Vec<SourceBreakpoint>)> = state
        .breakpoints
        .lock()
        .expect("debug breakpoints")
        .iter()
        .filter(|(_, l)| !l.is_empty())
        .map(|(p, l)| (PathBuf::from(p), source_breakpoints(l)))
        .collect();
    let result = session.client.start_session(&SessionConfig {
        client_id: "forge".into(),
        adapter_id: "netcoredbg".into(),
        start: SessionStart::Launch(launch.to_launch_arguments()),
        breakpoints,
        exception_filters: vec![],
    });
    if let Err(e) = result {
        let log = session.client.stderr_log();
        end_session(app, &session);
        let tail = log.iter().rev().take(5).rev().cloned().collect::<Vec<_>>();
        return Err(format!("debugger start failed: {e} {}", tail.join(" | ")));
    }
    let _ = ch.send(DebugEvent::Started);
    Ok(())
}

/// Forward adapter events to the UI until the connection closes.
fn spawn_event_pump(
    app: AppHandle,
    session: Arc<Session>,
    rx: std::sync::mpsc::Receiver<DapEvent>,
    ch: Channel<DebugEvent>,
) {
    std::thread::spawn(move || {
        let mut terminated = false;
        for ev in rx {
            match ev {
                DapEvent::Stopped(s) => {
                    let thread = s
                        .thread_id
                        .or_else(|| session.client.threads().ok()?.first().map(|t| t.id));
                    if let Some(t) = thread {
                        session.thread.store(t, Ordering::SeqCst);
                    }
                    let _ = ch.send(DebugEvent::Stopped {
                        reason: s.reason,
                        thread_id: thread,
                        description: s.description,
                        text: s.text,
                    });
                }
                DapEvent::Continued { .. } => {
                    let _ = ch.send(DebugEvent::Continued);
                }
                DapEvent::Output { category, output } => {
                    if category == "telemetry" || output.starts_with("Loaded '") {
                        continue;
                    }
                    let _ = ch.send(DebugEvent::Output {
                        category,
                        text: output,
                    });
                }
                DapEvent::Exited { exit_code } => {
                    let _ = ch.send(DebugEvent::Exited { exit_code });
                }
                DapEvent::Terminated => {
                    if !terminated {
                        terminated = true;
                        let _ = ch.send(DebugEvent::Terminated);
                    }
                    let _ = session.client.disconnect(true);
                }
                DapEvent::Closed => break,
                _ => {}
            }
        }
        if !terminated {
            let _ = ch.send(DebugEvent::Terminated);
        }
        end_session(&app, &session);
    });
}

/// Drop `session` from the state (if still current) and kill the adapter.
fn end_session(app: &AppHandle, session: &Arc<Session>) {
    let state = app.state::<DebugState>();
    let mut cur = state.session.lock().expect("debug session");
    if cur.as_ref().is_some_and(|c| c.id == session.id) {
        *cur = None;
    }
    drop(cur);
    session.client.kill();
}

#[tauri::command]
pub fn debug_start(
    app: AppHandle,
    state: State<'_, DebugState>,
    project: String,
    configuration: String,
    on_event: Channel<DebugEvent>,
) -> Result<(), String> {
    if state.starting.swap(true, Ordering::SeqCst)
        || state.session.lock().expect("debug session").is_some()
    {
        state.starting.store(false, Ordering::SeqCst);
        return Err("A debug session is already running".into());
    }
    state.stop_requested.store(false, Ordering::SeqCst);
    std::thread::spawn(move || {
        let r = start_session(&app, &project, &configuration, &on_event);
        app.state::<DebugState>()
            .starting
            .store(false, Ordering::SeqCst);
        if let Err(message) = r {
            let _ = on_event.send(DebugEvent::Error { message });
            let _ = on_event.send(DebugEvent::Terminated);
        }
    });
    Ok(())
}

/// Record the breakpoints of one file (replacing its previous ones) and, if a
/// session is live, apply them. Paths are canonicalised: netcoredbg matches
/// path text exactly and 8.3 short paths silently fail.
#[tauri::command]
pub async fn debug_set_breakpoints(
    state: State<'_, DebugState>,
    path: String,
    lines: Vec<i64>,
) -> Result<Vec<BreakpointDto>, String> {
    let (_, k) = key(&path);
    state
        .breakpoints
        .lock()
        .expect("debug breakpoints")
        .insert(k.clone(), lines.clone());
    let live = state.session.lock().expect("debug session").clone();
    match live {
        Some(s) => {
            let bps = s
                .client
                .set_breakpoints(&k, &source_breakpoints(&lines))
                .map_err(|e| e.to_string())?;
            Ok(bps
                .into_iter()
                .zip(lines)
                .map(|(b, l)| BreakpointDto {
                    line: b.line.unwrap_or(l),
                    verified: b.verified,
                })
                .collect())
        }
        None => Ok(lines
            .into_iter()
            .map(|line| BreakpointDto {
                line,
                verified: false,
            })
            .collect()),
    }
}

fn thread_of(s: &Session) -> Result<i64, String> {
    let t = s.thread.load(Ordering::SeqCst);
    if t != 0 {
        return Ok(t);
    }
    s.client
        .threads()
        .map_err(|e| e.to_string())?
        .first()
        .map(|t| t.id)
        .ok_or_else(|| "the debuggee has no threads".to_owned())
}

#[tauri::command]
pub async fn debug_continue(state: State<'_, DebugState>) -> Result<(), String> {
    let s = state.session()?;
    s.client
        .continue_(thread_of(&s)?)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn debug_next(state: State<'_, DebugState>) -> Result<(), String> {
    let s = state.session()?;
    s.client
        .next(thread_of(&s)?)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn debug_step_in(state: State<'_, DebugState>) -> Result<(), String> {
    let s = state.session()?;
    s.client
        .step_in(thread_of(&s)?)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn debug_step_out(state: State<'_, DebugState>) -> Result<(), String> {
    let s = state.session()?;
    s.client
        .step_out(thread_of(&s)?)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn debug_pause(state: State<'_, DebugState>) -> Result<(), String> {
    let s = state.session()?;
    s.client
        .pause(thread_of(&s)?)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Stop debugging: cancels a build in progress, or ends the session and
/// kills the debuggee and adapter.
#[tauri::command]
pub async fn debug_stop(state: State<'_, DebugState>) -> Result<(), String> {
    state.stop_requested.store(true, Ordering::SeqCst);
    if let Some(c) = state.build.lock().expect("debug build").take() {
        c.cancel();
    }
    let live = state.session.lock().expect("debug session").clone();
    if let Some(s) = live {
        let _ = s.client.disconnect(true);
        // The pump sends `terminated` once the connection closes.
        s.client.kill();
    }
    Ok(())
}

#[tauri::command]
pub async fn debug_stack(
    state: State<'_, DebugState>,
    thread: Option<i64>,
) -> Result<Vec<FrameDto>, String> {
    let s = state.session()?;
    let t = match thread {
        Some(t) => t,
        None => thread_of(&s)?,
    };
    let st = s.client.stack_trace(t, 0, 50).map_err(|e| e.to_string())?;
    Ok(st
        .frames
        .into_iter()
        .map(|f| FrameDto {
            id: f.id,
            name: f.name,
            path: f.source_path,
            line: f.line,
            column: f.column,
        })
        .collect())
}

#[tauri::command]
pub async fn debug_scopes(
    state: State<'_, DebugState>,
    frame: i64,
) -> Result<Vec<ScopeDto>, String> {
    let s = state.session()?;
    Ok(s.client
        .scopes(frame)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|sc| ScopeDto {
            name: sc.name,
            reference: sc.variables_reference,
            expensive: sc.expensive,
        })
        .collect())
}

#[tauri::command]
pub async fn debug_variables(
    state: State<'_, DebugState>,
    reference: i64,
) -> Result<Vec<VariableDto>, String> {
    let s = state.session()?;
    Ok(s.client
        .variables(reference)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|v| VariableDto {
            name: v.name,
            value: v.value,
            type_name: v.type_name,
            reference: v.variables_reference,
        })
        .collect())
}

#[tauri::command]
pub async fn debug_evaluate(
    state: State<'_, DebugState>,
    expr: String,
    frame: Option<i64>,
) -> Result<EvalDto, String> {
    let s = state.session()?;
    let r = s
        .client
        .evaluate(&expr, frame, "watch")
        .map_err(|e| e.to_string())?;
    Ok(EvalDto {
        result: r.result,
        type_name: r.type_name,
        reference: r.variables_reference,
    })
}

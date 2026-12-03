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
use forge_core::dap::hub::{Hub, HubEvent, HubOptions};
use forge_core::dap::{DapClient, DapEvent, SessionStart, SourceBreakpoint};
use forge_core::fssync::normalize_path;
use forge_core::jsdebug;
use forge_core::launch_settings::read_profiles;
use forge_core::netcoredbg;
use forge_core::nodepkg::PackageManager;
use forge_core::project::read_project_static;
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use crate::{lsp, workspace};

struct Session {
    id: u64,
    /// The root debug session plus any child sessions (js-debug).
    hub: Hub,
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
            s.hub.stop();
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
    let cwd = launch.cwd.clone();
    let connect_exe = exe.clone();
    let opts = HubOptions {
        connect: Arc::new(move || {
            DapClient::start(&connect_exe, &netcoredbg::adapter_args(), Some(&cwd), &[])
        }),
        breakpoints: breakpoint_source(app),
        client_id: "forge".into(),
        adapter_id: "netcoredbg".into(),
        exception_filters: vec![],
        keepalive: vec![],
    };
    run_hub(
        app,
        opts,
        SessionStart::Launch(launch.to_launch_arguments()),
        ch,
    )
}

/// Current breakpoints, read each time a (child) session starts.
fn breakpoint_source(app: &AppHandle) -> Arc<forge_core::dap::hub::BreakpointSource> {
    let app = app.clone();
    Arc::new(move || {
        app.state::<DebugState>()
            .breakpoints
            .lock()
            .expect("debug breakpoints")
            .iter()
            .filter(|(_, l)| !l.is_empty())
            .map(|(p, l)| (PathBuf::from(p), source_breakpoints(l)))
            .collect()
    })
}

/// Start the hub, register the session and begin forwarding events.
fn run_hub(
    app: &AppHandle,
    opts: HubOptions,
    start: SessionStart,
    ch: &Channel<DebugEvent>,
) -> Result<(), String> {
    let state = app.state::<DebugState>();
    let (hub, rx) = Hub::start(opts, start).map_err(|e| {
        let tail = e
            .stderr
            .iter()
            .rev()
            .take(5)
            .rev()
            .cloned()
            .collect::<Vec<_>>();
        format!("debugger start failed: {} {}", e.error, tail.join(" | "))
    })?;
    if state.stop_requested.load(Ordering::SeqCst) {
        hub.kill();
        return Err("Debugging cancelled".into());
    }
    let session = Arc::new(Session {
        id: state.next_id.fetch_add(1, Ordering::SeqCst) + 1,
        hub,
        thread: AtomicI64::new(0),
    });
    *state.session.lock().expect("debug session") = Some(session.clone());
    spawn_event_pump(app.clone(), session, rx, ch.clone());
    let _ = ch.send(DebugEvent::Started);
    Ok(())
}

/// What to debug in a Node / web project (from the NPM Scripts panel).
#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum NodeTarget {
    /// `<pm> run <script>` in `dir`.
    Npm {
        dir: String,
        script: String,
        manager: String,
    },
    /// A script file.
    File { file: String, cwd: String },
    /// Attach to `--inspect` on `port`.
    Attach { host: Option<String>, port: u16 },
    /// Launch Edge or Chrome at `url`.
    Browser {
        browser: String,
        url: String,
        web_root: String,
    },
}

impl NodeTarget {
    fn into_target(self) -> Result<jsdebug::Target, String> {
        Ok(match self {
            NodeTarget::Npm {
                dir,
                script,
                manager,
            } => {
                if !forge_core::nodepkg::is_safe_script_name(&script) {
                    return Err(format!("unsupported script name: {script}"));
                }
                let manager = match manager.as_str() {
                    "pnpm" => PackageManager::Pnpm,
                    "yarn" => PackageManager::Yarn,
                    "bun" => PackageManager::Bun,
                    _ => PackageManager::Npm,
                };
                jsdebug::Target::NpmScript {
                    dir: PathBuf::from(dir),
                    manager,
                    script,
                }
            }
            NodeTarget::File { file, cwd } => jsdebug::Target::File {
                file: PathBuf::from(file),
                cwd: PathBuf::from(cwd),
            },
            NodeTarget::Attach { host, port } => jsdebug::Target::Attach {
                host: host.unwrap_or_else(|| "127.0.0.1".into()),
                port,
            },
            NodeTarget::Browser {
                browser,
                url,
                web_root,
            } => jsdebug::Target::Browser {
                browser: if browser == "chrome" {
                    jsdebug::Browser::Chrome
                } else {
                    jsdebug::Browser::Edge
                },
                url,
                web_root: PathBuf::from(web_root),
            },
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JsDebugStatus {
    installed: bool,
    node_found: bool,
    version: &'static str,
    size_bytes: u64,
    url: &'static str,
}

/// Whether the JavaScript debug adapter is installed, and what installing it
/// would download (shown in the consent dialog).
#[tauri::command]
pub fn jsdebug_status(app: AppHandle) -> Result<JsDebugStatus, String> {
    let dir = lsp::data_dir(&app)?.join("js-debug");
    Ok(JsDebugStatus {
        installed: jsdebug::installed(&dir).is_some(),
        node_found: jsdebug::find_node().is_some(),
        version: jsdebug::VERSION,
        size_bytes: jsdebug::SIZE_BYTES,
        url: jsdebug::URL,
    })
}

fn start_node_session(
    app: &AppHandle,
    target: NodeTarget,
    consent: bool,
    ch: &Channel<DebugEvent>,
) -> Result<(), String> {
    let say = |state: &str, message: &str| {
        let _ = ch.send(DebugEvent::Status {
            state: state.into(),
            message: message.into(),
        });
    };
    let target = target.into_target()?;
    let node = jsdebug::find_node()
        .ok_or("Node.js was not found on PATH. Install Node.js to debug JavaScript.")?;
    let tool_dir = lsp::data_dir(app)?.join("js-debug");
    let entry = match jsdebug::installed(&tool_dir) {
        Some(e) => e,
        None if consent => {
            say(
                "installing",
                &format!(
                    "Downloading vscode-js-debug {} (first use)",
                    jsdebug::VERSION
                ),
            );
            jsdebug::install(&tool_dir)?
        }
        None => return Err("The JavaScript debugger has not been downloaded (no consent)".into()),
    };
    say("starting", "Starting the JavaScript debugger");
    let server = jsdebug::DebugServer::start(&node, &entry)?;
    let addr = server.addr;
    let adapter_id = target.adapter_id();
    let start_args = target.to_arguments();
    let start = if target.is_attach() {
        SessionStart::Attach(start_args)
    } else {
        SessionStart::Launch(start_args)
    };
    let opts = HubOptions {
        connect: Arc::new(move || DapClient::connect_tcp(addr)),
        breakpoints: breakpoint_source(app),
        client_id: "forge".into(),
        adapter_id: adapter_id.into(),
        exception_filters: vec![],
        keepalive: vec![Box::new(server)],
    };
    run_hub(app, opts, start, ch)
}

#[tauri::command]
pub fn debug_start_node(
    app: AppHandle,
    state: State<'_, DebugState>,
    target: NodeTarget,
    consent: bool,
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
        let r = start_node_session(&app, target, consent, &on_event);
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

/// Forward adapter events to the UI until the connection closes.
fn spawn_event_pump(
    app: AppHandle,
    session: Arc<Session>,
    rx: std::sync::mpsc::Receiver<HubEvent>,
    ch: Channel<DebugEvent>,
) {
    std::thread::spawn(move || {
        let mut terminated = false;
        for HubEvent { event: ev, .. } in rx {
            match ev {
                DapEvent::Stopped(s) => {
                    let thread = s
                        .thread_id
                        .or_else(|| session.hub.current().threads().ok()?.first().map(|t| t.id));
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
                    session.hub.stop();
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
    session.hub.kill();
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
                .hub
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
    s.hub
        .current()
        .threads()
        .map_err(|e| e.to_string())?
        .first()
        .map(|t| t.id)
        .ok_or_else(|| "the debuggee has no threads".to_owned())
}

#[tauri::command]
pub async fn debug_continue(state: State<'_, DebugState>) -> Result<(), String> {
    let s = state.session()?;
    s.hub
        .current()
        .continue_(thread_of(&s)?)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn debug_next(state: State<'_, DebugState>) -> Result<(), String> {
    let s = state.session()?;
    s.hub
        .current()
        .next(thread_of(&s)?)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn debug_step_in(state: State<'_, DebugState>) -> Result<(), String> {
    let s = state.session()?;
    s.hub
        .current()
        .step_in(thread_of(&s)?)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn debug_step_out(state: State<'_, DebugState>) -> Result<(), String> {
    let s = state.session()?;
    s.hub
        .current()
        .step_out(thread_of(&s)?)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn debug_pause(state: State<'_, DebugState>) -> Result<(), String> {
    let s = state.session()?;
    s.hub
        .current()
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
        // The pump sends `terminated` once the connection closes.
        s.hub.stop();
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
    let st = s
        .hub
        .current()
        .stack_trace(t, 0, 50)
        .map_err(|e| e.to_string())?;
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
    Ok(s.hub
        .current()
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
    Ok(s.hub
        .current()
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
        .hub
        .current()
        .evaluate(&expr, frame, "watch")
        .map_err(|e| e.to_string())?;
    Ok(EvalDto {
        result: r.result,
        type_name: r.type_name,
        reference: r.variables_reference,
    })
}

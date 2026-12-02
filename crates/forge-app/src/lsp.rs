//! Language server host (SLICE-05): the Roslyn language server for C#/VB.
//!
//! - Acquisition follows D4: downloaded from nuget.org into Forge's app data
//!   (never bundled) only after the user accepts its licence; always run with
//!   telemetry off.
//! - The Rust core owns documents (D3): `docs` calls the `on_*` hooks so the
//!   server sees every open/edit/save/close in order; Monaco providers send
//!   standard LSP requests through `lsp_request`, so nothing here is C#-only
//!   apart from the launch recipe.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use forge_core::documents::TextEdit;
use forge_core::lsp::{FileChangeKind, LspClient, default_client_capabilities, path_to_uri};
use forge_core::roslyn::{self, RoslynEvent};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::docs::DocState;

/// Language ids handled by the Roslyn server.
pub fn handles(language_id: &str) -> bool {
    matches!(language_id, "csharp" | "vb")
}

#[derive(Default)]
pub struct LspState {
    session: Mutex<Option<Arc<Session>>>,
    status: Mutex<StatusDto>,
    /// Workspace waiting for consent (solution or project files).
    pending: Mutex<Option<Target>>,
    /// Bumped on every workspace switch; stale start-ups abandon themselves.
    generation: std::sync::atomic::AtomicU64,
}

struct Session {
    client: Arc<LspClient>,
    ready: AtomicBool,
}

#[derive(Clone)]
struct Target {
    root: PathBuf,
    /// Every detected solution. Exactly one -> `solution/open` (as before).
    /// Several -> a single server with `project/open` for their union (see `run`).
    solutions: Vec<PathBuf>,
    /// Loadable projects (union over `solutions`, or loose projects if none).
    projects: Vec<PathBuf>,
}

/// Payload of the `lsp-status` event and of `lsp_status`.
#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct StatusDto {
    /// `off` | `needsConsent` | `installing` | `restoring` | `starting` |
    /// `loading` | `ready` | `error`.
    state: &'static str,
    message: String,
    /// Semantic token legend once the server is initialised.
    legend: Option<Value>,
    /// What the user is asked to accept (for `needsConsent`).
    server: String,
    version: String,
}

fn emit(app: &AppHandle, state: &'static str, message: impl Into<String>, legend: Option<Value>) {
    let dto = StatusDto {
        state,
        message: message.into(),
        legend,
        server: roslyn::PACKAGE_ID.into(),
        version: roslyn::PINNED_VERSION.into(),
    };
    if let Some(s) = app.try_state::<LspState>() {
        *s.status.lock().expect("lsp status") = dto.clone();
    }
    let _ = app.emit("lsp-status", dto);
}

/// Forge's local data directory. `FORGE_DATA_DIR` overrides it so automated
/// tests never touch (or record consent in) the user's real profile.
pub fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(d) = std::env::var_os("FORGE_DATA_DIR") {
        return Ok(PathBuf::from(d));
    }
    app.path().app_local_data_dir().map_err(|e| e.to_string())
}

fn consent_file(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("consent-roslyn.json"))
}

fn has_consent(app: &AppHandle) -> bool {
    consent_file(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .is_some_and(|v| v["version"] == roslyn::PINNED_VERSION && v["accepted"] == true)
}

/// Gracefully stop the language server of the previous workspace (LSP
/// `shutdown`/`exit`, killing the tree after a short timeout) and abandon any
/// start-up in flight.
pub fn stop(app: &AppHandle) {
    crate::tsls::stop(app);
    let state = app.state::<LspState>();
    state.generation.fetch_add(1, Ordering::SeqCst);
    *state.pending.lock().expect("lsp pending") = None;
    let old = state.session.lock().expect("lsp session").take();
    if let Some(old) = old {
        emit(app, "starting", "Switching workspace…", None);
        old.client.shutdown_and_exit(Duration::from_secs(3));
    }
}

/// Called by `open_workspace`. Starts the server if the user has accepted the
/// licence, otherwise asks for consent.
pub fn workspace_opened(
    app: &AppHandle,
    root: &Path,
    solutions: Vec<PathBuf>,
    projects: Vec<PathBuf>,
) {
    crate::tsls::workspace_opened(app, root);
    let state = app.state::<LspState>();
    let target = Target {
        root: root.to_path_buf(),
        solutions,
        projects,
    };
    if target.solutions.is_empty() && target.projects.is_empty() {
        emit(app, "off", "No C#/VB projects in this workspace", None);
        return;
    }
    if has_consent(app) {
        start(app.clone(), target);
    } else {
        *state.pending.lock().expect("lsp pending") = Some(target);
        emit(
            app,
            "needsConsent",
            "C# IntelliSense needs the Roslyn language server",
            None,
        );
    }
}

#[tauri::command]
pub fn lsp_status(state: State<'_, LspState>) -> StatusDto {
    state.status.lock().expect("lsp status").clone()
}

/// Record the user's decision. On acceptance, start for the pending workspace.
#[tauri::command]
pub fn lsp_consent(app: AppHandle, state: State<'_, LspState>, accept: bool) -> Result<(), String> {
    if !accept {
        emit(
            &app,
            "off",
            "IntelliSense disabled (enable from the status bar)",
            None,
        );
        return Ok(());
    }
    let path = consent_file(&app)?;
    std::fs::create_dir_all(path.parent().expect("has parent")).map_err(|e| e.to_string())?;
    let record = json!({
        "package": roslyn::PACKAGE_ID,
        "version": roslyn::PINNED_VERSION,
        "accepted": true,
        "licence": "https://www.nuget.org/packages/roslyn-language-server/5.13.0-1.26514.10/license",
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&record).expect("json"))
        .map_err(|e| e.to_string())?;
    if let Some(t) = state.pending.lock().expect("lsp pending").take() {
        start(app.clone(), t);
    }
    Ok(())
}

/// Unexpected server exits are restarted this many times per workspace.
const MAX_RESTARTS: u32 = 3;

fn start(app: AppHandle, target: Target) {
    let generation = app.state::<LspState>().generation.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        let mut restarts = 0;
        loop {
            match run(&app, &target, generation) {
                // Session replaced (new workspace) or shut down deliberately.
                Ok(Exit::Replaced) => return,
                Ok(Exit::Crashed) if restarts < MAX_RESTARTS => {
                    restarts += 1;
                    emit(
                        &app,
                        "starting",
                        format!(
                            "Language server stopped unexpectedly; restarting ({restarts}/{MAX_RESTARTS})…"
                        ),
                        None,
                    );
                }
                Ok(Exit::Crashed) => {
                    emit(
                        &app,
                        "error",
                        "The language server keeps stopping; see the log",
                        None,
                    );
                    return;
                }
                Err(e) => {
                    emit(&app, "error", e, None);
                    return;
                }
            }
        }
    });
}

enum Exit {
    /// Another session took over (or the app is closing).
    Replaced,
    /// The server process ended on its own.
    Crashed,
}

fn run(app: &AppHandle, t: &Target, generation: u64) -> Result<Exit, String> {
    let stale = || app.state::<LspState>().generation.load(Ordering::SeqCst) != generation;
    let base = data_dir(app)?;
    let tool_dir = base.join("roslyn");
    let exe = match roslyn::installed(&tool_dir) {
        Some(exe) => exe,
        None => {
            emit(
                app,
                "installing",
                "Downloading the Roslyn language server from nuget.org (one-time, ~65 MB)…",
                None,
            );
            roslyn::install(&tool_dir)
                .map_err(|e| format!("Could not install the language server: {e}"))?
        }
    };
    // Short launch path so the .NET Framework BuildHost can start (MAX_PATH).
    let exe = roslyn::short_path_exe(&tool_dir).unwrap_or(exe);

    // The server does not restore packages itself.
    emit(app, "restoring", "Restoring NuGet packages…", None);
    let targets: Vec<&Path> = if t.solutions.is_empty() {
        t.projects.iter().map(PathBuf::as_path).collect()
    } else {
        t.solutions.iter().map(PathBuf::as_path).collect()
    };
    for target in targets {
        if stale() {
            return Ok(Exit::Replaced);
        }
        let mut cmd = std::process::Command::new("dotnet");
        cmd.arg("restore")
            .arg(target)
            .arg("-nologo")
            .arg("-v:q")
            .current_dir(&t.root);
        for (k, v) in roslyn::dotnet_env() {
            cmd.env(k, v);
        }
        forge_core::no_window(&mut cmd);
        let _ = cmd.output(); // failures surface later as diagnostics
    }

    if stale() {
        return Ok(Exit::Replaced);
    }
    emit(app, "starting", "Starting the language server…", None);
    let log_dir = base.join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    let (client, notifications) = LspClient::start(
        &exe,
        &roslyn::launch_args(&log_dir),
        Some(&t.root),
        &roslyn::dotnet_env(),
    )
    .map_err(|e| format!("Could not start the language server: {e}"))?;
    roslyn::configure(&client);
    if stale() {
        client.shutdown_and_exit(Duration::from_secs(3));
        return Ok(Exit::Replaced);
    }
    let init = client
        .initialize(
            &t.root,
            default_client_capabilities(),
            json!({}),
            Duration::from_secs(90),
        )
        .map_err(|e| format!("Language server did not initialise: {e}"))?;
    let legend = init
        .semantic_legend
        .as_ref()
        .map(|l| json!({ "tokenTypes": l.token_types, "tokenModifiers": l.token_modifiers }));

    emit(app, "loading", "Loading projects…", legend.clone());
    // Multi-solution folders: ONE Roslyn server with `project/open` for the union
    // of all solutions' projects, rather than one server per solution. Roslyn's
    // `solution/open` accepts a single solution, but its workspace is
    // project-based, so a project list covers every solution at once; this keeps
    // one process (memory), one document owner (docs.rs sends each didOpen to a
    // single client, no routing table) and lets projects shared between
    // solutions load once. Cost: solution-level configuration/filters are not
    // applied in that mode. A single solution still uses `solution/open`.
    match t.solutions.as_slice() {
        [s] => roslyn::open_solution(&client, s),
        _ => roslyn::open_projects(&client, &t.projects),
    }
    .map_err(|e| e.to_string())?;

    if stale() {
        client.shutdown_and_exit(Duration::from_secs(3));
        return Ok(Exit::Replaced);
    }
    let session = Arc::new(Session {
        client: Arc::new(client),
        ready: AtomicBool::new(false),
    });
    *app.state::<LspState>().session.lock().expect("lsp session") = Some(session.clone());

    for n in notifications {
        match roslyn::classify(&n) {
            Some(RoslynEvent::ProjectInitializationComplete) => {
                session.ready.store(true, Ordering::SeqCst);
                sync_open_documents(app, &session.client);
                emit(app, "ready", "IntelliSense ready", legend.clone());
            }
            Some(RoslynEvent::ProjectsNeedRestore(_)) => {
                emit(
                    app,
                    "loading",
                    "Restoring packages requested by the language server…",
                    legend.clone(),
                );
            }
            None if n.method == "textDocument/publishDiagnostics" => {
                let _ = app.emit("lsp-diagnostics", n.params);
            }
            // Server-to-client refresh requests (already auto-acknowledged by
            // the client): fresh results are available, so the UI re-pulls.
            None if n.method == "workspace/diagnostic/refresh" => {
                let _ = app.emit("lsp-refresh", "diagnostics");
            }
            None if n.method == "workspace/semanticTokens/refresh" => {
                let _ = app.emit("lsp-refresh", "semanticTokens");
            }
            None => {}
        }
    }
    // The notification stream ended. If a newer session replaced this one,
    // that's expected; otherwise the server died and the caller restarts it.
    let state = app.state::<LspState>();
    let mut current = state.session.lock().expect("lsp session");
    if !current.as_ref().is_some_and(|s| Arc::ptr_eq(s, &session)) {
        return Ok(Exit::Replaced);
    }
    *current = None;
    Ok(Exit::Crashed)
}

/// Send `didOpen` for every open C#/VB document (called once the solution has
/// loaded; edits made before that are included in the current text).
fn sync_open_documents(app: &AppHandle, client: &LspClient) {
    let docs = app.state::<DocState>();
    for (uri, lang, version, text) in docs.snapshot_for(handles) {
        let _ = client.did_open(&uri, &lang, version, &text);
    }
}

fn ready_client(app: &AppHandle) -> Option<Arc<LspClient>> {
    let state = app.try_state::<LspState>()?;
    let guard = state.session.lock().ok()?;
    let s = guard.as_ref()?;
    s.ready.load(Ordering::SeqCst).then(|| s.client.clone())
}

// --------------------------------------------- document hooks (from docs.rs)

pub fn on_open(app: &AppHandle, path: &Path, lang: &str, version: i32, text: &str) {
    if crate::tsls::handles(lang) {
        return crate::tsls::on_open(app, path, version, text);
    }
    if let (true, Some(c)) = (handles(lang), ready_client(app)) {
        let _ = c.did_open(&path_to_uri(path), lang, version, text);
    }
}

pub fn on_change(app: &AppHandle, path: &Path, lang: &str, version: i32, edits: &[TextEdit]) {
    if crate::tsls::handles(lang) {
        return crate::tsls::on_change(app, path, version, edits);
    }
    if let (true, Some(c)) = (handles(lang), ready_client(app)) {
        let _ = c.did_change(&path_to_uri(path), version, edits);
    }
}

pub fn on_change_full(app: &AppHandle, path: &Path, lang: &str, version: i32, text: &str) {
    if crate::tsls::handles(lang) {
        return crate::tsls::on_change_full(app, path, version, text);
    }
    if let (true, Some(c)) = (handles(lang), ready_client(app)) {
        let _ = c.did_change_full(&path_to_uri(path), version, text);
    }
}

pub fn on_save(app: &AppHandle, path: &Path, lang: &str) {
    if crate::tsls::handles(lang) {
        return crate::tsls::on_save(app, path);
    }
    if let (true, Some(c)) = (handles(lang), ready_client(app)) {
        let _ = c.did_save(&path_to_uri(path), None);
    }
}

pub fn on_close(app: &AppHandle, path: &Path, lang: &str) {
    if crate::tsls::handles(lang) {
        return crate::tsls::on_close(app, path);
    }
    if let (true, Some(c)) = (handles(lang), ready_client(app)) {
        let _ = c.did_close(&path_to_uri(path));
    }
}

/// Forward workspace file changes (files Claude/git create, delete or edit
/// while closed) so the server's project model stays current.
pub fn on_fs_change(app: &AppHandle, changes: &[(PathBuf, FileChangeKind)]) {
    crate::tsls::on_fs_change(app, changes);
    let Some(c) = ready_client(app) else { return };
    let relevant: Vec<(String, FileChangeKind)> = changes
        .iter()
        .filter(|(p, _)| {
            p.extension().is_some_and(|e| {
                [
                    "cs",
                    "vb",
                    "csproj",
                    "vbproj",
                    "props",
                    "targets",
                    "editorconfig",
                    "json",
                    "razor",
                    "cshtml",
                ]
                .iter()
                .any(|x| e.eq_ignore_ascii_case(x))
            })
        })
        .map(|(p, k)| (path_to_uri(p), *k))
        .collect();
    if !relevant.is_empty() {
        let _ = c.did_change_watched_files(&relevant);
    }
}

/// Recent language-server stderr (diagnostics / a future Output channel).
#[tauri::command]
pub fn lsp_log(state: State<'_, LspState>) -> Vec<String> {
    match state.session.lock().expect("lsp session").as_ref() {
        Some(s) => {
            let mut log = s.client.stderr_log();
            log.push(format!("[forge] server alive: {}", s.client.is_alive()));
            log
        }
        None => vec!["[forge] no language-server session".into()],
    }
}

// ------------------------------------------------------------ UI requests

/// Generic LSP request from a Monaco provider (completion, hover, ...).
/// Returns `null` while the server isn't ready.
#[tauri::command]
pub async fn lsp_request(
    app: AppHandle,
    method: String,
    params: Value,
    timeout_ms: Option<u64>,
    file: Option<String>,
) -> Result<Value, String> {
    // Route by the file the request concerns: JS/TS files go to the TS server
    // of their root, everything else to Roslyn.
    let uri = file.or_else(|| params["textDocument"]["uri"].as_str().map(str::to_owned));
    let ts_path = uri
        .as_deref()
        .and_then(forge_core::lsp::uri_to_path)
        .filter(|p| forge_core::tsls::is_js_ts_path(p));
    let client = match ts_path {
        Some(p) => crate::tsls::client_for(&app, &p),
        None => ready_client(&app),
    };
    let Some(client) = client else {
        return Ok(Value::Null);
    };
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(5000));
    tauri::async_runtime::spawn_blocking(move || client.request(&method, params, timeout))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

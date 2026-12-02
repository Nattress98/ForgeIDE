//! TypeScript / JavaScript language server host (SLICE-15).
//!
//! Mirrors `lsp.rs` (Roslyn) with the same consent-bar pattern, but keeps one
//! `typescript-language-server` per JS root (nearest `package.json` with
//! `workspaces`, else the top-most `package.json` below the opened folder).
//! Servers start lazily when the first JS/TS document of a root is opened and
//! drive the workspace's own `typescript/lib/tsserver.js` when present.
//!
//! Document hooks are called from `lsp.rs` (which routes by file language);
//! requests arrive through `lsp_request`, which asks [`client_for`] for the
//! server serving the file.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use forge_core::documents::TextEdit;
use forge_core::lsp::{
    FileChangeKind, LspClient, default_client_capabilities, path_to_uri, uri_to_path,
};
use forge_core::tsls;
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::docs::DocState;

/// Language ids (Monaco / document model) served by the TS server.
pub fn handles(language_id: &str) -> bool {
    matches!(
        language_id,
        "typescript" | "javascript" | "typescriptreact" | "javascriptreact"
    )
}

#[derive(Default)]
pub struct TsState {
    sessions: Mutex<HashMap<PathBuf, Arc<Session>>>,
    starting: Mutex<HashSet<PathBuf>>,
    /// Roots waiting for the user's consent.
    pending: Mutex<Vec<PathBuf>>,
    /// The opened folder (boundary for root resolution).
    workspace: Mutex<Option<PathBuf>>,
    status: Mutex<StatusDto>,
    node_missing: AtomicBool,
    /// The user chose "Not now" for this workspace.
    declined: AtomicBool,
    generation: AtomicU64,
}

struct Session {
    client: Arc<LspClient>,
    ready: AtomicBool,
}

/// Payload of the `ts-status` event and `ts_status`.
#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct StatusDto {
    /// `off` | `needsConsent` | `installing` | `starting` | `ready` | `error`.
    state: &'static str,
    message: String,
    server: String,
    version: String,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn emit(app: &AppHandle, state: &'static str, message: impl Into<String>) {
    let dto = StatusDto {
        state,
        message: message.into(),
        server: tsls::SERVER_PACKAGE.into(),
        version: tsls::SERVER_VERSION.into(),
    };
    if let Some(s) = app.try_state::<TsState>() {
        // A server for another root coming up must not flip a working UI back
        // to "starting".
        let any_ready = lock(&s.sessions)
            .values()
            .any(|x| x.ready.load(Ordering::SeqCst));
        if any_ready && matches!(state, "starting" | "installing") {
            return;
        }
        *lock(&s.status) = dto.clone();
    }
    let _ = app.emit("ts-status", dto);
}

fn consent_file(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(crate::lsp::data_dir(app)?.join("consent-tsls.json"))
}

fn tool_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(crate::lsp::data_dir(app)?.join("tsls"))
}

fn has_consent(app: &AppHandle) -> bool {
    let by_file = consent_file(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .is_some_and(|v| v["version"] == tsls::SERVER_VERSION && v["accepted"] == true);
    by_file
        || tool_dir(app)
            .ok()
            .is_some_and(|d| tsls::installed(&d).is_some())
}

/// Stop every server (workspace switch) and forget the pending state.
pub fn stop(app: &AppHandle) {
    let Some(state) = app.try_state::<TsState>() else {
        return;
    };
    state.generation.fetch_add(1, Ordering::SeqCst);
    lock(&state.pending).clear();
    lock(&state.starting).clear();
    *lock(&state.workspace) = None;
    state.node_missing.store(false, Ordering::SeqCst);
    state.declined.store(false, Ordering::SeqCst);
    let old: Vec<Arc<Session>> = lock(&state.sessions).drain().map(|(_, s)| s).collect();
    for s in old {
        s.client.shutdown_and_exit(Duration::from_secs(3));
    }
    emit(app, "off", "");
}

/// Called when a workspace opens: remember the opened folder.
pub fn workspace_opened(app: &AppHandle, root: &Path) {
    if let Some(s) = app.try_state::<TsState>() {
        *lock(&s.workspace) = Some(root.to_path_buf());
    }
}

/// The JS root serving `path`: nearest workspaces `package.json`, else the
/// top-most `package.json` below the opened folder, else the opened folder
/// (or the file's directory when no folder is known).
///
/// Another subsystem (multi-root workspace detection, `roots: [{kind:"node"}]`)
/// can later replace this by consulting its root list first.
fn root_for(app: &AppHandle, path: &Path) -> Option<PathBuf> {
    let boundary = app
        .try_state::<TsState>()
        .and_then(|s| lock(&s.workspace).clone());
    tsls::js_root(path, boundary.as_deref())
        .or_else(|| boundary.filter(|b| path.starts_with(b)))
        .or_else(|| path.parent().map(Path::to_path_buf))
}

fn session_for(app: &AppHandle, path: &Path) -> Option<Arc<Session>> {
    let root = root_for(app, path)?;
    let state = app.try_state::<TsState>()?;
    lock(&state.sessions).get(&root).cloned()
}

/// The ready server for a file (`None` while it is still starting).
pub fn client_for(app: &AppHandle, path: &Path) -> Option<Arc<LspClient>> {
    let s = session_for(app, path)?;
    s.ready.load(Ordering::SeqCst).then(|| s.client.clone())
}

/// Start the server for `path`'s root if needed.
fn ensure(app: &AppHandle, path: &Path) {
    let Some(root) = root_for(app, path) else {
        return;
    };
    let state = app.state::<TsState>();
    if lock(&state.sessions).contains_key(&root) || lock(&state.starting).contains(&root) {
        return;
    }
    if state.node_missing.load(Ordering::SeqCst) || state.declined.load(Ordering::SeqCst) {
        return;
    }
    if !tsls::node_available() {
        state.node_missing.store(true, Ordering::SeqCst);
        emit(
            app,
            "error",
            "Node.js was not found on PATH. Install Node.js (https://nodejs.org) and reopen the folder to enable TypeScript/JavaScript IntelliSense.",
        );
        return;
    }
    if !has_consent(app) {
        let mut pending = lock(&state.pending);
        if !pending.contains(&root) {
            pending.push(root);
        }
        drop(pending);
        emit(
            app,
            "needsConsent",
            "TypeScript IntelliSense needs the TypeScript language server",
        );
        return;
    }
    start(app.clone(), root);
}

fn start(app: AppHandle, root: PathBuf) {
    let state = app.state::<TsState>();
    if !lock(&state.starting).insert(root.clone()) {
        return;
    }
    let generation = state.generation.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        let mut restarts = 0;
        loop {
            match run(&app, &root, generation) {
                Ok(Exit::Replaced) => break,
                Ok(Exit::Crashed) if restarts < 3 => {
                    restarts += 1;
                    emit(
                        &app,
                        "starting",
                        format!(
                            "TypeScript server stopped unexpectedly; restarting ({restarts}/3)..."
                        ),
                    );
                }
                Ok(Exit::Crashed) => {
                    emit(&app, "error", "The TypeScript server keeps stopping");
                    break;
                }
                Err(e) => {
                    emit(&app, "error", e);
                    break;
                }
            }
        }
        lock(&app.state::<TsState>().starting).remove(&root);
    });
}

enum Exit {
    Replaced,
    Crashed,
}

fn run(app: &AppHandle, root: &Path, generation: u64) -> Result<Exit, String> {
    let stale = || app.state::<TsState>().generation.load(Ordering::SeqCst) != generation;
    let dir = tool_dir(app)?;
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cli = match tsls::installed(&dir) {
        Some(c) => c,
        None => {
            emit(
                app,
                "installing",
                "Installing the TypeScript language server from npm (one-time)...",
            );
            tsls::install(&dir)
                .map_err(|e| format!("Could not install the TypeScript server: {e}"))?
        }
    };
    if stale() {
        return Ok(Exit::Replaced);
    }
    emit(
        app,
        "starting",
        format!("Starting the TypeScript server for {name}..."),
    );
    let tsserver = tsls::choose_tsserver(root, &dir);
    let (prog, args) = tsls::launch(&cli);
    let (client, notifications) = LspClient::start(&prog, &args, Some(root), &[])
        .map_err(|e| format!("Could not start the TypeScript server: {e}"))?;
    let init = client.initialize(
        root,
        default_client_capabilities(),
        tsls::initialization_options(&tsserver),
        Duration::from_secs(60),
    );
    if let Err(e) = init {
        let log = client.stderr_log().join("\n");
        return Err(format!("TypeScript server did not initialise: {e}\n{log}"));
    }
    if stale() {
        client.shutdown_and_exit(Duration::from_secs(3));
        return Ok(Exit::Replaced);
    }
    let session = Arc::new(Session {
        client: Arc::new(client),
        ready: AtomicBool::new(false),
    });
    lock(&app.state::<TsState>().sessions).insert(root.to_path_buf(), session.clone());
    sync_open_documents(app, root, &session.client);
    session.ready.store(true, Ordering::SeqCst);
    emit(app, "ready", format!("TypeScript ready ({name})"));

    for n in notifications {
        match n.method.as_str() {
            "textDocument/publishDiagnostics" => {
                let _ = app.emit("lsp-diagnostics", n.params);
            }
            "workspace/diagnostic/refresh" => {
                let _ = app.emit("lsp-refresh", "diagnostics");
            }
            _ => {}
        }
    }
    let state = app.state::<TsState>();
    let mut sessions = lock(&state.sessions);
    if sessions.get(root).is_some_and(|s| Arc::ptr_eq(s, &session)) {
        sessions.remove(root);
        return Ok(Exit::Crashed);
    }
    Ok(Exit::Replaced)
}

/// `didOpen` for every open JS/TS document belonging to `root`.
fn sync_open_documents(app: &AppHandle, root: &Path, client: &LspClient) {
    let docs = app.state::<DocState>();
    for (uri, _lang, version, text) in docs.snapshot_for(handles) {
        let Some(path) = uri_to_path(&uri) else {
            continue;
        };
        let Some(lang) = tsls::lsp_language_id(&path) else {
            continue;
        };
        if root_for(app, &path).as_deref() == Some(root) {
            let _ = client.did_open(&uri, lang, version, &text);
        }
    }
}

// --------------------------------------------- document hooks (from lsp.rs)

pub fn on_open(app: &AppHandle, path: &Path, version: i32, text: &str) {
    ensure(app, path);
    if let (Some(c), Some(lang)) = (client_for(app, path), tsls::lsp_language_id(path)) {
        let _ = c.did_open(&path_to_uri(path), lang, version, text);
    }
}

pub fn on_change(app: &AppHandle, path: &Path, version: i32, edits: &[TextEdit]) {
    if let Some(c) = client_for(app, path) {
        let _ = c.did_change(&path_to_uri(path), version, edits);
    }
}

pub fn on_change_full(app: &AppHandle, path: &Path, version: i32, text: &str) {
    if let Some(c) = client_for(app, path) {
        let _ = c.did_change_full(&path_to_uri(path), version, text);
    }
}

pub fn on_save(app: &AppHandle, path: &Path) {
    if let Some(c) = client_for(app, path) {
        let _ = c.did_save(&path_to_uri(path), None);
    }
}

pub fn on_close(app: &AppHandle, path: &Path) {
    if let Some(c) = client_for(app, path) {
        let _ = c.did_close(&path_to_uri(path));
    }
}

/// Forward changes to JS/TS sources and project files to every ready server.
pub fn on_fs_change(app: &AppHandle, changes: &[(PathBuf, FileChangeKind)]) {
    let Some(state) = app.try_state::<TsState>() else {
        return;
    };
    let sessions: Vec<(PathBuf, Arc<Session>)> = lock(&state.sessions)
        .iter()
        .map(|(r, s)| (r.clone(), s.clone()))
        .collect();
    for (root, s) in sessions {
        if !s.ready.load(Ordering::SeqCst) {
            continue;
        }
        let relevant: Vec<(String, FileChangeKind)> = changes
            .iter()
            .filter(|(p, _)| p.starts_with(&root) && relevant_file(p))
            .map(|(p, k)| (path_to_uri(p), *k))
            .collect();
        if !relevant.is_empty() {
            let _ = s.client.did_change_watched_files(&relevant);
        }
    }
}

fn relevant_file(p: &Path) -> bool {
    if p.components().any(|c| c.as_os_str() == "node_modules") {
        return false;
    }
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    tsls::is_js_ts_path(p)
        || name == "package.json"
        || name.starts_with("tsconfig")
        || name.starts_with("jsconfig")
}

// ------------------------------------------------------------ UI commands

#[tauri::command]
pub fn ts_status(state: State<'_, TsState>) -> StatusDto {
    lock(&state.status).clone()
}

/// Record the user's decision; on acceptance start the waiting roots.
#[tauri::command]
pub fn ts_consent(app: AppHandle, state: State<'_, TsState>, accept: bool) -> Result<(), String> {
    if !accept {
        lock(&state.pending).clear();
        state.declined.store(true, Ordering::SeqCst);
        emit(&app, "off", "TypeScript IntelliSense disabled");
        return Ok(());
    }
    let path = consent_file(&app)?;
    std::fs::create_dir_all(path.parent().expect("has parent")).map_err(|e| e.to_string())?;
    let record = json!({
        "package": tsls::SERVER_PACKAGE,
        "version": tsls::SERVER_VERSION,
        "typescript": tsls::TYPESCRIPT_VERSION,
        "accepted": true,
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&record).expect("json"))
        .map_err(|e| e.to_string())?;
    let roots: Vec<PathBuf> = std::mem::take(&mut *lock(&state.pending));
    for r in roots {
        start(app.clone(), r);
    }
    Ok(())
}

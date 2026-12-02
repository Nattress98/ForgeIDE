//! Open documents and external-change handling (brief §6).
//!
//! The Rust core owns every open buffer (ARCHITECTURE §3.1, D3); Monaco sends
//! incremental edits and is told about disk changes:
//! - clean buffer + disk changed  -> `doc-external` `reloaded` with line-diff
//!   edits the editor applies itself (cursor/scroll preserved);
//! - dirty buffer + disk changed  -> `conflict` (buffer never touched);
//! - file deleted                 -> `deleted` (buffer kept).
//!
//! Change detection = OS watcher + a 2 s reconciliation pass (missed events).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use forge_core::documents::{
    DiskChange, DiskState, DocError, Document, Encoding, LineEnding, Position, Range, TextEdit,
    line_diff_edits,
};
use forge_core::fssync::{
    FsEvent, ReconcileTask, Reconciler, WatcherConfig, WorkspaceWatcher, normalize_path,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

const RECONCILE_INTERVAL: Duration = Duration::from_secs(2);

/// Tauri-managed document state.
#[derive(Default)]
pub struct DocState {
    inner: Arc<Mutex<Inner>>,
    watch: Mutex<Option<Watch>>,
}

#[derive(Default)]
struct Inner {
    next_id: u32,
    docs: HashMap<u32, Document>,
    by_path: HashMap<PathBuf, u32>,
    reconciler: Arc<Mutex<Reconciler>>,
}

struct Watch {
    _watcher: WorkspaceWatcher,
    reconcile: Option<ReconcileTask>,
}

impl DocState {
    /// Current (possibly unsaved) text of every open document, by path.
    pub fn text_overlay(&self) -> HashMap<PathBuf, String> {
        let Ok(inner) = self.inner.lock() else {
            return HashMap::new();
        };
        inner
            .docs
            .values()
            .map(|d| (d.path().to_path_buf(), d.text()))
            .collect()
    }

    /// (uri, language id, version, text) of open documents whose language
    /// matches `f`: used to `didOpen` them once a language server is ready.
    pub fn snapshot_for(&self, f: impl Fn(&str) -> bool) -> Vec<(String, String, i32, String)> {
        let Ok(inner) = self.inner.lock() else {
            return vec![];
        };
        inner
            .docs
            .values()
            .filter(|d| f(d.language_id()))
            .map(|d| {
                (
                    forge_core::lsp::path_to_uri(d.path()),
                    d.language_id().to_string(),
                    d.version(),
                    d.text(),
                )
            })
            .collect()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(t) = self.reconcile.take() {
            t.stop();
        }
    }
}

// ------------------------------------------------------------------ DTOs

/// 0-based line / UTF-16 character edit, as sent by the UI.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct EditDto {
    start_line: u32,
    start_character: u32,
    end_line: u32,
    end_character: u32,
    text: String,
}

impl From<&EditDto> for TextEdit {
    fn from(e: &EditDto) -> Self {
        TextEdit {
            range: Range {
                start: Position::new(e.start_line, e.start_character),
                end: Position::new(e.end_line, e.end_character),
            },
            text: e.text.clone(),
        }
    }
}

impl From<&TextEdit> for EditDto {
    fn from(e: &TextEdit) -> Self {
        EditDto {
            start_line: e.range.start.line,
            start_character: e.range.start.character,
            end_line: e.range.end.line,
            end_character: e.range.end.character,
            text: e.text.clone(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocDto {
    id: u32,
    /// LSP `file:` URI of the document.
    uri: String,
    path: String,
    text: String,
    version: i32,
    language_id: String,
    dirty: bool,
    deleted: bool,
    /// Status-bar labels, e.g. `UTF-8 with BOM` / `CRLF`.
    encoding: &'static str,
    line_ending: &'static str,
}

/// Payload of the `doc-external` event.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ExternalChange {
    id: u32,
    /// `reloaded` | `conflict` | `deleted` | `restored`.
    kind: &'static str,
    version: i32,
    /// For `reloaded`: edits in the editor's current coordinates.
    edits: Vec<EditDto>,
}

/// Payload of the `fs-changed` event (Solution Explorer refresh).
#[derive(Serialize, Clone)]
struct FsChanged {
    /// Paths whose parent directory listing may have changed.
    paths: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveResult {
    saved: bool,
    /// The file changed on disk since we last saw it: resolve first.
    conflict: bool,
    version: i32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloadResult {
    version: i32,
    edits: Vec<EditDto>,
}

// --------------------------------------------------------------- helpers

/// Monaco language id for a path (syntax highlighting only; no C# assumptions
/// elsewhere in the document model).
fn language_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name == "dockerfile" || name.ends_with(".dockerfile") {
        return "dockerfile";
    }
    if ext == "json" && (name.starts_with("tsconfig") || name.starts_with("jsconfig")) {
        return "jsonc"; // tsconfig/jsconfig allow comments
    }
    match ext.as_str() {
        "cs" | "csx" | "cake" => "csharp",
        "fs" | "fsi" | "fsx" => "fsharp",
        "vb" => "vb",
        "razor" | "cshtml" => "razor",
        "csproj" | "vbproj" | "fsproj" | "props" | "targets" | "slnx" | "xml" | "config"
        | "xaml" | "axaml" | "resx" | "nuspec" | "projitems" | "shproj" | "manifest"
        | "runsettings" | "ruleset" => "xml",
        "json" | "json5" => "json",
        "jsonc" => "jsonc",
        "ps1" | "psm1" | "psd1" => "powershell",
        "cmd" | "bat" => "bat",
        "sh" | "bash" => "shell",
        "yml" | "yaml" => "yaml",
        "ini" | "editorconfig" | "gitconfig" => "ini",
        "md" | "markdown" => "markdown",
        "html" | "htm" => "html",
        "css" | "scss" | "less" => "css",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "sql" => "sql",
        _ => "plaintext",
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn with_doc<T>(
    state: &DocState,
    id: u32,
    f: impl FnOnce(&mut Document) -> Result<T, String>,
) -> Result<T, String> {
    let mut inner = state.inner.lock().map_err(err)?;
    let doc = inner
        .docs
        .get_mut(&id)
        .ok_or_else(|| format!("no open document {id}"))?;
    f(doc)
}

// -------------------------------------------------------------- commands

#[tauri::command]
pub fn doc_open(
    app: AppHandle,
    state: State<'_, DocState>,
    path: String,
) -> Result<DocDto, String> {
    let path = normalize_path(Path::new(&path));
    let mut inner = state.inner.lock().map_err(err)?;
    let id = match inner.by_path.get(&path) {
        Some(id) => *id,
        None => {
            let doc = Document::open(&path, language_for(&path)).map_err(err)?;
            inner.next_id += 1;
            let id = inner.next_id;
            inner.docs.insert(id, doc);
            inner.by_path.insert(path.clone(), id);
            inner.reconciler.lock().map_err(err)?.track(&path);
            let d = &inner.docs[&id];
            crate::lsp::on_open(&app, d.path(), d.language_id(), d.version(), &d.text());
            id
        }
    };
    let d = &inner.docs[&id];
    Ok(DocDto {
        id,
        uri: forge_core::lsp::path_to_uri(d.path()),
        path: d.path().display().to_string(),
        text: d.text(),
        version: d.version(),
        language_id: d.language_id().to_string(),
        dirty: d.is_dirty(),
        deleted: matches!(d.disk(), DiskState::Deleted),
        encoding: match d.encoding() {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 with BOM",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Utf16Be => "UTF-16 BE",
        },
        line_ending: match d.line_ending() {
            LineEnding::Lf => "LF",
            LineEnding::CrLf => "CRLF",
        },
    })
}

/// Apply an editor change batch. `expected_len` is the editor's UTF-16
/// length after the change; a mismatch means the buffers drifted and the UI
/// must resync with `doc_set_text`.
#[tauri::command]
pub fn doc_edit(
    app: AppHandle,
    state: State<'_, DocState>,
    id: u32,
    edits: Vec<EditDto>,
    expected_len: usize,
) -> Result<i32, String> {
    with_doc(&state, id, |d| {
        let edits: Vec<TextEdit> = edits.iter().map(Into::into).collect();
        d.apply_edits(&edits).map_err(err)?;
        crate::lsp::on_change(&app, d.path(), d.language_id(), d.version(), &edits);
        if d.len_utf16() != expected_len {
            return Err(format!(
                "desync: core {} vs editor {expected_len}",
                d.len_utf16()
            ));
        }
        Ok(d.version())
    })
}

/// Replace the whole buffer (drift recovery).
#[tauri::command]
pub fn doc_set_text(
    app: AppHandle,
    state: State<'_, DocState>,
    id: u32,
    text: String,
) -> Result<i32, String> {
    with_doc(&state, id, |d| {
        let end = d.char_to_position(usize::MAX);
        let edit = TextEdit {
            range: Range {
                start: Position::default(),
                end,
            },
            text,
        };
        d.apply_edits(&[edit]).map_err(err)?;
        crate::lsp::on_change_full(&app, d.path(), d.language_id(), d.version(), &d.text());
        Ok(d.version())
    })
}

#[tauri::command]
pub fn doc_save(app: AppHandle, state: State<'_, DocState>, id: u32) -> Result<SaveResult, String> {
    with_doc(&state, id, |d| match d.save() {
        Ok(()) => Ok({
            crate::lsp::on_save(&app, d.path(), d.language_id());
            SaveResult {
                saved: true,
                conflict: false,
                version: d.version(),
            }
        }),
        Err(DocError::DiskChanged(_)) => Ok(SaveResult {
            saved: false,
            conflict: true,
            version: d.version(),
        }),
        Err(e) => Err(err(e)),
    })
}

#[tauri::command]
pub fn doc_close(app: AppHandle, state: State<'_, DocState>, id: u32) -> Result<(), String> {
    let mut inner = state.inner.lock().map_err(err)?;
    if let Some(d) = inner.docs.remove(&id) {
        let p = d.path().to_path_buf();
        inner.by_path.remove(&p);
        inner.reconciler.lock().map_err(err)?.untrack(&p);
        crate::lsp::on_close(&app, &p, d.language_id());
    }
    Ok(())
}

/// Disk content for the conflict diff view (`\n` line breaks).
#[tauri::command]
pub fn doc_disk_text(state: State<'_, DocState>, id: u32) -> Result<String, String> {
    let path = with_doc(&state, id, |d| Ok(d.path().to_path_buf()))?;
    let bytes = std::fs::read(&path).map_err(err)?;
    Ok(String::from_utf8_lossy(&bytes)
        .replace("\r\n", "\n")
        .trim_start_matches('\u{feff}')
        .to_string())
}

/// Conflict resolution: discard the buffer and load disk.
#[tauri::command]
pub fn doc_accept_disk(
    app: AppHandle,
    state: State<'_, DocState>,
    id: u32,
) -> Result<ReloadResult, String> {
    with_doc(&state, id, |d| {
        let old = d.text();
        d.accept_disk().map_err(err)?;
        crate::lsp::on_change_full(&app, d.path(), d.language_id(), d.version(), &d.text());
        let edits = line_diff_edits(&old, &d.text())
            .iter()
            .map(Into::into)
            .collect();
        Ok(ReloadResult {
            version: d.version(),
            edits,
        })
    })
}

/// Conflict resolution: keep the buffer (a later save overwrites disk).
#[tauri::command]
pub fn doc_keep_local(state: State<'_, DocState>, id: u32) -> Result<(), String> {
    with_doc(&state, id, |d| d.keep_local().map_err(err))
}

// ---------------------------------------------------------------- watcher

/// (Re)start watching `root`. Replaces any previous workspace watch.
pub fn watch_root(app: &AppHandle, state: &DocState, root: &Path) -> Result<(), String> {
    let (watcher, rx) = WorkspaceWatcher::start(root, WatcherConfig::default()).map_err(err)?;
    let (tx, merged) = channel();
    // Forward watcher events; ends when the watcher is dropped.
    let fwd = tx.clone();
    std::thread::spawn(move || {
        for ev in rx {
            if fwd.send(ev).is_err() {
                break;
            }
        }
    });
    let reconciler = state.inner.lock().map_err(err)?.reconciler.clone();
    let reconcile = ReconcileTask::spawn(reconciler, RECONCILE_INTERVAL, tx);
    let inner = state.inner.clone();
    let app = app.clone();
    std::thread::spawn(move || event_loop(app, inner, merged));
    // Dropping the previous Watch stops its watcher and reconciler, which
    // closes its channel and ends its event loop.
    *state.watch.lock().map_err(err)? = Some(Watch {
        _watcher: watcher,
        reconcile: Some(reconcile),
    });
    Ok(())
}

fn event_loop(app: AppHandle, inner: Arc<Mutex<Inner>>, rx: Receiver<FsEvent>) {
    loop {
        let ev = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(ev) => ev,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        use forge_core::lsp::FileChangeKind as K;
        let changes: Vec<(PathBuf, K)> = match ev {
            FsEvent::Created(p) => vec![(p, K::Created)],
            FsEvent::Modified(p) => vec![(p, K::Changed)],
            FsEvent::Removed(p) => vec![(p, K::Deleted)],
            FsEvent::Renamed { from, to } => vec![(from, K::Deleted), (to, K::Created)],
        };
        crate::lsp::on_fs_change(&app, &changes);
        let paths: Vec<PathBuf> = changes.into_iter().map(|(p, _)| p).collect();
        for p in &paths {
            if let Some(change) = check_open_doc(&app, &inner, p) {
                let _ = app.emit("doc-external", change);
            }
        }
        let _ = app.emit(
            "fs-changed",
            FsChanged {
                paths: paths.iter().map(|p| p.display().to_string()).collect(),
            },
        );
    }
}

fn check_open_doc(
    app: &AppHandle,
    inner: &Arc<Mutex<Inner>>,
    path: &Path,
) -> Option<ExternalChange> {
    let mut inner = inner.lock().ok()?;
    let id = *inner.by_path.get(&normalize_path(path))?;
    let d = inner.docs.get_mut(&id)?;
    let was_deleted = matches!(d.disk(), DiskState::Deleted);
    let old = d.text();
    let change = d.on_disk_changed().ok()?;
    let (kind, edits) = match change {
        DiskChange::Unchanged if was_deleted => ("restored", vec![]),
        DiskChange::Unchanged => return None,
        DiskChange::Reloaded { .. } => (
            {
                crate::lsp::on_change_full(app, d.path(), d.language_id(), d.version(), &d.text());
                "reloaded"
            },
            line_diff_edits(&old, &d.text())
                .iter()
                .map(Into::into)
                .collect(),
        ),
        DiskChange::Conflict { .. } => ("conflict", vec![]),
        DiskChange::Deleted if was_deleted => return None,
        DiskChange::Deleted => ("deleted", vec![]),
    };
    Some(ExternalChange {
        id,
        kind,
        version: d.version(),
        edits,
    })
}

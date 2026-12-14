//! Find / Replace in Files commands (SLICE-10), over `forge_core::textsearch`.

use std::path::{Path, PathBuf};

use forge_core::documents::{Document, Position, Range, TextEdit};
use forge_core::fssync::normalize_path;
use forge_core::textsearch::{self, SearchOptions, SearchResult, SearchScope};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::docs::DocState;
use crate::workspace::HIDDEN_DIRS;

const MATCH_LIMIT: usize = 5000;

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FindRequest {
    query: String,
    match_case: bool,
    whole_word: bool,
    regex: bool,
    /// e.g. `*.cs;*.json` (empty = all files).
    file_patterns: String,
    /// `solution` | `project` | `document` | `open`.
    scope: String,
    /// Workspace root.
    root: String,
    /// The focused document (for `project` / `document`).
    active_path: Option<String>,
    /// Paths of open documents (for `open`).
    open_paths: Vec<String>,
}

impl FindRequest {
    fn options(&self) -> SearchOptions {
        SearchOptions {
            query: self.query.clone(),
            match_case: self.match_case,
            whole_word: self.whole_word,
            regex: self.regex,
            file_patterns: self
                .file_patterns
                .split([';', ','])
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        }
    }

    fn scope(&self) -> SearchScope {
        let skip_dirs = HIDDEN_DIRS.iter().map(|s| s.to_string()).collect();
        let root = PathBuf::from(&self.root);
        match self.scope.as_str() {
            "document" => SearchScope {
                files: self.active_path.iter().map(PathBuf::from).collect(),
                ..Default::default()
            },
            "open" => SearchScope {
                files: self.open_paths.iter().map(PathBuf::from).collect(),
                ..Default::default()
            },
            "project" => {
                let dir = self
                    .active_path
                    .as_deref()
                    .and_then(|p| project_dir(Path::new(p)))
                    .unwrap_or(root);
                SearchScope {
                    dirs: vec![dir],
                    skip_dirs,
                    skip_checkouts: true,
                    ..Default::default()
                }
            }
            _ => SearchScope {
                dirs: vec![root],
                skip_dirs,
                skip_checkouts: true,
                ..Default::default()
            },
        }
    }
}

/// Nearest ancestor directory containing a project file.
fn project_dir(file: &Path) -> Option<PathBuf> {
    let mut dir = file.parent();
    while let Some(d) = dir {
        let has_project = std::fs::read_dir(d).ok()?.flatten().any(|e| {
            e.path().extension().is_some_and(|x| {
                ["csproj", "vbproj", "fsproj"]
                    .iter()
                    .any(|p| x.eq_ignore_ascii_case(p))
            })
        });
        if has_project {
            return Some(d.to_path_buf());
        }
        dir = d.parent();
    }
    None
}

#[tauri::command]
pub async fn find_in_files(
    state: State<'_, DocState>,
    request: FindRequest,
) -> Result<SearchResult, String> {
    let overlay = state.text_overlay();
    tauri::async_runtime::spawn_blocking(move || {
        let lookup = |p: &Path| overlay.get(&normalize_path(p)).cloned();
        textsearch::search(&request.scope(), &request.options(), &lookup, MATCH_LIMIT)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenDocReplace {
    path: String,
    text: String,
    replacements: usize,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceResult {
    /// New text for open documents; the UI applies it so it can be undone.
    open_docs: Vec<OpenDocReplace>,
    /// Closed files rewritten on disk.
    files_changed: usize,
    replacements: usize,
    errors: Vec<String>,
}

/// Replace in every matching file of the scope. Open documents are returned
/// to the UI (applied as undoable edits, left unsaved like Visual Studio);
/// closed files are rewritten through the document model, which preserves
/// their encoding, BOM and line endings.
#[tauri::command]
pub async fn replace_in_files(
    state: State<'_, DocState>,
    request: FindRequest,
    replacement: String,
) -> Result<ReplaceResult, String> {
    let overlay = state.text_overlay();
    tauri::async_runtime::spawn_blocking(move || {
        let opts = request.options();
        textsearch::build_regex(&opts)?;
        let mut result = ReplaceResult::default();
        for path in textsearch::scope_files(&request.scope(), &opts.file_patterns) {
            let key = normalize_path(&path);
            if let Some(text) = overlay.get(&key) {
                let (new, n) = textsearch::replace_text(text, &opts, &replacement)?;
                if n > 0 {
                    result.replacements += n;
                    result.open_docs.push(OpenDocReplace {
                        path: key.display().to_string(),
                        text: new,
                        replacements: n,
                    });
                }
                continue;
            }
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if meta.len() > textsearch::MAX_FILE_BYTES {
                continue;
            }
            let Some(text) = std::fs::read(&path)
                .ok()
                .and_then(|b| textsearch::decode_for_search(&b))
            else {
                continue; // binary or unreadable
            };
            let (_, n) = textsearch::replace_text(&text, &opts, &replacement)?;
            if n == 0 {
                continue;
            }
            match rewrite(&path, &opts, &replacement) {
                Ok(n) => {
                    result.files_changed += 1;
                    result.replacements += n;
                }
                Err(e) => result.errors.push(format!("{}: {e}", path.display())),
            }
        }
        Ok(result)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Open, replace and atomically save a closed file via the document model.
fn rewrite(path: &Path, opts: &SearchOptions, replacement: &str) -> Result<usize, String> {
    let mut doc = Document::open(path, "plaintext").map_err(|e| e.to_string())?;
    let (new, n) = textsearch::replace_text(&doc.text(), opts, replacement)?;
    let end = doc.char_to_position(usize::MAX);
    doc.apply_edits(&[TextEdit {
        range: Range {
            start: Position::default(),
            end,
        },
        text: new,
    }])
    .map_err(|e| e.to_string())?;
    doc.save().map_err(|e| e.to_string())?;
    Ok(n)
}

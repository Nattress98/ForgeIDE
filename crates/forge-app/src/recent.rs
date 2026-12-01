//! Recently opened folders/solutions, persisted in Forge's data directory.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

const MAX_RECENT: usize = 10;

#[derive(Serialize, Deserialize, Clone)]
pub struct Recent {
    pub path: String,
    /// `solution` | `folder`.
    pub kind: String,
}

fn file(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(crate::lsp::data_dir(app)?.join("recent.json"))
}

fn read(app: &AppHandle) -> Vec<Recent> {
    file(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write(app: &AppHandle, list: &[Recent]) {
    if let Ok(p) = file(app) {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(json) = serde_json::to_vec_pretty(list) {
            let _ = std::fs::write(p, json);
        }
    }
}

/// Record a successfully opened workspace (most recent first, deduplicated).
pub fn add(app: &AppHandle, path: &Path) {
    let p = path.display().to_string();
    let kind = if path.is_dir() { "folder" } else { "solution" };
    let mut list = read(app);
    list.retain(|r| !r.path.eq_ignore_ascii_case(&p) && Path::new(&r.path).exists());
    list.insert(
        0,
        Recent {
            path: p,
            kind: kind.into(),
        },
    );
    list.truncate(MAX_RECENT);
    write(app, &list);
}

/// Recent entries that still exist.
#[tauri::command]
pub fn recent_list(app: AppHandle) -> Vec<Recent> {
    let all = read(&app);
    let live: Vec<Recent> = all
        .iter()
        .filter(|r| Path::new(&r.path).exists())
        .cloned()
        .collect();
    if live.len() != all.len() {
        write(&app, &live);
    }
    live
}

#[tauri::command]
pub fn recent_clear(app: AppHandle) {
    write(&app, &[]);
}

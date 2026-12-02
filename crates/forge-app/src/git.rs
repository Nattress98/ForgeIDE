//! Git panel commands (SLICE-11), over `forge_core::git`. Each call shells out
//! to the git CLI on a blocking thread; `root` is the workspace folder.

use std::path::PathBuf;

use forge_core::git::{self, GitStatus};
use serde::Serialize;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

/// Resolve the repository root of a workspace folder.
fn repo(root: String) -> Result<PathBuf, String> {
    git::repo_root(&PathBuf::from(root))
}

#[tauri::command]
pub async fn git_status(root: String) -> Result<GitStatus, String> {
    blocking(move || Ok(git::status(&PathBuf::from(root)))).await
}

#[tauri::command]
pub async fn git_show_head(root: String, path: String) -> Result<String, String> {
    blocking(move || Ok(git::show_head(&repo(root)?, &path))).await
}

#[tauri::command]
pub async fn git_stage(root: String, paths: Vec<String>) -> Result<(), String> {
    blocking(move || git::stage(&repo(root)?, &paths)).await
}

#[tauri::command]
pub async fn git_unstage(root: String, paths: Vec<String>) -> Result<(), String> {
    blocking(move || git::unstage(&repo(root)?, &paths)).await
}

#[tauri::command]
pub async fn git_commit(root: String, message: String) -> Result<(), String> {
    blocking(move || git::commit(&repo(root)?, &message)).await
}

#[derive(Serialize)]
pub struct Branches {
    names: Vec<String>,
    current: Option<String>,
}

#[tauri::command]
pub async fn git_branches(root: String) -> Result<Branches, String> {
    blocking(move || git::branches(&repo(root)?).map(|(names, current)| Branches { names, current })).await
}

#[tauri::command]
pub async fn git_switch(root: String, name: String) -> Result<(), String> {
    blocking(move || git::switch_branch(&repo(root)?, &name)).await
}

#[tauri::command]
pub async fn git_pull(root: String) -> Result<String, String> {
    blocking(move || git::pull(&repo(root)?)).await
}

#[tauri::command]
pub async fn git_push(root: String) -> Result<String, String> {
    blocking(move || git::push(&repo(root)?)).await
}

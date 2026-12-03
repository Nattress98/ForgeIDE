//! Node / npm integration commands: package and script discovery, and
//! running a script in an integrated-terminal session (so dev servers and
//! TTY-aware tools such as Turbo behave as in a normal shell).

use std::path::PathBuf;

use forge_core::nodepkg::{self, PackageManager};
use forge_core::term::{TerminalProfile, find_on_path};
use serde::Serialize;
use tauri::State;
use tauri::ipc::{Channel, InvokeResponseBody};

use crate::terminal::{Opened, TermState, attach_session};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptDto {
    name: String,
    command: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageDto {
    dir: String,
    name: String,
    manager: &'static str,
    scripts: Vec<ScriptDto>,
    is_root: bool,
    is_workspace_root: bool,
    hints: Vec<String>,
    /// Likely dev-server URL for browser debugging.
    dev_url: &'static str,
}

/// Packages (with scripts) under the open folder.
#[tauri::command]
pub async fn node_packages(root: String) -> Result<Vec<PackageDto>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        nodepkg::discover(&PathBuf::from(root))
            .into_iter()
            .map(|p| PackageDto {
                dev_url: forge_core::jsdebug::default_dev_url(&p.hints),
                dir: p.dir.to_string_lossy().into_owned(),
                name: p.name,
                manager: p.manager.name(),
                scripts: p
                    .scripts
                    .into_iter()
                    .map(|s| ScriptDto {
                        name: s.name,
                        command: s.command,
                    })
                    .collect(),
                is_root: p.is_root,
                is_workspace_root: p.is_workspace_root,
                hints: p.hints,
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

/// The terminal profile that runs `<manager> run <script>`.
fn script_profile(manager: PackageManager, script: &str) -> TerminalProfile {
    let line = format!("{} run {script}", manager.name());
    #[cfg(windows)]
    {
        TerminalProfile::Command {
            program: std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into()),
            args: vec!["/d".into(), "/s".into(), "/c".into(), line],
            env: vec![],
        }
    }
    #[cfg(not(windows))]
    {
        TerminalProfile::Command {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), line],
            env: vec![],
        }
    }
}

/// Run a package script in a new terminal session.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // each arg is a field of the JS invoke payload
pub fn term_open_script(
    state: State<'_, TermState>,
    dir: String,
    manager: String,
    script: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<Opened, String> {
    if !nodepkg::is_safe_script_name(&script) {
        return Err(format!("unsupported script name: {script}"));
    }
    let manager = match manager.as_str() {
        "pnpm" => PackageManager::Pnpm,
        "yarn" => PackageManager::Yarn,
        "bun" => PackageManager::Bun,
        _ => PackageManager::Npm,
    };
    if find_on_path(manager.name()).is_none() {
        return Err(format!(
            "`{}` was not found on PATH. Install Node.js (npm) or the package manager this project uses.",
            manager.name()
        ));
    }
    attach_session(
        &state,
        script_profile(manager, &script),
        &PathBuf::from(dir),
        cols,
        rows,
        on_data,
    )
}

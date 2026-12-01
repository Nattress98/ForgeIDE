//! Roslyn language server (`roslyn-language-server` dotnet tool) specifics:
//! pinned install, launch arguments and the custom protocol messages.
//!
//! The server is never bundled (decision D4): it is installed at runtime from
//! nuget.org with `dotnet tool install --tool-path`, and always launched with
//! telemetry off.
//!
//! Custom protocol reference:
//! <https://raw.githubusercontent.com/dotnet/vscode-csharp/main/src/lsptoolshost/server/roslynProtocol.ts>

use crate::lsp::{
    LspClient, LspError, MessageKind, ResponseError, ServerNotification, ServerRequestHandler,
    path_to_uri,
};
use crate::proc_tree;
use serde_json::{Value, json};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

/// The pinned tool version (verified on nuget.org).
pub const PINNED_VERSION: &str = "5.13.0-1.26514.10";
/// NuGet package id / tool command name.
pub const PACKAGE_ID: &str = "roslyn-language-server";

/// Client-to-server notification: `{ "solution": uri }`.
pub const METHOD_SOLUTION_OPEN: &str = "solution/open";
/// Client-to-server notification: `{ "projects": [uri] }`.
pub const METHOD_PROJECT_OPEN: &str = "project/open";
/// Server-to-client notification (no params): initial project load finished.
pub const METHOD_PROJECT_INIT_COMPLETE: &str = "workspace/projectInitializationComplete";
/// Client-to-server request `{ "projectFilePaths": [path] }` -> `{ "success": bool }`.
pub const METHOD_RESTORE: &str = "workspace/_roslyn_restore";
/// Client-to-server request (no params) -> `string[]` of restorable project paths.
pub const METHOD_RESTORABLE_PROJECTS: &str = "workspace/_roslyn_restorableProjects";
/// Server "project needs restore" message carrying `{ "projectFilePaths": [path] }`
/// (the `ProjectNeedsRestoreName` shape in `roslynProtocol.ts`). UNCONFIRMED:
/// `roslynProtocol.ts` defines the params interface but no method constant, and
/// the string does not occur in the 5.13.0 server binaries, so the standalone
/// server probably never sends it (it only logs "Project {0} has unresolved
/// dependencies"). We accept it, for future versions, as a notification or a
/// request; use [`restorable_projects`] to poll instead.
pub const METHOD_PROJECT_NEEDS_RESTORE: &str = "workspace/_roslyn_projectNeedsRestore";

/// Environment for both `dotnet tool install` and the server: telemetry
/// opt-out, no first-run noise, and the shared daemon exits right after the
/// last client disconnects.
pub fn dotnet_env() -> Vec<(String, String)> {
    [
        ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
        ("DOTNET_NOLOGO", "1"),
        ("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1"),
        ("DOTNET_GENERATE_ASPNET_CERTIFICATE", "false"),
        ("DOTNET_ADD_GLOBAL_TOOLS_TO_PATH", "0"),
        ("ROSLYN_LANGUAGE_SERVER_DAEMON_KEEPALIVE", "0"),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect()
}

fn shim_candidates(tool_dir: &Path) -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![
            tool_dir.join(format!("{PACKAGE_ID}.exe")),
            tool_dir.join(format!("{PACKAGE_ID}.cmd")),
        ]
    } else {
        vec![tool_dir.join(PACKAGE_ID)]
    }
}

/// Path of the executable if the pinned version is installed in `tool_dir`.
pub fn installed(tool_dir: &Path) -> Option<PathBuf> {
    if !tool_dir
        .join(".store")
        .join(PACKAGE_ID)
        .join(PINNED_VERSION)
        .is_dir()
    {
        return None;
    }
    shim_candidates(tool_dir).into_iter().find(|p| p.is_file())
}

fn run_dotnet(args: &[&str]) -> io::Result<()> {
    let mut cmd = Command::new("dotnet");
    cmd.args(args).envs(dotnet_env());
    proc_tree::prepare(&mut cmd);
    let out = cmd.output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "dotnet {} failed ({}):\n{}{}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )))
    }
}

/// Install the pinned server into `tool_dir` (`--tool-path`, never global)
/// unless it is already there; returns the executable path. A different
/// installed version is uninstalled first.
pub fn install(tool_dir: &Path) -> io::Result<PathBuf> {
    if let Some(p) = installed(tool_dir) {
        return Ok(p);
    }
    let dir = tool_dir.to_string_lossy();
    if tool_dir.join(".store").join(PACKAGE_ID).is_dir() {
        run_dotnet(&["tool", "uninstall", PACKAGE_ID, "--tool-path", &dir])?;
    }
    std::fs::create_dir_all(tool_dir)?;
    run_dotnet(&[
        "tool",
        "install",
        PACKAGE_ID,
        "--version",
        PINNED_VERSION,
        "--tool-path",
        &dir,
    ])?;
    installed(tool_dir).ok_or_else(|| {
        io::Error::other("dotnet tool install succeeded but the executable was not found")
    })
}

/// The .NET Framework BuildHost that Roslyn uses for legacy (non-SDK) projects
/// cannot start from a path near MAX_PATH: the CLR fails on its `.exe.config`
/// with `CLR error: 8007007a` (ERROR_INSUFFICIENT_BUFFER). The tool store layout
/// alone adds ~170 characters, so on Windows the server payload is mirrored
/// (hard links, falling back to copies) into `<tool_dir>\s\<version>` and
/// launched from there. Returns that executable, or `None` if mirroring is not
/// needed (non-Windows) or failed (the caller falls back to the shim).
pub fn short_path_exe(tool_dir: &Path) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let exe_name = format!("{PACKAGE_ID}.exe");
    let mirrors = tool_dir.join("s");
    let dest = mirrors.join(PINNED_VERSION);
    if dest.join(&exe_name).is_file() {
        return Some(dest.join(exe_name));
    }
    let payload = find_dir_with(
        &tool_dir
            .join(".store")
            .join(PACKAGE_ID)
            .join(PINNED_VERSION),
        &exe_name,
        6,
    )?;
    // Drop mirrors of other versions and any half-finished attempt.
    if let Ok(rd) = std::fs::read_dir(&mirrors) {
        for e in rd.flatten() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    let tmp = mirrors.join(format!("{PINNED_VERSION}.tmp"));
    mirror_tree(&payload, &tmp).ok()?;
    std::fs::rename(&tmp, &dest).ok()?;
    dest.join(&exe_name).is_file().then(|| dest.join(exe_name))
}

fn find_dir_with(dir: &Path, file: &str, depth: u32) -> Option<PathBuf> {
    if dir.join(file).is_file() {
        return Some(dir.to_path_buf());
    }
    if depth == 0 {
        return None;
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .find_map(|e| find_dir_with(&e.path(), file, depth - 1))
}

fn mirror_tree(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type()?.is_dir() {
            mirror_tree(&src, &dst)?;
        } else if std::fs::hard_link(&src, &dst).is_err() {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Server command line. Flags verified against `roslyn-language-server
/// --help` (5.13.0-1.26514.10): `--stdio`, `--telemetryLevel off` (mandatory),
/// `--logLevel`, `--extensionLogDirectory`, `--clientProcessId`.
pub fn launch_args(log_dir: &Path) -> Vec<String> {
    vec![
        "--stdio".into(),
        "--telemetryLevel".into(),
        "off".into(),
        "--logLevel".into(),
        "Information".into(),
        "--extensionLogDirectory".into(),
        log_dir.to_string_lossy().into_owned(),
        "--clientProcessId".into(),
        std::process::id().to_string(),
    ]
}

/// Tell the server which solution to load (`solution/open`).
pub fn open_solution(client: &LspClient, solution: &Path) -> Result<(), LspError> {
    client.notify(
        METHOD_SOLUTION_OPEN,
        json!({ "solution": path_to_uri(solution) }),
    )
}

/// Tell the server which projects to load (`project/open`).
pub fn open_projects(client: &LspClient, projects: &[PathBuf]) -> Result<(), LspError> {
    let uris: Vec<String> = projects.iter().map(|p| path_to_uri(p)).collect();
    client.notify(METHOD_PROJECT_OPEN, json!({ "projects": uris }))
}

/// Ask which loaded projects can be restored (`workspace/_roslyn_restorableProjects`).
pub fn restorable_projects(client: &LspClient, timeout: Duration) -> Result<Vec<String>, LspError> {
    let v = client.request(METHOD_RESTORABLE_PROJECTS, Value::Null, timeout)?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

/// Ask the server to restore projects itself (`workspace/_roslyn_restore`;
/// empty list means all). Returns the server's `success` flag.
pub fn restore(
    client: &LspClient,
    projects: &[String],
    timeout: Duration,
) -> Result<bool, LspError> {
    let v = client.request(
        METHOD_RESTORE,
        json!({ "projectFilePaths": projects }),
        timeout,
    )?;
    Ok(v["success"].as_bool().unwrap_or(false))
}

/// Roslyn-specific events extracted from the generic message stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoslynEvent {
    /// `workspace/projectInitializationComplete`.
    ProjectInitializationComplete,
    /// Some projects need `dotnet restore`; run it, then tell the server
    /// (for example by re-sending `solution/open` or `workspace/didChangeWatchedFiles`
    /// for `project.assets.json`, or call [`restore`]).
    ProjectsNeedRestore(Vec<String>),
}

/// Recognise Roslyn events in a [`ServerNotification`].
pub fn classify(n: &ServerNotification) -> Option<RoslynEvent> {
    match (n.method.as_str(), n.kind) {
        (METHOD_PROJECT_INIT_COMPLETE, MessageKind::Notification) => {
            Some(RoslynEvent::ProjectInitializationComplete)
        }
        (METHOD_PROJECT_NEEDS_RESTORE, _) => Some(RoslynEvent::ProjectsNeedRestore(
            n.params["projectFilePaths"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
        )),
        _ => None,
    }
}

/// Server-request handler that acknowledges the "project needs restore"
/// request with success; everything else falls through to the defaults.
struct RoslynHandler;

impl ServerRequestHandler for RoslynHandler {
    fn handle(&self, method: &str, _params: &Value) -> Option<Result<Value, ResponseError>> {
        (method == METHOD_PROJECT_NEEDS_RESTORE).then_some(Ok(Value::Null))
    }
}

/// Install the Roslyn request handler on a freshly started client (call
/// before `initialize`).
pub fn configure(client: &LspClient) {
    client.set_request_handler(Arc::new(RoslynHandler));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_args_have_mandatory_flags() {
        let a = launch_args(Path::new("/tmp/logs"));
        assert!(a.contains(&"--stdio".to_string()));
        let i = a.iter().position(|x| x == "--telemetryLevel").unwrap();
        assert_eq!(a[i + 1], "off");
        assert!(a.contains(&"--logLevel".to_string()));
        let i = a
            .iter()
            .position(|x| x == "--extensionLogDirectory")
            .unwrap();
        assert_eq!(a[i + 1], "/tmp/logs");
    }

    #[test]
    fn env_opts_out_of_telemetry() {
        let e = dotnet_env();
        assert!(e.contains(&("DOTNET_CLI_TELEMETRY_OPTOUT".into(), "1".into())));
    }

    #[test]
    fn not_installed_in_empty_dir() {
        let d = tempfile::tempdir().unwrap();
        assert!(installed(d.path()).is_none());
    }

    #[test]
    fn installed_detects_pinned_layout() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(
            d.path()
                .join(".store")
                .join(PACKAGE_ID)
                .join(PINNED_VERSION),
        )
        .unwrap();
        assert!(installed(d.path()).is_none(), "no shim yet");
        let shim = shim_candidates(d.path()).remove(0);
        std::fs::write(&shim, "").unwrap();
        assert_eq!(installed(d.path()), Some(shim));
    }

    #[test]
    fn classify_events() {
        let n = |m: &str, k, p: Value| ServerNotification {
            kind: k,
            method: m.into(),
            params: p,
        };
        assert_eq!(
            classify(&n(
                METHOD_PROJECT_INIT_COMPLETE,
                MessageKind::Notification,
                Value::Null
            )),
            Some(RoslynEvent::ProjectInitializationComplete)
        );
        assert_eq!(
            classify(&n(
                METHOD_PROJECT_NEEDS_RESTORE,
                MessageKind::Request,
                json!({"projectFilePaths":["/a.csproj"]})
            )),
            Some(RoslynEvent::ProjectsNeedRestore(vec!["/a.csproj".into()]))
        );
        assert_eq!(
            classify(&n(
                "window/logMessage",
                MessageKind::Notification,
                Value::Null
            )),
            None
        );
    }

    #[test]
    fn needs_restore_request_gets_success() {
        let h = RoslynHandler;
        assert!(matches!(
            h.handle(METHOD_PROJECT_NEEDS_RESTORE, &Value::Null),
            Some(Ok(Value::Null))
        ));
        assert!(h.handle("other", &Value::Null).is_none());
    }
}

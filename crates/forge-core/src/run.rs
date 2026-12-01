//! Running a project with `dotnet run`, streaming its output.
//!
//! Console apps end on their own; ASP.NET Core apps run until
//! [`RunHandle::stop`] kills the process tree. Launch profiles come from
//! [`crate::launch_settings`].

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::build::{BuildError, process_env};
use crate::diagnostics::{Diagnostic, LiveParser};
use crate::proc_tree::{self, Running};

pub use crate::launch_settings::{LaunchProfile, read_profiles};

/// A request to run a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRequest {
    /// Project file to run.
    pub project: PathBuf,
    /// Build configuration (`Debug` by default).
    pub configuration: String,
    /// Target framework for multi-targeted projects.
    pub framework: Option<String>,
    /// Launch profile name; `None` passes `--no-launch-profile`.
    pub launch_profile: Option<String>,
    /// Skip the build (`--no-build`).
    pub no_build: bool,
    /// Arguments for the program (after `--`).
    pub args: Vec<String>,
    /// Extra environment variables for the program.
    pub env: Vec<(String, String)>,
}

impl RunRequest {
    /// A `Debug` request with no profile, extra args or environment.
    pub fn new(project: impl Into<PathBuf>) -> RunRequest {
        RunRequest {
            project: project.into(),
            configuration: "Debug".to_string(),
            framework: None,
            launch_profile: None,
            no_build: false,
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// Arguments for `dotnet` (without the program name). Pure.
pub fn run_args(request: &RunRequest) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![
        "run".into(),
        "--project".into(),
        request.project.clone().into_os_string(),
        "-c".into(),
        request.configuration.clone().into(),
    ];
    if let Some(f) = &request.framework {
        a.push("-f".into());
        a.push(f.into());
    }
    match &request.launch_profile {
        Some(p) => {
            a.push("--launch-profile".into());
            a.push(p.into());
        }
        None => a.push("--no-launch-profile".into()),
    }
    if request.no_build {
        a.push("--no-build".into());
    }
    if !request.args.is_empty() {
        a.push("--".into());
        a.extend(request.args.iter().map(OsString::from));
    }
    a
}

/// Something streamed from a running program.
#[derive(Debug, Clone)]
pub enum RunEvent {
    /// One stdout/stderr line (build output included when `dotnet run` builds).
    Output(String),
    /// A build diagnostic seen live (de-duplicated).
    Diagnostic(Diagnostic),
    /// The process ended. Always the last event.
    Exited {
        /// Exit code (`None` if killed by a signal).
        exit_code: Option<i32>,
        /// It ended because of [`RunHandle::stop`].
        stopped: bool,
    },
}

/// A running program.
pub struct RunHandle {
    running: Running,
    events: Receiver<RunEvent>,
}

impl RunHandle {
    /// Receiver of [`RunEvent`]s; ends with `Exited`.
    pub fn events(&self) -> &Receiver<RunEvent> {
        &self.events
    }

    /// OS process id of the `dotnet run` process.
    pub fn pid(&self) -> u32 {
        self.running.pid
    }

    /// Kill the whole process tree (`dotnet run` and the program it started).
    pub fn stop(&self) {
        self.running.kill();
    }

    /// A [`crate::build::Canceller`] that stops this run from another thread.
    pub fn canceller(&self) -> crate::build::Canceller {
        crate::build::Canceller(self.running.clone())
    }
}

/// Start `dotnet run` for `request`.
pub fn start_run(request: &RunRequest) -> Result<RunHandle, BuildError> {
    let mut cmd = Command::new("dotnet");
    cmd.args(run_args(request)).envs(process_env());
    cmd.envs(request.env.iter().map(|(k, v)| (k, v)));
    if let Some(dir) = request
        .project
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
    {
        cmd.current_dir(dir);
    }
    let (tx, rx) = mpsc::channel();
    let live = Arc::new(Mutex::new(LiveParser::new()));
    let tx_line = Mutex::new(tx.clone());
    let on_line = move |text: String| {
        let diag = live.lock().unwrap_or_else(|e| e.into_inner()).feed(&text);
        let tx = tx_line.lock().unwrap_or_else(|e| e.into_inner());
        let _ = tx.send(RunEvent::Output(text));
        if let Some(d) = diag {
            let _ = tx.send(RunEvent::Diagnostic(d));
        }
    };
    let on_exit = move |exit_code, stopped| {
        let _ = tx.send(RunEvent::Exited { exit_code, stopped });
    };
    let running = proc_tree::spawn_streaming(&mut cmd, on_line, on_exit)?;
    Ok(RunHandle {
        running,
        events: rx,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(r: &RunRequest) -> Vec<String> {
        run_args(r)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn default_args() {
        let a = s(&RunRequest::new("p/a.csproj"));
        assert_eq!(
            a,
            [
                "run",
                "--project",
                "p/a.csproj",
                "-c",
                "Debug",
                "--no-launch-profile"
            ]
        );
    }

    #[test]
    fn profile_no_build_and_program_args() {
        let mut r = RunRequest::new("a.csproj");
        r.launch_profile = Some("https".into());
        r.no_build = true;
        r.framework = Some("net10.0".into());
        r.args = vec!["x".into(), "--y".into()];
        let a = s(&r);
        assert!(a.windows(2).any(|w| w == ["--launch-profile", "https"]));
        assert!(!a.contains(&"--no-launch-profile".to_string()));
        assert!(a.contains(&"--no-build".to_string()));
        assert_eq!(&a[a.len() - 3..], ["--", "x", "--y"]);
    }
}

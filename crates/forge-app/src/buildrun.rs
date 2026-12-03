//! Build and run commands (brief §7). Output and diagnostics stream to the UI
//! over a Tauri `Channel`; builds/runs can be cancelled from another call.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use forge_core::build::{
    BuildEvent, BuildRequest, BuildVerb, Canceller, MsBuildChoice, select_msbuild_with_reason,
    start_build_with_reason,
};
use forge_core::diagnostics::Diagnostic;
use forge_core::launch_settings::read_profiles;
use forge_core::project::read_project_static;
use forge_core::run::{RunEvent, RunRequest, start_run};
use forge_core::run_profiles;
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

use crate::workspace;

/// Running builds and programs, by id, for cancellation.
#[derive(Default)]
pub struct ProcState {
    next: AtomicU32,
    active: Mutex<HashMap<u32, Canceller>>,
}

impl ProcState {
    /// Cancel every build/run (workspace switch).
    pub fn cancel_all(&self) {
        let all: Vec<Canceller> = self
            .active
            .lock()
            .expect("proc lock")
            .drain()
            .map(|(_, c)| c)
            .collect();
        for c in all {
            c.cancel();
        }
    }

    /// Cancel the given builds/runs; unknown ids are ignored.
    pub fn cancel_many(&self, ids: &[u32]) {
        let cs: Vec<Canceller> = {
            let mut active = self.active.lock().expect("proc lock");
            ids.iter().filter_map(|i| active.remove(i)).collect()
        };
        for c in cs {
            c.cancel();
        }
    }

    /// Number of tracked builds/runs.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.active.lock().expect("proc lock").len()
    }

    pub(crate) fn add(&self, c: Canceller) -> u32 {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.active.lock().expect("proc lock").insert(id, c);
        id
    }
}

/// Event streamed to the UI.
#[derive(Serialize, Clone)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProcEvent {
    Output {
        line: String,
    },
    Diagnostic {
        diagnostic: Diagnostic,
    },
    BuildFinished {
        success: bool,
        exit_code: Option<i32>,
        diagnostics: Vec<Diagnostic>,
        duration_ms: u64,
        cancelled: bool,
    },
    Exited {
        exit_code: Option<i32>,
        stopped: bool,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    id: u32,
    /// Which MSBuild runs and why (shown in the Output panel; D8).
    msbuild: String,
    reason: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchProfileDto {
    name: String,
    command_name: Option<String>,
    application_url: Option<String>,
}

fn describe(choice: &MsBuildChoice) -> String {
    match choice {
        MsBuildChoice::Dotnet => "dotnet (.NET SDK)".into(),
        MsBuildChoice::VsMsBuild(p) => format!("Visual Studio MSBuild ({})", p.display()),
    }
}

fn is_project(p: &Path) -> bool {
    p.extension().is_some_and(|e| {
        ["csproj", "vbproj", "fsproj"]
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    })
}

#[tauri::command]
pub fn build_start(
    state: State<'_, ProcState>,
    target: String,
    verb: String,
    configuration: String,
    on_event: Channel<ProcEvent>,
) -> Result<Started, String> {
    let verb = match verb.as_str() {
        "build" => BuildVerb::Build,
        "rebuild" => BuildVerb::Rebuild,
        "clean" => BuildVerb::Clean,
        "restore" => BuildVerb::Restore,
        other => return Err(format!("unknown build verb {other}")),
    };
    let target = PathBuf::from(target);
    let mut req = BuildRequest::new(&target, verb);
    req.configuration = configuration;
    // Static info lets D8 pick VS MSBuild for single legacy projects. Solutions
    // currently always use the SDK (see TICKETS: per-project choice for sln).
    let info = if is_project(&target) {
        read_project_static(&target).ok()
    } else {
        None
    };
    let (choice, reason) = select_msbuild_with_reason(&req, workspace::toolchain(), info.as_ref());
    let handle = start_build_with_reason(&req, &choice, &reason).map_err(|e| e.to_string())?;
    let id = state.add(handle.canceller());
    std::thread::spawn(move || {
        for ev in handle.events() {
            let dto = match ev {
                BuildEvent::Output(line) => ProcEvent::Output { line },
                BuildEvent::Diagnostic(diagnostic) => ProcEvent::Diagnostic { diagnostic },
                BuildEvent::Finished(o) => ProcEvent::BuildFinished {
                    success: o.success,
                    exit_code: o.exit_code,
                    diagnostics: o.diagnostics,
                    duration_ms: o.duration.as_millis() as u64,
                    cancelled: o.cancelled,
                },
            };
            let last = matches!(dto, ProcEvent::BuildFinished { .. });
            if on_event.send(dto).is_err() || last {
                break;
            }
        }
    });
    Ok(Started {
        id,
        msbuild: describe(&choice),
        reason,
    })
}

#[tauri::command]
pub fn run_start(
    state: State<'_, ProcState>,
    project: String,
    configuration: String,
    launch_profile: Option<String>,
    on_event: Channel<ProcEvent>,
) -> Result<u32, String> {
    let mut req = RunRequest::new(&project);
    req.configuration = configuration;
    req.launch_profile = launch_profile;
    let handle = start_run(&req).map_err(|e| e.to_string())?;
    let id = state.add(handle.canceller());
    std::thread::spawn(move || {
        for ev in handle.events() {
            let dto = match ev {
                RunEvent::Output(line) => ProcEvent::Output { line },
                RunEvent::Diagnostic(diagnostic) => ProcEvent::Diagnostic { diagnostic },
                RunEvent::Exited { exit_code, stopped } => ProcEvent::Exited { exit_code, stopped },
            };
            let last = matches!(dto, ProcEvent::Exited { .. });
            if on_event.send(dto).is_err() || last {
                break;
            }
        }
    });
    Ok(id)
}

/// Cancel a build or stop a run (whole process tree).
#[tauri::command]
pub fn proc_cancel(state: State<'_, ProcState>, id: u32) {
    if let Some(c) = state.active.lock().expect("proc lock").remove(&id) {
        c.cancel();
    }
}

/// Stop several runs at once (all processes of a run profile).
#[tauri::command]
pub fn proc_cancel_many(state: State<'_, ProcState>, ids: Vec<u32>) {
    state.cancel_many(&ids);
}

/// Run profiles of a workspace (`.forge/run-profiles.json`).
#[tauri::command]
pub fn run_profiles_load(root: String) -> Result<run_profiles::RunProfiles, String> {
    run_profiles::load(Path::new(&root))
}

/// Save the run profiles of a workspace.
#[tauri::command]
pub fn run_profiles_save(root: String, profiles: run_profiles::RunProfiles) -> Result<(), String> {
    run_profiles::save(Path::new(&root), &profiles)
}

/// Which of `projects` can be started with `dotnet run`.
#[tauri::command]
pub async fn runnable_projects(projects: Vec<String>) -> Vec<String> {
    tauri::async_runtime::spawn_blocking(move || {
        projects
            .into_iter()
            .filter(|p| run_profiles::is_runnable_dotnet(Path::new(p)))
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// Launch profiles from `Properties/launchSettings.json` (empty if none).
#[tauri::command]
pub fn launch_profiles(project: String) -> Vec<LaunchProfileDto> {
    read_profiles(Path::new(&project))
        .unwrap_or_default()
        .into_iter()
        .map(|p| LaunchProfileDto {
            name: p.name,
            command_name: p.command_name,
            application_url: p.application_url,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_many_runs_with_independent_stop() {
        let state = ProcState::default();
        let mut ids = Vec::new();
        for n in 0..3 {
            // The project does not exist: `dotnet run` fails fast, which is
            // fine, only the bookkeeping is under test. Skip without dotnet.
            let Ok(h) = start_run(&RunRequest::new(format!("does-not-exist-{n}.csproj"))) else {
                return;
            };
            ids.push(state.add(h.canceller()));
        }
        assert_eq!(state.len(), 3);
        assert!(ids.windows(2).all(|w| w[0] != w[1]));
        state.cancel_many(&ids[..2]);
        assert_eq!(state.len(), 1);
        state.cancel_many(&[ids[0], 999]); // already stopped / unknown: ignored
        assert_eq!(state.len(), 1);
        state.cancel_all();
        assert_eq!(state.len(), 0);
    }
}

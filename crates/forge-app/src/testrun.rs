//! Test discovery and `dotnet test` commands (brief section 9). Console output
//! and TRX results stream to the UI over a `Channel`; cancellation reuses
//! `proc_cancel` from the build runner.

use std::path::PathBuf;

use forge_core::testing::{
    TestEvent, TestProject, TestRequest, TestResult, discover_test_projects, start_tests,
};
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

use crate::buildrun::ProcState;

#[derive(Serialize, Clone)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TestRunEvent {
    Output {
        line: String,
    },
    Finished {
        exit_code: Option<i32>,
        cancelled: bool,
        duration_ms: u64,
        results: Vec<TestResult>,
        errors: Vec<String>,
    },
}

#[tauri::command]
pub async fn test_discover(root: String) -> Result<Vec<TestProject>, String> {
    tauri::async_runtime::spawn_blocking(move || discover_test_projects(&PathBuf::from(root)))
        .await
        .map_err(|e| e.to_string())
}

/// Tests found in a project's sources (no build needed).
#[tauri::command]
pub async fn test_list(project: String) -> Result<Vec<forge_core::testscan::TestCase>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        forge_core::testscan::list_tests(&PathBuf::from(project))
    })
    .await
    .map_err(|e| e.to_string())
}

/// Start `dotnet test` on a solution or test project; returns the cancel id.
#[tauri::command]
pub fn test_start(
    state: State<'_, ProcState>,
    target: String,
    configuration: String,
    filter: Option<String>,
    on_event: Channel<TestRunEvent>,
) -> Result<u32, String> {
    let req = TestRequest {
        target: PathBuf::from(target),
        configuration,
        filter: filter.filter(|f| !f.trim().is_empty()),
    };
    let handle = start_tests(&req).map_err(|e| e.to_string())?;
    let id = state.add(handle.canceller());
    std::thread::spawn(move || {
        for ev in handle.events() {
            let (dto, last) = match ev {
                TestEvent::Output(line) => (TestRunEvent::Output { line }, false),
                TestEvent::Finished(o) => (
                    TestRunEvent::Finished {
                        exit_code: o.exit_code,
                        cancelled: o.cancelled,
                        duration_ms: o.duration.as_millis() as u64,
                        results: o.results,
                        errors: o.errors,
                    },
                    true,
                ),
            };
            if on_event.send(dto).is_err() || last {
                break;
            }
        }
    });
    Ok(id)
}

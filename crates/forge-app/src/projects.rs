//! Project creation and NuGet commands (SLICE-13), over `forge_core::scaffold`
//! and `forge_core::nuget`. Everything shells out to the .NET CLI on a
//! blocking thread; the UI shows the CLI output in the Output panel.

use std::path::PathBuf;

use forge_core::nuget::{self, InstalledPackage, SearchHit};
use forge_core::scaffold::{self, CreateRequest, Created, Frameworks, Template};
use forge_core::usersecrets;

use crate::workspace::toolchain;

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

#[derive(serde::Serialize)]
pub struct NewProjectOptions {
    templates: &'static [Template],
    frameworks: Frameworks,
    dotnet: bool,
}

#[tauri::command]
pub fn new_project_options() -> NewProjectOptions {
    let tc = toolchain();
    NewProjectOptions {
        templates: scaffold::TEMPLATES,
        frameworks: scaffold::frameworks(tc),
        dotnet: tc.has_dotnet(),
    }
}

#[tauri::command]
pub fn validate_project_name(name: String) -> Option<String> {
    scaffold::validate_name(&name).err()
}

#[tauri::command]
pub async fn project_create(req: CreateRequest) -> Result<Created, String> {
    blocking(move || scaffold::create_project(&req, toolchain())).await
}

#[tauri::command]
pub async fn solution_add_project(solution: String, project: String) -> Result<String, String> {
    blocking(move || {
        scaffold::add_to_solution(
            &PathBuf::from(solution),
            &PathBuf::from(project),
            toolchain(),
        )
    })
    .await
}

#[tauri::command]
pub async fn nuget_installed(project: String) -> Result<Vec<InstalledPackage>, String> {
    blocking(move || nuget::list_installed(&PathBuf::from(project))).await
}

#[tauri::command]
pub async fn nuget_search(query: String, prerelease: bool) -> Result<Vec<SearchHit>, String> {
    blocking(move || nuget::search(&query, prerelease)).await
}

#[tauri::command]
pub async fn nuget_versions(id: String, prerelease: bool) -> Result<Vec<String>, String> {
    blocking(move || nuget::package_versions(&id, prerelease)).await
}

/// Install, or update to `version` (latest when `None`).
#[tauri::command]
pub async fn nuget_add(
    project: String,
    id: String,
    version: Option<String>,
) -> Result<String, String> {
    blocking(move || nuget::add_package(&PathBuf::from(project), &id, version.as_deref(), None))
        .await
}

#[tauri::command]
pub async fn nuget_remove(project: String, id: String) -> Result<String, String> {
    blocking(move || nuget::remove_package(&PathBuf::from(project), &id)).await
}

/// Ensure the project has a UserSecretsId and a secrets.json; returns its path.
#[tauri::command]
pub async fn user_secrets_open(project: String) -> Result<String, String> {
    blocking(move || {
        let p = usersecrets::ensure_secrets_file(&PathBuf::from(project))?;
        Ok(p.to_string_lossy().into_owned())
    })
    .await
}

/// A project's UserSecretsId and flattened secrets (empty when it has none yet).
#[tauri::command]
pub async fn user_secrets_list(project: String) -> Result<usersecrets::ProjectSecrets, String> {
    blocking(move || usersecrets::list_secrets(&PathBuf::from(project))).await
}

/// Flattened keys of a secrets.json buffer (lenient parse), for presence checks.
#[tauri::command]
pub fn user_secrets_parse(text: String) -> Result<Vec<usersecrets::Secret>, String> {
    usersecrets::flatten_secrets(&text)
}

/// Minimal text edit adding (or with `replace`, updating) a top-level entry.
#[tauri::command]
pub fn user_secrets_set(text: String, key: String, json: String, replace: bool) -> Result<String, String> {
    usersecrets::set_entry(&text, &key, &json, replace)
}
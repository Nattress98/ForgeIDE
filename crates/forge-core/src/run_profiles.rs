//! Per-workspace run profiles: named sets of projects launched together by the
//! Run button. Stored in `<workspace>/.forge/run-profiles.json`.
//!
//! Paths inside the file are workspace-relative (forward slashes) when the
//! target lies under the workspace root, so the file is portable; [`load`]
//! resolves them to absolute paths and [`save`] relativises them again.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Directory (under the workspace root) for Forge's per-workspace settings.
pub const FORGE_DIR: &str = ".forge";
/// File name inside [`FORGE_DIR`].
pub const FILE_NAME: &str = "run-profiles.json";

/// One thing a profile starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RunEntry {
    /// A .NET project run with `dotnet run`.
    Dotnet {
        /// Project file.
        project: String,
        /// Launch profile from `launchSettings.json` (`None`: no launch profile).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        launch_profile: Option<String>,
    },
    /// An npm-style script run in a terminal tab.
    Node {
        /// Package directory.
        dir: String,
        /// Package manager name (`npm`, `pnpm`, ...).
        manager: String,
        /// Script name.
        script: String,
        /// Package name (for tab titles).
        #[serde(default)]
        pkg: String,
    },
}

/// A named set of entries started together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunProfile {
    /// Stable id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// What to start.
    pub entries: Vec<RunEntry>,
}

/// Contents of `run-profiles.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunProfiles {
    /// Format version.
    pub version: u32,
    /// Last selected dropdown entry (`profile:<id>` or `single:<key>`).
    #[serde(default)]
    pub last_selected: Option<String>,
    /// Launch profile for a selected single .NET project (`None`: the first
    /// `Project` launch profile, if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_launch_profile: Option<String>,
    /// The profiles.
    #[serde(default)]
    pub profiles: Vec<RunProfile>,
}

impl Default for RunProfiles {
    fn default() -> Self {
        RunProfiles {
            version: 1,
            last_selected: None,
            last_launch_profile: None,
            profiles: Vec::new(),
        }
    }
}

/// Location of the profile file for a workspace.
pub fn profiles_path(root: &Path) -> PathBuf {
    root.join(FORGE_DIR).join(FILE_NAME)
}

fn to_stored(root: &Path, p: &str) -> String {
    match Path::new(p).strip_prefix(root) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => p.to_string(),
    }
}

fn from_stored(root: &Path, p: &str) -> String {
    let path = Path::new(p);
    if path.is_absolute() {
        p.to_string()
    } else {
        p.split('/')
            .filter(|s| !s.is_empty())
            .fold(root.to_path_buf(), |a, s| a.join(s))
            .to_string_lossy()
            .into_owned()
    }
}

fn map_paths(root: &Path, profiles: &mut RunProfiles, f: fn(&Path, &str) -> String) {
    for e in profiles
        .profiles
        .iter_mut()
        .flat_map(|p| p.entries.iter_mut())
    {
        match e {
            RunEntry::Dotnet { project, .. } => *project = f(root, project),
            RunEntry::Node { dir, .. } => *dir = f(root, dir),
        }
    }
}

/// Read the profiles (absolute paths). A missing or unreadable file yields the
/// empty default; a malformed file is an error so it is not silently overwritten.
pub fn load(root: &Path) -> Result<RunProfiles, String> {
    let path = profiles_path(root);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(RunProfiles::default()),
        Err(e) => return Err(format!("could not read {}: {e}", path.display())),
    };
    let mut profiles: RunProfiles = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("invalid {}: {e}", path.display()))?;
    map_paths(root, &mut profiles, from_stored);
    Ok(profiles)
}

/// Write the profiles (paths made workspace-relative where possible).
pub fn save(root: &Path, profiles: &RunProfiles) -> Result<(), String> {
    let mut stored = profiles.clone();
    stored.version = 1;
    map_paths(root, &mut stored, to_stored);
    let path = profiles_path(root);
    let dir = path.parent().expect("has parent");
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let json = serde_json::to_string_pretty(&stored).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json + "\n")
        .map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("could not write {}: {e}", path.display()))
}

/// Whether a project file can be started with `dotnet run`: an `Exe`/`WinExe`
/// output type, or a Web / Worker SDK project (which default to `Exe`).
pub fn is_runnable_dotnet(project: &Path) -> bool {
    let Ok(info) = crate::project::read_project_static(project) else {
        return false;
    };
    if info
        .output_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("exe") || t.eq_ignore_ascii_case("winexe"))
    {
        return true;
    }
    std::fs::read_to_string(project).is_ok_and(|t| {
        ["Sdk.Web", "Sdk.Worker", "Sdk.BlazorWebAssembly"]
            .iter()
            .any(|s| t.contains(&format!("Microsoft.NET.{s}")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(root: &Path) -> RunProfiles {
        RunProfiles {
            version: 1,
            last_selected: Some("profile:p1".into()),
            last_launch_profile: None,
            profiles: vec![RunProfile {
                id: "p1".into(),
                name: "API + Web".into(),
                entries: vec![
                    RunEntry::Dotnet {
                        project: root.join("Api").join("Api.csproj").to_string_lossy().into(),
                        launch_profile: Some("https".into()),
                    },
                    RunEntry::Node {
                        dir: root.join("web").to_string_lossy().into(),
                        manager: "npm".into(),
                        script: "dev".into(),
                        pkg: "web".into(),
                    },
                ],
            }],
        }
    }

    #[test]
    fn missing_file_is_empty() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load(d.path()).unwrap(), RunProfiles::default());
    }

    #[test]
    fn save_then_load_round_trips_with_relative_paths() {
        let d = tempfile::tempdir().unwrap();
        let p = sample(d.path());
        save(d.path(), &p).unwrap();
        let raw = std::fs::read_to_string(profiles_path(d.path())).unwrap();
        assert!(raw.contains("\"project\": \"Api/Api.csproj\""), "{raw}");
        assert!(raw.contains("\"lastSelected\": \"profile:p1\""));
        assert_eq!(load(d.path()).unwrap(), p);
    }

    #[test]
    fn launch_profile_selection_is_optional_and_round_trips() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(FORGE_DIR)).unwrap();
        std::fs::write(
            profiles_path(d.path()),
            r#"{"version":1,"lastSelected":"single:dotnet:a"}"#,
        )
        .unwrap();
        let mut p = load(d.path()).unwrap();
        assert_eq!(p.last_launch_profile, None);
        p.last_launch_profile = Some("https".into());
        save(d.path(), &p).unwrap();
        assert_eq!(
            load(d.path()).unwrap().last_launch_profile.as_deref(),
            Some("https")
        );
    }

    #[test]
    fn malformed_file_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(FORGE_DIR)).unwrap();
        std::fs::write(profiles_path(d.path()), "{ nope").unwrap();
        assert!(load(d.path()).is_err());
    }

    #[test]
    fn outside_paths_stay_absolute() {
        let d = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut p = sample(d.path());
        p.profiles[0].entries = vec![RunEntry::Dotnet {
            project: other.path().join("X.csproj").to_string_lossy().into(),
            launch_profile: None,
        }];
        save(d.path(), &p).unwrap();
        assert_eq!(load(d.path()).unwrap(), p);
    }

    #[test]
    fn runnable_detection() {
        let d = tempfile::tempdir().unwrap();
        let mk = |name: &str, xml: &str| {
            let p = d.path().join(name);
            std::fs::write(&p, xml).unwrap();
            p
        };
        let exe = mk(
            "a.csproj",
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>",
        );
        let web = mk(
            "b.csproj",
            "<Project Sdk=\"Microsoft.NET.Sdk.Web\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>",
        );
        let lib = mk(
            "c.csproj",
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>",
        );
        assert!(is_runnable_dotnet(&exe));
        assert!(is_runnable_dotnet(&web));
        assert!(!is_runnable_dotnet(&lib));
    }
}

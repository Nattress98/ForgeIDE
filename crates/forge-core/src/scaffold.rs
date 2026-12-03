//! Project creation (SLICE-13) over `dotnet new` and `dotnet sln add`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::nuget::run_dotnet;
use crate::toolchain::{DotnetStatus, Toolchain};

const NEW_TIMEOUT: Duration = Duration::from_secs(300);
const SLN_TIMEOUT: Duration = Duration::from_secs(60);

/// A template offered by the New Project dialog (`dotnet new` short name).
#[derive(Debug, Clone, Serialize)]
pub struct Template {
    /// `dotnet new` short name.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
    /// One-line description.
    pub description: &'static str,
}

/// Templates shipped with the SDK that Forge offers (a fixed list; the
/// output of `dotnet new list` is not parsed).
pub const TEMPLATES: &[Template] = &[
    Template {
        id: "console",
        name: "Console App",
        description: "Command-line application",
    },
    Template {
        id: "classlib",
        name: "Class Library",
        description: "Reusable library (.dll)",
    },
    Template {
        id: "webapi",
        name: "ASP.NET Core Web API",
        description: "HTTP API with controllers or minimal APIs",
    },
    Template {
        id: "web",
        name: "ASP.NET Core Empty",
        description: "Empty ASP.NET Core web app",
    },
    Template {
        id: "mvc",
        name: "ASP.NET Core Web App (MVC)",
        description: "Model-View-Controller web app",
    },
    Template {
        id: "blazor",
        name: "Blazor Web App",
        description: "Interactive web UI with Blazor",
    },
    Template {
        id: "worker",
        name: "Worker Service",
        description: "Background service",
    },
    Template {
        id: "xunit",
        name: "xUnit Test Project",
        description: "Unit tests with xUnit",
    },
    Template {
        id: "mstest",
        name: "MSTest Test Project",
        description: "Unit tests with MSTest",
    },
    Template {
        id: "nunit",
        name: "NUnit Test Project",
        description: "Unit tests with NUnit",
    },
];

/// Target frameworks offered by the dialog.
#[derive(Debug, Clone, Serialize)]
pub struct Frameworks {
    /// The newest installed SDK's default (`net10.0`), or empty.
    pub default: String,
    /// Selectable monikers, newest first.
    pub options: Vec<String>,
}

fn sdk_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.split(['.', '-']);
    Some((
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
    ))
}

fn newest_sdk(tc: &Toolchain) -> Option<(u32, u32, u32)> {
    match &tc.dotnet {
        DotnetStatus::Installed { sdks, .. } => {
            sdks.iter().filter_map(|s| sdk_version(&s.version)).max()
        }
        DotnetStatus::NotInstalled => None,
    }
}

/// Frameworks the installed SDKs can target (`netN.0`, N from 6 to the
/// newest SDK's major; the newest is the default).
pub fn frameworks(tc: &Toolchain) -> Frameworks {
    let Some((major, ..)) = newest_sdk(tc) else {
        return Frameworks {
            default: String::new(),
            options: Vec::new(),
        };
    };
    let options: Vec<String> = (6..=major).rev().map(|n| format!("net{n}.0")).collect();
    Frameworks {
        default: options.first().cloned().unwrap_or_default(),
        options,
    }
}

/// Validate a project name: a C#-friendly identifier with dots, usable as a
/// folder name on every OS.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Enter a project name.".into());
    }
    if name.len() > 100 {
        return Err("The name is too long (100 characters max).".into());
    }
    let first = name.chars().next().unwrap_or(' ');
    if !(first.is_alphabetic() || first == '_') {
        return Err("The name must start with a letter or underscore.".into());
    }
    if let Some(c) = name
        .chars()
        .find(|c| !(c.is_alphanumeric() || *c == '_' || *c == '.'))
    {
        return Err(format!(
            "The name cannot contain '{c}'. Use letters, digits, '_' and '.'."
        ));
    }
    if name.ends_with('.') || name.contains("..") {
        return Err("The name cannot end with '.' or contain '..'.".into());
    }
    const RESERVED: &[&str] = &[
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "lpt1", "lpt2", "lpt3",
    ];
    if RESERVED.contains(&name.to_ascii_lowercase().as_str()) {
        return Err(format!("'{name}' is a reserved name."));
    }
    Ok(())
}

/// `.slnx` support in `dotnet sln` arrived with SDK 9.0.200.
fn check_slnx_supported(tc: &Toolchain) -> Result<(), String> {
    match newest_sdk(tc) {
        Some(v) if v >= (9, 0, 200) => Ok(()),
        Some((a, b, c)) => Err(format!(
            "The installed .NET SDK ({a}.{b}.{c}) cannot edit .slnx solutions; install SDK 9.0.200 or newer."
        )),
        None => Err("The .NET SDK is not installed.".into()),
    }
}

/// `dotnet sln <sln> add <project>`.
pub fn add_to_solution(sln: &Path, project: &Path, tc: &Toolchain) -> Result<String, String> {
    if !tc.has_dotnet() {
        return Err("The .NET SDK is not installed.".into());
    }
    if !sln.is_file() {
        return Err(format!("Solution not found: {}", sln.display()));
    }
    if !project.is_file() {
        return Err(format!("Project not found: {}", project.display()));
    }
    if sln
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("slnx"))
    {
        check_slnx_supported(tc)?;
    }
    run_dotnet(
        &[
            "sln",
            &sln.to_string_lossy(),
            "add",
            &project.to_string_lossy(),
        ],
        sln.parent(),
        SLN_TIMEOUT,
    )
}

/// A New Project request.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRequest {
    /// `dotnet new` short name.
    pub template: String,
    /// Project name (also the folder name).
    pub name: String,
    /// Parent folder; the project goes in `<location>/<name>`.
    pub location: PathBuf,
    /// Target framework moniker, or none for the template default.
    pub framework: Option<String>,
    /// Solution to add the project to.
    pub solution: Option<PathBuf>,
}

/// Result of [`create_project`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Created {
    /// The new project file.
    pub project: PathBuf,
    /// Combined CLI output.
    pub output: String,
}

/// Create the project; on success, add it to the solution if requested.
pub fn create_project(req: &CreateRequest, tc: &Toolchain) -> Result<Created, String> {
    if !tc.has_dotnet() {
        return Err("The .NET SDK is not installed.".into());
    }
    validate_name(&req.name)?;
    if !TEMPLATES.iter().any(|t| t.id == req.template) {
        return Err(format!("Unknown template '{}'.", req.template));
    }
    if let Some(f) = &req.framework
        && !(f.starts_with("net") && f[3..].chars().all(|c| c.is_ascii_digit() || c == '.'))
    {
        return Err(format!("Invalid target framework '{f}'."));
    }
    if let Some(sln) = &req.solution {
        if !sln.is_file() {
            return Err(format!("Solution not found: {}", sln.display()));
        }
        if sln
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("slnx"))
        {
            check_slnx_supported(tc)?;
        }
    }
    let dir = req.location.join(&req.name);
    if dir.exists()
        && std::fs::read_dir(&dir)
            .map(|mut d| d.next().is_some())
            .unwrap_or(true)
    {
        return Err(format!(
            "The folder {} already exists and is not empty.",
            dir.display()
        ));
    }
    std::fs::create_dir_all(&req.location)
        .map_err(|e| format!("Cannot create {}: {e}", req.location.display()))?;
    let dir_s = dir.to_string_lossy();
    let mut args = vec![
        "new",
        req.template.as_str(),
        "-n",
        req.name.as_str(),
        "-o",
        dir_s.as_ref(),
    ];
    if let Some(f) = req.framework.as_deref().filter(|f| !f.is_empty()) {
        args.extend(["-f", f]);
    }
    let mut output = run_dotnet(&args, Some(&req.location), NEW_TIMEOUT)?;
    let project = [".csproj", ".fsproj", ".vbproj"]
        .iter()
        .map(|e| dir.join(format!("{}{e}", req.name)))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            format!(
                "{output}\nThe project file was not found in {}.",
                dir.display()
            )
        })?;
    if let Some(sln) = &req.solution {
        match add_to_solution(sln, &project, tc) {
            Ok(o) => output = format!("{output}\n{o}"),
            Err(e) => {
                return Err(format!(
                    "{output}\nThe project was created at {} but could not be added to the solution.\n{e}",
                    project.display()
                ));
            }
        }
    }
    Ok(Created { project, output })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolchain::SdkInfo;

    fn tc(versions: &[&str]) -> Toolchain {
        Toolchain {
            dotnet: DotnetStatus::Installed {
                sdks: versions
                    .iter()
                    .map(|v| SdkInfo {
                        version: v.to_string(),
                        path: PathBuf::new(),
                    })
                    .collect(),
                runtimes: Vec::new(),
            },
            vs_msbuild: None,
        }
    }

    #[test]
    fn names() {
        for ok in ["App", "My.App", "_x1", "Acme.Core.Tests"] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "", "1App", "My App", "a/b", "a..b", "App.", "con", "a-b", "x:y",
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
        assert!(validate_name(&"a".repeat(101)).is_err());
    }

    #[test]
    fn framework_options_follow_newest_sdk() {
        let f = frameworks(&tc(&["8.0.100", "10.0.404", "10.0.303"]));
        assert_eq!(f.default, "net10.0");
        assert_eq!(
            f.options,
            ["net10.0", "net9.0", "net8.0", "net7.0", "net6.0"]
        );
        assert!(frameworks(&Toolchain::none()).options.is_empty());
    }

    #[test]
    fn slnx_needs_sdk_9_0_200() {
        assert!(check_slnx_supported(&tc(&["9.0.100"])).is_err());
        assert!(check_slnx_supported(&tc(&["9.0.200"])).is_ok());
        assert!(check_slnx_supported(&tc(&["8.0.400", "10.0.1"])).is_ok());
    }

    #[test]
    fn rejects_bad_requests_before_running_dotnet() {
        let t = tc(&["10.0.404"]);
        let mut r = CreateRequest {
            template: "nope".into(),
            name: "App".into(),
            location: std::env::temp_dir(),
            framework: None,
            solution: None,
        };
        assert!(
            create_project(&r, &t)
                .unwrap_err()
                .contains("Unknown template")
        );
        r.template = "console".into();
        r.framework = Some("net8.0; calc".into());
        assert!(
            create_project(&r, &t)
                .unwrap_err()
                .contains("Invalid target framework")
        );
    }
}

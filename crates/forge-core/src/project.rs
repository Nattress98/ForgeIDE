//! Project reading: a cheap static XML read (no process spawn), full MSBuild
//! evaluation through `dotnet msbuild -getProperty/-getItem`, and the
//! support-tier matrix from `docs/ARCHITECTURE.md` section 4.
//!
//! Everything here is read-only: project files are never modified,
//! converted or rewritten.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};

use crate::solution::ProjectKind;
use crate::toolchain::{DOTNET_ENV, Toolchain};

// ---------------------------------------------------------------------------
// Static read
// ---------------------------------------------------------------------------

/// Errors from the static project read.
#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    /// The file could not be read.
    #[error("cannot read project file {path}: {source}")]
    Io {
        /// The file that failed to read.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
    /// The project XML is malformed.
    #[error("invalid project XML in {path}: {message}")]
    Xml {
        /// The project file.
        path: PathBuf,
        /// Parser message.
        message: String,
    },
}

/// SDK-style or legacy (non-SDK) project format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectStyle {
    /// `<Project Sdk=...>`, an `<Sdk>` element, or an `Sdk.props` import.
    Sdk,
    /// Classic project with explicit imports (ToolsVersion / 2003 xmlns).
    Legacy,
}

/// A `PackageReference` as written in the project file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageRef {
    /// Package id.
    pub name: String,
    /// Version, if written literally (it may be absent with central
    /// package management or be an MSBuild expression).
    pub version: Option<String>,
}

/// What can be learned from the project XML alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaticProjectInfo {
    /// The project file.
    pub path: PathBuf,
    /// Kind derived from the file extension.
    pub kind: ProjectKind,
    /// SDK-style or legacy.
    pub style: ProjectStyle,
    /// `TargetFramework` / `TargetFrameworks` values, split on `;`.
    pub target_frameworks: Vec<String>,
    /// Legacy `TargetFrameworkVersion`, e.g. `v4.7.2`.
    pub target_framework_version: Option<String>,
    /// `OutputType`, e.g. `Exe`, `Library`, `WinExe`.
    pub output_type: Option<String>,
    /// Raw `ProjectReference` `Include` values (unresolved, as written).
    pub project_references: Vec<String>,
    /// `PackageReference` items.
    pub package_references: Vec<PackageRef>,
    /// A `packages.config` file sits next to the project.
    pub has_packages_config: bool,
    /// `ProjectTypeGuids` (upper case with braces).
    pub project_type_guids: Vec<String>,
    /// The project imports `Microsoft.WebApplication.targets`.
    pub imports_web_application_targets: bool,
    /// `UseWPF` is true.
    pub use_wpf: bool,
    /// `UseWindowsForms` is true.
    pub use_windows_forms: bool,
    /// The project has `COMReference` items.
    pub has_com_references: bool,
}

const WEB_PROJECT_GUIDS: [&str; 3] = [
    "{349C5851-65DF-11DA-9384-00065B846F21}", // Web Application / MVC 5
    "{E3E379DF-F4C6-4180-9B81-6769533ABE47}", // MVC 4
    "{E53F8FEA-EAE0-44A6-8774-FFD645390401}", // MVC 3
];

impl StaticProjectInfo {
    /// Whether any target is .NET Framework (`net48`, `v4.7.2`, ...).
    pub fn targets_net_framework(&self) -> bool {
        self.target_frameworks.iter().any(|t| is_framework_tfm(t))
            || (self.target_frameworks.is_empty() && self.target_framework_version.is_some())
    }

    /// Whether any target is modern .NET (`net8.0`, `netstandard2.0`, ...).
    pub fn targets_modern_dotnet(&self) -> bool {
        self.target_frameworks.iter().any(|t| !is_framework_tfm(t))
    }

    /// Whether this is an ASP.NET (System.Web) web application project.
    pub fn is_system_web_app(&self) -> bool {
        self.imports_web_application_targets
            || self
                .project_type_guids
                .iter()
                .any(|g| WEB_PROJECT_GUIDS.contains(&g.as_str()))
    }
}

/// `net48`, `net472`, `net35`: "net" followed only by digits.
fn is_framework_tfm(tfm: &str) -> bool {
    let tfm = tfm.trim().to_ascii_lowercase();
    tfm.strip_prefix("net")
        .is_some_and(|r| r.len() >= 2 && r.bytes().all(|b| b.is_ascii_digit()))
}

fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name.as_bytes())
        .and_then(|a| {
            a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()
                .map(|v| v.into_owned())
        })
}

fn truthy(s: &str) -> bool {
    s.trim().eq_ignore_ascii_case("true")
}

/// Read a project file's XML only. No process is spawned, so this is cheap
/// enough to run for every project when a solution opens.
pub fn read_project_static(path: &Path) -> Result<StaticProjectInfo, ProjectError> {
    let bytes = std::fs::read(path).map_err(|source| ProjectError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let mut info = parse_project_xml(&text).map_err(|message| ProjectError::Xml {
        path: path.to_path_buf(),
        message,
    })?;
    info.path = path.to_path_buf();
    info.has_packages_config = path
        .parent()
        .map(|d| d.join("packages.config").is_file())
        .unwrap_or(false)
        || info.has_packages_config;
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    info.kind =
        ProjectKind::from_extension(&ext).unwrap_or(ProjectKind::Unknown(format!(".{ext}")));
    Ok(info)
}

/// Parse project XML text. `path` and `kind` are filled in by the caller.
fn parse_project_xml(text: &str) -> Result<StaticProjectInfo, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);

    let mut info = StaticProjectInfo {
        path: PathBuf::new(),
        kind: ProjectKind::Unknown(String::new()),
        style: ProjectStyle::Legacy,
        target_frameworks: Vec::new(),
        target_framework_version: None,
        output_type: None,
        project_references: Vec::new(),
        package_references: Vec::new(),
        has_packages_config: false,
        project_type_guids: Vec::new(),
        imports_web_application_targets: false,
        use_wpf: false,
        use_windows_forms: false,
        has_com_references: false,
    };

    let mut stack: Vec<String> = Vec::new();
    // Text target: property name being read, or "Version" under a
    // PackageReference.
    let mut text_target: Option<String> = None;
    let mut open_package: Option<usize> = None;
    let mut seen_root = false;

    loop {
        let ev = reader.read_event().map_err(|e| e.to_string())?;
        match &ev {
            Event::Start(e) | Event::Empty(e) => {
                let is_start = matches!(ev, Event::Start(_));
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let parent = stack.last().map(String::as_str);
                if !seen_root {
                    seen_root = true;
                    if attr(e, "Sdk").is_some() {
                        info.style = ProjectStyle::Sdk;
                    }
                } else {
                    match name.as_str() {
                        "Sdk" => info.style = ProjectStyle::Sdk,
                        "Import" => {
                            if attr(e, "Sdk").is_some() {
                                info.style = ProjectStyle::Sdk;
                            }
                            if let Some(p) = attr(e, "Project") {
                                let lower = p.to_ascii_lowercase();
                                if lower.contains("microsoft.webapplication.targets") {
                                    info.imports_web_application_targets = true;
                                }
                                if lower == "sdk.props" || lower == "sdk.targets" {
                                    info.style = ProjectStyle::Sdk;
                                }
                            }
                        }
                        "ProjectReference" if parent == Some("ItemGroup") => {
                            if let Some(i) = attr(e, "Include") {
                                info.project_references.push(i);
                            }
                        }
                        "PackageReference" if parent == Some("ItemGroup") => {
                            if let Some(n) = attr(e, "Include") {
                                info.package_references.push(PackageRef {
                                    name: n,
                                    version: attr(e, "Version"),
                                });
                                if is_start {
                                    open_package = Some(info.package_references.len() - 1);
                                }
                            }
                        }
                        "COMReference" if parent == Some("ItemGroup") => {
                            info.has_com_references = true;
                        }
                        "None" | "Content" if parent == Some("ItemGroup") => {
                            if attr(e, "Include")
                                .is_some_and(|i| i.eq_ignore_ascii_case("packages.config"))
                            {
                                info.has_packages_config = true;
                            }
                        }
                        "Version" if is_start && open_package.is_some() => {
                            text_target = Some("@PackageVersion".to_string());
                        }
                        "TargetFramework"
                        | "TargetFrameworks"
                        | "TargetFrameworkVersion"
                        | "OutputType"
                        | "ProjectTypeGuids"
                        | "UseWPF"
                        | "UseWindowsForms"
                            if is_start && parent == Some("PropertyGroup") =>
                        {
                            text_target = Some(name.clone());
                        }
                        _ => {}
                    }
                }
                if is_start {
                    stack.push(name);
                }
            }
            Event::Text(t) => {
                if let Some(target) = &text_target {
                    let value = t.decode().map_err(|e| e.to_string())?.trim().to_string();
                    apply_property(&mut info, &mut open_package, target, &value);
                }
            }
            Event::End(_) => {
                let closed = stack.pop();
                text_target = None;
                if closed.as_deref() == Some("PackageReference") {
                    open_package = None;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !seen_root {
        return Err("no root element".to_string());
    }
    Ok(info)
}

fn apply_property(
    info: &mut StaticProjectInfo,
    open_package: &mut Option<usize>,
    target: &str,
    value: &str,
) {
    if value.is_empty() {
        return;
    }
    match target {
        "@PackageVersion" => {
            if let Some(i) = *open_package {
                info.package_references[i].version = Some(value.to_string());
            }
        }
        // The first literal value wins; conditional overrides are left to
        // MSBuild evaluation.
        "TargetFramework" | "TargetFrameworks" => {
            if info.target_frameworks.is_empty() {
                info.target_frameworks = value
                    .split(';')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
        "TargetFrameworkVersion" => {
            info.target_framework_version
                .get_or_insert_with(|| value.to_string());
        }
        "OutputType" => {
            info.output_type.get_or_insert_with(|| value.to_string());
        }
        "ProjectTypeGuids" => {
            if info.project_type_guids.is_empty() {
                info.project_type_guids = value
                    .split(';')
                    .filter(|g| !g.trim().is_empty())
                    .map(|g| {
                        format!(
                            "{{{}}}",
                            g.trim().trim_matches(['{', '}']).to_ascii_uppercase()
                        )
                    })
                    .collect();
            }
        }
        "UseWPF" => info.use_wpf |= truthy(value),
        "UseWindowsForms" => info.use_windows_forms |= truthy(value),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// MSBuild evaluation
// ---------------------------------------------------------------------------

/// Properties requested from MSBuild by [`evaluate`].
pub const EVALUATED_PROPERTIES: [&str; 8] = [
    "TargetFramework",
    "TargetFrameworks",
    "TargetFrameworkVersion",
    "OutputType",
    "AssemblyName",
    "RootNamespace",
    "UseWPF",
    "UseWindowsForms",
];

/// Why evaluation failed. Never a panic.
#[derive(Debug, thiserror::Error)]
pub enum EvaluateError {
    /// No `dotnet` CLI is available.
    #[error("the .NET SDK is not installed, so the project cannot be evaluated")]
    DotnetNotInstalled,
    /// `dotnet` could not be started.
    #[error("could not run dotnet: {0}")]
    Spawn(std::io::Error),
    /// MSBuild reported an error (for example MSB4019 or MSB3644).
    #[error("MSBuild error{}: {message}", code.as_ref().map(|c| format!(" {c}")).unwrap_or_default())]
    MsBuild {
        /// The error code, such as `MSB4019`, when one could be found.
        code: Option<String>,
        /// The first error message.
        message: String,
        /// Full captured output (stdout then stderr), for diagnostics.
        output: String,
    },
    /// MSBuild succeeded but its JSON could not be understood.
    #[error("unexpected MSBuild output: {0}")]
    BadOutput(String),
}

/// One MSBuild item with its metadata (all values are strings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluatedItem {
    /// The item's `Identity` (its include value).
    pub identity: String,
    /// The remaining metadata (`Version`, `FullPath`, ...).
    pub metadata: BTreeMap<String, String>,
}

/// Result of an MSBuild evaluation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evaluation {
    /// Requested properties; unset properties are empty strings.
    pub properties: BTreeMap<String, String>,
    /// `ProjectReference` items.
    pub project_references: Vec<EvaluatedItem>,
    /// `PackageReference` items.
    pub package_references: Vec<EvaluatedItem>,
}

impl Evaluation {
    /// Target frameworks from `TargetFramework` or `TargetFrameworks`.
    pub fn target_frameworks(&self) -> Vec<String> {
        let get = |k: &str| self.properties.get(k).map(String::as_str).unwrap_or("");
        let joined = if get("TargetFramework").is_empty() {
            get("TargetFrameworks")
        } else {
            get("TargetFramework")
        };
        joined
            .split(';')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }
}

/// Evaluate a project with `dotnet msbuild -getProperty -getItem`. This does
/// not build and writes no output files.
pub fn evaluate(path: &Path, toolchain: &Toolchain) -> Result<Evaluation, EvaluateError> {
    if !toolchain.has_dotnet() {
        return Err(EvaluateError::DotnetNotInstalled);
    }
    let mut cmd = Command::new("dotnet");
    cmd.arg("msbuild")
        .arg(path)
        .arg("-nologo")
        .arg(format!("-getProperty:{}", EVALUATED_PROPERTIES.join(",")))
        .arg("-getItem:ProjectReference")
        .arg("-getItem:PackageReference")
        .envs(DOTNET_ENV);
    let out = cmd.output().map_err(EvaluateError::Spawn)?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        let combined = format!("{stdout}{stderr}");
        let (code, message) = first_msbuild_error(&combined).unwrap_or_else(|| {
            (
                None,
                combined
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("MSBuild failed without output")
                    .trim()
                    .to_string(),
            )
        });
        return Err(EvaluateError::MsBuild {
            code,
            message,
            output: combined,
        });
    }
    parse_evaluation(&stdout)
}

/// Find the first `... error CODE: message` line in MSBuild output.
pub fn first_msbuild_error(output: &str) -> Option<(Option<String>, String)> {
    for line in output.lines() {
        let Some(pos) = line.find(" error ") else {
            continue;
        };
        let rest = &line[pos + " error ".len()..];
        let Some((code, message)) = rest.split_once(':') else {
            continue;
        };
        let code = code.trim();
        let valid_code = !code.is_empty()
            && code.bytes().all(|b| b.is_ascii_alphanumeric())
            && code.bytes().any(|b| b.is_ascii_digit());
        let message = message.trim().to_string();
        if valid_code {
            return Some((Some(code.to_string()), message));
        }
        return Some((None, rest.trim().to_string()));
    }
    None
}

fn items_from(v: Option<&serde_json::Value>) -> Vec<EvaluatedItem> {
    let Some(arr) = v.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let identity = obj.get("Identity")?.as_str()?.to_string();
            let metadata = obj
                .iter()
                .filter(|(k, _)| k.as_str() != "Identity")
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect();
            Some(EvaluatedItem { identity, metadata })
        })
        .collect()
}

/// Parse the JSON printed by `dotnet msbuild -getProperty -getItem`:
/// `{"Properties": {name: string}, "Items": {type: [{"Identity": ..., ...}]}}`.
pub fn parse_evaluation(stdout: &str) -> Result<Evaluation, EvaluateError> {
    // Be tolerant of any preamble: JSON starts at the first `{`.
    let start = stdout
        .find('{')
        .ok_or_else(|| EvaluateError::BadOutput("no JSON in output".to_string()))?;
    let v: serde_json::Value = serde_json::from_str(&stdout[start..])
        .map_err(|e| EvaluateError::BadOutput(e.to_string()))?;
    let properties = v
        .get("Properties")
        .and_then(|p| p.as_object())
        .map(|o| {
            o.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect()
        })
        .unwrap_or_default();
    let items = v.get("Items");
    Ok(Evaluation {
        properties,
        project_references: items_from(items.and_then(|i| i.get("ProjectReference"))),
        package_references: items_from(items.and_then(|i| i.get("PackageReference"))),
    })
}

// ---------------------------------------------------------------------------
// Support matrix
// ---------------------------------------------------------------------------

/// Operating system and CPU family, as far as the support matrix cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Os {
    /// Windows (x64 or arm64).
    Windows,
    /// Linux (x64 or arm64).
    Linux,
    /// macOS on Apple Silicon.
    MacOsArm64,
    /// macOS on Intel.
    MacOsIntel,
}

impl Os {
    /// The OS this build is running on.
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            if cfg!(target_arch = "aarch64") {
                Os::MacOsArm64
            } else {
                Os::MacOsIntel
            }
        } else {
            Os::Linux
        }
    }

    /// Whether this is Windows.
    pub fn is_windows(self) -> bool {
        self == Os::Windows
    }
}

/// How well Forge supports one capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tier {
    /// Works.
    Supported,
    /// Works with the stated caveat.
    Degraded(String),
    /// Not available; the string is the user-facing explanation.
    Unsupported(String),
}

impl Tier {
    fn rank(&self) -> u8 {
        match self {
            Tier::Supported => 0,
            Tier::Degraded(_) => 1,
            Tier::Unsupported(_) => 2,
        }
    }

    /// The worse of two tiers (the first wins a tie).
    fn worse(self, other: Tier) -> Tier {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }
}

fn degraded(s: &str) -> Tier {
    Tier::Degraded(s.to_string())
}

fn unsupported(s: &str) -> Tier {
    Tier::Unsupported(s.to_string())
}

/// Support for the four capabilities of one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportAssessment {
    /// Loading and IntelliSense.
    pub load: Tier,
    /// Building (including restore).
    pub build: Tier,
    /// Running.
    pub run: Tier,
    /// Debugging.
    pub debug: Tier,
}

impl SupportAssessment {
    fn all(tier: Tier) -> SupportAssessment {
        SupportAssessment {
            load: tier.clone(),
            build: tier.clone(),
            run: tier.clone(),
            debug: tier,
        }
    }
}

/// Debug support for modern .NET (ARCHITECTURE.md 4.1).
fn modern_debug(os: Os) -> Tier {
    match os {
        Os::Windows | Os::Linux => Tier::Supported,
        Os::MacOsArm64 => degraded(
            "Debugging on Apple Silicon Macs is community-supported by the debugger's authors and has not been verified yet.",
        ),
        Os::MacOsIntel => unsupported(
            "Debugging is not available on Intel Macs because the debugger has no build for them.",
        ),
    }
}

const NO_SDK: &str =
    "The .NET SDK is not installed. Install it to build, run or debug this project.";
const NO_MONO: &str =
    "Running .NET Framework code on this OS needs Mono, which Forge does not set up.";
const NOT_VERIFIED: &str =
    "Support for this kind of .NET Framework project on this OS has not been verified yet.";
const NET_FW_NO_DEBUG: &str = "Debugging .NET Framework projects is not supported in this version of Forge. Debugging covers .NET 8 and later.";

/// Work out what Forge can do with a project on this OS with these tools.
/// Implements the matrix in `docs/ARCHITECTURE.md` section 4.
pub fn support_tier(info: &StaticProjectInfo, os: Os, toolchain: &Toolchain) -> SupportAssessment {
    let mut a = assess(info, os, toolchain);
    if !toolchain.has_dotnet() {
        // Without the SDK nothing can be evaluated or built, whatever else
        // is installed (D8: the SDK is the only required toolchain).
        if !matches!(a.load, Tier::Unsupported(_)) {
            a.load = degraded(
                "Showing only what the project file says. Install the .NET SDK for full details.",
            );
        }
        for t in [&mut a.build, &mut a.run, &mut a.debug] {
            if !matches!(t, Tier::Unsupported(_)) {
                *t = unsupported(NO_SDK);
            }
        }
    }
    a
}

fn assess(info: &StaticProjectInfo, os: Os, toolchain: &Toolchain) -> SupportAssessment {
    // Non-.NET and unknown project types: shown, never hidden or rewritten.
    match &info.kind {
        ProjectKind::Cpp => {
            return SupportAssessment::all(unsupported(
                "C++ projects (.vcxproj) need the Microsoft C++ toolchain. Forge shows them but cannot load, build or run them.",
            ));
        }
        ProjectKind::Database => {
            return SupportAssessment::all(unsupported(
                "Database projects need Visual Studio components. Forge shows them but cannot load, build or run them.",
            ));
        }
        ProjectKind::Unknown(_) => {
            return SupportAssessment::all(unsupported(
                "Forge does not recognise this project type. It is shown but not loaded, built or run.",
            ));
        }
        ProjectKind::SharedProject => {
            return SupportAssessment {
                load: Tier::Supported,
                build: Tier::Supported,
                run: unsupported(
                    "A shared project has nothing to run by itself. Run a project that references it.",
                ),
                debug: unsupported(
                    "A shared project has nothing to debug by itself. Debug a project that references it.",
                ),
            };
        }
        ProjectKind::CSharp | ProjectKind::VisualBasic | ProjectKind::FSharp => {}
    }

    let vs = os.is_windows() && toolchain.has_vs_msbuild();
    let desktop = info.use_wpf || info.use_windows_forms;

    if !info.targets_net_framework() {
        return assess_modern(info, os);
    }

    // .NET Framework targets from here on.
    let debug = if info.targets_modern_dotnet() {
        match modern_debug(os) {
            Tier::Supported => degraded(
                "Only the modern .NET target of this project can be debugged, not its .NET Framework target.",
            ),
            other => other,
        }
    } else {
        unsupported(NET_FW_NO_DEBUG)
    };

    if info.style == ProjectStyle::Sdk {
        let (load, build) = if desktop && !os.is_windows() {
            (degraded(NOT_VERIFIED), degraded(NOT_VERIFIED))
        } else {
            (Tier::Supported, Tier::Supported)
        };
        let run = if os.is_windows() || info.targets_modern_dotnet() {
            Tier::Supported
        } else if desktop {
            unsupported("Windows Forms and WPF apps only run on Windows.")
        } else {
            degraded(NO_MONO)
        };
        SupportAssessment {
            load,
            build,
            run,
            debug,
        }
    } else {
        let load = if vs {
            Tier::Supported
        } else if os.is_windows() {
            degraded(
                "This classic project is read with the .NET SDK's MSBuild rather than Visual Studio's, so some legacy features may be missing.",
            )
        } else {
            degraded(NOT_VERIFIED)
        };
        let build = if vs {
            Tier::Supported
        } else {
            degraded(
                "Built with the .NET SDK. Forge supplies .NET Framework reference assemblies from NuGet if no targeting pack is installed.",
            )
        };
        let run = if os.is_windows() {
            Tier::Supported
        } else {
            degraded(NO_MONO)
        };
        let mut a = SupportAssessment {
            load,
            build,
            run,
            debug,
        };

        if info.has_packages_config {
            let t = if vs {
                degraded(
                    "Packages are restored with the Visual Studio MSBuild already installed on this PC. The .NET SDK cannot restore packages.config projects.",
                )
            } else {
                unsupported(
                    "This project restores NuGet packages through packages.config, which the .NET SDK cannot do. Forge will not convert your project files.",
                )
            };
            a.build = a.build.worse(t);
        }
        if !info.package_references.is_empty() {
            let t = if vs {
                Tier::Supported
            } else {
                unsupported(
                    "This classic project uses PackageReference, which the .NET SDK cannot resolve for non-SDK projects. Building it needs Visual Studio's MSBuild.",
                )
            };
            a.build = a.build.worse(t);
        }
        if info.has_com_references {
            let t = if vs {
                degraded(
                    "COM references are built with the Visual Studio MSBuild already installed on this PC.",
                )
            } else {
                unsupported(
                    "COM references cannot be built by the .NET SDK. They need Visual Studio's MSBuild on Windows.",
                )
            };
            a.build = a.build.worse(t);
        }
        if info.is_system_web_app() {
            a.load = a.load.worse(degraded(
                "This ASP.NET web application imports Visual Studio web targets, so it can only be partly analysed.",
            ));
            let t = if vs {
                degraded(
                    "ASP.NET (System.Web) projects can be built with the Visual Studio MSBuild already installed on this PC. Running them is not supported.",
                )
            } else {
                unsupported(
                    "ASP.NET (System.Web) projects need Visual Studio's web build targets, which are not part of the .NET SDK.",
                )
            };
            a.build = a.build.worse(t);
            a.run = unsupported(
                "ASP.NET (System.Web) applications need IIS or IIS Express to run. Forge cannot run them.",
            );
        }
        if matches!(a.build, Tier::Unsupported(_)) && !matches!(a.run, Tier::Unsupported(_)) {
            a.run = unsupported("This project cannot be built here, so it cannot be run.");
        }
        a
    }
}

fn assess_modern(info: &StaticProjectInfo, os: Os) -> SupportAssessment {
    let windows_only = info
        .target_frameworks
        .iter()
        .any(|t| t.to_ascii_lowercase().contains("-windows"))
        || info.use_wpf
        || info.use_windows_forms;
    if windows_only && !os.is_windows() {
        return SupportAssessment {
            load: Tier::Supported,
            build: degraded(
                "Windows desktop projects can only be built on this OS with EnableWindowsTargeting, which Forge does not set for you.",
            ),
            run: unsupported("Windows Forms and WPF apps only run on Windows."),
            debug: unsupported("Windows Forms and WPF apps only run on Windows."),
        };
    }
    SupportAssessment {
        load: Tier::Supported,
        build: Tier::Supported,
        run: Tier::Supported,
        debug: modern_debug(os),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(xml: &str) -> StaticProjectInfo {
        parse_project_xml(xml).unwrap()
    }

    #[test]
    fn sdk_style_detection_variants() {
        assert_eq!(
            parse(r#"<Project Sdk="Microsoft.NET.Sdk"/>"#).style,
            ProjectStyle::Sdk
        );
        assert_eq!(
            parse(r#"<Project><Sdk Name="Microsoft.NET.Sdk" /></Project>"#).style,
            ProjectStyle::Sdk
        );
        assert_eq!(
            parse(r#"<Project><Import Project="Sdk.props" Sdk="Microsoft.NET.Sdk" /></Project>"#)
                .style,
            ProjectStyle::Sdk
        );
        assert_eq!(
            parse(r#"<Project ToolsVersion="15.0" xmlns="http://schemas.microsoft.com/developer/msbuild/2003"/>"#).style,
            ProjectStyle::Legacy
        );
    }

    #[test]
    fn reads_properties_and_items() {
        let info = parse(
            "\u{feff}<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFrameworks>net8.0;net48</TargetFrameworks><OutputType>Exe</OutputType><UseWPF>true</UseWPF></PropertyGroup>\
<ItemGroup><ProjectReference Include=\"..\\Lib\\Lib.csproj\" /><PackageReference Include=\"A\" Version=\"1.2.3\" /><PackageReference Include=\"B\"><Version>4.5</Version></PackageReference><COMReference Include=\"x\"/></ItemGroup></Project>",
        );
        assert_eq!(info.target_frameworks, ["net8.0", "net48"]);
        assert_eq!(info.output_type.as_deref(), Some("Exe"));
        assert!(info.use_wpf);
        assert!(info.has_com_references);
        assert_eq!(info.project_references, ["..\\Lib\\Lib.csproj"]);
        assert_eq!(info.package_references.len(), 2);
        assert_eq!(info.package_references[0].version.as_deref(), Some("1.2.3"));
        assert_eq!(info.package_references[1].version.as_deref(), Some("4.5"));
        assert!(info.targets_net_framework() && info.targets_modern_dotnet());
    }

    #[test]
    fn legacy_markers_and_web_guid() {
        let info = parse(
            r#"<Project ToolsVersion="15.0"><PropertyGroup><TargetFrameworkVersion>v4.7.2</TargetFrameworkVersion><ProjectTypeGuids>{349c5851-65df-11da-9384-00065b846f21};{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}</ProjectTypeGuids></PropertyGroup><ItemGroup><None Include="packages.config" /></ItemGroup></Project>"#,
        );
        assert_eq!(info.target_framework_version.as_deref(), Some("v4.7.2"));
        assert!(info.has_packages_config);
        assert!(info.is_system_web_app());
        assert!(info.targets_net_framework());
    }

    #[test]
    fn malformed_xml_is_an_error_not_a_panic() {
        assert!(parse_project_xml("").is_err());
        assert!(parse_project_xml("<Project></Wrong>").is_err());
    }

    #[test]
    fn framework_tfm_classification() {
        for t in ["net48", "net472", "net35", "NET48"] {
            assert!(is_framework_tfm(t), "{t}");
        }
        for t in [
            "net8.0",
            "net10.0-windows",
            "netstandard2.0",
            "netcoreapp3.1",
        ] {
            assert!(!is_framework_tfm(t), "{t}");
        }
    }

    #[test]
    fn parses_msbuild_json() {
        let json = r#"{"Properties":{"TargetFramework":"net10.0","OutputType":"Exe"},"Items":{"ProjectReference":[],"PackageReference":[{"Identity":"Newtonsoft.Json","Version":"13.0.3","FullPath":"C:\\x"}]}}"#;
        let e = parse_evaluation(json).unwrap();
        assert_eq!(e.target_frameworks(), ["net10.0"]);
        assert_eq!(e.package_references[0].identity, "Newtonsoft.Json");
        assert_eq!(e.package_references[0].metadata["Version"], "13.0.3");
        assert!(parse_evaluation("garbage").is_err());
    }

    #[test]
    fn extracts_msbuild_error_code() {
        let out = "C:\\p\\web.csproj(24,3): error MSB4019: The imported project was not found.\r\n";
        let (code, msg) = first_msbuild_error(out).unwrap();
        assert_eq!(code.as_deref(), Some("MSB4019"));
        assert!(msg.starts_with("The imported project"));
        assert!(first_msbuild_error("all good").is_none());
    }

    // ---- support matrix ----

    fn info(xml: &str, ext: &str) -> StaticProjectInfo {
        let mut i = parse(xml);
        i.kind = ProjectKind::from_extension(ext).unwrap();
        i
    }

    fn sdk_only() -> Toolchain {
        Toolchain {
            dotnet: crate::toolchain::DotnetStatus::Installed {
                sdks: vec![],
                runtimes: vec![],
            },
            vs_msbuild: None,
        }
    }

    fn with_vs() -> Toolchain {
        Toolchain {
            vs_msbuild: Some(PathBuf::from("MSBuild.exe")),
            ..sdk_only()
        }
    }

    const MODERN: &str = r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup></Project>"#;
    const SDK_NET48: &str = r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net48</TargetFramework></PropertyGroup></Project>"#;
    const LEGACY: &str = r#"<Project ToolsVersion="15.0"><PropertyGroup><TargetFrameworkVersion>v4.7.2</TargetFrameworkVersion></PropertyGroup></Project>"#;

    #[test]
    fn modern_matrix() {
        let i = info(MODERN, "csproj");
        for os in [Os::Windows, Os::Linux] {
            let a = support_tier(&i, os, &sdk_only());
            assert_eq!(a.load, Tier::Supported);
            assert_eq!(a.build, Tier::Supported);
            assert_eq!(a.run, Tier::Supported);
            assert_eq!(a.debug, Tier::Supported);
        }
        let mac = support_tier(&i, Os::MacOsArm64, &sdk_only());
        assert!(matches!(mac.debug, Tier::Degraded(_)));
        let intel = support_tier(&i, Os::MacOsIntel, &sdk_only());
        assert!(matches!(intel.debug, Tier::Unsupported(_)));
        assert_eq!(intel.build, Tier::Supported);
    }

    #[test]
    fn sdk_net48_matrix() {
        let i = info(SDK_NET48, "csproj");
        let w = support_tier(&i, Os::Windows, &sdk_only());
        assert_eq!(
            (&w.load, &w.build, &w.run),
            (&Tier::Supported, &Tier::Supported, &Tier::Supported)
        );
        assert!(matches!(w.debug, Tier::Unsupported(_)));
        let l = support_tier(&i, Os::Linux, &sdk_only());
        assert_eq!(l.build, Tier::Supported);
        assert!(matches!(l.run, Tier::Degraded(_)));
        assert!(matches!(l.debug, Tier::Unsupported(_)));
    }

    #[test]
    fn legacy_matrix() {
        let i = info(LEGACY, "csproj");
        let w = support_tier(&i, Os::Windows, &sdk_only());
        assert!(matches!(w.load, Tier::Degraded(_)));
        assert!(matches!(w.build, Tier::Degraded(_)));
        assert_eq!(w.run, Tier::Supported);
        let v = support_tier(&i, Os::Windows, &with_vs());
        assert_eq!(v.load, Tier::Supported);
        assert_eq!(v.build, Tier::Supported);
        // The fallback is Windows only.
        let l = support_tier(&i, Os::Linux, &with_vs());
        assert!(matches!(l.build, Tier::Degraded(_)));
    }

    #[test]
    fn packages_config_matrix() {
        let mut i = info(LEGACY, "csproj");
        i.has_packages_config = true;
        let w = support_tier(&i, Os::Windows, &sdk_only());
        assert!(matches!(&w.build, Tier::Unsupported(r) if r.contains("packages.config")));
        assert!(matches!(w.run, Tier::Unsupported(_)));
        let v = support_tier(&i, Os::Windows, &with_vs());
        assert!(matches!(v.build, Tier::Degraded(_)));
        let l = support_tier(&i, Os::Linux, &with_vs());
        assert!(matches!(l.build, Tier::Unsupported(_)));
    }

    #[test]
    fn system_web_matrix() {
        let i = info(
            r#"<Project ToolsVersion="15.0"><PropertyGroup><TargetFrameworkVersion>v4.7.2</TargetFrameworkVersion></PropertyGroup><Import Project="$(VSToolsPath)\WebApplications\Microsoft.WebApplication.targets" /></Project>"#,
            "csproj",
        );
        let w = support_tier(&i, Os::Windows, &sdk_only());
        assert!(matches!(w.build, Tier::Unsupported(_)));
        assert!(matches!(w.run, Tier::Unsupported(_)));
        assert!(matches!(w.debug, Tier::Unsupported(_)));
        let v = support_tier(&i, Os::Windows, &with_vs());
        assert!(matches!(v.build, Tier::Degraded(_)));
        assert!(matches!(v.run, Tier::Unsupported(_)));
    }

    #[test]
    fn vcxproj_and_unknown_are_unsupported_but_present() {
        let mut i = info(r#"<Project/>"#, "vcxproj");
        let a = support_tier(&i, Os::Windows, &with_vs());
        for t in [a.load, a.build, a.run, a.debug] {
            assert!(matches!(t, Tier::Unsupported(_)));
        }
        i.kind = ProjectKind::Unknown(".xyz".into());
        assert!(matches!(
            support_tier(&i, Os::Linux, &sdk_only()).load,
            Tier::Unsupported(_)
        ));
    }

    #[test]
    fn shared_project_matrix() {
        let i = info(r#"<Project/>"#, "shproj");
        let a = support_tier(&i, Os::Linux, &sdk_only());
        assert_eq!(a.load, Tier::Supported);
        assert_eq!(a.build, Tier::Supported);
    }

    #[test]
    fn no_dotnet_degrades_everything() {
        let i = info(MODERN, "csproj");
        let a = support_tier(&i, Os::Windows, &Toolchain::none());
        assert!(matches!(a.load, Tier::Degraded(_)));
        assert!(matches!(a.build, Tier::Unsupported(_)));
    }

    #[test]
    fn windows_desktop_modern_on_linux() {
        let i = info(
            r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net8.0-windows</TargetFramework><UseWPF>true</UseWPF></PropertyGroup></Project>"#,
            "csproj",
        );
        let a = support_tier(&i, Os::Linux, &sdk_only());
        assert!(matches!(a.build, Tier::Degraded(_)));
        assert!(matches!(a.run, Tier::Unsupported(_)));
    }

    #[test]
    fn multi_target_can_debug_modern_target() {
        let i = info(
            r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFrameworks>net8.0;net48</TargetFrameworks></PropertyGroup></Project>"#,
            "csproj",
        );
        let a = support_tier(&i, Os::Windows, &sdk_only());
        assert!(matches!(a.debug, Tier::Degraded(_)));
    }
}

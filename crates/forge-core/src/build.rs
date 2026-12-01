//! Building: choose an MSBuild (D8), build the command line, run it with
//! streamed output, and collect diagnostics.
//!
//! The .NET SDK (`dotnet build`) is the default. An already-installed Visual
//! Studio / Build Tools MSBuild is used only for scenarios the SDK cannot
//! handle (see [`select_msbuild_with_reason`]); the choice and the reason are
//! reported so the UI can show which MSBuild ran.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::diagnostics::{self, Diagnostic, LiveParser};
use crate::proc_tree::{self, Running};
use crate::project::{ProjectStyle, StaticProjectInfo};
use crate::toolchain::{DOTNET_ENV, Toolchain};

/// What to do with the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuildVerb {
    /// Incremental build.
    Build,
    /// Clean build (`dotnet build --no-incremental` / `-t:Rebuild`).
    Rebuild,
    /// Remove build outputs.
    Clean,
    /// NuGet restore only.
    Restore,
}

/// A build request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildRequest {
    /// `.sln`, `.slnx`, `.csproj` or `.vbproj`.
    pub target: PathBuf,
    /// What to do.
    pub verb: BuildVerb,
    /// Build configuration, `Debug` by default.
    pub configuration: String,
    /// Optional target framework moniker for multi-targeted projects.
    pub framework: Option<String>,
    /// Extra MSBuild properties (`-p:K=V`).
    pub properties: Vec<(String, String)>,
}

impl BuildRequest {
    /// A `Debug` request for `target` with no extras.
    pub fn new(target: impl Into<PathBuf>, verb: BuildVerb) -> BuildRequest {
        BuildRequest {
            target: target.into(),
            verb,
            configuration: "Debug".to_string(),
            framework: None,
            properties: Vec::new(),
        }
    }
}

/// Which MSBuild runs the build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MsBuildChoice {
    /// The .NET SDK (`dotnet build`).
    Dotnet,
    /// An already-installed Visual Studio / Build Tools `MSBuild.exe`.
    VsMsBuild(PathBuf),
}

/// Choose the MSBuild per D8. Convenience wrapper over
/// [`select_msbuild_with_reason`].
pub fn select_msbuild(
    request: &BuildRequest,
    toolchain: &Toolchain,
    static_info: Option<&StaticProjectInfo>,
) -> MsBuildChoice {
    select_msbuild_with_reason(request, toolchain, static_info).0
}

/// Choose the MSBuild per D8 and say why.
///
/// Rules: the .NET SDK is the default. The VS MSBuild is chosen only if one
/// is installed (`toolchain.vs_msbuild`, detected on Windows only) **and**
/// the project (`static_info`, `None` for solutions or unknown projects)
/// needs something the SDK cannot do: `packages.config` restore,
/// `Microsoft.WebApplication.targets` / System.Web web apps, a legacy
/// (non-SDK) project that imports VS targets, or COM references. `Clean`
/// never needs VS.
pub fn select_msbuild_with_reason(
    request: &BuildRequest,
    toolchain: &Toolchain,
    static_info: Option<&StaticProjectInfo>,
) -> (MsBuildChoice, String) {
    let sdk = |why: &str| (MsBuildChoice::Dotnet, why.to_string());
    let Some(info) = static_info else {
        return sdk("Using the .NET SDK (default).");
    };
    let Some(vs) = toolchain.vs_msbuild.as_ref() else {
        return sdk("Using the .NET SDK (no Visual Studio MSBuild installed).");
    };
    if request.verb == BuildVerb::Clean {
        return sdk("Using the .NET SDK (clean needs no Visual Studio targets).");
    }
    let reason = if info.has_packages_config {
        Some("packages.config restore is not supported by the .NET SDK")
    } else if info.is_system_web_app() {
        Some(
            "the project uses Microsoft.WebApplication.targets (System.Web), which the .NET SDK cannot build",
        )
    } else if info.has_com_references {
        Some("the project has COM references, which the .NET SDK cannot resolve")
    } else if info.style == ProjectStyle::Legacy {
        Some("the project is a legacy (non-SDK) project that needs Visual Studio targets")
    } else {
        None
    };
    match reason {
        Some(r) => (
            MsBuildChoice::VsMsBuild(vs.clone()),
            format!("Using the installed Visual Studio MSBuild: {r}."),
        ),
        None => sdk("Using the .NET SDK (default)."),
    }
}

/// Extra environment applied to every build/run process, on top of
/// [`DOTNET_ENV`].
pub const EXTRA_ENV: [(&str, &str); 1] = [("MSBUILDTERMINALLOGGER", "off")];

/// A fully-resolved process invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    /// Executable (`dotnet` or the VS `MSBuild.exe`).
    pub program: PathBuf,
    /// Arguments.
    pub args: Vec<OsString>,
}

/// Per-build artifact files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifacts {
    /// Directory holding the files below.
    pub dir: PathBuf,
    /// Binary log.
    pub binlog: PathBuf,
    /// `-flp1` errors-only log.
    pub errors_log: PathBuf,
    /// `-flp2` warnings-only log.
    pub warnings_log: PathBuf,
}

impl Artifacts {
    /// Artifact paths inside `dir`.
    pub fn in_dir(dir: &Path) -> Artifacts {
        Artifacts {
            dir: dir.to_path_buf(),
            binlog: dir.join("forge.binlog"),
            errors_log: dir.join("errors.log"),
            warnings_log: dir.join("warnings.log"),
        }
    }
}

/// Build the command line for `request` with `choice`, logging into
/// `artifacts`. Pure; spawns nothing.
///
/// Verified against .NET SDK 10.0.404: `dotnet restore` rejects `-c` and
/// `-f`, so they are omitted for [`BuildVerb::Restore`]; `-v:m` is added
/// because `dotnet clean` otherwise prints detailed output.
pub fn build_command_line(
    request: &BuildRequest,
    choice: &MsBuildChoice,
    artifacts: &Artifacts,
) -> CommandLine {
    fn push(args: &mut Vec<OsString>, s: impl Into<OsString>) {
        args.push(s.into());
    }
    let mut args: Vec<OsString> = Vec::new();
    let a = &mut args;
    let program = match choice {
        MsBuildChoice::Dotnet => {
            push(
                a,
                match request.verb {
                    BuildVerb::Build | BuildVerb::Rebuild => "build",
                    BuildVerb::Clean => "clean",
                    BuildVerb::Restore => "restore",
                },
            );
            push(a, request.target.clone().into_os_string());
            if request.verb != BuildVerb::Restore {
                push(a, "-c");
                push(a, request.configuration.as_str());
                if let Some(f) = &request.framework {
                    push(a, "-f");
                    push(a, f.as_str());
                }
            }
            if request.verb == BuildVerb::Rebuild {
                push(a, "--no-incremental");
            }
            for s in ["-nologo", "-tl:off", "-v:m", "-nodeReuse:false"] {
                push(a, s);
            }
            PathBuf::from("dotnet")
        }
        MsBuildChoice::VsMsBuild(exe) => {
            push(a, request.target.clone().into_os_string());
            match request.verb {
                BuildVerb::Build => {
                    push(a, "-t:Build");
                    push(a, "-restore");
                }
                BuildVerb::Rebuild => {
                    push(a, "-t:Rebuild");
                    push(a, "-restore");
                }
                BuildVerb::Clean => push(a, "-t:Clean"),
                BuildVerb::Restore => push(a, "-t:Restore"),
            }
            if request.verb != BuildVerb::Clean {
                push(a, "-p:RestorePackagesConfig=true");
                // NuGet's packages.config restore needs a SolutionDir; when a lone
                // project is built (no .sln/.slnx), use the project's directory, which
                // matches the conventional `packages/` folder next to it.
                let is_solution = request.target.extension().is_some_and(|e| {
                    e.eq_ignore_ascii_case("sln") || e.eq_ignore_ascii_case("slnx")
                });
                if !is_solution && let Some(dir) = request.target.parent() {
                    let mut prop = std::ffi::OsString::from("-p:SolutionDir=");
                    prop.push(dir.as_os_str());
                    prop.push(std::path::MAIN_SEPARATOR_STR);
                    push(a, prop);
                }
            }
            if request.verb != BuildVerb::Restore {
                push(a, format!("-p:Configuration={}", request.configuration));
                if let Some(f) = &request.framework {
                    push(a, format!("-p:TargetFramework={f}"));
                }
            }
            for s in ["-nologo", "-v:m", "-nodeReuse:false"] {
                push(a, s);
            }
            exe.clone()
        }
    };
    push(a, format!("-bl:{}", artifacts.binlog.display()));
    push(
        a,
        format!(
            "-flp1:logfile={};errorsonly",
            artifacts.errors_log.display()
        ),
    );
    push(
        a,
        format!(
            "-flp2:logfile={};warningsonly",
            artifacts.warnings_log.display()
        ),
    );
    for (k, v) in &request.properties {
        push(a, format!("-p:{k}={v}"));
    }
    CommandLine { program, args }
}

/// Environment for build/run processes.
pub fn process_env() -> impl Iterator<Item = (&'static str, &'static str)> {
    DOTNET_ENV.into_iter().chain(EXTRA_ENV)
}

/// Something streamed from a running build.
#[derive(Debug, Clone)]
pub enum BuildEvent {
    /// One stdout/stderr line.
    Output(String),
    /// A diagnostic seen live (de-duplicated).
    Diagnostic(Diagnostic),
    /// The build ended. Always the last event.
    Finished(BuildOutcome),
}

/// Final result of a build.
#[derive(Debug, Clone)]
pub struct BuildOutcome {
    /// Exit code 0.
    pub success: bool,
    /// Process exit code (`None` if killed by a signal).
    pub exit_code: Option<i32>,
    /// De-duplicated diagnostics; the `-flp` logs are authoritative, with any
    /// streamed-only diagnostics appended.
    pub diagnostics: Vec<Diagnostic>,
    /// Wall-clock duration.
    pub duration: Duration,
    /// The binary log, if one was written.
    pub binlog: Option<PathBuf>,
    /// Which MSBuild ran.
    pub msbuild: MsBuildChoice,
    /// Why that MSBuild was chosen (empty if the caller chose directly).
    pub msbuild_reason: String,
    /// The build was cancelled with [`BuildHandle::cancel`].
    pub cancelled: bool,
}

/// Why a build could not start.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// The choice needs `dotnet`, which is not installed / not on PATH.
    #[error("could not start the build process: {0}")]
    Spawn(#[from] std::io::Error),
    /// The artifacts directory could not be created.
    #[error("could not create the build log directory: {0}")]
    ArtifactDir(std::io::Error),
}

/// Cloneable, thread-safe handle that kills a build's (or run's) whole
/// process tree. Lets one thread consume the events while another (e.g. a
/// UI "Stop" button) cancels.
#[derive(Debug, Clone)]
pub struct Canceller(pub(crate) Running);

impl Canceller {
    /// Kill the process tree. Safe to call repeatedly or after exit.
    pub fn cancel(&self) {
        self.0.kill();
    }
}

/// A running build.
pub struct BuildHandle {
    running: Running,
    events: Receiver<BuildEvent>,
    artifacts: Artifacts,
}

impl BuildHandle {
    /// Receiver of [`BuildEvent`]s; ends with `Finished`.
    pub fn events(&self) -> &Receiver<BuildEvent> {
        &self.events
    }

    /// OS process id of the root build process.
    pub fn pid(&self) -> u32 {
        self.running.pid
    }

    /// Log files for this build.
    pub fn artifacts(&self) -> &Artifacts {
        &self.artifacts
    }

    /// Kill the whole process tree (MSBuild worker nodes included). The
    /// `Finished` event follows with `cancelled: true`.
    pub fn cancel(&self) {
        self.running.kill();
    }

    /// A [`Canceller`] usable from another thread.
    pub fn canceller(&self) -> Canceller {
        Canceller(self.running.clone())
    }

    /// Block until the build finishes, discarding streamed events.
    pub fn wait(self) -> BuildOutcome {
        loop {
            match self.events.recv() {
                Ok(BuildEvent::Finished(o)) => return o,
                Ok(_) => {}
                Err(_) => unreachable!("build thread always sends Finished"),
            }
        }
    }
}

static BUILD_COUNTER: AtomicU64 = AtomicU64::new(0);

fn new_artifacts_dir() -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!(
        "forge-build-{}-{}",
        std::process::id(),
        BUILD_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn read_log(path: &Path) -> Vec<Diagnostic> {
    std::fs::read(path)
        .map(|b| diagnostics::parse_log(&String::from_utf8_lossy(&b)))
        .unwrap_or_default()
}

/// Start a build. Output, live diagnostics and the final outcome arrive on
/// [`BuildHandle::events`].
pub fn start_build(
    request: &BuildRequest,
    choice: &MsBuildChoice,
) -> Result<BuildHandle, BuildError> {
    start_build_with_reason(request, choice, "")
}

/// Like [`start_build`], recording why `choice` was made in the outcome.
pub fn start_build_with_reason(
    request: &BuildRequest,
    choice: &MsBuildChoice,
    reason: &str,
) -> Result<BuildHandle, BuildError> {
    let artifacts = Artifacts::in_dir(&new_artifacts_dir().map_err(BuildError::ArtifactDir)?);
    let line = build_command_line(request, choice, &artifacts);
    let mut cmd = Command::new(&line.program);
    cmd.args(&line.args).envs(process_env());
    if let Some(dir) = request
        .target
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
    {
        cmd.current_dir(dir);
    }

    let (tx, rx): (Sender<BuildEvent>, Receiver<BuildEvent>) = mpsc::channel();
    let live = Arc::new(Mutex::new((LiveParser::new(), Vec::<Diagnostic>::new())));
    let started = Instant::now();

    let tx_line = Mutex::new(tx.clone());
    let live_line = live.clone();
    let on_line = move |text: String| {
        let diag = {
            let mut g = live_line.lock().unwrap_or_else(|e| e.into_inner());
            let d = g.0.feed(&text);
            if let Some(d) = &d {
                g.1.push(d.clone());
            }
            d
        };
        let tx = tx_line.lock().unwrap_or_else(|e| e.into_inner());
        let _ = tx.send(BuildEvent::Output(text));
        if let Some(d) = diag {
            let _ = tx.send(BuildEvent::Diagnostic(d));
        }
    };

    let arts = artifacts.clone();
    let msbuild = choice.clone();
    let msbuild_reason = reason.to_string();
    let on_exit = move |code: Option<i32>, cancelled: bool| {
        let streamed = std::mem::take(&mut live.lock().unwrap_or_else(|e| e.into_inner()).1);
        let mut flp = read_log(&arts.errors_log);
        flp.extend(read_log(&arts.warnings_log));
        let outcome = BuildOutcome {
            // On Unix, dotnet can exit 0 after handling SIGTERM; a
            // cancelled build is never a success.
            success: code == Some(0) && !cancelled,
            exit_code: code,
            diagnostics: diagnostics::merge_authoritative(flp, streamed),
            duration: started.elapsed(),
            binlog: arts.binlog.is_file().then(|| arts.binlog.clone()),
            msbuild,
            msbuild_reason,
            cancelled,
        };
        let _ = tx.send(BuildEvent::Finished(outcome));
    };

    let running = proc_tree::spawn_streaming(&mut cmd, on_line, on_exit)?;
    Ok(BuildHandle {
        running,
        events: rx,
        artifacts,
    })
}

/// Distinct files mentioned by error diagnostics (handy for the UI).
pub fn error_files(outcome: &BuildOutcome) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    outcome
        .diagnostics
        .iter()
        .filter(|d| d.severity == diagnostics::Severity::Error)
        .filter_map(|d| d.file.clone())
        .filter(|f| seen.insert(f.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::solution::ProjectKind;
    use crate::toolchain::DotnetStatus;

    fn info() -> StaticProjectInfo {
        StaticProjectInfo {
            path: PathBuf::from("a.csproj"),
            kind: ProjectKind::CSharp,
            style: ProjectStyle::Sdk,
            target_frameworks: vec!["net10.0".into()],
            target_framework_version: None,
            output_type: Some("Exe".into()),
            project_references: vec![],
            package_references: vec![],
            has_packages_config: false,
            project_type_guids: vec![],
            imports_web_application_targets: false,
            use_wpf: false,
            use_windows_forms: false,
            has_com_references: false,
        }
    }

    fn tc(vs: bool) -> Toolchain {
        Toolchain {
            dotnet: DotnetStatus::Installed {
                sdks: vec![],
                runtimes: vec![],
            },
            vs_msbuild: vs.then(|| PathBuf::from("C:\\VS\\MSBuild.exe")),
        }
    }

    fn req(verb: BuildVerb) -> BuildRequest {
        BuildRequest::new("a.csproj", verb)
    }

    fn choose(verb: BuildVerb, vs: bool, i: Option<&StaticProjectInfo>) -> MsBuildChoice {
        select_msbuild(&req(verb), &tc(vs), i)
    }

    #[test]
    fn sdk_project_uses_dotnet_even_with_vs() {
        assert_eq!(
            choose(BuildVerb::Build, true, Some(&info())),
            MsBuildChoice::Dotnet
        );
        assert_eq!(choose(BuildVerb::Build, true, None), MsBuildChoice::Dotnet);
    }

    #[test]
    fn scenarios_pick_vs_when_installed() {
        let vs = MsBuildChoice::VsMsBuild(PathBuf::from("C:\\VS\\MSBuild.exe"));
        let mut cases = Vec::new();
        let mut i = info();
        i.has_packages_config = true;
        cases.push(i);
        let mut i = info();
        i.imports_web_application_targets = true;
        cases.push(i);
        let mut i = info();
        i.has_com_references = true;
        cases.push(i);
        let mut i = info();
        i.style = ProjectStyle::Legacy;
        cases.push(i);
        for c in &cases {
            assert_eq!(choose(BuildVerb::Build, true, Some(c)), vs);
            assert_eq!(choose(BuildVerb::Restore, true, Some(c)), vs);
            // Never without an installed VS (D8: SDK-only path).
            assert_eq!(
                choose(BuildVerb::Build, false, Some(c)),
                MsBuildChoice::Dotnet
            );
            // Clean never needs VS.
            assert_eq!(
                choose(BuildVerb::Clean, true, Some(c)),
                MsBuildChoice::Dotnet
            );
        }
    }

    #[test]
    fn reason_names_the_scenario() {
        let mut i = info();
        i.has_packages_config = true;
        let (c, why) = select_msbuild_with_reason(&req(BuildVerb::Restore), &tc(true), Some(&i));
        assert!(matches!(c, MsBuildChoice::VsMsBuild(_)));
        assert!(why.contains("packages.config"), "{why}");
    }

    fn strs(c: &CommandLine) -> Vec<String> {
        c.args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn dotnet_command_line() {
        let a = Artifacts::in_dir(Path::new("T"));
        let mut r = req(BuildVerb::Rebuild);
        r.framework = Some("net10.0".into());
        r.properties.push(("K".into(), "V".into()));
        let c = build_command_line(&r, &MsBuildChoice::Dotnet, &a);
        assert_eq!(c.program, PathBuf::from("dotnet"));
        let s = strs(&c);
        assert_eq!(&s[..2], ["build", "a.csproj"]);
        for want in [
            "-c",
            "Debug",
            "-f",
            "net10.0",
            "--no-incremental",
            "-nologo",
            "-tl:off",
            "-nodeReuse:false",
            "-p:K=V",
        ] {
            assert!(s.iter().any(|x| x == want), "missing {want}: {s:?}");
        }
        assert!(
            s.iter()
                .any(|x| x.starts_with("-bl:") && x.ends_with("forge.binlog"))
        );
        assert!(
            s.iter()
                .any(|x| x.starts_with("-flp1:logfile=") && x.ends_with("errors.log;errorsonly"))
        );
        assert!(
            s.iter().any(
                |x| x.starts_with("-flp2:logfile=") && x.ends_with("warnings.log;warningsonly")
            )
        );
    }

    #[test]
    fn dotnet_restore_has_no_config_or_framework() {
        let a = Artifacts::in_dir(Path::new("T"));
        let mut r = req(BuildVerb::Restore);
        r.framework = Some("net10.0".into());
        let s = strs(&build_command_line(&r, &MsBuildChoice::Dotnet, &a));
        assert_eq!(s[0], "restore");
        assert!(!s.iter().any(|x| x == "-c" || x == "-f"));
        let s = strs(&build_command_line(
            &req(BuildVerb::Clean),
            &MsBuildChoice::Dotnet,
            &a,
        ));
        assert_eq!(s[0], "clean");
    }

    #[test]
    fn vs_command_line() {
        let a = Artifacts::in_dir(Path::new("T"));
        let c = build_command_line(
            &req(BuildVerb::Rebuild),
            &MsBuildChoice::VsMsBuild(PathBuf::from("C:\\VS\\MSBuild.exe")),
            &a,
        );
        assert_eq!(c.program, PathBuf::from("C:\\VS\\MSBuild.exe"));
        let s = strs(&c);
        for want in [
            "-t:Rebuild",
            "-restore",
            "-p:RestorePackagesConfig=true",
            "-p:Configuration=Debug",
        ] {
            assert!(s.iter().any(|x| x == want), "missing {want}: {s:?}");
        }
    }
}

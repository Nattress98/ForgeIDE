//! netcoredbg (Samsung, MIT) acquisition and the Forge launch recipe.
//!
//! The DAP client in [`crate::dap`] is engine-agnostic; everything specific
//! to netcoredbg lives here: pinned per-OS release assets with SHA-256
//! checksums (D5), download + verify + extract, the adapter command line, and
//! the translation of a .NET project (plus an optional launch profile) into
//! the DAP `launch` arguments. netcoredbg does not read `launchSettings.json`
//! or build, so Forge owns both (see `docs/research/04-debugging.md` §5).
//!
//! Assets come only from <https://github.com/Samsung/netcoredbg/releases>.
//! Version choice:
//!
//! * win-x64 and osx-arm64 use 3.2.0-1092.
//! * Linux uses 3.1.3-1062: the 3.2.0 Linux binaries need glibc 2.38 and
//!   GLIBCXX_3.4.32 (3.1.3 needs 2.34), which breaks Debian 12 and Ubuntu
//!   22.04 (upstream issue #263). Both 3.1.3 Linux assets exist.
//! * osx-x64 has no asset in either release: unsupported (D5).

use crate::launch_settings::{LaunchProfile, split_command_line};
use crate::proc_tree;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Archive format of a release asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    /// `.zip` (extracted with the system `tar`, bsdtar on Windows/macOS).
    Zip,
    /// `.tar.gz`.
    TarGz,
}

/// One pinned release asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    /// Release tag, e.g. `3.2.0-1092`.
    pub version: &'static str,
    /// Asset file name.
    pub file_name: &'static str,
    /// Download URL.
    pub url: &'static str,
    /// Lower-case hex SHA-256 of the asset.
    pub sha256: &'static str,
    /// Archive format.
    pub archive: ArchiveKind,
    /// Executable name inside the extracted `netcoredbg/` folder.
    pub exe_name: &'static str,
}

/// Every pinned asset.
pub const ASSETS: [Asset; 4] = [
    Asset {
        version: "3.2.0-1092",
        file_name: "netcoredbg-win64.zip",
        url: "https://github.com/Samsung/netcoredbg/releases/download/3.2.0-1092/netcoredbg-win64.zip",
        sha256: "3c410a45fa502415203a94fcb88654af65bf8e3dac158a5527a722e7a6b9274a",
        archive: ArchiveKind::Zip,
        exe_name: "netcoredbg.exe",
    },
    Asset {
        version: "3.2.0-1092",
        file_name: "netcoredbg-osx-arm64.zip",
        url: "https://github.com/Samsung/netcoredbg/releases/download/3.2.0-1092/netcoredbg-osx-arm64.zip",
        sha256: "f4fa33b3ff874910cc184b4bb3b9c56d0abdf5c6521cee0b144d7c6e4a6e59ea",
        archive: ArchiveKind::Zip,
        exe_name: "netcoredbg",
    },
    Asset {
        version: "3.1.3-1062",
        file_name: "netcoredbg-linux-amd64.tar.gz",
        url: "https://github.com/Samsung/netcoredbg/releases/download/3.1.3-1062/netcoredbg-linux-amd64.tar.gz",
        sha256: "3814341c028c81ff7eea03ac316ad92e9ad7d705d2a00e3e3df269cdc241c763",
        archive: ArchiveKind::TarGz,
        exe_name: "netcoredbg",
    },
    Asset {
        version: "3.1.3-1062",
        file_name: "netcoredbg-linux-arm64.tar.gz",
        url: "https://github.com/Samsung/netcoredbg/releases/download/3.1.3-1062/netcoredbg-linux-arm64.tar.gz",
        sha256: "fc9efb691a53932a7fac4b9f67af68ad0c2a4cbe59cb2c1a3c44c64959df2ba4",
        archive: ArchiveKind::TarGz,
        exe_name: "netcoredbg",
    },
];

/// Errors from acquisition and launch preparation.
#[derive(Debug, thiserror::Error)]
pub enum NetcoredbgError {
    /// No netcoredbg build exists for this OS/architecture.
    #[error(
        "unsupported platform for the debugger: {os}-{arch} (D5: netcoredbg publishes no build for it)"
    )]
    UnsupportedPlatform {
        /// OS name as in `std::env::consts::OS`.
        os: String,
        /// Architecture as in `std::env::consts::ARCH`.
        arch: String,
    },
    /// Downloaded bytes do not match the pinned checksum.
    #[error("checksum mismatch for {file}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        /// Asset name.
        file: String,
        /// Pinned SHA-256.
        expected: String,
        /// Computed SHA-256.
        actual: String,
    },
    /// An external tool (`curl`, `tar`, `dotnet`) failed.
    #[error("{tool} failed: {detail}")]
    Tool {
        /// Tool name.
        tool: &'static str,
        /// Exit status and stderr.
        detail: String,
    },
    /// The project targets a framework the debugger cannot handle.
    #[error("{0}")]
    UnsupportedFramework(String),
    /// MSBuild output was unusable (e.g. the project has not been built).
    #[error("could not resolve the output assembly: {0}")]
    Resolve(String),
    /// Local I/O.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// The pinned asset for an OS/arch pair (`std::env::consts` names).
pub fn asset_for(os: &str, arch: &str) -> Result<&'static Asset, NetcoredbgError> {
    let file = match (os, arch) {
        ("windows", "x86_64") => "netcoredbg-win64.zip",
        ("macos", "aarch64") => "netcoredbg-osx-arm64.zip",
        ("linux", "x86_64") => "netcoredbg-linux-amd64.tar.gz",
        ("linux", "aarch64") => "netcoredbg-linux-arm64.tar.gz",
        _ => {
            return Err(NetcoredbgError::UnsupportedPlatform {
                os: os.to_owned(),
                arch: arch.to_owned(),
            });
        }
    };
    Ok(ASSETS
        .iter()
        .find(|a| a.file_name == file)
        .expect("asset table covers every mapped file"))
}

/// The pinned asset for the running platform.
pub fn current_asset() -> Result<&'static Asset, NetcoredbgError> {
    asset_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Whether the debugger can be installed on this platform.
pub fn is_supported() -> bool {
    current_asset().is_ok()
}

/// Arguments that put netcoredbg into DAP-over-stdio mode.
pub fn adapter_args() -> Vec<String> {
    vec!["--interpreter=vscode".to_owned()]
}

fn exe_path(tool_dir: &Path, asset: &Asset) -> PathBuf {
    tool_dir
        .join(asset.version)
        .join("netcoredbg")
        .join(asset.exe_name)
}

/// The installed `netcoredbg` executable under `tool_dir`, if present.
pub fn installed(tool_dir: &Path) -> Option<PathBuf> {
    let p = exe_path(tool_dir, current_asset().ok()?);
    p.is_file().then_some(p)
}

/// Lower-case hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Fail with [`NetcoredbgError::ChecksumMismatch`] unless `path` hashes to
/// `expected`.
pub fn verify_sha256(path: &Path, expected: &str) -> Result<(), NetcoredbgError> {
    let actual = sha256_file(path)?;
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(NetcoredbgError::ChecksumMismatch {
            file: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            expected: expected.to_owned(),
            actual,
        })
    }
}

pub(crate) fn run_tool(tool: &'static str, cmd: &mut Command) -> Result<(), NetcoredbgError> {
    proc_tree::prepare(cmd);
    let out = cmd.output().map_err(|e| NetcoredbgError::Tool {
        tool,
        detail: format!("could not start: {e}"),
    })?;
    if out.status.success() {
        Ok(())
    } else {
        Err(NetcoredbgError::Tool {
            tool,
            detail: format!(
                "{}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        })
    }
}

/// Download, verify and extract netcoredbg into `tool_dir`, returning the
/// executable path. A no-op if it is already installed. The archive is
/// downloaded with `curl`, verified against the pinned SHA-256 (a mismatch
/// deletes it and fails), and extracted with the system `tar` into a fresh
/// staging directory that is renamed into place only on success.
pub fn install(tool_dir: &Path) -> Result<PathBuf, NetcoredbgError> {
    let asset = current_asset()?;
    if let Some(p) = installed(tool_dir) {
        return Ok(p);
    }
    std::fs::create_dir_all(tool_dir)?;
    let stage = tool_dir.join(format!("{}.staging", asset.version));
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage)?;
    let result = install_into(asset, tool_dir, &stage);
    let _ = std::fs::remove_dir_all(&stage);
    result
}

fn install_into(asset: &Asset, tool_dir: &Path, stage: &Path) -> Result<PathBuf, NetcoredbgError> {
    let archive = stage.join(asset.file_name);
    run_tool(
        "curl",
        crate::proc_tree::no_window(&mut Command::new("curl"))
            .args(["--fail", "--silent", "--show-error", "--location"])
            .args(["--retry", "3", "--output"])
            .arg(&archive)
            .arg(asset.url),
    )?;
    verify_sha256(&archive, asset.sha256)?;
    let extracted = stage.join("x");
    std::fs::create_dir_all(&extracted)?;
    let flag = match asset.archive {
        ArchiveKind::Zip => "-xf",
        ArchiveKind::TarGz => "-xzf",
    };
    run_tool(
        "tar",
        crate::proc_tree::no_window(&mut Command::new("tar"))
            .arg(flag)
            .arg(&archive)
            .arg("-C")
            .arg(&extracted),
    )?;
    let exe = extracted.join("netcoredbg").join(asset.exe_name);
    if !exe.is_file() {
        return Err(NetcoredbgError::Tool {
            tool: "tar",
            detail: format!("archive did not contain netcoredbg/{}", asset.exe_name),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755))?;
    }
    let final_dir = tool_dir.join(asset.version);
    let _ = std::fs::remove_dir_all(&final_dir);
    std::fs::rename(&extracted, &final_dir)?;
    Ok(exe_path(tool_dir, asset))
}

// ---- launch recipe ----

/// Everything needed to start a debuggee, adapter-neutral.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchConfig {
    /// Executable to launch (`dotnet`).
    pub program: String,
    /// Arguments: the output assembly first, then the program arguments.
    pub args: Vec<String>,
    /// Working directory.
    pub cwd: PathBuf,
    /// Environment for the debuggee, in order.
    pub env: Vec<(String, String)>,
    /// Stop at the entry point.
    pub stop_at_entry: bool,
    /// Just-My-Code stepping.
    pub just_my_code: bool,
    /// Resolved target framework moniker, e.g. `net10.0`.
    pub target_framework: String,
    /// The output assembly (`TargetPath`).
    pub target_path: PathBuf,
}

impl LaunchConfig {
    /// The arguments of the DAP `launch` request.
    ///
    /// `program` is `dotnet` with the dll as its first argument, mirroring
    /// `dotnet app.dll` / what `dotnet run` does; this keeps working for
    /// framework-dependent apps without needing the apphost.
    pub fn to_launch_arguments(&self) -> Value {
        let env: serde_json::Map<String, Value> = self
            .env
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        json!({
            "program": self.program,
            "args": self.args,
            "cwd": self.cwd.to_string_lossy(),
            "env": env,
            "stopAtEntry": self.stop_at_entry,
            "justMyCode": self.just_my_code,
        })
    }
}

/// Properties returned by `dotnet msbuild -getProperty`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MsbuildProps {
    /// `TargetPath`.
    pub target_path: String,
    /// `TargetFramework` (empty for multi-targeted outer builds).
    pub target_framework: String,
    /// `TargetFrameworks`.
    pub target_frameworks: String,
}

/// Parse the JSON printed by `dotnet msbuild -getProperty:...`.
pub fn parse_msbuild_props(text: &str) -> Result<MsbuildProps, NetcoredbgError> {
    // MSBuild can print warnings before the JSON object.
    let start = text
        .find('{')
        .ok_or_else(|| NetcoredbgError::Resolve(format!("no JSON in output: {}", text.trim())))?;
    let v: Value = serde_json::from_str(&text[start..])
        .map_err(|e| NetcoredbgError::Resolve(format!("bad JSON: {e}")))?;
    let p = &v["Properties"];
    let g = |k: &str| p[k].as_str().unwrap_or_default().trim().to_owned();
    Ok(MsbuildProps {
        target_path: g("TargetPath"),
        target_framework: g("TargetFramework"),
        target_frameworks: g("TargetFrameworks"),
    })
}

/// Whether a TFM is a .NET Framework 4.x moniker (`net40` .. `net481`).
pub fn is_net_framework(tfm: &str) -> bool {
    let t = tfm.to_ascii_lowercase();
    let base = t.split('-').next().unwrap_or("");
    base.strip_prefix("net").is_some_and(|rest| {
        !rest.is_empty() && !rest.contains('.') && rest.chars().all(|c| c.is_ascii_digit())
    })
}

/// Refuse target frameworks the debugger cannot handle.
pub fn check_framework(tfm: &str) -> Result<(), NetcoredbgError> {
    if is_net_framework(tfm) {
        return Err(NetcoredbgError::UnsupportedFramework(format!(
            "debugging {tfm} (.NET Framework) is not supported (D6): netcoredbg only debugs .NET (CoreCLR); \
             build and run it, or multi-target a modern framework to debug"
        )));
    }
    if tfm.to_ascii_lowercase().starts_with("netstandard") {
        return Err(NetcoredbgError::UnsupportedFramework(format!(
            "{tfm} is a library-only target and cannot be launched"
        )));
    }
    Ok(())
}

/// For a multi-targeted project, the TFM to debug: the first modern
/// (non-net4x, non-netstandard) entry of `TargetFrameworks`.
pub fn pick_framework(target_frameworks: &str) -> Result<String, NetcoredbgError> {
    let all: Vec<&str> = target_frameworks
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    all.iter()
        .find(|t| check_framework(t).is_ok())
        .map(|t| (*t).to_owned())
        .ok_or_else(|| {
            NetcoredbgError::UnsupportedFramework(format!(
                "none of the target frameworks ({}) can be debugged (D6: .NET Framework is not supported)",
                all.join(", ")
            ))
        })
}

/// Pure launch-config construction from resolved MSBuild output.
pub fn build_launch_config(
    project: &Path,
    props: &MsbuildProps,
    profile: Option<&LaunchProfile>,
) -> Result<LaunchConfig, NetcoredbgError> {
    check_framework(&props.target_framework)?;
    if props.target_path.is_empty() {
        return Err(NetcoredbgError::Resolve(
            "MSBuild returned an empty TargetPath".into(),
        ));
    }
    let project_dir = project.parent().unwrap_or_else(|| Path::new("."));
    let target_path = PathBuf::from(&props.target_path);
    let mut args = vec![props.target_path.clone()];
    let mut env: Vec<(String, String)> = Vec::new();
    let mut cwd = project_dir.to_path_buf();
    if let Some(p) = profile {
        env.extend(p.environment_variables.iter().cloned());
        if let Some(url) = &p.application_url
            && !url.is_empty()
            && !env.iter().any(|(k, _)| k == "ASPNETCORE_URLS")
        {
            env.push(("ASPNETCORE_URLS".into(), url.clone()));
        }
        if let Some(a) = &p.command_line_args {
            args.extend(split_command_line(a));
        }
        if let Some(w) = &p.working_directory
            && !w.is_empty()
        {
            cwd = project_dir.join(w);
        }
    }
    Ok(LaunchConfig {
        program: "dotnet".into(),
        args,
        cwd,
        env,
        stop_at_entry: false,
        just_my_code: true,
        target_framework: props.target_framework.clone(),
        target_path,
    })
}

fn query_props(
    project: &Path,
    configuration: &str,
    framework: Option<&str>,
) -> Result<MsbuildProps, NetcoredbgError> {
    let mut cmd = Command::new("dotnet");
    cmd.arg("msbuild")
        .arg(project)
        .args([
            "-getProperty:TargetPath",
            "-getProperty:TargetFramework",
            "-getProperty:TargetFrameworks",
        ])
        .arg(format!("-p:Configuration={configuration}"));
    if let Some(f) = framework {
        cmd.arg(format!("-p:TargetFramework={f}"));
    }
    for (k, v) in crate::toolchain::DOTNET_ENV {
        cmd.env(k, v);
    }
    proc_tree::prepare(&mut cmd);
    let out = cmd.output().map_err(|e| NetcoredbgError::Tool {
        tool: "dotnet",
        detail: format!("could not start: {e}"),
    })?;
    if !out.status.success() {
        return Err(NetcoredbgError::Tool {
            tool: "dotnet msbuild",
            detail: format!(
                "{}: {}",
                out.status,
                String::from_utf8_lossy(&out.stdout).trim()
            ),
        });
    }
    parse_msbuild_props(&String::from_utf8_lossy(&out.stdout))
}

/// Resolve the output assembly and build the launch configuration for a
/// project, optionally targeting a specific `framework` of a multi-targeted
/// project (otherwise the first modern one is chosen). The project must be
/// built first (the caller's job, via [`crate::build`]).
pub fn prepare_launch_for(
    project: &Path,
    configuration: &str,
    framework: Option<&str>,
    launch_profile: Option<&LaunchProfile>,
) -> Result<LaunchConfig, NetcoredbgError> {
    let mut props = query_props(project, configuration, framework)?;
    if props.target_framework.is_empty() && !props.target_frameworks.is_empty() {
        let tfm = pick_framework(&props.target_frameworks)?;
        props = query_props(project, configuration, Some(&tfm))?;
    }
    build_launch_config(project, &props, launch_profile)
}

/// [`prepare_launch_for`] without an explicit framework.
pub fn prepare_launch(
    project: &Path,
    configuration: &str,
    launch_profile: Option<&LaunchProfile>,
) -> Result<LaunchConfig, NetcoredbgError> {
    prepare_launch_for(project, configuration, None, launch_profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_asset_selection() {
        let w = asset_for("windows", "x86_64").unwrap();
        assert_eq!(w.version, "3.2.0-1092");
        assert_eq!(w.exe_name, "netcoredbg.exe");
        assert_eq!(asset_for("macos", "aarch64").unwrap().version, "3.2.0-1092");
        assert_eq!(asset_for("linux", "x86_64").unwrap().version, "3.1.3-1062");
        assert_eq!(asset_for("linux", "aarch64").unwrap().version, "3.1.3-1062");
        for (os, arch) in [
            ("macos", "x86_64"),
            ("windows", "aarch64"),
            ("freebsd", "x86_64"),
        ] {
            let e = asset_for(os, arch).unwrap_err();
            assert!(matches!(e, NetcoredbgError::UnsupportedPlatform { .. }));
            assert!(e.to_string().contains("unsupported platform"));
        }
    }

    #[test]
    fn pinned_assets_are_well_formed() {
        for a in &ASSETS {
            assert!(
                a.url
                    .starts_with("https://github.com/Samsung/netcoredbg/releases/download/")
            );
            assert!(a.url.contains(a.version));
            assert!(a.url.ends_with(a.file_name));
            assert_eq!(a.sha256.len(), 64);
            assert!(a.sha256.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        }
    }

    #[test]
    fn checksum_verification() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.bin");
        std::fs::write(&f, b"abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_file(&f).unwrap(), abc);
        verify_sha256(&f, abc).unwrap();
        verify_sha256(&f, &abc.to_uppercase()).unwrap();
        let bad = "0".repeat(64);
        match verify_sha256(&f, &bad) {
            Err(NetcoredbgError::ChecksumMismatch {
                expected, actual, ..
            }) => {
                assert_eq!(expected, bad);
                assert_eq!(actual, abc);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn adapter_args_are_vscode_interpreter() {
        assert_eq!(adapter_args(), ["--interpreter=vscode"]);
    }

    #[test]
    fn framework_classification() {
        for t in ["net40", "net48", "net481", "net472-windows"] {
            assert!(is_net_framework(t), "{t}");
        }
        for t in [
            "net8.0",
            "net10.0",
            "net8.0-windows",
            "netcoreapp3.1",
            "netstandard2.0",
        ] {
            assert!(!is_net_framework(t), "{t}");
        }
        let e = check_framework("net48").unwrap_err().to_string();
        assert!(e.contains("not supported (D6)"), "{e}");
        assert!(check_framework("net10.0").is_ok());
        assert!(check_framework("netstandard2.0").is_err());
        assert_eq!(pick_framework("net48;net8.0;net10.0").unwrap(), "net8.0");
        assert!(pick_framework("net48;netstandard2.0").is_err());
    }

    #[test]
    fn parses_msbuild_json_with_noise() {
        let text = "warning MSB1234: x\r\n{\n  \"Properties\": {\n    \"TargetPath\": \"C:\\\\a\\\\bin\\\\Debug\\\\net10.0\\\\App.dll\",\n    \"TargetFramework\": \"net10.0\",\n    \"TargetFrameworks\": \"\"\n  }\n}\n";
        let p = parse_msbuild_props(text).unwrap();
        assert_eq!(p.target_path, "C:\\a\\bin\\Debug\\net10.0\\App.dll");
        assert_eq!(p.target_framework, "net10.0");
        assert!(parse_msbuild_props("nothing").is_err());
    }

    fn props() -> MsbuildProps {
        MsbuildProps {
            target_path: "/p/bin/Debug/net10.0/App.dll".into(),
            target_framework: "net10.0".into(),
            target_frameworks: String::new(),
        }
    }

    #[test]
    fn launch_config_plain() {
        let c = build_launch_config(Path::new("/p/App.csproj"), &props(), None).unwrap();
        assert_eq!(c.program, "dotnet");
        assert_eq!(c.args, ["/p/bin/Debug/net10.0/App.dll"]);
        assert_eq!(c.cwd, Path::new("/p"));
        assert!(c.env.is_empty());
        let v = c.to_launch_arguments();
        assert_eq!(v["program"], "dotnet");
        assert_eq!(v["args"][0], "/p/bin/Debug/net10.0/App.dll");
        assert_eq!(v["stopAtEntry"], false);
        assert_eq!(v["justMyCode"], true);
        assert!(v["env"].as_object().unwrap().is_empty());
    }

    #[test]
    fn launch_config_with_profile() {
        let profile = LaunchProfile {
            name: "https".into(),
            application_url: Some("https://localhost:7001;http://localhost:5001".into()),
            environment_variables: vec![("ASPNETCORE_ENVIRONMENT".into(), "Development".into())],
            command_line_args: Some("--foo \"bar baz\"".into()),
            working_directory: Some("sub".into()),
            ..Default::default()
        };
        let c = build_launch_config(Path::new("/p/App.csproj"), &props(), Some(&profile)).unwrap();
        assert_eq!(c.args[1..], ["--foo", "bar baz"]);
        assert_eq!(c.cwd, Path::new("/p").join("sub"));
        assert_eq!(
            c.env,
            [
                (
                    "ASPNETCORE_ENVIRONMENT".to_owned(),
                    "Development".to_owned()
                ),
                (
                    "ASPNETCORE_URLS".to_owned(),
                    "https://localhost:7001;http://localhost:5001".to_owned()
                )
            ]
        );
        let v = c.to_launch_arguments();
        assert_eq!(v["env"]["ASPNETCORE_ENVIRONMENT"], "Development");

        // An explicit ASPNETCORE_URLS in the profile wins over applicationUrl.
        let mut p2 = profile.clone();
        p2.environment_variables
            .push(("ASPNETCORE_URLS".into(), "http://x:1".into()));
        let c = build_launch_config(Path::new("/p/App.csproj"), &props(), Some(&p2)).unwrap();
        assert_eq!(
            c.env.iter().filter(|(k, _)| k == "ASPNETCORE_URLS").count(),
            1
        );
    }

    #[test]
    fn launch_config_refuses_net4x() {
        let mut p = props();
        p.target_framework = "net48".into();
        let e = build_launch_config(Path::new("/p/App.csproj"), &p, None).unwrap_err();
        assert!(matches!(e, NetcoredbgError::UnsupportedFramework(_)));
        assert!(e.to_string().contains("not supported (D6)"));
    }

    #[test]
    fn launch_config_needs_target_path() {
        let mut p = props();
        p.target_path.clear();
        assert!(matches!(
            build_launch_config(Path::new("/p/App.csproj"), &p, None),
            Err(NetcoredbgError::Resolve(_))
        ));
    }
}

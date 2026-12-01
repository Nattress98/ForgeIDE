//! Toolchain detection: the .NET SDK (the only required toolchain, D8) and an
//! optional, already-installed Visual Studio / Build Tools MSBuild (Windows
//! only, detection only; Forge never installs or suggests installing it).

use std::path::PathBuf;
use std::process::Command;

use serde::{Deserialize, Serialize};

/// Environment variables applied to every `dotnet` invocation Forge makes.
pub const DOTNET_ENV: [(&str, &str); 3] = [
    ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
    ("DOTNET_NOLOGO", "1"),
    ("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1"),
];

/// An installed .NET SDK.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SdkInfo {
    /// Version, e.g. `10.0.404`.
    pub version: String,
    /// Directory that contains the version folder, e.g. `C:\Program Files\dotnet\sdk`.
    pub path: PathBuf,
}

/// An installed .NET runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInfo {
    /// Runtime name, e.g. `Microsoft.NETCore.App`.
    pub name: String,
    /// Version, e.g. `10.0.12`.
    pub version: String,
    /// Directory that contains the version folder.
    pub path: PathBuf,
}

/// Whether the `dotnet` CLI is available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DotnetStatus {
    /// `dotnet` was not found on PATH.
    NotInstalled,
    /// `dotnet` was found.
    Installed {
        /// SDKs, in the order reported.
        sdks: Vec<SdkInfo>,
        /// Runtimes, in the order reported.
        runtimes: Vec<RuntimeInfo>,
    },
}

/// Everything Forge knows about the build tools on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Toolchain {
    /// The .NET SDK status.
    pub dotnet: DotnetStatus,
    /// Path to an already-installed VS / Build Tools `MSBuild.exe` (Windows
    /// only), used as an optional fallback for .NET Framework scenarios.
    pub vs_msbuild: Option<PathBuf>,
}

impl Toolchain {
    /// A toolchain with nothing installed.
    pub fn none() -> Toolchain {
        Toolchain {
            dotnet: DotnetStatus::NotInstalled,
            vs_msbuild: None,
        }
    }

    /// Whether the `dotnet` CLI is available.
    pub fn has_dotnet(&self) -> bool {
        matches!(self.dotnet, DotnetStatus::Installed { .. })
    }

    /// Whether the optional Visual Studio MSBuild fallback exists.
    pub fn has_vs_msbuild(&self) -> bool {
        self.vs_msbuild.is_some()
    }
}

/// Detect the toolchain. Never fails: absence is reported in the result.
pub fn detect() -> Toolchain {
    let dotnet = match (
        run_dotnet(&["--list-sdks"]),
        run_dotnet(&["--list-runtimes"]),
    ) {
        (Some(sdks), runtimes) => DotnetStatus::Installed {
            sdks: parse_sdks(&sdks),
            runtimes: runtimes.map(|r| parse_runtimes(&r)).unwrap_or_default(),
        },
        (None, Some(runtimes)) => DotnetStatus::Installed {
            sdks: Vec::new(),
            runtimes: parse_runtimes(&runtimes),
        },
        (None, None) => DotnetStatus::NotInstalled,
    };
    Toolchain {
        dotnet,
        vs_msbuild: detect_vs_msbuild(),
    }
}

fn run_dotnet(args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("dotnet");
    cmd.args(args).envs(DOTNET_ENV);
    crate::proc_tree::no_window(&mut cmd);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Split `10.0.404 [C:\Program Files\dotnet\sdk]` style text into the
/// leading words and the bracketed path.
fn split_bracket(line: &str) -> Option<(&str, PathBuf)> {
    let open = line.find('[')?;
    let close = line.rfind(']')?;
    if close <= open {
        return None;
    }
    Some((line[..open].trim(), PathBuf::from(&line[open + 1..close])))
}

/// Parse the output of `dotnet --list-sdks`.
pub fn parse_sdks(text: &str) -> Vec<SdkInfo> {
    text.lines()
        .filter_map(|l| {
            let (head, path) = split_bracket(l)?;
            (!head.is_empty()).then(|| SdkInfo {
                version: head.to_string(),
                path,
            })
        })
        .collect()
}

/// Parse the output of `dotnet --list-runtimes`.
pub fn parse_runtimes(text: &str) -> Vec<RuntimeInfo> {
    text.lines()
        .filter_map(|l| {
            let (head, path) = split_bracket(l)?;
            let (name, version) = head.split_once(' ')?;
            Some(RuntimeInfo {
                name: name.to_string(),
                version: version.trim().to_string(),
                path,
            })
        })
        .collect()
}

#[cfg(windows)]
fn detect_vs_msbuild() -> Option<PathBuf> {
    let pf86 = std::env::var_os("ProgramFiles(x86)")?;
    let vswhere = PathBuf::from(pf86)
        .join("Microsoft Visual Studio")
        .join("Installer")
        .join("vswhere.exe");
    if !vswhere.is_file() {
        return None;
    }
    let out = crate::proc_tree::no_window(&mut Command::new(vswhere))
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.Component.MSBuild",
            "-find",
            "MSBuild\\**\\Bin\\MSBuild.exe",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_vswhere_output(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(windows))]
fn detect_vs_msbuild() -> Option<PathBuf> {
    None
}

/// Pick the first existing path from `vswhere -find` output (one path per
/// line). Prefers a path that exists on disk.
pub fn parse_vswhere_output(text: &str) -> Option<PathBuf> {
    let paths: Vec<PathBuf> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect();
    paths
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .or_else(|| paths.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sdks() {
        let text = "8.0.404 [C:\\Program Files\\dotnet\\sdk]\r\n10.0.404 [/usr/share/dotnet/sdk]\n\nnoise\n";
        let sdks = parse_sdks(text);
        assert_eq!(sdks.len(), 2);
        assert_eq!(sdks[0].version, "8.0.404");
        assert_eq!(
            sdks[0].path,
            PathBuf::from("C:\\Program Files\\dotnet\\sdk")
        );
        assert_eq!(sdks[1].path, PathBuf::from("/usr/share/dotnet/sdk"));
    }

    #[test]
    fn parses_runtimes() {
        let text = "Microsoft.AspNetCore.App 10.0.11 [/x/shared/Microsoft.AspNetCore.App]\nMicrosoft.NETCore.App 8.0.31-preview.1 [/x/shared/Microsoft.NETCore.App]\n";
        let rt = parse_runtimes(text);
        assert_eq!(rt.len(), 2);
        assert_eq!(rt[0].name, "Microsoft.AspNetCore.App");
        assert_eq!(rt[1].version, "8.0.31-preview.1");
    }

    #[test]
    fn empty_output_gives_empty_lists() {
        assert!(parse_sdks("").is_empty());
        assert!(parse_runtimes("").is_empty());
        assert_eq!(parse_vswhere_output("\r\n"), None);
    }

    #[test]
    fn toolchain_flags() {
        let t = Toolchain::none();
        assert!(!t.has_dotnet());
        assert!(!t.has_vs_msbuild());
    }
}

//! Integration tests that run the real `dotnet msbuild` evaluation on the
//! `spikes/msbuild` fixtures. Skipped (with a message) when `dotnet` is not
//! on PATH. Evaluation does not build, and these tests check that no
//! `bin`/`obj` output appears in the fixtures.

use std::path::{Path, PathBuf};

use forge_core::project::{EvaluateError, evaluate};
use forge_core::toolchain::{Toolchain, detect};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("spikes")
        .join("msbuild")
}

/// Detect the toolchain, or print a skip message when `dotnet` is missing.
fn toolchain_or_skip() -> Option<Toolchain> {
    let tc = detect();
    if tc.has_dotnet() {
        Some(tc)
    } else {
        eprintln!("SKIPPED: dotnet is not on PATH");
        None
    }
}

fn build_output_dirs(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                if name == "bin" || name == "obj" {
                    found.push(e.path());
                } else {
                    pending.push(e.path());
                }
            }
        }
    }
    found.sort();
    found
}

#[test]
fn evaluates_fixtures_and_reports_structured_errors() {
    let Some(tc) = toolchain_or_skip() else {
        return;
    };
    let before = build_output_dirs(&fixtures());

    // Modern SDK-style console project.
    let modern = evaluate(&fixtures().join("modern").join("modern.csproj"), &tc).unwrap();
    assert_eq!(modern.target_frameworks(), ["net10.0"]);
    assert_eq!(modern.properties["OutputType"], "Exe");
    assert!(modern.project_references.is_empty());
    assert!(modern.package_references.is_empty());

    // SDK-style project targeting .NET Framework.
    let net48 = evaluate(
        &fixtures()
            .join("sdk-net48-lib")
            .join("sdk-net48-lib.csproj"),
        &tc,
    )
    .unwrap();
    assert_eq!(net48.target_frameworks(), ["net48"]);
    assert_eq!(net48.properties["OutputType"], "Library");

    // Legacy project that evaluates fine, with its PackageReference items.
    let legacy = evaluate(
        &fixtures()
            .join("legacy-pkgref-refasm")
            .join("legacy.csproj"),
        &tc,
    )
    .unwrap();
    assert_eq!(legacy.properties["TargetFrameworkVersion"], "v4.7.2");
    let names: Vec<&str> = legacy
        .package_references
        .iter()
        .map(|i| i.identity.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "Newtonsoft.Json",
            "Microsoft.NETFramework.ReferenceAssemblies"
        ]
    );
    assert_eq!(legacy.package_references[0].metadata["Version"], "13.0.3");

    // Legacy web project: MSB4019 (missing Microsoft.WebApplication.targets)
    // must come back as a structured error, not a panic.
    let err = evaluate(&fixtures().join("legacy-web").join("web.csproj"), &tc).unwrap_err();
    match err {
        EvaluateError::MsBuild {
            code,
            message,
            output,
        } => {
            assert_eq!(code.as_deref(), Some("MSB4019"), "output: {output}");
            assert!(message.contains("WebApplication"), "message: {message}");
        }
        other => panic!("expected MsBuild error, got {other:?}"),
    }

    assert_eq!(
        build_output_dirs(&fixtures()),
        before,
        "evaluation left bin/obj output"
    );
}

#[test]
fn evaluate_without_dotnet_is_a_structured_error() {
    let err = evaluate(Path::new("whatever.csproj"), &Toolchain::none()).unwrap_err();
    assert!(matches!(err, EvaluateError::DotnetNotInstalled));
}

#[test]
fn detect_lists_sdks_when_installed() {
    let Some(tc) = toolchain_or_skip() else {
        return;
    };
    match tc.dotnet {
        forge_core::toolchain::DotnetStatus::Installed { sdks, .. } => {
            assert!(!sdks.is_empty());
            assert!(sdks.iter().all(|s| !s.version.is_empty()));
        }
        forge_core::toolchain::DotnetStatus::NotInstalled => unreachable!(),
    }
}

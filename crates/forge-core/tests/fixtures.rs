//! Static classification of the `spikes/msbuild` fixtures, checked against
//! `docs/research/03-msbuild-legacy.md`. No process is spawned.

use std::path::PathBuf;

use forge_core::project::{
    Os, ProjectStyle, StaticProjectInfo, Tier, read_project_static, support_tier,
};
use forge_core::solution::{ProjectKind, Solution};
use forge_core::toolchain::{DotnetStatus, Toolchain};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("spikes")
        .join("msbuild")
}

fn read(rel: &str) -> StaticProjectInfo {
    let mut p = fixtures();
    for part in rel.split('/') {
        p.push(part);
    }
    read_project_static(&p).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn sdk_only() -> Toolchain {
    Toolchain {
        dotnet: DotnetStatus::Installed {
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

#[test]
fn modern_console() {
    let i = read("modern/modern.csproj");
    assert_eq!(i.style, ProjectStyle::Sdk);
    assert_eq!(i.target_frameworks, ["net10.0"]);
    assert_eq!(i.output_type.as_deref(), Some("Exe"));
    assert_eq!(i.kind, ProjectKind::CSharp);
    let a = support_tier(&i, Os::Windows, &sdk_only());
    assert_eq!(a.build, Tier::Supported);
    assert_eq!(a.debug, Tier::Supported);
}

#[test]
fn sdk_net48_library() {
    let i = read("sdk-net48-lib/sdk-net48-lib.csproj");
    assert_eq!(i.style, ProjectStyle::Sdk);
    assert!(i.targets_net_framework());
    let a = support_tier(&i, Os::Windows, &sdk_only());
    assert_eq!(a.build, Tier::Supported);
    assert!(matches!(a.debug, Tier::Unsupported(_)));
}

#[test]
fn legacy_net472_library() {
    let i = read("legacy-net472-lib/legacy.csproj");
    assert_eq!(i.style, ProjectStyle::Legacy);
    assert_eq!(i.target_framework_version.as_deref(), Some("v4.7.2"));
    assert!(!i.has_packages_config);
    assert!(i.package_references.is_empty());
    // Research 1: Win-SDK load S / build D; Win-BT all S.
    let w = support_tier(&i, Os::Windows, &sdk_only());
    assert!(matches!(w.build, Tier::Degraded(_)));
    assert_eq!(w.run, Tier::Supported);
    let v = support_tier(&i, Os::Windows, &with_vs());
    assert_eq!(v.build, Tier::Supported);
}

#[test]
fn legacy_packages_config() {
    let i = read("legacy-pkgconfig/legacy.csproj");
    assert_eq!(i.style, ProjectStyle::Legacy);
    assert!(i.has_packages_config);
    let w = support_tier(&i, Os::Windows, &sdk_only());
    assert!(matches!(w.build, Tier::Unsupported(_)));
    let v = support_tier(&i, Os::Windows, &with_vs());
    assert!(matches!(v.build, Tier::Degraded(_)));
}

#[test]
fn legacy_package_reference() {
    let i = read("legacy-pkgref-refasm/legacy.csproj");
    assert_eq!(i.style, ProjectStyle::Legacy);
    assert_eq!(i.package_references.len(), 2);
    assert_eq!(i.package_references[0].name, "Newtonsoft.Json");
    assert_eq!(i.package_references[0].version.as_deref(), Some("13.0.3"));
    assert!(!i.has_packages_config);
    // Research 1: restore ok but compile references are not resolved (U),
    // all S with VS MSBuild.
    let w = support_tier(&i, Os::Windows, &sdk_only());
    assert!(matches!(w.build, Tier::Unsupported(_)));
    let v = support_tier(&i, Os::Windows, &with_vs());
    assert_eq!(v.build, Tier::Supported);
}

#[test]
fn legacy_vb() {
    let i = read("legacy-vb/v.vbproj");
    assert_eq!(i.kind, ProjectKind::VisualBasic);
    assert_eq!(i.style, ProjectStyle::Legacy);
    // Research 1: VB legacy builds with dotnet build.
    let w = support_tier(&i, Os::Windows, &sdk_only());
    assert!(matches!(w.build, Tier::Degraded(_)));
}

#[test]
fn legacy_web_app() {
    let i = read("legacy-web/web.csproj");
    assert!(i.imports_web_application_targets);
    assert!(i.is_system_web_app());
    let w = support_tier(&i, Os::Windows, &sdk_only());
    assert!(matches!(w.build, Tier::Unsupported(_)));
    assert!(matches!(w.run, Tier::Unsupported(_)));
    let v = support_tier(&i, Os::Windows, &with_vs());
    assert!(matches!(v.build, Tier::Degraded(_)));
}

#[test]
fn desktop_fixtures() {
    let wf = read("winforms-net48/wf.csproj");
    assert!(wf.use_windows_forms && wf.targets_net_framework());
    assert_eq!(wf.output_type.as_deref(), Some("WinExe"));
    let wpf = read("wpf-net48/wpf.csproj");
    assert!(wpf.use_wpf && wpf.targets_net_framework());
    let wpf8 = read("wpf-net8/wpf8.csproj");
    assert!(wpf8.use_wpf && !wpf8.targets_net_framework());
    assert_eq!(wpf8.target_frameworks, ["net8.0-windows"]);
    // Windows-only UI cannot run on Linux/macOS.
    let a = support_tier(&wpf8, Os::Linux, &sdk_only());
    assert!(matches!(a.run, Tier::Unsupported(_)));
    let a = support_tier(&wpf, Os::Linux, &sdk_only());
    assert!(matches!(a.run, Tier::Unsupported(_)));
    let a = support_tier(&wf, Os::Windows, &sdk_only());
    assert_eq!(a.run, Tier::Supported);
}

#[test]
fn shared_project_and_consumer() {
    let app = read("shared/App/App.csproj");
    assert_eq!(app.style, ProjectStyle::Sdk);
    assert_eq!(app.target_frameworks, ["net8.0"]);
    let sh = read("shared/Shared/Shared.shproj");
    assert_eq!(sh.kind, ProjectKind::SharedProject);
    let a = support_tier(&sh, Os::Linux, &sdk_only());
    assert_eq!(a.build, Tier::Supported);
}

#[test]
fn mixed_solution_with_vcxproj() {
    let sln = Solution::load(&fixtures().join("mixed").join("m2.sln")).unwrap();
    let projects = sln.projects();
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0].kind, ProjectKind::CSharp);
    assert_eq!(projects[1].kind, ProjectKind::Cpp);
    assert!(projects.iter().all(|p| p.exists()));
    assert_eq!(sln.configurations.solution.len(), 1);
    assert_eq!(sln.configurations.projects.len(), 2);

    let native = read_project_static(&projects[1].path).unwrap();
    assert_eq!(native.kind, ProjectKind::Cpp);
    let a = support_tier(&native, Os::Windows, &with_vs());
    assert!(matches!(a.build, Tier::Unsupported(_)));
}

#[test]
fn slnx_fixture() {
    let sln = Solution::load(&fixtures().join("slnx").join("a.slnx")).unwrap();
    let projects = sln.projects();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].name, "sdk-net48-lib");
    assert!(projects[0].exists(), "{:?}", projects[0].path);
    assert!(
        projects[0]
            .path
            .ends_with(PathBuf::from("sdk-net48-lib").join("sdk-net48-lib.csproj"))
    );
}

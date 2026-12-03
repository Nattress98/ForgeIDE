//! Integration test: create a solution and projects with the real .NET CLI,
//! add a project to the solution, and add/list/remove a package from a local
//! feed (no network). Skipped when `dotnet` is not on PATH.

use std::path::Path;
use std::time::Duration;

use forge_core::nuget::{add_package, list_installed, remove_package, run_dotnet};
use forge_core::scaffold::{CreateRequest, create_project};
use forge_core::toolchain::detect;

#[test]
fn create_add_to_solution_and_manage_local_package() {
    let tc = detect();
    if !tc.has_dotnet() {
        eprintln!("SKIPPED: dotnet is not on PATH");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let t = Duration::from_secs(300);
    run_dotnet(
        &["new", "sln", "-n", "Demo", "-o", &root.to_string_lossy()],
        None,
        t,
    )
    .unwrap();
    let sln = [root.join("Demo.sln"), root.join("Demo.slnx")]
        .into_iter()
        .find(|p| p.is_file())
        .expect("solution created");

    let req = |template: &str, name: &str| CreateRequest {
        template: template.into(),
        name: name.into(),
        location: root.to_path_buf(),
        framework: None,
        solution: Some(sln.clone()),
    };
    let lib = create_project(&req("classlib", "Acme.Lib"), &tc).unwrap();
    let app = create_project(&req("console", "App"), &tc).unwrap();
    assert!(lib.project.is_file() && app.project.is_file());
    let sln_text = std::fs::read_to_string(&sln).unwrap();
    assert!(
        sln_text.contains("Acme.Lib.csproj") && sln_text.contains("App.csproj"),
        "{sln_text}"
    );

    // Existing folder is refused.
    assert!(
        create_project(&req("console", "App"), &tc)
            .unwrap_err()
            .contains("already exists")
    );

    // Pack the library into a local feed and manage it as a package.
    let feed = root.join("feed");
    run_dotnet(
        &[
            "pack",
            &lib.project.to_string_lossy(),
            "-o",
            &feed.to_string_lossy(),
        ],
        None,
        t,
    )
    .unwrap();
    let feed_s = feed.to_string_lossy().into_owned();
    add_package(&app.project, "Acme.Lib", Some("1.0.0"), Some(&feed_s)).unwrap();
    let pkgs = list_local(&app.project);
    assert!(
        pkgs.iter().any(|p| p.eq_ignore_ascii_case("Acme.Lib")),
        "{pkgs:?}"
    );
    remove_package(&app.project, "Acme.Lib").unwrap();
    assert!(
        !list_local(&app.project)
            .iter()
            .any(|p| p.eq_ignore_ascii_case("Acme.Lib"))
    );
}

fn list_local(project: &Path) -> Vec<String> {
    // `list_installed` also queries nuget.org for `--outdated` but ignores failures.
    list_installed(project)
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect()
}

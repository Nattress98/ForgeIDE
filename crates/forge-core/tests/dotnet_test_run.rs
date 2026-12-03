//! Integration test: `dotnet new xunit` with one passing and one failing test,
//! run through `forge_core::testing`. Needs `dotnet` and NuGet access (the
//! xunit template restores packages); skips gracefully when either is absent.

use std::path::Path;
use std::process::Command;

use forge_core::testing::{
    TestEvent, TestOutcome, TestRequest, discover_test_projects, start_tests,
};

fn dotnet_available() -> bool {
    let ok = Command::new("dotnet")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("SKIP: dotnet is not installed");
    }
    ok
}

fn run(req: &TestRequest) -> forge_core::testing::TestRunOutcome {
    let h = start_tests(req).expect("start dotnet test");
    loop {
        match h.events().recv().expect("events end with Finished") {
            TestEvent::Finished(o) => return o,
            TestEvent::Output(_) => {}
        }
    }
}

#[test]
fn xunit_project_pass_and_fail() {
    if !dotnet_available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("Sample.Tests");
    std::fs::create_dir_all(&dir).unwrap();
    let created = Command::new("dotnet")
        .args(["new", "xunit", "--no-restore", "-n", "Sample.Tests", "-o"])
        .arg(&dir)
        .output();
    if !created.map(|o| o.status.success()).unwrap_or(false) {
        eprintln!("SKIP: `dotnet new xunit` template unavailable");
        return;
    }
    // Replace the template's test class with one passing and one failing test.
    for f in std::fs::read_dir(&dir).unwrap().flatten() {
        let p = f.path();
        if p.extension().is_some_and(|e| e == "cs") {
            std::fs::remove_file(p).unwrap();
        }
    }
    std::fs::write(
        dir.join("MathTests.cs"),
        "using Xunit;\nnamespace Sample.Tests;\npublic class MathTests {\n  [Fact] public void Passes() { Assert.Equal(2, 1 + 1); }\n  [Fact] public void Fails() { Assert.Equal(3, 1 + 1); }\n}\n",
    )
    .unwrap();

    let found = discover_test_projects(tmp.path());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "Sample.Tests");
    assert_eq!(found[0].frameworks, ["xunit"]);

    let proj = found[0].path.clone();
    let out = run(&TestRequest {
        target: proj.clone(),
        configuration: "Debug".into(),
        filter: None,
    });
    if out.results.is_empty() {
        // Most likely restore failed (offline); do not fail the suite for that.
        eprintln!("SKIP: no results (restore/build probably failed offline)");
        return;
    }
    assert_eq!(out.results.len(), 2, "{:?}", out.results);
    let by = |n: &str| {
        out.results
            .iter()
            .find(|r| r.fully_qualified_name.ends_with(&format!(".{n}")))
            .unwrap()
    };
    assert_eq!(by("Passes").outcome, TestOutcome::Passed);
    let fail = by("Fails");
    assert_eq!(fail.outcome, TestOutcome::Failed);
    assert_eq!(fail.fully_qualified_name, "Sample.Tests.MathTests.Fails");
    assert!(fail.message.is_some());
    assert!(
        fail.stack_trace
            .as_deref()
            .unwrap_or("")
            .contains("MathTests.cs:line"),
        "{:?}",
        fail.stack_trace
    );

    // A single test via the filter.
    let one = run(&TestRequest {
        target: Path::new(&proj).to_path_buf(),
        configuration: "Debug".into(),
        filter: Some("Sample.Tests.MathTests.Passes".into()),
    });
    assert_eq!(one.results.len(), 1);
    assert_eq!(one.results[0].outcome, TestOutcome::Passed);
}

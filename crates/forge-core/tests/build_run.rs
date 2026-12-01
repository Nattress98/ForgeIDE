//! Integration tests for `build` and `run`. Fixtures are copied into a
//! tempdir first so the repository never gets `bin/` or `obj/`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use forge_core::build::{
    BuildEvent, BuildOutcome, BuildRequest, BuildVerb, MsBuildChoice, select_msbuild,
    start_build_with_reason,
};
use forge_core::diagnostics::Severity;
use forge_core::run::{RunEvent, RunRequest, start_run};
use forge_core::toolchain;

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

/// Copy the `modern` fixture into a fresh tempdir; returns (guard, csproj).
fn modern_copy() -> (tempfile::TempDir, PathBuf) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spikes/msbuild/modern");
    let dir = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(&src).unwrap() {
        let p = entry.unwrap().path();
        if p.is_file() {
            std::fs::copy(&p, dir.path().join(p.file_name().unwrap())).unwrap();
        }
    }
    let proj = dir.path().join("modern.csproj");
    assert!(proj.is_file());
    (dir, proj)
}

/// D8 fallback: a packages.config project is built with an already-installed
/// Visual Studio MSBuild (restore included). Skipped when VS is not present,
/// e.g. on Linux/macOS and on the SDK-only Windows job.
#[cfg(windows)]
#[test]
fn packages_config_builds_with_installed_vs_msbuild() {
    use forge_core::build::select_msbuild_with_reason;
    let tc = toolchain::detect();
    if tc.vs_msbuild.is_none() {
        eprintln!("SKIP: no Visual Studio MSBuild installed");
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spikes/msbuild/legacy-pkgconfig");
    let dir = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(&src).unwrap() {
        let p = entry.unwrap().path();
        if p.is_file() {
            std::fs::copy(&p, dir.path().join(p.file_name().unwrap())).unwrap();
        }
    }
    let proj = dir.path().join("legacy.csproj");
    let info = forge_core::project::read_project_static(&proj).unwrap();
    let req = BuildRequest::new(&proj, BuildVerb::Build);
    let (choice, reason) = select_msbuild_with_reason(&req, &tc, Some(&info));
    assert!(matches!(choice, MsBuildChoice::VsMsBuild(_)), "{reason}");
    let out = start_build_with_reason(&req, &choice, &reason)
        .unwrap()
        .wait();
    assert!(out.success, "{:?}", out.diagnostics);
    assert!(
        dir.path().join("packages/Newtonsoft.Json.13.0.3").is_dir(),
        "packages.config restore did not populate ./packages"
    );
}

fn pid_alive(pid: u32) -> bool {
    if cfg!(windows) {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .any(|t| t == pid.to_string())
    } else {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

fn wait_until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out waiting for {what}");
}

fn build(proj: &Path, verb: BuildVerb) -> BuildOutcome {
    let req = BuildRequest::new(proj, verb);
    let choice = select_msbuild(&req, &toolchain::detect(), None);
    assert_eq!(choice, MsBuildChoice::Dotnet);
    start_build_with_reason(&req, &choice, "test")
        .unwrap()
        .wait()
}

#[test]
fn successful_build_has_no_errors() {
    if !dotnet_available() {
        return;
    }
    let (_d, proj) = modern_copy();
    let out = build(&proj, BuildVerb::Build);
    assert!(out.success, "{:?}", out.diagnostics);
    assert_eq!(out.exit_code, Some(0));
    assert!(
        !out.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    );
    assert!(out.binlog.is_some_and(|b| b.is_file()));
    assert_eq!(out.msbuild, MsBuildChoice::Dotnet);
    assert_eq!(out.msbuild_reason, "test");

    // Clean and rebuild also work.
    assert!(build(&proj, BuildVerb::Clean).success);
    assert!(build(&proj, BuildVerb::Rebuild).success);
    assert!(build(&proj, BuildVerb::Restore).success);
}

#[test]
fn compile_error_is_reported_with_position() {
    if !dotnet_available() {
        return;
    }
    let (d, proj) = modern_copy();
    std::fs::write(
        d.path().join("Program.cs"),
        "int x = y;\nConsole.WriteLine(x);\n",
    )
    .unwrap();
    let req = BuildRequest::new(&proj, BuildVerb::Build);
    let handle = start_build_with_reason(&req, &MsBuildChoice::Dotnet, "").unwrap();
    let mut live = Vec::new();
    let mut lines = 0;
    let outcome = loop {
        match handle
            .events()
            .recv_timeout(Duration::from_secs(120))
            .unwrap()
        {
            BuildEvent::Output(_) => lines += 1,
            BuildEvent::Diagnostic(d) => live.push(d),
            BuildEvent::Finished(o) => break o,
        }
    };
    assert!(lines > 0);
    assert!(!outcome.success);
    let errors: Vec<_> = outcome
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    let e = errors[0];
    assert_eq!(e.code.as_deref(), Some("CS0103"));
    assert_eq!(
        e.file.as_ref().and_then(|f| f.file_name()).unwrap(),
        "Program.cs"
    );
    assert_eq!(e.range.map(|r| (r.0, r.1)), Some((1, 9)));
    // Streamed once despite the end-of-build summary repeating it.
    assert_eq!(live.len(), 1, "{live:?}");
}

#[test]
fn cancelling_a_build_kills_the_tree() {
    if !dotnet_available() {
        return;
    }
    let (d, proj) = modern_copy();
    let slow = if cfg!(windows) {
        "ping -n 120 127.0.0.1 &gt; nul"
    } else {
        "sleep 120"
    };
    let xml = format!(
        r#"<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net10.0</TargetFramework>
    <ImplicitUsings>enable</ImplicitUsings>
  </PropertyGroup>
  <Target Name="Slow" BeforeTargets="CoreCompile">
    <Message Importance="high" Text="SLOW_START" />
    <Exec Command="{slow}" />
  </Target>
</Project>"#
    );
    std::fs::write(&proj, xml).unwrap();
    let _keep = &d;
    let req = BuildRequest::new(&proj, BuildVerb::Build);
    let handle = start_build_with_reason(&req, &MsBuildChoice::Dotnet, "").unwrap();
    let pid = handle.pid();
    loop {
        match handle
            .events()
            .recv_timeout(Duration::from_secs(120))
            .unwrap()
        {
            BuildEvent::Output(l) if l.contains("SLOW_START") => break,
            BuildEvent::Finished(o) => panic!("finished early: {o:?}"),
            _ => {}
        }
    }
    std::thread::sleep(Duration::from_secs(1));
    let t = Instant::now();
    handle.cancel();
    let outcome = handle.wait();
    assert!(t.elapsed() < Duration::from_secs(30));
    assert!(outcome.cancelled);
    assert!(!outcome.success);
    wait_until("root build process to exit", 15, || !pid_alive(pid));
}

/// Program that prints its pid and then sleeps forever.
const SLEEPER: &str =
    "Console.WriteLine($\"PID:{Environment.ProcessId}\");\nThread.Sleep(Timeout.Infinite);\n";

#[test]
fn stopping_a_run_kills_the_tree() {
    if !dotnet_available() {
        return;
    }
    let (d, proj) = modern_copy();
    std::fs::write(d.path().join("Program.cs"), SLEEPER).unwrap();
    let handle = start_run(&RunRequest::new(&proj)).unwrap();
    let root = handle.pid();
    let app_pid = loop {
        match handle
            .events()
            .recv_timeout(Duration::from_secs(120))
            .unwrap()
        {
            RunEvent::Output(l) if l.starts_with("PID:") => {
                break l[4..].trim().parse::<u32>().unwrap();
            }
            RunEvent::Exited { .. } => panic!("exited early"),
            _ => {}
        }
    };
    assert_ne!(root, app_pid, "the app is a child of `dotnet run`");
    assert!(pid_alive(app_pid));
    handle.stop();
    loop {
        let ev = handle
            .events()
            .recv_timeout(Duration::from_secs(30))
            .unwrap();
        if let RunEvent::Exited { stopped, .. } = ev {
            assert!(stopped);
            break;
        }
    }
    wait_until("app process to exit", 15, || !pid_alive(app_pid));
    wait_until("dotnet run to exit", 15, || !pid_alive(root));
}

#[test]
fn run_captures_hello() {
    if !dotnet_available() {
        return;
    }
    let (_d, proj) = modern_copy();
    let handle = start_run(&RunRequest::new(&proj)).unwrap();
    let mut out = Vec::new();
    let code = loop {
        match handle
            .events()
            .recv_timeout(Duration::from_secs(120))
            .unwrap()
        {
            RunEvent::Output(l) => out.push(l),
            RunEvent::Diagnostic(_) => {}
            RunEvent::Exited { exit_code, stopped } => {
                assert!(!stopped);
                break exit_code;
            }
        }
    };
    assert_eq!(code, Some(0));
    assert!(out.iter().any(|l| l.contains("Hello, World!")), "{out:?}");
}

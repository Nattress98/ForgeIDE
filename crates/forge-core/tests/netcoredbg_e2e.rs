//! Acceptance gate for SLICE-07 core: drive a real netcoredbg over DAP.
//!
//! Skipped (with a message) when `dotnet` is missing, the platform has no
//! netcoredbg build, or `FORGE_SKIP_DEBUGGER_TESTS=1`. The tool is installed
//! into `<repo>/target/netcoredbg-tool` or `FORGE_NETCOREDBG_TOOL_DIR`.

use forge_core::dap::{DapClient, DapEvent, SessionConfig, SessionStart, SourceBreakpoint};
use forge_core::netcoredbg;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const CSPROJ: &str = r#"<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net10.0</TargetFramework>
    <Nullable>enable</Nullable>
    <ImplicitUsings>enable</ImplicitUsings>
  </PropertyGroup>
</Project>
"#;

const PROGRAM: &str = r#"namespace Demo;

public static class Program
{
    public static int Main()
    {
        int count = 41;
        string name = "Forge";
        count++; // BREAK
        int result = Compute(count); // AFTER
        Console.WriteLine($"{name} {result}");
        return 0;
    }

    public static int Compute(int value)
    {
        int doubled = value * 2; // INSIDE
        return doubled;
    }
}
"#;

fn line_of(marker: &str) -> i64 {
    PROGRAM
        .lines()
        .position(|l| l.contains(marker))
        .map(|i| i as i64 + 1)
        .unwrap_or_else(|| panic!("marker {marker}"))
}

fn skip_reason() -> Option<String> {
    if std::env::var("FORGE_SKIP_DEBUGGER_TESTS").as_deref() == Ok("1") {
        return Some("FORGE_SKIP_DEBUGGER_TESTS=1".into());
    }
    if !netcoredbg::is_supported() {
        return Some("platform has no netcoredbg build (D5)".into());
    }
    let ok = Command::new("dotnet")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    (!ok).then(|| "dotnet not found".into())
}

fn tool_dir() -> PathBuf {
    match std::env::var_os("FORGE_NETCOREDBG_TOOL_DIR") {
        Some(d) => PathBuf::from(d),
        None => Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("netcoredbg-tool"),
    }
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .expect("tasklist");
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    }
    #[cfg(not(windows))]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// Collects events; returns the first one matching `pick`.
fn wait_for<T>(
    rx: &Receiver<DapEvent>,
    log: &mut Vec<DapEvent>,
    what: &str,
    mut pick: impl FnMut(&DapEvent) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(ev) => {
                let r = pick(&ev);
                log.push(ev);
                if let Some(r) = r {
                    return r;
                }
            }
            Err(e) => panic!("timed out waiting for {what} ({e}); events so far: {log:#?}"),
        }
    }
}

#[test]
fn debug_session_end_to_end() {
    if let Some(why) = skip_reason() {
        eprintln!("SKIPPED netcoredbg e2e: {why}");
        return;
    }

    // --- project ---
    let work = tempfile::Builder::new()
        .prefix("fdbg")
        .tempdir()
        .expect("tempdir");
    // The debug info records the long, canonical path; netcoredbg matches
    // breakpoint paths textually, so an 8.3 short temp path (Windows) must
    // be expanded first.
    let proj_dir = dunce::canonicalize(work.path()).expect("canonicalize");
    let csproj = proj_dir.join("Demo.csproj");
    let program_cs = proj_dir.join("Program.cs");
    std::fs::write(&csproj, CSPROJ).unwrap();
    std::fs::write(&program_cs, PROGRAM).unwrap();
    let t = Instant::now();
    let out = Command::new("dotnet")
        .args(["build", "--nologo", "-v", "q"])
        .arg(&csproj)
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .output()
        .expect("dotnet build");
    assert!(
        out.status.success(),
        "dotnet build failed:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    eprintln!("TIMING dotnet build: {:?}", t.elapsed());

    // --- engine ---
    let t = Instant::now();
    let exe = netcoredbg::install(&tool_dir()).expect("install netcoredbg");
    eprintln!(
        "TIMING install/ensure netcoredbg: {:?} ({exe:?})",
        t.elapsed()
    );
    assert_eq!(
        netcoredbg::installed(&tool_dir()).as_deref(),
        Some(exe.as_path())
    );

    // --- launch config ---
    let launch = netcoredbg::prepare_launch(&csproj, "Debug", None).expect("prepare_launch");
    assert_eq!(launch.target_framework, "net10.0");
    assert!(launch.target_path.is_file(), "{:?}", launch.target_path);

    // --- session ---
    let break_line = line_of("// BREAK");
    let after_line = line_of("// AFTER");
    let inside_line = line_of("// INSIDE");
    let t_session = Instant::now();
    let (client, rx) = DapClient::start(&exe, &netcoredbg::adapter_args(), Some(&proj_dir), &[])
        .expect("spawn adapter");
    let adapter_pid = client.pid().expect("adapter pid");
    let mut log = Vec::new();
    let info = client
        .start_session(&SessionConfig {
            client_id: "forge".into(),
            adapter_id: "netcoredbg".into(),
            start: SessionStart::Launch(launch.to_launch_arguments()),
            breakpoints: vec![(program_cs.clone(), vec![SourceBreakpoint::at(break_line)])],
            exception_filters: vec![],
        })
        .unwrap_or_else(|e| panic!("start_session: {e}; stderr: {:?}", client.stderr_log()));
    // Before launch the breakpoint is pending; it binds when the module loads.
    assert_eq!(
        info.breakpoints[0].1[0].line,
        Some(break_line),
        "{:?}",
        info.breakpoints
    );

    // 1. stopped on the breakpoint line
    let stopped = wait_for(&rx, &mut log, "stopped(breakpoint)", |e| match e {
        DapEvent::Stopped(s) => Some(s.clone()),
        _ => None,
    });
    let first_stop = t_session.elapsed();
    eprintln!("TIMING session start -> first stop: {first_stop:?}");
    assert_eq!(stopped.reason, "breakpoint", "{stopped:?}");
    let thread = stopped.thread_id.expect("thread id");

    // 2. top frame at Program.cs:break_line
    let st = client.stack_trace(thread, 0, 20).expect("stackTrace");
    let top = &st.frames[0];
    assert_eq!(top.line, break_line, "{st:?}");
    let src = top.source_path.as_deref().expect("source path");
    assert!(src.ends_with("Program.cs"), "{src}");
    assert!(top.name.contains("Main"), "{}", top.name);

    // 3. locals
    let var = |frame_id: i64, name: &str| {
        let scopes = client.scopes(frame_id).expect("scopes");
        let mut all = Vec::new();
        for s in &scopes {
            all.extend(client.variables(s.variables_reference).expect("variables"));
        }
        let v = all
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("no variable {name} in {all:?}"))
            .clone();
        v.value
    };
    assert_eq!(var(top.id, "count"), "41");
    assert_eq!(var(top.id, "name").trim_matches('"'), "Forge");

    // 4. evaluate
    let ev = client
        .evaluate("count + 1", Some(top.id), "repl")
        .expect("evaluate");
    assert_eq!(ev.result, "42", "{ev:?}");

    // 5. next -> following line, count == 42
    let t = Instant::now();
    client.next(thread).expect("next");
    let s = wait_for(&rx, &mut log, "stopped(step) after next", |e| match e {
        DapEvent::Stopped(s) => Some(s.clone()),
        _ => None,
    });
    eprintln!("TIMING next -> stopped: {:?}", t.elapsed());
    assert_eq!(s.reason, "step", "{s:?}");
    let st = client.stack_trace(thread, 0, 20).expect("stackTrace");
    assert_eq!(st.frames[0].line, after_line, "{st:?}");
    assert_eq!(var(st.frames[0].id, "count"), "42");

    // 6. stepIn -> Compute
    let t = Instant::now();
    client.step_in(thread).expect("stepIn");
    wait_for(&rx, &mut log, "stopped(step) after stepIn", |e| match e {
        DapEvent::Stopped(s) => Some(s.clone()),
        _ => None,
    });
    eprintln!("TIMING stepIn -> stopped: {:?}", t.elapsed());
    let st = client.stack_trace(thread, 0, 20).expect("stackTrace");
    assert!(st.frames[0].name.contains("Compute"), "{st:?}");
    // netcoredbg stops on the opening brace of the callee first.
    assert!(
        (inside_line - 1..=inside_line).contains(&st.frames[0].line),
        "{st:?}"
    );

    // 7. continue -> exited(0) / terminated
    client.continue_(thread).expect("continue");
    let code = wait_for(&rx, &mut log, "exited", |e| match e {
        DapEvent::Exited { exit_code } => Some(*exit_code),
        _ => None,
    });
    assert_eq!(code, 0);
    wait_for(&rx, &mut log, "terminated", |e| {
        matches!(e, DapEvent::Terminated).then_some(())
    });

    // The reverse-request path must not have been needed.
    assert!(
        !log.iter()
            .any(|e| matches!(e, DapEvent::ReverseRequest { .. })),
        "unexpected reverse request: {log:#?}"
    );

    // 8. no leftovers
    let debuggee_pid = log.iter().find_map(|e| match e {
        DapEvent::Other { event, body } if event == "process" => {
            body["systemProcessId"].as_u64().map(|p| p as u32)
        }
        _ => None,
    });
    let _ = client.disconnect(true);
    drop(client);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut pids = vec![adapter_pid];
    pids.extend(debuggee_pid);
    while pids.iter().any(|p| pid_alive(*p)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    for p in &pids {
        assert!(!pid_alive(*p), "process {p} still alive (pids {pids:?})");
    }
    eprintln!("TIMING total session: {:?}", t_session.elapsed());
}

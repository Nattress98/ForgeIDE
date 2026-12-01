//! Spike S1 measurement: startup time, typing latency and idle memory.
//!
//! Set `FORGE_MEASURE=<path.json>` to run in measure mode. The UI reports
//! progress marks and when the first editor frame is painted, then runs a
//! typing benchmark; Forge idles for [`IDLE_SETTLE`], samples memory, writes a
//! JSON report and exits. A watchdog writes a partial report (marked
//! `incomplete`) and exits if this hasn't happened within [`DEADLINE`], so CI
//! never needs an external `timeout` and never leaves webview processes behind.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessesToUpdate, System};
use tauri::{AppHandle, Manager, State};

const IDLE_SETTLE: Duration = Duration::from_secs(5);
const DEADLINE: Duration = Duration::from_secs(90);

pub struct PerfState {
    started: Instant,
    measure_out: Option<PathBuf>,
    finished: AtomicBool,
    report: Mutex<Report>,
}

impl PerfState {
    pub fn new(started: Instant, measure_out: Option<PathBuf>) -> Self {
        Self {
            started,
            measure_out,
            finished: AtomicBool::new(false),
            report: Mutex::new(Report::default()),
        }
    }
}

/// Phase report sent by the UI (`ui/src/perf.ts`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiReport {
    phase: String,
    ui_ms: f64,
    frames_rendered: Option<bool>,
    keystrokes: Option<u32>,
    typing_p50_ms: Option<f64>,
    typing_p95_ms: Option<f64>,
}

#[derive(Default, Serialize)]
struct Report {
    forge_version: &'static str,
    os: &'static str,
    arch: &'static str,
    /// True if the watchdog fired before the benchmark completed.
    incomplete: bool,
    /// Rust `main()` entry to first painted editor frame.
    startup_ms: Option<f64>,
    /// Webview navigation start to first painted editor frame.
    ui_ready_ms: Option<f64>,
    /// False if `requestAnimationFrame` never fired (window not being painted,
    /// e.g. an unattended CI desktop), in which case timings are not meaningful.
    frames_rendered: Option<bool>,
    keystrokes: Option<u32>,
    typing_p50_ms: Option<f64>,
    typing_p95_ms: Option<f64>,
    memory: Option<Memory>,
    /// UI progress marks: (name, ms since `main()`).
    marks: Vec<(String, f64)>,
}

#[derive(Serialize)]
struct Memory {
    /// Resident memory of the Forge process alone.
    main_process_mb: f64,
    /// Forge plus all descendant processes (WebView2 / WebKitGTK helpers).
    process_tree_mb: f64,
    process_count: usize,
    note: &'static str,
}

#[derive(Serialize)]
pub struct PerfConfig {
    measure: bool,
}

/// Starts the measure-mode watchdog. No-op in normal runs.
pub fn start_watchdog(app: &AppHandle) {
    if app.state::<PerfState>().measure_out.is_none() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(DEADLINE);
        let state = app.state::<PerfState>();
        state.report.lock().expect("perf report lock").incomplete = true;
        eprintln!("[forge perf] deadline reached; writing partial report");
        write_report_and_exit(&app, 2);
    });
}

#[tauri::command]
pub fn perf_config(state: State<'_, PerfState>) -> PerfConfig {
    PerfConfig {
        measure: state.measure_out.is_some(),
    }
}

#[tauri::command]
pub fn perf_report(app: AppHandle, state: State<'_, PerfState>, report: UiReport) {
    let elapsed_ms = state.started.elapsed().as_secs_f64() * 1000.0;
    let mut r = state.report.lock().expect("perf report lock");
    match report.phase.as_str() {
        "editor-ready" => {
            r.startup_ms = Some(elapsed_ms);
            r.ui_ready_ms = Some(report.ui_ms);
            r.frames_rendered = report.frames_rendered;
            eprintln!("[forge perf] editor ready: {elapsed_ms:.0} ms since main()");
        }
        "typing" => {
            r.keystrokes = report.keystrokes;
            r.typing_p50_ms = report.typing_p50_ms;
            r.typing_p95_ms = report.typing_p95_ms;
            if let Some(false) = report.frames_rendered {
                r.frames_rendered = Some(false);
            }
            drop(r);
            if state.measure_out.is_some() {
                std::thread::spawn(move || {
                    std::thread::sleep(IDLE_SETTLE);
                    write_report_and_exit(&app, 0);
                });
            }
        }
        mark => {
            let name = mark.strip_prefix("mark:").unwrap_or(mark).to_owned();
            eprintln!("[forge perf] mark {name} at {elapsed_ms:.0} ms");
            r.marks.push((name, elapsed_ms));
        }
    }
}

/// Writes the report once (first caller wins) and exits the app.
fn write_report_and_exit(app: &AppHandle, code: i32) {
    let state = app.state::<PerfState>();
    if state.finished.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(out) = state.measure_out.clone() else {
        return;
    };
    let mut r = state.report.lock().expect("perf report lock");
    r.forge_version = forge_core::VERSION;
    r.os = std::env::consts::OS;
    r.arch = std::env::consts::ARCH;
    r.memory = sample_memory();
    let json = serde_json::to_string_pretty(&*r).expect("serialise perf report");
    drop(r);
    let code = match std::fs::write(&out, json) {
        Ok(()) => code,
        Err(e) => {
            eprintln!("[forge perf] failed to write {}: {e}", out.display());
            1
        }
    };
    app.exit(code);
}

fn sample_memory() -> Option<Memory> {
    let mut sys = match System::new() {
        Ok(sys) => sys,
        Err(e) => {
            eprintln!("[forge perf] cannot read process info: {e:?}");
            return None;
        }
    };
    sys.refresh_processes(ProcessesToUpdate::All, true);
    let me = Pid::from_u32(std::process::id());

    // Collect the process tree rooted at Forge.
    let mut tree = vec![me];
    let mut i = 0;
    while i < tree.len() {
        let parent = tree[i];
        tree.extend(
            sys.processes()
                .iter()
                // On Linux sysinfo also lists threads (tasks) as processes, which
                // would count the same memory once per thread.
                .filter(|(_, p)| p.parent() == Some(parent) && p.thread_kind().is_none())
                .map(|(pid, _)| *pid),
        );
        i += 1;
    }

    let mb = |pid: &Pid| sys.process(*pid).map_or(0, |p| p.memory()) as f64 / 1_048_576.0;
    Some(Memory {
        main_process_mb: mb(&me),
        process_tree_mb: tree.iter().map(mb).sum(),
        process_count: tree.len(),
        note: if cfg!(target_os = "macos") {
            "macOS WebKit content processes are launchd children, so they are not included in process_tree_mb"
        } else {
            "resident set / working set summed over the process tree; overstates private memory because shared pages are counted per process"
        },
    })
}

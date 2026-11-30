//! Spike S1 measurement: startup time and idle memory.
//!
//! Set `FORGE_MEASURE=<path.json>` to run in measure mode. The UI reports when
//! the first editor frame is painted, runs a typing benchmark, and then Forge
//! idles for [`IDLE_SETTLE`], samples memory, writes a JSON report and exits.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessesToUpdate, System};
use tauri::{AppHandle, State};

const IDLE_SETTLE: Duration = Duration::from_secs(5);

pub struct PerfState {
    started: Instant,
    measure_out: Option<PathBuf>,
    report: Mutex<Report>,
}

impl PerfState {
    pub fn new(started: Instant, measure_out: Option<PathBuf>) -> Self {
        Self {
            started,
            measure_out,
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
    keystrokes: Option<u32>,
    typing_p50_ms: Option<f64>,
    typing_p95_ms: Option<f64>,
}

#[derive(Default, Serialize)]
struct Report {
    forge_version: &'static str,
    os: &'static str,
    arch: &'static str,
    /// Rust `main()` entry to first painted editor frame.
    startup_ms: Option<f64>,
    /// Webview navigation start to first painted editor frame.
    ui_ready_ms: Option<f64>,
    keystrokes: Option<u32>,
    typing_p50_ms: Option<f64>,
    typing_p95_ms: Option<f64>,
    memory: Option<Memory>,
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
            eprintln!("[forge perf] editor ready: {elapsed_ms:.0} ms since main()");
        }
        "typing" => {
            r.keystrokes = report.keystrokes;
            r.typing_p50_ms = report.typing_p50_ms;
            r.typing_p95_ms = report.typing_p95_ms;
            if let Some(out) = state.measure_out.clone() {
                drop(r);
                finish_measurement(app, out);
            }
        }
        other => eprintln!("[forge perf] unknown phase {other:?}"),
    }
}

fn finish_measurement(app: AppHandle, out: PathBuf) {
    std::thread::spawn(move || {
        std::thread::sleep(IDLE_SETTLE);
        let state = tauri::Manager::state::<PerfState>(&app);
        let mut r = state.report.lock().expect("perf report lock");
        r.forge_version = forge_core::VERSION;
        r.os = std::env::consts::OS;
        r.arch = std::env::consts::ARCH;
        r.memory = sample_memory();
        let json = serde_json::to_string_pretty(&*r).expect("serialise perf report");
        drop(r);
        let code = match std::fs::write(&out, json) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("[forge perf] failed to write {}: {e}", out.display());
                1
            }
        };
        app.exit(code);
    });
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
                .filter(|(_, p)| p.parent() == Some(parent))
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
            "resident set / working set, summed over the process tree"
        },
    })
}

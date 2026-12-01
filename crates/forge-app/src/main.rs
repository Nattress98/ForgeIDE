// Release builds on Windows must not open a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod perf;

use std::time::Instant;

/// Receives UI-side errors (see `ui/src/boot.ts`). Logging goes to stderr until
/// a proper log sink exists.
#[tauri::command]
fn ui_log(level: String, message: String) {
    eprintln!("[forge ui {level}] {message}");
}

fn main() {
    let started = Instant::now();
    let perf = perf::PerfState::new(started, std::env::var_os("FORGE_MEASURE").map(Into::into));

    tauri::Builder::default()
        .manage(perf)
        .setup(|app| {
            perf::start_watchdog(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ui_log,
            perf::perf_config,
            perf::perf_report
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Forge");
}

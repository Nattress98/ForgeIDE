// Release builds on Windows must not open a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod buildrun;
mod debug;
mod docs;
mod find;
mod git;
mod lsp;
mod node;
mod perf;
mod projects;
mod recent;
mod terminal;
mod testrun;
mod tsls;
mod window;
mod workspace;

use std::time::Instant;

/// Receives UI-side errors (see `ui/src/boot.ts`). Logging goes to stderr until
/// a proper log sink exists.
#[tauri::command]
fn ui_log(level: String, message: String) {
    eprintln!("[forge ui {level}] {message}");
}

/// `relaunch()` after an update skips the window-state plugin's save-on-exit, so the UI
/// calls this first.
#[tauri::command]
fn save_window_state(app: tauri::AppHandle) {
    use tauri_plugin_window_state::{AppHandleExt, StateFlags};
    let _ = app.save_window_state(StateFlags::all());
}

fn main() {
    let started = Instant::now();
    let perf = perf::PerfState::new(started, std::env::var_os("FORGE_MEASURE").map(Into::into));

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .manage(perf)
        .manage(docs::DocState::default())
        .manage(buildrun::ProcState::default())
        .manage(terminal::TermState::default())
        .manage(lsp::LspState::default())
        .manage(tsls::TsState::default())
        .manage(debug::DebugState::default())
        .setup(|app| {
            perf::start_watchdog(app.handle());
            workspace::prewarm_toolchain();
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ui_log,
            save_window_state,
            perf::perf_config,
            perf::perf_report,
            workspace::open_workspace,
            workspace::list_dir,
            workspace::open_solution_tree,
            workspace::refresh_workspace_view,
            workspace::forgeignore_add,
            workspace::search_files,
            docs::doc_open,
            docs::doc_edit,
            docs::doc_set_text,
            docs::doc_save,
            docs::doc_close,
            docs::doc_disk_text,
            docs::doc_accept_disk,
            docs::doc_keep_local,
            buildrun::build_start,
            buildrun::run_start,
            buildrun::proc_cancel,
            buildrun::proc_cancel_many,
            buildrun::run_profiles_load,
            buildrun::run_profiles_save,
            buildrun::runnable_projects,
            buildrun::launch_profiles,
            testrun::test_discover,
            testrun::test_list,
            testrun::test_start,
            terminal::term_open_shell,
            terminal::claude_open,
            terminal::headroom_status,
            terminal::headroom_stats,
            terminal::headroom_open_dashboard,
            terminal::term_write,
            terminal::term_resize,
            terminal::term_detach,
            terminal::term_close,
            terminal::term_status,
            node::node_packages,
            node::term_open_script,
            debug::debug_start_node,
            debug::jsdebug_status,
            lsp::lsp_status,
            lsp::lsp_consent,
            lsp::lsp_request,
            lsp::lsp_log,
            tsls::ts_status,
            tsls::ts_consent,
            debug::debug_start,
            debug::debug_set_breakpoints,
            debug::debug_continue,
            debug::debug_next,
            debug::debug_step_in,
            debug::debug_step_out,
            debug::debug_pause,
            debug::debug_stop,
            debug::debug_stack,
            debug::debug_scopes,
            debug::debug_variables,
            debug::debug_evaluate,
            recent::recent_list,
            recent::recent_clear,
            window::set_titlebar,
            find::find_in_files,
            find::replace_in_files,
            git::git_discover_repos,
            git::git_status,
            git::git_show_head,
            git::git_stage,
            git::git_unstage,
            git::git_discard,
            git::git_stash_list,
            git::git_stash_push,
            git::git_stash_apply,
            git::git_stash_pop,
            git::git_stash_drop,
            git::git_commit,
            git::git_branches,
            git::git_switch,
            git::git_create_branch,
            git::git_pull,
            git::git_push,
            git::git_fetch,
            git::git_worktrees,
            git::git_worktree_target,
            projects::new_project_options,
            projects::validate_project_name,
            projects::project_create,
            projects::solution_add_project,
            projects::nuget_installed,
            projects::nuget_search,
            projects::nuget_versions,
            projects::nuget_add,
            projects::nuget_remove,
            projects::user_secrets_open,
            projects::user_secrets_list,
            projects::user_secrets_parse,
            projects::user_secrets_set,
        ])
        .build(tauri::generate_context!())
        .expect("failed to run Forge")
        .run(|app, event| {
            // Closing the window must not leave `dotnet run` trees, the debuggee
            // or build servers alive: they keep bin/obj DLLs locked.
            if let tauri::RunEvent::Exit = event {
                workspace::teardown_on_exit(app);
            }
        });
}

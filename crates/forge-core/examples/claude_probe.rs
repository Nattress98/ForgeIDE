//! Live probe for spike S4 (run manually; uses the user's Claude account).
//!
//! Launches the real `claude` CLI in a throwaway scratch folder exactly the
//! way Forge does (PTY + `--session-id` + Forge-generated `--settings` with
//! `http` hooks to a token-protected loopback receiver), sends one trivial
//! prompt, and reports:
//!   1. which hook events reached Forge's HTTP receiver (do `http` hooks to
//!      `http://127.0.0.1` fire?);
//!   2. whether a project-level `command` hook in the scratch folder ALSO
//!      fired (do `--settings` hooks merge with other settings levels?);
//!   3. the raw payloads (actual field names, e.g. `notification_type`);
//!   4. the state-machine timeline Forge would show.
//!
//! Run: `cargo run -p forge-core --example claude_probe`
//! Requires `claude` and `node` on PATH. Never touches `~/.claude`.

use std::path::PathBuf;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use forge_core::claude::{
    HookReceiver, HookTransport, StateMachine, claude_args, find_claude, hook_settings,
    new_session_uuid, new_token,
};
use forge_core::term::{TerminalManager, TerminalProfile};

const DEFAULT_PROMPT: &str = "Reply with just the word OK. Do not use any tools.";

fn main() {
    let prompt = std::env::var("FORGE_PROBE_PROMPT").unwrap_or_else(|_| DEFAULT_PROMPT.to_string());
    let mut denied = false;
    let claude = find_claude().expect("claude CLI not found");
    let root =
        std::env::temp_dir().join(format!("forge-claude-probe-{}", &new_token().unwrap()[..8]));
    let scratch = root.join("workspace");
    let state_dir = root.join("forge-state");
    std::fs::create_dir_all(scratch.join(".claude")).unwrap();
    println!("scratch workspace: {}", scratch.display());

    // (2)+(3): project-level command hook that appends raw payloads to a log.
    let log = root.join("project-hooks.log");
    let logger = root.join("log-hook.js");
    std::fs::write(
        &logger,
        format!(
            "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>require('fs').appendFileSync({:?},d.trim()+'\\n'));",
            log.to_string_lossy()
        ),
    )
    .unwrap();
    let cmd = format!("node \"{}\"", logger.to_string_lossy().replace('\\', "/"));
    let project_hook =
        serde_json::json!([{ "hooks": [{ "type": "command", "command": cmd, "timeout": 10 }] }]);
    let mut project = serde_json::Map::new();
    for ev in ["SessionStart", "UserPromptSubmit", "Stop", "Notification"] {
        project.insert(ev.into(), project_hook.clone());
    }
    std::fs::write(
        scratch.join(".claude/settings.json"),
        serde_json::to_string_pretty(&serde_json::json!({ "hooks": project })).unwrap(),
    )
    .unwrap();

    // (1): Forge's own receiver + --settings, exactly as ClaudeSession does.
    let token = new_token().unwrap();
    let (receiver, events) = HookReceiver::start(token).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    let settings_path: PathBuf = state_dir.join("forge.settings.json");
    let settings = hook_settings(&receiver.url(), &HookTransport::Http);
    std::fs::write(
        &settings_path,
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .unwrap();
    let session_id = new_session_uuid().unwrap();
    let mut args = claude_args(&session_id, false, &settings_path);
    // Session-only override (does not change the user's config).
    if let Ok(mode) = std::env::var("FORGE_PROBE_PERMISSION_MODE") {
        args.push("--permission-mode".into());
        args.push(mode);
    }

    let manager = TerminalManager::new();
    let id = manager
        .spawn(
            TerminalProfile::Command {
                program: claude.to_string_lossy().into_owned(),
                args,
                env: vec![],
            },
            &scratch,
            120,
            40,
        )
        .unwrap();
    let term = manager.session(id).unwrap();
    let sub = term.subscribe();
    let start = Instant::now();
    let mut screen = String::new();
    let mut sm = StateMachine::new();
    let mut forge_events: Vec<String> = Vec::new();
    let mut timeline: Vec<String> = Vec::new();
    let mut phase = 0; // 0 = waiting for trust/ready, 1 = prompt sent, 2 = done
    let mut ready_at: Option<Instant> = None;
    let deadline = start + Duration::from_secs(150);

    let stamp = |s: &str| format!("{:>6.1}s  {s}", start.elapsed().as_secs_f64());
    while Instant::now() < deadline && phase < 2 {
        if let Some(code) = term.exit_status() {
            timeline.push(stamp(&format!("claude exited early: {code:?}")));
            break;
        }
        while let Ok(chunk) = sub.rx.try_recv() {
            screen.push_str(&strip_ansi(&String::from_utf8_lossy(&chunk)));
        }
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(ev) => {
                forge_events.push(stamp(&format!(
                    "{} notification_type={:?}",
                    ev.name, ev.notification_type
                )));
                if let Some(st) = sm.on_hook(&ev) {
                    timeline.push(stamp(&format!("state -> {st:?} (hook {})", ev.name)));
                }
                if phase == 1
                    && !denied
                    && (ev.name == "PermissionRequest" || ev.name == "Notification")
                {
                    // Deny the permission prompt: nothing is executed.
                    std::thread::sleep(Duration::from_millis(1500));
                    let _ = term.write(b"\x1b");
                    denied = true;
                    timeline.push(stamp("permission prompt -> Esc (denied)"));
                }
                if ev.name == "Stop" && phase == 1 {
                    phase = 2;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if let Some(st) = sm.on_tick(Instant::now(), term.last_output_at()) {
            timeline.push(stamp(&format!("state -> {st:?} (fallback)")));
        }
        let lower = screen.to_lowercase();
        if phase == 0 {
            if lower.contains("trust") && ready_at.is_none() {
                std::thread::sleep(Duration::from_millis(2500));
                while let Ok(chunk) = sub.rx.try_recv() {
                    screen.push_str(&strip_ansi(&String::from_utf8_lossy(&chunk)));
                }
                println!(
                    "--- trust dialog as rendered ---\n{}\n--- end ---",
                    screen.trim()
                );
                // With hooks declared in the folder, "No, exit" is first/default.
                timeline.push(stamp("trust prompt seen -> Down + Enter (\"Yes, I trust this folder\") for scratch folder"));
                let _ = term.write(b"\x1b[B");
                std::thread::sleep(Duration::from_millis(300));
                let _ = term.write(b"\r");
                ready_at = Some(Instant::now() + Duration::from_secs(8));
                screen.clear();
            } else if ready_at.is_none() && start.elapsed() > Duration::from_secs(12) {
                ready_at = Some(Instant::now());
            }
            if ready_at.is_some_and(|t| Instant::now() >= t) {
                timeline.push(stamp("sending prompt"));
                let _ = term.write(prompt.as_bytes());
                std::thread::sleep(Duration::from_millis(400));
                let _ = term.write(b"\r");
                sm.on_input(b"\r", Instant::now());
                phase = 1;
            }
        }
    }
    std::thread::sleep(Duration::from_secs(2));
    while let Ok(chunk) = sub.rx.try_recv() {
        screen.push_str(&strip_ansi(&String::from_utf8_lossy(&chunk)));
    }
    // Exit gracefully (Ctrl+C twice) so Claude records a clean shutdown.
    let _ = term.write(b"\x03");
    std::thread::sleep(Duration::from_millis(500));
    let _ = term.write(b"\x03");
    let _ = term.wait_exit(Duration::from_secs(5));
    term.kill();
    drop(receiver);

    println!(
        "\n=== Forge http receiver: events received ({}) ===",
        forge_events.len()
    );
    forge_events.iter().for_each(|e| println!("{e}"));
    println!("\n=== Forge state timeline ===");
    timeline.iter().for_each(|e| println!("{e}"));
    println!("\n=== Project-level command hook (merge test) ===");
    match std::fs::read_to_string(&log) {
        Ok(s) => {
            for line in s.lines() {
                let v: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
                let keys: Vec<_> = v
                    .as_object()
                    .map(|o| o.keys().cloned().collect())
                    .unwrap_or_default();
                println!("{} keys={keys:?}", v["hook_event_name"]);
                if v["hook_event_name"] == "Notification" {
                    println!("    payload: {line}");
                }
            }
        }
        Err(_) => println!("(no project hook log: project hooks did not fire)"),
    }
    let tail: String = screen
        .chars()
        .rev()
        .take(800)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    println!("\n=== terminal tail ===\n{tail}");
    println!(
        "\nresult: {}",
        if phase == 2 {
            "Stop received after prompt"
        } else {
            "TIMED OUT"
        }
    );
}

/// Minimal ANSI/OSC escape stripper for log readability.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            match it.peek() {
                Some('[') => {
                    it.next();
                    while let Some(&n) = it.peek() {
                        it.next();
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    it.next();
                    while let Some(n) = it.next() {
                        if n == '\u{7}' || (n == '\u{1b}' && it.peek() == Some(&'\\')) {
                            break;
                        }
                    }
                }
                _ => {
                    it.next();
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

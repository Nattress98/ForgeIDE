//! The `forge-claude-hook` relay forwards stdin JSON to a receiver.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use forge_core::claude::HookReceiver;

fn run_relay(url: &str, json: &str) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_forge-claude-hook"))
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(json.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn relay_forwards_stdin_to_receiver() {
    let (rx, events) = HookReceiver::start("relaytoken".into()).unwrap();
    let json =
        r#"{"session_id":"abc123","hook_event_name":"Stop","last_assistant_message":"done"}"#;
    let out = run_relay(&rx.url(), json);
    assert!(out.status.success());
    assert!(out.stdout.is_empty(), "hook must not print to stdout");
    let ev = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(ev.name, "Stop");
    assert_eq!(ev.session_id.as_deref(), Some("abc123"));
}

#[test]
fn relay_with_wrong_token_delivers_nothing() {
    let (rx, events) = HookReceiver::start("relaytoken".into()).unwrap();
    let bad = forge_core::claude::hook_url(rx.port(), "wrong");
    let out = run_relay(&bad, r#"{"hook_event_name":"Stop"}"#);
    assert!(out.status.success());
    assert!(events.recv_timeout(Duration::from_millis(300)).is_err());
}

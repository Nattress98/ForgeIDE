//! Debug a tiny Node script with the real vscode-js-debug: hit a breakpoint
//! in a child session, read the stack and locals, continue to the end.
//!
//! Skipped (passes with a note) when `node` is missing or the pinned adapter
//! cannot be downloaded (offline). The adapter is cached in the system temp
//! directory between runs.

use forge_core::dap::hub::{Hub, HubOptions};
use forge_core::dap::{DapClient, DapEvent, SessionStart, SourceBreakpoint};
use forge_core::fssync::normalize_path;
use forge_core::jsdebug::{self, DebugServer, Target};
use std::sync::Arc;
use std::time::Duration;

const SCRIPT: &str = "function add(a, b) {\n  const sum = a + b;\n  return sum;\n}\nconsole.log('result', add(1, 2));\n";

#[test]
fn breakpoint_in_node_script_via_js_debug() {
    let Some(node) = jsdebug::find_node() else {
        eprintln!("skipped: node is not installed");
        return;
    };
    let cache = std::env::temp_dir().join("forge-jsdebug-test-cache");
    let entry = match jsdebug::install(&cache) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("skipped: could not obtain js-debug: {e}");
            return;
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("app.js");
    std::fs::write(&file, SCRIPT).unwrap();
    let file = normalize_path(&file);
    let cwd = file.parent().unwrap().to_path_buf();

    let server = DebugServer::start(&node, &entry).expect("start dapDebugServer");
    let addr = server.addr;
    let bp_file = file.clone();
    let opts = HubOptions {
        connect: Arc::new(move || DapClient::connect_tcp(addr)),
        breakpoints: Arc::new(move || vec![(bp_file.clone(), vec![SourceBreakpoint::at(2)])]),
        client_id: "forge-test".into(),
        adapter_id: "pwa-node".into(),
        exception_filters: vec![],
        keepalive: vec![Box::new(server)],
    };
    let target = Target::File {
        file: file.clone(),
        cwd,
    };
    let (hub, rx) = Hub::start(opts, SessionStart::Launch(target.to_arguments()))
        .unwrap_or_else(|e| panic!("start failed: {:?} {:?}", e.error, e.stderr));

    let mut thread = None;
    let mut output = String::new();
    while let Ok(ev) = rx.recv_timeout(Duration::from_secs(40)) {
        match ev.event {
            DapEvent::Stopped(s) => {
                assert!(ev.session >= 1, "the stop must come from a child session");
                thread = s.thread_id;
                break;
            }
            DapEvent::Output { output: o, .. } => output.push_str(&o),
            DapEvent::Closed => break,
            _ => {}
        }
    }
    let thread = thread.unwrap_or_else(|| panic!("no breakpoint hit; output: {output}"));

    let cur = hub.current();
    let stack = cur.stack_trace(thread, 0, 20).expect("stackTrace");
    let top = &stack.frames[0];
    assert_eq!(top.line, 2, "stopped at the breakpoint line");
    assert!(
        top.source_path
            .as_deref()
            .is_some_and(|p| p.ends_with("app.js")),
        "{:?}",
        top.source_path
    );
    let scopes = cur.scopes(top.id).expect("scopes");
    let mut locals = Vec::new();
    for s in &scopes {
        if let Ok(vars) = cur.variables(s.variables_reference) {
            locals.extend(vars);
        }
    }
    let val = |n: &str| locals.iter().find(|v| v.name == n).map(|v| v.value.clone());
    assert_eq!(val("a").as_deref(), Some("1"), "{locals:?}");
    assert_eq!(val("b").as_deref(), Some("2"), "{locals:?}");
    assert_eq!(
        cur.evaluate("a + b", Some(top.id), "watch")
            .expect("evaluate")
            .result,
        "3"
    );

    cur.continue_(thread).expect("continue");
    let mut finished = false;
    while let Ok(ev) = rx.recv_timeout(Duration::from_secs(40)) {
        match ev.event {
            DapEvent::Output { output: o, .. } => output.push_str(&o),
            DapEvent::Exited { .. } | DapEvent::Terminated | DapEvent::Closed => {
                finished = true;
                break;
            }
            _ => {}
        }
    }
    assert!(
        finished,
        "the program should run to completion; output: {output}"
    );
    hub.stop();
}

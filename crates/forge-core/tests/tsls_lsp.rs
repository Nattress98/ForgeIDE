//! End-to-end test of the TypeScript language server through the generic LSP
//! client: installs the pinned `typescript-language-server` + `typescript`
//! into a temp prefix, builds a tiny two-package TS project in a temp dir and
//! checks diagnostics, hover and go-to-definition across files.
//!
//! Skipped (with a SKIP message) when `node`/`npm` are unavailable or
//! `FORGE_SKIP_TSLS_TESTS=1`. The install is cached in
//! `<temp>/forge-tsls-test-tool` (override with `FORGE_TSLS_TOOL_DIR`).

use forge_core::lsp::{
    LspClient, MessageKind, ServerNotification, default_client_capabilities, path_to_uri,
    uri_to_path,
};
use forge_core::tsls;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const REQ: Duration = Duration::from_secs(60);

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn norm(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn wait_for(
    rx: &Receiver<ServerNotification>,
    client: &LspClient,
    timeout: Duration,
    mut pred: impl FnMut(&ServerNotification) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(n) => {
                if pred(&n) {
                    return true;
                }
            }
            Err(RecvTimeoutError::Timeout) => return false,
            Err(RecvTimeoutError::Disconnected) => {
                panic!("server exited. stderr:\n{}", client.stderr_log().join("\n"))
            }
        }
    }
}

#[test]
fn typescript_end_to_end() {
    if std::env::var("FORGE_SKIP_TSLS_TESTS").is_ok_and(|v| v == "1")
        || !tsls::node_available()
        || !tsls::npm_available()
    {
        println!("SKIP tsls_lsp integration test: node/npm unavailable or skipped");
        return;
    }
    let tool_dir = std::env::var_os("FORGE_TSLS_TOOL_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("forge-tsls-test-tool"));
    let cli = tsls::install(&tool_dir).expect("install typescript-language-server");

    let proj = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(proj.path()).unwrap();
    write(
        &root.join("package.json"),
        r#"{"name":"mono","private":true,"workspaces":["packages/*"]}"#,
    );
    write(
        &root.join("tsconfig.json"),
        r#"{"compilerOptions":{"target":"es2020","module":"esnext","moduleResolution":"bundler","strict":true,"noEmit":true},"include":["packages/**/*.ts"]}"#,
    );
    write(&root.join("packages/lib/package.json"), r#"{"name":"lib"}"#);
    let greet = root.join("packages/lib/src/greet.ts");
    write(
        &greet,
        "export function greet(name: string): string {\n  return \"Hello, \" + name;\n}\n",
    );
    let main_text = "import { greet } from \"../../lib/src/greet\";\n\
const ok: string = greet(\"world\");\n\
const bad: number = greet(\"x\");\n\
console.log(ok, bad);\n";
    let main = root.join("packages/app/src/main.ts");
    write(&main, main_text);

    assert_eq!(tsls::js_root(&main, Some(&root)), Some(root.clone()));
    let tsserver = tsls::choose_tsserver(&root, &tool_dir);
    assert!(tsserver.is_file(), "fallback tsserver at {tsserver:?}");

    let (prog, args) = tsls::launch(&cli);
    let (client, rx) = LspClient::start(&prog, &args, Some(&root), &[]).expect("start server");
    client
        .initialize(
            &root,
            default_client_capabilities(),
            tsls::initialization_options(&tsserver),
            REQ,
        )
        .expect("initialize");

    for (p, text) in [
        (&greet, std::fs::read_to_string(&greet).unwrap()),
        (&main, main_text.to_string()),
    ] {
        client
            .did_open(&path_to_uri(p), tsls::lsp_language_id(p).unwrap(), 1, &text)
            .unwrap();
    }
    let main_uri = path_to_uri(&main);

    // Diagnostics: `const bad: number = greet(..)` is a type error on line 3.
    let mut got_error = false;
    let ok = wait_for(&rx, &client, REQ, |n| {
        // The server re-encodes URIs (`c%3A`), so compare as paths.
        let same = n.params["uri"]
            .as_str()
            .and_then(uri_to_path)
            .is_some_and(|p| norm(&p) == norm(&main));
        if n.kind == MessageKind::Notification
            && n.method == "textDocument/publishDiagnostics"
            && same
        {
            got_error = n.params["diagnostics"].as_array().is_some_and(|d| {
                d.iter().any(|x| {
                    x["severity"] == 1
                        && x["range"]["start"]["line"] == 2
                        && x["message"].as_str().is_some_and(|m| m.contains("string"))
                })
            });
        }
        got_error
    });
    assert!(ok, "expected a type error on line 3");

    // Hover on `greet` (line 1) shows its signature.
    let hover = client
        .request(
            "textDocument/hover",
            json!({"textDocument":{"uri":main_uri},"position":{"line":1,"character":19}}),
            REQ,
        )
        .unwrap();
    assert!(hover.to_string().contains("greet"), "hover: {hover}");

    // Definition of `greet` call resolves into packages/lib/src/greet.ts.
    let def = client
        .request(
            "textDocument/definition",
            json!({"textDocument":{"uri":main_uri},"position":{"line":1,"character":19}}),
            REQ,
        )
        .unwrap();
    let list: Vec<Value> = match def {
        Value::Array(a) => a,
        Value::Null => vec![],
        o => vec![o],
    };
    let target = list
        .iter()
        .filter_map(|l| l["uri"].as_str().or_else(|| l["targetUri"].as_str()))
        .any(|u| u.to_lowercase().contains("greet.ts"));
    assert!(target, "definition: {list:?}");

    client.shutdown_and_exit(Duration::from_secs(5));
}

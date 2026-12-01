//! End-to-end test of the generic LSP client against the real Roslyn language
//! server (acceptance gate for SLICE-05). Builds a two-project solution,
//! installs the pinned server with `dotnet tool install --tool-path`, and
//! exercises hover, completion, definition, semantic tokens, pull diagnostics
//! and rename across both projects.
//!
//! Skipped (with a SKIP message) when `dotnet` (>= 10) is unavailable or
//! `FORGE_SKIP_ROSLYN_TESTS=1`. The server is cached in `<repo>/target/roslyn-tool`
//! (override with `FORGE_ROSLYN_TOOL_DIR`, e.g. to avoid long Windows paths).
//! Run with `--nocapture` to see the timings.

use forge_core::documents::{Position, Range, TextEdit};
use forge_core::lsp::{
    LspClient, LspError, MessageKind, SemanticTokensLegend, ServerNotification,
    decode_semantic_tokens, default_client_capabilities, path_to_uri, uri_to_path,
};
use forge_core::roslyn::{self, RoslynEvent};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const REQ: Duration = Duration::from_secs(60);

fn skip_reason() -> Option<String> {
    if std::env::var("FORGE_SKIP_ROSLYN_TESTS").is_ok_and(|v| v == "1") {
        return Some("FORGE_SKIP_ROSLYN_TESTS=1".into());
    }
    match Command::new("dotnet").arg("--version").output() {
        Ok(o) if o.status.success() => {
            let v = String::from_utf8_lossy(&o.stdout);
            let major: u32 = v
                .trim()
                .split('.')
                .next()
                .and_then(|m| m.parse().ok())
                .unwrap_or(0);
            (major < 10).then(|| format!("dotnet SDK {} < 10", v.trim()))
        }
        _ => Some("dotnet not found".into()),
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

const PROGRAM: &str = "using Lib;\n\
namespace App;\n\
public class Program\n\
{\n\
    public static void Main()\n\
    {\n\
        Greeter g = new Greeter();\n\
        System.Console.WriteLine(g.Greet(\"world\"));\n\
    }\n\
}\n";

fn make_solution(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let csproj = |extra: &str, kind: &str| {
        format!(
            "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    {kind}\n    <TargetFramework>net10.0</TargetFramework>\n    <ImplicitUsings>disable</ImplicitUsings>\n    <Nullable>enable</Nullable>\n  </PropertyGroup>\n{extra}</Project>\n"
        )
    };
    write(&root.join("Lib/Lib.csproj"), &csproj("", ""));
    write(
        &root.join("Lib/Greeter.cs"),
        "namespace Lib;\n\npublic class Greeter\n{\n    public string Greet(string name) => \"Hello, \" + name;\n}\n",
    );
    write(
        &root.join("App/App.csproj"),
        &csproj(
            "  <ItemGroup>\n    <ProjectReference Include=\"..\\Lib\\Lib.csproj\" />\n  </ItemGroup>\n",
            "<OutputType>Exe</OutputType>",
        ),
    );
    let program = root.join("App/Program.cs");
    write(&program, PROGRAM);
    let sln = root.join("App.slnx");
    write(
        &sln,
        "<Solution>\n  <Project Path=\"Lib/Lib.csproj\" />\n  <Project Path=\"App/App.csproj\" />\n</Solution>\n",
    );
    (sln, program, root.join("Lib/Greeter.cs"))
}

/// Drain server messages until `pred` accepts one or `timeout` elapses.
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

fn locations(v: &Value) -> Vec<String> {
    let items: Vec<&Value> = match v {
        Value::Array(a) => a.iter().collect(),
        Value::Null => vec![],
        o => vec![o],
    };
    items
        .iter()
        .filter_map(|l| l["uri"].as_str().or_else(|| l["targetUri"].as_str()))
        .map(str::to_owned)
        .collect()
}

fn norm(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn pos_of(text: &str, needle: &str, nth_line_containing: usize, delta: usize) -> Position {
    let (line, l) = text
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains(needle))
        .nth(nth_line_containing)
        .expect("needle");
    let col = l.find(needle).unwrap() + delta;
    Position::new(line as u32, col as u32)
}

#[test]
fn roslyn_end_to_end() {
    if let Some(why) = skip_reason() {
        println!("SKIP roslyn_lsp integration test: {why}");
        return;
    }

    // ---- fixture ----
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (sln, program, greeter_cs) = make_solution(&root);
    let t = Instant::now();
    let out = Command::new("dotnet")
        .args(["restore"])
        .arg(&sln)
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "dotnet restore failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("TIMING dotnet restore: {:?}", t.elapsed());

    // ---- install (cached) ----
    let tool_dir = std::env::var_os("FORGE_ROSLYN_TOOL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/roslyn-tool");
            let d = dunce::canonicalize(&d).unwrap_or(d);
            // The server's thin client fails to start its child when the
            // install path nears MAX_PATH (deep worktrees on Windows).
            if cfg!(windows) && d.to_string_lossy().len() > 90 {
                let short = std::env::temp_dir().join("forge-roslyn-tool");
                println!(
                    "tool dir too deep ({}), using {}",
                    d.display(),
                    short.display()
                );
                short
            } else {
                d
            }
        });
    let cached = roslyn::installed(&tool_dir).is_some();
    let t = Instant::now();
    let exe = roslyn::install(&tool_dir).expect("install roslyn-language-server");
    println!(
        "TIMING install ({}): {:?}  exe={}",
        if cached { "cached" } else { "first" },
        t.elapsed(),
        exe.display()
    );
    let t = Instant::now();
    roslyn::install(&tool_dir).unwrap();
    println!("TIMING install (second call, cached): {:?}", t.elapsed());

    // ---- start + initialize ----
    let log_dir = root.join("roslyn-logs");
    std::fs::create_dir_all(&log_dir).unwrap();
    let t_start = Instant::now();
    let (client, rx) = LspClient::start(
        &exe,
        &roslyn::launch_args(&log_dir),
        Some(&root),
        &roslyn::dotnet_env(),
    )
    .expect("spawn server");
    roslyn::configure(&client);
    let init = client
        .initialize(
            &root,
            default_client_capabilities(),
            Value::Null,
            Duration::from_secs(120),
        )
        .unwrap_or_else(|e| panic!("initialize: {e}\n{}", client.stderr_log().join("\n")));
    println!("TIMING initialize: {:?}", t_start.elapsed());
    println!("SERVER {:?} {:?}", init.server_name, init.server_version);
    let legend: SemanticTokensLegend = init.semantic_legend.clone().expect("semantic legend");
    println!("LEGEND tokenTypes={:?}", legend.token_types);
    println!("LEGEND tokenModifiers={:?}", legend.token_modifiers);

    // ---- open solution, wait for project load ----
    roslyn::open_solution(&client, &sln).unwrap();
    let mut need_restore = false;
    let done = wait_for(&rx, &client, Duration::from_secs(180), |n| {
        match roslyn::classify(n) {
            Some(RoslynEvent::ProjectInitializationComplete) => return true,
            Some(RoslynEvent::ProjectsNeedRestore(_)) => need_restore = true,
            None => {}
        }
        false
    });
    assert!(
        done,
        "no projectInitializationComplete in 180s. stderr:\n{}",
        client.stderr_log().join("\n")
    );
    println!(
        "TIMING start -> projectInitializationComplete: {:?} (needsRestore event: {need_restore})",
        t_start.elapsed()
    );
    println!(
        "watched-file registrations: {}",
        client.watched_file_registrations().len()
    );

    // ---- open the document ----
    let uri = path_to_uri(&program);
    client.did_open(&uri, "csharp", 1, PROGRAM).unwrap();
    let doc = json!({ "uri": uri });
    let g_type = pos_of(PROGRAM, "Greeter g", 0, 2); // inside the type name
    let g_type_start = pos_of(PROGRAM, "Greeter g", 0, 0);
    let p = |p: Position| json!({ "line": p.line, "character": p.character });

    // 1. hover (first call timed)
    let t = Instant::now();
    let hover = client
        .request(
            "textDocument/hover",
            json!({"textDocument": doc, "position": p(g_type)}),
            REQ,
        )
        .expect("hover");
    println!("TIMING first hover: {:?}", t.elapsed());
    let hover_text = hover["contents"].to_string();
    println!("HOVER {hover_text}");
    assert!(
        hover_text.contains("Greeter") && hover_text.contains("Lib"),
        "hover should mention Greeter and Lib: {hover_text}"
    );

    // 3. definition (before text edits, positions are stable)
    let def = client
        .request(
            "textDocument/definition",
            json!({"textDocument": doc, "position": p(g_type)}),
            REQ,
        )
        .expect("definition");
    let def_uris = locations(&def);
    println!("DEFINITION {def_uris:?}");
    assert!(
        def_uris
            .iter()
            .filter_map(|u| uri_to_path(u))
            .any(|f| norm(&f) == norm(&greeter_cs)),
        "definition should be Lib/Greeter.cs, got {def_uris:?}"
    );

    // 4. semantic tokens
    let toks = client
        .request(
            "textDocument/semanticTokens/full",
            json!({"textDocument": doc}),
            REQ,
        )
        .expect("semantic tokens");
    let data: Vec<u32> = toks["data"]
        .as_array()
        .expect("data array")
        .iter()
        .map(|v| v.as_u64().unwrap() as u32)
        .collect();
    assert!(!data.is_empty(), "semantic token data is empty");
    assert!(legend.token_types.iter().any(|t| t == "class"));
    let decoded = decode_semantic_tokens(&data, &legend);
    println!("SEMANTIC TOKENS: {} tokens", decoded.len());
    assert!(
        decoded.iter().any(|t| t.token_type == "class"
            && t.line == g_type_start.line
            && t.start == g_type_start.character
            && t.length == 7),
        "no class token at Greeter {g_type_start:?}; line {} tokens: {:?}",
        g_type_start.line,
        decoded
            .iter()
            .filter(|t| t.line == g_type_start.line)
            .collect::<Vec<_>>()
    );

    // 2. completion after `g.` (insert a new line before the closing brace)
    let edit_line = 8u32; // the "    }" line closing Main
    let range = |l1, c1, l2, c2| Range {
        start: Position::new(l1, c1),
        end: Position::new(l2, c2),
    };
    client
        .did_change(
            &uri,
            2,
            &[TextEdit {
                range: range(edit_line, 0, edit_line, 0),
                text: "        g.\n".into(),
            }],
        )
        .unwrap();
    let t = Instant::now();
    let comp = client
        .request(
            "textDocument/completion",
            json!({"textDocument": doc, "position": {"line": edit_line, "character": 10},
                   "context": {"triggerKind": 2, "triggerCharacter": "."}}),
            REQ,
        )
        .expect("completion");
    println!("TIMING first completion: {:?}", t.elapsed());
    let items = comp["items"]
        .as_array()
        .or_else(|| comp.as_array())
        .expect("items");
    let labels: Vec<&str> = items.iter().filter_map(|i| i["label"].as_str()).collect();
    println!("COMPLETION {} items", labels.len());
    assert!(
        labels.contains(&"Greet"),
        "completion lacks Greet: {labels:?}"
    );

    // 5. pull diagnostics after introducing a type error
    client
        .did_change(
            &uri,
            3,
            &[TextEdit {
                range: range(edit_line, 0, edit_line + 1, 0),
                text: "        int x = \"s\";\n".into(),
            }],
        )
        .unwrap();
    let mut codes: Vec<String> = vec![];
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        let rep = client
            .request("textDocument/diagnostic", json!({"textDocument": doc}), REQ)
            .expect("pull diagnostics");
        codes = rep["items"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|d| {
                        d["code"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or(d["code"].to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        if codes.iter().any(|c| c == "CS0029") {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    println!("DIAGNOSTICS {codes:?}");
    assert!(codes.iter().any(|c| c == "CS0029"), "no CS0029: {codes:?}");

    // 6. rename Greet across both projects (revert the bad edit first)
    client
        .did_change(
            &uri,
            4,
            &[TextEdit {
                range: range(edit_line, 0, edit_line + 1, 0),
                text: String::new(),
            }],
        )
        .unwrap();
    let greet = pos_of(PROGRAM, "g.Greet", 0, 2);
    let rename = client
        .request(
            "textDocument/rename",
            json!({"textDocument": doc, "position": p(greet), "newName": "Salute"}),
            REQ,
        )
        .expect("rename");
    let mut touched: Vec<String> = vec![];
    if let Some(dc) = rename["documentChanges"].as_array() {
        touched.extend(
            dc.iter()
                .filter_map(|c| c["textDocument"]["uri"].as_str().map(str::to_owned)),
        );
    }
    if let Some(ch) = rename["changes"].as_object() {
        touched.extend(ch.keys().cloned());
    }
    println!("RENAME touched {touched:?}");
    let touched_paths: Vec<String> = touched
        .iter()
        .filter_map(|u| uri_to_path(u))
        .map(|p| norm(&p))
        .collect();
    assert!(
        touched_paths.contains(&norm(&greeter_cs)),
        "rename misses Lib: {touched_paths:?}"
    );
    assert!(
        touched_paths.contains(&norm(&program)),
        "rename misses App: {touched_paths:?}"
    );

    // a second request after all that, and a cancel round-trip sanity check
    let pending = client.request_async(
        "textDocument/hover",
        json!({"textDocument": doc, "position": p(greet)}),
    );
    pending.cancel();
    assert!(matches!(
        pending.recv_timeout(Duration::from_secs(1)),
        Err(LspError::Cancelled)
    ));

    // 7. clean shutdown
    let _ = rx
        .try_iter()
        .filter(|n| n.kind == MessageKind::Request)
        .count();
    let t = Instant::now();
    let clean = client.shutdown_and_exit(Duration::from_secs(30));
    println!("TIMING shutdown: {:?} clean={clean}", t.elapsed());
    assert!(
        clean,
        "server did not exit by itself; stderr:\n{}",
        client.stderr_log().join("\n")
    );
    drop(client);
}

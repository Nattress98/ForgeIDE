//! TypeScript / JavaScript language server (`typescript-language-server`)
//! specifics: pinned npm install, launch recipe, JS-root resolution and
//! detection of the workspace's own `typescript/lib/tsserver.js`.
//!
//! Like Roslyn, the server is never bundled: it is installed on first use
//! (after consent) with `npm install --prefix <data>/tsls`. It is driven
//! with the *workspace's* TypeScript when one is found walking up from the
//! file, so diagnostics match what the project's own `tsc` reports.

use crate::proc_tree;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Pinned `typescript-language-server` version (Apache-2.0).
pub const SERVER_VERSION: &str = "5.3.0";
/// Pinned fallback `typescript` version (Apache-2.0).
pub const TYPESCRIPT_VERSION: &str = "5.9.3";
/// npm package of the server.
pub const SERVER_PACKAGE: &str = "typescript-language-server";

/// Whether `path` is a file the TS server handles (by extension).
pub fn is_js_ts_path(path: &Path) -> bool {
    lsp_language_id(path).is_some()
}

/// LSP `languageId` for a JS/TS file (`typescriptreact` for tsx, ...).
pub fn lsp_language_id(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    Some(match ext.as_str() {
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        _ => return None,
    })
}

/// Whether a `package.json` declares `workspaces`.
fn has_workspaces(pkg: &Path) -> bool {
    std::fs::read_to_string(pkg)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .is_some_and(|v| !v["workspaces"].is_null())
}

/// The JS root serving `file`: the nearest ancestor whose `package.json` has
/// `workspaces` set; otherwise the top-most ancestor directory (not above
/// `boundary` when given and containing the file) holding a `package.json`;
/// `None` when no `package.json` exists on the way up (the caller may then use
/// the file's own directory or the opened folder). `node_modules` copies are
/// never roots: a file inside one resolves like any other (so go-to-definition
/// results opened from `node_modules` still route to the owning server).
pub fn js_root(file: &Path, boundary: Option<&Path>) -> Option<PathBuf> {
    let boundary = boundary.filter(|b| file.starts_with(b));
    let mut topmost: Option<PathBuf> = None;
    let mut inside = true; // still at or below the boundary
    let mut dir = file.parent();
    while let Some(d) = dir {
        let pkg = d.join("package.json");
        if pkg.is_file() {
            // A workspaces root wins even above the opened folder.
            if has_workspaces(&pkg) {
                return Some(d.to_path_buf());
            }
            // Packages inside node_modules are never the root of anything.
            if inside && !d.components().any(|c| c.as_os_str() == "node_modules") {
                topmost = Some(d.to_path_buf());
            }
        }
        if boundary.is_some_and(|b| d == b) {
            inside = false;
        }
        dir = d.parent();
    }
    topmost
}

/// The workspace's own tsserver: the nearest `node_modules/typescript/lib/
/// tsserver.js` walking up from `from` (a file or directory).
pub fn find_tsserver(from: &Path) -> Option<PathBuf> {
    let mut dir = Some(if from.is_dir() { from } else { from.parent()? });
    while let Some(d) = dir {
        let cand = d
            .join("node_modules")
            .join("typescript")
            .join("lib")
            .join("tsserver.js");
        if cand.is_file() {
            return Some(cand);
        }
        dir = d.parent();
    }
    None
}

/// Installed server entry point (`cli.mjs`) of the pinned version.
pub fn installed(tool_dir: &Path) -> Option<PathBuf> {
    let pkg = tool_dir
        .join("node_modules")
        .join(SERVER_PACKAGE)
        .join("package.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(pkg).ok()?).ok()?;
    if v["version"] != SERVER_VERSION {
        return None;
    }
    let cli = tool_dir
        .join("node_modules")
        .join(SERVER_PACKAGE)
        .join("lib")
        .join("cli.mjs");
    cli.is_file().then_some(cli)
}

/// The fallback tsserver inside the tool dir.
pub fn bundled_tsserver(tool_dir: &Path) -> PathBuf {
    tool_dir
        .join("node_modules")
        .join("typescript")
        .join("lib")
        .join("tsserver.js")
}

/// The tsserver to drive for `root`: the workspace's, else the fallback.
pub fn choose_tsserver(root: &Path, tool_dir: &Path) -> PathBuf {
    find_tsserver(root).unwrap_or_else(|| bundled_tsserver(tool_dir))
}

/// Whether `node` runs (on PATH).
pub fn node_available() -> bool {
    let mut cmd = Command::new("node");
    cmd.arg("--version");
    proc_tree::no_window(&mut cmd);
    cmd.output().is_ok_and(|o| o.status.success())
}

fn npm_program() -> &'static str {
    if cfg!(windows) { "npm.cmd" } else { "npm" }
}

/// Whether `npm` runs (on PATH).
pub fn npm_available() -> bool {
    let mut cmd = Command::new(npm_program());
    cmd.arg("--version");
    proc_tree::no_window(&mut cmd);
    cmd.output().is_ok_and(|o| o.status.success())
}

/// Install the pinned server and fallback TypeScript into `tool_dir` with
/// `npm install --prefix`. Returns the server entry point.
pub fn install(tool_dir: &Path) -> io::Result<PathBuf> {
    if let Some(p) = installed(tool_dir) {
        return Ok(p);
    }
    std::fs::create_dir_all(tool_dir)?;
    // A bare package.json keeps npm from walking up to some other project.
    let manifest = tool_dir.join("package.json");
    if !manifest.is_file() {
        std::fs::write(&manifest, "{\"name\":\"forge-tsls\",\"private\":true}\n")?;
    }
    let mut cmd = Command::new(npm_program());
    cmd.arg("install")
        .arg("--prefix")
        .arg(tool_dir)
        .arg("--no-audit")
        .arg("--no-fund")
        .arg("--save-exact")
        .arg(format!("{SERVER_PACKAGE}@{SERVER_VERSION}"))
        .arg(format!("typescript@{TYPESCRIPT_VERSION}"))
        .current_dir(tool_dir);
    proc_tree::prepare(&mut cmd);
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "npm install failed ({}):\n{}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    installed(tool_dir)
        .ok_or_else(|| io::Error::other("npm install succeeded but the server was not found"))
}

/// `node <cli.mjs> --stdio`: program and arguments.
pub fn launch(cli: &Path) -> (String, Vec<String>) {
    (
        "node".into(),
        vec![cli.to_string_lossy().into_owned(), "--stdio".into()],
    )
}

/// `initializationOptions` for a root: point the server at `tsserver`, keep
/// telemetry out, and enable auto-import / organize-imports friendly prefs.
pub fn initialization_options(tsserver: &Path) -> serde_json::Value {
    serde_json::json!({
        "hostInfo": "forge",
        "tsserver": {
            "path": tsserver.to_string_lossy(),
            // Set FORGE_TSSERVER_LOG=<dir> to get verbose tsserver logs (diagnostics only).
            "logVerbosity": if std::env::var_os("FORGE_TSSERVER_LOG").is_some() { "verbose" } else { "off" },
            "logDirectory": std::env::var("FORGE_TSSERVER_LOG").ok(),
        },
        "preferences": {
            "includeCompletionsForModuleExports": true,
            "includeCompletionsWithInsertText": true,
            "includeCompletionsForImportStatements": true,
            "importModuleSpecifierPreference": "shortest",
            "allowIncompleteCompletions": true,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(p: &Path, text: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    #[test]
    fn language_ids() {
        let id = |p: &str| lsp_language_id(Path::new(p));
        assert_eq!(id("a.ts"), Some("typescript"));
        assert_eq!(id("a.TSX"), Some("typescriptreact"));
        assert_eq!(id("a.mjs"), Some("javascript"));
        assert_eq!(id("a.jsx"), Some("javascriptreact"));
        assert_eq!(id("a.cs"), None);
        assert_eq!(id("package.json"), None);
    }

    #[test]
    fn nearest_workspaces_root_wins() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        touch(&r.join("package.json"), r#"{"workspaces":["apps/*"]}"#);
        touch(&r.join("apps/web/package.json"), r#"{"name":"web"}"#);
        let f = r.join("apps/web/src/a.ts");
        touch(&f, "");
        assert_eq!(js_root(&f, Some(r)), Some(r.to_path_buf()));
        assert_eq!(js_root(&f, None), Some(r.to_path_buf()));
    }

    #[test]
    fn topmost_package_json_without_workspaces() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        touch(&r.join("a/package.json"), "{}");
        touch(&r.join("a/b/package.json"), "{}");
        let f = r.join("a/b/src/x.tsx");
        touch(&f, "");
        assert_eq!(js_root(&f, Some(r)), Some(r.join("a")));
        // A boundary below the top-most package stops the walk.
        assert_eq!(js_root(&f, Some(&r.join("a/b"))), Some(r.join("a/b")));
    }

    #[test]
    fn no_package_json_is_none_and_node_modules_never_root() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        touch(&r.join("x/a.js"), "");
        assert_eq!(js_root(&r.join("x/a.js"), Some(r)), None);
        touch(&r.join("package.json"), "{}");
        touch(&r.join("node_modules/dep/package.json"), "{}");
        let f = r.join("node_modules/dep/index.js");
        touch(&f, "");
        assert_eq!(js_root(&f, Some(r)), Some(r.to_path_buf()));
    }

    #[test]
    fn tsserver_detection_walks_up() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let ts = r.join("node_modules/typescript/lib/tsserver.js");
        touch(&ts, "");
        let f = r.join("apps/web/src/a.ts");
        touch(&f, "");
        assert_eq!(find_tsserver(&f), Some(ts.clone()));
        assert_eq!(find_tsserver(&r.join("apps/web")), Some(ts.clone()));
        let tool = r.join("tool");
        assert_eq!(choose_tsserver(r, &tool), ts);
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(find_tsserver(&empty.path().join("a.ts")), None);
        assert_eq!(
            choose_tsserver(empty.path(), &tool),
            bundled_tsserver(&tool)
        );
    }

    #[test]
    fn installed_requires_pinned_version() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("node_modules").join(SERVER_PACKAGE);
        touch(&base.join("lib/cli.mjs"), "");
        touch(&base.join("package.json"), r#"{"version":"0.0.1"}"#);
        assert!(installed(d.path()).is_none());
        touch(
            &base.join("package.json"),
            &format!(r#"{{"version":"{SERVER_VERSION}"}}"#),
        );
        assert!(installed(d.path()).is_some());
    }

    #[test]
    fn init_options_carry_tsserver_path() {
        let o = initialization_options(Path::new("/x/typescript/lib/tsserver.js"));
        assert_eq!(o["tsserver"]["path"], "/x/typescript/lib/tsserver.js");
    }
}

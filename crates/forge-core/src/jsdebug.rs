//! vscode-js-debug (Microsoft, MIT) acquisition and the Forge launch recipes.
//!
//! The adapter is the standalone `js-debug-dap-v<ver>.tar.gz` from
//! <https://github.com/microsoft/vscode-js-debug/releases>: a Node program,
//! `js-debug/src/dapDebugServer.js`, that listens on TCP and treats every
//! connection as one DAP session (the root session plus one per debuggee
//! target, see [`crate::dap::hub`]). It is pinned by version and SHA-256,
//! downloaded on first use only with the user's consent, and needs `node` on
//! `PATH` (the same Node the user's project runs on).

use crate::netcoredbg::{run_tool, verify_sha256};
use crate::nodepkg::PackageManager;
use crate::proc_tree;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Pinned release tag.
pub const VERSION: &str = "v1.140.1";
/// Asset file name.
pub const FILE_NAME: &str = "js-debug-dap-v1.140.1.tar.gz";
/// Download URL (GitHub release asset).
pub const URL: &str = "https://github.com/microsoft/vscode-js-debug/releases/download/v1.140.1/js-debug-dap-v1.140.1.tar.gz";
/// Lower-case hex SHA-256 of the asset.
pub const SHA256: &str = "c72fab31bcbfdce6ad1f42adfd28eff8d4681dd3b03b5e2e6f9e72e6f9927faf";
/// Approximate download size, for the consent prompt.
pub const SIZE_BYTES: u64 = 1_249_566;

fn entry_path(tool_dir: &Path) -> PathBuf {
    tool_dir
        .join(VERSION)
        .join("js-debug")
        .join("src")
        .join("dapDebugServer.js")
}

/// The installed adapter entry point under `tool_dir`, if present.
pub fn installed(tool_dir: &Path) -> Option<PathBuf> {
    let p = entry_path(tool_dir);
    p.is_file().then_some(p)
}

/// `node` on `PATH`.
pub fn find_node() -> Option<PathBuf> {
    crate::term::find_on_path("node")
}

/// Download, verify and extract the adapter into `tool_dir`. A no-op if it
/// is installed. Same recipe as [`crate::netcoredbg::install`]: `curl`, pinned
/// SHA-256 (mismatch fails and deletes), system `tar`, staged then renamed.
pub fn install(tool_dir: &Path) -> Result<PathBuf, String> {
    if let Some(p) = installed(tool_dir) {
        return Ok(p);
    }
    std::fs::create_dir_all(tool_dir).map_err(|e| e.to_string())?;
    let stage = tool_dir.join(format!("{VERSION}.staging"));
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let r = install_into(tool_dir, &stage);
    let _ = std::fs::remove_dir_all(&stage);
    r
}

fn install_into(tool_dir: &Path, stage: &Path) -> Result<PathBuf, String> {
    let archive = stage.join(FILE_NAME);
    run_tool(
        "curl",
        proc_tree::no_window(&mut Command::new("curl"))
            .args(["--fail", "--silent", "--show-error", "--location"])
            .args(["--retry", "3", "--output"])
            .arg(&archive)
            .arg(URL),
    )
    .map_err(|e| e.to_string())?;
    verify_sha256(&archive, SHA256).map_err(|e| {
        let _ = std::fs::remove_file(&archive);
        e.to_string()
    })?;
    let extracted = stage.join("x");
    std::fs::create_dir_all(&extracted).map_err(|e| e.to_string())?;
    run_tool(
        "tar",
        proc_tree::no_window(&mut Command::new("tar"))
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&extracted),
    )
    .map_err(|e| e.to_string())?;
    if !extracted.join("js-debug/src/dapDebugServer.js").is_file() {
        return Err("archive did not contain js-debug/src/dapDebugServer.js".into());
    }
    let final_dir = tool_dir.join(VERSION);
    let _ = std::fs::remove_dir_all(&final_dir);
    std::fs::rename(&extracted, &final_dir).map_err(|e| e.to_string())?;
    Ok(entry_path(tool_dir))
}

/// A running `dapDebugServer.js`. Dropping it kills the process tree.
pub struct DebugServer {
    /// Address the server listens on.
    pub addr: SocketAddr,
    child: Child,
}

impl DebugServer {
    /// Start the server on an ephemeral loopback port and wait for it to
    /// report the address.
    pub fn start(node: &Path, entry: &Path) -> Result<DebugServer, String> {
        let mut cmd = Command::new(node);
        cmd.arg(entry).args(["0", "127.0.0.1"]);
        proc_tree::prepare(&mut cmd);
        cmd.stdin(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("could not start node ({}): {e}", node.display()))?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            // Nobody listens any more; keep draining so the
                            // server never blocks on a full pipe.
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left) {
                Ok(line) => {
                    if let Some(addr) = parse_listening(&line) {
                        return Ok(DebugServer { addr, child });
                    }
                }
                Err(_) => {
                    proc_tree::kill_tree(child.id());
                    let _ = child.kill();
                    return Err("the JavaScript debug adapter did not start listening".into());
                }
            }
        }
    }
}

impl Drop for DebugServer {
    fn drop(&mut self) {
        proc_tree::kill_tree(self.child.id());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Parse `Debug server listening at 127.0.0.1:54321`.
pub fn parse_listening(line: &str) -> Option<SocketAddr> {
    line.trim()
        .strip_prefix("Debug server listening at ")?
        .trim()
        .parse()
        .ok()
}

/// Browsers js-debug can launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browser {
    /// Google Chrome.
    Chrome,
    /// Microsoft Edge (always present on Windows).
    Edge,
}

/// What to debug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Run `<pm> run <script>` under the debugger; child Node processes are
    /// attached automatically.
    NpmScript {
        /// Package directory.
        dir: PathBuf,
        /// Package manager.
        manager: PackageManager,
        /// Script name.
        script: String,
    },
    /// Run a `.js`/`.mjs`/`.cjs`/`.ts` file with Node.
    File {
        /// The file.
        file: PathBuf,
        /// Working directory.
        cwd: PathBuf,
    },
    /// Attach to a Node process started with `--inspect`.
    Attach {
        /// Inspector host.
        host: String,
        /// Inspector port.
        port: u16,
    },
    /// Launch a browser at a dev-server URL.
    Browser {
        /// Which browser.
        browser: Browser,
        /// Page URL.
        url: String,
        /// Directory source files are served from.
        web_root: PathBuf,
    },
}

const SKIP_FILES: [&str; 1] = ["<node_internals>/**"];

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

impl Target {
    /// DAP adapter id.
    pub fn adapter_id(&self) -> &'static str {
        match self {
            Target::Browser {
                browser: Browser::Edge,
                ..
            } => "pwa-msedge",
            Target::Browser { .. } => "pwa-chrome",
            _ => "pwa-node",
        }
    }

    /// Whether the DAP request is `attach` (otherwise `launch`).
    pub fn is_attach(&self) -> bool {
        matches!(self, Target::Attach { .. })
    }

    /// The `launch` / `attach` request arguments.
    pub fn to_arguments(&self) -> Value {
        match self {
            Target::NpmScript {
                dir,
                manager,
                script,
            } => json!({
                "type": "pwa-node",
                "request": "launch",
                "name": format!("{} run {script}", manager.name()),
                "runtimeExecutable": manager.name(),
                "runtimeArgs": manager.run_args(script),
                "cwd": s(dir),
                "console": "internalConsole",
                "sourceMaps": true,
                "skipFiles": SKIP_FILES,
                "autoAttachChildProcesses": true,
            }),
            Target::File { file, cwd } => json!({
                "type": "pwa-node",
                "request": "launch",
                "name": file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                "program": s(file),
                "cwd": s(cwd),
                "console": "internalConsole",
                "sourceMaps": true,
                "skipFiles": SKIP_FILES,
                "autoAttachChildProcesses": true,
            }),
            Target::Attach { host, port } => json!({
                "type": "pwa-node",
                "request": "attach",
                "name": format!("Attach to {host}:{port}"),
                "address": host,
                "port": port,
                "sourceMaps": true,
                "skipFiles": SKIP_FILES,
                "continueOnAttach": false,
            }),
            Target::Browser {
                url, web_root, ..
            } => json!({
                "type": self.adapter_id(),
                "request": "launch",
                "name": format!("Open {url}"),
                "url": url,
                "webRoot": s(web_root),
                "sourceMaps": true,
                "skipFiles": SKIP_FILES,
            }),
        }
    }
}

/// A likely dev-server URL for a package, from its dependency hints.
pub fn default_dev_url(hints: &[String]) -> &'static str {
    if hints.iter().any(|h| h == "vite") {
        "http://localhost:5173"
    } else {
        // Next.js, create-react-app and most others.
        "http://localhost:3000"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_asset_is_well_formed() {
        assert!(URL.starts_with("https://github.com/microsoft/vscode-js-debug/releases/download/"));
        assert!(URL.contains(VERSION) && URL.ends_with(FILE_NAME));
        assert_eq!(SHA256.len(), 64);
        assert!(SHA256.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    }

    #[test]
    fn listening_line() {
        let a = parse_listening("Debug server listening at 127.0.0.1:54321\r\n").unwrap();
        assert_eq!(a.port(), 54321);
        assert!(parse_listening("something else").is_none());
    }

    #[test]
    fn npm_script_launch() {
        let t = Target::NpmScript {
            dir: PathBuf::from("/r/apps/web"),
            manager: PackageManager::Pnpm,
            script: "dev".into(),
        };
        let v = t.to_arguments();
        assert_eq!(t.adapter_id(), "pwa-node");
        assert_eq!(v["request"], "launch");
        assert_eq!(v["runtimeExecutable"], "pnpm");
        assert_eq!(v["runtimeArgs"], json!(["run", "dev"]));
        assert_eq!(v["sourceMaps"], true);
        assert_eq!(v["skipFiles"][0], "<node_internals>/**");
        assert_eq!(v["autoAttachChildProcesses"], true);
        assert!(!t.is_attach());
    }

    #[test]
    fn attach_and_browser() {
        let a = Target::Attach {
            host: "127.0.0.1".into(),
            port: 9229,
        };
        assert!(a.is_attach());
        assert_eq!(a.to_arguments()["port"], 9229);
        assert_eq!(a.to_arguments()["request"], "attach");
        let b = Target::Browser {
            browser: Browser::Edge,
            url: "http://localhost:5173".into(),
            web_root: PathBuf::from("/r/web"),
        };
        assert_eq!(b.adapter_id(), "pwa-msedge");
        assert_eq!(b.to_arguments()["type"], "pwa-msedge");
        assert_eq!(b.to_arguments()["webRoot"], "/r/web");
        assert_eq!(default_dev_url(&["vite".into()]), "http://localhost:5173");
        assert_eq!(default_dev_url(&["next".into()]), "http://localhost:3000");
    }

    #[test]
    fn file_launch() {
        let t = Target::File {
            file: PathBuf::from("/p/app.js"),
            cwd: PathBuf::from("/p"),
        };
        let v = t.to_arguments();
        assert_eq!(v["program"], "/p/app.js");
        assert_eq!(v["name"], "app.js");
    }
}

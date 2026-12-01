//! Relay for Claude Code `command` hooks: reads the hook JSON from stdin and
//! forwards it to Forge's loopback receiver. Usage: `forge-claude-hook <url>`
//! where `<url>` is `http://127.0.0.1:<port>/hook/<token>`.
//!
//! Always prints nothing and exits 0 (a hook must never disturb Claude Code),
//! except for a usage error (exit 2 is avoided: it would block some events).

use std::io::Read;

fn main() {
    let Some(url) = std::env::args().nth(1) else {
        eprintln!("usage: forge-claude-hook <url>");
        return;
    };
    let mut body = Vec::new();
    if std::io::stdin().read_to_end(&mut body).is_err() {
        return;
    }
    if let Err(e) = forge_core::claude::post_to_receiver(&url, &body) {
        eprintln!("forge-claude-hook: {e}");
    }
}

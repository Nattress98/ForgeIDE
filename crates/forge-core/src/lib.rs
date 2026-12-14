//! Forge IDE core.
//!
//! UI-independent state and services: documents, workspace model, filesystem
//! synchronisation, and LSP/DAP/PTY process management. See
//! `docs/ARCHITECTURE.md` for the module plan; modules land with their
//! vertical-slice tickets (SLICE-03 onwards).

pub mod build;
pub mod checkout;
pub mod claude;
pub mod dap;
pub mod diagnostics;
pub mod discovery;
pub mod documents;
pub mod forgeignore;
pub mod fssync;
pub mod git;
pub mod jsdebug;
pub mod launch_settings;
pub mod lsp;
pub mod netcoredbg;
pub mod nodepkg;
pub mod nuget;
mod proc_tree;
pub use proc_tree::no_window;
pub mod project;
pub mod roots;
pub mod roslyn;
pub mod run;
pub mod run_profiles;
pub mod scaffold;
pub mod solution;
pub mod term;
pub mod testing;
pub mod testscan;
pub mod textsearch;
pub mod toolchain;
pub mod tsls;
pub mod usersecrets;

/// Forge version, taken from the workspace manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_semver_like() {
        assert_eq!(VERSION.split('.').count(), 3);
    }
}

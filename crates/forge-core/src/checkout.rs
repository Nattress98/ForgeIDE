//! Detecting *separate checkouts* while walking a workspace: linked git
//! worktrees and nested clones hold full copies of the sources and would show
//! up as duplicates in search / discovery. Submodules are legitimate source and
//! are kept. One `.git` metadata (and, for files, a tiny read) per directory.

use std::path::Path;

/// What a directory's `.git` entry says about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitMarker {
    /// No `.git` here.
    None,
    /// `.git` file with `gitdir: .../worktrees/...`.
    LinkedWorktree,
    /// `.git` file pointing elsewhere (e.g. `.../modules/...`): a submodule.
    Submodule,
    /// `.git` directory: a regular clone.
    Repo,
}

pub fn git_marker(dir: &Path) -> GitMarker {
    let dot_git = dir.join(".git");
    let Ok(md) = std::fs::metadata(&dot_git) else {
        return GitMarker::None;
    };
    if md.is_dir() {
        return GitMarker::Repo;
    }
    if md.len() > 4096 {
        return GitMarker::Submodule;
    }
    let text = std::fs::read_to_string(&dot_git).unwrap_or_default();
    let target = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("gitdir:"))
        .unwrap_or("")
        .replace('\\', "/");
    if target.contains("/worktrees/") {
        GitMarker::LinkedWorktree
    } else {
        GitMarker::Submodule
    }
}

/// Hidden (dot) folders that hold real, searchable config. Every other dot
/// folder (`.build-temp`, `.wt`, `.agents`, caches, ...) is tool scratch space
/// that often contains full copies of the sources, so search skips it.
const SEARCHABLE_DOT_DIRS: &[&str] = &[".github", ".config", ".vscode", ".devcontainer", ".husky", ".claude"];

/// Should file search (Go To All, Find in Files) skip directory `name`?
pub fn is_scratch_dot_dir(name: &str) -> bool {
    name.starts_with('.') && !SEARCHABLE_DOT_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name))
}

/// Is the walk root itself in a git repo (it or an ancestor has `.git`)?
pub fn root_inside_repo(root: &Path) -> bool {
    root.ancestors().any(|a| a.join(".git").exists())
}

/// Decide whether to descend into subdirectory `dir` of a walk. `inside_repo`
/// is the state of the parent directory. Returns `None` when `dir` is a
/// separate checkout to skip, else the `inside_repo` state for its children.
/// (The walk root is never passed here, so it is never skipped.)
///
/// Only linked worktrees are skipped. A nested `.git` directory is NOT a
/// duplicate: a folder that is itself a repo often holds the real product
/// repos side by side (e.g. `RED/` with `RED API/`, `Spyda/`), and skipping
/// them emptied the Solution Explorer's Projects list.
pub fn descend(dir: &Path, inside_repo: bool) -> Option<bool> {
    match git_marker(dir) {
        GitMarker::None => Some(inside_repo),
        GitMarker::LinkedWorktree => None,
        GitMarker::Submodule | GitMarker::Repo => Some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn mk(root: &Path, rel: &str, git: Option<&str>) {
        let d = root.join(rel);
        fs::create_dir_all(&d).unwrap();
        match git {
            Some("dir") => fs::create_dir_all(d.join(".git")).unwrap(),
            Some(text) => fs::write(d.join(".git"), text).unwrap(),
            None => {}
        }
    }

    #[test]
    fn classifies_markers() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        mk(r, "wt", Some("gitdir: C:/x/.git/worktrees/foo\n"));
        mk(r, "wt2", Some("gitdir: C:\\x\\.git\\worktrees\\foo"));
        mk(r, "sm", Some("gitdir: ../.git/modules/sm"));
        mk(r, "clone", Some("dir"));
        mk(r, "plain", None);
        assert_eq!(git_marker(&r.join("wt")), GitMarker::LinkedWorktree);
        assert_eq!(git_marker(&r.join("wt2")), GitMarker::LinkedWorktree);
        assert_eq!(git_marker(&r.join("sm")), GitMarker::Submodule);
        assert_eq!(git_marker(&r.join("clone")), GitMarker::Repo);
        assert_eq!(git_marker(&r.join("plain")), GitMarker::None);
    }

    #[test]
    fn scratch_dot_dirs() {
        assert!(is_scratch_dot_dir(".build-temp"));
        assert!(is_scratch_dot_dir(".wt"));
        assert!(!is_scratch_dot_dir(".github"));
        assert!(!is_scratch_dot_dir("Common"));
    }

    #[test]
    fn worktree_skipped_submodule_kept() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        mk(r, "wt", Some("gitdir: C:/x/.git/worktrees/foo"));
        mk(r, "sm", Some("gitdir: ../.git/modules/sm"));
        assert_eq!(descend(&r.join("wt"), true), None);
        assert_eq!(descend(&r.join("wt"), false), None);
        assert_eq!(descend(&r.join("sm"), false), Some(true));
    }

    #[test]
    fn nested_repos_are_kept() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        // Workspace root is itself a repo holding the real repos side by side.
        mk(r, "repo", Some("dir"));
        mk(r, "repo/Api", Some("dir"));
        let repo = r.join("repo");
        assert!(root_inside_repo(&repo));
        assert_eq!(descend(&repo.join("Api"), true), Some(true));
        // Plain folder with side-by-side repos.
        mk(r, "multi/a", Some("dir"));
        let multi = r.join("multi");
        assert!(!root_inside_repo(&multi));
        assert_eq!(descend(&multi.join("a"), false), Some(true));
    }
}

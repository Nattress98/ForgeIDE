//! Minimal git integration (SLICE-11): shells out to the `git` CLI and parses
//! its machine-readable output. Never blocks on credentials
//! (`GIT_TERMINAL_PROMPT=0`) and every call has a timeout.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;

const LOCAL_TIMEOUT: Duration = Duration::from_secs(30);
const NETWORK_TIMEOUT: Duration = Duration::from_secs(60);

/// One changed path. `index` / `worktree` are porcelain status letters
/// (`M A D R C U`, `?` for untracked); `None` means unchanged on that side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitEntry {
    /// Relative to the repository root, `/` separated.
    pub path: String,
    /// Absolute native path.
    pub abs: String,
    pub orig_path: Option<String>,
    pub index: Option<char>,
    pub worktree: Option<char>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    /// `ready`, `noGit` (git not installed) or `noRepo`.
    pub state: &'static str,
    pub message: String,
    pub root: String,
    /// Current branch, or `None` when detached.
    pub branch: Option<String>,
    pub detached_at: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub entries: Vec<GitEntry>,
}

/// Run `git args` in `cwd`, returning stdout. Errors carry git's stderr.
fn run(cwd: &Path, args: &[&str], timeout: Duration) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GCM_INTERACTIVE", "never")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "git is not installed (or not on PATH)".to_string()
        } else {
            format!("could not start git: {e}")
        }
    })?;
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    let out_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        b
    });
    let err_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        b
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "git {} timed out after {}s",
                    args.first().unwrap_or(&""),
                    timeout.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(format!("git: {e}")),
        }
    };
    let stdout = out_t.join().unwrap_or_default();
    let stderr = err_t.join().unwrap_or_default();
    if status.success() {
        Ok(stdout)
    } else {
        let msg = String::from_utf8_lossy(&stderr).trim().to_string();
        Err(if msg.is_empty() {
            format!("git {} failed ({status})", args.first().unwrap_or(&""))
        } else {
            msg
        })
    }
}

fn text(b: Vec<u8>) -> String {
    String::from_utf8_lossy(&b).into_owned()
}

fn native(p: &str) -> String {
    if cfg!(windows) {
        p.replace('/', "\\")
    } else {
        p.to_string()
    }
}

/// The repository root containing `dir`.
pub fn repo_root(dir: &Path) -> Result<PathBuf, String> {
    let out = text(run(dir, &["rev-parse", "--show-toplevel"], LOCAL_TIMEOUT)?);
    Ok(PathBuf::from(native(out.trim())))
}

const SCAN_MAX_DEPTH: usize = 4;
const SCAN_MAX_REPOS: usize = 50;
const SCAN_MAX_DIRS: usize = 20_000;
const SCAN_SKIP: &[&str] = &["node_modules", "bin", "obj", "target", "dist", "packages"];

fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/');
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s.to_string()
    }
}

/// Bounded filesystem scan for git repositories at or under `root` (a directory
/// holding `.git`, as a dir or a file for worktrees/submodules). Does not
/// descend into a repo once found, nor into hidden/build-output dirs; does not
/// follow symlinks. Never shells out to git.
pub fn scan_repos(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut visited = 0usize;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        visited += 1;
        if visited > SCAN_MAX_DIRS || found.len() >= SCAN_MAX_REPOS {
            break;
        }
        // A real repo: `.git` is a file (worktree / submodule) or a directory with a HEAD.
        // A leftover `.git` folder without one is not a repository; keep looking below it.
        let dot_git = dir.join(".git");
        if dot_git.is_file() || dot_git.join("HEAD").is_file() {
            found.push(dir.clone());
            // Only the workspace root itself is searched for repos nested inside a repo.
            if depth > 0 {
                continue;
            }
        }
        if depth >= SCAN_MAX_DEPTH {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut subs: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_lowercase();
                !n.starts_with('.') && !SCAN_SKIP.contains(&n.as_str())
            })
            .map(|e| e.path())
            .collect();
        // Reverse so the stack pops in alphabetical order.
        subs.sort_by_key(|p| std::cmp::Reverse(path_key(p)));
        stack.extend(subs.into_iter().map(|p| (p, depth + 1)));
    }
    found.sort_by_key(|p| path_key(p));
    found
}

/// Repositories relevant to a workspace folder: the repo containing it (if any,
/// listed first) plus nested repos found by [`scan_repos`].
pub fn discover_repos(root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let own = repo_root(root).ok();
    if let Some(r) = &own {
        out.push(r.clone());
    }
    for p in scan_repos(root) {
        if !out.iter().any(|o| path_key(o) == path_key(&p)) {
            out.push(p);
        }
    }
    out.truncate(SCAN_MAX_REPOS);
    out
}

/// Parse `status --porcelain=v2 -z --branch` output.
pub fn parse_status(root: &Path, raw: &str) -> GitStatus {
    let mut st = GitStatus {
        state: "ready",
        root: root.display().to_string(),
        ..Default::default()
    };
    let letter = |c: char| if c == '.' { None } else { Some(c) };
    let mut oid = "";
    let mut parts = raw.split('\0');
    while let Some(rec) = parts.next() {
        if rec.is_empty() {
            continue;
        }
        if let Some(h) = rec.strip_prefix("# ") {
            if let Some(v) = h.strip_prefix("branch.head ") {
                if v == "(detached)" {
                    st.detached_at = Some(oid.chars().take(7).collect())
                } else {
                    st.branch = Some(v.to_string())
                }
            } else if let Some(v) = h.strip_prefix("branch.oid ") {
                oid = v;
            } else if let Some(v) = h.strip_prefix("branch.upstream ") {
                st.upstream = Some(v.to_string());
            } else if let Some(v) = h.strip_prefix("branch.ab ") {
                let mut it = v.split(' ');
                st.ahead = it
                    .next()
                    .and_then(|s| s.trim_start_matches('+').parse().ok())
                    .unwrap_or(0);
                st.behind = it
                    .next()
                    .and_then(|s| s.trim_start_matches('-').parse().ok())
                    .unwrap_or(0);
            }
            continue;
        }
        let kind = rec.chars().next().unwrap_or(' ');
        let (path, orig, xy) = match kind {
            '1' => {
                let f: Vec<&str> = rec.splitn(9, ' ').collect();
                if f.len() < 9 {
                    continue;
                }
                (f[8].to_string(), None, f[1])
            }
            '2' => {
                let f: Vec<&str> = rec.splitn(10, ' ').collect();
                if f.len() < 10 {
                    continue;
                }
                (f[9].to_string(), parts.next().map(str::to_string), f[1])
            }
            'u' => {
                let f: Vec<&str> = rec.splitn(11, ' ').collect();
                if f.len() < 11 {
                    continue;
                }
                (f[10].to_string(), None, "UU")
            }
            '?' => (rec[2..].to_string(), None, "?."),
            _ => continue, // '!' ignored
        };
        let mut c = xy.chars();
        let (x, y) = (c.next().unwrap_or('.'), c.next().unwrap_or('.'));
        let (index, worktree) = if kind == '?' {
            (None, Some('?'))
        } else {
            (letter(x), letter(y))
        };
        st.entries.push(GitEntry {
            abs: native(&root.join(&path).display().to_string()),
            path,
            orig_path: orig,
            index,
            worktree,
        });
    }
    st
}

/// Status for the repository containing `workspace`; `state` says why not if
/// git is missing or the folder isn't a repository.
pub fn status(workspace: &Path) -> GitStatus {
    let root = match repo_root(workspace) {
        Ok(r) => r,
        Err(e) if e.contains("not installed") => {
            return GitStatus {
                state: "noGit",
                message: e,
                ..Default::default()
            };
        }
        Err(e) => {
            return GitStatus {
                state: "noRepo",
                message: e,
                ..Default::default()
            };
        }
    };
    match run(
        &root,
        &["status", "--porcelain=v2", "-z", "--branch"],
        LOCAL_TIMEOUT,
    ) {
        Ok(b) => parse_status(&root, &text(b)),
        Err(e) => GitStatus {
            state: "noRepo",
            message: e,
            ..Default::default()
        },
    }
}

fn rel(root: &Path, abs: &str) -> String {
    let p = Path::new(abs);
    p.strip_prefix(root)
        .unwrap_or(p)
        .display()
        .to_string()
        .replace('\\', "/")
}

/// Text of `path` at HEAD (empty for files not in HEAD, e.g. new files).
pub fn show_head(root: &Path, path: &str) -> String {
    let spec = format!("HEAD:{}", rel(root, path));
    run(root, &["show", &spec], LOCAL_TIMEOUT)
        .map(text)
        .unwrap_or_default()
}

fn has_head(root: &Path) -> bool {
    run(
        root,
        &["rev-parse", "--verify", "-q", "HEAD"],
        LOCAL_TIMEOUT,
    )
    .is_ok()
}

fn with_paths<'a>(base: &[&'a str], paths: &'a [String]) -> Vec<&'a str> {
    let mut v: Vec<&str> = base.to_vec();
    v.push("--");
    v.extend(paths.iter().map(String::as_str));
    v
}

/// Stage `paths` (relative or absolute); empty = everything.
pub fn stage(root: &Path, paths: &[String]) -> Result<(), String> {
    let rels: Vec<String> = paths.iter().map(|p| rel(root, p)).collect();
    let args = if rels.is_empty() {
        vec!["add", "-A"]
    } else {
        with_paths(&["add", "-A"], &rels)
    };
    run(root, &args, LOCAL_TIMEOUT).map(|_| ())
}

/// Unstage `paths`; empty = everything.
pub fn unstage(root: &Path, paths: &[String]) -> Result<(), String> {
    let rels: Vec<String> = if paths.is_empty() {
        vec![".".into()]
    } else {
        paths.iter().map(|p| rel(root, p)).collect()
    };
    let args = if has_head(root) {
        with_paths(&["restore", "--staged"], &rels)
    } else {
        with_paths(&["rm", "--cached", "-r", "-q"], &rels)
    };
    run(root, &args, LOCAL_TIMEOUT).map(|_| ())
}

/// Discard unstaged changes in `paths` (empty = all). Tracked files are restored
/// from the index (`restore --worktree`), so anything already staged is kept;
/// untracked files/dirs are deleted (`clean`). Conflicted files are skipped.
pub fn discard(root: &Path, paths: &[String]) -> Result<(), String> {
    let want: Vec<String> = paths
        .iter()
        .map(|p| rel(root, p).trim_end_matches('/').to_string())
        .collect();
    let (mut tracked, mut untracked) = (Vec::new(), Vec::new());
    for e in status(root).entries {
        let Some(w) = e.worktree else { continue };
        if !want.is_empty() && !want.iter().any(|p| *p == e.path.trim_end_matches('/')) {
            continue;
        }
        match w {
            '?' => untracked.push(e.path),
            'U' => {}
            _ => tracked.push(e.path),
        }
    }
    if !tracked.is_empty() {
        run(
            root,
            &with_paths(&["restore", "--worktree"], &tracked),
            LOCAL_TIMEOUT,
        )?;
    }
    if !untracked.is_empty() {
        run(
            root,
            &with_paths(&["clean", "-f", "-d", "-q"], &untracked),
            LOCAL_TIMEOUT,
        )?;
    }
    Ok(())
}

/// One entry of the stash stack; `index` is the `stash@{n}` position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stash {
    pub index: u32,
    pub message: String,
}

pub fn stash_list(root: &Path) -> Result<Vec<Stash>, String> {
    let out = text(run(
        root,
        &["stash", "list", "--format=%gd%x00%s"],
        LOCAL_TIMEOUT,
    )?);
    Ok(out
        .lines()
        .filter_map(|l| {
            let (gd, msg) = l.split_once('\0')?;
            let index = gd
                .strip_prefix("stash@{")?
                .strip_suffix('}')?
                .parse()
                .ok()?;
            Some(Stash {
                index,
                message: msg.to_string(),
            })
        })
        .collect())
}

/// Stash everything including untracked files. Returns git's message
/// (e.g. "No local changes to save").
pub fn stash_push(root: &Path, message: &str) -> Result<String, String> {
    let mut args = vec!["stash", "push", "-u"];
    let m = message.trim();
    if !m.is_empty() {
        args.extend(["-m", m]);
    }
    run(root, &args, LOCAL_TIMEOUT).map(text)
}

fn stash_op(root: &Path, verb: &str, index: u32) -> Result<String, String> {
    let r = format!("stash@{{{index}}}");
    run(root, &["stash", verb, &r], LOCAL_TIMEOUT).map(text)
}

pub fn stash_apply(root: &Path, index: u32) -> Result<String, String> {
    stash_op(root, "apply", index)
}

/// Like apply, but git keeps the stash if applying conflicts.
pub fn stash_pop(root: &Path, index: u32) -> Result<String, String> {
    stash_op(root, "pop", index)
}

pub fn stash_drop(root: &Path, index: u32) -> Result<String, String> {
    stash_op(root, "drop", index)
}

pub fn commit(root: &Path, message: &str) -> Result<(), String> {
    if message.trim().is_empty() {
        return Err("Enter a commit message".into());
    }
    run(root, &["commit", "-m", message], LOCAL_TIMEOUT).map(|_| ())
}

/// Local branch names and the current one (if any).
pub fn branches(root: &Path) -> Result<(Vec<String>, Option<String>), String> {
    let list = text(run(
        root,
        &["branch", "--list", "--format=%(refname:short)"],
        LOCAL_TIMEOUT,
    )?);
    let names: Vec<String> = list
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('('))
        .map(String::from)
        .collect();
    let cur = text(run(root, &["branch", "--show-current"], LOCAL_TIMEOUT)?)
        .trim()
        .to_string();
    Ok((names, if cur.is_empty() { None } else { Some(cur) }))
}

pub fn switch_branch(root: &Path, name: &str) -> Result<(), String> {
    if name.is_empty() || name.starts_with('-') {
        return Err(format!("invalid branch name: {name}"));
    }
    run(root, &["switch", name], LOCAL_TIMEOUT).map(|_| ())
}

/// Create branch `name` from the current HEAD and switch to it (`git switch -c`).
/// Uncommitted changes carry over to the new branch, as in VS / VS Code.
pub fn create_branch(root: &Path, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('-') {
        return Err(format!("invalid branch name: {name}"));
    }
    run(
        root,
        &["check-ref-format", "--branch", name],
        LOCAL_TIMEOUT,
    )
    .map_err(|_| format!("invalid branch name: {name}"))?;
    run(root, &["switch", "-c", name], LOCAL_TIMEOUT).map(|_| ())
}

/// Fast-forward-only pull, so it can never open a merge editor or conflict.
pub fn pull(root: &Path) -> Result<String, String> {
    run(root, &["pull", "--ff-only"], NETWORK_TIMEOUT).map(text)
}

/// Fetch every remote and prune deleted remote branches. Never touches the working copy.
pub fn fetch(root: &Path) -> Result<String, String> {
    run(root, &["fetch", "--all", "--prune"], NETWORK_TIMEOUT).map(text)
}

/// One checkout of the repository (`git worktree list`): the main one or a linked one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    /// Absolute native path.
    pub path: String,
    /// Short branch name, or `None` when detached.
    pub branch: Option<String>,
    /// Abbreviated HEAD commit.
    pub head: String,
    /// The worktree `root` belongs to.
    pub current: bool,
    /// Its directory is gone (`git worktree prune` would remove it).
    pub prunable: bool,
}

fn parse_worktrees(out: &str, current_root: &Path) -> Vec<Worktree> {
    let cur = path_key(current_root);
    let mut list = Vec::new();
    for block in out.split("\n\n") {
        let (mut path, mut branch, mut head, mut bare, mut prunable) = (None, None, String::new(), false, false);
        for line in block.lines() {
            let (k, v) = line.split_once(' ').unwrap_or((line, ""));
            match k {
                "worktree" => path = Some(native(v)),
                "HEAD" => head = v.chars().take(8).collect(),
                "branch" => branch = Some(v.strip_prefix("refs/heads/").unwrap_or(v).to_string()),
                "bare" => bare = true,
                "prunable" => prunable = true,
                _ => {}
            }
        }
        if let (Some(path), false) = (path, bare) {
            let current = path_key(Path::new(&path)) == cur;
            list.push(Worktree { path, branch, head, current, prunable });
        }
    }
    list
}

/// All worktrees of the repository containing `root` (main checkout first).
pub fn worktrees(root: &Path) -> Result<Vec<Worktree>, String> {
    let top = repo_root(root)?;
    let out = text(run(&top, &["worktree", "list", "--porcelain"], LOCAL_TIMEOUT)?);
    Ok(parse_worktrees(&out.replace("\r\n", "\n"), &top))
}

/// The path to open when moving from workspace `ws` (a folder or solution inside
/// repo `repo`) to worktree `wt`: the same relative path in `wt` if it exists
/// there, else `wt` itself.
pub fn map_to_worktree(repo: &Path, wt: &Path, ws: &Path) -> PathBuf {
    let (r, w) = (path_key(repo), path_key(ws));
    let ws_s = ws.to_string_lossy().replace('\\', "/");
    let ws_s = ws_s.trim_end_matches('/');
    if let Some(rel) = w.strip_prefix(&r).and_then(|rest| rest.strip_prefix('/')) {
        if let Some(orig) = ws_s.get(ws_s.len().saturating_sub(rel.len())..) {
            let cand = wt.join(native(orig));
            if cand.exists() {
                return cand;
            }
        }
    }
    wt.to_path_buf()
}

/// Push the current branch, setting `origin` as upstream when it has none.
pub fn push(root: &Path) -> Result<String, String> {
    let st = status(root);
    let args: Vec<&str> = if st.upstream.is_some() {
        vec!["push"]
    } else {
        vec!["push", "--set-upstream", "origin", "HEAD"]
    };
    run(root, &args, NETWORK_TIMEOUT).map(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        run(dir, args, LOCAL_TIMEOUT).unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        git(d.path(), &["init", "-q", "-b", "main"]);
        git(d.path(), &["config", "user.email", "t@example.com"]);
        git(d.path(), &["config", "user.name", "T"]);
        git(d.path(), &["config", "commit.gpgsign", "false"]);
        git(d.path(), &["config", "core.autocrlf", "false"]); // exact file contents in asserts
        d
    }

    #[test]
    fn parses_porcelain_v2() {
        let raw = "# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
                   1 .M N... 100644 100644 100644 a b src/a.cs\0\
                   2 R. N... 100644 100644 100644 a b R100 new.cs\0old.cs\0\
                   ? untracked file.txt\0";
        let s = parse_status(Path::new("/r"), raw);
        assert_eq!(
            (s.branch.as_deref(), s.ahead, s.behind),
            (Some("main"), 2, 1)
        );
        assert_eq!(s.upstream.as_deref(), Some("origin/main"));
        assert_eq!(s.entries.len(), 3);
        assert_eq!(
            (s.entries[0].index, s.entries[0].worktree),
            (None, Some('M'))
        );
        assert_eq!(s.entries[1].orig_path.as_deref(), Some("old.cs"));
        assert_eq!(s.entries[1].index, Some('R'));
        assert_eq!(s.entries[2].path, "untracked file.txt");
        assert_eq!(s.entries[2].worktree, Some('?'));
    }

    #[test]
    fn scan_finds_nested_repos_and_skips_noise() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let mk = |p: &str| {
            std::fs::create_dir_all(r.join(p)).unwrap();
            if p.ends_with(".git") {
                std::fs::write(r.join(p).join("HEAD"), "ref: refs/heads/main").unwrap();
            }
        };
        std::fs::create_dir_all(r.join(".git/info")).unwrap(); // leftover, not a repo
        mk("a/.git");
        mk("a/inner/.git"); // inside a repo: not descended
        mk("group/b/.git");
        mk("group/deep/x/y/z/.git"); // too deep
        mk("node_modules/c/.git");
        mk(".hidden/d/.git");
        mk("target/e/.git");
        mk("plain/sub");
        std::fs::create_dir_all(r.join("wt")).unwrap();
        std::fs::write(r.join("wt/.git"), "gitdir: elsewhere").unwrap(); // worktree-style file
        let names: Vec<String> = scan_repos(r)
            .iter()
            .map(|p| {
                p.strip_prefix(r)
                    .unwrap()
                    .display()
                    .to_string()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(names, ["a", "group/b", "wt"]);
        // A folder that is itself a repo yields itself plus repos nested directly under it.
        assert_eq!(scan_repos(&r.join("a")), [r.join("a"), r.join("a/inner")]);
    }

    #[test]
    fn not_a_repo() {
        let d = tempfile::tempdir().unwrap();
        // A temp dir under a user-level repo would be detected; only assert the
        // state is a clean answer either way.
        let s = status(d.path());
        assert!(["noRepo", "noGit", "ready"].contains(&s.state));
    }

    #[test]
    fn stage_commit_and_diff_flow() {
        let d = repo();
        let root = repo_root(d.path()).unwrap();
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        let s = status(&root);
        assert_eq!(s.state, "ready");
        assert_eq!(s.branch.as_deref(), Some("main"));
        assert_eq!(s.entries[0].worktree, Some('?'));

        stage(&root, &["a.txt".into()]).unwrap();
        assert_eq!(status(&root).entries[0].index, Some('A'));
        unstage(&root, &["a.txt".into()]).unwrap(); // no HEAD yet
        assert_eq!(status(&root).entries[0].worktree, Some('?'));
        stage(&root, &[]).unwrap();
        assert!(commit(&root, "").is_err());
        commit(&root, "first").unwrap();
        assert!(status(&root).entries.is_empty());
        assert_eq!(show_head(&root, "a.txt"), "one\n");

        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        let e = &status(&root).entries[0];
        assert_eq!((e.index, e.worktree), (None, Some('M')));
        assert_eq!(show_head(&root, &e.abs), "one\n");
        stage(&root, std::slice::from_ref(&e.abs)).unwrap();
        assert_eq!(status(&root).entries[0].index, Some('M'));
        unstage(&root, &[]).unwrap();
        assert_eq!(status(&root).entries[0].index, None);
    }

    fn committed_repo() -> (tempfile::TempDir, PathBuf) {
        let d = repo();
        let root = repo_root(d.path()).unwrap();
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join("b.txt"), "bee\n").unwrap();
        stage(&root, &[]).unwrap();
        commit(&root, "init").unwrap();
        (d, root)
    }

    #[test]
    fn discard_tracked_untracked_and_keeps_staged() {
        let (_d, root) = committed_repo();
        std::fs::write(root.join("a.txt"), "changed\n").unwrap();
        std::fs::write(root.join("new.txt"), "n").unwrap();
        // b: staged edit, then a further unstaged edit; discard keeps the staged part.
        std::fs::write(root.join("b.txt"), "staged\n").unwrap();
        stage(&root, &["b.txt".into()]).unwrap();
        std::fs::write(root.join("b.txt"), "staged+more\n").unwrap();

        discard(&root, &["a.txt".into()]).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "one\n"
        );
        assert!(root.join("new.txt").exists());

        discard(&root, &[]).unwrap();
        assert!(!root.join("new.txt").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("b.txt")).unwrap(),
            "staged\n"
        );
        let s = status(&root);
        assert_eq!(s.entries.len(), 1);
        assert_eq!(
            (s.entries[0].index, s.entries[0].worktree),
            (Some('M'), None)
        );
    }

    #[test]
    fn stash_push_list_apply_pop_drop() {
        let (_d, root) = committed_repo();
        assert!(stash_list(&root).unwrap().is_empty());
        std::fs::write(root.join("a.txt"), "changed\n").unwrap();
        std::fs::write(root.join("new.txt"), "n").unwrap();
        stash_push(&root, "my work").unwrap();
        assert!(status(&root).entries.is_empty()); // untracked included
        let l = stash_list(&root).unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].index, 0);
        assert!(l[0].message.contains("my work"), "{}", l[0].message);

        stash_apply(&root, 0).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "changed\n"
        );
        assert!(root.join("new.txt").exists());
        assert_eq!(stash_list(&root).unwrap().len(), 1); // apply keeps it

        discard(&root, &[]).unwrap();
        stash_pop(&root, 0).unwrap();
        assert!(stash_list(&root).unwrap().is_empty());
        assert_eq!(status(&root).entries.len(), 2);

        stash_push(&root, "").unwrap();
        stash_drop(&root, 0).unwrap();
        assert!(stash_list(&root).unwrap().is_empty());
        assert!(stash_drop(&root, 0).is_err());
        assert!(stash_push(&root, "nothing").is_ok()); // "No local changes to save"
        assert!(stash_list(&root).unwrap().is_empty());
    }

    #[test]
    fn branches_and_switch() {
        let d = repo();
        let root = repo_root(d.path()).unwrap();
        std::fs::write(root.join("a.txt"), "x").unwrap();
        stage(&root, &[]).unwrap();
        commit(&root, "init").unwrap();
        git(&root, &["branch", "feature"]);
        let (names, cur) = branches(&root).unwrap();
        assert_eq!(names, vec!["feature", "main"]);
        assert_eq!(cur.as_deref(), Some("main"));
        switch_branch(&root, "feature").unwrap();
        assert_eq!(status(&root).branch.as_deref(), Some("feature"));
        assert!(switch_branch(&root, "--bad").is_err());
        assert!(switch_branch(&root, "nope").is_err());
        create_branch(&root, "fix/new-thing").unwrap();
        assert_eq!(status(&root).branch.as_deref(), Some("fix/new-thing"));
        assert!(branches(&root).unwrap().0.contains(&"fix/new-thing".to_string()));
        assert!(create_branch(&root, "fix/new-thing").is_err(), "already exists");
        assert!(create_branch(&root, "bad name..x").is_err());
        assert!(create_branch(&root, "-x").is_err());
    }

    #[test]
    fn push_and_pull_against_local_remote() {
        let remote = tempfile::tempdir().unwrap();
        git(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
        let d = repo();
        let root = repo_root(d.path()).unwrap();
        git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                &remote.path().display().to_string(),
            ],
        );
        std::fs::write(root.join("a.txt"), "x").unwrap();
        stage(&root, &[]).unwrap();
        commit(&root, "init").unwrap();
        push(&root).unwrap(); // sets upstream
        let s = status(&root);
        assert_eq!(
            (s.upstream.as_deref(), s.ahead, s.behind),
            (Some("origin/main"), 0, 0)
        );
        std::fs::write(root.join("b.txt"), "y").unwrap();
        stage(&root, &[]).unwrap();
        commit(&root, "second").unwrap();
        assert_eq!(status(&root).ahead, 1);
        push(&root).unwrap();
        pull(&root).unwrap();
        fetch(&root).unwrap();
        assert_eq!(status(&root).ahead, 0);
    }

    #[test]
    fn lists_and_maps_worktrees() {
        let d = repo();
        let root = repo_root(d.path()).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/App.sln"), "x").unwrap();
        stage(&root, &[]).unwrap();
        commit(&root, "init").unwrap();
        let wt_dir = tempfile::tempdir().unwrap();
        let wt = wt_dir.path().join("wt");
        git(&root, &["worktree", "add", "-q", "-b", "feat", &wt.display().to_string()]);
        let list = worktrees(&root).unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].current && list[0].branch.as_deref() == Some("main"));
        assert!(!list[1].current && list[1].branch.as_deref() == Some("feat"));
        // From the linked one, it is the current one.
        let wt_root = repo_root(&wt).unwrap();
        assert!(worktrees(&wt_root).unwrap()[1].current);
        // Same solution in the other checkout; folder fallback when absent.
        let target = PathBuf::from(&list[1].path);
        let mapped = map_to_worktree(&root, &target, &root.join("src").join("App.sln"));
        assert_eq!(path_key(&mapped), path_key(&target.join("src").join("App.sln")));
        let mapped = map_to_worktree(&root, &target, &root.join("nope"));
        assert_eq!(path_key(&mapped), path_key(&target));
    }

    #[test]
    fn parses_worktree_porcelain() {
        let out = "worktree /r/bare\nbare\n\nworktree /r/a\nHEAD 0123456789abcdef\nbranch refs/heads/x/y\n\nworktree /r/b\nHEAD fedcba9876543210\ndetached\nprunable gitdir file points to non-existent location\n";
        let l = parse_worktrees(out, Path::new(&native("/r/b")));
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].branch.as_deref(), l[0].head.as_str(), l[0].current), (Some("x/y"), "01234567", false));
        assert_eq!((l[1].branch.as_deref(), l[1].current, l[1].prunable), (None, true, true));
    }
}

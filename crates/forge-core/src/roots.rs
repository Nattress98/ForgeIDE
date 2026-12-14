//! Workspace roots (SLICE-14): the solutions and JS/TS package roots found in
//! an opened folder. Read-only, bounded by depth, entry count and wall-clock
//! time, never follows symlinks or junctions, and skips build output / noise.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Directories never descended into (dot-directories are skipped as well).
pub const NOISE_DIRS: &[&str] = &[
    "node_modules",
    "bin",
    "obj",
    "target",
    "dist",
    "build",
    "coverage",
];

pub const MAX_DEPTH: usize = 6;
pub const MAX_ENTRIES: usize = 200_000;
pub const TIME_CAP: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RootKind {
    /// A `.sln` / `.slnx` file.
    Dotnet,
    /// A directory with a `package.json` (package or workspace root).
    Node,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Root {
    pub kind: RootKind,
    /// `.sln`/`.slnx` path, or the package directory.
    pub path: PathBuf,
    pub name: String,
}

#[derive(Debug, Clone, Default)]
pub struct Detection {
    pub roots: Vec<Root>,
    /// A cap (time / entries) was hit; the list may be incomplete.
    pub truncated: bool,
    pub dirs_scanned: usize,
    pub entries_seen: usize,
}

/// Is this a reparse point (symlink or junction) on Windows, or a symlink elsewhere?
fn is_link(entry: &std::fs::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if let Ok(md) = entry.metadata() {
            return md.file_attributes() & 0x400 != 0; // FILE_ATTRIBUTE_REPARSE_POINT
        }
        true
    }
    #[cfg(not(windows))]
    {
        entry.file_type().map(|t| t.is_symlink()).unwrap_or(true)
    }
}

/// Minimal glob: `*` (any run, not crossing `/`) and `?`.
fn glob_match(pat: &[u8], s: &[u8]) -> bool {
    match (pat.first(), s.first()) {
        (None, None) => true,
        (Some(b'*'), _) => {
            glob_match(&pat[1..], s) || (!s.is_empty() && s[0] != b'/' && glob_match(pat, &s[1..]))
        }
        (Some(b'?'), Some(c)) if *c != b'/' => glob_match(&pat[1..], &s[1..]),
        (Some(p), Some(c)) if p.eq_ignore_ascii_case(c) => glob_match(&pat[1..], &s[1..]),
        _ => false,
    }
}

/// Rules from one `.gitignore` (cheap subset: no negation; patterns that can
/// only match files are harmless for directory tests).
#[derive(Default)]
struct Layer {
    base: PathBuf,
    /// Plain unanchored names (lower-cased): O(1) lookup.
    names: std::collections::HashSet<String>,
    /// Unanchored patterns with wildcards, matched against the name.
    globs: Vec<String>,
    /// Slash-anchored patterns, matched against the path relative to `base`.
    anchored: Vec<String>,
}

/// The `.gitignore` layers in effect (shared, cheap to clone per directory).
#[derive(Clone, Default)]
struct Ignores {
    layers: Vec<std::sync::Arc<Layer>>,
}

impl Ignores {
    fn with_file(&self, dir: &Path) -> Ignores {
        let Ok(text) = std::fs::read_to_string(dir.join(".gitignore")) else {
            return self.clone();
        };
        let mut layer = Layer {
            base: dir.to_path_buf(),
            ..Default::default()
        };
        for line in text.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') || l.starts_with('!') {
                continue;
            }
            let l = l.trim_end_matches('/');
            let anchored = l.contains('/');
            let l = l.trim_start_matches('/');
            if l.is_empty() {
                continue;
            }
            if anchored {
                layer.anchored.push(l.to_string());
            } else if l.contains(['*', '?']) {
                layer.globs.push(l.to_string());
            } else {
                layer.names.insert(l.to_ascii_lowercase());
            }
        }
        let mut next = self.clone();
        next.layers.push(std::sync::Arc::new(layer));
        next
    }

    fn ignored(&self, dir_path: &Path, name: &str) -> bool {
        if self.layers.is_empty() {
            return false;
        }
        let lower = name.to_ascii_lowercase();
        self.layers.iter().any(|l| {
            l.names.contains(&lower)
                || l.globs
                    .iter()
                    .any(|g| glob_match(g.as_bytes(), name.as_bytes()))
                || (!l.anchored.is_empty()
                    && dir_path.strip_prefix(&l.base).is_ok_and(|r| {
                        let rel = r.to_string_lossy().replace('\\', "/");
                        l.anchored
                            .iter()
                            .any(|g| glob_match(g.as_bytes(), rel.as_bytes()))
                    }))
        })
    }
}
fn skip_dir(name: &str) -> bool {
    name.starts_with('.') || NOISE_DIRS.iter().any(|n| name.eq_ignore_ascii_case(n))
}

fn package_name(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("package.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["name"].as_str().map(str::to_owned))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| {
            dir.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
}

/// Detect solutions and package roots under `folder`.
pub fn detect_roots(folder: &Path) -> Detection {
    detect_roots_with(folder, MAX_DEPTH, TIME_CAP)
}

pub fn detect_roots_with(folder: &Path, max_depth: usize, cap: Duration) -> Detection {
    let start = Instant::now();
    let mut out = Detection::default();
    // (dir, depth, inside a node package root, gitignore rules)
    let mut pending = std::collections::VecDeque::from([(
        folder.to_path_buf(),
        0usize,
        false,
        Ignores::default(),
        crate::checkout::root_inside_repo(folder),
    )]);
    let mut seen = 0usize;
    // Breadth-first so shallow roots are found before any cap trips.
    while let Some((dir, depth, in_node, parent_ignores, inside)) = pending.pop_front() {
        if start.elapsed() > cap || seen > MAX_ENTRIES {
            out.truncated = true;
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        out.dirs_scanned += 1;
        let mut has_pkg = false;
        let mut has_gitignore = false;
        let mut subdirs = Vec::new();
        for e in rd.flatten() {
            seen += 1;
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                if depth < max_depth && !skip_dir(&name) && !is_link(&e) {
                    subdirs.push((e.path(), name));
                }
            } else if ft.is_file() {
                let lower = name.to_ascii_lowercase();
                if lower.ends_with(".sln") || lower.ends_with(".slnx") {
                    let path = e.path();
                    let stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    out.roots.push(Root {
                        kind: RootKind::Dotnet,
                        path,
                        name: stem,
                    });
                } else if lower == "package.json" {
                    has_pkg = true;
                } else if lower == ".gitignore" {
                    has_gitignore = true;
                }
            }
        }
        // Only touch .gitignore if the listing showed one (no failed opens).
        let ignores = if has_gitignore {
            parent_ignores.with_file(&dir)
        } else {
            parent_ignores
        };
        let child_in_node = in_node || has_pkg;
        if has_pkg && !in_node {
            out.roots.push(Root {
                kind: RootKind::Node,
                name: package_name(&dir),
                path: dir.clone(),
            });
        }
        for (p, name) in subdirs {
            if ignores.ignored(&p, &name) {
                continue;
            }
            let Some(child_inside) = crate::checkout::descend(&p, inside) else {
                continue;
            };
            pending.push_back((p, depth + 1, child_in_node, ignores.clone(), child_inside));
        }
    }
    out.entries_seen = seen;
    out.roots.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(root: &Path, rel: &str, content: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    fn rels(root: &Path, d: &Detection) -> Vec<(RootKind, String)> {
        d.roots
            .iter()
            .map(|r| {
                (
                    r.kind,
                    r.path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                )
            })
            .collect()
    }

    #[test]
    /// Regression: a folder that is itself a git repo, holding the real repos
    /// side by side (like `RED/` with `RED API/`, `Spyda/`, `red-workspace/`),
    /// must still list their solutions and Node roots in the Projects view.
    /// Only linked worktrees (`.git` file -> `.../worktrees/...`) are skipped.
    #[test]
    fn repo_folder_with_nested_repos_lists_their_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        fs::create_dir_all(r.join(".git")).unwrap();
        touch(r, "RED API/.git/HEAD", "ref: refs/heads/main");
        touch(r, "RED API/RedApi.sln", "");
        touch(r, "Spyda/.git/HEAD", "ref: refs/heads/main");
        touch(r, "Spyda/Spyda.sln", "");
        touch(r, "red-workspace/.git/HEAD", "ref: refs/heads/main");
        touch(r, "red-workspace/package.json", r#"{"name":"red-ws","workspaces":["apps/*"]}"#);
        touch(r, "Tools/Agent/worktrees/abc/.git", "gitdir: C:/x/.git/worktrees/abc");
        touch(r, "Tools/Agent/worktrees/abc/RedApi.sln", "");
        let d = detect_roots(r);
        assert_eq!(
            rels(r, &d),
            vec![
                (RootKind::Dotnet, "RED API/RedApi.sln".into()),
                (RootKind::Dotnet, "Spyda/Spyda.sln".into()),
                (RootKind::Node, "red-workspace".into()),
            ]
        );
        // Workspace load (discovery) sees the same solutions.
        let found: Vec<String> = crate::discovery::discover(r)
            .into_iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(found.contains(&"RedApi.sln".to_string()) && found.contains(&"Spyda.sln".to_string()), "{found:?}");
        assert_eq!(found.iter().filter(|n| *n == "RedApi.sln").count(), 1, "worktree copy must be skipped");
    }

    #[test]
    fn detects_solutions_and_node_roots_ignoring_noise() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(r, "Api/Api.sln", "");
        touch(r, "Api/Api.slnf", "");
        touch(r, "Legacy/Web/Web.sln", "");
        touch(
            r,
            "ws/package.json",
            r#"{"name":"red-ws","workspaces":["apps/*"]}"#,
        );
        touch(r, "ws/apps/web/package.json", r#"{"name":"web"}"#);
        touch(r, "ws/packages/ui/package.json", r#"{"name":"ui"}"#);
        touch(r, "ws/node_modules/dep/package.json", r#"{"name":"dep"}"#);
        touch(r, "ws/node_modules/dep/x.sln", "");
        touch(r, ".wt/branch/Other.sln", "");
        touch(r, ".wt/branch/package.json", "{}");
        touch(r, "bin/Out.sln", "");
        touch(r, "dist/package.json", "{}");
        touch(r, "loose/package.json", "{ not json");
        touch(r, "a.log", "");
        let d = detect_roots(r);
        assert!(!d.truncated);
        assert_eq!(
            rels(r, &d),
            vec![
                (RootKind::Dotnet, "Api/Api.sln".into()),
                (RootKind::Dotnet, "Legacy/Web/Web.sln".into()),
                (RootKind::Node, "loose".into()),
                (RootKind::Node, "ws".into()),
            ]
        );
        let ws = d.roots.iter().find(|x| x.path.ends_with("ws")).unwrap();
        assert_eq!(ws.name, "red-ws");
        assert_eq!(d.roots[0].name, "Api");
        let loose = d.roots.iter().find(|x| x.path.ends_with("loose")).unwrap();
        assert_eq!(loose.name, "loose", "falls back to the directory name");
    }

    #[test]
    fn honours_gitignore_and_depth_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(r, ".gitignore", "generated/\n/out*\n# c\n");
        touch(r, "generated/G.sln", "");
        touch(r, "outputs/O.sln", "");
        touch(r, "keep/K.sln", "");
        touch(r, "a/b/c/d/e/f/g/Deep.sln", "");
        let d = detect_roots(r);
        assert_eq!(rels(r, &d), vec![(RootKind::Dotnet, "keep/K.sln".into())]);
        let shallow = detect_roots_with(r, 1, TIME_CAP);
        assert_eq!(shallow.roots.len(), 1);
    }

    #[test]
    fn time_cap_truncates() {
        let tmp = tempfile::tempdir().unwrap();
        touch(tmp.path(), "x/X.sln", "");
        let d = detect_roots_with(tmp.path(), 6, Duration::ZERO);
        assert!(d.truncated);
    }

    #[test]
    fn missing_folder_is_empty() {
        assert!(
            detect_roots(Path::new("definitely/not/here"))
                .roots
                .is_empty()
        );
    }

    /// Read-only smoke test against the real RED folder.
    #[test]
    #[ignore]
    fn red_folder_smoke() {
        let red = Path::new(r"C:\Users\AndrewNattress\Documents\RED");
        let t = Instant::now();
        let d = detect_roots(red);
        eprintln!(
            "RED roots ({} ms, truncated={}):",
            t.elapsed().as_millis(),
            d.truncated
        );
        for r in &d.roots {
            eprintln!("  {:?} {} [{}]", r.kind, r.path.display(), r.name);
        }
        for e in std::fs::read_dir(red).unwrap().flatten() {
            if e.path().is_dir() && !skip_dir(&e.file_name().to_string_lossy()) {
                let t = Instant::now();
                let d = detect_roots(&e.path());
                eprintln!(
                    "  [{} ms, {} roots, {} dirs, {} entries, truncated={}] {}",
                    t.elapsed().as_millis(),
                    d.roots.len(),
                    d.dirs_scanned,
                    d.entries_seen,
                    d.truncated,
                    e.path().display()
                );
            }
        }
        assert!(!d.roots.is_empty());
    }
}

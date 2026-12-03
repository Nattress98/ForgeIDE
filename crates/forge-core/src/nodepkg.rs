//! Node package discovery: `package.json` scripts for the open folder and,
//! for monorepos, its workspace packages (npm/yarn `workspaces` globs and
//! `pnpm-workspace.yaml`), plus package-manager detection from lockfiles.
//!
//! Read-only: this never runs `npm`, never touches `node_modules`.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// Directories never searched.
const SKIP_DIRS: [&str; 9] = [
    "node_modules",
    ".git",
    "dist",
    "build",
    "bin",
    "obj",
    "target",
    ".next",
    ".turbo",
];

/// Scripts shown first, in this order.
const PRIORITY: [&str; 8] = [
    "dev", "start", "serve", "build", "test", "lint", "preview", "watch",
];

/// A JavaScript package manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    /// npm.
    Npm,
    /// pnpm.
    Pnpm,
    /// Yarn.
    Yarn,
    /// Bun.
    Bun,
}

impl PackageManager {
    /// Executable name.
    pub fn name(self) -> &'static str {
        match self {
            PackageManager::Npm => "npm",
            PackageManager::Pnpm => "pnpm",
            PackageManager::Yarn => "yarn",
            PackageManager::Bun => "bun",
        }
    }

    /// Arguments that run `script` (`npm run dev`, `yarn run dev`, ...).
    pub fn run_args(self, script: &str) -> Vec<String> {
        vec!["run".to_owned(), script.to_owned()]
    }

    fn from_name(s: &str) -> Option<PackageManager> {
        match s {
            "npm" => Some(PackageManager::Npm),
            "pnpm" => Some(PackageManager::Pnpm),
            "yarn" => Some(PackageManager::Yarn),
            "bun" => Some(PackageManager::Bun),
            _ => None,
        }
    }
}

/// One `package.json` script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    /// Script name.
    pub name: String,
    /// The command line it runs.
    pub command: String,
}

/// A package with a `package.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// Directory holding `package.json`.
    pub dir: PathBuf,
    /// `name` field (directory name if absent).
    pub name: String,
    /// Package manager to run scripts with.
    pub manager: PackageManager,
    /// Scripts, `dev`/`start`/`build`/... first.
    pub scripts: Vec<Script>,
    /// Whether this is the open folder's own package (the monorepo root).
    pub is_root: bool,
    /// Whether it declares workspaces.
    pub is_workspace_root: bool,
    /// Notable dependencies (`next`, `vite`, `express`, `react`, `jest`, ...).
    pub hints: Vec<String>,
}

const HINTS: [&str; 12] = [
    "next",
    "vite",
    "react-scripts",
    "react",
    "express",
    "typescript",
    "jest",
    "vitest",
    "ts-node",
    "tsx",
    "turbo",
    "nodemon",
];

/// Whether `name` can be placed in a shell command line unquoted.
pub fn is_safe_script_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '.' | '-' | '@' | '/'))
}

fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// Detect the package manager for a package directory: the nearest lockfile
/// in the directory or an ancestor (workspace packages share the root's
/// lockfile), else the `packageManager` field, else npm.
pub fn detect_manager(dir: &Path) -> PackageManager {
    for d in dir.ancestors() {
        let has = |f: &str| d.join(f).is_file();
        if has("pnpm-lock.yaml") {
            return PackageManager::Pnpm;
        }
        if has("yarn.lock") {
            return PackageManager::Yarn;
        }
        if has("bun.lockb") || has("bun.lock") {
            return PackageManager::Bun;
        }
        if has("package-lock.json") || has("npm-shrinkwrap.json") {
            return PackageManager::Npm;
        }
    }
    for d in dir.ancestors() {
        if let Some(v) = read_json(&d.join("package.json"))
            && let Some(pm) = v["packageManager"].as_str()
            && let Some(m) = PackageManager::from_name(pm.split('@').next().unwrap_or(""))
        {
            return m;
        }
    }
    PackageManager::Npm
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    fn go(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') => (0..=t.len()).any(|i| go(&p[1..], &t[i..])),
            Some('?') => !t.is_empty() && go(&p[1..], &t[1..]),
            Some(c) => t.first() == Some(c) && go(&p[1..], &t[1..]),
        }
    }
    go(&p, &t)
}

fn child_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut v: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()))
        .map(|e| e.path())
        .collect();
    v.sort();
    v
}

/// Expand a workspace glob (`apps/*`, `packages/**`, `tools/cli`) to
/// directories under `root`.
fn expand_glob(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
    let segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let mut cur = vec![root.to_path_buf()];
    for (i, seg) in segs.iter().enumerate() {
        let mut next = Vec::new();
        for d in &cur {
            if *seg == "**" {
                // Zero or more levels.
                let mut stack = vec![d.clone()];
                while let Some(x) = stack.pop() {
                    next.push(x.clone());
                    stack.extend(child_dirs(&x));
                }
            } else if seg.contains(['*', '?']) {
                for c in child_dirs(d) {
                    let name = c.file_name().map(|n| n.to_string_lossy().into_owned());
                    if name.is_some_and(|n| glob_match(seg, &n)) {
                        next.push(c);
                    }
                }
            } else {
                let c = d.join(seg);
                if c.is_dir() {
                    next.push(c);
                }
            }
        }
        cur = next;
        if cur.is_empty() && i + 1 < segs.len() {
            break;
        }
    }
    cur
}

/// `packages:` entries of a `pnpm-workspace.yaml` (a tiny parser: the
/// `packages:` block of `- 'glob'` lines).
pub fn parse_pnpm_workspace(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_packages = false;
    for line in text.lines() {
        let t = line.trim_end();
        if t.trim_start().starts_with('#') || t.trim().is_empty() {
            continue;
        }
        if !line.starts_with([' ', '\t', '-']) {
            in_packages = t.trim_start().starts_with("packages:");
            continue;
        }
        if in_packages && let Some(rest) = t.trim_start().strip_prefix('-') {
            let g = rest.trim().trim_matches(['\'', '"']).to_owned();
            if !g.is_empty() {
                out.push(g);
            }
        }
    }
    out
}

/// Workspace globs declared by the package in `dir`.
fn workspace_globs(dir: &Path, pkg: &Value) -> Vec<String> {
    let mut globs: Vec<String> = Vec::new();
    let ws = &pkg["workspaces"];
    let arr = ws.as_array().or_else(|| ws["packages"].as_array());
    if let Some(a) = arr {
        globs.extend(a.iter().filter_map(|v| v.as_str().map(str::to_owned)));
    }
    if let Ok(t) = std::fs::read_to_string(dir.join("pnpm-workspace.yaml")) {
        globs.extend(parse_pnpm_workspace(&t));
    }
    globs
}

fn load(dir: &Path, pkg: &Value, is_root: bool, is_workspace_root: bool) -> Package {
    let mut scripts: Vec<Script> = pkg["scripts"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| {
                    v.as_str().map(|c| Script {
                        name: k.clone(),
                        command: c.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let rank = |n: &str| {
        PRIORITY
            .iter()
            .position(|p| *p == n)
            .unwrap_or(PRIORITY.len())
    };
    scripts.sort_by(|a, b| rank(&a.name).cmp(&rank(&b.name)).then(a.name.cmp(&b.name)));
    let has_dep = |n: &str| {
        ["dependencies", "devDependencies"]
            .iter()
            .any(|k| pkg[k].get(n).is_some())
    };
    Package {
        dir: dir.to_path_buf(),
        name: pkg["name"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default(),
        manager: detect_manager(dir),
        scripts,
        is_root,
        is_workspace_root,
        hints: HINTS
            .iter()
            .filter(|h| has_dep(h))
            .map(|h| (*h).to_owned())
            .collect(),
    }
}

/// Discover packages under `root`: the root's own `package.json` and every
/// workspace package it declares; when the root has no `package.json`, the
/// packages found up to three levels below it. Packages without scripts are
/// still returned (the UI hides them).
pub fn discover(root: &Path) -> Vec<Package> {
    let mut out: Vec<Package> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut add = |out: &mut Vec<Package>, dir: &Path, root_flag: bool| -> Option<Value> {
        let key = crate::fssync::normalize_path(dir);
        if seen.contains(&key) {
            return None;
        }
        let pkg = read_json(&dir.join("package.json"))?;
        seen.push(key);
        let globs = workspace_globs(dir, &pkg);
        out.push(load(dir, &pkg, root_flag, !globs.is_empty()));
        Some(pkg)
    };
    if let Some(pkg) = add(&mut out, root, true) {
        let globs = workspace_globs(root, &pkg);
        let (neg, pos): (Vec<_>, Vec<_>) = globs.iter().partition(|g| g.starts_with('!'));
        let excluded: Vec<PathBuf> = neg
            .iter()
            .flat_map(|g| expand_glob(root, &g[1..]))
            .map(|p| crate::fssync::normalize_path(&p))
            .collect();
        let mut dirs: Vec<PathBuf> = pos.iter().flat_map(|g| expand_glob(root, g)).collect();
        dirs.sort();
        for d in dirs {
            if excluded.contains(&crate::fssync::normalize_path(&d)) {
                continue;
            }
            add(&mut out, &d, false);
        }
    } else {
        let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
        while let Some((d, depth)) = stack.pop() {
            if depth > 0 && d.join("package.json").is_file() {
                add(&mut out, &d, false);
                continue;
            }
            if depth < 3 {
                for c in child_dirs(&d).into_iter().rev() {
                    stack.push((c, depth + 1));
                }
            }
        }
        out.sort_by(|a, b| a.dir.cmp(&b.dir));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn glob_matching() {
        assert!(glob_match("*", "web"));
        assert!(glob_match("app-*", "app-one"));
        assert!(!glob_match("app-*", "lib-one"));
        assert!(glob_match("a?c", "abc"));
    }

    #[test]
    fn pnpm_workspace_yaml() {
        let y = "# c\npackages:\n  - 'apps/*'\n  - \"libs/**\"\n  - '!libs/old'\ncatalog:\n  - x\n";
        assert_eq!(
            parse_pnpm_workspace(y),
            ["apps/*", "libs/**", "!libs/old"].map(String::from)
        );
    }

    #[test]
    fn monorepo_workspaces_and_lockfile() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        write(
            &r.join("package.json"),
            "\u{feff}{\"name\":\"mono\",\"workspaces\":[\"apps/*\",\"packages/*\",\"!packages/skip\"],\
             \"scripts\":{\"lint\":\"turbo lint\",\"pgv\":\"x\",\"dev\":\"turbo dev\",\"build\":\"turbo build\"},\
             \"devDependencies\":{\"turbo\":\"2\"}}",
        );
        write(&r.join("package-lock.json"), "{}");
        write(
            &r.join("apps/web/package.json"),
            "{\"name\":\"@m/web\",\"scripts\":{\"dev\":\"next dev\"},\"dependencies\":{\"next\":\"15\",\"react\":\"19\"}}",
        );
        write(
            &r.join("apps/api/package.json"),
            "{\"name\":\"@m/api\",\"scripts\":{\"start\":\"node server.js\"}}",
        );
        write(&r.join("packages/ui/package.json"), "{\"name\":\"@m/ui\"}");
        write(&r.join("packages/skip/package.json"), "{\"name\":\"skip\"}");
        write(
            &r.join("apps/web/node_modules/dep/package.json"),
            "{\"name\":\"dep\"}",
        );
        let pk = discover(r);
        let names: Vec<_> = pk.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["mono", "@m/api", "@m/web", "@m/ui"]);
        assert!(pk[0].is_root && pk[0].is_workspace_root && !pk[1].is_root);
        // Priority order: dev, build, lint, then the rest.
        let s: Vec<_> = pk[0].scripts.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(s, ["dev", "build", "lint", "pgv"]);
        assert_eq!(pk[0].scripts[0].command, "turbo dev");
        // Workspace packages use the root lockfile.
        assert!(pk.iter().all(|p| p.manager == PackageManager::Npm));
        assert_eq!(pk[2].hints, ["next", "react"]);
        assert_eq!(pk[0].hints, ["turbo"]);
    }

    #[test]
    fn pnpm_and_yarn_detection() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        write(&r.join("pnpm-workspace.yaml"), "packages:\n  - 'pkgs/*'\n");
        write(&r.join("package.json"), "{\"scripts\":{\"build\":\"x\"}}");
        write(&r.join("pnpm-lock.yaml"), "");
        write(&r.join("pkgs/a/package.json"), "{\"name\":\"a\"}");
        let pk = discover(r);
        assert_eq!(pk.len(), 2);
        assert!(pk.iter().all(|p| p.manager == PackageManager::Pnpm));

        let y = tempfile::tempdir().unwrap();
        write(&y.path().join("package.json"), "{}");
        write(&y.path().join("yarn.lock"), "");
        assert_eq!(detect_manager(y.path()), PackageManager::Yarn);

        let f = tempfile::tempdir().unwrap();
        write(
            &f.path().join("package.json"),
            "{\"packageManager\":\"pnpm@9.1.0\"}",
        );
        assert_eq!(detect_manager(f.path()), PackageManager::Pnpm);
        let n = tempfile::tempdir().unwrap();
        assert_eq!(detect_manager(n.path()), PackageManager::Npm);
    }

    #[test]
    fn yarn_workspaces_object_form() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        write(
            &r.join("package.json"),
            "{\"workspaces\":{\"packages\":[\"libs/**\"]}}",
        );
        write(&r.join("libs/x/y/package.json"), "{\"name\":\"y\"}");
        write(&r.join("libs/x/package.json"), "{\"name\":\"x\"}");
        let names: Vec<_> = discover(r).into_iter().map(|p| p.name).collect();
        assert!(names.contains(&"x".to_owned()) && names.contains(&"y".to_owned()));
    }

    #[test]
    fn no_root_package_finds_nested() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        write(
            &r.join("web/package.json"),
            "{\"name\":\"web\",\"scripts\":{\"dev\":\"vite\"}}",
        );
        write(&r.join("node_modules/q/package.json"), "{}");
        let pk = discover(r);
        assert_eq!(pk.len(), 1);
        assert_eq!(pk[0].name, "web");
        assert!(!pk[0].is_root);
    }

    #[test]
    fn script_name_safety() {
        assert!(is_safe_script_name("dev"));
        assert!(is_safe_script_name("build:prod"));
        assert!(!is_safe_script_name("a b"));
        assert!(!is_safe_script_name("x&calc"));
        assert!(!is_safe_script_name("--flag"));
        assert!(!is_safe_script_name(""));
    }
}

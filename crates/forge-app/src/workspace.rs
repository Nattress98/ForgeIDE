//! Workspace commands: open a solution or folder, Solution Explorer data.
//!
//! Read-only with respect to user files. Projects are listed from the
//! solution (or discovered in a folder); their contents are listed lazily
//! from disk (`list_dir`), which matches SDK-style implicit globbing.

use std::path::{Path, PathBuf};

use forge_core::discovery::{CandidateKind, discover};
use forge_core::forgeignore::{self, ForgeIgnore};
use forge_core::fssync::normalize_path;
use forge_core::project::{Os, Tier, read_project_static, support_tier};
use forge_core::roots::{RootKind, detect_roots};
use forge_core::solution::{Solution, SolutionNode};
use forge_core::toolchain::{self, DotnetStatus, Toolchain};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::docs::{self, DocState};

static TOOLCHAIN: std::sync::OnceLock<Toolchain> = std::sync::OnceLock::new();

/// Detected toolchain, cached for the app's lifetime (detection spawns
/// `dotnet` and `vswhere`, which takes seconds on a cold machine).
pub fn toolchain() -> &'static Toolchain {
    TOOLCHAIN.get_or_init(toolchain::detect)
}

/// Start toolchain detection in the background at app start.
pub fn prewarm_toolchain() {
    std::thread::spawn(|| {
        toolchain();
    });
}

/// Directory names never shown in the Solution Explorer.
pub const HIDDEN_DIRS: &[&str] = &[".git", "bin", "obj", "node_modules", "target", ".vs"];

/// A node of the Solution Explorer tree.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    /// `dir` (folder workspace root) | `solution` | `folder` (solution folder) | `project`.
    kind: &'static str,
    name: String,
    /// Project file path for projects; solution path for the root.
    path: Option<String>,
    /// For projects: the directory whose files are listed lazily.
    dir: Option<String>,
    children: Vec<TreeNode>,
    /// For projects: what works on this OS (ARCHITECTURE §4).
    support: Option<Support>,
    /// Project file listed in the solution but missing on disk.
    missing: bool,
}

#[derive(Serialize, Clone)]
pub struct Support {
    load: TierDto,
    build: TierDto,
    run: TierDto,
    debug: TierDto,
}

#[derive(Serialize, Clone)]
pub struct TierDto {
    /// `supported` | `degraded` | `unsupported`.
    level: &'static str,
    reason: Option<String>,
}

impl From<&Tier> for TierDto {
    fn from(t: &Tier) -> Self {
        match t {
            Tier::Supported => TierDto {
                level: "supported",
                reason: None,
            },
            Tier::Degraded(r) => TierDto {
                level: "degraded",
                reason: Some(r.clone()),
            },
            Tier::Unsupported(r) => TierDto {
                level: "unsupported",
                reason: Some(r.clone()),
            },
        }
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDto {
    /// Workspace root directory (watched for changes).
    root: String,
    /// Solution file, if one was opened or found.
    solution: Option<String>,
    tree: TreeNode,
    /// Default startup project.
    startup: Option<String>,
    /// Human-readable toolchain summary, e.g. ".NET SDK 10.0.404".
    toolchain: String,
    /// SLICE-14: detected solutions and JS/TS package roots (folder workspaces;
    /// a single opened solution yields just that solution).
    roots: Vec<RootDto>,
    /// Detection hit its time/entry cap, so `roots` may be incomplete.
    roots_truncated: bool,
}

/// `kind` is `"dotnet"` (path = .sln/.slnx) or `"node"` (path = package dir).
/// Shared shape for the TypeScript server and npm runner features.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RootDto {
    kind: &'static str,
    path: String,
    name: String,
    /// For `dotnet` roots: project files listed by the solution (existing or not).
    projects: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirEntry {
    name: String,
    path: String,
    is_dir: bool,
}

fn project_node(name: String, path: &Path, tc: &Toolchain) -> TreeNode {
    let missing = !path.is_file();
    let support = if missing {
        None
    } else {
        read_project_static(path).ok().map(|info| {
            let a = support_tier(&info, Os::current(), tc);
            Support {
                load: (&a.load).into(),
                build: (&a.build).into(),
                run: (&a.run).into(),
                debug: (&a.debug).into(),
            }
        })
    };
    TreeNode {
        kind: "project",
        name,
        path: Some(path.display().to_string()),
        dir: path.parent().map(|d| d.display().to_string()),
        children: vec![],
        support,
        missing,
    }
}

fn solution_nodes(nodes: &[SolutionNode], tc: &Toolchain) -> Vec<TreeNode> {
    nodes
        .iter()
        .map(|n| match n {
            SolutionNode::Folder { name, children } => TreeNode {
                kind: "folder",
                name: name.clone(),
                path: None,
                dir: None,
                children: solution_nodes(children, tc),
                support: None,
                missing: false,
            },
            SolutionNode::Project(p) => project_node(p.name.clone(), &p.path, tc),
        })
        .collect()
}

/// Existing C#/VB project files in the tree (for `project/open` without a solution).
fn collect_projects(n: &TreeNode, out: &mut Vec<PathBuf>) {
    if n.kind == "project"
        && !n.missing
        && let Some(p) = &n.path
    {
        let p = PathBuf::from(p);
        if p.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("csproj") || e.eq_ignore_ascii_case("vbproj"))
        {
            out.push(p);
        }
    }
    for c in &n.children {
        collect_projects(c, out);
    }
}

fn file_stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn is_solution(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sln") || e.eq_ignore_ascii_case("slnx"))
}

/// The solution/project view of one `.sln`/`.slnx`.
fn solution_tree(sln_path: &Path, tc: &Toolchain) -> Result<TreeNode, String> {
    let sln = Solution::load(sln_path).map_err(|e| e.to_string())?;
    Ok(TreeNode {
        kind: "solution",
        name: file_stem(sln_path),
        path: Some(sln_path.display().to_string()),
        dir: sln_path.parent().map(|d| d.display().to_string()),
        children: solution_nodes(&sln.root, tc),
        support: None,
        missing: false,
    })
}

static IGNORE_ROOT: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

fn set_ignore_root(root: &Path) {
    if let Ok(mut g) = IGNORE_ROOT.lock() {
        *g = Some(root.to_path_buf());
    }
}

/// `.forgeignore` of the open workspace root (Projects view only).
fn current_ignore() -> Option<(PathBuf, ForgeIgnore)> {
    let root = IGNORE_ROOT.lock().ok()?.clone()?;
    let ig = ForgeIgnore::load(&root);
    (!ig.is_empty()).then_some((root, ig))
}

/// Remove ignored projects (and solution folders emptied by that) from a
/// Projects-view tree. Never used for the file explorer / Show All Files.
fn prune_ignored(n: &mut TreeNode, root: &Path, ig: &ForgeIgnore) {
    n.children.retain(|c| {
        c.kind != "project"
            || !c
                .path
                .as_ref()
                .is_some_and(|p| ig.is_path_ignored(root, Path::new(p), false))
    });
    for c in &mut n.children {
        let before = c.children.len();
        prune_ignored(c, root, ig);
        if c.kind == "folder" && before > 0 && c.children.is_empty() {
            c.name.clear(); // marker, removed below
        }
    }
    n.children
        .retain(|c| !(c.kind == "folder" && c.name.is_empty()));
}

/// First existing project in the tree (the default startup project).
fn first_project(n: &TreeNode) -> Option<String> {
    if n.kind == "project" && !n.missing && n.path.is_some() {
        return n.path.clone();
    }
    n.children.iter().find_map(first_project)
}

struct Loaded {
    root: PathBuf,
    solution: Option<PathBuf>,
    tree: TreeNode,
    startup: Option<String>,
    projects: Vec<PathBuf>,
    /// Every solution Roslyn should know about (see `lsp::Target`).
    solutions: Vec<PathBuf>,
    roots: Vec<RootDto>,
    roots_truncated: bool,
}

/// All project files named by a solution tree (any language, existing or not).
fn all_projects(n: &TreeNode, out: &mut Vec<String>) {
    if n.kind == "project"
        && let Some(p) = &n.path
    {
        out.push(p.clone());
    }
    for c in &n.children {
        all_projects(c, out);
    }
}

fn dotnet_root(path: &Path, tc: &Toolchain) -> (RootDto, Vec<PathBuf>) {
    let mut projects = Vec::new();
    let mut loadable = Vec::new();
    if let Ok(t) = solution_tree(path, tc) {
        all_projects(&t, &mut projects);
        collect_projects(&t, &mut loadable);
    }
    (
        RootDto {
            kind: "dotnet",
            path: path.display().to_string(),
            name: file_stem(path),
            projects,
        },
        loadable,
    )
}

/// A folder is shown as its real file tree (`dir` root); solutions inside it
/// expand in place (`open_solution_tree`). The topmost solution (else the
/// discovered projects) is what Build and IntelliSense use.
fn load(path: &Path, tc: &Toolchain) -> Result<Loaded, String> {
    if path.is_dir() {
        set_ignore_root(path);
        let ignore = ForgeIgnore::load(path);
        let det = detect_roots(path);
        let mut roots = Vec::new();
        let mut solutions = Vec::new();
        let mut loadable: Vec<PathBuf> = Vec::new();
        for r in &det.roots {
            // `.forgeignore` hides a root from the Projects list only; it stays
            // loadable (LSP, build) and visible under Show All Files.
            let hidden = ignore.is_path_ignored(path, &r.path, r.kind == RootKind::Node);
            if hidden {
                if r.kind == RootKind::Dotnet {
                    let (_, projs) = dotnet_root(&r.path, tc);
                    for p in projs {
                        if !loadable.contains(&p) {
                            loadable.push(p);
                        }
                    }
                    solutions.push(r.path.clone());
                }
                continue;
            }
            match r.kind {
                RootKind::Dotnet => {
                    let (dto, projs) = dotnet_root(&r.path, tc);
                    for p in projs {
                        if !loadable.contains(&p) {
                            loadable.push(p);
                        }
                    }
                    solutions.push(r.path.clone());
                    roots.push(dto);
                }
                RootKind::Node => roots.push(RootDto {
                    kind: "node",
                    path: r.path.display().to_string(),
                    name: r.name.clone(),
                    projects: vec![],
                }),
            }
        }
        // Default (active) solution: the topmost one.
        let solution = solutions
            .iter()
            .min_by_key(|p| p.components().count())
            .cloned();
        // No solution at all: fall back to loose project files.
        let projects: Vec<PathBuf> = if solutions.is_empty() {
            discover(path)
                .into_iter()
                .filter(|c| c.kind == CandidateKind::Project)
                .map(|c| c.path)
                .collect()
        } else {
            loadable
        };
        let startup = match &solution {
            Some(s) => solution_tree(s, tc).ok().and_then(|t| first_project(&t)),
            None => projects.first().map(|p| p.display().to_string()),
        };
        let tree = TreeNode {
            kind: "dir",
            name: path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path: None,
            dir: Some(path.display().to_string()),
            children: vec![],
            support: None,
            missing: false,
        };
        return Ok(Loaded {
            root: path.to_path_buf(),
            solution,
            tree,
            startup,
            projects,
            solutions,
            roots,
            roots_truncated: det.truncated,
        });
    }
    if !is_solution(path) {
        return Err(format!(
            "{} is not a folder or .sln/.slnx file",
            path.display()
        ));
    }
    let mut tree = solution_tree(path, tc)?;
    let mut projects = Vec::new();
    collect_projects(&tree, &mut projects);
    let startup = first_project(&tree);
    let (root_dto, _) = dotnet_root(path, tc);
    let root = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    set_ignore_root(&root);
    prune_ignored(&mut tree, &root, &ForgeIgnore::load(&root));
    Ok(Loaded {
        root,
        solution: Some(path.to_path_buf()),
        startup,
        tree,
        projects,
        solutions: vec![path.to_path_buf()],
        roots: vec![root_dto],
        roots_truncated: false,
    })
}

/// Solution view of a `.sln`/`.slnx` found while browsing a folder.
#[tauri::command]
pub async fn open_solution_tree(path: String) -> Result<TreeNode, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut t = solution_tree(Path::new(&path), toolchain())?;
        if let Some((root, ig)) = current_ignore() {
            prune_ignored(&mut t, &root, &ig);
        }
        Ok(t)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Re-read the Projects view (roots and tree) without restarting anything;
/// used when `.forgeignore` changes.
#[tauri::command]
pub async fn refresh_workspace_view(path: String) -> Result<WorkspaceDto, String> {
    let p = normalize_path(Path::new(&path));
    let l = tauri::async_runtime::spawn_blocking(move || load(&p, toolchain()))
        .await
        .map_err(|e| e.to_string())??;
    Ok(dto_of(&l, toolchain()))
}

/// Append `path` to the workspace's `.forgeignore` ("Hide from Projects view").
#[tauri::command]
pub fn forgeignore_add(root: String, path: String, is_dir: bool) -> Result<(), String> {
    let root = PathBuf::from(root);
    let rel = Path::new(&path)
        .strip_prefix(&root)
        .map_err(|_| "path is outside the workspace root".to_string())?
        .to_string_lossy()
        .into_owned();
    forgeignore::append_pattern(&root, &rel, is_dir).map_err(|e| e.to_string())
}

fn describe(tc: &Toolchain) -> String {
    let sdk = match &tc.dotnet {
        DotnetStatus::Installed { sdks, .. } => match sdks.last() {
            Some(s) => format!(".NET SDK {}", s.version),
            None => ".NET runtime only (no SDK)".into(),
        },
        DotnetStatus::NotInstalled => ".NET SDK not found".into(),
    };
    match &tc.vs_msbuild {
        Some(_) => format!("{sdk} · VS MSBuild available (fallback)"),
        None => sdk,
    }
}

static HAD_WORKSPACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Shut down everything that belongs to the previous workspace: Claude,
/// builds/runs, the debugger, Roslyn, and MSBuild/compiler servers. Graceful
/// first (LSP shutdown/exit, Ctrl+C to Claude), killing after a short timeout.
/// Output from processes being torn down is dropped, not surfaced.
fn teardown_previous(app: &AppHandle) {
    teardown(app, true);
}

/// App exit: stop everything the workspace started so nothing keeps running
/// (and keeps build outputs locked) after the window is gone. The build-server
/// shutdown is fired without waiting so exit stays quick.
pub fn teardown_on_exit(app: &AppHandle) {
    teardown(app, false);
}

/// Bumped per workspace open/teardown; a HEAD watcher exits once it is stale.
static HEAD_WATCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `HEAD` files of every git repo the workspace touches: the repo enclosing
/// `root` (if any) plus repos nested below it. Worktrees/submodules (`.git`
/// file with `gitdir:`) are followed.
fn git_head_files(root: &Path) -> Vec<PathBuf> {
    fn head_of(repo: &Path) -> Option<PathBuf> {
        let dot = repo.join(".git");
        if dot.is_dir() {
            return Some(dot.join("HEAD")).filter(|h| h.is_file());
        }
        let text = std::fs::read_to_string(&dot).ok()?;
        let dir = text.trim().strip_prefix("gitdir:")?.trim();
        let dir = repo.join(dir); // absolute stays absolute
        Some(dir.join("HEAD")).filter(|h| h.is_file())
    }
    let mut repos: Vec<PathBuf> = root
        .ancestors()
        .skip(1)
        .find(|a| a.join(".git").exists())
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    repos.extend(forge_core::git::scan_repos(root));
    let mut heads: Vec<PathBuf> = repos.iter().filter_map(|r| head_of(r)).collect();
    heads.sort();
    heads.dedup();
    heads
}

/// Watch git `HEAD` for branch switches (from Forge, a terminal, or another
/// IDE). A checkout can add/remove many files and projects at once; Windows
/// file-watch buffers overflow on large switches and per-file events don't
/// add projects to Roslyn's workspace, so new classes went unresolved. On a
/// switch, re-discover the workspace and restart the language server so it
/// loads the branch's projects and files from scratch.
fn watch_git_head(app: AppHandle, opened: PathBuf, root: PathBuf) {
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    let id = HEAD_WATCH.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let heads = git_head_files(&root);
        if heads.is_empty() {
            return;
        }
        let read = || -> Vec<Option<String>> {
            heads
                .iter()
                .map(|h| std::fs::read_to_string(h).ok().map(|s| s.trim().to_owned()))
                .collect()
        };
        let mut last = read();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            if HEAD_WATCH.load(Ordering::SeqCst) != id {
                return;
            }
            let now = read();
            // A missing HEAD is a transient lock/rename mid-checkout; wait.
            if now == last || now.iter().any(Option::is_none) {
                continue;
            }
            // Let the rest of the checkout (and any rebase/stash steps) settle.
            std::thread::sleep(Duration::from_millis(1500));
            if HEAD_WATCH.load(Ordering::SeqCst) != id {
                return;
            }
            last = read();
            reload_language_server(&app, &opened);
        }
    });
}

/// Re-discover solutions/projects for `opened` and restart the C# server.
fn reload_language_server(app: &AppHandle, opened: &Path) {
    let Ok(l) = load(opened, toolchain()) else { return };
    // Refresh the UI's view (solutions/projects of the new branch) in place.
    let _ = app.emit("workspace-reloaded", dto_of(&l, toolchain()));
    crate::lsp::stop(app);
    crate::lsp::workspace_opened(app, &l.root, l.solutions, l.projects);
}

fn dto_of(l: &Loaded, tc: &Toolchain) -> WorkspaceDto {
    WorkspaceDto {
        root: l.root.display().to_string(),
        solution: l.solution.as_ref().map(|s| s.display().to_string()),
        tree: l.tree.clone(),
        startup: l.startup.clone(),
        toolchain: describe(tc),
        roots: l.roots.clone(),
        roots_truncated: l.roots_truncated,
    }
}

fn teardown(app: &AppHandle, wait_build_servers: bool) {
    use std::sync::atomic::Ordering;
    HEAD_WATCH.fetch_add(1, Ordering::SeqCst);
    crate::terminal::shutdown_claude(app);
    app.state::<crate::buildrun::ProcState>().cancel_all();
    app.state::<crate::debug::DebugState>().stop_now();
    crate::lsp::stop(app);
    if HAD_WORKSPACE.swap(true, Ordering::SeqCst) && toolchain().has_dotnet() {
        let mut cmd = std::process::Command::new("dotnet");
        cmd.args(["build-server", "shutdown"])
            .envs(forge_core::toolchain::DOTNET_ENV)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        forge_core::no_window(&mut cmd);
        if let Ok(mut child) = cmd.spawn()
            && wait_build_servers
        {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            while matches!(child.try_wait(), Ok(None)) {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

/// Open a solution file or a folder. Starts watching the workspace root.
#[tauri::command]
pub async fn open_workspace(
    app: AppHandle,
    state: State<'_, DocState>,
    path: String,
) -> Result<WorkspaceDto, String> {
    // Canonical paths (no 8.3 short names, no \\?\ prefix) so they match the
    // document and watcher paths the UI compares against.
    let p = normalize_path(Path::new(&path));
    {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || teardown_previous(&app))
            .await
            .map_err(|e| e.to_string())?;
    }
    let tc = toolchain();
    let Loaded {
        root,
        solution,
        tree,
        startup,
        projects,
        solutions,
        roots,
        roots_truncated,
    } = tauri::async_runtime::spawn_blocking({
        let p = p.clone();
        move || load(&p, toolchain())
    })
    .await
    .map_err(|e| e.to_string())??;
    crate::recent::add(&app, &p);
    docs::watch_root(&app, &state, &root)?;
    crate::lsp::workspace_opened(&app, &root, solutions, projects);
    watch_git_head(app.clone(), p.clone(), root.clone());
    Ok(WorkspaceDto {
        root: root.display().to_string(),
        solution: solution.map(|s| s.display().to_string()),
        tree,
        startup,
        toolchain: describe(tc),
        roots,
        roots_truncated,
    })
}

/// List a directory for the explorer (hidden build/VCS folders removed;
/// directories first, then files, case-insensitive).
#[tauri::command]
pub fn list_dir(path: String) -> Result<Vec<DirEntry>, String> {
    let rd = std::fs::read_dir(&path).map_err(|e| format!("{path}: {e}"))?;
    let mut out: Vec<DirEntry> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_dir = e.file_type().ok()?.is_dir();
            if is_dir && HIDDEN_DIRS.iter().any(|h| h.eq_ignore_ascii_case(&name)) {
                return None;
            }
            Some(DirEntry {
                path: e.path().display().to_string(),
                name,
                is_dir,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileHit {
    name: String,
    path: String,
    /// Path relative to the workspace root, for display.
    relative: String,
}

/// Case-insensitive file-name search under `root` (hidden build/VCS folders
/// skipped). Name-prefix matches rank first. At most `limit` results.
#[tauri::command]
pub async fn search_files(
    root: String,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<FileHit>, String> {
    let limit = limit.unwrap_or(200);
    tauri::async_runtime::spawn_blocking(move || {
        let q = query.to_lowercase();
        let root = PathBuf::from(root);
        let mut hits: Vec<(bool, FileHit)> = Vec::new();
        let mut pending = vec![(
            root.clone(),
            forge_core::checkout::root_inside_repo(&root),
        )];
        let mut scanned = 0usize;
        while let Some((dir, inside)) = pending.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in rd.flatten() {
                scanned += 1;
                if scanned > 200_000 {
                    break;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    if !HIDDEN_DIRS.iter().any(|h| h.eq_ignore_ascii_case(&name))
                        && !forge_core::checkout::is_scratch_dot_dir(&name)
                    {
                        let p = e.path();
                        if let Some(ci) = forge_core::checkout::descend(&p, inside) {
                            pending.push((p, ci));
                        }
                    }
                    continue;
                }
                let lower = name.to_lowercase();
                if lower.contains(&q) {
                    let path = e.path();
                    let relative = path
                        .strip_prefix(&root)
                        .unwrap_or(&path)
                        .display()
                        .to_string();
                    hits.push((
                        lower.starts_with(&q),
                        FileHit {
                            name,
                            path: path.display().to_string(),
                            relative,
                        },
                    ));
                }
            }
        }
        hits.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.relative.len().cmp(&b.1.relative.len()))
        });
        hits.truncate(limit);
        hits.into_iter().map(|(_, h)| h).collect()
    })
    .await
    .map_err(|e| e.to_string())
}

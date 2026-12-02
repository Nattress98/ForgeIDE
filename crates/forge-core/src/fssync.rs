//! Filesystem synchronisation: a debounced recursive workspace watcher plus a polling
//! [`Reconciler`] that catches events the watcher missed (dropped events, slow backends,
//! network drives).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use notify::event::{ModifyKind, RenameMode};
use notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{Config, DebounceEventResult, Debouncer, NoCache, new_debouncer_opt};

use crate::documents::{Hash, hash_bytes};

/// A normalised filesystem change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsEvent {
    /// A file or directory appeared.
    Created(PathBuf),
    /// File content or metadata changed.
    Modified(PathBuf),
    /// A file or directory disappeared.
    Removed(PathBuf),
    /// A file or directory was renamed within the watched tree.
    Renamed {
        /// Old path.
        from: PathBuf,
        /// New path.
        to: PathBuf,
    },
}

/// Errors from the file watcher.
#[derive(Debug, thiserror::Error)]
pub enum FsSyncError {
    /// Root could not be resolved.
    #[error("cannot resolve watch root {path}: {source}")]
    Root {
        /// Requested root.
        path: PathBuf,
        /// Original error.
        #[source]
        source: io::Error,
    },
    /// The OS watcher failed.
    #[error("watcher error: {0}")]
    Notify(#[from] notify::Error),
}

/// Watcher settings.
#[derive(Debug, Clone)]
pub struct WatcherConfig {
    /// Directory names (any path component below the root) whose contents are ignored.
    pub ignore_dirs: Vec<String>,
    /// Debounce window.
    pub debounce: Duration,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            ignore_dirs: [".git", "bin", "obj", "node_modules", "target", ".vs"]
                .map(String::from)
                .to_vec(),
            debounce: Duration::from_millis(100),
        }
    }
}

/// Canonical form used for all paths we emit: symlinks resolved, no Windows `\\?\` prefix.
/// Works for paths that no longer exist by canonicalising the nearest existing ancestor.
pub fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(p) = dunce::canonicalize(path) {
        return p;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && !parent.as_os_str().is_empty()
        && parent != path
    {
        return normalize_path(parent).join(name);
    }
    dunce::simplified(path).to_path_buf()
}

/// Recursive, debounced watcher over a workspace root.
pub struct WorkspaceWatcher {
    root: PathBuf,
    _debouncer: Debouncer<RecommendedWatcher, NoCache>,
}

impl WorkspaceWatcher {
    /// Start watching `root` recursively. Normalised events arrive on the returned receiver;
    /// it disconnects when the watcher is dropped.
    pub fn start(
        root: impl AsRef<Path>,
        config: WatcherConfig,
    ) -> Result<(Self, Receiver<FsEvent>), FsSyncError> {
        let root = dunce::canonicalize(root.as_ref()).map_err(|source| FsSyncError::Root {
            path: root.as_ref().to_path_buf(),
            source,
        })?;
        let (tx, rx) = mpsc::channel();
        let filter_root = root.clone();
        let ignore = config.ignore_dirs;
        // NoCache: on Windows the default cache (FileIdMap) walks the entire tree on
        // `watch`, node_modules included, which took ~2 minutes on a large mixed
        // .NET + Node folder. The OS already pairs rename from/to events there, and
        // the Reconciler covers anything missed.
        let mut debouncer = new_debouncer_opt::<_, RecommendedWatcher, NoCache>(
            Config::default().with_timeout(config.debounce),
            move |res: DebounceEventResult| {
                // Errors (e.g. overflow) are recoverable via the Reconciler; nothing to forward.
                if let Ok(events) = res {
                    for ev in events {
                        for out in normalise(&ev.event.kind, &ev.event.paths, &filter_root, &ignore)
                        {
                            if tx.send(out).is_err() {
                                return;
                            }
                        }
                    }
                }
            },
            NoCache::new(),
        )?;
        debouncer.watch(&root, RecursiveMode::Recursive)?;
        Ok((
            Self {
                root,
                _debouncer: debouncer,
            },
            rx,
        ))
    }

    /// The canonical watched root.
    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// Whether `path` lies under an ignored directory name, relative to `root`.
pub fn is_ignored(path: &Path, root: &Path, ignore: &[String]) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components().any(|c| match c {
        Component::Normal(n) => ignore.iter().any(|i| n == i.as_str()),
        _ => false,
    })
}

fn normalise(kind: &EventKind, paths: &[PathBuf], root: &Path, ignore: &[String]) -> Vec<FsEvent> {
    let paths: Vec<PathBuf> = paths.iter().map(|p| normalize_path(p)).collect();
    let keep = |p: &PathBuf| !is_ignored(p, root, ignore);
    match kind {
        EventKind::Create(_) => paths
            .into_iter()
            .filter(keep)
            .map(FsEvent::Created)
            .collect(),
        EventKind::Remove(_) => paths
            .into_iter()
            .filter(keep)
            .map(FsEvent::Removed)
            .collect(),
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if paths.len() == 2 => {
            let (from, to) = (paths[0].clone(), paths[1].clone());
            match (keep(&from), keep(&to)) {
                (true, true) => vec![FsEvent::Renamed { from, to }],
                (true, false) => vec![FsEvent::Removed(from)],
                (false, true) => vec![FsEvent::Created(to)],
                (false, false) => vec![],
            }
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => paths
            .into_iter()
            .filter(keep)
            .map(FsEvent::Removed)
            .collect(),
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => paths
            .into_iter()
            .filter(keep)
            .map(FsEvent::Created)
            .collect(),
        EventKind::Modify(_) | EventKind::Any => paths
            .into_iter()
            .filter(|p| keep(p) && !p.is_dir())
            .map(FsEvent::Modified)
            .collect(),
        EventKind::Access(_) | EventKind::Other => vec![],
    }
}

/// Last-known state of a tracked file.
#[derive(Debug, Clone, Copy)]
struct Stamp {
    len: u64,
    mtime: Option<SystemTime>,
    hash: Hash,
    /// mtime was too close to when we looked for (len, mtime) alone to prove the file did not
    /// change again within the same timestamp tick, so the next pass must re-hash (as git does).
    racy: bool,
}

/// Window within which an mtime cannot be trusted to detect a further same-size change.
const RACY_WINDOW: Duration = Duration::from_secs(2);

fn stamp(path: &Path, prev: Option<&Stamp>) -> Option<Stamp> {
    let meta = fs::metadata(path).ok().filter(|m| m.is_file())?;
    let (len, mtime) = (meta.len(), meta.modified().ok());
    if let Some(p) = prev
        && !p.racy
        && p.len == len
        && p.mtime == mtime
    {
        return Some(*p);
    }
    let hash = hash_bytes(&fs::read(path).ok()?);
    let racy = match mtime {
        Some(m) => SystemTime::now()
            .duration_since(m)
            .map(|age| age < RACY_WINDOW)
            .unwrap_or(true),
        None => true,
    };
    Some(Stamp {
        len,
        mtime,
        hash,
        racy,
    })
}

/// Polling fallback for missed watcher events. Tracks files by path and compares them with
/// their last-known state on [`Reconciler::reconcile`]. Files are only re-hashed when length or
/// mtime changed (or the previous mtime was too recent to trust).
#[derive(Debug, Default)]
pub struct Reconciler {
    /// `None` = known to be absent.
    files: BTreeMap<PathBuf, Option<Stamp>>,
}

impl Reconciler {
    /// An empty reconciler.
    pub fn new() -> Self {
        Self::default()
    }

    /// Start tracking `path` (or refresh its recorded state to what is on disk right now).
    /// Call this after you have handled a change so it is not reported again.
    pub fn track(&mut self, path: impl AsRef<Path>) {
        let path = path.as_ref().to_path_buf();
        let s = stamp(&path, None);
        self.files.insert(path, s);
    }

    /// Track every file under `root`, skipping directories named in `ignore_dirs`.
    pub fn track_tree(&mut self, root: &Path, ignore_dirs: &[String]) {
        let Ok(rd) = fs::read_dir(root) else { return };
        for entry in rd.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if !ignore_dirs.iter().any(|i| name == i.as_str()) {
                    self.track_tree(&path, ignore_dirs);
                }
            } else if ft.is_file() {
                self.track(path);
            }
        }
    }

    /// Stop tracking `path`.
    pub fn untrack(&mut self, path: &Path) {
        self.files.remove(path);
    }

    /// Number of tracked paths.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// True if nothing is tracked.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Re-stat every tracked path and return the events the watcher may have missed
    /// (created, modified by content hash, removed). A missed rename shows up as
    /// `Removed` plus `Created` if both paths are tracked. Recorded state is updated.
    pub fn reconcile(&mut self) -> Vec<FsEvent> {
        let mut out = Vec::new();
        for (path, last) in &mut self.files {
            let now = stamp(path, last.as_ref());
            match (&*last, &now) {
                (None, Some(_)) => out.push(FsEvent::Created(path.clone())),
                (Some(_), None) => out.push(FsEvent::Removed(path.clone())),
                (Some(a), Some(b)) if a.hash != b.hash => out.push(FsEvent::Modified(path.clone())),
                _ => {}
            }
            *last = now;
        }
        out
    }
}

/// Runs [`Reconciler::reconcile`] on an interval in a background thread until stopped or dropped.
pub struct ReconcileTask {
    stop: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl ReconcileTask {
    /// Spawn the task. Events found are sent on `events`; the task also ends if the receiver
    /// is dropped.
    pub fn spawn(
        reconciler: Arc<Mutex<Reconciler>>,
        interval: Duration,
        events: Sender<FsEvent>,
    ) -> Self {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            // recv_timeout doubles as the sleep; any message or disconnect means stop.
            while stop_rx.recv_timeout(interval) == Err(mpsc::RecvTimeoutError::Timeout) {
                let found = match reconciler.lock() {
                    Ok(mut r) => r.reconcile(),
                    Err(_) => return,
                };
                for ev in found {
                    if events.send(ev).is_err() {
                        return;
                    }
                }
            }
        });
        Self {
            stop: Some(stop_tx),
            handle: Some(handle),
        }
    }

    /// Stop the task and wait for the thread to finish.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ReconcileTask {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canon_tmp() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = dunce::canonicalize(d.path()).unwrap();
        (d, p)
    }

    fn wait_for(rx: &Receiver<FsEvent>, pred: impl Fn(&FsEvent) -> bool) -> bool {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(ev) if pred(&ev) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        false
    }

    #[test]
    fn watcher_reports_changes_and_ignores_dirs() {
        let (_g, root) = canon_tmp();
        fs::create_dir(root.join("obj")).unwrap();
        let (_w, rx) = WorkspaceWatcher::start(&root, WatcherConfig::default()).unwrap();
        fs::write(root.join("obj").join("ignored.txt"), "x").unwrap();
        let f = root.join("a.txt");
        fs::write(&f, "x").unwrap();
        assert!(wait_for(
            &rx,
            |e| matches!(e, FsEvent::Created(p) | FsEvent::Modified(p) if *p == f)
        ));
        fs::remove_file(&f).unwrap();
        assert!(wait_for(
            &rx,
            |e| matches!(e, FsEvent::Removed(p) if *p == f)
        ));
        // Nothing from obj/ should ever have been delivered.
        while let Ok(ev) = rx.recv_timeout(Duration::from_millis(300)) {
            if let FsEvent::Created(p) | FsEvent::Modified(p) | FsEvent::Removed(p) = &ev {
                assert!(!p.starts_with(root.join("obj")), "{ev:?}");
            }
        }
    }

    #[test]
    fn ignore_matching() {
        let root = Path::new("/w");
        let ig = vec!["bin".to_string()];
        assert!(is_ignored(Path::new("/w/src/bin/x.cs"), root, &ig));
        assert!(!is_ignored(Path::new("/w/src/binary/x.cs"), root, &ig));
        // Only components below the root count.
        assert!(!is_ignored(
            Path::new("/bin/w/x.cs"),
            Path::new("/bin/w"),
            &ig
        ));
    }

    #[test]
    fn reconciler_detects_create_modify_remove() {
        let (_g, root) = canon_tmp();
        let f = root.join("f.txt");
        let mut r = Reconciler::new();
        r.track(&f);
        assert!(r.reconcile().is_empty());
        fs::write(&f, "one").unwrap();
        assert_eq!(r.reconcile(), vec![FsEvent::Created(f.clone())]);
        assert!(r.reconcile().is_empty());
        // Same length, written immediately: only the hash can tell (racy-mtime path).
        fs::write(&f, "two").unwrap();
        assert_eq!(r.reconcile(), vec![FsEvent::Modified(f.clone())]);
        fs::remove_file(&f).unwrap();
        assert_eq!(r.reconcile(), vec![FsEvent::Removed(f.clone())]);
        assert!(r.reconcile().is_empty());
    }

    #[test]
    fn reconciler_track_tree_skips_ignored() {
        let (_g, root) = canon_tmp();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(root.join("obj")).unwrap();
        fs::write(root.join("sub").join("a"), "1").unwrap();
        fs::write(root.join("obj").join("b"), "1").unwrap();
        let mut r = Reconciler::new();
        r.track_tree(&root, &WatcherConfig::default().ignore_dirs);
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn reconcile_task_runs_and_stops() {
        let (_g, root) = canon_tmp();
        let f = root.join("f.txt");
        let mut r = Reconciler::new();
        r.track(&f);
        let r = Arc::new(Mutex::new(r));
        let (tx, rx) = mpsc::channel();
        let task = ReconcileTask::spawn(r, Duration::from_millis(20), tx);
        fs::write(&f, "hi").unwrap();
        assert!(wait_for(&rx, |e| *e == FsEvent::Created(f.clone())));
        task.stop();
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    }
}

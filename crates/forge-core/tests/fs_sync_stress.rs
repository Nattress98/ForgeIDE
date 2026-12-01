//! Spike S5: documents + fssync under a seeded, deterministic storm of external writes, renames,
//! deletes, buffer edits and saves. Asserts zero silent overwrites and zero missed reloads.
//! The watcher may be slow or lossy; `Reconciler` is the backstop and all waits are bounded.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use forge_core::documents::{
    DiskChange, DiskState, DocError, Document, Position, Range, TextEdit, hash_bytes,
};
use forge_core::fssync::{FsEvent, Reconciler, WatcherConfig, WorkspaceWatcher};

const OPS: usize = 1000;
const DOCS: usize = 6;
const SEED: u64 = 0x5EED_F0E6_2024_0001;

/// splitmix64: tiny deterministic RNG.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Decode on-disk bytes the way the model should see them: no BOM, `\n` line breaks.
fn norm(bytes: &[u8]) -> String {
    let s = if let Some(r) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8(r.to_vec()).unwrap()
    } else if let Some(r) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let u: Vec<u16> = r
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&u).unwrap()
    } else {
        String::from_utf8(bytes.to_vec()).unwrap()
    };
    s.replace("\r\n", "\n")
}

#[derive(Default, Debug)]
struct Stats {
    ext_ops: usize,
    edits: usize,
    saves_ok: usize,
    save_conflicts: usize,
    reloads: usize,
    conflicts: usize,
    deleted: usize,
    watcher_events: usize,
    reconcile_events: usize,
}

struct Env {
    root: PathBuf,
    paths: Vec<PathBuf>,
    index: HashMap<PathBuf, usize>,
    docs: Vec<Document>,
    /// What the test believes each buffer holds, updated only by test-controlled actions.
    known_text: Vec<String>,
    reconciler: Reconciler,
    rx: Receiver<FsEvent>,
    rng: Rng,
    counter: usize,
    stats: Stats,
}

impl Env {
    /// Run `on_disk_changed` for doc `i` and check every invariant on the outcome.
    fn handle(&mut self, i: usize) -> DiskChange {
        let doc = &mut self.docs[i];
        let (before, was_dirty, version) = (doc.text(), doc.is_dirty(), doc.version());
        let change = doc.on_disk_changed().expect("on_disk_changed");
        match &change {
            DiskChange::Reloaded { .. } => {
                assert!(
                    !was_dirty,
                    "silent overwrite: dirty buffer {i} was reloaded"
                );
                let disk = fs::read(&self.paths[i]).expect("reloaded file must exist");
                assert_eq!(
                    doc.text(),
                    norm(&disk),
                    "reload of doc {i} does not match disk"
                );
                assert!(!doc.is_dirty());
                self.known_text[i] = doc.text();
                self.stats.reloads += 1;
            }
            DiskChange::Conflict { disk_text } => {
                assert!(was_dirty, "conflict reported for clean doc {i}");
                assert_eq!(doc.text(), before, "conflict modified buffer {i}");
                assert_eq!(doc.version(), version);
                let disk = fs::read(&self.paths[i]).unwrap();
                assert_eq!(*disk_text, norm(&disk));
                self.stats.conflicts += 1;
            }
            DiskChange::Deleted => {
                assert_eq!(doc.text(), before, "delete modified buffer {i}");
                assert_eq!(doc.is_dirty(), was_dirty, "delete changed dirty flag {i}");
                assert!(!self.paths[i].exists());
                self.stats.deleted += 1;
            }
            DiskChange::Unchanged => {
                assert_eq!(doc.text(), before);
                assert_eq!(doc.is_dirty(), was_dirty);
            }
        }
        self.reconciler.track(&self.paths[i]);
        change
    }

    fn handle_event(&mut self, ev: FsEvent) {
        let touched: Vec<PathBuf> = match ev {
            FsEvent::Created(p) | FsEvent::Modified(p) | FsEvent::Removed(p) => vec![p],
            FsEvent::Renamed { from, to } => vec![from, to],
        };
        for p in touched {
            if let Some(&i) = self.index.get(&p) {
                self.handle(i);
            }
        }
    }

    fn drain_watcher(&mut self, wait: Duration) {
        let mut wait = wait;
        while let Ok(ev) = self.rx.recv_timeout(wait) {
            self.stats.watcher_events += 1;
            self.handle_event(ev);
            wait = Duration::ZERO;
        }
    }

    fn reconcile(&mut self) {
        for ev in self.reconciler.reconcile() {
            self.stats.reconcile_events += 1;
            self.handle_event(ev);
        }
    }

    fn external_write(&mut self, i: usize) {
        self.counter += 1;
        let n = self.counter;
        let eol = if n.is_multiple_of(3) { "\r\n" } else { "\n" };
        let body = format!(
            "// ext {n} \u{1F600}{eol}{}",
            format!("line{eol}").repeat(n % 5)
        );
        let path = &self.paths[i];
        match self.rng.below(3) {
            0 => fs::write(path, body).unwrap(),
            _ => {
                // Atomic replace via rename, like many editors and tools do.
                let tmp = self.root.join("swap.tmp");
                fs::write(&tmp, body).unwrap();
                fs::rename(&tmp, path).unwrap();
            }
        }
    }

    fn edit(&mut self, i: usize) {
        let doc = &mut self.docs[i];
        let lines = doc.rope().len_lines();
        let line = self.rng.below(lines) as u32;
        let character = self.rng.below(12) as u32;
        let start = Position::new(line, character);
        let big = doc.rope().len_chars() > 3000;
        let (end, text) = if big || self.rng.below(3) == 0 {
            (
                Position::new(line, character + 1 + self.rng.below(8) as u32),
                "",
            )
        } else {
            (
                start,
                ["x", "\u{1F600}", "\n", "hi\r\n", "\u{e9}"][self.rng.below(5)],
            )
        };
        doc.apply_edits(&[TextEdit {
            range: Range { start, end },
            text: text.into(),
        }])
        .unwrap();
        self.known_text[i] = doc.text();
        self.stats.edits += 1;
    }

    fn save(&mut self, i: usize) {
        let known = match self.docs[i].disk() {
            DiskState::Present { hash, .. } => Some(*hash),
            _ => None,
        };
        let disk_before = fs::read(&self.paths[i]).ok();
        match self.docs[i].save() {
            Ok(()) => {
                // A successful save must not have replaced content the model had not seen.
                match &disk_before {
                    Some(b) => assert_eq!(
                        Some(hash_bytes(b)),
                        known,
                        "silent overwrite by save of doc {i}"
                    ),
                    None => assert!(
                        !matches!(self.docs[i].disk(), DiskState::Unknown) || known.is_none()
                    ),
                }
                let on_disk = fs::read(&self.paths[i]).unwrap();
                assert_eq!(Some(hash_bytes(&on_disk)), self.docs[i].saved_hash());
                assert_eq!(norm(&on_disk), self.docs[i].text());
                assert!(!self.docs[i].is_dirty());
                self.reconciler.track(&self.paths[i]);
                self.stats.saves_ok += 1;
            }
            Err(DocError::DiskChanged(_)) => {
                self.stats.save_conflicts += 1;
                let really_changed = match &disk_before {
                    Some(b) => Some(hash_bytes(b)) != known,
                    None => known.is_some(),
                };
                assert!(really_changed, "spurious save conflict on doc {i}");
                assert_eq!(
                    fs::read(&self.paths[i]).ok(),
                    disk_before,
                    "refused save still wrote"
                );
                // Resolve the way a user would.
                if let DiskChange::Conflict { .. } = self.handle(i) {
                    if self.rng.below(2) == 0 {
                        self.docs[i].keep_local().unwrap();
                    } else {
                        self.docs[i].accept_disk().unwrap();
                        let disk = fs::read(&self.paths[i]).unwrap();
                        assert_eq!(self.docs[i].text(), norm(&disk));
                        assert!(!self.docs[i].is_dirty());
                        self.known_text[i] = self.docs[i].text();
                        self.reconciler.track(&self.paths[i]);
                    }
                }
                self.docs[i]
                    .save()
                    .expect("save after resolution must succeed");
                assert_eq!(
                    norm(&fs::read(&self.paths[i]).unwrap()),
                    self.docs[i].text()
                );
                self.reconciler.track(&self.paths[i]);
                self.stats.saves_ok += 1;
            }
            Err(e) => panic!("save failed: {e}"),
        }
    }

    fn step(&mut self) {
        let i = self.rng.below(DOCS);
        let path = self.paths[i].clone();
        match self.rng.below(100) {
            0..20 => {
                self.external_write(i);
                self.stats.ext_ops += 1;
            }
            20..27 => {
                if path.exists() {
                    fs::remove_file(&path).unwrap();
                    self.stats.ext_ops += 1;
                }
            }
            27..33 => {
                if path.exists() {
                    fs::rename(&path, path.with_extension("moved")).unwrap();
                    self.stats.ext_ops += 1;
                }
            }
            33..38 => {
                let moved = path.with_extension("moved");
                if moved.exists() && !path.exists() {
                    fs::rename(moved, &path).unwrap();
                    self.stats.ext_ops += 1;
                }
            }
            38..68 => self.edit(i),
            68..78 => self.save(i),
            _ => self.drain_watcher(Duration::from_millis(1)),
        }
    }

    /// Final invariants: nothing a dirty buffer held was lost, and every clean doc equals disk.
    fn check_final(&self) {
        for (i, doc) in self.docs.iter().enumerate() {
            if doc.is_dirty() {
                assert_eq!(
                    doc.text(),
                    self.known_text[i],
                    "dirty buffer {i} changed behind our back"
                );
            } else if matches!(doc.disk(), DiskState::Deleted) {
                assert!(
                    !self.paths[i].exists(),
                    "clean doc {i} still marked deleted but its file exists (missed recreate)"
                );
            } else {
                let disk = fs::read(&self.paths[i]).unwrap_or_else(|_| {
                    panic!("clean doc {i} but its file is missing (missed delete)")
                });
                assert_eq!(
                    doc.text(),
                    norm(&disk),
                    "missed reload: clean doc {i} differs from disk"
                );
            }
        }
    }
}

fn setup(dir: &Path) -> Env {
    let root = dunce::canonicalize(dir).unwrap();
    let mut paths = Vec::new();
    let mut docs = Vec::new();
    let initial: [&[u8]; DOCS] = [
        b"\xEF\xBB\xBFclass A {}\r\n",
        b"plain\n",
        b"\xFF\xFEh\0i\0\n\0",
        b"one\r\ntwo\r\n",
        b"",
        b"\xF0\x9F\x98\x80 start\n",
    ];
    for (i, content) in initial.iter().enumerate() {
        let p = root.join(format!("f{i}.cs"));
        fs::write(&p, content).unwrap();
        docs.push(Document::open(&p, "csharp").unwrap());
        paths.push(p);
    }
    let (watcher, rx) = WorkspaceWatcher::start(
        &root,
        WatcherConfig {
            debounce: Duration::from_millis(20),
            ..WatcherConfig::default()
        },
    )
    .unwrap();
    // Keep the watcher alive for the whole test by leaking it into the Env's lifetime.
    std::mem::forget(watcher);
    let mut reconciler = Reconciler::new();
    for p in &paths {
        reconciler.track(p);
    }
    Env {
        index: paths
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, p)| (p, i))
            .collect(),
        known_text: docs.iter().map(Document::text).collect(),
        root,
        paths,
        docs,
        reconciler,
        rx,
        rng: Rng(SEED),
        counter: 0,
        stats: Stats::default(),
    }
}

#[test]
fn storm_has_no_silent_overwrites_and_no_missed_reloads() {
    let started = Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let mut env = setup(dir.path());

    for op in 0..OPS {
        env.step();
        if op % 100 == 99 {
            env.reconcile();
        }
    }

    // Settle: take whatever the watcher delivers within bounded time, then let the reconciler
    // catch anything it missed. Only docs named by an event are re-checked.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let before = env.stats.watcher_events;
        env.drain_watcher(Duration::from_millis(250));
        if env.stats.watcher_events == before {
            break;
        }
    }
    env.reconcile();
    env.check_final();

    println!("stress stats: {:?} in {:?}", env.stats, started.elapsed());
    assert!(env.stats.reloads > 0 && env.stats.save_conflicts > 0 && env.stats.conflicts > 0);
    assert!(started.elapsed() < Duration::from_secs(30));
}

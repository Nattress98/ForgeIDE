//! Open-document model: rope text buffer, LSP-style positions, encoding and
//! line-ending preservation, atomic save, and external-change reconciliation.
//!
//! Text is held in a [`ropey::Rope`] with every line break normalised to `\n`
//! (the original style is remembered and re-applied on save). Positions follow
//! LSP: 0-based line, `character` in UTF-16 code units.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use ropey::Rope;
use similar::{DiffOp, capture_diff_slices};

/// Errors from document operations.
#[derive(Debug, thiserror::Error)]
pub enum DocError {
    /// Underlying I/O failure.
    #[error("i/o error on {path}: {source}")]
    Io {
        /// File involved.
        path: PathBuf,
        /// Original error.
        #[source]
        source: io::Error,
    },
    /// The bytes are neither UTF-8 nor BOM-marked UTF-16.
    #[error("unsupported or invalid text encoding in {0}")]
    UnsupportedEncoding(PathBuf),
    /// An edit had a reversed range or overlapped another edit.
    #[error("invalid edit: {0}")]
    InvalidEdit(&'static str),
    /// The file on disk differs from what this document last saw; nothing was written.
    #[error("{0} changed on disk since it was last read; resolve the conflict first")]
    DiskChanged(PathBuf),
}

fn io_err(path: &Path, source: io::Error) -> DocError {
    DocError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Content hash type (blake3).
pub type Hash = blake3::Hash;

/// Zero-based line and UTF-16 code-unit offset within the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Position {
    /// 0-based line.
    pub line: u32,
    /// 0-based offset in UTF-16 code units from the line start.
    pub character: u32,
}

impl Position {
    /// Construct a position.
    pub fn new(line: u32, character: u32) -> Self {
        Self { line, character }
    }
}

/// Half-open range between two positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Range {
    /// Inclusive start.
    pub start: Position,
    /// Exclusive end.
    pub end: Position,
}

/// Replace `range` with `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    /// Range to replace (in the document before any edit of the batch).
    pub range: Range,
    /// Replacement text (may be empty to delete).
    pub text: String,
}

/// Text encoding of the file on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// UTF-8 without BOM.
    Utf8,
    /// UTF-8 with BOM.
    Utf8Bom,
    /// UTF-16 little endian (BOM).
    Utf16Le,
    /// UTF-16 big endian (BOM).
    Utf16Be,
}

/// Line-ending style used when writing the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    /// `\n`
    Lf,
    /// `\r\n`
    CrLf,
}

/// What this document knows about the file on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskState {
    /// Never read from or written to disk.
    Unknown,
    /// Last known state of the file.
    Present {
        /// Hash of the raw bytes.
        hash: Hash,
        /// Length in bytes.
        len: u64,
        /// Modification time, if the platform reports one.
        mtime: Option<SystemTime>,
    },
    /// The file was found missing.
    Deleted,
}

/// Result of [`Document::on_disk_changed`].
#[derive(Debug)]
pub enum DiskChange {
    /// Disk content is what we already know (includes our own writes).
    Unchanged,
    /// Buffer was clean and has been replaced with the disk content.
    Reloaded {
        /// Maps pre-reload positions to post-reload positions.
        cursor_map: CursorMap,
    },
    /// Buffer is dirty and disk differs. The buffer was NOT modified.
    Conflict {
        /// Current disk text (line endings normalised to `\n`).
        disk_text: String,
    },
    /// File is gone. Buffer kept unchanged; `dirty` is unchanged; disk state is
    /// [`DiskState::Deleted`]. Saving recreates the file.
    Deleted,
}

/// An open text document.
#[derive(Debug)]
pub struct Document {
    path: PathBuf,
    language_id: String,
    text: Rope,
    version: i32,
    dirty: bool,
    saved_hash: Option<Hash>,
    disk: DiskState,
    encoding: Encoding,
    line_ending: LineEnding,
}

impl Document {
    /// Read `path` from disk and open it.
    pub fn open(
        path: impl Into<PathBuf>,
        language_id: impl Into<String>,
    ) -> Result<Self, DocError> {
        let path = path.into();
        let bytes = fs::read(&path).map_err(|e| io_err(&path, e))?;
        let (text, encoding, line_ending) = decode(&bytes, &path)?;
        let disk = disk_state(&path, &bytes);
        Ok(Self {
            language_id: language_id.into(),
            text: Rope::from_str(&text),
            version: 0,
            dirty: false,
            saved_hash: Some(hash_bytes(&bytes)),
            disk,
            encoding,
            line_ending,
            path,
        })
    }

    /// Path of the file.
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Language identifier supplied at open time.
    pub fn language_id(&self) -> &str {
        &self.language_id
    }
    /// The buffer (line breaks are always `\n`).
    pub fn rope(&self) -> &Rope {
        &self.text
    }
    /// The buffer as a `String`.
    pub fn text(&self) -> String {
        self.text.to_string()
    }
    /// Buffer length in UTF-16 code units (what Monaco's `getValueLength()`
    /// reports). Cheap; used to detect UI/core buffer drift.
    pub fn len_utf16(&self) -> usize {
        self.text.len_utf16_cu()
    }
    /// LSP-style version, incremented on every edit batch or reload.
    pub fn version(&self) -> i32 {
        self.version
    }
    /// True if the buffer has unsaved changes (or its file was deleted).
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
    /// Hash of the disk bytes this buffer was last in sync with.
    pub fn saved_hash(&self) -> Option<Hash> {
        self.saved_hash
    }
    /// Last known disk state.
    pub fn disk(&self) -> &DiskState {
        &self.disk
    }
    /// Encoding that will be used on save.
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }
    /// Line ending that will be used on save.
    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// Convert a rope char index to an LSP position. Out-of-range indices clamp to the end.
    pub fn char_to_position(&self, char_idx: usize) -> Position {
        let idx = char_idx.min(self.text.len_chars());
        let line = self.text.char_to_line(idx);
        let col = self.text.char_to_utf16_cu(idx)
            - self.text.char_to_utf16_cu(self.text.line_to_char(line));
        Position::new(line as u32, col as u32)
    }

    /// Convert an LSP position to a rope char index. Per LSP, a line past the end clamps to the
    /// end of the document and a character past the line end clamps to the line end.
    pub fn position_to_char(&self, pos: Position) -> usize {
        let last = self.text.len_lines() - 1;
        let line = pos.line as usize;
        if line > last {
            return self.text.len_chars();
        }
        let start = self.text.line_to_char(line);
        let end = start + line_len_chars(&self.text, line);
        let base = self.text.char_to_utf16_cu(start);
        let target = base + pos.character as usize;
        if target >= self.text.char_to_utf16_cu(end) {
            return end;
        }
        // Rounds down if the offset lands inside a surrogate pair.
        self.text.utf16_cu_to_char(target).clamp(start, end)
    }

    /// Apply a batch of edits whose ranges all refer to the pre-edit text (LSP semantics).
    /// Edits must not overlap. Increments `version` once and marks the buffer dirty.
    pub fn apply_edits(&mut self, edits: &[TextEdit]) -> Result<(), DocError> {
        if edits.is_empty() {
            return Ok(());
        }
        let mut resolved = Vec::with_capacity(edits.len());
        for e in edits {
            let s = self.position_to_char(e.range.start);
            let t = self.position_to_char(e.range.end);
            if s > t {
                return Err(DocError::InvalidEdit("range start is after end"));
            }
            resolved.push((s, t, normalize_newlines(&e.text)));
        }
        resolved.sort_by_key(|r| r.0); // stable: same-start inserts keep array order
        for w in resolved.windows(2) {
            if w[1].0 < w[0].1 {
                return Err(DocError::InvalidEdit("edits overlap"));
            }
        }
        for (s, t, text) in resolved.iter().rev() {
            if t > s {
                self.text.remove(*s..*t);
            }
            if !text.is_empty() {
                self.text.insert(*s, text);
            }
        }
        self.version += 1;
        self.dirty = true;
        Ok(())
    }

    /// Atomically write the buffer to disk (temp file + rename).
    ///
    /// Refuses with [`DocError::DiskChanged`] if the file on disk no longer matches what this
    /// document last saw, so an unseen external change is never overwritten. Use
    /// [`Document::accept_disk`] or [`Document::keep_local`] to resolve, then save again.
    /// On success the new hash is recorded so the watcher event for our own write is ignored.
    pub fn save(&mut self) -> Result<(), DocError> {
        match fs::read(&self.path) {
            Ok(bytes) => {
                let known = match self.disk {
                    DiskState::Present { hash, .. } => Some(hash),
                    _ => None,
                };
                if known != Some(hash_bytes(&bytes)) {
                    return Err(DocError::DiskChanged(self.path.clone()));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Missing is fine only if we know it is gone or never existed.
                if matches!(self.disk, DiskState::Present { .. }) {
                    return Err(DocError::DiskChanged(self.path.clone()));
                }
            }
            Err(e) => return Err(io_err(&self.path, e)),
        }
        let bytes = encode(&self.text.to_string(), self.encoding, self.line_ending);
        atomic_write(&self.path, &bytes)?;
        self.saved_hash = Some(hash_bytes(&bytes));
        self.disk = disk_state(&self.path, &bytes);
        self.dirty = false;
        Ok(())
    }

    /// Call when the file watcher (or reconciler) reports a change to this document's path.
    /// Re-reads and hashes the file and decides what to do; see [`DiskChange`].
    pub fn on_disk_changed(&mut self) -> Result<DiskChange, DocError> {
        let bytes = match fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Not marked dirty: `dirty` means "the user edited this". Tools such as
                // `git checkout` delete then recreate files, and an unedited document must
                // then reload cleanly instead of raising a conflict.
                self.disk = DiskState::Deleted;
                return Ok(DiskChange::Deleted);
            }
            Err(e) => return Err(io_err(&self.path, e)),
        };
        let hash = hash_bytes(&bytes);
        let known = matches!(self.disk, DiskState::Present { hash: h, .. } if h == hash);
        if known || self.saved_hash == Some(hash) {
            self.disk = disk_state(&self.path, &bytes);
            return Ok(DiskChange::Unchanged);
        }
        let (text, encoding, line_ending) = decode(&bytes, &self.path)?;
        if self.dirty {
            return Ok(DiskChange::Conflict { disk_text: text });
        }
        let cursor_map = self.replace_from_disk(&text, encoding, line_ending, &bytes);
        Ok(DiskChange::Reloaded { cursor_map })
    }

    /// Resolve a conflict by discarding the buffer and loading the disk content.
    pub fn accept_disk(&mut self) -> Result<CursorMap, DocError> {
        let bytes = fs::read(&self.path).map_err(|e| io_err(&self.path, e))?;
        let (text, encoding, line_ending) = decode(&bytes, &self.path)?;
        Ok(self.replace_from_disk(&text, encoding, line_ending, &bytes))
    }

    /// Resolve a conflict by keeping the buffer. The current disk state is acknowledged, so
    /// [`Document::on_disk_changed`] will not report it again and [`Document::save`] may
    /// overwrite it, until the disk changes again.
    pub fn keep_local(&mut self) -> Result<(), DocError> {
        match fs::read(&self.path) {
            Ok(bytes) => self.disk = disk_state(&self.path, &bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.disk = DiskState::Deleted,
            Err(e) => return Err(io_err(&self.path, e)),
        }
        self.dirty = true;
        Ok(())
    }

    fn replace_from_disk(
        &mut self,
        text: &str,
        encoding: Encoding,
        line_ending: LineEnding,
        bytes: &[u8],
    ) -> CursorMap {
        let new = Rope::from_str(text);
        let map = CursorMap::new(&self.text, &new);
        self.text = new;
        self.encoding = encoding;
        self.line_ending = line_ending;
        self.saved_hash = Some(hash_bytes(bytes));
        self.disk = disk_state(&self.path, bytes);
        self.dirty = false;
        self.version += 1;
        map
    }
}

/// Line-level edits that turn `old` into `new`, with ranges in `old`
/// coordinates (non-overlapping, ascending). Applying them in one batch to an
/// editor holding `old` (e.g. Monaco `model.applyEdits`) yields `new` and
/// lets the editor keep cursors, selections and scroll position, unlike
/// replacing the whole text. Both texts use `\n` line breaks.
pub fn line_diff_edits(old: &str, new: &str) -> Vec<TextEdit> {
    let o: Vec<&str> = old.split_inclusive('\n').collect();
    let n: Vec<&str> = new.split_inclusive('\n').collect();
    // Position of the start of old line `i`; past the end means end-of-text.
    let newline_count = old.matches('\n').count();
    let last_line_len = o
        .last()
        .filter(|l| !l.ends_with('\n'))
        .map_or(0, |l| l.encode_utf16().count() as u32);
    let at = |i: usize| {
        if i <= newline_count {
            Position::new(i as u32, 0)
        } else {
            Position::new(newline_count as u32, last_line_len)
        }
    };
    capture_diff_slices(similar::Algorithm::Myers, &o, &n)
        .into_iter()
        .filter(|op| !matches!(op, DiffOp::Equal { .. }))
        .map(|op| {
            let (or, nr) = (op.old_range(), op.new_range());
            TextEdit {
                range: Range {
                    start: at(or.start),
                    end: at(or.end),
                },
                text: n[nr].concat(),
            }
        })
        .collect()
}

/// Maps positions in the pre-reload text to the post-reload text using a line diff.
/// Positions on unchanged lines move with the line; positions inside changed regions snap to the
/// corresponding line of the replacement (clamped).
#[derive(Debug, Clone)]
pub struct CursorMap {
    ops: Vec<DiffOp>,
    old_lines: usize,
    new_line_lens: Vec<u32>,
}

impl CursorMap {
    /// Build a map from `old` to `new`.
    pub fn new(old: &Rope, new: &Rope) -> Self {
        let lines = |r: &Rope| -> Vec<String> {
            (0..r.len_lines())
                .map(|i| {
                    let mut s = r.line(i).to_string();
                    if s.ends_with('\n') {
                        s.pop();
                    }
                    s
                })
                .collect()
        };
        let (o, n) = (lines(old), lines(new));
        Self {
            ops: capture_diff_slices(similar::Algorithm::Myers, &o, &n),
            old_lines: o.len(),
            new_line_lens: n.iter().map(|l| l.encode_utf16().count() as u32).collect(),
        }
    }

    /// Map one position.
    pub fn map_position(&self, pos: Position) -> Position {
        let last_new = self.new_line_lens.len() - 1;
        let line = (pos.line as usize).min(self.old_lines - 1);
        let past_end = pos.line as usize >= self.old_lines;
        let mut new_line = last_new;
        let mut character = pos.character;
        for op in &self.ops {
            let (old_index, old_len) = (op.old_range().start, op.old_range().len());
            if line < old_index || line >= old_index + old_len {
                continue;
            }
            let off = line - old_index;
            let new_range = op.new_range();
            match op {
                DiffOp::Equal { .. } => new_line = new_range.start + off,
                _ if new_range.is_empty() => {
                    new_line = new_range.start.min(last_new);
                    character = 0;
                }
                _ => new_line = new_range.start + off.min(new_range.len() - 1),
            }
            break;
        }
        let len = self.new_line_lens[new_line.min(last_new)];
        let character = if past_end { len } else { character.min(len) };
        Position::new(new_line.min(last_new) as u32, character)
    }

    /// Map both ends of a range (e.g. a selection).
    pub fn map_range(&self, range: Range) -> Range {
        Range {
            start: self.map_position(range.start),
            end: self.map_position(range.end),
        }
    }
}

/// Length of `line` in chars, excluding its trailing `\n`.
fn line_len_chars(rope: &Rope, line: usize) -> usize {
    let l = rope.line(line);
    let n = l.len_chars();
    if n > 0 && l.char(n - 1) == '\n' {
        n - 1
    } else {
        n
    }
}

fn normalize_newlines(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.to_owned()
    }
}

/// Hash raw file bytes with blake3.
pub fn hash_bytes(bytes: &[u8]) -> Hash {
    blake3::hash(bytes)
}

fn disk_state(path: &Path, bytes: &[u8]) -> DiskState {
    DiskState::Present {
        hash: hash_bytes(bytes),
        len: bytes.len() as u64,
        mtime: fs::metadata(path).and_then(|m| m.modified()).ok(),
    }
}

/// Decode file bytes into `\n`-normalised text, detecting encoding (by BOM, else UTF-8) and the
/// dominant line ending (ties go to LF).
fn decode(bytes: &[u8], path: &Path) -> Result<(String, Encoding, LineEnding), DocError> {
    let bad = || DocError::UnsupportedEncoding(path.to_path_buf());
    let (raw, encoding) = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (
            String::from_utf8(rest.to_vec()).map_err(|_| bad())?,
            Encoding::Utf8Bom,
        )
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (
            decode_utf16(rest, u16::from_le_bytes).ok_or_else(bad)?,
            Encoding::Utf16Le,
        )
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (
            decode_utf16(rest, u16::from_be_bytes).ok_or_else(bad)?,
            Encoding::Utf16Be,
        )
    } else {
        (
            String::from_utf8(bytes.to_vec()).map_err(|_| bad())?,
            Encoding::Utf8,
        )
    };
    let crlf = raw.matches("\r\n").count();
    let lf = raw.matches('\n').count() - crlf;
    let line_ending = if crlf > lf {
        LineEnding::CrLf
    } else {
        LineEnding::Lf
    };
    Ok((normalize_newlines(&raw), encoding, line_ending))
}

fn decode_utf16(bytes: &[u8], conv: fn([u8; 2]) -> u16) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| conv([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

fn encode(text: &str, encoding: Encoding, line_ending: LineEnding) -> Vec<u8> {
    let text = match line_ending {
        LineEnding::Lf => text.to_owned(),
        LineEnding::CrLf => text.replace('\n', "\r\n"),
    };
    match encoding {
        Encoding::Utf8 => text.into_bytes(),
        Encoding::Utf8Bom => [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat(),
        Encoding::Utf16Le => text.encode_utf16().fold(vec![0xFF, 0xFE], |mut v, u| {
            v.extend_from_slice(&u.to_le_bytes());
            v
        }),
        Encoding::Utf16Be => text.encode_utf16().fold(vec![0xFE, 0xFF], |mut v, u| {
            v.extend_from_slice(&u.to_be_bytes());
            v
        }),
    }
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Write `bytes` to a temp file next to `path`, then rename over it. `std::fs::rename` replaces
/// an existing destination on every platform (MoveFileExW with REPLACE_EXISTING on Windows).
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), DocError> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(
        ".{name}.forge-tmp-{}-{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        // Windows can transiently deny a replace while a scanner or watcher holds the target.
        let mut attempt = 0;
        loop {
            match fs::rename(&tmp, path) {
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied && attempt < 10 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                other => return other,
            }
        }
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(path, e));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_diff_edits_reproduce_new_text() {
        let cases = [
            ("a\nb\nc\n", "a\nB\nc\n"),
            ("a\nb\nc\n", "a\nb\nc\nd\n"), // append after trailing newline
            ("a\nb\nc", "a\nb\nc\nd"),     // old has no trailing newline
            ("a\nb\nc", "x\n"),            // replace everything
            ("a\nb\n", ""),                // delete everything
            ("", "new\nfile\n"),           // empty old
            ("1\n2\n3\n4\n5\n", "0\n1\n3\n4\n6\n"), // several hunks
            ("héllo 😀\nworld\n", "héllo 😀\nthere\nworld\n"),
            ("same\n", "same\n"),
        ];
        for (old, new) in cases {
            let dir = tempfile::tempdir().unwrap();
            let mut d = open(dir.path(), old.as_bytes());
            let edits = line_diff_edits(old, new);
            if old == new {
                assert!(edits.is_empty());
            }
            d.apply_edits(&edits).unwrap();
            assert_eq!(d.text(), new, "old={old:?} edits={edits:?}");
            assert_eq!(d.len_utf16(), new.encode_utf16().count());
        }
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, bytes).unwrap();
        p
    }

    fn open(dir: &Path, content: &[u8]) -> Document {
        Document::open(write(dir, "a.cs", content), "csharp").unwrap()
    }

    fn edit(sl: u32, sc: u32, el: u32, ec: u32, text: &str) -> TextEdit {
        TextEdit {
            range: Range {
                start: Position::new(sl, sc),
                end: Position::new(el, ec),
            },
            text: text.into(),
        }
    }

    #[test]
    fn utf16_edits_with_surrogates() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), "a😀b\nsecond".as_bytes());
        // emoji is two UTF-16 units: 'a'=0, emoji=1..3, 'b'=3
        assert_eq!(d.position_to_char(Position::new(0, 3)), 2);
        assert_eq!(d.char_to_position(2), Position::new(0, 3));
        d.apply_edits(&[edit(0, 3, 0, 4, "X😀")]).unwrap();
        assert_eq!(d.text(), "a😀X😀\nsecond");
        // Mid-surrogate offset rounds down to the emoji start.
        assert_eq!(d.position_to_char(Position::new(0, 2)), 1);
        assert_eq!(d.char_to_position(4), Position::new(0, 6));
        assert!(d.is_dirty());
        assert_eq!(d.version(), 1);
    }

    #[test]
    fn edits_batch_semantics_and_clamping() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), b"abc\ndef\n");
        // Two inserts at the same point keep array order; ranges refer to the original text.
        d.apply_edits(&[
            edit(0, 0, 0, 0, "1"),
            edit(0, 0, 0, 0, "2"),
            edit(1, 1, 1, 2, "E"),
        ])
        .unwrap();
        assert_eq!(d.text(), "12abc\ndEf\n");
        // Empty final line is addressable; far positions clamp.
        assert_eq!(
            d.char_to_position(d.rope().len_chars()),
            Position::new(2, 0)
        );
        assert_eq!(
            d.position_to_char(Position::new(99, 99)),
            d.rope().len_chars()
        );
        assert_eq!(d.position_to_char(Position::new(0, 99)), 5);
        d.apply_edits(&[edit(2, 0, 2, 0, "end")]).unwrap();
        assert_eq!(d.text(), "12abc\ndEf\nend");
        assert!(
            d.apply_edits(&[edit(0, 0, 0, 3, ""), edit(0, 2, 0, 4, "")])
                .is_err()
        );
        assert!(d.apply_edits(&[edit(0, 3, 0, 1, "")]).is_err());
    }

    #[test]
    fn crlf_positions_and_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), b"one\r\ntwo\r\n");
        assert_eq!(d.line_ending(), LineEnding::CrLf);
        assert_eq!(d.text(), "one\ntwo\n");
        assert_eq!(d.position_to_char(Position::new(0, 99)), 3);
        d.apply_edits(&[edit(1, 3, 1, 3, "!\r\nthree")]).unwrap();
        d.save().unwrap();
        assert_eq!(fs::read(d.path()).unwrap(), b"one\r\ntwo!\r\nthree\r\n");
    }

    #[test]
    fn bom_and_encoding_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        for (bytes, enc) in [
            (b"\xEF\xBB\xBFhi\r\n".to_vec(), Encoding::Utf8Bom),
            (b"hi\n".to_vec(), Encoding::Utf8),
            (
                encode("h\u{e9}😀\n", Encoding::Utf16Le, LineEnding::Lf),
                Encoding::Utf16Le,
            ),
            (
                encode("h\u{e9}😀\n", Encoding::Utf16Be, LineEnding::CrLf),
                Encoding::Utf16Be,
            ),
        ] {
            let mut d = open(dir.path(), &bytes);
            assert_eq!(d.encoding(), enc);
            d.apply_edits(&[edit(0, 0, 0, 0, "")]).unwrap();
            // A no-op re-save must be byte-identical.
            d.save().unwrap();
            assert_eq!(fs::read(d.path()).unwrap(), bytes);
        }
    }

    #[test]
    fn unsupported_encoding_is_typed_error() {
        let dir = tempfile::tempdir().unwrap();
        let p = write(dir.path(), "bad.txt", &[0x66, 0xFF, 0xFE, 0x80]);
        assert!(matches!(
            Document::open(p, "text"),
            Err(DocError::UnsupportedEncoding(_))
        ));
        let p = write(dir.path(), "odd.txt", &[0xFF, 0xFE, 0x41]);
        assert!(matches!(
            Document::open(p, "text"),
            Err(DocError::UnsupportedEncoding(_))
        ));
    }

    #[test]
    fn save_is_atomic_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), b"x");
        d.apply_edits(&[edit(0, 1, 0, 1, "y")]).unwrap();
        d.save().unwrap();
        assert_eq!(fs::read(d.path()).unwrap(), b"xy");
        assert!(!d.is_dirty());
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn own_write_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), b"x");
        d.apply_edits(&[edit(0, 0, 0, 0, "y")]).unwrap();
        d.save().unwrap();
        assert!(matches!(
            d.on_disk_changed().unwrap(),
            DiskChange::Unchanged
        ));
        assert!(!d.is_dirty());
    }

    #[test]
    fn clean_buffer_reloads_with_cursor_map() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), "a\nb\nc😀d\n".as_bytes());
        fs::write(d.path(), b"new1\nnew2\na\nb\nc\xF0\x9F\x98\x80d\n").unwrap();
        let DiskChange::Reloaded { cursor_map } = d.on_disk_changed().unwrap() else {
            panic!("expected reload");
        };
        assert_eq!(d.text(), "new1\nnew2\na\nb\nc😀d\n");
        assert!(!d.is_dirty());
        // Cursor after the emoji on line 2 moves down by the two inserted lines.
        assert_eq!(
            cursor_map.map_position(Position::new(2, 3)),
            Position::new(4, 3)
        );
        // Empty final line follows.
        assert_eq!(
            cursor_map.map_position(Position::new(3, 0)),
            Position::new(5, 0)
        );
        let r = cursor_map.map_range(Range {
            start: Position::new(0, 0),
            end: Position::new(1, 1),
        });
        assert_eq!((r.start.line, r.end.line), (2, 3));
        // Further notifications for the same content are no-ops.
        assert!(matches!(
            d.on_disk_changed().unwrap(),
            DiskChange::Unchanged
        ));
    }

    #[test]
    fn cursor_map_handles_replaced_and_deleted_lines() {
        let old = Rope::from_str("a\nlonger line\nz");
        let new = Rope::from_str("a\nhi\nz");
        let m = CursorMap::new(&old, &new);
        assert_eq!(m.map_position(Position::new(1, 9)), Position::new(1, 2));
        let new = Rope::from_str("z");
        let m = CursorMap::new(&old, &new);
        assert_eq!(m.map_position(Position::new(1, 3)), Position::new(0, 0));
        assert_eq!(m.map_position(Position::new(2, 1)), Position::new(0, 1));
    }

    #[test]
    fn dirty_buffer_conflict_never_modified() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), b"base\n");
        d.apply_edits(&[edit(0, 0, 0, 0, "local ")]).unwrap();
        fs::write(d.path(), b"remote\r\n").unwrap();
        let v = d.version();
        let DiskChange::Conflict { disk_text } = d.on_disk_changed().unwrap() else {
            panic!("expected conflict");
        };
        assert_eq!(disk_text, "remote\n");
        assert_eq!(d.text(), "local base\n");
        assert_eq!(d.version(), v);
        assert!(d.is_dirty());
        // Saving must refuse rather than clobber.
        assert!(matches!(d.save(), Err(DocError::DiskChanged(_))));
        assert_eq!(fs::read(d.path()).unwrap(), b"remote\r\n");
    }

    #[test]
    fn deleted_file_keeps_buffer_without_marking_dirty() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), b"keep\n");
        fs::remove_file(d.path()).unwrap();
        assert!(matches!(d.on_disk_changed().unwrap(), DiskChange::Deleted));
        assert!(!d.is_dirty());
        assert_eq!(d.text(), "keep\n");
        assert!(matches!(d.disk(), DiskState::Deleted));
        // Saving recreates the file.
        d.save().unwrap();
        assert_eq!(fs::read(d.path()).unwrap(), b"keep\n");
        assert!(!d.is_dirty());
    }

    #[test]
    fn delete_then_recreate_reloads_clean_document() {
        // e.g. `git checkout` removing and rewriting a file.
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), b"old\n");
        fs::remove_file(d.path()).unwrap();
        assert!(matches!(d.on_disk_changed().unwrap(), DiskChange::Deleted));
        fs::write(d.path(), b"new\n").unwrap();
        assert!(matches!(
            d.on_disk_changed().unwrap(),
            DiskChange::Reloaded { .. }
        ));
        assert_eq!(d.text(), "new\n");
        assert!(!d.is_dirty());
    }

    #[test]
    fn delete_then_recreate_conflicts_for_edited_document() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), b"old\n");
        let end = d.char_to_position(d.text().chars().count());
        d.apply_edits(&[TextEdit {
            range: Range { start: end, end },
            text: "mine\n".into(),
        }])
        .unwrap();
        fs::remove_file(d.path()).unwrap();
        assert!(matches!(d.on_disk_changed().unwrap(), DiskChange::Deleted));
        fs::write(d.path(), b"theirs\n").unwrap();
        assert!(matches!(
            d.on_disk_changed().unwrap(),
            DiskChange::Conflict { .. }
        ));
        assert_eq!(d.text(), "old\nmine\n");
    }

    #[test]
    fn keep_local_acknowledges_disk_hash() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), b"base\n");
        d.apply_edits(&[edit(0, 0, 0, 0, "L")]).unwrap();
        fs::write(d.path(), b"remote1\n").unwrap();
        assert!(matches!(
            d.on_disk_changed().unwrap(),
            DiskChange::Conflict { .. }
        ));
        d.keep_local().unwrap();
        assert!(matches!(
            d.on_disk_changed().unwrap(),
            DiskChange::Unchanged
        ));
        assert_eq!(d.text(), "Lbase\n");
        assert!(d.is_dirty());
        // A further external change is a new conflict.
        fs::write(d.path(), b"remote2\n").unwrap();
        assert!(matches!(
            d.on_disk_changed().unwrap(),
            DiskChange::Conflict { .. }
        ));
        d.keep_local().unwrap();
        d.save().unwrap();
        assert_eq!(fs::read(d.path()).unwrap(), b"Lbase\n");
    }

    #[test]
    fn accept_disk_replaces_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = open(dir.path(), b"base\n");
        d.apply_edits(&[edit(0, 0, 0, 0, "L")]).unwrap();
        fs::write(d.path(), b"remote\n").unwrap();
        assert!(matches!(
            d.on_disk_changed().unwrap(),
            DiskChange::Conflict { .. }
        ));
        d.accept_disk().unwrap();
        assert_eq!(d.text(), "remote\n");
        assert!(!d.is_dirty());
        assert!(matches!(
            d.on_disk_changed().unwrap(),
            DiskChange::Unchanged
        ));
    }
}

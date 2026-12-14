//! Find / Replace in Files (SLICE-10).
//!
//! Line-oriented text search over a scope (directories and/or explicit
//! files). Open documents are searched through an *overlay* (their in-memory,
//! possibly unsaved text), as Visual Studio does. Positions are 0-based lines
//! and UTF-16 columns, matching the editor and LSP.

use std::path::{Path, PathBuf};

use regex::{Regex, RegexBuilder};

/// Files larger than this are skipped (likely generated or data).
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Longest preview line returned for a match.
const PREVIEW_CHARS: usize = 240;

/// What to look for.
#[derive(Debug, Clone, Default)]
pub struct SearchOptions {
    /// Text or regular expression.
    pub query: String,
    /// Case-sensitive matching.
    pub match_case: bool,
    /// Only whole words (`\b` boundaries).
    pub whole_word: bool,
    /// Treat `query` as a regular expression.
    pub regex: bool,
    /// Optional file-name patterns such as `*.cs;*.json` (empty = all files).
    pub file_patterns: Vec<String>,
}

/// Where to look.
#[derive(Debug, Clone, Default)]
pub struct SearchScope {
    /// Directories searched recursively.
    pub dirs: Vec<PathBuf>,
    /// Individual files.
    pub files: Vec<PathBuf>,
    /// Directory names skipped anywhere below `dirs` (e.g. `bin`, `obj`, `.git`).
    pub skip_dirs: Vec<String>,
    /// Skip linked worktrees and nested clones (see [`crate::checkout`]).
    pub skip_checkouts: bool,
}

/// One match.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextMatch {
    /// File containing the match.
    pub path: PathBuf,
    /// 0-based line.
    pub line: u32,
    /// UTF-16 start column (0-based).
    pub start: u32,
    /// UTF-16 end column (exclusive).
    pub end: u32,
    /// The line's text (trimmed to a readable length).
    pub preview: String,
    /// UTF-16 offsets of the match within `preview`.
    pub preview_start: u32,
    /// End of the match within `preview`.
    pub preview_end: u32,
}

/// Result of [`search`].
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    /// Matches in file order.
    pub matches: Vec<TextMatch>,
    /// Number of files whose content was searched.
    pub files_searched: usize,
    /// More matches existed than `limit`.
    pub truncated: bool,
}

/// Compile the options into a regex (literal queries are escaped).
pub fn build_regex(o: &SearchOptions) -> Result<Regex, String> {
    if o.query.is_empty() {
        return Err("Enter text to search for".into());
    }
    let mut pat = if o.regex {
        o.query.clone()
    } else {
        regex::escape(&o.query)
    };
    if o.whole_word {
        pat = format!(r"\b(?:{pat})\b");
    }
    RegexBuilder::new(&pat)
        .case_insensitive(!o.match_case)
        .multi_line(true)
        .build()
        .map_err(|e| format!("Invalid regular expression: {e}"))
}

/// Simple `*`/`?` glob match on a file name, case-insensitive.
fn glob_match(pattern: &str, name: &str) -> bool {
    fn rec(p: &[char], n: &[char]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some('*'), _) => rec(&p[1..], n) || (!n.is_empty() && rec(p, &n[1..])),
            (Some('?'), Some(_)) => rec(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => rec(&p[1..], &n[1..]),
            _ => false,
        }
    }
    let p: Vec<char> = pattern.trim().chars().collect();
    let n: Vec<char> = name.chars().collect();
    rec(&p, &n)
}

fn wanted(path: &Path, patterns: &[String]) -> bool {
    let pats: Vec<&String> = patterns.iter().filter(|p| !p.trim().is_empty()).collect();
    if pats.is_empty() {
        return true;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    pats.iter().any(|p| glob_match(p, &name))
}

/// Decode file bytes for searching: UTF-8 (BOM stripped), UTF-16 with BOM;
/// `None` for binary content.
pub fn decode_for_search(bytes: &[u8]) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return Some(String::from_utf8_lossy(rest).into_owned());
    }
    let utf16 = |rest: &[u8], le: bool| {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Some(utf16(rest, true));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Some(utf16(rest, false));
    }
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return None; // binary
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

fn utf16_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// Find matches in one text. Lines are split on `\n` (a trailing `\r` is ignored).
pub fn search_text(
    path: &Path,
    text: &str,
    re: &Regex,
    out: &mut Vec<TextMatch>,
    limit: usize,
) -> bool {
    for (line_no, raw) in text.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        for m in re.find_iter(line) {
            if m.start() == m.end() {
                continue; // skip empty regex matches
            }
            if out.len() >= limit {
                return false;
            }
            let start = utf16_len(&line[..m.start()]);
            let end = start + utf16_len(m.as_str());
            // Preview: trim leading whitespace and long prefixes, keep the match visible.
            let trimmed_start = line.len() - line.trim_start().len();
            let from = if m.start().saturating_sub(trimmed_start) > PREVIEW_CHARS / 2 {
                line.floor_char_boundary(m.start() - PREVIEW_CHARS / 3)
            } else {
                trimmed_start.min(m.start())
            };
            let to = line.floor_char_boundary(
                (from + PREVIEW_CHARS)
                    .min(line.len())
                    .max(m.end().min(line.len())),
            );
            let preview = line[from..to].to_string();
            let preview_start = utf16_len(&line[from..m.start()]);
            let preview_end = preview_start + utf16_len(&line[m.start()..m.end().min(to)]);
            out.push(TextMatch {
                path: path.to_path_buf(),
                line: line_no as u32,
                start,
                end,
                preview,
                preview_start,
                preview_end,
            });
        }
    }
    true
}

/// Files in scope, in a stable order (directories walked depth-first, sorted).
pub fn scope_files(scope: &SearchScope, patterns: &[String]) -> Vec<PathBuf> {
    let skip = |name: &str| scope.skip_dirs.iter().any(|s| s.eq_ignore_ascii_case(name));
    let mut out: Vec<PathBuf> = scope
        .files
        .iter()
        .filter(|f| wanted(f, patterns))
        .cloned()
        .collect();
    for root in &scope.dirs {
        let mut stack = vec![(root.clone(), crate::checkout::root_inside_repo(root))];
        while let Some((dir, inside)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            let mut subdirs = Vec::new();
            for e in entries {
                let Ok(ft) = e.file_type() else { continue };
                let name = e.file_name().to_string_lossy().into_owned();
                if ft.is_dir() {
                    if !skip(&name) {
                        let p = e.path();
                        if scope.skip_checkouts {
                            if crate::checkout::is_scratch_dot_dir(&name) {
                                continue;
                            }
                            if let Some(ci) = crate::checkout::descend(&p, inside) {
                                subdirs.push((p, ci));
                            }
                        } else {
                            subdirs.push((p, inside));
                        }
                    }
                } else if ft.is_file() && wanted(&e.path(), patterns) {
                    out.push(e.path());
                }
            }
            // Reverse so the stack pops them in sorted order.
            stack.extend(subdirs.into_iter().rev());
        }
    }
    out.dedup();
    out
}

/// Search the scope. `overlay` returns the in-memory text of open documents
/// (so unsaved edits are searched); other files are read from disk.
pub fn search(
    scope: &SearchScope,
    opts: &SearchOptions,
    overlay: &dyn Fn(&Path) -> Option<String>,
    limit: usize,
) -> Result<SearchResult, String> {
    let re = build_regex(opts)?;
    let mut result = SearchResult::default();
    for path in scope_files(scope, &opts.file_patterns) {
        let text = match overlay(&path) {
            Some(t) => t,
            None => {
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if meta.len() > MAX_FILE_BYTES {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                let Some(t) = decode_for_search(&bytes) else {
                    continue;
                };
                t
            }
        };
        result.files_searched += 1;
        if !search_text(&path, &text, &re, &mut result.matches, limit) {
            result.truncated = true;
            break;
        }
    }
    Ok(result)
}

/// Replace every match in `text`. With `regex`, `$1`/`${name}` in the
/// replacement refer to capture groups; otherwise it is literal. Returns the
/// new text and the number of replacements.
pub fn replace_text(
    text: &str,
    opts: &SearchOptions,
    replacement: &str,
) -> Result<(String, usize), String> {
    let re = build_regex(opts)?;
    let mut count = 0;
    let mut out = String::with_capacity(text.len());
    // Line by line so `^`/`$` and positions behave like the search.
    for (i, raw) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let (line, cr) = match raw.strip_suffix('\r') {
            Some(l) => (l, "\r"),
            None => (raw, ""),
        };
        let n = re.find_iter(line).filter(|m| m.start() != m.end()).count();
        if n == 0 {
            out.push_str(raw);
            continue;
        }
        count += n;
        let replaced = if opts.regex {
            re.replace_all(line, replacement)
        } else {
            re.replace_all(line, regex::NoExpand(replacement))
        };
        out.push_str(&replaced);
        out.push_str(cr);
    }
    Ok((out, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(q: &str) -> SearchOptions {
        SearchOptions {
            query: q.into(),
            ..Default::default()
        }
    }

    #[test]
    fn literal_case_and_whole_word() {
        let mut m = vec![];
        let re = build_regex(&opts("greet")).unwrap();
        search_text(
            Path::new("a.cs"),
            "Greet(); greeting\nGREET",
            &re,
            &mut m,
            100,
        );
        assert_eq!(m.len(), 3);
        let mut m = vec![];
        let re = build_regex(&SearchOptions {
            whole_word: true,
            match_case: true,
            ..opts("Greet")
        })
        .unwrap();
        search_text(
            Path::new("a.cs"),
            "Greet(); Greeting\nGreet",
            &re,
            &mut m,
            100,
        );
        assert_eq!(
            m.iter().map(|x| (x.line, x.start)).collect::<Vec<_>>(),
            vec![(0, 0), (1, 0)]
        );
    }

    #[test]
    fn literal_query_is_escaped() {
        let mut m = vec![];
        let re = build_regex(&opts("a.b(")).unwrap();
        search_text(Path::new("x"), "a.b( axb(", &re, &mut m, 10);
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn utf16_columns_and_preview() {
        let mut m = vec![];
        let re = build_regex(&opts("x")).unwrap();
        search_text(Path::new("x"), "    😀 x\r\n", &re, &mut m, 10);
        assert_eq!((m[0].start, m[0].end), (7, 8)); // 4 spaces + surrogate pair + space
        assert_eq!(m[0].preview, "😀 x");
        assert_eq!((m[0].preview_start, m[0].preview_end), (3, 4));
    }

    #[test]
    fn regex_and_replace_with_groups() {
        let o = SearchOptions {
            regex: true,
            match_case: true,
            ..opts(r"(\w+)Service")
        };
        let (t, n) = replace_text(
            "var a = new FooService();\r\nBarService b;",
            &o,
            "${1}Client",
        )
        .unwrap();
        assert_eq!(n, 2);
        assert_eq!(t, "var a = new FooClient();\r\nBarClient b;");
    }

    #[test]
    fn literal_replace_keeps_dollar() {
        let (t, n) = replace_text("price", &opts("price"), "$1 cost").unwrap();
        assert_eq!((t.as_str(), n), ("$1 cost", 1));
    }

    #[test]
    fn invalid_regex_is_a_clean_error() {
        let e = build_regex(&SearchOptions {
            regex: true,
            ..opts("(")
        })
        .unwrap_err();
        assert!(e.starts_with("Invalid regular expression"));
    }

    #[test]
    fn globs_and_scope_walk() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::create_dir_all(p.join("src")).unwrap();
        std::fs::create_dir_all(p.join("bin")).unwrap();
        std::fs::write(p.join("src/A.cs"), "class Foo {}").unwrap();
        std::fs::write(p.join("src/b.json"), "{\"Foo\": 1}").unwrap();
        std::fs::write(p.join("bin/C.cs"), "Foo").unwrap();
        std::fs::write(p.join("src/data.bin"), [0u8, 1, 2, b'F', b'o', b'o']).unwrap();
        let scope = SearchScope {
            dirs: vec![p.to_path_buf()],
            files: vec![],
            skip_dirs: vec!["bin".into()],
            skip_checkouts: false,
        };
        let r = search(&scope, &opts("Foo"), &|_| None, 100).unwrap();
        let names: Vec<_> = r
            .matches
            .iter()
            .map(|m| m.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["A.cs", "b.json"]); // bin/ skipped, binary skipped
        let r = search(
            &scope,
            &SearchOptions {
                file_patterns: vec!["*.cs".into()],
                ..opts("Foo")
            },
            &|_| None,
            100,
        )
        .unwrap();
        assert_eq!(r.matches.len(), 1);
        // Overlay (unsaved buffer) wins over disk.
        let a = p.join("src/A.cs");
        let r = search(
            &scope,
            &opts("Bar"),
            &|f: &Path| (f == a).then(|| "class Bar {}".to_string()),
            100,
        )
        .unwrap();
        assert_eq!(r.matches.len(), 1);
    }

    #[test]
    fn limit_truncates() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "x x x x x").unwrap();
        let scope = SearchScope {
            dirs: vec![dir.path().into()],
            ..Default::default()
        };
        let r = search(&scope, &opts("x"), &|_| None, 3).unwrap();
        assert!(r.truncated);
        assert_eq!(r.matches.len(), 3);
    }

    #[test]
    fn utf8_bom_and_utf16_decoding() {
        assert_eq!(
            decode_for_search(&[0xEF, 0xBB, 0xBF, b'h', b'i']).unwrap(),
            "hi"
        );
        assert_eq!(
            decode_for_search(&[0xFF, 0xFE, b'h', 0, b'i', 0]).unwrap(),
            "hi"
        );
        assert!(decode_for_search(&[b'a', 0, b'b']).is_none());
    }
}

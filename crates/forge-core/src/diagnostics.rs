//! Parser for MSBuild "canonical" diagnostic lines, plus de-duplication.
//!
//! The format is documented in "MSBuild Diagnostic Format for Tasks"
//! (<https://learn.microsoft.com/visualstudio/msbuild/msbuild-diagnostic-format-for-tasks>):
//!
//! ```text
//! origin : [subcategory] category code : text
//! ```
//!
//! where `origin` is a tool name (`MSBUILD`, `CSC`, `EXEC`) or a file with an
//! optional location suffix `(line)`, `(line,col)`, `(line,col,endLine,endCol)`
//! or `(line,col-endCol)`; and `category` is `error` or `warning`.
//!
//! Real SDK 10 lines, for reference:
//!
//! ```text
//! C:\src\App\Program.cs(1,9): error CS0103: The name 'y' does not exist in the current context [C:\src\App\App.csproj]
//! MSBUILD : error MSB1009: Project file does not exist.
//!    1:7>C:\src\App\Program.cs(1,9): error CS0103: ...      (file-logger prefix)
//! ```
//!
//! **Positions are 1-based**, exactly as MSBuild reports them (the editor
//! layer converts them). A missing column is reported as `0`.

use std::collections::HashSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// How serious a diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Severity {
    /// Build-breaking.
    Error,
    /// Reported, build continues.
    Warning,
    /// Informational.
    Info,
}

/// One compiler / MSBuild diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Diagnostic {
    /// File the diagnostic points at, as written (may be relative to the
    /// project directory). `None` for tool-level diagnostics (`MSBUILD`).
    pub file: Option<PathBuf>,
    /// `(line, col, end_line, end_col)`, all **1-based** as MSBuild reports
    /// them. Unknown columns are `0`; with only a line given, `end_line` is
    /// that line and `end_col` is `0`. With `(line,col)` the end equals the
    /// start.
    pub range: Option<(u32, u32, u32, u32)>,
    /// Severity.
    pub severity: Severity,
    /// Diagnostic code such as `CS0103` or `MSB4019`, if any.
    pub code: Option<String>,
    /// Message text with the trailing `[project]` removed.
    pub message: String,
    /// The `[project]` suffix MSBuild appends, if present.
    pub project: Option<PathBuf>,
}

type DedupeKey = (
    Option<PathBuf>,
    Option<(u32, u32, u32, u32)>,
    Severity,
    Option<String>,
    String,
);

impl Diagnostic {
    /// Key used for de-duplication (the project is ignored so the
    /// end-of-build summary matches the live line).
    fn key(&self) -> DedupeKey {
        (
            self.file.clone(),
            self.range,
            self.severity,
            self.code.clone(),
            self.message.clone(),
        )
    }
}

/// Remove an MSBuild file-logger / parallel-build prefix such as `   1:7>`
/// or `     1>`.
fn strip_node_prefix(line: &str) -> &str {
    let t = line.trim_start();
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return t;
    }
    let mut rest = &t[digits..];
    if let Some(r) = rest.strip_prefix(':') {
        let d2 = r.bytes().take_while(u8::is_ascii_digit).count();
        if d2 == 0 {
            return t;
        }
        rest = &r[d2..];
    }
    match rest.strip_prefix('>') {
        Some(r) => r.trim_start(),
        None => t,
    }
}

const CATEGORIES: [(&str, Severity); 3] = [
    ("error", Severity::Error),
    ("warning", Severity::Warning),
    ("info", Severity::Info),
];

/// Locate `category code :` and return (origin, severity, code, message).
fn split_canonical(line: &str) -> Option<(&str, Severity, Option<String>, &str)> {
    let mut candidates: Vec<(usize, &str, Severity)> = Vec::new();
    for (word, sev) in CATEGORIES {
        for (i, _) in line.match_indices(word) {
            candidates.push((i, word, sev));
        }
    }
    candidates.sort_by_key(|c| c.0);
    for (i, word, sev) in candidates {
        let prefix = &line[..i];
        // The category must follow whitespace or the origin's colon.
        if !(prefix.ends_with(char::is_whitespace) || prefix.ends_with(':')) {
            continue;
        }
        let Some(origin) = prefix.trim_end().strip_suffix(':') else {
            continue;
        };
        let origin = origin.trim();
        if origin.is_empty() {
            continue;
        }
        let after = &line[i + word.len()..];
        if !(after.starts_with(char::is_whitespace) || after.starts_with(':')) {
            continue;
        }
        let after = after.trim_start();
        let (code, rest) = if let Some(r) = after.strip_prefix(':') {
            (None, r)
        } else {
            let end = after
                .find(|c: char| c.is_whitespace() || c == ':')
                .unwrap_or(after.len());
            let token = &after[..end];
            let rest = after[end..].trim_start();
            let Some(rest) = rest.strip_prefix(':') else {
                continue;
            };
            if token.is_empty() || !token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            (Some(token.to_string()), rest)
        };
        return Some((origin, sev, code, rest.trim()));
    }
    None
}

/// Parse `(a)`, `(a,b)`, `(a,b,c,d)`, `(a-b)`, `(a,b-c)` numeric suffixes.
fn parse_location(inner: &str) -> Option<Range> {
    let num = |s: &str| s.trim().parse::<u32>().ok();
    let parts: Vec<&str> = inner.split(',').collect();
    match parts.as_slice() {
        [l] => match l.split_once('-') {
            Some((a, b)) => Some((num(a)?, 0, num(b)?, 0)),
            None => {
                let l = num(l)?;
                Some((l, 0, l, 0))
            }
        },
        [l, c] => {
            let l = num(l)?;
            match c.split_once('-') {
                Some((a, b)) => Some((l, num(a)?, l, num(b)?)),
                None => {
                    let c = num(c)?;
                    Some((l, c, l, c))
                }
            }
        }
        [l, c, el, ec] => Some((num(l)?, num(c)?, num(el)?, num(ec)?)),
        _ => None,
    }
}

/// `(line, col, end_line, end_col)`.
pub type Range = (u32, u32, u32, u32);

/// Split the origin into a file and optional range.
fn parse_origin(origin: &str) -> (Option<PathBuf>, Option<Range>) {
    if origin.ends_with(')')
        && let Some(open) = origin.rfind('(')
        && let Some(range) = parse_location(&origin[open + 1..origin.len() - 1])
    {
        let file = origin[..open].trim_end();
        if !file.is_empty() {
            return (Some(PathBuf::from(file)), Some(range));
        }
    }
    // A bare origin is a file if it looks like a path, otherwise a tool
    // name such as MSBUILD / CSC / EXEC.
    if origin.contains(['/', '\\']) || origin.contains('.') {
        (Some(PathBuf::from(origin)), None)
    } else {
        (None, None)
    }
}

/// Remove a trailing ` [project.csproj]` from the message.
fn split_project(message: &str) -> (&str, Option<PathBuf>) {
    let m = message.trim_end();
    if let Some(body) = m.strip_suffix(']')
        && let Some(open) = body.rfind('[')
    {
        let inner = body[open + 1..].trim();
        let lower = inner.to_ascii_lowercase();
        let looks_project =
            lower.ends_with("proj") || lower.ends_with(".sln") || lower.ends_with(".slnx");
        if looks_project {
            return (m[..open].trim_end(), Some(PathBuf::from(inner)));
        }
    }
    (m, None)
}

/// Parse one output line. Returns `None` if it is not a canonical diagnostic.
pub fn parse_line(line: &str) -> Option<Diagnostic> {
    let line = strip_node_prefix(line.trim_end_matches(['\r', '\n']));
    let (origin, severity, code, text) = split_canonical(line)?;
    let (file, range) = parse_origin(origin);
    let (message, project) = split_project(text);
    Some(Diagnostic {
        file,
        range,
        severity,
        code,
        message: message.to_string(),
        project,
    })
}

/// Remove duplicates, keeping first occurrences in order.
pub fn dedupe(diags: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(diags.len());
    for d in diags {
        if seen.insert(d.key()) {
            out.push(d);
        }
    }
    out
}

/// Parse a whole log (such as an `-flp` errors/warnings file) and de-duplicate.
pub fn parse_log(text: &str) -> Vec<Diagnostic> {
    dedupe(
        text.trim_start_matches('\u{feff}')
            .lines()
            .filter_map(parse_line)
            .collect(),
    )
}

/// Merge the authoritative `-flp` diagnostics with those seen while
/// streaming. File-logger entries come first; streamed entries are added
/// only if the file loggers did not contain them (for example MSB1009, which
/// is emitted before loggers attach).
pub fn merge_authoritative(flp: Vec<Diagnostic>, streamed: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let mut all = flp;
    all.extend(streamed);
    dedupe(all)
}

/// Stateful de-duplicator for live display: yields a diagnostic only the
/// first time it is seen.
#[derive(Debug, Default)]
pub struct LiveParser {
    seen: HashSet<DedupeKey>,
}

impl LiveParser {
    /// A fresh parser.
    pub fn new() -> LiveParser {
        LiveParser::default()
    }

    /// Parse a line; Some only for a diagnostic not seen before.
    pub fn feed(&mut self, line: &str) -> Option<Diagnostic> {
        let d = parse_line(line)?;
        self.seen.insert(d.key()).then_some(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: &str) -> Diagnostic {
        parse_line(line).unwrap_or_else(|| panic!("not parsed: {line}"))
    }

    #[test]
    fn line_col_with_project() {
        let d = p(
            "C:\\Users\\a\\fgprobe\\Program.cs(1,9): error CS0103: The name 'y' does not exist in the current context [C:\\Users\\a\\fgprobe\\modern.csproj]",
        );
        assert_eq!(
            d.file,
            Some(PathBuf::from("C:\\Users\\a\\fgprobe\\Program.cs"))
        );
        assert_eq!(d.range, Some((1, 9, 1, 9)));
        assert_eq!(d.severity, Severity::Error);
        assert_eq!(d.code.as_deref(), Some("CS0103"));
        assert_eq!(
            d.message,
            "The name 'y' does not exist in the current context"
        );
        assert_eq!(
            d.project,
            Some(PathBuf::from("C:\\Users\\a\\fgprobe\\modern.csproj"))
        );
    }

    #[test]
    fn end_line_col() {
        let d = p(
            "/src/app/A.cs(10,5,10,12): warning CS8602: Dereference of a possibly null reference. [/src/app/app.csproj]",
        );
        assert_eq!(d.range, Some((10, 5, 10, 12)));
        assert_eq!(d.severity, Severity::Warning);
        assert_eq!(d.file, Some(PathBuf::from("/src/app/A.cs")));
    }

    #[test]
    fn line_only_and_col_range() {
        assert_eq!(
            p("a.cs(7): error CS1002: ; expected").range,
            Some((7, 0, 7, 0))
        );
        assert_eq!(
            p("a.cs(7,3-9): error CS1002: ; expected").range,
            Some((7, 3, 7, 9))
        );
    }

    #[test]
    fn file_without_location() {
        let d =
            p("C:\\p\\a.csproj : error MSB4019: The imported project \"x.targets\" was not found.");
        assert_eq!(d.file, Some(PathBuf::from("C:\\p\\a.csproj")));
        assert_eq!(d.range, None);
        assert_eq!(d.code.as_deref(), Some("MSB4019"));
        assert!(d.message.starts_with("The imported project"));
    }

    #[test]
    fn tool_origins() {
        let d = p("MSBUILD : error MSB1009: Project file does not exist.");
        assert_eq!(d.file, None);
        assert_eq!(d.code.as_deref(), Some("MSB1009"));
        let d = p("CSC : error CS2001: Source file 'x.cs' could not be found.");
        assert_eq!(d.file, None);
        assert_eq!(d.code.as_deref(), Some("CS2001"));
    }

    #[test]
    fn exec_with_empty_code() {
        let d = p("EXEC : error : something failed [/p/a.csproj]");
        assert_eq!(d.file, None);
        assert_eq!(d.code, None);
        assert_eq!(d.message, "something failed");
        assert_eq!(d.project, Some(PathBuf::from("/p/a.csproj")));
    }

    #[test]
    fn warning_as_error() {
        let d = p("/p/A.cs(3,1): error CS8019: Unnecessary using directive. [/p/a.csproj]");
        assert_eq!(d.severity, Severity::Error);
        assert_eq!(d.code.as_deref(), Some("CS8019"));
        let d = p(
            "C:\\p\\a.csproj : warning NETSDK1138: The target framework 'net5.0' is out of support. [C:\\p\\a.csproj]",
        );
        assert_eq!(d.severity, Severity::Warning);
        assert_eq!(d.code.as_deref(), Some("NETSDK1138"));
    }

    #[test]
    fn drive_paths_with_spaces_and_parens() {
        let d = p(
            "C:\\My (Work)\\App\\P.cs(3,5): error CS1002: ; expected [C:\\My (Work)\\App\\App.csproj]",
        );
        assert_eq!(d.file, Some(PathBuf::from("C:\\My (Work)\\App\\P.cs")));
        assert_eq!(d.range, Some((3, 5, 3, 5)));
        assert_eq!(
            d.project,
            Some(PathBuf::from("C:\\My (Work)\\App\\App.csproj"))
        );
        let d = p("C:\\My (Work)\\App\\app.csproj : error NU1101: Unable to find package.");
        assert_eq!(
            d.file,
            Some(PathBuf::from("C:\\My (Work)\\App\\app.csproj"))
        );
        assert_eq!(d.range, None);
    }

    #[test]
    fn unix_paths_with_spaces() {
        let d = p(
            "/home/me/my error dir/P.cs(2,2): error CS0246: The type or namespace name 'X' could not be found",
        );
        assert_eq!(d.file, Some(PathBuf::from("/home/me/my error dir/P.cs")));
        assert_eq!(d.code.as_deref(), Some("CS0246"));
    }

    #[test]
    fn strips_file_logger_prefix() {
        let d = p("   1:7>C:\\p\\Program.cs(1,9): error CS0103: nope [C:\\p\\m.csproj]");
        assert_eq!(d.file, Some(PathBuf::from("C:\\p\\Program.cs")));
        let d = p("     1>/p/Program.cs(1,9): error CS0103: nope");
        assert_eq!(d.file, Some(PathBuf::from("/p/Program.cs")));
    }

    #[test]
    fn non_diagnostics_are_ignored() {
        for l in [
            "Build FAILED.",
            "    0 Warning(s)",
            "    1 Error(s)",
            "  Determining projects to restore...",
            "error: no origin",
            "Time Elapsed 00:00:02.00",
            "",
        ] {
            assert!(parse_line(l).is_none(), "{l}");
        }
    }

    #[test]
    fn dedupe_summary_repeats() {
        let log = "\
C:\\p\\Program.cs(1,9): error CS0103: nope [C:\\p\\m.csproj]

Build FAILED.

C:\\p\\Program.cs(1,9): error CS0103: nope [C:\\p\\m.csproj]
    0 Warning(s)
    1 Error(s)
";
        assert_eq!(parse_log(log).len(), 1);
        let mut live = LiveParser::new();
        let n = log.lines().filter_map(|l| live.feed(l)).count();
        assert_eq!(n, 1);
    }

    #[test]
    fn merge_prefers_flp_and_keeps_extras() {
        let flp = parse_log("   1:7>a.cs(1,1): error CS1: x [a.csproj]\n");
        let streamed = vec![
            p("a.cs(1,1): error CS1: x [a.csproj]"),
            p("MSBUILD : error MSB1009: Project file does not exist."),
        ];
        let merged = merge_authoritative(flp, streamed);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].code.as_deref(), Some("CS1"));
    }
}

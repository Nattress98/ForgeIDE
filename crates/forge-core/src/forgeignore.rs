//! `.forgeignore`: gitignore-style patterns that hide projects/folders from the
//! Projects view. Paths are matched relative to the workspace root with forward
//! slashes. Supported: `#` comments, blank lines, `*`, `?`, `**`, a leading `/`
//! (anchor to root), a trailing `/` (directories only), and `!` negation.
//! Matching is case-insensitive (Windows). A directory that is ignored hides
//! everything beneath it; like gitignore, a child cannot be re-included once its
//! parent directory is ignored.

use std::path::Path;

pub const FILE_NAME: &str = ".forgeignore";

#[derive(Debug, Clone)]
struct Rule {
    negate: bool,
    dir_only: bool,
    segs: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ForgeIgnore {
    rules: Vec<Rule>,
}

impl ForgeIgnore {
    /// Parse the text of a `.forgeignore` file.
    pub fn parse(text: &str) -> Self {
        let mut rules = Vec::new();
        for line in text.lines() {
            let mut l = line.trim_end();
            l = l.trim_start();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let negate = l.starts_with('!');
            if negate {
                l = &l[1..];
            }
            let l = l.replace('\\', "/");
            let dir_only = l.ends_with('/');
            let body = l.trim_end_matches('/');
            let anchored = body.starts_with('/') || body.trim_start_matches('/').contains('/');
            let body = body.trim_start_matches('/');
            if body.is_empty() {
                continue;
            }
            let mut segs: Vec<String> = Vec::new();
            if !anchored {
                segs.push("**".into());
            }
            segs.extend(
                body.split('/')
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_lowercase()),
            );
            rules.push(Rule {
                negate,
                dir_only,
                segs,
            });
        }
        ForgeIgnore { rules }
    }

    /// Load `<root>/.forgeignore`; missing or unreadable yields an empty set.
    pub fn load(root: &Path) -> Self {
        std::fs::read_to_string(root.join(FILE_NAME))
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether the root-relative path `rel` (either slash style) is hidden,
    /// directly or because one of its parent directories is.
    pub fn is_ignored(&self, rel: &str, is_dir: bool) -> bool {
        if self.rules.is_empty() {
            return false;
        }
        let rel = rel.replace('\\', "/").to_lowercase();
        let parts: Vec<&str> = rel
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect();
        for i in 1..=parts.len() {
            let last = i == parts.len();
            if self.matches(&parts[..i], !last || is_dir) {
                return true;
            }
        }
        false
    }

    /// Like [`is_ignored`](Self::is_ignored) for an absolute path under `root`.
    /// Paths outside `root` are never ignored.
    pub fn is_path_ignored(&self, root: &Path, path: &Path, is_dir: bool) -> bool {
        if self.rules.is_empty() {
            return false;
        }
        match path.strip_prefix(root) {
            Ok(rel) => self.is_ignored(&rel.to_string_lossy(), is_dir),
            Err(_) => false,
        }
    }

    /// Last matching rule wins.
    fn matches(&self, parts: &[&str], is_dir: bool) -> bool {
        let mut result = false;
        for r in &self.rules {
            if r.dir_only && !is_dir {
                continue;
            }
            if match_segs(&r.segs, parts) {
                result = !r.negate;
            }
        }
        result
    }
}

fn match_segs(pat: &[String], path: &[&str]) -> bool {
    match pat.split_first() {
        None => path.is_empty(),
        Some((p, rest)) if p == "**" => (0..=path.len()).any(|n| match_segs(rest, &path[n..])),
        Some((p, rest)) => match path.split_first() {
            Some((s, prest)) => glob(p.as_bytes(), s.as_bytes()) && match_segs(rest, prest),
            None => false,
        },
    }
}

/// `*` (any run), `?` (one char) within a single path segment.
fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Append `rel` (root-relative) as an anchored pattern to `<root>/.forgeignore`.
pub fn append_pattern(root: &Path, rel: &str, is_dir: bool) -> std::io::Result<()> {
    use std::io::Write;
    let file = root.join(FILE_NAME);
    let existing = std::fs::read_to_string(&file).unwrap_or_default();
    let mut pat = format!("/{}", rel.replace('\\', "/").trim_matches('/'));
    if is_dir {
        pat.push('/');
    }
    if existing.lines().any(|l| l.trim() == pat) {
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)?;
    if !existing.is_empty() && !existing.ends_with('\n') {
        writeln!(f)?;
    }
    writeln!(f, "{pat}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ig(t: &str) -> ForgeIgnore {
        ForgeIgnore::parse(t)
    }

    #[test]
    fn comments_blanks_and_basename() {
        let f = ig("# c\n\n  \nSamples\n*.Tests.csproj\n");
        assert!(f.is_ignored("Samples", true));
        assert!(f.is_ignored("src/samples", true));
        assert!(f.is_ignored("src/samples/App/App.csproj", false));
        assert!(f.is_ignored("a/Foo.Tests.csproj", false));
        assert!(!f.is_ignored("src/App/App.csproj", false));
        assert!(!f.is_ignored("SamplesExtra/x.csproj", false));
    }

    #[test]
    fn anchored_and_dir_only() {
        let f = ig("/tools/\ndocs/gen\nbuild/");
        assert!(f.is_ignored("tools/x/y.csproj", false));
        assert!(!f.is_ignored("src/tools/y.csproj", false));
        assert!(f.is_ignored("docs/gen", false));
        assert!(!f.is_ignored("x/docs/gen", false));
        assert!(f.is_ignored("src/build", true));
        assert!(!f.is_ignored("src/build", false)); // file named build
    }

    #[test]
    fn globstar_and_wildcards() {
        let f = ig("src/**/legacy\nlib?/*.proj\n**/gen/**");
        assert!(f.is_ignored("src/legacy", true));
        assert!(f.is_ignored("src/a/b/legacy/x.csproj", false));
        assert!(!f.is_ignored("other/legacy", true));
        assert!(f.is_ignored("lib1/a.proj", false));
        assert!(!f.is_ignored("lib12/a.proj", false));
        assert!(f.is_ignored("x/gen/y/z.cs", false));
    }

    #[test]
    fn negation_and_backslashes() {
        let f = ig("*.csproj\n!Keep.csproj\n");
        assert!(f.is_ignored("a\\B.csproj", false));
        assert!(!f.is_ignored("a/Keep.csproj", false));
        assert!(ForgeIgnore::parse("").is_empty());
        assert!(!ig("").is_ignored("anything", true));
    }

    #[test]
    fn append_and_load() {
        let d = tempfile::tempdir().unwrap();
        append_pattern(d.path(), "src\\Old", true).unwrap();
        append_pattern(d.path(), "src/Old", true).unwrap();
        let t = std::fs::read_to_string(d.path().join(FILE_NAME)).unwrap();
        assert_eq!(t, "/src/Old/\n");
        let f = ForgeIgnore::load(d.path());
        assert!(f.is_path_ignored(
            d.path(),
            &d.path().join("src").join("Old").join("a.csproj"),
            false
        ));
    }
}

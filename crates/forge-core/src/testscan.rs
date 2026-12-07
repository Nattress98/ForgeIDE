//! Source-level test discovery: lists the tests of a project without building
//! it, so the Tests panel can show them before they have run.
//!
//! This is a lightweight scan of the C# sources for methods carrying a test
//! attribute (xunit `Fact`/`Theory`, NUnit `Test`/`TestCase`, MSTest
//! `TestMethod`), not a compiler: tests inherited from a base class or produced
//! by a source generator are only seen once a run reports them.

use std::path::{Path, PathBuf};

use serde::Serialize;

const MAX_FILES: usize = 5000;
const SKIP_DIRS: &[&str] = &["bin", "obj", "node_modules", "packages"];

/// One test method found in the sources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestCase {
    /// `Namespace.Class.Method` (nested classes as `Outer+Inner`), as TRX reports it.
    pub fully_qualified_name: String,
    /// `Namespace.Class`.
    pub class_name: String,
    /// Method name.
    pub method: String,
    /// Source file.
    pub file: PathBuf,
    /// 1-based line of the method name.
    pub line: u32,
}

#[derive(Debug, PartialEq)]
enum Tok {
    Ident(String),
    Punct(char),
}

fn tokenize(src: &str) -> Vec<(Tok, u32)> {
    let c: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut line = 1u32;
    let mut line_start = true;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch == '\n' {
            line += 1;
            line_start = true;
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        let at_line_start = std::mem::replace(&mut line_start, false);
        match ch {
            '#' if at_line_start => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if c.get(i + 1) == Some(&'/') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if c.get(i + 1) == Some(&'*') => {
                i += 2;
                while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                    if c[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
                i += 2;
            }
            '"' => {
                let quotes = c[i..].iter().take_while(|&&x| x == '"').count();
                if quotes >= 3 {
                    // Raw string: ends at the same number of quotes.
                    i += quotes;
                    let mut run = 0;
                    while i < c.len() && run < quotes {
                        run = if c[i] == '"' { run + 1 } else { 0 };
                        if c[i] == '\n' {
                            line += 1;
                        }
                        i += 1;
                    }
                } else {
                    let verbatim = (i >= 1 && c[i - 1] == '@')
                        || (i >= 2 && c[i - 1] == '$' && c[i - 2] == '@');
                    i += 1;
                    while i < c.len() {
                        match c[i] {
                            '"' if verbatim && c.get(i + 1) == Some(&'"') => i += 2,
                            '"' => break,
                            '\\' if !verbatim => i += 2,
                            '\n' if !verbatim => break,
                            x => {
                                if x == '\n' {
                                    line += 1;
                                }
                                i += 1;
                            }
                        }
                    }
                    if c.get(i) == Some(&'"') {
                        i += 1;
                    }
                }
            }
            '\'' => {
                i += if c.get(i + 1) == Some(&'\\') { 3 } else { 2 };
                while i < c.len() && c[i] != '\'' && c[i] != '\n' {
                    i += 1;
                }
                if c.get(i) == Some(&'\'') {
                    i += 1;
                }
            }
            _ if ch.is_alphabetic() || ch == '_' => {
                let start = i;
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                    i += 1;
                }
                out.push((Tok::Ident(c[start..i].iter().collect()), line));
            }
            _ if ch.is_ascii_digit() => {
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '.') {
                    i += 1;
                }
            }
            '@' | '$' => i += 1,
            _ => {
                out.push((Tok::Punct(ch), line));
                i += 1;
            }
        }
    }
    out
}

fn is_test_attribute(name: &str) -> bool {
    let n = name.strip_suffix("Attribute").unwrap_or(name);
    n.ends_with("Fact")
        || n.ends_with("Theory")
        || matches!(
            n,
            "Test" | "TestCase" | "TestCaseSource" | "TestMethod" | "DataTestMethod"
        )
}

enum Scope {
    Namespace(String),
    Type { name: String, is_abstract: bool },
    Other,
}

fn ident(t: Option<&(Tok, u32)>) -> Option<&str> {
    match t {
        Some((Tok::Ident(s), _)) => Some(s),
        _ => None,
    }
}
fn punct(t: Option<&(Tok, u32)>) -> Option<char> {
    match t {
        Some((Tok::Punct(p), _)) => Some(*p),
        _ => None,
    }
}

/// Test methods declared in one C# source text.
pub fn scan_source(src: &str, file: &Path) -> Vec<TestCase> {
    let t = tokenize(src);
    let mut out = Vec::new();
    let mut file_ns: Option<String> = None;
    let mut stack: Vec<Scope> = Vec::new();
    let mut pending: Option<Scope> = None;
    let mut pending_test = false;
    let mut saw_abstract = false;
    let mut i = 0;
    while i < t.len() {
        let prev = if i > 0 { t.get(i - 1) } else { None };
        match &t[i].0 {
            Tok::Punct('[') => {
                let mut depth = 0usize;
                let mut close = i;
                while close < t.len() {
                    match t[close].0 {
                        Tok::Punct('[') => depth += 1,
                        Tok::Punct(']') => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    close += 1;
                }
                let is_attr = prev.is_none() || matches!(punct(prev), Some('{' | '}' | ';' | ']'));
                if is_attr {
                    let mut parens = 0usize;
                    for j in i + 1..close.min(t.len()) {
                        match &t[j].0 {
                            Tok::Punct('(') => parens += 1,
                            Tok::Punct(')') => parens = parens.saturating_sub(1),
                            Tok::Ident(name)
                                if parens == 0
                                    && punct(t.get(j + 1)) != Some('.')
                                    && is_test_attribute(name) =>
                            {
                                pending_test = true;
                            }
                            _ => {}
                        }
                    }
                }
                i = close + 1;
                continue;
            }
            Tok::Ident(k) if k == "abstract" => saw_abstract = true,
            Tok::Ident(k) if k == "namespace" => {
                let mut name = String::new();
                let mut j = i + 1;
                loop {
                    match t.get(j) {
                        Some((Tok::Ident(s), _)) => name.push_str(s),
                        Some((Tok::Punct('.'), _)) => name.push('.'),
                        _ => break,
                    }
                    j += 1;
                }
                if punct(t.get(j)) == Some(';') {
                    file_ns = Some(name);
                    j += 1;
                } else {
                    pending = Some(Scope::Namespace(name));
                }
                i = j;
                continue;
            }
            Tok::Ident(k)
                if matches!(k.as_str(), "class" | "struct" | "record" | "interface")
                    && !matches!(punct(prev), Some(':' | ',')) =>
            {
                let mut j = i + 1;
                if matches!(ident(t.get(j)), Some("class" | "struct")) {
                    j += 1;
                }
                if let Some(name) = ident(t.get(j)) {
                    pending = Some(Scope::Type {
                        name: name.to_string(),
                        is_abstract: saw_abstract,
                    });
                    i = j + 1;
                    continue;
                }
            }
            Tok::Punct('{') => {
                stack.push(pending.take().unwrap_or(Scope::Other));
                pending_test = false;
                saw_abstract = false;
            }
            Tok::Punct('}') => {
                stack.pop();
                pending = None;
                pending_test = false;
                saw_abstract = false;
            }
            Tok::Punct(';') => {
                pending = None;
                pending_test = false;
                saw_abstract = false;
            }
            Tok::Punct('(') if pending_test => {
                pending_test = false;
                // The method name precedes `(`, possibly with generic parameters between.
                let mut j = i;
                if j > 0 && punct(t.get(j - 1)) == Some('>') {
                    let mut depth = 0usize;
                    while j > 0 {
                        j -= 1;
                        match t[j].0 {
                            Tok::Punct('>') => depth += 1,
                            Tok::Punct('<') => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                let method = if j > 0 { ident(t.get(j - 1)) } else { None };
                let in_concrete_type = matches!(
                    stack.last(),
                    Some(Scope::Type {
                        is_abstract: false,
                        ..
                    })
                );
                if let (Some(method), true) = (method, in_concrete_type) {
                    let mut ns: Vec<&str> = file_ns.iter().map(String::as_str).collect();
                    let mut types: Vec<&str> = Vec::new();
                    for s in &stack {
                        match s {
                            Scope::Namespace(n) => ns.push(n),
                            Scope::Type { name, .. } => types.push(name),
                            Scope::Other => {}
                        }
                    }
                    let mut class_name = ns.join(".");
                    if !class_name.is_empty() {
                        class_name.push('.');
                    }
                    class_name.push_str(&types.join("+"));
                    out.push(TestCase {
                        fully_qualified_name: format!("{class_name}.{method}"),
                        class_name,
                        method: method.to_string(),
                        file: file.to_path_buf(),
                        line: t[j - 1].1,
                    });
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Test methods in the C# sources under the directory of `project`, sorted by
/// class then source order. Overloads and partial duplicates are listed once.
pub fn list_tests(project: &Path) -> Vec<TestCase> {
    let Some(dir) = project.parent() else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push(e.path());
                }
            } else if name.ends_with(".cs") && files.len() < MAX_FILES {
                files.push(e.path());
            }
        }
    }
    files.sort();
    let mut out: Vec<TestCase> = Vec::new();
    for f in files {
        // Cheap pre-filter: most files in a test project still have no tests.
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        if text.contains("Fact") || text.contains("Theory") || text.contains("Test") {
            out.extend(scan_source(&text, &f));
        }
    }
    out.sort_by(|a, b| (&a.class_name, &a.file, a.line).cmp(&(&b.class_name, &b.file, b.line)));
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| seen.insert(c.fully_qualified_name.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(src: &str) -> Vec<String> {
        scan_source(src, Path::new("T.cs"))
            .into_iter()
            .map(|c| format!("{}@{}", c.fully_qualified_name, c.line))
            .collect()
    }

    #[test]
    fn xunit_file_scoped_namespace() {
        let src = r#"using Xunit;
namespace My.Tests;

public class CalcTests(ITestOutputHelper o) : Base(o)
{
    // [Fact] public void Commented() {}
    [Fact]
    public void Adds() { var s = "[Fact] void No() {"; }

    [Theory, Trait("a", "b")]
    [InlineData(1, new[] { 1, 2 })]
    [InlineData(2,
        new[] { 3 })]
    public async Task Multiplies<T>(int x, int[] y) => await Task.CompletedTask;

    [Fact(Skip = "later")] public void Inline() { }

    public void NotATest() { var a = b[0]; Helper(); }

    public class Nested
    {
        [Xunit.FactAttribute]
        public void Deep() { }
    }
}
"#;
        assert_eq!(
            names(src),
            [
                "My.Tests.CalcTests.Adds@8",
                "My.Tests.CalcTests.Multiplies@14",
                "My.Tests.CalcTests.Inline@16",
                "My.Tests.CalcTests+Nested.Deep@23",
            ]
        );
    }

    #[test]
    fn nunit_mstest_block_namespaces_and_abstract() {
        let src = r#"
namespace A
{
    namespace B
    {
        [TestFixture]
        public class N
        {
            [Test] public void One() { }
            [TestCase(1)]
            [TestCase(2)]
            public void Two(int x) { }
            [SetUp] public void Setup() { }
        }
        public abstract class Shared<T> where T : class
        {
            [TestMethod] public void Inherited() { }
        }
        [TestClass]
        public sealed class M : Shared<string>
        {
            [TestMethod]
            public void Three() { }
        }
    }
}
"#;
        assert_eq!(
            names(src),
            ["A.B.N.One@9", "A.B.N.Two@12", "A.B.M.Three@23"]
        );
    }
}

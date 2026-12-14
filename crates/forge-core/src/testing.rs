//! Test discovery and execution with `dotnet test` (project brief section 9).
//!
//! Results come from TRX files written by the TRX logger into a temporary
//! results directory and parsed here, not from scraping console output. The
//! console output is still streamed so the UI can show it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};

use crate::build::{BuildError, Canceller, process_env};
use crate::discovery::{CandidateKind, discover};
use crate::proc_tree::{self, Running};
use crate::project::read_project_static;

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

/// A test project found in the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestProject {
    /// Project file.
    pub path: PathBuf,
    /// File stem, usually the assembly name.
    pub name: String,
    /// Frameworks detected from package references: `xunit`, `nunit`, `mstest`.
    pub frameworks: Vec<String>,
}

fn framework_of(package: &str) -> Option<&'static str> {
    let p = package.to_ascii_lowercase();
    if p == "xunit" || p.starts_with("xunit.") || p == "xunit.v3" || p.starts_with("xunit.v3.") {
        Some("xunit")
    } else if p == "nunit" || p.starts_with("nunit.") || p == "nunit3testadapter" {
        Some("nunit")
    } else if p == "mstest"
        || p.starts_with("mstest.")
        || p == "microsoft.visualstudio.testplatform.testframework"
    {
        Some("mstest")
    } else {
        None
    }
}

/// Whether `project` is a test project: it references `Microsoft.NET.Test.Sdk`
/// or sets `IsTestProject` to true. `None` if not, or if it cannot be read.
pub fn detect_test_project(project: &Path) -> Option<TestProject> {
    let info = read_project_static(project).ok()?;
    let has_sdk = info
        .package_references
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case("Microsoft.NET.Test.Sdk"));
    let text = std::fs::read_to_string(project)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let flagged = text.contains("<istestproject>true</istestproject>");
    let explicitly_not = text.contains("<istestproject>false</istestproject>");
    if !(has_sdk || flagged) || (explicitly_not && !flagged) {
        return None;
    }
    let mut frameworks: Vec<String> = Vec::new();
    for p in &info.package_references {
        if let Some(f) = framework_of(&p.name)
            && !frameworks.iter().any(|x| x == f)
        {
            frameworks.push(f.to_string());
        }
    }
    Some(TestProject {
        name: project
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        path: project.to_path_buf(),
        frameworks,
    })
}

/// Find test projects under `root`, sorted by path.
pub fn discover_test_projects(root: &Path) -> Vec<TestProject> {
    discover(root)
        .into_iter()
        .filter(|c| c.kind == CandidateKind::Project)
        .filter_map(|c| detect_test_project(&c.path))
        .collect()
}

// ---------------------------------------------------------------------------
// TRX parsing
// ---------------------------------------------------------------------------

/// Outcome of one test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TestOutcome {
    /// Passed.
    Passed,
    /// Failed (or errored / timed out / aborted).
    Failed,
    /// Skipped, not executed or inconclusive.
    Skipped,
}

/// One executed test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    /// Display name (includes theory arguments).
    pub name: String,
    /// `Namespace.Class.Method`, usable in `--filter FullyQualifiedName=`.
    pub fully_qualified_name: String,
    /// Assembly file stem the test lives in (from the TRX `storage`).
    pub assembly: String,
    /// Outcome.
    pub outcome: TestOutcome,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Failure message.
    pub message: Option<String>,
    /// Failure stack trace.
    pub stack_trace: Option<String>,
    /// Captured standard output.
    pub std_out: Option<String>,
}

/// `hh:mm:ss.fffffff` to milliseconds.
fn parse_duration_ms(s: &str) -> u64 {
    let mut secs = 0f64;
    for part in s.trim().split(':') {
        secs = secs * 60.0 + part.parse::<f64>().unwrap_or(0.0);
    }
    (secs * 1000.0).round() as u64
}

fn outcome_of(s: &str) -> TestOutcome {
    match s {
        "Passed" => TestOutcome::Passed,
        "Failed" | "Error" | "Timeout" | "Aborted" => TestOutcome::Failed,
        _ => TestOutcome::Skipped,
    }
}

fn xattr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .and_then(|a| {
            a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()
                .map(|v| v.into_owned())
        })
}

#[derive(Default)]
struct Definition {
    class_name: String,
    method: String,
    assembly: String,
}

struct RawResult {
    test_id: String,
    name: String,
    outcome: TestOutcome,
    duration_ms: u64,
    message: Option<String>,
    stack_trace: Option<String>,
    std_out: Option<String>,
}

/// Parse a TRX document into results. Tests that have no definition keep
/// their display name as the fully qualified name.
pub fn parse_trx(xml: &str) -> Result<Vec<TestResult>, String> {
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let mut reader = Reader::from_str(xml);
    let mut defs: std::collections::HashMap<String, Definition> = Default::default();
    let mut raws: Vec<RawResult> = Vec::new();
    let mut cur_def: Option<(String, Definition)> = None;
    let mut cur: Option<RawResult> = None;
    // Which text element is being read: Message, StackTrace or StdOut.
    let mut text_into: Option<&'static str> = None;
    let mut buf = String::new();

    loop {
        let ev = reader.read_event().map_err(|e| e.to_string())?;
        match &ev {
            Event::Start(e) | Event::Empty(e) => {
                let is_start = matches!(ev, Event::Start(_));
                match e.local_name().as_ref() {
                    "UnitTest" => {
                        if let Some(id) = xattr(e, "id") {
                            let d = Definition::default();
                            if is_start {
                                cur_def = Some((id, d));
                            } else {
                                defs.insert(id, d);
                            }
                        }
                    }
                    "TestMethod" => {
                        if let Some((_, d)) = cur_def.as_mut() {
                            d.class_name = xattr(e, "className").unwrap_or_default();
                            d.method = xattr(e, "name").unwrap_or_default();
                            // `className` may carry ", Assembly, Version=..."
                            if let Some((c, _)) = d.class_name.clone().split_once(',') {
                                d.class_name = c.to_string();
                            }
                            // `codeBase` keeps the real casing (`storage` is lower-cased).
                            if let Some(a) = xattr(e, "codeBase") {
                                d.assembly = file_stem(&a);
                            }
                        }
                    }
                    "UnitTestResult" => {
                        let r = RawResult {
                            test_id: xattr(e, "testId").unwrap_or_default(),
                            name: xattr(e, "testName").unwrap_or_default(),
                            outcome: outcome_of(&xattr(e, "outcome").unwrap_or_default()),
                            duration_ms: parse_duration_ms(
                                &xattr(e, "duration").unwrap_or_default(),
                            ),
                            message: None,
                            stack_trace: None,
                            std_out: None,
                        };
                        if is_start {
                            cur = Some(r);
                        } else {
                            raws.push(r);
                        }
                    }
                    "Message" if cur.is_some() && is_start => {
                        text_into = Some("Message");
                        buf.clear();
                    }
                    "StackTrace" if cur.is_some() && is_start => {
                        text_into = Some("StackTrace");
                        buf.clear();
                    }
                    "StdOut" if cur.is_some() && is_start => {
                        text_into = Some("StdOut");
                        buf.clear();
                    }
                    _ => {}
                }
                // `storage` is on UnitTest.
                if e.local_name().as_ref() == "UnitTest"
                    && let Some(s) = xattr(e, "storage")
                    && let Some((_, d)) = cur_def.as_mut()
                {
                    d.assembly = file_stem(&s);
                }
            }
            Event::Text(t) if text_into.is_some() => buf.push_str(&t.xml10_content()),
            Event::CData(t) if text_into.is_some() => buf.push_str(&t.xml10_content()),
            Event::GeneralRef(r) if text_into.is_some() => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    buf.push(c);
                } else {
                    match r.as_ref() {
                        "lt" => buf.push('<'),
                        "gt" => buf.push('>'),
                        "amp" => buf.push('&'),
                        "quot" => buf.push('"'),
                        "apos" => buf.push('\''),
                        _ => {}
                    }
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                "UnitTest" => {
                    if let Some((id, d)) = cur_def.take() {
                        defs.insert(id, d);
                    }
                }
                "UnitTestResult" => {
                    if let Some(r) = cur.take() {
                        raws.push(r);
                    }
                }
                "Message" | "StackTrace" | "StdOut" => {
                    if let (Some(which), Some(r)) = (text_into.take(), cur.as_mut()) {
                        let v = std::mem::take(&mut buf);
                        let v = (!v.trim().is_empty()).then_some(v);
                        match which {
                            "Message" => r.message = v,
                            "StackTrace" => r.stack_trace = v,
                            _ => r.std_out = v,
                        }
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(raws
        .into_iter()
        .map(|r| {
            let d = defs.get(&r.test_id);
            let fqn = match d {
                Some(d) if !d.method.is_empty() => {
                    if d.class_name.is_empty() {
                        d.method.clone()
                    } else {
                        format!("{}.{}", d.class_name, d.method)
                    }
                }
                _ => r.name.clone(),
            };
            TestResult {
                name: r.name,
                fully_qualified_name: fqn,
                assembly: d.map(|d| d.assembly.clone()).unwrap_or_default(),
                outcome: r.outcome,
                duration_ms: r.duration_ms,
                message: r.message,
                stack_trace: r.stack_trace,
                std_out: r.std_out,
            }
        })
        .collect())
}

fn file_stem(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.strip_suffix(".dll")
        .or_else(|| name.strip_suffix(".exe"))
        .unwrap_or(name)
        .to_string()
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

/// A request to run tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestRequest {
    /// `.sln`, `.slnx` or a test project file.
    pub target: PathBuf,
    /// Build configuration.
    pub configuration: String,
    /// `FullyQualifiedName` of a single test, or a class / namespace prefix ending in `.`.
    pub filter: Option<String>,
}

/// Escape characters that are special in a `dotnet test --filter` value.
pub fn escape_filter_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '(' | ')' | '&' | '|' | '=' | '!' | '~') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `dotnet` arguments for `request`, writing TRX files into `results_dir`.
/// Per-project TRX names are left to the logger so a solution run does not
/// have its projects overwrite each other.
pub fn test_args(request: &TestRequest, results_dir: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![
        "test".into(),
        request.target.clone().into_os_string(),
        "-c".into(),
        request.configuration.clone().into(),
        "--logger".into(),
        "trx".into(),
        // Per-test "Passed Name [n ms]" lines on the console, parsed by the UI
        // for live progress; the TRX stays the authoritative result.
        "--logger".into(),
        "console;verbosity=normal".into(),
        "--results-directory".into(),
        results_dir.as_os_str().to_owned(),
        "--nologo".into(),
        "-nodeReuse:false".into(),
    ];
    if let Some(f) = &request.filter {
        a.push("--filter".into());
        // A trailing dot is a class / namespace prefix: match by "contains".
        let op = if f.ends_with('.') { '~' } else { '=' };
        a.push(format!("FullyQualifiedName{op}{}", escape_filter_value(f)).into());
    }
    a
}

/// Something streamed from a test run.
#[derive(Debug, Clone)]
pub enum TestEvent {
    /// One stdout/stderr line.
    Output(String),
    /// The run ended. Always the last event.
    Finished(TestRunOutcome),
}

/// Final result of a test run.
#[derive(Debug, Clone)]
pub struct TestRunOutcome {
    /// Process exit code (`None` if killed).
    pub exit_code: Option<i32>,
    /// Cancelled by the user.
    pub cancelled: bool,
    /// Wall-clock duration.
    pub duration: Duration,
    /// Parsed results from every TRX file.
    pub results: Vec<TestResult>,
    /// Problems reading TRX files.
    pub errors: Vec<String>,
}

/// A running `dotnet test`.
pub struct TestHandle {
    running: Running,
    events: Receiver<TestEvent>,
}

impl TestHandle {
    /// Receiver of events; ends with `Finished`.
    pub fn events(&self) -> &Receiver<TestEvent> {
        &self.events
    }
    /// Kill the whole process tree.
    pub fn cancel(&self) {
        self.running.kill();
    }
    /// A [`Canceller`] usable from another thread.
    pub fn canceller(&self) -> Canceller {
        Canceller(self.running.clone())
    }
}

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Parse every `*.trx` in `dir`.
pub fn read_results_dir(dir: &Path) -> (Vec<TestResult>, Vec<String>) {
    let mut results = Vec::new();
    let mut errors = Vec::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("trx")))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    for f in files {
        match std::fs::read(&f) {
            Ok(b) => match parse_trx(&String::from_utf8_lossy(&b)) {
                Ok(mut r) => results.append(&mut r),
                Err(e) => errors.push(format!("{}: {e}", f.display())),
            },
            Err(e) => errors.push(format!("{}: {e}", f.display())),
        }
    }
    (results, errors)
}

/// Start `dotnet test`. Console output streams on the handle's events and the
/// TRX results arrive with the final event.
pub fn start_tests(request: &TestRequest) -> Result<TestHandle, BuildError> {
    let dir = std::env::temp_dir().join(format!(
        "forge-test-{}-{}",
        std::process::id(),
        TEST_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).map_err(BuildError::ArtifactDir)?;
    let mut cmd = Command::new("dotnet");
    cmd.args(test_args(request, &dir)).envs(process_env());
    if let Some(d) = request
        .target
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
    {
        cmd.current_dir(d);
    }
    let (tx, rx) = mpsc::channel();
    let tx_line = Mutex::new(tx.clone());
    let started = Instant::now();
    let on_line = move |text: String| {
        let _ = tx_line
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(TestEvent::Output(text));
    };
    let results_dir = Arc::new(dir);
    let on_exit = move |code: Option<i32>, cancelled: bool| {
        let (results, errors) = read_results_dir(&results_dir);
        let _ = std::fs::remove_dir_all(&*results_dir);
        let _ = tx.send(TestEvent::Finished(TestRunOutcome {
            exit_code: code,
            cancelled,
            duration: started.elapsed(),
            results,
            errors,
        }));
    };
    let running = proc_tree::spawn_streaming(&mut cmd, on_line, on_exit)?;
    Ok(TestHandle {
        running,
        events: rx,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRX: &str = include_str!("../tests/fixtures/sample.trx");

    #[test]
    fn parses_trx_results() {
        let r = parse_trx(TRX).unwrap();
        assert_eq!(r.len(), 3);
        let pass = &r[0];
        assert_eq!(pass.name, "Add_Works");
        assert_eq!(pass.fully_qualified_name, "Calc.Tests.MathTests.Add_Works");
        assert_eq!(pass.assembly, "Calc.Tests");
        assert_eq!(pass.outcome, TestOutcome::Passed);
        assert_eq!(pass.duration_ms, 1);
        let fail = &r[1];
        assert_eq!(fail.outcome, TestOutcome::Failed);
        assert_eq!(fail.duration_ms, 1500);
        assert!(
            fail.message
                .as_deref()
                .unwrap()
                .contains("Expected: 5 <and> 4")
        );
        assert!(
            fail.stack_trace
                .as_deref()
                .unwrap()
                .contains("MathTests.cs:line 21")
        );
        assert_eq!(r[2].outcome, TestOutcome::Skipped);
        assert_eq!(r[2].fully_qualified_name, "Calc.Tests.MathTests.Ignored");
    }

    #[test]
    fn duration_formats() {
        assert_eq!(parse_duration_ms("00:00:00.0012345"), 1);
        assert_eq!(parse_duration_ms("00:01:02.5"), 62_500);
        assert_eq!(parse_duration_ms(""), 0);
    }

    #[test]
    fn filter_escaping_and_args() {
        assert_eq!(escape_filter_value("A.B.M(x)"), "A.B.M\\(x\\)");
        let req = TestRequest {
            target: PathBuf::from("t.csproj"),
            configuration: "Debug".into(),
            filter: Some("A.B.M".into()),
        };
        let a: Vec<String> = test_args(&req, Path::new("res"))
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(a.windows(2).any(|w| w == ["--logger", "trx"]));
        assert!(
            a.windows(2)
                .any(|w| w == ["--logger", "console;verbosity=normal"])
        );
        assert!(
            a.windows(2)
                .any(|w| w == ["--filter", "FullyQualifiedName=A.B.M"])
        );
        assert!(a.windows(2).any(|w| w == ["--results-directory", "res"]));
    }

    fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn detects_test_projects() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        write(
            r,
            "T/T.csproj",
            r#"<Project Sdk="Microsoft.NET.Sdk"><ItemGroup>
<PackageReference Include="Microsoft.NET.Test.Sdk" Version="17.0.0" />
<PackageReference Include="xunit" Version="2.9.0" />
<PackageReference Include="xunit.runner.visualstudio" Version="2.8.0" /></ItemGroup></Project>"#,
        );
        write(
            r,
            "N/N.csproj",
            r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><IsTestProject>true</IsTestProject></PropertyGroup>
<ItemGroup><PackageReference Include="NUnit" Version="4.0.0" /></ItemGroup></Project>"#,
        );
        write(
            r,
            "App/App.csproj",
            r#"<Project Sdk="Microsoft.NET.Sdk"><ItemGroup><PackageReference Include="Newtonsoft.Json" Version="13.0.0" /></ItemGroup></Project>"#,
        );
        write(
            r,
            "bin/Skipped.csproj",
            r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><IsTestProject>true</IsTestProject></PropertyGroup></Project>"#,
        );
        let found = discover_test_projects(r);
        let names: Vec<_> = found.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["N", "T"]);
        assert_eq!(found[0].frameworks, ["nunit"]);
        assert_eq!(found[1].frameworks, ["xunit"]);
    }
}

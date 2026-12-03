//! NuGet package management (SLICE-13) over the .NET CLI: `dotnet list/add/
//! remove package`. Package search talks to nuget.org's v3 API through the
//! system `curl` (Windows 10+, macOS and most Linux ship it), because the
//! crate deliberately has no HTTP client dependency.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::toolchain::DOTNET_ENV;

const LIST_TIMEOUT: Duration = Duration::from_secs(120);
const CHANGE_TIMEOUT: Duration = Duration::from_secs(300);
const HTTP_TIMEOUT_SECS: &str = "20";

/// Service index published by nuget.org.
pub const SERVICE_INDEX: &str = "https://api.nuget.org/v3/index.json";
const DEFAULT_SEARCH: &str = "https://azuresearch-usnc.nuget.org/query";
const DEFAULT_FLAT: &str = "https://api.nuget.org/v3-flatcontainer/";

/// Run a command with a timeout; returns (success, stdout + stderr).
fn run_capture(
    mut cmd: Command,
    what: &str,
    timeout: Duration,
) -> Result<(bool, String, String), String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("{what} is not installed (or not on PATH)")
        } else {
            format!("could not start {what}: {e}")
        }
    })?;
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    let out_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        b
    });
    let err_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        b
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{what} timed out after {}s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(format!("{what}: {e}")),
        }
    };
    let so = String::from_utf8_lossy(&out_t.join().unwrap_or_default()).into_owned();
    let se = String::from_utf8_lossy(&err_t.join().unwrap_or_default()).into_owned();
    Ok((status.success(), so, se))
}

/// Run `dotnet args` in `cwd` with a timeout. Ok = combined output on
/// success; Err = combined output (or the spawn / timeout message) on failure.
pub fn run_dotnet(args: &[&str], cwd: Option<&Path>, timeout: Duration) -> Result<String, String> {
    let mut cmd = Command::new("dotnet");
    cmd.args(args).envs(DOTNET_ENV);
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    let (ok, so, se) = run_capture(cmd, "dotnet", timeout)?;
    let combined = format!(
        "{}{}",
        so.trim_end(),
        if se.trim().is_empty() {
            String::new()
        } else {
            format!("\n{}", se.trim_end())
        }
    );
    if ok {
        Ok(combined)
    } else {
        Err(format!(
            "dotnet {} failed:\n{}",
            args.first().unwrap_or(&""),
            combined
        ))
    }
}

// ---------------------------------------------------------------------------
// Installed packages
// ---------------------------------------------------------------------------

/// A top-level package reference of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPackage {
    /// Package id.
    pub id: String,
    /// Version requested in the project file.
    pub requested: String,
    /// Version restore resolved, if restored.
    pub resolved: Option<String>,
    /// Latest version, only when newer than resolved (from `--outdated`).
    pub latest: Option<String>,
    /// Target frameworks that reference it.
    pub frameworks: Vec<String>,
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

/// Parse `dotnet list <proj> package --format json` into top-level packages,
/// merged across target frameworks. Tolerates leading non-JSON lines.
pub fn parse_list_package(text: &str) -> Result<Vec<InstalledPackage>, String> {
    let start = text
        .find('{')
        .ok_or("dotnet list package returned no JSON")?;
    let v: Value = serde_json::from_str(&text[start..])
        .map_err(|e| format!("invalid JSON from dotnet list package: {e}"))?;
    let mut by_id: BTreeMap<String, InstalledPackage> = BTreeMap::new();
    for proj in v
        .get("projects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for fw in proj
            .get("frameworks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let fw_name = s(fw, "framework").unwrap_or_default();
            for p in fw
                .get("topLevelPackages")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(id) = s(p, "id") else { continue };
                let e = by_id
                    .entry(id.to_ascii_lowercase())
                    .or_insert_with(|| InstalledPackage {
                        id: id.clone(),
                        requested: s(p, "requestedVersion").unwrap_or_default(),
                        resolved: s(p, "resolvedVersion"),
                        latest: None,
                        frameworks: Vec::new(),
                    });
                if e.latest.is_none() {
                    e.latest = s(p, "latestVersion");
                }
                if !fw_name.is_empty() && !e.frameworks.contains(&fw_name) {
                    e.frameworks.push(fw_name.clone());
                }
            }
        }
    }
    Ok(by_id.into_values().collect())
}

fn list_json(project: &Path, extra: &[&str]) -> Result<String, String> {
    let p = project.to_string_lossy();
    let mut args = vec!["list", p.as_ref(), "package"];
    args.extend_from_slice(extra);
    args.extend(["--format", "json"]);
    let dir = project.parent();
    match run_dotnet(&args, dir, LIST_TIMEOUT) {
        Ok(t) => Ok(t),
        Err(e) if e.contains("assets file") => {
            // Not restored yet: restore, then retry once.
            run_dotnet(&["restore", p.as_ref()], dir, CHANGE_TIMEOUT)?;
            run_dotnet(&args, dir, LIST_TIMEOUT)
        }
        Err(e) => Err(e),
    }
}

/// Installed packages of `project`, with `latest` filled in where a newer
/// version exists. A failing `--outdated` query (offline) is ignored.
pub fn list_installed(project: &Path) -> Result<Vec<InstalledPackage>, String> {
    let mut pkgs = parse_list_package(&list_json(project, &[])?)?;
    if let Ok(t) = list_json(project, &["--outdated"])
        && let Ok(out) = parse_list_package(&t)
    {
        for p in &mut pkgs {
            p.latest = out
                .iter()
                .find(|o| o.id.eq_ignore_ascii_case(&p.id))
                .and_then(|o| o.latest.clone());
        }
    }
    Ok(pkgs)
}

/// `dotnet add <project> package <id> [--version v] [--source s]` (install or
/// update to that version). Returns the CLI output.
pub fn add_package(
    project: &Path,
    id: &str,
    version: Option<&str>,
    source: Option<&str>,
) -> Result<String, String> {
    let p = project.to_string_lossy();
    let mut args = vec!["add", p.as_ref(), "package", id];
    if let Some(v) = version.filter(|v| !v.is_empty()) {
        args.extend(["--version", v]);
    }
    if let Some(src) = source.filter(|s| !s.is_empty()) {
        args.extend(["--source", src]);
    }
    run_dotnet(&args, project.parent(), CHANGE_TIMEOUT)
}

/// `dotnet remove <project> package <id>`.
pub fn remove_package(project: &Path, id: &str) -> Result<String, String> {
    let p = project.to_string_lossy();
    run_dotnet(
        &["remove", p.as_ref(), "package", id],
        project.parent(),
        CHANGE_TIMEOUT,
    )
}

// ---------------------------------------------------------------------------
// nuget.org search
// ---------------------------------------------------------------------------

/// One search result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    /// Package id.
    pub id: String,
    /// Latest version.
    pub version: String,
    /// Description (may be empty).
    pub description: String,
    /// Authors, joined.
    pub authors: String,
    /// Total downloads.
    pub downloads: u64,
    /// Verified (reserved-prefix) owner.
    pub verified: bool,
    /// Versions known to the search service, oldest first.
    pub versions: Vec<String>,
}

/// Search + flat-container endpoints from a v3 service index.
pub fn parse_service_index(text: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(text).ok()?;
    let res = v.get("resources")?.as_array()?;
    let find = |prefix: &str| {
        res.iter()
            .find(|r| {
                r.get("@type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.starts_with(prefix))
            })
            .and_then(|r| s(r, "@id"))
    };
    Some((find("SearchQueryService")?, find("PackageBaseAddress")?))
}

/// Parse a v3 search (`/query`) response.
pub fn parse_search(text: &str) -> Result<Vec<SearchHit>, String> {
    let v: Value =
        serde_json::from_str(text).map_err(|e| format!("invalid search response: {e}"))?;
    let data = v
        .get("data")
        .and_then(Value::as_array)
        .ok_or("search response has no data")?;
    Ok(data
        .iter()
        .filter_map(|d| {
            let authors = match d.get("authors") {
                Some(Value::Array(a)) => a
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                Some(Value::String(a)) => a.clone(),
                _ => String::new(),
            };
            Some(SearchHit {
                id: s(d, "id")?,
                version: s(d, "version").unwrap_or_default(),
                description: s(d, "description").unwrap_or_default(),
                authors,
                downloads: d.get("totalDownloads").and_then(Value::as_u64).unwrap_or(0),
                verified: d.get("verified").and_then(Value::as_bool).unwrap_or(false),
                versions: d
                    .get("versions")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|x| s(x, "version")).collect())
                    .unwrap_or_default(),
            })
        })
        .collect())
}

/// Parse a flat-container `index.json` (`{"versions": [...]}`), oldest first.
pub fn parse_versions(text: &str) -> Result<Vec<String>, String> {
    let v: Value =
        serde_json::from_str(text).map_err(|e| format!("invalid versions response: {e}"))?;
    Ok(v.get("versions")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default())
}

fn http_get(url: &str) -> Result<String, String> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "-L",
        "--fail",
        "--max-time",
        HTTP_TIMEOUT_SECS,
        "-H",
        "Accept: application/json",
        url,
    ]);
    let (ok, so, se) = run_capture(cmd, "curl", Duration::from_secs(30))?;
    if ok {
        Ok(so)
    } else {
        Err(format!("nuget.org request failed: {}", se.trim()))
    }
}

fn endpoints() -> (String, String) {
    static CACHE: OnceLock<(String, String)> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            http_get(SERVICE_INDEX)
                .ok()
                .and_then(|t| parse_service_index(&t))
                .unwrap_or_else(|| (DEFAULT_SEARCH.to_string(), DEFAULT_FLAT.to_string()))
        })
        .clone()
}

fn encode(q: &str) -> String {
    let mut o = String::new();
    for b in q.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// Search nuget.org.
pub fn search(query: &str, prerelease: bool) -> Result<Vec<SearchHit>, String> {
    let (search, _) = endpoints();
    let url = format!(
        "{search}?q={}&take=30&prerelease={prerelease}&semVerLevel=2.0.0",
        encode(query.trim())
    );
    parse_search(&http_get(&url)?)
}

/// All versions of a package on nuget.org, newest first.
pub fn package_versions(id: &str, prerelease: bool) -> Result<Vec<String>, String> {
    let (_, flat) = endpoints();
    let url = format!(
        "{}{}/index.json",
        if flat.ends_with('/') {
            flat
        } else {
            format!("{flat}/")
        },
        encode(&id.to_ascii_lowercase())
    );
    let mut v = parse_versions(&http_get(&url)?)?;
    if !prerelease {
        v.retain(|x| !x.contains('-'));
    }
    v.reverse();
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"Some banner
{"version":1,"parameters":"","projects":[{"path":"C:\\a\\a.csproj","frameworks":[
 {"framework":"net8.0","topLevelPackages":[
  {"id":"Newtonsoft.Json","requestedVersion":"13.0.1","resolvedVersion":"13.0.1","latestVersion":"13.0.3"},
  {"id":"Serilog","requestedVersion":"[3.0.0, )","resolvedVersion":"3.0.0"}]},
 {"framework":"net9.0","topLevelPackages":[
  {"id":"newtonsoft.json","requestedVersion":"13.0.1","resolvedVersion":"13.0.1"}]}]}]}"#;

    #[test]
    fn parses_list_package_merging_frameworks() {
        let p = parse_list_package(LIST).unwrap();
        assert_eq!(p.len(), 2);
        let nj = p.iter().find(|x| x.id == "Newtonsoft.Json").unwrap();
        assert_eq!(nj.resolved.as_deref(), Some("13.0.1"));
        assert_eq!(nj.latest.as_deref(), Some("13.0.3"));
        assert_eq!(nj.frameworks, ["net8.0", "net9.0"]);
        assert_eq!(p.iter().find(|x| x.id == "Serilog").unwrap().latest, None);
    }

    #[test]
    fn list_package_without_projects_is_empty_and_garbage_errors() {
        assert!(
            parse_list_package(r#"{"version":1,"projects":[]}"#)
                .unwrap()
                .is_empty()
        );
        assert!(parse_list_package("no json here").is_err());
    }

    #[test]
    fn parses_search_response() {
        let t = r#"{"totalHits":2,"data":[
          {"id":"Newtonsoft.Json","version":"13.0.3","description":"Json.NET","authors":["James Newton-King"],
           "totalDownloads":123456,"verified":true,"versions":[{"version":"12.0.1","downloads":1},{"version":"13.0.3","downloads":2}]},
          {"authors":"x"},
          {"id":"Other","version":"1.0.0","authors":"a, b"}]}"#;
        let h = parse_search(t).unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].id, "Newtonsoft.Json");
        assert_eq!(h[0].downloads, 123456);
        assert!(h[0].verified);
        assert_eq!(h[0].versions, ["12.0.1", "13.0.3"]);
        assert_eq!(h[1].authors, "a, b");
        assert!(parse_search("{}").is_err());
    }

    #[test]
    fn parses_service_index_and_versions() {
        let t = r#"{"version":"3.0.0","resources":[
          {"@id":"https://x/query","@type":"SearchQueryService/3.5.0"},
          {"@id":"https://x/flat/","@type":"PackageBaseAddress/3.0.0"}]}"#;
        assert_eq!(
            parse_service_index(t),
            Some(("https://x/query".into(), "https://x/flat/".into()))
        );
        assert_eq!(parse_service_index(r#"{"resources":[]}"#), None);
        assert_eq!(
            parse_versions(r#"{"versions":["1.0.0","2.0.0-beta"]}"#).unwrap(),
            ["1.0.0", "2.0.0-beta"]
        );
    }

    #[test]
    fn url_encoding() {
        assert_eq!(encode("a b&c"), "a%20b%26c");
        assert_eq!(encode("Json.NET"), "Json.NET");
    }
}

//! Solution model: native, read-only parsers for `.sln` (format 12.00) and
//! `.slnx`, producing one unified [`Solution`] tree.
//!
//! Forge never writes, converts or rewrites solution files. Parsing is
//! lenient: unknown sections, unknown project types and missing project files
//! are kept in the model rather than failing the load.
//!
//! References:
//! - `.slnx` schema (`Slnx.xsd`) and docs, microsoft/vs-solutionpersistence:
//!   <https://github.com/microsoft/vs-solutionpersistence/blob/main/src/Microsoft.VisualStudio.SolutionPersistence/Serializer/Xml/Slnx.xsd>
//!   and `docfx/docs/slnx-file-format.md` in the same repository.
//! - Well-known project type GUIDs: `ProjectTypeTable.BuiltInTypes.cs` in
//!   microsoft/vs-solutionpersistence (MIT).

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};

/// Type GUID that marks a solution folder in a `.sln` file.
pub const SOLUTION_FOLDER_GUID: &str = "{2150E333-8FDC-42A3-9474-1A3956D46DE8}";

/// Errors from loading a solution. Malformed content inside a solution is
/// tolerated where possible; only I/O and unreadable XML are errors.
#[derive(Debug, thiserror::Error)]
pub enum SolutionError {
    /// The file could not be read.
    #[error("cannot read solution file {path}: {source}")]
    Io {
        /// The file that failed to read.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
    /// The `.slnx` XML could not be parsed.
    #[error("invalid .slnx XML: {0}")]
    Xml(String),
    /// The file extension is neither `.sln` nor `.slnx`.
    #[error("not a solution file: {0}")]
    UnsupportedExtension(PathBuf),
}

/// What kind of project an entry is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectKind {
    /// C# (`.csproj`).
    CSharp,
    /// Visual Basic (`.vbproj`).
    VisualBasic,
    /// F# (`.fsproj`).
    FSharp,
    /// C++ (`.vcxproj`).
    Cpp,
    /// Shared project (`.shproj`).
    SharedProject,
    /// Database project (`.sqlproj` and similar).
    Database,
    /// Anything else: holds the type GUID if known, otherwise the extension.
    Unknown(String),
}

impl ProjectKind {
    /// Classify by file extension, falling back to the well-known type GUID.
    pub fn detect(path: &str, type_guid: Option<&str>) -> ProjectKind {
        let ext = path
            .rsplit(['/', '\\'])
            .next()
            .and_then(|f| f.rsplit_once('.'))
            .map(|(_, e)| e.to_ascii_lowercase());
        if let Some(kind) = ext.as_deref().and_then(Self::from_extension) {
            return kind;
        }
        if let Some(guid) = type_guid {
            let guid = normalize_guid(guid);
            if let Some(kind) = Self::from_type_guid(&guid) {
                return kind;
            }
            return ProjectKind::Unknown(guid);
        }
        ProjectKind::Unknown(ext.map(|e| format!(".{e}")).unwrap_or_default())
    }

    /// Classify by extension (without the dot, lowercase).
    pub fn from_extension(ext: &str) -> Option<ProjectKind> {
        match ext {
            "csproj" => Some(ProjectKind::CSharp),
            "vbproj" => Some(ProjectKind::VisualBasic),
            "fsproj" => Some(ProjectKind::FSharp),
            "vcxproj" | "vcproj" => Some(ProjectKind::Cpp),
            "shproj" => Some(ProjectKind::SharedProject),
            "sqlproj" | "dbproj" => Some(ProjectKind::Database),
            _ => None,
        }
    }

    /// Classify by well-known project type GUID (normalised: braces,
    /// upper case). GUIDs from vs-solutionpersistence `BuiltInTypes`.
    pub fn from_type_guid(guid: &str) -> Option<ProjectKind> {
        match guid {
            "{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}" | "{9A19103F-16F7-4668-BE54-9A1E7A4F7556}" => {
                Some(ProjectKind::CSharp)
            }
            "{F184B08F-C81C-45F6-A57F-5ABD9991F28F}" | "{778DAE3C-4631-46EA-AA77-85C1314464D9}" => {
                Some(ProjectKind::VisualBasic)
            }
            "{F2A71F9B-5D33-465A-A702-920D77279786}" | "{6EC3EE1D-3C4E-46DD-8F32-0CC8E7565705}" => {
                Some(ProjectKind::FSharp)
            }
            "{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}" => Some(ProjectKind::Cpp),
            "{D954291E-2A0B-460D-934E-DC6B0785DB48}" => Some(ProjectKind::SharedProject),
            "{00D1A9C2-B5F0-4AF3-8072-F6C62B433612}" => Some(ProjectKind::Database),
            _ => None,
        }
    }
}

/// A project listed in a solution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEntry {
    /// Display name.
    pub name: String,
    /// Project file path, resolved against the solution directory and using
    /// the platform separator. The file may not exist; see [`Self::exists`].
    pub path: PathBuf,
    /// Project GUID (upper case with braces), when the solution has one.
    pub guid: Option<String>,
    /// Project kind.
    pub kind: ProjectKind,
}

impl ProjectEntry {
    /// Whether the project file exists on disk right now.
    pub fn exists(&self) -> bool {
        self.path.is_file()
    }
}

/// A node in the solution tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SolutionNode {
    /// A solution folder (virtual, not a directory).
    Folder {
        /// Folder name.
        name: String,
        /// Children in file order.
        children: Vec<SolutionNode>,
    },
    /// A project.
    Project(ProjectEntry),
}

/// A `Debug|Any CPU` style pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Configuration {
    /// Build type, e.g. `Debug`.
    pub build_type: String,
    /// Platform, e.g. `Any CPU`. Empty if none was given.
    pub platform: String,
}

impl Configuration {
    fn parse(s: &str) -> Configuration {
        match s.split_once('|') {
            Some((b, p)) => Configuration {
                build_type: b.trim().to_string(),
                platform: p.trim().to_string(),
            },
            None => Configuration {
                build_type: s.trim().to_string(),
                platform: String::new(),
            },
        }
    }
}

/// How one project maps onto one solution configuration (`.sln` only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectConfigMapping {
    /// Project GUID (upper case with braces).
    pub project_guid: String,
    /// The solution configuration this applies to.
    pub solution: Configuration,
    /// The project configuration used (`ActiveCfg`), if listed.
    pub project: Option<Configuration>,
    /// Whether the project is built in this configuration (`Build.0`).
    pub build: bool,
    /// Whether the project is deployed in this configuration (`Deploy.0`).
    pub deploy: bool,
}

/// Solution configurations and platforms.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Configurations {
    /// Solution-level configurations.
    pub solution: Vec<Configuration>,
    /// Per-project mappings (empty for `.slnx`, which uses rules instead).
    pub projects: Vec<ProjectConfigMapping>,
}

/// A parsed solution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Solution {
    /// Path of the solution file.
    pub path: PathBuf,
    /// Top-level nodes.
    pub root: Vec<SolutionNode>,
    /// Configurations.
    pub configurations: Configurations,
}

impl Solution {
    /// Read and parse a `.sln` or `.slnx` file (chosen by extension).
    pub fn load(path: &Path) -> Result<Solution, SolutionError> {
        let bytes = std::fs::read(path).map_err(|source| SolutionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let text = String::from_utf8_lossy(&bytes);
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase());
        match ext.as_deref() {
            Some("sln") => Ok(parse_sln(&text, path)),
            Some("slnx") => parse_slnx(&text, path),
            _ => Err(SolutionError::UnsupportedExtension(path.to_path_buf())),
        }
    }

    /// All projects in the tree, depth first.
    pub fn projects(&self) -> Vec<&ProjectEntry> {
        fn walk<'a>(nodes: &'a [SolutionNode], out: &mut Vec<&'a ProjectEntry>) {
            for n in nodes {
                match n {
                    SolutionNode::Folder { children, .. } => walk(children, out),
                    SolutionNode::Project(p) => out.push(p),
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &mut out);
        out
    }
}

fn normalize_guid(g: &str) -> String {
    let t = g.trim().trim_matches(['{', '}']);
    format!("{{{}}}", t.to_ascii_uppercase())
}

/// Resolve a solution-relative path written with `\` or `/` against the
/// solution directory, using the platform separator. `.` and `..` are
/// resolved lexically (no filesystem access, symlinks are not followed).
fn resolve_path(sln_dir: &Path, rel: &str) -> PathBuf {
    let mut out = sln_dir.to_path_buf();
    // A rooted or drive-prefixed path replaces the base.
    let unified = rel.replace('\\', "/");
    if unified.starts_with('/') || unified.as_bytes().get(1) == Some(&b':') {
        out = PathBuf::new();
        if unified.as_bytes().get(1) == Some(&b':') {
            // Windows drive path such as C:/x; keep as-is on every OS.
            out.push(format!("{}/", &unified[..2]));
        } else {
            out.push("/");
        }
    }
    for part in unified.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.pop();
                }
            }
            p => out.push(p),
        }
    }
    out
}

fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

fn file_stem_of(path: &str) -> String {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    file.rsplit_once('.')
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| file.to_string())
}

struct RawProject {
    type_guid: String,
    name: String,
    path: String,
    guid: String,
}

/// Parse `.sln` text. Never fails: unrecognised lines and sections are
/// ignored.
pub fn parse_sln(text: &str, sln_path: &Path) -> Solution {
    let sln_dir = sln_path.parent().unwrap_or_else(|| Path::new(""));
    let mut raws: Vec<RawProject> = Vec::new();
    let mut nested: HashMap<String, String> = HashMap::new();
    let mut configurations = Configurations::default();
    let mut mappings: Vec<ProjectConfigMapping> = Vec::new();

    let mut section: Option<String> = None;
    for line in strip_bom(text).lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("GlobalSection(") {
            section = rest.split(')').next().map(str::to_string);
            continue;
        }
        if line == "EndGlobalSection" {
            section = None;
            continue;
        }
        if let Some(name) = &section {
            let Some((lhs, rhs)) = line.split_once('=') else {
                continue;
            };
            let (lhs, rhs) = (lhs.trim(), rhs.trim());
            match name.as_str() {
                "NestedProjects" => {
                    nested.insert(normalize_guid(lhs), normalize_guid(rhs));
                }
                "SolutionConfigurationPlatforms" => {
                    let c = Configuration::parse(lhs);
                    if !configurations.solution.contains(&c) {
                        configurations.solution.push(c);
                    }
                }
                "ProjectConfigurationPlatforms" => apply_project_config(&mut mappings, lhs, rhs),
                _ => {}
            }
            continue;
        }
        if line.starts_with("Project(\"") {
            // Project("{type}") = "Name", "path", "{guid}"
            let parts: Vec<&str> = line.split('"').collect();
            if parts.len() >= 8 {
                raws.push(RawProject {
                    type_guid: normalize_guid(parts[1]),
                    name: parts[3].to_string(),
                    path: parts[5].to_string(),
                    guid: normalize_guid(parts[7]),
                });
            }
        }
    }
    configurations.projects = mappings;

    let known: HashSet<&str> = raws.iter().map(|r| r.guid.as_str()).collect();
    let mut children_of: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut top: Vec<usize> = Vec::new();
    for (i, r) in raws.iter().enumerate() {
        match nested.get(&r.guid) {
            Some(parent) if known.contains(parent.as_str()) && *parent != r.guid => {
                children_of.entry(parent.as_str()).or_default().push(i);
            }
            _ => top.push(i),
        }
    }

    fn build(
        idxs: &[usize],
        raws: &[RawProject],
        children_of: &HashMap<&str, Vec<usize>>,
        sln_dir: &Path,
        visiting: &mut HashSet<usize>,
    ) -> Vec<SolutionNode> {
        let mut out = Vec::new();
        for &i in idxs {
            let r = &raws[i];
            if r.type_guid == SOLUTION_FOLDER_GUID {
                // Guard against malformed cycles of nested folders.
                if !visiting.insert(i) {
                    continue;
                }
                let kids = children_of
                    .get(r.guid.as_str())
                    .map(|k| build(k, raws, children_of, sln_dir, visiting))
                    .unwrap_or_default();
                visiting.remove(&i);
                out.push(SolutionNode::Folder {
                    name: r.name.clone(),
                    children: kids,
                });
            } else {
                out.push(SolutionNode::Project(ProjectEntry {
                    name: r.name.clone(),
                    path: resolve_path(sln_dir, &r.path),
                    guid: Some(r.guid.clone()),
                    kind: ProjectKind::detect(&r.path, Some(&r.type_guid)),
                }));
            }
        }
        out
    }

    let mut visiting = HashSet::new();
    let root = build(&top, &raws, &children_of, sln_dir, &mut visiting);
    Solution {
        path: sln_path.to_path_buf(),
        root,
        configurations,
    }
}

/// Handle one `{guid}.Debug|Any CPU.ActiveCfg = Debug|Any CPU` line.
fn apply_project_config(mappings: &mut Vec<ProjectConfigMapping>, lhs: &str, rhs: &str) {
    let Some(end) = lhs.find('}') else { return };
    if !lhs.starts_with('{') {
        return;
    }
    let guid = normalize_guid(&lhs[..=end]);
    let rest = lhs[end + 1..].trim_start_matches('.');
    let (cfg, kind) = if let Some(c) = rest.strip_suffix(".ActiveCfg") {
        (c, "active")
    } else if let Some(c) = rest.strip_suffix(".Build.0") {
        (c, "build")
    } else if let Some(c) = rest.strip_suffix(".Deploy.0") {
        (c, "deploy")
    } else {
        return;
    };
    let solution = Configuration::parse(cfg);
    let idx = mappings
        .iter()
        .position(|m| m.project_guid == guid && m.solution == solution)
        .unwrap_or_else(|| {
            mappings.push(ProjectConfigMapping {
                project_guid: guid.clone(),
                solution: solution.clone(),
                project: None,
                build: false,
                deploy: false,
            });
            mappings.len() - 1
        });
    let m = &mut mappings[idx];
    match kind {
        "active" => m.project = Some(Configuration::parse(rhs)),
        "build" => m.build = true,
        _ => m.deploy = true,
    }
}

fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name.as_bytes())
        .and_then(|a| {
            a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()
                .map(|v| v.into_owned())
        })
}

fn folder_children<'a>(
    nodes: &'a mut Vec<SolutionNode>,
    segs: &[String],
) -> &'a mut Vec<SolutionNode> {
    let Some((first, rest)) = segs.split_first() else {
        return nodes;
    };
    let idx = match nodes
        .iter()
        .position(|n| matches!(n, SolutionNode::Folder { name, .. } if name == first))
    {
        Some(i) => i,
        None => {
            nodes.push(SolutionNode::Folder {
                name: first.clone(),
                children: Vec::new(),
            });
            nodes.len() - 1
        }
    };
    match &mut nodes[idx] {
        SolutionNode::Folder { children, .. } => folder_children(children, rest),
        SolutionNode::Project(_) => unreachable!("index points at a folder"),
    }
}

/// Parse `.slnx` XML text. See the schema reference in the module docs.
pub fn parse_slnx(text: &str, sln_path: &Path) -> Result<Solution, SolutionError> {
    let sln_dir = sln_path.parent().unwrap_or_else(|| Path::new(""));
    let mut reader = Reader::from_str(strip_bom(text));
    reader.config_mut().trim_text(true);

    let mut root: Vec<SolutionNode> = Vec::new();
    let mut current_folder: Vec<String> = Vec::new();
    let mut build_types: Vec<String> = Vec::new();
    let mut platforms: Vec<String> = Vec::new();
    // Names of open elements, to tell `Configurations/BuildType` (a
    // declaration) from `Project/BuildType` (a mapping rule).
    let mut stack: Vec<String> = Vec::new();

    loop {
        let ev = reader
            .read_event()
            .map_err(|e| SolutionError::Xml(e.to_string()))?;
        let (e, is_start, is_empty) = match &ev {
            Event::Start(e) => (Some(e), true, false),
            Event::Empty(e) => (Some(e), false, true),
            Event::End(_) => {
                if let Some(name) = stack.pop() {
                    if name == "Folder" {
                        current_folder.clear();
                    }
                }
                (None, false, false)
            }
            Event::Eof => break,
            _ => (None, false, false),
        };
        let Some(e) = e else { continue };
        let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
        match name.as_str() {
            "Folder" => {
                if let Some(n) = attr(e, "Name") {
                    let segs: Vec<String> = n
                        .split('/')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    folder_children(&mut root, &segs);
                    current_folder = segs;
                }
            }
            "Project" if stack.last().map(String::as_str) != Some("Configurations") => {
                if let Some(p) = attr(e, "Path") {
                    let entry = ProjectEntry {
                        name: attr(e, "DisplayName").unwrap_or_else(|| file_stem_of(&p)),
                        path: resolve_path(sln_dir, &p),
                        guid: None,
                        kind: ProjectKind::detect(&p, attr(e, "Type").as_deref()),
                    };
                    folder_children(&mut root, &current_folder).push(SolutionNode::Project(entry));
                }
            }
            "BuildType" if stack.last().map(String::as_str) == Some("Configurations") => {
                if let Some(n) = attr(e, "Name") {
                    build_types.push(n);
                }
            }
            "Platform" if stack.last().map(String::as_str) == Some("Configurations") => {
                if let Some(n) = attr(e, "Name") {
                    platforms.push(n);
                }
            }
            _ => {}
        }
        if is_start {
            stack.push(name);
        } else if is_empty && name == "Folder" {
            current_folder.clear();
        }
    }

    let mut configurations = Configurations::default();
    for b in &build_types {
        if platforms.is_empty() {
            configurations.solution.push(Configuration {
                build_type: b.clone(),
                platform: String::new(),
            });
        }
        for p in &platforms {
            configurations.solution.push(Configuration {
                build_type: b.clone(),
                platform: p.clone(),
            });
        }
    }
    Ok(Solution {
        path: sln_path.to_path_buf(),
        root,
        configurations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sln_path() -> PathBuf {
        PathBuf::from("base").join("dir").join("x.sln")
    }

    fn only_project(n: &SolutionNode) -> &ProjectEntry {
        match n {
            SolutionNode::Project(p) => p,
            other => panic!("expected project, got {other:?}"),
        }
    }

    const NESTED: &str = "\u{feff}\r\nMicrosoft Visual Studio Solution File, Format Version 12.00\r\n# Visual Studio Version 17\r\n\
Project(\"{2150E333-8FDC-42A3-9474-1A3956D46DE8}\") = \"src\", \"src\", \"{AAAAAAAA-0000-0000-0000-000000000001}\"\r\nEndProject\r\n\
Project(\"{2150E333-8FDC-42A3-9474-1A3956D46DE8}\") = \"libs\", \"libs\", \"{AAAAAAAA-0000-0000-0000-000000000002}\"\r\n\
\tProjectSection(SolutionItems) = preProject\r\n\t\tREADME.md = README.md\r\n\tEndProjectSection\r\nEndProject\r\n\
Project(\"{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}\") = \"App\", \"src\\App\\App.csproj\", \"{BBBBBBBB-0000-0000-0000-000000000001}\"\r\nEndProject\r\n\
Project(\"{F184B08F-C81C-45F6-A57F-5ABD9991F28F}\") = \"Lib\", \"src\\libs\\Lib.vbproj\", \"{bbbbbbbb-0000-0000-0000-000000000002}\"\r\nEndProject\r\n\
Project(\"{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}\") = \"native\", \"native\\native.vcxproj\", \"{BBBBBBBB-0000-0000-0000-000000000003}\"\r\nEndProject\r\n\
Project(\"{D954291E-2A0B-460D-934E-DC6B0785DB48}\") = \"Shared\", \"Shared\\Shared.shproj\", \"{BBBBBBBB-0000-0000-0000-000000000004}\"\r\nEndProject\r\n\
Project(\"{DEADBEEF-0000-0000-0000-000000000000}\") = \"Weird\", \"w\\weird.xyzproj\", \"{BBBBBBBB-0000-0000-0000-000000000005}\"\r\nEndProject\r\n\
Global\r\n\
\tGlobalSection(SolutionConfigurationPlatforms) = preSolution\r\n\t\tDebug|Any CPU = Debug|Any CPU\r\n\t\tRelease|Any CPU = Release|Any CPU\r\n\tEndGlobalSection\r\n\
\tGlobalSection(ProjectConfigurationPlatforms) = postSolution\r\n\
\t\t{BBBBBBBB-0000-0000-0000-000000000001}.Debug|Any CPU.ActiveCfg = Debug|Any CPU\r\n\
\t\t{BBBBBBBB-0000-0000-0000-000000000001}.Debug|Any CPU.Build.0 = Debug|Any CPU\r\n\
\tEndGlobalSection\r\n\
\tGlobalSection(SomethingNew) = whatever\r\n\t\tfoo = bar\r\n\tEndGlobalSection\r\n\
\tGlobalSection(NestedProjects) = preSolution\r\n\
\t\t{BBBBBBBB-0000-0000-0000-000000000001} = {AAAAAAAA-0000-0000-0000-000000000001}\r\n\
\t\t{BBBBBBBB-0000-0000-0000-000000000002} = {AAAAAAAA-0000-0000-0000-000000000002}\r\n\
\t\t{AAAAAAAA-0000-0000-0000-000000000002} = {AAAAAAAA-0000-0000-0000-000000000001}\r\n\
\tEndGlobalSection\r\nEndGlobal\r\n";

    #[test]
    fn sln_nested_bom_crlf() {
        let s = parse_sln(NESTED, &sln_path());
        // Top level: folder "src", then native, shared, weird.
        assert_eq!(s.root.len(), 4);
        let SolutionNode::Folder { name, children } = &s.root[0] else {
            panic!("folder expected")
        };
        assert_eq!(name, "src");
        assert_eq!(children.len(), 2);
        assert_eq!(only_project(&children[1]).name, "App");
        let SolutionNode::Folder {
            name,
            children: kids,
            ..
        } = &children[0]
        else {
            panic!("nested folder expected")
        };
        assert_eq!(name, "libs");
        let lib = only_project(&kids[0]);
        assert_eq!(lib.kind, ProjectKind::VisualBasic);
        assert_eq!(
            lib.guid.as_deref(),
            Some("{BBBBBBBB-0000-0000-0000-000000000002}")
        );
        let expected = PathBuf::from("base")
            .join("dir")
            .join("src")
            .join("libs")
            .join("Lib.vbproj");
        assert_eq!(lib.path, expected);
        assert_eq!(s.projects().len(), 5);
    }

    #[test]
    fn sln_kinds_and_unknown_type() {
        let s = parse_sln(NESTED, &sln_path());
        assert_eq!(only_project(&s.root[1]).kind, ProjectKind::Cpp);
        assert_eq!(only_project(&s.root[2]).kind, ProjectKind::SharedProject);
        assert_eq!(
            only_project(&s.root[3]).kind,
            ProjectKind::Unknown("{DEADBEEF-0000-0000-0000-000000000000}".into())
        );
    }

    #[test]
    fn sln_configurations() {
        let s = parse_sln(NESTED, &sln_path());
        assert_eq!(s.configurations.solution.len(), 2);
        assert_eq!(s.configurations.solution[1].build_type, "Release");
        assert_eq!(s.configurations.solution[0].platform, "Any CPU");
        let m = &s.configurations.projects[0];
        assert!(m.build);
        assert!(!m.deploy);
        assert_eq!(m.project.as_ref().unwrap().build_type, "Debug");
    }

    #[test]
    fn sln_lf_and_empty() {
        let lf = "Microsoft Visual Studio Solution File, Format Version 12.00\nGlobal\nEndGlobal\n";
        let s = parse_sln(lf, &sln_path());
        assert!(s.root.is_empty());
        assert!(s.configurations.solution.is_empty());
        assert!(parse_sln("", &sln_path()).root.is_empty());
    }

    #[test]
    fn sln_missing_project_file_is_kept() {
        let text = "Project(\"{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}\") = \"Gone\", \"nope\\Gone.csproj\", \"{CCCCCCCC-0000-0000-0000-000000000001}\"\nEndProject\n";
        let s = parse_sln(text, &sln_path());
        let p = only_project(&s.root[0]);
        assert!(!p.exists());
        assert_eq!(p.kind, ProjectKind::CSharp);
    }

    #[test]
    fn sln_parent_dir_paths_are_normalised() {
        let text = "Project(\"{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}\") = \"Up\", \"..\\other\\Up.csproj\", \"{CCCCCCCC-0000-0000-0000-000000000001}\"\nEndProject\n";
        let s = parse_sln(text, &sln_path());
        let expected = PathBuf::from("base").join("other").join("Up.csproj");
        assert_eq!(only_project(&s.root[0]).path, expected);
    }

    #[test]
    fn sln_nesting_cycle_does_not_hang() {
        let text = "Project(\"{2150E333-8FDC-42A3-9474-1A3956D46DE8}\") = \"a\", \"a\", \"{A0000000-0000-0000-0000-000000000001}\"\nEndProject\n\
Project(\"{2150E333-8FDC-42A3-9474-1A3956D46DE8}\") = \"b\", \"b\", \"{A0000000-0000-0000-0000-000000000002}\"\nEndProject\n\
Global\nGlobalSection(NestedProjects) = preSolution\n{A0000000-0000-0000-0000-000000000001} = {A0000000-0000-0000-0000-000000000002}\n{A0000000-0000-0000-0000-000000000002} = {A0000000-0000-0000-0000-000000000001}\nEndGlobalSection\nEndGlobal\n";
        // Must terminate; the cyclic folders simply disappear from the tree.
        let _ = parse_sln(text, &sln_path());
    }

    const SLNX: &str = "\u{feff}<Solution>\r\n  <Configurations>\r\n    <BuildType Name=\"Debug\" />\r\n    <BuildType Name=\"Release\" />\r\n    <Platform Name=\"x64\" />\r\n  </Configurations>\r\n\
  <Folder Name=\"/src/libs/\">\r\n    <Project Path=\"src\\libs\\Lib.csproj\" />\r\n    <File Path=\"README.md\" />\r\n  </Folder>\r\n\
  <Folder Name=\"/empty/\" />\r\n\
  <Project Path=\"native/native.vcxproj\" Type=\"{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}\">\r\n    <BuildType Solution=\"Debug|*\" Project=\"Debug\" />\r\n    <Build Solution=\"Release|*\" Project=\"false\" />\r\n  </Project>\r\n\
  <Project Path=\"..\\up\\Up.fsproj\" />\r\n  <Project Path=\"x/y.weirdproj\" />\r\n</Solution>\r\n";

    #[test]
    fn slnx_nested_folders_and_projects() {
        let s = parse_slnx(SLNX, &sln_path()).unwrap();
        let SolutionNode::Folder { name, children } = &s.root[0] else {
            panic!()
        };
        assert_eq!(name, "src");
        let SolutionNode::Folder {
            name,
            children: kids,
            ..
        } = &children[0]
        else {
            panic!()
        };
        assert_eq!(name, "libs");
        let lib = only_project(&kids[0]);
        assert_eq!(lib.name, "Lib");
        assert_eq!(lib.kind, ProjectKind::CSharp);
        assert_eq!(
            lib.path,
            PathBuf::from("base")
                .join("dir")
                .join("src")
                .join("libs")
                .join("Lib.csproj")
        );
        assert!(
            matches!(&s.root[1], SolutionNode::Folder { name, children } if name == "empty" && children.is_empty())
        );
        assert_eq!(only_project(&s.root[2]).kind, ProjectKind::Cpp);
        let up = only_project(&s.root[3]);
        assert_eq!(up.kind, ProjectKind::FSharp);
        assert_eq!(up.path, PathBuf::from("base").join("up").join("Up.fsproj"));
        assert_eq!(
            only_project(&s.root[4]).kind,
            ProjectKind::Unknown(".weirdproj".into())
        );
    }

    #[test]
    fn slnx_configurations() {
        let s = parse_slnx(SLNX, &sln_path()).unwrap();
        // Only the declarations under <Configurations>, not project rules.
        assert_eq!(s.configurations.solution.len(), 2);
        assert_eq!(s.configurations.solution[0].platform, "x64");
    }

    #[test]
    fn slnx_empty_and_invalid() {
        let s = parse_slnx("<Solution />", &sln_path()).unwrap();
        assert!(s.root.is_empty());
        assert!(parse_slnx("<Solution><Project", &sln_path()).is_err());
    }

    #[test]
    fn kind_detection_prefers_extension_then_guid() {
        assert_eq!(
            ProjectKind::detect("a/b.csproj", Some("{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}")),
            ProjectKind::CSharp
        );
        assert_eq!(
            ProjectKind::detect("a/b.proj", Some("{9a19103f-16f7-4668-be54-9a1e7a4f7556}")),
            ProjectKind::CSharp
        );
        assert_eq!(
            ProjectKind::detect("a.sqlproj", None),
            ProjectKind::Database
        );
    }
}

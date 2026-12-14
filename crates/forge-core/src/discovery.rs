//! Find openable solutions and projects inside a folder. Read-only.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Directory names that are never searched.
pub const SKIPPED_DIRS: [&str; 6] = [".git", "bin", "obj", "node_modules", "target", ".vs"];

/// What a discovered file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CandidateKind {
    /// A `.sln` or `.slnx` file.
    Solution,
    /// A `.csproj`, `.vbproj` or `.fsproj` file.
    Project,
}

/// A solution or project file found by [`discover`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Candidate {
    /// Solutions sort before projects.
    pub kind: CandidateKind,
    /// Full path of the file.
    pub path: PathBuf,
}

fn classify(path: &Path) -> Option<CandidateKind> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match ext.as_str() {
        "sln" | "slnx" => Some(CandidateKind::Solution),
        "csproj" | "vbproj" | "fsproj" => Some(CandidateKind::Project),
        _ => None,
    }
}

/// Recursively search `folder` for solutions and projects, skipping
/// [`SKIPPED_DIRS`] and not following symlinks. Results are sorted with
/// solutions first, then by path. Unreadable directories are ignored.
pub fn discover(folder: &Path) -> Vec<Candidate> {
    let mut found = Vec::new();
    let mut pending = vec![(folder.to_path_buf(), crate::checkout::root_inside_repo(folder))];
    while let Some((dir, inside)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            let path = entry.path();
            if ft.is_dir() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.starts_with('.')
                    && !SKIPPED_DIRS.iter().any(|s| name.eq_ignore_ascii_case(s))
                {
                    if let Some(child_inside) = crate::checkout::descend(&path, inside) {
                        pending.push((path, child_inside));
                    }
                }
            } else if ft.is_file()
                && let Some(kind) = classify(&path)
            {
                found.push(Candidate { kind, path });
            }
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "").unwrap();
    }

    #[test]
    fn finds_sorts_and_skips() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(r, "b/b.csproj");
        touch(r, "a/a.fsproj");
        touch(r, "z/deep/z.slnx");
        touch(r, "top.sln");
        touch(r, "c/c.vbproj");
        touch(r, "readme.md");
        touch(r, "bin/x.csproj");
        touch(r, "obj/x.csproj");
        touch(r, "node_modules/p/x.csproj");
        touch(r, "target/x.csproj");
        touch(r, ".git/x.csproj");
        touch(r, ".vs/x.csproj");
        touch(r, "a/bin/skip.csproj");
        let got = discover(r);
        let rel: Vec<String> = got
            .iter()
            .map(|c| {
                c.path
                    .strip_prefix(r)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(
            rel,
            [
                "top.sln",
                "z/deep/z.slnx",
                "a/a.fsproj",
                "b/b.csproj",
                "c/c.vbproj"
            ]
        );
        assert_eq!(got[0].kind, CandidateKind::Solution);
        assert_eq!(got[2].kind, CandidateKind::Project);
    }

    #[test]
    fn missing_folder_is_empty() {
        assert!(discover(Path::new("definitely/not/here")).is_empty());
    }
}

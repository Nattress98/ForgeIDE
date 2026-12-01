//! Parser for `Properties/launchSettings.json`.
//!
//! A plain data API shared by the run command and the debugger: it returns
//! the profiles in file order so a UI can offer a picker. The file is
//! JSON-with-comments in practice, so `//` and `/* */` comments, trailing
//! commas and a BOM are tolerated.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

/// One launch profile.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchProfile {
    /// Profile name (the key in `profiles`).
    pub name: String,
    /// `commandName`: `Project`, `Executable`, `IISExpress`, ...
    pub command_name: Option<String>,
    /// `applicationUrl`, possibly several URLs separated by `;`.
    pub application_url: Option<String>,
    /// `environmentVariables`, in file order.
    pub environment_variables: Vec<(String, String)>,
    /// `commandLineArgs` as one string; see [`split_command_line`].
    pub command_line_args: Option<String>,
    /// `workingDirectory`.
    pub working_directory: Option<String>,
    /// `launchBrowser`.
    pub launch_browser: Option<bool>,
}

/// Why a launch settings file could not be read.
#[derive(Debug, thiserror::Error)]
pub enum LaunchSettingsError {
    /// I/O failure.
    #[error("could not read {path}: {source}")]
    Io {
        /// File.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// Invalid JSON.
    #[error("invalid launchSettings.json: {0}")]
    Json(#[from] serde_json::Error),
}

/// Location of the launch settings for a project file.
pub fn launch_settings_path(project: &Path) -> PathBuf {
    project
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("Properties")
        .join("launchSettings.json")
}

/// Read the profiles for `project`. A missing file yields no profiles.
pub fn read_profiles(project: &Path) -> Result<Vec<LaunchProfile>, LaunchSettingsError> {
    let path = launch_settings_path(project);
    match std::fs::read(&path) {
        Ok(bytes) => parse_launch_settings(&String::from_utf8_lossy(&bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(LaunchSettingsError::Io { path, source }),
    }
}

/// Parse launch settings JSON text.
pub fn parse_launch_settings(text: &str) -> Result<Vec<LaunchProfile>, LaunchSettingsError> {
    // Two passes: the first removes comments, the second then sees commas
    // that were only followed by a comment before the closing brace.
    let clean = clean_json(&clean_json(text));
    let file: File = serde_json::from_str(&clean)?;
    Ok(file.profiles.0)
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    profiles: Profiles,
}

#[derive(Default)]
struct Profiles(Vec<LaunchProfile>);

impl<'de> Deserialize<'de> for Profiles {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Profiles;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of launch profiles")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Profiles, A::Error> {
                let mut out = Vec::new();
                while let Some((name, raw)) = m.next_entry::<String, RawProfile>()? {
                    out.push(LaunchProfile {
                        name,
                        command_name: raw.command_name,
                        application_url: raw.application_url,
                        environment_variables: raw.environment_variables.0,
                        command_line_args: raw.command_line_args,
                        working_directory: raw.working_directory,
                        launch_browser: raw.launch_browser,
                    });
                }
                Ok(Profiles(out))
            }
        }
        d.deserialize_map(V)
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawProfile {
    command_name: Option<String>,
    application_url: Option<String>,
    #[serde(default)]
    environment_variables: EnvVars,
    command_line_args: Option<String>,
    working_directory: Option<String>,
    launch_browser: Option<bool>,
}

#[derive(Default)]
struct EnvVars(Vec<(String, String)>);

impl<'de> Deserialize<'de> for EnvVars {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = EnvVars;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of environment variables")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<EnvVars, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = m.next_entry::<String, serde_json::Value>()? {
                    let v = match v {
                        serde_json::Value::String(s) => s,
                        other => other.to_string(),
                    };
                    out.push((k, v));
                }
                Ok(EnvVars(out))
            }
        }
        d.deserialize_map(V)
    }
}

/// Strip BOM, comments and trailing commas (outside strings).
fn clean_json(text: &str) -> String {
    let chars: Vec<char> = text.trim_start_matches('\u{feff}').chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_str = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 1;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        } else if c == ',' {
            // Drop a comma that is followed (ignoring whitespace) by } or ].
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if !matches!(chars.get(j), Some('}') | Some(']')) {
                out.push(c);
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// Split a `commandLineArgs` string into arguments, honouring double and
/// single quotes (no escapes other than quote grouping).
pub fn split_command_line(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut have = false;
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                have = true;
            }
            None if c.is_whitespace() => {
                if have || !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                    have = false;
                }
            }
            None => cur.push(c),
        }
    }
    if have || !cur.is_empty() {
        args.push(cur);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"﻿{
  // comment
  "$schema": "https://json.schemastore.org/launchsettings.json",
  "profiles": {
    "http": {
      "commandName": "Project",
      "dotnetRunMessages": true,
      "launchBrowser": false,
      "applicationUrl": "http://localhost:5080",
      "environmentVariables": {
        "ASPNETCORE_ENVIRONMENT": "Development", /* inline */
      },
    },
    "Tool": {
      "commandName": "Executable",
      "commandLineArgs": "--name \"a b\" -v",
      "workingDirectory": "C:\\work"
    }
  }
}"#;

    #[test]
    fn parses_profiles_in_order() {
        let p = parse_launch_settings(SAMPLE).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].name, "http");
        assert_eq!(p[0].command_name.as_deref(), Some("Project"));
        assert_eq!(
            p[0].application_url.as_deref(),
            Some("http://localhost:5080")
        );
        assert_eq!(
            p[0].environment_variables,
            vec![(
                "ASPNETCORE_ENVIRONMENT".to_string(),
                "Development".to_string()
            )]
        );
        assert_eq!(p[0].launch_browser, Some(false));
        assert_eq!(p[1].name, "Tool");
        assert_eq!(p[1].working_directory.as_deref(), Some("C:\\work"));
        assert_eq!(
            split_command_line(p[1].command_line_args.as_deref().unwrap()),
            ["--name", "a b", "-v"]
        );
    }

    #[test]
    fn empty_and_missing() {
        assert!(parse_launch_settings("{}").unwrap().is_empty());
        assert!(parse_launch_settings("{ nope").is_err());
        assert!(
            read_profiles(Path::new("/no/such/dir/x.csproj"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn splits_args() {
        assert_eq!(split_command_line("a  'b c' \"\" d"), ["a", "b c", "", "d"]);
        assert!(split_command_line("   ").is_empty());
    }
}

//! .NET user secrets: `<UserSecretsId>` handling in `.csproj` files and the
//! per-user `secrets.json` store, plus copying keys between projects.
//!
//! The csproj edit is a minimal text insertion (no XML re-serialisation) so
//! formatting and line endings are preserved. `secrets.json` is read leniently
//! (BOM, comments, trailing commas) and edited by minimal text insertion.

use std::path::{Path, PathBuf};

use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};

/// A flattened secret (`ConnectionStrings:Default` -> value). Arrays and empty
/// objects are kept whole as leaf values.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Secret {
    pub key: String,
    /// Display form: strings as-is, other JSON values as JSON text.
    pub value: String,
    /// The value as JSON text (for inserting into another secrets.json).
    pub json: String,
    /// The key is a literal top-level key of the file (e.g. `"A:B": ...`), so
    /// it can be replaced in place; nested leaves cannot.
    pub top: bool,
}

/// A project's id and secrets.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectSecrets {
    pub id: Option<String>,
    pub secrets: Vec<Secret>,
}
/// The `<UserSecretsId>` value in csproj text, if present and non-empty.
pub fn read_user_secrets_id(csproj: &str) -> Option<String> {
    let re = Regex::new(r"<UserSecretsId>\s*([^<]*?)\s*</UserSecretsId>").unwrap();
    re.captures(csproj)
        .map(|c| c[1].to_string())
        .filter(|s| !s.is_empty())
}

/// Insert `<UserSecretsId>id</UserSecretsId>` into the first `<PropertyGroup>`
/// (preferring one without a `Condition`), or a new group if there is none.
pub fn insert_user_secrets_id(csproj: &str, id: &str) -> Result<String, String> {
    let nl = if csproj.contains("\r\n") { "\r\n" } else { "\n" };
    let re = Regex::new(r"<PropertyGroup(\s[^>]*)?>").unwrap();
    let open = re
        .captures_iter(csproj)
        .map(|c| c.get(0).unwrap())
        .find(|m| !m.as_str().contains("Condition"))
        .or_else(|| re.find(csproj));
    if let Some(m) = open {
        if m.as_str().ends_with("/>") {
            return Err("empty <PropertyGroup/> in project file".into());
        }
        let line_start = csproj[..m.start()].rfind('\n').map_or(0, |i| i + 1);
        let group_indent: String = csproj[line_start..m.start()]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        // Indent like the following line when it is a child element, else +2.
        let rest = &csproj[m.end()..];
        let child_indent = rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))
            .map(|r| {
                r.chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect::<String>()
            })
            .filter(|i| i.len() > group_indent.len())
            .unwrap_or_else(|| format!("{group_indent}  "));
        let ins = format!("{nl}{child_indent}<UserSecretsId>{id}</UserSecretsId>");
        let mut out = String::with_capacity(csproj.len() + ins.len());
        out.push_str(&csproj[..m.end()]);
        out.push_str(&ins);
        out.push_str(&csproj[m.end()..]);
        return Ok(out);
    }
    let proj = Regex::new(r"<Project(\s[^>]*)?>").unwrap();
    let m = proj
        .find(csproj)
        .filter(|m| !m.as_str().ends_with("/>"))
        .ok_or("no <Project> element in project file")?;
    let ins = format!("{nl}  <PropertyGroup>{nl}    <UserSecretsId>{id}</UserSecretsId>{nl}  </PropertyGroup>");
    Ok(format!("{}{}{}", &csproj[..m.end()], ins, &csproj[m.end()..]))
}

/// A fresh lowercase GUID (v4).
pub fn new_guid() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("random: {e}"))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

/// `secrets.json` under a base directory: `<base>/<id>/secrets.json`.
pub fn secrets_path_under(base: &Path, id: &str) -> PathBuf {
    base.join(id).join("secrets.json")
}

/// Platform secrets path: `%APPDATA%\Microsoft\UserSecrets\<id>\secrets.json`
/// on Windows, `~/.microsoft/usersecrets/<id>/secrets.json` elsewhere.
pub fn secrets_path(id: &str) -> Result<PathBuf, String> {
    let base = if cfg!(windows) {
        let appdata = std::env::var_os("APPDATA").ok_or("%APPDATA% is not set")?;
        PathBuf::from(appdata).join("Microsoft").join("UserSecrets")
    } else {
        let home = std::env::var_os("HOME").ok_or("$HOME is not set")?;
        PathBuf::from(home).join(".microsoft").join("usersecrets")
    };
    Ok(secrets_path_under(&base, id))
}

/// Ensure the project has a `UserSecretsId` (inserting one if needed) and
/// return it.
pub fn ensure_user_secrets_id(csproj: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(csproj).map_err(|e| format!("{}: {e}", csproj.display()))?;
    if let Some(id) = read_user_secrets_id(&text) {
        return Ok(id);
    }
    let id = new_guid()?;
    let updated = insert_user_secrets_id(&text, &id)?;
    std::fs::write(csproj, updated).map_err(|e| format!("{}: {e}", csproj.display()))?;
    Ok(id)
}

fn ensure_file(path: &Path) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if !path.exists() {
        std::fs::write(path, "{}\n").map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Ensure id + secrets file for a project; returns the secrets.json path.
pub fn ensure_secrets_file(csproj: &Path) -> Result<PathBuf, String> {
    ensure_secrets_file_in(csproj, None)
}

fn ensure_secrets_file_in(csproj: &Path, base: Option<&Path>) -> Result<PathBuf, String> {
    let id = ensure_user_secrets_id(csproj)?;
    let path = match base {
        Some(b) => secrets_path_under(b, &id),
        None => secrets_path(&id)?,
    };
    ensure_file(&path)?;
    Ok(path)
}

/// Make lenient (.NET config style) JSON strict: drop a BOM, blank out `//` and
/// `/* */` comments and trailing commas. Byte offsets are preserved.
pub fn sanitize_json(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut it = text.char_indices().peekable();
    let blank = |c: char| " ".repeat(c.len_utf8());
    while let Some((_, c)) = it.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some((_, d)) = it.next() {
                    out.push(d);
                    if d == '\\' {
                        if let Some((_, e)) = it.next() {
                            out.push(e);
                        }
                    } else if d == '"' {
                        break;
                    }
                }
            }
            '/' if matches!(it.peek(), Some((_, '/'))) => {
                out.push_str("  ");
                it.next();
                while let Some(&(_, d)) = it.peek() {
                    if d == '\n' || d == '\r' {
                        break;
                    }
                    out.push_str(&blank(d));
                    it.next();
                }
            }
            '/' if matches!(it.peek(), Some((_, '*'))) => {
                out.push_str("  ");
                it.next();
                while let Some((_, d)) = it.next() {
                    if d == '*' && matches!(it.peek(), Some((_, '/'))) {
                        it.next();
                        out.push_str("  ");
                        break;
                    }
                    out.push_str(&if d == '\n' || d == '\r' { d.to_string() } else { blank(d) });
                }
            }
            _ => out.push(c),
        }
    }
    // Trailing commas: a `,` whose next significant char closes a container.
    let mut bytes = out.into_bytes();
    let mut in_str = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b',' if !in_str => {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'}' || bytes[j] == b']') {
                    bytes[i] = b' ';
                }
            }
            _ => {}
        }
        i += 1;
    }
    String::from_utf8(bytes).unwrap_or_default()
}

fn flatten_into(prefix: &str, v: &Value, top: bool, out: &mut Vec<Secret>) {
    match v {
        Value::Object(m) if !m.is_empty() => {
            for (k, c) in m {
                let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}:{k}") };
                flatten_into(&key, c, prefix.is_empty() && !matches!(c, Value::Object(o) if !o.is_empty()), out);
            }
        }
        _ if prefix.is_empty() => {}
        _ => out.push(Secret {
            key: prefix.to_string(),
            value: match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            },
            json: v.to_string(),
            top,
        }),
    }
}

fn parse_object(text: &str) -> Result<Map<String, Value>, String> {
    let clean = sanitize_json(text);
    if clean.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(&clean) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err("secrets.json is not a JSON object".into()),
        Err(e) => Err(format!("secrets.json is not valid JSON: {e}")),
    }
}

/// Flatten secrets.json text (nested objects and/or flat `A:B` keys; lenient
/// about BOM, comments and trailing commas).
pub fn flatten_secrets(text: &str) -> Result<Vec<Secret>, String> {
    let m = parse_object(text)?;
    let mut out = Vec::new();
    flatten_into("", &Value::Object(m), false, &mut out);
    Ok(out)
}

/// The project's id and secrets (none when it has no id or no file yet).
/// Never modifies the project.
pub fn list_secrets(csproj: &Path) -> Result<ProjectSecrets, String> {
    let text = std::fs::read_to_string(csproj).map_err(|e| format!("{}: {e}", csproj.display()))?;
    let Some(id) = read_user_secrets_id(&text) else {
        return Ok(ProjectSecrets { id: None, secrets: vec![] });
    };
    let path = secrets_path(&id)?;
    let secrets = match std::fs::read_to_string(&path) {
        Ok(t) => flatten_secrets(&t).map_err(|e| format!("{}: {e}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    Ok(ProjectSecrets { id: Some(id), secrets })
}

/// Top-level member of a secrets.json object, as byte spans in sanitized text.
struct Member {
    key: String,
    val_start: usize,
    val_end: usize,
    key_start: usize,
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn string_end(b: &[u8], mut i: usize) -> Result<usize, String> {
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'"' => return Ok(i + 1),
            _ => {}
        }
        i += 1;
    }
    Err("unterminated string".into())
}

fn value_end(b: &[u8], i: usize) -> Result<usize, String> {
    match b.get(i) {
        Some(b'"') => string_end(b, i),
        Some(b'{' | b'[') => {
            let mut depth = 0;
            let mut j = i;
            while j < b.len() {
                match b[j] {
                    b'"' => j = string_end(b, j)? - 1,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Ok(j + 1);
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            Err("unterminated value".into())
        }
        Some(_) => {
            let mut j = i;
            while j < b.len() && !matches!(b[j], b',' | b'}' | b']') && !b[j].is_ascii_whitespace() {
                j += 1;
            }
            Ok(j)
        }
        None => Err("unexpected end".into()),
    }
}

/// (open brace, close brace, members) of the top-level object.
fn top_members(s: &str) -> Result<(usize, usize, Vec<Member>), String> {
    let b = s.as_bytes();
    let open = skip_ws(b, 0);
    if b.get(open) != Some(&b'{') {
        return Err("secrets.json is not a JSON object".into());
    }
    let mut i = open + 1;
    let mut members = vec![];
    loop {
        i = skip_ws(b, i);
        match b.get(i) {
            Some(b'}') => return Ok((open, i, members)),
            Some(b'"') => {
                let key_start = i;
                let ke = string_end(b, i)?;
                let key: String = serde_json::from_str(&s[i..ke]).map_err(|e| e.to_string())?;
                i = skip_ws(b, ke);
                if b.get(i) != Some(&b':') {
                    return Err("expected ':'".into());
                }
                let val_start = skip_ws(b, i + 1);
                let val_end = value_end(b, val_start)?;
                members.push(Member { key, val_start, val_end, key_start });
                i = skip_ws(b, val_end);
                if b.get(i) == Some(&b',') {
                    i += 1;
                }
            }
            _ => return Err("secrets.json is not valid JSON".into()),
        }
    }
}

/// Minimal text edit of a secrets.json buffer: add `"key": value` as a new
/// top-level entry before the final `}` (matching indentation and line
/// endings), or with `replace` swap the value of an existing top-level key.
/// Everything else (comments, formatting, BOM) is left untouched.
pub fn set_entry(text: &str, key: &str, json_value: &str, replace: bool) -> Result<String, String> {
    serde_json::from_str::<Value>(json_value).map_err(|e| format!("invalid value: {e}"))?;
    let clean = sanitize_json(text);
    let skip = text.len() - text.strip_prefix('\u{feff}').unwrap_or(text).len();
    let body = &text[skip..];
    let (open, close, members) = top_members(&clean).map_err(|e| format!("secrets.json is not valid JSON: {e}"))?;
    let eol = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let existing = members.iter().find(|m| m.key.eq_ignore_ascii_case(key));
    let off = |n: usize| n + skip;
    if replace {
        let m = existing.ok_or_else(|| format!("{key} is not a top-level key"))?;
        return Ok(format!("{}{}{}", &text[..off(m.val_start)], json_value, &text[off(m.val_end)..]));
    }
    if existing.is_some() {
        return Err(format!("{key} already exists"));
    }
    let indent = members
        .first()
        .map(|m| {
            let ls = clean[..m.key_start].rfind('\n').map_or(0, |i| i + 1);
            let pre = &clean[ls..m.key_start];
            if pre.trim().is_empty() { pre.to_string() } else { "  ".into() }
        })
        .unwrap_or_else(|| "  ".into());
    let entry = format!("{}: {}", serde_json::to_string(key).map_err(|e| e.to_string())?, json_value);
    let (at, comma) = match members.last() {
        Some(m) => (m.val_end, ","),
        None => (open + 1, ""),
    };
    let tail_nl = clean[at..close].contains('\n');
    Ok(format!(
        "{}{}{}{}{}{}{}",
        &text[..off(at)],
        comma,
        eol,
        indent,
        entry,
        if tail_nl { "" } else { eol },
        &text[off(at)..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CS: &str = "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <TargetFramework>net9.0</TargetFramework>\n  </PropertyGroup>\n</Project>\n";

    #[test]
    fn insert_without_id() {
        let out = insert_user_secrets_id(CS, "abc").unwrap();
        assert_eq!(
            out,
            "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <UserSecretsId>abc</UserSecretsId>\n    <TargetFramework>net9.0</TargetFramework>\n  </PropertyGroup>\n</Project>\n"
        );
        assert_eq!(read_user_secrets_id(&out).as_deref(), Some("abc"));
    }

    #[test]
    fn insert_preserves_crlf() {
        let crlf = CS.replace('\n', "\r\n");
        let out = insert_user_secrets_id(&crlf, "abc").unwrap();
        assert_eq!(out.replace("\r\n", "\n"), insert_user_secrets_id(CS, "abc").unwrap());
        assert!(!out.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn read_existing_id() {
        let t = "<Project><PropertyGroup><UserSecretsId> x-1 </UserSecretsId></PropertyGroup></Project>";
        assert_eq!(read_user_secrets_id(t).as_deref(), Some("x-1"));
        assert_eq!(read_user_secrets_id(CS), None);
    }

    #[test]
    fn ensure_keeps_existing_id_and_file_untouched() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.csproj");
        let t = "<Project><PropertyGroup><UserSecretsId>keep</UserSecretsId></PropertyGroup></Project>";
        std::fs::write(&p, t).unwrap();
        let base = d.path().join("secrets");
        let sp = ensure_secrets_file_in(&p, Some(&base)).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), t);
        assert_eq!(sp, base.join("keep").join("secrets.json"));
        assert_eq!(std::fs::read_to_string(sp).unwrap().trim(), "{}");
    }

    #[test]
    fn guid_shape() {
        let g = new_guid().unwrap();
        assert_eq!(g.len(), 36);
        assert_eq!(g, g.to_lowercase());
        assert_eq!(&g[14..15], "4");
    }

    #[test]
    fn flatten_nested_and_flat() {
        let s = flatten_secrets(r#"{"A":{"B":"1","C":{"D":2}},"X:Y":"z"}"#).unwrap();
        let keys: Vec<_> = s.iter().map(|s| (s.key.as_str(), s.top)).collect();
        assert_eq!(keys, [("A:B", false), ("A:C:D", false), ("X:Y", true)]);
        assert_eq!(s[1].value, "2");
        assert_eq!(s[1].json, "2");
    }

    #[test]
    fn flatten_lenient_bom_comments_trailing_commas() {
        let t = "\u{feff}// header\n{\n  /* c */ \"A:B\": \"x // not a comment\", // tail\n\n  \"N\": { \"M\": [1, 2,], },\n}\n";
        let s = flatten_secrets(t).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].value, "x // not a comment");
        assert_eq!(s[1].key, "N:M");
        assert!(flatten_secrets("\u{feff}").unwrap().is_empty());
        assert!(flatten_secrets("{ nope").is_err());
        assert!(flatten_secrets("[1]").is_err());
    }

    #[test]
    fn set_entry_appends_with_indent_and_comma() {
        let t = "{\n    \"A:B\": \"1\"\n}\n";
        let out = set_entry(t, "C:D", "\"v\"", false).unwrap();
        assert_eq!(out, "{\n    \"A:B\": \"1\",\n    \"C:D\": \"v\"\n}\n");
    }

    #[test]
    fn set_entry_crlf_bom_comments_trailing_comma() {
        let t = "\u{feff}{\r\n  // hi\r\n  \"A\": {\"x\": 1},\r\n}\r\n";
        let out = set_entry(t, "K", "1", false).unwrap();
        assert_eq!(out, "\u{feff}{\r\n  // hi\r\n  \"A\": {\"x\": 1},\r\n  \"K\": 1,\r\n}\r\n");
        assert_eq!(flatten_secrets(&out).unwrap().len(), 2);
    }

    #[test]
    fn set_entry_empty_object() {
        assert_eq!(set_entry("{}", "A", "1", false).unwrap(), "{\n  \"A\": 1\n}");
        assert_eq!(set_entry("{\n}\n", "A", "1", false).unwrap(), "{\n  \"A\": 1\n}\n");
    }

    #[test]
    fn set_entry_replace_and_duplicates() {
        let t = "{\n  \"a:b\": \"old\", // c\n  \"N\": {\"x\": 1}\n}";
        let out = set_entry(t, "A:B", "\"new\"", true).unwrap();
        assert_eq!(out, "{\n  \"a:b\": \"new\", // c\n  \"N\": {\"x\": 1}\n}");
        assert!(set_entry(t, "A:B", "1", false).is_err());
        assert!(set_entry(t, "N:x", "1", true).is_err());
        assert!(set_entry("{ nope", "A", "1", false).is_err());
    }
}
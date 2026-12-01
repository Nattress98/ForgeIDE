//! `file:` URI <-> path conversion with percent-encoding, Windows drive
//! letters and UNC paths. The string-level functions are platform-neutral so
//! they can be tested on every OS.

use std::path::{Path, PathBuf};

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

fn push_encoded(out: &mut String, segment: &str) {
    for &b in segment.as_bytes() {
        if is_unreserved(b) || b == b'/' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn has_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// Convert a path string (Windows or Unix syntax) to a `file:` URI.
///
/// * `C:\a b\c` becomes `file:///C:/a%20b/c`
/// * `\\server\share\x` becomes `file://server/share/x`
/// * `/home/u/x` becomes `file:///home/u/x`
///
/// Verbatim prefixes (`\\?\C:\`, `\\?\UNC\`) are normalised first.
pub fn path_str_to_uri(path: &str) -> String {
    let mut p = path.to_string();
    if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
        p = format!(r"\\{rest}");
    } else if let Some(rest) = p.strip_prefix(r"\\?\") {
        p = rest.to_string();
    }
    let windows = has_drive(&p) || p.starts_with(r"\\") || p.starts_with("//");
    if windows {
        p = p.replace('\\', "/");
    }
    let mut out = String::from("file://");
    if has_drive(&p) {
        out.push('/');
        out.push_str(&p[..2]); // drive letter and colon stay literal
        push_encoded(&mut out, &p[2..]);
    } else if windows {
        // UNC: //server/share/...
        let rest = &p[2..];
        let (host, tail) = rest.split_once('/').unwrap_or((rest, ""));
        push_encoded(&mut out, host);
        out.push('/');
        push_encoded(&mut out, tail);
    } else {
        if !p.starts_with('/') {
            out.push('/');
        }
        push_encoded(&mut out, &p);
    }
    out
}

/// Convert a `file:` URI to a path string: Windows syntax (backslashes) for
/// drive-letter and UNC URIs, Unix syntax otherwise. `None` if the URI is not
/// a `file:` URI or has invalid percent-encoding.
pub fn uri_to_path_str(uri: &str) -> Option<String> {
    let scheme = uri.get(..5).filter(|s| s.eq_ignore_ascii_case("file:"))?;
    let rest = uri[scheme.len()..].strip_prefix("//")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let authority = percent_decode(authority)?;
    let path = percent_decode(path.split(['?', '#']).next().unwrap_or(""))?;
    if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
        return Some(format!(r"\\{}{}", authority, path.replace('/', "\\")));
    }
    let trimmed = path.strip_prefix('/').unwrap_or(&path);
    if has_drive(trimmed) && (trimmed.len() == 2 || trimmed.as_bytes()[2] == b'/') {
        return Some(trimmed.replace('/', "\\"));
    }
    Some(path)
}

/// Convert a filesystem path to a `file:` URI.
pub fn path_to_uri(path: &Path) -> String {
    path_str_to_uri(&dunce::simplified(path).to_string_lossy())
}

/// Convert a `file:` URI to a filesystem path.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    uri_to_path_str(uri).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_drive() {
        let u = path_str_to_uri(r"C:\Users\A B\proj\ü.cs");
        assert_eq!(u, "file:///C:/Users/A%20B/proj/%C3%BC.cs");
        assert_eq!(uri_to_path_str(&u).unwrap(), r"C:\Users\A B\proj\ü.cs");
    }

    #[test]
    fn windows_drive_encoded_colon_and_verbatim() {
        assert_eq!(uri_to_path_str("file:///c%3A/x/y").unwrap(), r"c:\x\y");
        assert_eq!(path_str_to_uri(r"\\?\C:\x"), "file:///C:/x");
    }

    #[test]
    fn unc() {
        let u = path_str_to_uri(r"\\srv\share\a b\c.cs");
        assert_eq!(u, "file://srv/share/a%20b/c.cs");
        assert_eq!(uri_to_path_str(&u).unwrap(), r"\\srv\share\a b\c.cs");
        assert_eq!(path_str_to_uri(r"\\?\UNC\srv\s\f"), "file://srv/s/f");
    }

    #[test]
    fn unix() {
        let p = "/home/u/my proj/#1 100%/a+b.cs";
        let u = path_str_to_uri(p);
        assert_eq!(u, "file:///home/u/my%20proj/%231%20100%25/a%2Bb.cs");
        assert_eq!(uri_to_path_str(&u).unwrap(), p);
    }

    #[test]
    fn rejects_bad() {
        assert!(uri_to_path_str("http://x/y").is_none());
        assert!(uri_to_path_str("file:///a%zz").is_none());
        assert!(uri_to_path_str("file:///a%C3").is_none());
    }

    #[test]
    fn localhost_and_query() {
        assert_eq!(uri_to_path_str("file://localhost/a/b").unwrap(), "/a/b");
        assert_eq!(uri_to_path_str("file:///a/b?x#y").unwrap(), "/a/b");
    }

    #[cfg(windows)]
    #[test]
    fn real_paths_roundtrip() {
        let p = PathBuf::from(r"C:\Temp\sp ace\ü ✓\file.cs");
        assert_eq!(uri_to_path(&path_to_uri(&p)).unwrap(), p);
    }

    #[cfg(unix)]
    #[test]
    fn real_paths_roundtrip() {
        let p = PathBuf::from("/tmp/sp ace/ü ✓/file.cs");
        assert_eq!(uri_to_path(&path_to_uri(&p)).unwrap(), p);
    }
}

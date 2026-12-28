//! Small Python-stdlib equivalents shared by the raw/provenance/JDex ports:
//! `fnmatch.fnmatchcase`, `urllib.parse.urlsplit`/`parse_qsl`/`unquote`,
//! `bytes.splitlines(keepends=True)` and pathlib-style sorting.

use regex::Regex;
use std::path::{Path, PathBuf};

/// `fnmatch.translate` + full match (`fnmatchcase`).
pub fn fnmatchcase(name: &str, pat: &str) -> bool {
    Regex::new(&fnmatch_translate(pat))
        .map(|r| r.is_match(name))
        .unwrap_or(false)
}

pub fn fnmatch_translate(pat: &str) -> String {
    let chars: Vec<char> = pat.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut res = String::from("(?s)^");
    while i < n {
        let c = chars[i];
        i += 1;
        match c {
            '*' => {
                while i < n && chars[i] == '*' {
                    i += 1;
                }
                res.push_str(".*");
            }
            '?' => res.push('.'),
            '[' => {
                let mut j = i;
                if j < n && chars[j] == '!' {
                    j += 1;
                }
                if j < n && chars[j] == ']' {
                    j += 1;
                }
                while j < n && chars[j] != ']' {
                    j += 1;
                }
                if j >= n {
                    res.push_str("\\[");
                } else {
                    let mut stuff: String = chars[i..j].iter().collect();
                    i = j + 1;
                    stuff = stuff.replace('\\', "\\\\");
                    let body = if let Some(rest) = stuff.strip_prefix('!') {
                        format!("^{}", rest.replace('[', "\\[").replace('&', "\\&").replace('~', "\\~"))
                    } else if stuff.starts_with('^') {
                        format!(
                            "\\{}",
                            stuff.replace('[', "\\[").replace('&', "\\&").replace('~', "\\~")
                        )
                    } else {
                        stuff.replace('[', "\\[").replace('&', "\\&").replace('~', "\\~")
                    };
                    if body.is_empty() {
                        res.push_str("(?!)");
                    } else if body == "^" {
                        res.push('.');
                    } else {
                        res.push('[');
                        res.push_str(&body);
                        res.push(']');
                    }
                }
            }
            other => res.push_str(&regex::escape(&other.to_string())),
        }
    }
    res.push('$');
    res
}

/// `urllib.parse.unquote` (UTF-8, errors="replace").
pub fn unquote(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            let h = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("00");
            {
                out.push(u8::from_str_radix(h, 16).unwrap());
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `urllib.parse.parse_qsl(query, keep_blank_values=True)`.
pub fn parse_qsl(query: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for piece in query.split('&') {
        if piece.is_empty() {
            continue;
        }
        let (k, v) = match piece.split_once('=') {
            Some((k, v)) => (k, v),
            None => (piece, ""),
        };
        out.push((unquote(&k.replace('+', " ")), unquote(&v.replace('+', " "))));
    }
    out
}

/// Python 3.13 `urlsplit`: `Err` where Python raises `ValueError`.
pub fn urlsplit(url: &str) -> Result<crate::core::identity::SplitUrl, String> {
    let trimmed: &str = url.trim_start_matches(|c: char| (c as u32) <= 0x20);
    let cleaned: String = trimmed.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let parts = crate::core::identity::urlsplit(&cleaned);
    let nl = &parts.netloc;
    if nl.contains('[') != nl.contains(']') {
        return Err("Invalid IPv6 URL".into());
    }
    if nl.contains('[') && nl.contains(']') {
        let host = nl.split_once('[').map(|x| x.1).unwrap_or("");
        let host = host.split_once(']').map(|x| x.0).unwrap_or(host);
        if let Some(rest) = host.strip_prefix('v') {
            let ok = Regex::new(r"(?i)^[a-f0-9]+\.[a-z0-9\._~!\$&'\(\)\*\+,;=:-]+$").unwrap();
            if !ok.is_match(rest) {
                return Err("IPvFuture address is invalid".into());
            }
        } else {
            let addr = host.split('%').next().unwrap_or("");
            if addr.parse::<std::net::Ipv6Addr>().is_err() {
                return Err(format!("{host:?} does not appear to be an IPv4 or IPv6 address"));
            }
        }
    }
    Ok(parts)
}

/// `bytes.splitlines(keepends=True)`.
pub fn splitlines_keepends(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'\n' => {
                out.push(&data[start..=i]);
                start = i + 1;
            }
            b'\r' => {
                if i + 1 < data.len() && data[i + 1] == b'\n' {
                    i += 1;
                }
                out.push(&data[start..=i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < data.len() {
        out.push(&data[start..]);
    }
    out
}

/// Sort paths the way `sorted()` orders `pathlib.Path` objects (component-wise).
pub fn sort_paths(paths: &mut [PathBuf]) {
    paths.sort_by(|a, b| {
        let ca: Vec<String> = a.iter().map(|c| c.to_string_lossy().into_owned()).collect();
        let cb: Vec<String> = b.iter().map(|c| c.to_string_lossy().into_owned()).collect();
        ca.cmp(&cb)
    });
}

/// `Path.rglob("*")` without following symlinked directories (every entry, unsorted).
pub fn rglob_all(base: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![base.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.filter_map(|e| e.ok()) {
            let p = e.path();
            let is_link = std::fs::symlink_metadata(&p)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false);
            if !is_link && p.is_dir() {
                stack.push(p.clone());
            }
            out.push(p);
        }
    }
    out
}

/// `posixpath.normpath` for a relative POSIX string.
pub fn normpath_str(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let absolute = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let body = parts.join("/");
    if absolute {
        format!("/{body}")
    } else if body.is_empty() {
        ".".into()
    } else {
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnmatch_basics() {
        assert!(fnmatchcase("a.raw.md", "*.raw.md"));
        assert!(!fnmatchcase("a.raw.mdx", "*.raw.md"));
        assert!(fnmatchcase("x/y.raw.blob", "*.raw.blob"));
        assert!(fnmatchcase("ab", "a[!c]"));
        assert!(!fnmatchcase("ac", "a[!c]"));
        assert!(fnmatchcase("a[", "a["));
    }

    #[test]
    fn qsl_and_split() {
        assert_eq!(
            parse_qsl("a=1&&b&c=%41+b"),
            vec![
                ("a".into(), "1".into()),
                ("b".into(), "".into()),
                ("c".into(), "A b".into())
            ]
        );
        assert!(urlsplit("http://[::1/x").is_err());
        assert!(urlsplit("http://[::1]/x").is_ok());
        assert_eq!(normpath_str("a/./b//c"), "a/b/c");
        assert_eq!(
            splitlines_keepends(b"a\r\nb\rc\nd"),
            vec![&b"a\r\n"[..], b"b\r", b"c\n", b"d"]
        );
    }
}

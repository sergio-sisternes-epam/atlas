//! Port of `core/identity.py`: deterministic atlas-id normaliser and URI peel.

#[derive(Debug, Clone, PartialEq)]
pub struct IdentityError(pub String);

impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedPointer {
    pub atlas_id: String,
    pub in_store: String,
    pub fragment: String,
}

/// Minimal `urllib.parse.urlsplit` for `scheme://netloc/path?query#frag`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SplitUrl {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

impl SplitUrl {
    /// `parts.hostname` (lower-cased, userinfo/port stripped).
    pub fn hostname(&self) -> Option<String> {
        let mut host = self.netloc.as_str();
        if let Some(i) = host.rfind('@') {
            host = &host[i + 1..];
        }
        let h = if let Some(rest) = host.strip_prefix('[') {
            rest.split(']').next().unwrap_or("").to_string()
        } else {
            host.split(':').next().unwrap_or("").to_string()
        };
        if h.is_empty() { None } else { Some(h.to_lowercase()) }
    }

    /// `parts.port`; `Err` mirrors Python's ValueError for a bad port.
    pub fn port(&self) -> Result<Option<u32>, String> {
        let mut host = self.netloc.as_str();
        if let Some(i) = host.rfind('@') {
            host = &host[i + 1..];
        }
        let after = if host.starts_with('[') {
            host.split_once(']').map(|(_, r)| r).unwrap_or("")
        } else {
            host
        };
        match after.split_once(':') {
            Some((_, p)) if !p.is_empty() => {
                let n: u32 = p
                    .parse()
                    .map_err(|_| format!("Port could not be cast to integer value as {p:?}"))?;
                if n > 65535 {
                    return Err("Port out of range 0-65535".into());
                }
                Ok(Some(n))
            }
            _ => Ok(None),
        }
    }

    pub fn username(&self) -> Option<String> {
        self.netloc
            .rfind('@')
            .map(|i| self.netloc[..i].split(':').next().unwrap_or("").to_string())
    }
}

pub fn urlsplit(url: &str) -> SplitUrl {
    let mut out = SplitUrl::default();
    let mut rest = url;
    if let Some(i) = url.find(':') {
        let scheme = &url[..i];
        if !scheme.is_empty()
            && scheme.chars().next().unwrap().is_ascii_alphabetic()
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        {
            out.scheme = scheme.to_lowercase();
            rest = &url[i + 1..];
        }
    }
    if let Some(r) = rest.strip_prefix("//") {
        let end = r.find(['/', '?', '#']).unwrap_or(r.len());
        out.netloc = r[..end].to_string();
        rest = &r[end..];
    }
    if let Some(i) = rest.find('#') {
        out.fragment = rest[i + 1..].to_string();
        rest = &rest[..i];
    }
    if let Some(i) = rest.find('?') {
        out.query = rest[i + 1..].to_string();
        rest = &rest[..i];
    }
    out.path = rest.to_string();
    out
}

pub fn normalise(pointer: &str) -> Result<String, IdentityError> {
    parse_pointer(pointer).map(|p| p.atlas_id)
}

pub fn parse_pointer(pointer: &str) -> Result<ParsedPointer, IdentityError> {
    let err = |m: &str| Err(IdentityError(m.to_string()));
    let mut s = pointer.trim_matches([' ', '\t', '\r', '\n']).to_string();
    if s.is_empty() {
        return err("empty pointer");
    }
    let mut fragment = String::new();
    if let Some(r) = s.strip_prefix("atlas://") {
        s = r.to_string();
    }
    let host: String;
    let path: String;
    if !s.contains("://") && s.starts_with("git@") && s[4..].contains(':') {
        let (h, p) = s[4..].split_once(':').unwrap();
        host = h.to_string();
        let mut p = p.to_string();
        if let Some((a, f)) = p.clone().split_once('#') {
            p = a.to_string();
            fragment = f.to_string();
        }
        path = p;
    } else if s.contains("://") {
        let parts = urlsplit(&s);
        let Some(h) = parts.hostname() else {
            return err("URI missing host");
        };
        let port = parts.port().map_err(IdentityError)?;
        host = match port {
            None | Some(80) | Some(443) | Some(22) => h,
            Some(p) => format!("{h}:{p}"),
        };
        path = parts.path.clone();
        if !parts.fragment.is_empty() {
            fragment = parts.fragment.clone();
        }
    } else if s.contains('/') {
        if let Some((a, f)) = s.clone().split_once('#') {
            s = a.to_string();
            fragment = f.to_string();
        }
        let (first, rem) = s.split_once('/').unwrap_or((&s, ""));
        host = first.to_string();
        path = rem.to_string();
    } else {
        return err("unparseable pointer");
    }
    let host = fold_host(&host);
    let (org, repo, extra) = org_repo_rest(&path)?;
    Ok(ParsedPointer {
        atlas_id: format!("{host}/{org}/{repo}"),
        in_store: extra.join("/"),
        fragment,
    })
}

/// The host as [`normalise`] writes it (`www.` dropped, ASCII lower-cased).
pub fn fold_host(host: &str) -> String {
    let mut h = host.trim();
    if h.to_lowercase().starts_with("www.") {
        h = &h[4..];
    }
    h.chars()
        .map(|c| {
            if c.is_ascii_uppercase() {
                c.to_ascii_lowercase()
            } else {
                c
            }
        })
        .collect()
}

fn org_repo_rest(path: &str) -> Result<(String, String, Vec<String>), IdentityError> {
    let mut p = path.trim();
    if let Some(r) = p.strip_prefix('/') {
        p = r;
    }
    if let Some(r) = p.strip_suffix('/') {
        p = r;
    }
    let mut segs: Vec<String> = p.split('/').filter(|s| !s.is_empty()).map(String::from).collect();
    if segs.len() < 2 {
        return Err(IdentityError("need org and repo".into()));
    }
    if segs[1].to_lowercase().ends_with(".git") {
        let repo = segs[1][..segs[1].len() - 4].to_string();
        if repo.is_empty() {
            return Err(IdentityError("need org and repo".into()));
        }
        segs[1] = repo;
    }
    let extra = segs[2..].to_vec();
    Ok((segs[0].clone(), segs[1].clone(), extra))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_common_pointer_forms() {
        for p in [
            "https://github.com/Org/Repo.git",
            "git@github.com:Org/Repo.git",
            "atlas://github.com/Org/Repo",
            "GitHub.com/Org/Repo",
            "ssh://git@www.github.com:22/Org/Repo",
        ] {
            assert_eq!(normalise(p).unwrap(), "github.com/Org/Repo", "{p}");
        }
        let pp = parse_pointer("atlas://github.com/o/r/notes/a.md#frag").unwrap();
        assert_eq!(pp.in_store, "notes/a.md");
        assert_eq!(pp.fragment, "frag");
        assert_eq!(normalise("https://h.example:8443/o/r").unwrap(), "h.example:8443/o/r");
        assert!(normalise("nothing").is_err());
        assert!(normalise("github.com/only").is_err());
    }
}

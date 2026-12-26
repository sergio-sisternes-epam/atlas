//! Port of `scripts/atlas_cli/core/paths.py` plus small helpers that emulate
//! `pathlib` semantics (`Path.resolve()`, `str(Path)`, `relative_to`).

use std::cell::RefCell;
use std::path::{Component, Path, PathBuf};

pub const SCHEMA_NAME: &str = "SCHEMA.json";
pub const CONTRACT_NAME: &str = "CONTRACT.json";
pub const CONTRACT_FILENAMES: [&str; 2] = [SCHEMA_NAME, CONTRACT_NAME];
pub const DEFAULT_STAGING: &str = "staging";
/// `atlas ingest` private workspaces (unpublished bundles); never store content.
pub const INGEST_WORKSPACE_PREFIX: &str = ".atlas-ingest-";
pub const RESERVED: [&str; 2] = ["index.md", "log.md"];
pub const SKIP_DIRS: [&str; 7] = [
    "staging",
    "templates",
    ".atlas-index",
    ".atlas",
    "mesh",
    "schema.d",
    ".git",
];

/// `os.path.normpath`-free lexical clean that matches `pathlib.PurePath`:
/// drops `.` components and duplicate separators, keeps `..`.
pub fn pure(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// `os.path.normpath` (collapses `..` lexically).
pub fn normpath(p: &Path) -> PathBuf {
    let mut parts: Vec<Component> = Vec::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => parts.push(c),
            },
            other => parts.push(other),
        }
    }
    let mut out = PathBuf::new();
    for c in parts {
        out.push(c.as_os_str());
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

pub fn cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// `os.path.expanduser`.
pub fn expanduser(p: &str) -> PathBuf {
    if p == "~" || p.starts_with("~/") {
        if let Some(h) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            let mut b = PathBuf::from(h);
            if p.len() > 2 {
                b.push(&p[2..]);
            }
            return b;
        }
    }
    PathBuf::from(p)
}

/// `Path.resolve()` (non-strict): absolute, symlinks resolved for the
/// existing prefix, the missing tail normalised lexically.
pub fn resolve(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd().join(p)
    };
    if let Ok(c) = std::fs::canonicalize(&abs) {
        return strip_verbatim(c);
    }
    let mut existing = abs.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(c) = std::fs::canonicalize(&existing) {
            let mut out = strip_verbatim(c);
            for t in tail.iter().rev() {
                if t == ".." {
                    out.pop();
                } else if t != "." {
                    out.push(t);
                }
            }
            return out;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
            _ => {
                if existing.ends_with("..") {
                    tail.push("..".into());
                    existing.pop();
                    continue;
                }
                return normpath(&abs);
            }
        }
    }
}

#[cfg(windows)]
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    p
}

#[cfg(not(windows))]
fn strip_verbatim(p: PathBuf) -> PathBuf {
    p
}

/// `str(path)` with forward slashes (what the Python CLI prints on POSIX).
pub fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// `store_root(root)`.
pub fn store_root(root: Option<&str>) -> PathBuf {
    match root {
        Some(r) if !r.is_empty() => resolve(&expanduser(r)),
        _ => resolve(&cwd()),
    }
}

pub fn has_contract_file(root: &Path) -> bool {
    CONTRACT_FILENAMES.iter().any(|n| root.join(n).is_file())
}

thread_local! {
    static MESH_WALKS: RefCell<bool> = const { RefCell::new(false) };
    static MESH_SKIPPED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

pub fn skipping_symlinks() -> bool {
    MESH_WALKS.with(|m| *m.borrow())
}

/// Run `f` with mesh-scope symlink skipping on; returns `f`'s result and the
/// warnings recorded by [`note_skipped_symlink`].
pub fn mesh_walks<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    let prev = MESH_WALKS.with(|m| m.replace(true));
    let prev_skipped = MESH_SKIPPED.with(|m| m.replace(Some(Vec::new())));
    let out = f();
    let skipped = MESH_SKIPPED.with(|m| m.replace(prev_skipped)).unwrap_or_default();
    MESH_WALKS.with(|m| *m.borrow_mut() = prev);
    (out, skipped)
}

pub fn is_symlink_entry(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

pub fn mesh_symlink(p: &Path) -> bool {
    skipping_symlinks() && is_symlink_entry(p)
}

pub fn regular_file(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
}

pub fn regular_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_dir())
        .unwrap_or(false)
}

pub fn leading_symlink(p: &Path) -> Option<PathBuf> {
    let mut acc = PathBuf::new();
    for c in p.components() {
        acc.push(c.as_os_str());
        if matches!(c, Component::Normal(_)) && is_symlink_entry(&acc) {
            return Some(acc);
        }
    }
    None
}

pub fn note_skipped_symlink(p: &Path, kind: &str) {
    let message = format!("warning: mesh scope skipped symlink {kind}: {}", s(p));
    eprintln!("{message}");
    MESH_SKIPPED.with(|m| {
        if let Some(v) = m.borrow_mut().as_mut() {
            v.push(message);
        }
    });
}

pub fn skip_mesh_symlink(p: &Path, kind: &str) -> bool {
    if !skipping_symlinks() {
        return false;
    }
    match leading_symlink(p) {
        Some(link) => {
            note_skipped_symlink(&link, kind);
            true
        }
        None => false,
    }
}

/// `join_under(base, *relatives)`.
pub fn join_under(base: &Path, relatives: &[&str]) -> Option<PathBuf> {
    let mut cur = base.to_path_buf();
    for r in relatives {
        if r.is_empty() {
            continue;
        }
        let part = Path::new(r);
        if part.is_absolute()
            || part.has_root()
            || part
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
        {
            return None;
        }
        for c in part.components() {
            if let Component::Normal(n) = c {
                cur.push(n);
            }
        }
    }
    Some(cur)
}

pub fn has_symlink_component(base: &Path, relatives: &[&str]) -> bool {
    let Some(lexical) = join_under(base, relatives) else {
        return false;
    };
    let Ok(relp) = lexical.strip_prefix(base) else {
        return false;
    };
    let mut acc = base.to_path_buf();
    for c in relp.components() {
        acc.push(c.as_os_str());
        if is_symlink_entry(&acc) {
            return true;
        }
    }
    false
}

pub fn contained_root(project: &Path, relatives: &[&str]) -> Option<PathBuf> {
    let lexical = join_under(project, relatives)?;
    let real_project = std::fs::canonicalize(project).ok()?;
    let mut acc = project.to_path_buf();
    for c in lexical.strip_prefix(project).ok()?.components() {
        acc.push(c.as_os_str());
        if !is_symlink_entry(&acc) {
            continue;
        }
        match std::fs::canonicalize(&acc) {
            Ok(r) if r.starts_with(&real_project) => {}
            _ => return None,
        }
    }
    Some(normpath(&lexical))
}

/// `path.relative_to(base)` as a POSIX string, if `path` is under `base`.
pub fn relative_to(path: &Path, base: &Path) -> Option<String> {
    path.strip_prefix(base).ok().map(|r| {
        let s = r.to_string_lossy().replace('\\', "/");
        if s.is_empty() { ".".to_string() } else { s }
    })
}

/// `rel(root, path)`.
pub fn rel(root: &Path, path: &Path) -> String {
    match relative_to(&resolve(path), &resolve(root)) {
        Some(r) => r,
        None => s(path),
    }
}

fn under_skip(root: &Path, path: &Path, staging_dir: &str) -> bool {
    let Ok(r) = resolve(path).strip_prefix(resolve(root)).map(|p| p.to_path_buf()) else {
        return false;
    };
    match r.components().next() {
        Some(Component::Normal(first)) => {
            let f = first.to_string_lossy();
            SKIP_DIRS.contains(&f.as_ref()) || f == staging_dir
        }
        _ => false,
    }
}

fn contained(root_res: &Path, path: &Path) -> bool {
    resolve(path).starts_with(root_res)
}

/// Sorted top-level directory names (Python `sorted(os.listdir())` order).
pub fn sorted_listdir(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => return Vec::new(),
    };
    names.sort();
    names
}

pub fn walk_tops(root: &Path, staging_dir: &str) -> Vec<PathBuf> {
    if skipping_symlinks() && is_symlink_entry(root) {
        return Vec::new();
    }
    let mut tops: Vec<PathBuf> = sorted_listdir(root)
        .into_iter()
        .filter(|n| !SKIP_DIRS.contains(&n.as_str()) && n != staging_dir)
        .map(|n| root.join(n))
        .collect();
    if skipping_symlinks() {
        tops.retain(|p| !is_symlink_entry(p));
    }
    tops
}

/// `os.walk(root, followlinks=False)` collecting files; `prune` filters
/// subdirectory names per directory (top=true for the walk root).
pub fn walk_files(root: &Path, prune: &mut dyn FnMut(&Path, &str, bool) -> bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack: Vec<(PathBuf, bool)> = vec![(root.to_path_buf(), true)];
    while let Some((dir, top)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut dirs = Vec::new();
        for e in rd.filter_map(|e| e.ok()) {
            let name = e.file_name().to_string_lossy().into_owned();
            let p = dir.join(&name);
            // os.walk classifies with is_dir() (follows links) but does not
            // descend into symlinked directories when followlinks=False.
            let is_dir = std::fs::metadata(&p).map(|m| m.is_dir()).unwrap_or(false);
            if is_dir {
                if prune(&dir, &name, top) && !is_symlink_entry(&p) {
                    dirs.push(p);
                }
            } else {
                found.push(p);
            }
        }
        dirs.sort();
        for d in dirs.into_iter().rev() {
            stack.push((d, false));
        }
    }
    found
}

/// `iter_concept_md(root, staging_dir)`.
pub fn iter_concept_md(root: &Path, staging_dir: &str) -> Vec<PathBuf> {
    if skipping_symlinks() && is_symlink_entry(root) {
        return Vec::new();
    }
    let root_res = resolve(root);
    let mesh = skipping_symlinks();
    let mut found = walk_files(root, &mut |here, name, top| {
        if top && (SKIP_DIRS.contains(&name) || name == staging_dir) {
            return false;
        }
        !(mesh && is_symlink_entry(&here.join(name)))
    });
    found.retain(|p| {
        let n = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        n.ends_with(".md") && !n.ends_with(".raw.md")
    });
    found.sort();
    found
        .into_iter()
        .filter(|p| {
            if mesh && is_symlink_entry(p) {
                return false;
            }
            if !p.is_file() || !contained(&root_res, p) || under_skip(root, p, staging_dir) {
                return false;
            }
            p.file_name().map(|n| n != SCHEMA_NAME).unwrap_or(true)
        })
        .collect()
}

/// `staging_files(root, staging_dir)` (rglob follows Python's ordering after sort).
pub fn staging_files(root: &Path, staging_dir: &str) -> Vec<PathBuf> {
    let st = root.join(staging_dir);
    if !st.is_dir() {
        return Vec::new();
    }
    let mut files: Vec<PathBuf> = walk_files(&st, &mut |_, _, _| true)
        .into_iter()
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_under_rejects_escapes() {
        let b = Path::new("/tmp/x");
        assert_eq!(join_under(b, &["a/b", "", "c"]), Some(PathBuf::from("/tmp/x/a/b/c")));
        assert_eq!(join_under(b, &["../a"]), None);
        assert_eq!(join_under(b, &["/etc"]), None);
    }

    #[test]
    fn normpath_collapses_parent() {
        assert_eq!(normpath(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
        assert_eq!(pure(Path::new("a/./b//c")), PathBuf::from("a/b/c"));
    }
}

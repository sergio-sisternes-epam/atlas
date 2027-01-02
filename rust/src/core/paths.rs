//! Port of `scripts/atlas_cli/core/paths.py` plus small helpers that emulate
//! `pathlib` semantics (`Path.resolve()`, `str(Path)`, `relative_to`).

use std::cell::RefCell;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use crate::core::xref::{self, AliasError, RawCaptures};
use crate::fsx::{Meta, MetadataExt};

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

/// `os.path.expanduser` (`posixpath`): `~` is `$HOME` (even when empty), else
/// the current user's password-database home; `~name` is `name`'s home. A
/// prefix that cannot be expanded (an unknown user) is left unchanged.
#[cfg(unix)]
pub fn expanduser(p: &str) -> PathBuf {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    if !p.starts_with('~') {
        return PathBuf::from(p);
    }
    let i = p[1..].find('/').map_or(p.len(), |j| j + 1);
    let home = if i == 1 {
        std::env::var_os("HOME")
            .map(|h| h.as_bytes().to_vec())
            .or_else(|| pwd::home(None))
    } else {
        pwd::home(Some(&p[1..i]))
    };
    let Some(mut home) = home else {
        return PathBuf::from(p);
    };
    while home.last() == Some(&b'/') {
        home.pop();
    }
    home.extend_from_slice(&p.as_bytes()[i..]);
    if home.is_empty() {
        home.push(b'/');
    }
    PathBuf::from(std::ffi::OsString::from_vec(home))
}

/// `os.path.expanduser` for `~` and `~/...` only.
#[cfg(not(unix))]
pub fn expanduser(p: &str) -> PathBuf {
    if (p == "~" || p.starts_with("~/"))
        && let Some(h) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        let mut b = PathBuf::from(h);
        if p.len() > 2 {
            b.push(&p[2..]);
        }
        return b;
    }
    PathBuf::from(p)
}

/// `pwd.getpwnam(name).pw_dir`, or `pwd.getpwuid(os.getuid()).pw_dir` for
/// `None`; `None` when there is no such entry.
#[cfg(unix)]
mod pwd {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn home(name: Option<&str>) -> Option<Vec<u8>> {
        use std::ffi::{CStr, CString, c_char, c_int};

        #[cfg(target_os = "linux")]
        #[repr(C)]
        struct Passwd {
            pw_name: *mut c_char,
            pw_passwd: *mut c_char,
            pw_uid: u32,
            pw_gid: u32,
            pw_gecos: *mut c_char,
            pw_dir: *mut c_char,
            pw_shell: *mut c_char,
        }

        #[cfg(target_os = "macos")]
        #[repr(C)]
        struct Passwd {
            pw_name: *mut c_char,
            pw_passwd: *mut c_char,
            pw_uid: u32,
            pw_gid: u32,
            pw_change: std::ffi::c_long,
            pw_class: *mut c_char,
            pw_gecos: *mut c_char,
            pw_dir: *mut c_char,
            pw_shell: *mut c_char,
            pw_expire: std::ffi::c_long,
        }

        type Found = *mut Passwd;
        unsafe extern "C" {
            safe fn getuid() -> u32;
            fn getpwnam_r(
                name: *const c_char,
                pwd: *mut Passwd,
                buf: *mut c_char,
                len: usize,
                found: *mut Found,
            ) -> c_int;
            fn getpwuid_r(uid: u32, pwd: *mut Passwd, buf: *mut c_char, len: usize, found: *mut Found) -> c_int;
        }
        const ERANGE: c_int = 34;

        let name = match name {
            Some(n) => Some(CString::new(n).ok()?),
            None => None,
        };
        let mut len = 1024usize;
        loop {
            let mut buf = vec![0 as c_char; len];
            let mut entry = std::mem::MaybeUninit::<Passwd>::uninit();
            let mut found: Found = std::ptr::null_mut();
            // SAFETY: every pointer is valid for the call; `len` is `buf`'s length.
            let rc = unsafe {
                match &name {
                    Some(n) => getpwnam_r(n.as_ptr(), entry.as_mut_ptr(), buf.as_mut_ptr(), len, &mut found),
                    None => getpwuid_r(getuid(), entry.as_mut_ptr(), buf.as_mut_ptr(), len, &mut found),
                }
            };
            if rc == ERANGE && len < 1 << 20 {
                len *= 4;
                continue;
            }
            if rc != 0 || found.is_null() {
                return None;
            }
            // SAFETY: on success `found` points at `entry`, whose strings live in `buf`.
            let dir = unsafe { (*found).pw_dir };
            return (!dir.is_null()).then(|| unsafe { CStr::from_ptr(dir) }.to_bytes().to_vec());
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn home(_name: Option<&str>) -> Option<Vec<u8>> {
        None
    }
}

/// `Path.resolve()` (non-strict), as `os.path.realpath` computes it: an
/// existing path is canonicalised; otherwise see [`resolve_missing`].
pub fn resolve(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd().join(p)
    };
    if let Ok(c) = std::fs::canonicalize(&abs) {
        return strip_verbatim(c);
    }
    resolve_missing(&abs)
}

/// `posixpath.realpath(strict=False)` for a path that does not fully exist.
///
/// Components are taken one at a time: `..` drops the last component of the
/// path resolved so far, a symbolic link (dangling or not) is replaced by its
/// target, and a component that cannot be read is kept as spelled. A missing
/// component followed by `..` therefore never hides the links after it:
/// `missing/../link/new.md` resolves `link`, which a lexically normalised
/// tail would skip, and a dangling link resolves to the target it names.
#[cfg(unix)]
fn resolve_missing(abs: &Path) -> PathBuf {
    use std::collections::HashMap;
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    enum Part {
        Name(Vec<u8>),
        /// A link whose target has been resolved into the current path.
        Resolved(Vec<u8>),
    }
    fn parts(path: &[u8]) -> impl Iterator<Item = Part> + '_ {
        path.split(|b| *b == b'/').rev().map(|name| Part::Name(name.to_vec()))
    }

    let mut rest: Vec<Part> = parts(abs.as_os_str().as_bytes()).collect();
    let mut path: Vec<u8> = b"/".to_vec();
    // Link path -> its resolution; `None` while it is being resolved (a loop).
    let mut seen: HashMap<Vec<u8>, Option<Vec<u8>>> = HashMap::new();
    while let Some(part) = rest.pop() {
        let name = match part {
            Part::Resolved(link) => {
                seen.insert(link, Some(path.clone()));
                continue;
            }
            Part::Name(name) => name,
        };
        if name.is_empty() || name == b"." {
            continue;
        }
        if name == b".." {
            let cut = path.iter().rposition(|b| *b == b'/').unwrap_or(0);
            path.truncate(cut.max(1));
            continue;
        }
        let mut next = path.clone();
        if next != b"/" {
            next.push(b'/');
        }
        next.extend_from_slice(&name);
        let spelled = Path::new(OsStr::from_bytes(&next));
        if !std::fs::symlink_metadata(spelled).is_ok_and(|m| m.file_type().is_symlink()) {
            path = next;
            continue;
        }
        if let Some(known) = seen.get(&next) {
            path = known.clone().unwrap_or(next);
            continue;
        }
        let Ok(target) = std::fs::read_link(spelled) else {
            path = next;
            continue;
        };
        let target = target.into_os_string().into_vec();
        if target.starts_with(b"/") {
            path = b"/".to_vec();
        }
        seen.insert(next.clone(), None);
        rest.push(Part::Resolved(next));
        rest.extend(parts(&target));
    }
    PathBuf::from(OsString::from_vec(path))
}

/// `ntpath.realpath` normalises `..` lexically before it resolves anything,
/// as the Win32 path APIs behind `canonicalize` do, so the longest existing
/// prefix is canonicalised and the missing tail appended.
#[cfg(not(unix))]
fn resolve_missing(abs: &Path) -> PathBuf {
    let mut existing = abs.to_path_buf();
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
                return normpath(abs);
            }
        }
    }
}

#[cfg(windows)]
fn strip_verbatim(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(unverbatim) {
        Some(s) => PathBuf::from(s),
        None => p,
    }
}

/// The form Python's `realpath` reports for a verbatim path from
/// `canonicalize`: `\\?\C:\x` is `C:\x` and `\\?\UNC\server\share\x` is
/// `\\server\share\x`. Other verbatim paths (volume GUIDs) stay as they are.
#[cfg(any(windows, test))]
fn unverbatim(s: &str) -> Option<String> {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return Some(format!(r"\\{rest}"));
    }
    let rest = s.strip_prefix(r"\\?\")?;
    let drive = rest.as_bytes();
    if drive.len() >= 2 && drive[0].is_ascii_alphabetic() && drive[1] == b':' {
        Some(rest.to_string())
    } else {
        None
    }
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
        Some(r) if !r.is_empty() => resolve(&path_expanduser(r)),
        _ => resolve(&cwd()),
    }
}

/// `Path(p).expanduser()`: [`expanduser`], except that a `~` prefix it cannot
/// expand raises `RuntimeError`, which Python's commands leave uncaught
/// (traceback, exit 1) rather than using a literal `~name` directory.
fn path_expanduser(p: &str) -> PathBuf {
    let path = expanduser(p);
    if cfg!(unix) && path.as_os_str().as_encoded_bytes().starts_with(b"~") {
        crate::out::eprintln("Traceback (most recent call last):");
        crate::out::eprintln("RuntimeError: Could not determine home directory.");
        crate::out::flush();
        std::process::exit(1);
    }
    path
}

pub fn has_contract_file(root: &Path) -> bool {
    CONTRACT_FILENAMES.iter().any(|n| root.join(n).is_file())
}

/// A mesh walk's hard-link check for evidence aliases (`raw_alias_check`).
pub type RawAliasCheck = Rc<dyn Fn(&Meta) -> bool>;

thread_local! {
    static MESH_WALKS: RefCell<bool> = const { RefCell::new(false) };
    static MESH_SKIPPED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    static MESH_RAW_ALIAS: RefCell<Option<RawAliasCheck>> = const { RefCell::new(None) };
}

pub fn skipping_symlinks() -> bool {
    MESH_WALKS.with(|m| *m.borrow())
}

/// Run `f` with mesh-scope symlink skipping on; returns `f`'s result and the
/// warnings recorded by [`note_skipped_symlink`].
pub fn mesh_walks<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    mesh_walks_with(None, f)
}

/// `mesh_walks(raw_alias_check)`: as [`mesh_walks`]; `raw_alias_check`
/// (or the enclosing walk's check) decides hard-linked pages in [`raw_alias`].
pub fn mesh_walks_with<T>(raw_alias_check: Option<RawAliasCheck>, f: impl FnOnce() -> T) -> (T, Vec<String>) {
    let prev = MESH_WALKS.with(|m| m.replace(true));
    let prev_skipped = MESH_SKIPPED.with(|m| m.replace(Some(Vec::new())));
    let prev_alias = MESH_RAW_ALIAS.with(|m| {
        let inherited = m.borrow().clone();
        m.replace(raw_alias_check.or(inherited))
    });
    let out = f();
    MESH_RAW_ALIAS.with(|m| *m.borrow_mut() = prev_alias);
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

/// `os.path.abspath`.
pub fn abspath(p: &Path) -> PathBuf {
    if p.is_absolute() {
        normpath(p)
    } else {
        normpath(&cwd().join(p))
    }
}

/// `os.walk(top, followlinks=False, onerror=...)`, top-down: `visit(dirpath,
/// &mut dirnames, &filenames)` may prune `dirnames` in place. Returns `false`
/// when a directory could not be listed (where `onerror` would have run).
pub type WalkVisitor<'a> = dyn FnMut(&Path, &mut Vec<String>, &[String]) + 'a;

pub fn os_walk_checked(top: &Path, visit: &mut WalkVisitor<'_>) -> bool {
    let mut complete = true;
    let mut stack = vec![top.to_path_buf()];
    'dirs: while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            complete = false;
            continue;
        };
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        for entry in rd {
            let Ok(entry) = entry else {
                complete = false;
                continue 'dirs;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            // `os.DirEntry.is_dir()` follows symlinks; errors classify as files.
            let is_dir = match entry.file_type() {
                Ok(t) if t.is_symlink() => std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()),
                Ok(t) => t.is_dir(),
                Err(_) => false,
            };
            if is_dir { dirs.push(name) } else { files.push(name) }
        }
        visit(&dir, &mut dirs, &files);
        for d in dirs.iter().rev() {
            let p = dir.join(d);
            if !is_symlink_entry(&p) {
                stack.push(p);
            }
        }
    }
    complete
}

/// `rel(root, path)`.
pub fn rel(root: &Path, path: &Path) -> String {
    match relative_to(&resolve(path), &resolve(root)) {
        Some(r) => r,
        None => s(path),
    }
}

/// `store_raw_captures(root, include_typed=)`: raw inode inventory for a
/// store-scope walk of `root`, built on first use.
///
/// Covers raw captures and admission receipts in `root` and permitted mesh
/// members. If discovery fails, hard links cannot be proven safe. Excluded,
/// unmounted and invalid members are never read.
pub fn store_raw_captures(root: &Path, include_typed: bool) -> RawCaptures {
    let root = root.to_path_buf();
    RawCaptures::new(
        move || match xref::members(&root) {
            Ok(members) => Ok(Some(
                std::iter::once(root.clone())
                    .chain(members.into_iter().map(|(_, member_root)| member_root))
                    .collect(),
            )),
            Err(e) => {
                eprintln!("warning: {e}; excluding unverified hard links");
                Ok(None)
            }
        },
        include_typed,
    )
}

/// `raw_alias(root, path, captures)`: symlink and hard-link spellings of
/// evidence files are not concepts.
///
/// `captures` lets one walk share an inventory; by default store scope
/// inventories `root` and its permitted mesh members.
pub fn raw_alias(root: &Path, path: &Path, captures: Option<&RawCaptures>) -> Result<bool, AliasError> {
    let name = resolve(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if (name.ends_with(".raw.md") || name.ends_with(".raw.blob"))
        && !(name.ends_with(".raw.md") && crate::core::legacy_raw::legacy_rel(root, path).is_some())
    {
        return Ok(true);
    }
    let info = crate::fsx::stat(path).map_err(|e| AliasError::Os(crate::core::jsonutil::oserror(&e, path)))?;
    if info.nlink() > 1 {
        if let Some(mesh_alias) = MESH_RAW_ALIAS.with(|m| m.borrow().clone()) {
            return Ok(mesh_alias(&info));
        }
        return match captures {
            Some(c) => c.aliased_by(&info),
            None => store_raw_captures(root, true).aliased_by(&info),
        };
    }
    Ok(false)
}

fn under_skip(root: &Path, path: &Path, staging_dir: &str) -> bool {
    let Ok(r) = resolve(path).strip_prefix(resolve(root)).map(|p| p.to_path_buf()) else {
        return false;
    };
    let staging = pure(Path::new(staging_dir));
    match r.components().next() {
        Some(Component::Normal(first)) => {
            SKIP_DIRS.contains(&first.to_string_lossy().as_ref())
                || staging == Path::new(".")
                || r.starts_with(&staging)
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
    iter_concept_md_in(root, root, staging_dir)
}

/// `iter_concept_md(root, staging_dir, store=store)`: `store` is the store root when
/// `root` is a subfolder; legacy-page history is established relative to it.
pub fn iter_concept_md_in(root: &Path, store: &Path, staging_dir: &str) -> Vec<PathBuf> {
    // One legacy inventory per listing, not per raw-named file.
    crate::core::legacy_raw::pinned(|| iter_concept_md_pinned(root, store, staging_dir))
}

fn iter_concept_md_pinned(root: &Path, store: &Path, staging_dir: &str) -> Vec<PathBuf> {
    if skipping_symlinks() && is_symlink_entry(root) {
        return Vec::new();
    }
    let root_res = resolve(root);
    let staging = pure(&root.join(staging_dir));
    let mesh = skipping_symlinks();
    let captures = store_raw_captures(store, true);
    let mut found = walk_files(root, &mut |here, name, top| {
        if top && SKIP_DIRS.contains(&name) {
            return false;
        }
        if pure(&here.join(name)) == staging {
            return false;
        }
        !(mesh && is_symlink_entry(&here.join(name)))
    });
    found.retain(|p| {
        let n = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        n.ends_with(".md") && (!n.ends_with(".raw.md") || crate::core::legacy_raw::legacy_rel(store, p).is_some())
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
            // Python raises the stat error out of the generator; a vanished page is not a concept.
            p.file_name().map(|n| n != SCHEMA_NAME).unwrap_or(true)
                && !raw_alias(store, p, Some(&captures)).unwrap_or(true)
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

    /// Expected values are `os.path.expanduser` on CI (root's passwd home).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn expanduser_reads_named_homes_from_the_password_database() {
        let home = if cfg!(target_os = "macos") {
            "/var/root"
        } else {
            "/root"
        };
        let x = |p: &str| expanduser(p).into_os_string().into_string().unwrap();
        assert_eq!(x("~root"), home);
        assert_eq!(x("~root/"), format!("{home}/"));
        assert_eq!(x("~root//a/../b"), format!("{home}//a/../b"));
        for literal in ["~no-such-atlas-user/store", "~no-such-atlas-user", "a/~root", "/~root"] {
            assert_eq!(x(literal), literal);
        }
    }
    #[test]
    fn join_under_rejects_escapes() {
        let b = Path::new("/tmp/x");
        assert_eq!(join_under(b, &["a/b", "", "c"]), Some(PathBuf::from("/tmp/x/a/b/c")));
        assert_eq!(join_under(b, &["../a"]), None);
        assert_eq!(join_under(b, &["/etc"]), None);
    }

    /// Expected values are `os.path.realpath(..., strict=False)` on the same tree.
    #[cfg(unix)]
    #[test]
    fn resolve_follows_links_past_missing_components_as_realpath_does() {
        let base = resolve(&crate::util::mkdtemp("atlas-rs-resolve-").unwrap());
        let (store, outside) = (base.join("store"), base.join("outside"));
        std::fs::create_dir_all(store.join("plain")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, store.join("link")).unwrap();
        std::os::unix::fs::symlink("../outside/gone.md", store.join("dangling.md")).unwrap();
        std::os::unix::fs::symlink("loop", store.join("loop")).unwrap();
        let cases = [
            ("missing/../link/new.md", outside.join("new.md")),
            ("missing/deeper/../../link/sub/new.md", outside.join("sub/new.md")),
            ("plain/missing/../../link/new.md", outside.join("new.md")),
            ("dangling.md", outside.join("gone.md")),
            ("missing/../plain/new.md", store.join("plain/new.md")),
            ("link/missing/../../store/x.md", store.join("x.md")),
            ("loop/x.md", store.join("loop/x.md")),
        ];
        for (rel, want) in cases {
            assert_eq!(resolve(&store.join(rel)), want, "{rel}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn normpath_collapses_parent() {
        assert_eq!(normpath(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
        assert_eq!(pure(Path::new("a/./b//c")), PathBuf::from("a/b/c"));
    }

    #[test]
    fn unverbatim_keeps_drive_and_unc_paths_absolute() {
        assert_eq!(unverbatim(r"\\?\C:\Users\x").as_deref(), Some(r"C:\Users\x"));
        assert_eq!(unverbatim(r"\\?\C:\").as_deref(), Some(r"C:\"));
        assert_eq!(
            unverbatim(r"\\?\UNC\server\share\dir").as_deref(),
            Some(r"\\server\share\dir")
        );
        assert_eq!(unverbatim(r"\\?\Volume{0a1b2c3d-0000-0000-0000-000000000000}\x"), None);
        assert_eq!(unverbatim(r"C:\Users\x"), None);
        assert_eq!(unverbatim(r"\\server\share\dir"), None);
    }
}

//! Port of `scripts/atlas_cli/core/ingest_workspace.py`: private admission
//! checkpoints and atomic local checkout publication.
//!
//! `Err(IngestWsError::Value(msg))` is Python's `ValueError(msg)`;
//! `Err(IngestWsError::Os(msg))` is `str(OSError)`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::core::capabilities::finding;
use crate::core::gitcmd;
use crate::core::jsonutil::oserror;
use crate::core::paths::{INGEST_WORKSPACE_PREFIX, has_contract_file, store_raw_captures};
use crate::core::schema_upgrade::LOCK_NAME;
use crate::fsx::{self, MetadataExt};

#[derive(Debug, Clone)]
pub enum IngestWsError {
    Value(String),
    Os(String),
    Git(String),
    Crash(String),
}

impl std::fmt::Display for IngestWsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IngestWsError::Value(m) | IngestWsError::Os(m) | IngestWsError::Git(m) | IngestWsError::Crash(m) => {
                f.write_str(m)
            }
        }
    }
}

impl From<gitcmd::GitError> for IngestWsError {
    fn from(e: gitcmd::GitError) -> Self {
        IngestWsError::Git(e.0)
    }
}

fn os(e: &std::io::Error, path: &Path) -> IngestWsError {
    IngestWsError::Os(oserror(e, path))
}

/// `workspace_for(root, request)`: the resumable private workspace beside the store.
pub fn workspace_for(root: &Path, request: &str) -> Result<PathBuf, IngestWsError> {
    let mut parent = root.parent();
    while let Some(p) = parent {
        if has_contract_file(p) {
            return Err(IngestWsError::Value("cannot stage ingest inside another store".into()));
        }
        parent = p.parent();
    }
    let base = root.parent().unwrap_or(root);
    let workspace = base.join(format!("{INGEST_WORKSPACE_PREFIX}{request}"));
    match std::fs::symlink_metadata(&workspace) {
        Ok(st) => {
            let owner = workspace.join("request");
            let owner_ok = std::fs::symlink_metadata(&owner).is_ok_and(|m| m.file_type().is_file())
                && std::fs::read(&owner).is_ok_and(|b| b == request.as_bytes());
            if !st.file_type().is_dir() || !owned_private(&st) || !owner_ok {
                return Err(IngestWsError::Value("unsafe ingest workspace".into()));
            }
        }
        Err(_) => {
            let new = crate::util::mkdtemp_in(base, INGEST_WORKSPACE_PREFIX).map_err(|e| os(&e, base))?;
            let owner = new.join("request");
            std::fs::write(&owner, request).map_err(|e| os(&e, &owner))?;
            std::fs::rename(&new, &workspace).map_err(|e| os(&e, &new))?;
        }
    }
    Ok(workspace)
}

/// `st.st_uid == os.geteuid() and S_IMODE(st.st_mode) == 0o700`.
#[cfg(unix)]
fn owned_private(st: &std::fs::Metadata) -> bool {
    st.uid() == crate::core::deployment::current_euid() && st.mode() & 0o7777 == 0o700
}

/// Without owner uids (Python has no `os.geteuid` here) no existing workspace is trusted.
#[cfg(not(unix))]
fn owned_private(_st: &std::fs::Metadata) -> bool {
    false
}

/// `checkpoint(workspace, store, envelope, phase)`: durable progress manifest.
pub fn checkpoint(workspace: &Path, store: &str, envelope: &str, phase: &str) -> Result<(), IngestWsError> {
    use std::io::Write;
    let staged = finding(
        "RAW-STAGED",
        "info",
        envelope,
        "verified capture pending local publication",
        Some(store),
        Some(false),
        Map::new(),
    );
    let doc = json!({"phase": phase, "findings": [Value::Object(staged)]});
    // tempfile.NamedTemporaryFile(dir=workspace, delete=False): mode 0600, then os.replace.
    let (mut out, file) = crate::core::meshfile::mkstemp(workspace, "tmp", "").map_err(|e| os(&e, workspace))?;
    out.write_all(crate::pyjson::dumps(&doc).as_bytes())
        .map_err(|e| os(&e, &file))?;
    out.sync_all().map_err(|e| os(&e, &file))?;
    drop(out);
    let dest = workspace.join("manifest.json");
    std::fs::rename(&file, &dest).map_err(|e| os(&e, &file))
}

/// Per-path `(st_ino, st_mode, st_size, st_ctime_ns)`.
pub type Snapshot = BTreeMap<PathBuf, (u64, u32, u64, i128)>;

/// `snapshot(root)`: detect edits, including untracked files and Git refs, during validation.
pub fn snapshot(root: &Path) -> Result<Snapshot, IngestWsError> {
    let mut state = Snapshot::new();
    let lock = root.join(LOCK_NAME);
    let mut stack = vec![root.to_path_buf()];
    while let Some(folder) = stack.pop() {
        let rd = std::fs::read_dir(&folder).map_err(|e| os(&e, &folder))?;
        for entry in rd {
            let entry = entry.map_err(|e| os(&e, &folder))?;
            let path = entry.path();
            if path == lock {
                continue;
            }
            let st = fsx::lstat(&path).map_err(|e| os(&e, &path))?;
            let ctime = st.ctime() as i128 * 1_000_000_000 + st.ctime_nsec() as i128;
            state.insert(path.clone(), (st.ino(), st.mode(), st.size(), ctime));
            if st.file_type().is_dir() {
                stack.push(path);
            }
        }
    }
    Ok(state)
}

/// `checkout(root, workspace)`: a private, isolated copy of the live checkout.
pub fn checkout(root: &Path, workspace: &Path) -> Result<PathBuf, IngestWsError> {
    let dot_git = root.join(".git");
    if gitcmd::git_dir(root)?.as_deref() != Some(dot_git.as_path())
        || std::fs::symlink_metadata(&dot_git).is_ok_and(|m| m.file_type().is_symlink())
        || root.join(".git/worktrees").exists()
    {
        return Err(IngestWsError::Value(
            "atomic ingest requires a self-contained Git checkout".into(),
        ));
    }
    let candidate = crate::util::mkdtemp_in(workspace, "candidate-").map_err(|e| os(&e, workspace))?;
    let captures = store_raw_captures(root, true);
    let mut links: HashMap<(u64, u64), PathBuf> = HashMap::new();
    copy_tree(root, root, &candidate, &captures, &mut links)?;
    copy_stat(root, &candidate);
    if gitcmd::git_dir(&candidate)?.as_deref() != Some(candidate.join(".git").as_path()) {
        return Err(IngestWsError::Value("private ingest checkout is not isolated".into()));
    }
    Ok(candidate)
}

fn copy_stat(src: &Path, dst: &Path) {
    if let Ok(st) = fsx::lstat(src) {
        let _ = fsx::chmod(dst, st.mode() & 0o7777);
        let atime = std::time::UNIX_EPOCH + std::time::Duration::new(st.atime() as u64, st.atime_nsec() as u32);
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::new(st.mtime() as u64, st.mtime_nsec() as u32);
        if let Ok(f) = std::fs::File::open(dst) {
            let _ = f.set_times(std::fs::FileTimes::new().set_accessed(atime).set_modified(mtime));
        }
    }
}

/// `shutil.copytree(src, dst, symlinks=True, dirs_exist_ok=True, copy_function=copy)`.
fn copy_tree(
    root: &Path,
    src: &Path,
    dst: &Path,
    captures: &crate::core::xref::RawCaptures,
    links: &mut HashMap<(u64, u64), PathBuf>,
) -> Result<(), IngestWsError> {
    std::fs::create_dir_all(dst).map_err(|e| os(&e, dst))?;
    // os.scandir order, like shutil.copytree: a refusal leaves the same partial copy.
    let entries: Vec<PathBuf> = std::fs::read_dir(src)
        .map_err(|e| os(&e, src))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    for path in entries {
        let name = path.file_name().unwrap_or_default();
        let target = dst.join(name);
        let st = fsx::lstat(&path).map_err(|e| os(&e, &path))?;
        if st.file_type().is_symlink() {
            let to = std::fs::read_link(&path).map_err(|e| os(&e, &path))?;
            fsx::symlink(&to, &target).map_err(|e| os(&e, &target))?;
        } else if st.file_type().is_dir() {
            copy_tree(root, &path, &target, captures, links)?;
            copy_stat(&path, &target);
        } else {
            copy_file(root, &path, &target, &st, captures, links)?;
        }
    }
    Ok(())
}

fn copy_file(
    root: &Path,
    path: &Path,
    dst: &Path,
    st: &fsx::Meta,
    captures: &crate::core::xref::RawCaptures,
    links: &mut HashMap<(u64, u64), PathBuf>,
) -> Result<(), IngestWsError> {
    let key = (st.dev(), st.ino());
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A detached checkout or its index can lose the raw identity of this inode.
    if st.file_type().is_file() && name.ends_with(".md") && !name.ends_with(".raw.md") {
        let aliased = match captures.aliased_by(st) {
            Ok(a) => a,
            Err(crate::core::xref::AliasError::Os(m)) => return Err(IngestWsError::Os(m)),
            Err(e) => return Err(IngestWsError::Crash(e.to_string())),
        };
        if aliased {
            return Err(IngestWsError::Value(
                "atomic ingest cannot publish a Markdown hard link to raw evidence; remove the alias before retrying"
                    .into(),
            ));
        }
    }
    if path == root.join(LOCK_NAME) {
        // Keep the writer lease on the same inode across the exchange.
        std::fs::hard_link(path, dst).map_err(|e| os(&e, path))?;
    } else if st.nlink() > 1 && links.contains_key(&key) {
        std::fs::hard_link(&links[&key], dst).map_err(|e| os(&e, &links[&key]))?;
    } else {
        std::fs::copy(path, dst).map_err(|e| os(&e, path))?;
        copy_stat(path, dst);
        if st.nlink() > 1 {
            links.insert(key, dst.to_path_buf());
        }
    }
    Ok(())
}

/// `index_checkout(candidate, workspace)`: check out only the proposed tree
/// while retaining Git history and LFS objects; `f` runs inside it.
pub fn index_checkout<T>(candidate: &Path, workspace: &Path, f: impl FnOnce(&Path) -> T) -> Result<T, IngestWsError> {
    let tree = gitcmd::out(candidate, &["write-tree"], true)?;
    let dir = crate::util::mkdtemp_in(workspace, "index-").map_err(|e| os(&e, workspace))?;
    let res = (|| -> Result<T, IngestWsError> {
        let git = dir.join(".git");
        std::fs::write(&git, format!("gitdir: {}\n", candidate.join(".git").display())).map_err(|e| os(&e, &git))?;
        let source = format!("--source={tree}");
        gitcmd::git(
            &dir,
            &[
                "restore",
                "--worktree",
                &source,
                "--ignore-skip-worktree-bits",
                "--no-recurse-submodules",
                "--",
                ".",
            ],
            true,
            None,
        )?;
        Ok(f(&dir))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    res
}

#[cfg(target_os = "linux")]
mod sys {
    use std::ffi::c_long;

    unsafe extern "C" {
        pub fn syscall(number: c_long, ...) -> c_long;
    }

    /// `SYS_renameat2` (Linux 3.15+) for this architecture, as in the `libc` crate.
    pub const SYS_RENAMEAT2: Option<c_long> = if cfg!(all(target_arch = "x86_64", target_pointer_width = "64")) {
        Some(316)
    } else if cfg!(target_arch = "x86") {
        Some(353)
    } else if cfg!(target_arch = "arm") {
        Some(382)
    } else if cfg!(any(
        target_arch = "aarch64",
        target_arch = "riscv64",
        target_arch = "riscv32",
        target_arch = "loongarch64"
    )) {
        Some(276)
    } else if cfg!(any(target_arch = "powerpc", target_arch = "powerpc64")) {
        Some(357)
    } else if cfg!(target_arch = "s390x") {
        Some(347)
    } else {
        None
    };
}

/// `exchange(root, candidate)`: one filesystem operation or fail closed.
///
/// On Linux this is `renameat2(RENAME_EXCHANGE)` issued as a system call, so
/// it does not depend on the C library having a wrapper (musl has none).
/// Other platforms have no such primitive and refuse, as Python does when its
/// C library lacks `renameat2`.
pub fn exchange(root: &Path, candidate: &Path) -> Result<(), IngestWsError> {
    #[cfg(target_os = "linux")]
    if let Some(number) = sys::SYS_RENAMEAT2 {
        use std::ffi::c_long;
        use std::os::unix::ffi::OsStrExt;
        const AT_FDCWD: c_long = -100;
        const RENAME_EXCHANGE: c_long = 2;
        let a = std::ffi::CString::new(root.as_os_str().as_bytes()).map_err(|e| IngestWsError::Value(e.to_string()))?;
        let b = std::ffi::CString::new(candidate.as_os_str().as_bytes())
            .map_err(|e| IngestWsError::Value(e.to_string()))?;
        // SAFETY: both paths are valid NUL-terminated C strings for the duration of the call.
        let rc = unsafe { sys::syscall(number, AT_FDCWD, a.as_ptr(), AT_FDCWD, b.as_ptr(), RENAME_EXCHANGE) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let code = err.raw_os_error().unwrap_or(0);
            return Err(IngestWsError::Os(format!(
                "[Errno {code}] atomic ingest exchange failed: {}",
                crate::core::owned_lock::strerror(&err)
            )));
        }
        return Ok(());
    }
    let _ = (root, candidate);
    Err(IngestWsError::Os(
        "atomic directory exchange unavailable on this platform".into(),
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn exchange_swaps_directories_and_reports_python_errors() {
        let base = crate::core::pyval::test_dir("ingest-ws-exchange");
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("from-a"), "a").unwrap();
        std::fs::write(b.join("from-b"), "b").unwrap();
        exchange(&a, &b).unwrap();
        assert!(a.join("from-b").is_file() && b.join("from-a").is_file());
        let missing = base.join("missing");
        match exchange(&missing, &a) {
            Err(IngestWsError::Os(m)) => {
                assert_eq!(m, "[Errno 2] atomic ingest exchange failed: No such file or directory")
            }
            other => panic!("unexpected {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}

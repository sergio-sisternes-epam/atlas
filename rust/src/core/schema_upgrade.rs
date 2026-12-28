//! Port of `scripts/atlas_cli/core/schema_upgrade.py`: SCHEMA 1.0 -> 2.0
//! upgrade with a store-local compatibility contribution, plus the shared
//! store write lock (`.atlas-upgrade.lock`).

use crate::core::jsonutil::{load_strict, oserror};
use crate::core::overlay::{
    SCHEMA_D, list_overlays, load_overlay, merge_overlays, overlay_path, write_json, write_receipt,
};
use crate::core::pyval;
use crate::core::recall_config::{default_recall_block, schema_version, validate_contribution, validate_store_v2};
use crate::core::schema::{find_contract_path, load_schema};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

pub type Obj = Map<String, Value>;

pub const KNOWN_ROOT_KEYS: [&str; 19] = [
    "schema_version",
    "atlas_id",
    "title",
    "description",
    "structure",
    "compile",
    "templates",
    "types",
    "query",
    "relations",
    "mesh",
    "sources_profile",
    "required_root_fields",
    "recall",
    "bindings",
    "presets",
    "memory",
    "atlas_release",
    "capabilities",
];
pub const COMPAT_ID: &str = "atlas-compat-v1";
pub const LOCK_NAME: &str = ".atlas-upgrade.lock";
pub const UPGRADE_LOCK_TAG: &str = "schema-upgrade-2.0";
pub const INSTALL_LOCK_TAG: &str = "schema-install";
pub const UNINSTALL_LOCK_TAG: &str = "schema-uninstall";
pub const NEW_LOCK_TAG: &str = "schema-new";
pub const MEMORY_RUNG_LOCK_TAG: &str = "schema-memory-rung";
pub const INIT_FORCE_LOCK_TAG: &str = "init-force";
pub const MEMORY_MIGRATE_LOCK_TAG: &str = "memory-migrate-apply";
pub const RECALL_LOCK_TAG: &str = "recall-config";

#[derive(Clone, Debug, PartialEq)]
pub struct UpgradeError(pub String);

impl std::fmt::Display for UpgradeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreLock {
    pub path: PathBuf,
    pub content: String,
    /// Raw descriptor holding the `flock` lease of a `resume:` lock.
    pub fd: Option<i32>,
    pub recovered: bool,
}

#[cfg(unix)]
mod sys {
    use std::os::raw::c_int;

    unsafe extern "C" {
        safe fn flock(fd: c_int, operation: c_int) -> c_int;
        safe fn geteuid() -> u32;
    }

    const LOCK_EX: c_int = 2;
    const LOCK_NB: c_int = 4;
    const LOCK_UN: c_int = 8;
    pub const O_NOFOLLOW: c_int = if cfg!(not(any(target_os = "linux", target_os = "android"))) {
        0x0100
    } else if cfg!(any(target_arch = "aarch64", target_arch = "arm")) {
        0o100000
    } else {
        0o400000
    };

    pub fn euid() -> u32 {
        geteuid()
    }

    /// `fcntl.flock(fd, LOCK_EX | LOCK_NB)`.
    pub fn lock(fd: i32) -> std::io::Result<()> {
        if flock(fd, LOCK_EX | LOCK_NB) == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    /// `fcntl.flock(fd, LOCK_UN)`. Closing alone is not enough: a child that
    /// another thread is spawning holds a copy of every descriptor until it
    /// execs, and with it the lease.
    pub fn unlock(fd: i32) {
        flock(fd, LOCK_UN);
    }

    /// `os.close(fd)`.
    pub fn close_fd(fd: i32) {
        use std::os::unix::io::FromRawFd;
        // SAFETY: `fd` came from `into_raw_fd` and is closed exactly once here.
        drop(unsafe { std::fs::File::from_raw_fd(fd) });
    }

    /// Give up a lease and its descriptor.
    pub fn release_lease(fd: i32) {
        unlock(fd);
        close_fd(fd);
    }
}

fn held(path: &Path) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::AlreadyExists, path.display().to_string())
}

/// `_resumable_lock(path, tag)`: publish a complete identity atomically; the
/// kernel drops the lease on death.
#[cfg(unix)]
fn resumable_lock(path: &Path, tag: &str) -> std::io::Result<StoreLock> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::os::unix::io::{AsRawFd, IntoRawFd};

    let content = format!("{tag} {}\n", pyval::uuid4_hex());
    let parent = path.parent().unwrap_or(Path::new(""));
    let (mut tmp, name) = crate::core::meshfile::mkstemp(parent, &format!("{LOCK_NAME}."), "")?;
    let published = sys::lock(tmp.as_raw_fd())
        .and_then(|_| tmp.write_all(content.as_bytes()))
        .and_then(|_| match std::fs::hard_link(&name, path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e),
        });
    let unlinked = std::fs::remove_file(&name);
    if published? {
        unlinked?;
        let fd = tmp.into_raw_fd();
        return Ok(StoreLock {
            path: path.to_path_buf(),
            content,
            fd: Some(fd),
            recovered: false,
        });
    }
    unlinked?;
    drop(tmp);

    let info = std::fs::symlink_metadata(path)?;
    if !info.file_type().is_file() || info.uid() != sys::euid() {
        return Err(held(path));
    }
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(sys::O_NOFOLLOW)
        .open(path)?;
    if let Err(e) = sys::lock(f.as_raw_fd()) {
        return Err(if e.kind() == std::io::ErrorKind::WouldBlock {
            held(path)
        } else {
            e
        });
    }
    let claimed = (|| -> std::io::Result<Option<Vec<u8>>> {
        let mut raw = Vec::new();
        (&mut f).take(content.len() as u64 + 1).read_to_end(&mut raw)?;
        let opened = f.metadata()?;
        let current = std::fs::metadata(path)?;
        let same = |m: &std::fs::Metadata| m.dev() == opened.dev() && m.ino() == opened.ino();
        let token = raw.strip_prefix(tag.as_bytes()).and_then(|r| r.strip_prefix(b" "));
        let valid = token.is_some_and(|t| {
            t.len() == 33 && t[32] == b'\n' && t[..32].iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        });
        Ok((same(&info) && same(&current) && valid).then_some(raw))
    })();
    match claimed {
        Ok(Some(raw)) => Ok(StoreLock {
            path: path.to_path_buf(),
            content: String::from_utf8_lossy(&raw).into_owned(),
            fd: Some(f.into_raw_fd()),
            recovered: true,
        }),
        refused => {
            // Not this request's lease: drop the one just taken before anyone retries.
            sys::unlock(f.as_raw_fd());
            refused.and_then(|_| Err(held(path)))
        }
    }
}

#[cfg(not(unix))]
fn resumable_lock(_path: &Path, _tag: &str) -> std::io::Result<StoreLock> {
    // Python imports `fcntl` here, which only exists on Unix.
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "No module named 'fcntl'",
    ))
}

/// Create the store's upgrade/install lock exclusively. An error of kind
/// `AlreadyExists` is Python's `FileExistsError` (the lock is held).
///
/// Prefix a request-specific tag with `resume:` to reclaim only that
/// request's interrupted lease. All other locks remain strictly exclusive.
pub fn acquire_store_lock(root: &Path, tag: &str) -> std::io::Result<StoreLock> {
    let path = root.join(LOCK_NAME);
    if tag.starts_with("resume:") {
        return resumable_lock(&path, tag);
    }
    let content = format!("{tag} {}\n", pyval::uuid4_hex());
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&path)?;
    f.write_all(content.as_bytes())?;
    Ok(StoreLock {
        path,
        content,
        fd: None,
        recovered: false,
    })
}

/// Whether `path` (followed) is the file open as `fd` (`os.path.samefile`).
#[cfg(unix)]
fn same_file_as_fd(path: &Path, fd: i32) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::io::FromRawFd;
    // SAFETY: borrowed for `fstat` only; ownership stays with the lock.
    let file = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
    let open = file.metadata()?;
    let current = std::fs::metadata(path)?;
    Ok(open.dev() == current.dev() && open.ino() == current.ino())
}

#[cfg(not(unix))]
fn same_file_as_fd(_path: &Path, _fd: i32) -> std::io::Result<bool> {
    Ok(false)
}

/// Remove the lock only if it is still the one this process created.
pub fn release_store_lock(lock: &StoreLock) -> bool {
    let released = (|| -> std::io::Result<bool> {
        if let Some(fd) = lock.fd
            && (lock.path.is_symlink() || !same_file_as_fd(&lock.path, fd)?)
        {
            return Ok(false);
        }
        match String::from_utf8(std::fs::read(&lock.path)?) {
            Ok(t) if t == lock.content => {}
            _ => return Ok(false),
        }
        match std::fs::remove_file(&lock.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(true),
        }
    })()
    .unwrap_or(false);
    #[cfg(unix)]
    if let Some(fd) = lock.fd {
        sys::release_lease(fd);
    }
    released
}

/// Explain an existing lock to unrelated writers.
pub fn lock_held_message(root: &Path) -> String {
    let holder = std::fs::read(root.join(LOCK_NAME))
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|t| t.split_whitespace().next().map(str::to_string))
        .unwrap_or_default();
    let what = match holder.as_str() {
        INSTALL_LOCK_TAG => "a schema install is running or was interrupted",
        UPGRADE_LOCK_TAG => "a schema upgrade is running or was interrupted",
        UNINSTALL_LOCK_TAG => "a schema uninstall is running or was interrupted",
        NEW_LOCK_TAG => "a schema new is running or was interrupted",
        MEMORY_RUNG_LOCK_TAG => "a schema memory-rung is running or was interrupted",
        INIT_FORCE_LOCK_TAG => "an init --force is running or was interrupted",
        MEMORY_MIGRATE_LOCK_TAG => "a memory-migrate apply is running or was interrupted",
        RECALL_LOCK_TAG => "a recall activate/disable is running or was interrupted",
        _ => "an Atlas command that writes the contract file or schema.d/ is running or was interrupted",
    };
    format!(
        "{LOCK_NAME} present: {what}; retry when it finishes. Remove the lock only if \
         no Atlas command is running and the contract file and schema.d/ have been checked"
    )
}

pub fn preview(root: &Path) -> Result<Obj, UpgradeError> {
    let schema =
        load_schema(root).map_err(|e| UpgradeError(if e.is_empty() { "missing SCHEMA.json".into() } else { e }))?;
    let version = schema_version(Some(&schema));
    let mut unknown: Vec<String> = schema
        .keys()
        .filter(|k| !KNOWN_ROOT_KEYS.contains(&k.as_str()))
        .cloned()
        .collect();
    unknown.sort();
    let mut notes: Vec<String> = Vec::new();
    if version == "2.0" {
        notes.push("already SCHEMA 2.0".into());
    }
    if !unknown.is_empty() {
        notes.push(format!("unknown root keys block upgrade: {}", unknown.join(", ")));
    }
    let overlay = compat_overlay(&schema);
    let target = target_schema(&schema);
    let mut v2_errs = if unknown.is_empty() {
        validate_store_v2(&Value::Object(target.clone()))
    } else {
        Vec::new()
    };
    if unknown.is_empty() {
        let contract_name = find_contract_path(root)
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "CONTRACT.json".into());
        v2_errs.extend(
            crate::core::capabilities::validate(&target, &contract_name, false)
                .iter()
                .map(|f| format!("{}: {}", pyval::str_(&f["id"]), pyval::str_(&f["msg"]))),
        );
    }
    if unknown.is_empty() && v2_errs.is_empty() {
        let (merged, critical, _) = merge_overlays(&target, root);
        v2_errs = critical
            .iter()
            .map(|i| {
                format!(
                    "installed overlays: {}: {}: {}",
                    pyval::str_(&i["path"]),
                    pyval::str_(&i["id"]),
                    pyval::str_(&i["msg"])
                )
            })
            .collect();
        v2_errs.extend(
            validate_store_v2(&Value::Object(merged))
                .into_iter()
                .map(|e| format!("installed overlays: {e}")),
        );
        v2_errs.extend(overlay_envelope_errors(root));
    }
    let mut out = Obj::new();
    out.insert(
        "ok".into(),
        json!(version != "2.0" && unknown.is_empty() && v2_errs.is_empty()),
    );
    out.insert("from".into(), json!(version));
    out.insert("to".into(), json!("2.0"));
    out.insert("unknown_keys".into(), json!(unknown));
    out.insert("target_errors".into(), json!(v2_errs));
    out.insert("compat_contribution".into(), json!(COMPAT_ID));
    out.insert("recall_enabled".into(), json!(false));
    out.insert("notes".into(), json!(notes));
    out.insert("overlay".into(), Value::Object(overlay));
    Ok(out)
}

/// Check every installed overlay against contribution-v1, as a 2.0 install would.
fn overlay_envelope_errors(root: &Path) -> Vec<String> {
    let mut errs = Vec::new();
    for cid in list_overlays(root) {
        if cid == COMPAT_ID {
            continue;
        }
        let (ov, err) = load_overlay(root, &cid);
        let Some(ov) = ov else {
            continue;
        };
        if err.is_some() {
            continue;
        }
        let relp = format!("{SCHEMA_D}/{cid}.json");
        for e in validate_contribution(&Value::Object(ov)) {
            errs.push(format!("installed overlays: {relp}: overlay_contribution: {e}"));
        }
    }
    errs
}

/// `_target_schema`.
pub fn target_schema(schema: &Obj) -> Obj {
    let mut target = schema.clone();
    target.insert("schema_version".into(), json!("2.0"));
    match target.get_mut("recall") {
        Some(Value::Object(r)) => {
            r.insert("enabled".into(), json!(false));
        }
        _ => {
            target.insert("recall".into(), default_recall_block());
        }
    }
    target
}

/// Python `list(x)` for a JSON value (`None` when Python would raise).
fn py_list(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::Array(a) => Some(a.clone()),
        Value::String(s) => Some(s.chars().map(|c| json!(c.to_string())).collect()),
        Value::Object(m) => Some(m.keys().map(|k| json!(k)).collect()),
        _ => None,
    }
}

/// `_compat_overlay`.
pub fn compat_overlay(schema: &Obj) -> Obj {
    let empty = Value::Object(Obj::new());
    let compile_cfg = match schema.get("compile") {
        Some(v @ Value::Object(_)) => v,
        _ => &empty,
    };
    let page_contract = compile_cfg.get("page_contract");
    let by_type: Option<&Value> = match schema.get("templates") {
        Some(Value::Object(t)) => match t.get("by_type") {
            Some(b) if pyval::truthy(b) => Some(b),
            _ => Some(&empty),
        },
        _ => Some(&empty),
    };
    let mut bindings = Obj::new();
    if let Some(Value::Object(pc)) = page_contract
        && !pc.is_empty()
    {
        bindings.insert(
            "page-contract".into(),
            json!({"kind": "page_contract", "predicate": Value::Object(pc.clone())}),
        );
    }
    if let Some(Value::Object(bt)) = by_type {
        for (tname, block) in bt {
            let Value::Object(block) = block else {
                continue;
            };
            let fm = block
                .get("frontmatter")
                .and_then(Value::as_object)
                .and_then(|f| f.get("required"))
                .filter(|v| pyval::truthy(v));
            if let Some(fm) = fm
                && let Some(list) = py_list(fm)
            {
                bindings.insert(
                    format!("type-{tname}"),
                    json!({
                        "kind": "page_contract",
                        "applies_to": {"types": [tname]},
                        "predicate": {"required": list},
                    }),
                );
            }
        }
    }
    let mut out = Obj::new();
    out.insert("contribution_id".into(), json!(COMPAT_ID));
    out.insert("claimed_folders".into(), json!([]));
    out.insert("bindings".into(), Value::Object(bindings));
    out.insert("presets".into(), json!({}));
    out
}

fn blocked(pre: &Obj) -> UpgradeError {
    let pick = |k: &str| -> Option<Vec<String>> {
        match pre.get(k) {
            Some(Value::Array(a)) if !a.is_empty() => Some(a.iter().map(pyval::str_).collect()),
            _ => None,
        }
    };
    let parts = pick("notes")
        .or_else(|| pick("target_errors"))
        .unwrap_or_else(|| vec!["upgrade blocked".into()]);
    UpgradeError(parts.join("; "))
}

pub fn apply(root: &Path) -> Result<Obj, UpgradeError> {
    let pre = preview(root)?;
    if pre["ok"] != json!(true) {
        return Err(blocked(&pre));
    }
    let lock = match acquire_store_lock(root, UPGRADE_LOCK_TAG) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(UpgradeError(lock_held_message(root)));
        }
        Err(e) => return Err(UpgradeError(oserror(&e, &root.join(LOCK_NAME)))),
    };
    let pre = match preview(root) {
        Ok(p) => p,
        Err(e) => {
            release_store_lock(&lock);
            return Err(e);
        }
    };
    if pre["ok"] != json!(true) {
        release_store_lock(&lock);
        return Err(blocked(&pre));
    }
    // On any failure from here the lock is left: a partial upgrade needs an
    // operator to check the store.
    let schema = load_schema(root).map_err(|e| {
        UpgradeError(if e.is_empty() {
            "missing SCHEMA.json or CONTRACT.json".into()
        } else {
            e
        })
    })?;
    let contract_path = find_contract_path(root).map_err(|e| {
        UpgradeError(if e.is_empty() {
            "missing SCHEMA.json or CONTRACT.json".into()
        } else {
            e
        })
    })?;
    let live = load_strict(&contract_path).map_err(|e| UpgradeError(e.to_string()))?;
    let cname = contract_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !pyval::eq(&live, &Value::Object(schema.clone())) {
        return Err(UpgradeError(format!("{cname} is not strict JSON")));
    }
    let target = target_schema(&schema);
    let overlay = compat_overlay(&schema);
    let dest = overlay_path(root, COMPAT_ID);
    let io = |e: std::io::Error, p: &Path| UpgradeError(oserror(&e, p));
    if let Some(parent) = dest.parent() {
        match std::fs::create_dir(parent) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && parent.is_dir() => {}
            Err(e) => return Err(io(e, parent)),
        }
    }
    write_json(&dest, &Value::Object(overlay)).map_err(|e| io(e, &dest))?;
    write_receipt(
        root,
        COMPAT_ID,
        &[
            format!("{SCHEMA_D}/{COMPAT_ID}.json"),
            format!("{SCHEMA_D}/{COMPAT_ID}.receipt.json"),
        ],
        Some(&[]),
    )
    .map_err(|e| io(e, root))?;
    let mut tmp_name = contract_path.clone().into_os_string();
    tmp_name.push(".upgrade");
    let tmp = PathBuf::from(tmp_name);
    std::fs::write(&tmp, crate::pyjson::dumps2(&Value::Object(target)) + "\n").map_err(|e| io(e, &tmp))?;
    std::fs::rename(&tmp, &contract_path).map_err(|e| io(e, &tmp))?;
    release_store_lock(&lock);
    let mut out = Obj::new();
    out.insert("ok".into(), json!(true));
    out.insert("from".into(), pre["from"].clone());
    out.insert("to".into(), json!("2.0"));
    out.insert("compat_contribution".into(), json!(COMPAT_ID));
    out.insert("recall_enabled".into(), json!(false));
    out.insert("schema".into(), json!(cname));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_exclusive_and_owned() {
        let root = pyval::test_dir("schema_upgrade_lock");
        let lock = acquire_store_lock(&root, NEW_LOCK_TAG).unwrap();
        let again = acquire_store_lock(&root, NEW_LOCK_TAG).unwrap_err();
        assert_eq!(again.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(lock_held_message(&root).contains("a schema new is running"));
        let other = StoreLock {
            path: lock.path.clone(),
            content: "x\n".into(),
            fd: None,
            recovered: false,
        };
        assert!(!release_store_lock(&other));
        assert!(release_store_lock(&lock));
        assert!(!lock.path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    // Same sequence as Python `acquire_store_lock` / `release_store_lock`.
    #[cfg(unix)]
    #[test]
    fn resumable_lock_reclaims_only_its_own_dead_lease() {
        let root = pyval::test_dir("schema_upgrade_resume_lock");
        let tag = "resume:jdex-publish 01J abc";
        let lock = acquire_store_lock(&root, tag).unwrap();
        assert!(lock.fd.is_some() && !lock.recovered);
        assert_eq!(std::fs::read_to_string(&lock.path).unwrap(), lock.content);
        let kind = |t: &str| acquire_store_lock(&root, t).unwrap_err().kind();
        assert_eq!(kind(tag), std::io::ErrorKind::AlreadyExists);
        assert_eq!(kind(NEW_LOCK_TAG), std::io::ErrorKind::AlreadyExists);
        // The process died: its lease is gone but the lock file remains.
        sys::release_lease(lock.fd.unwrap());
        assert_eq!(kind("resume:jdex-publish 01J other"), std::io::ErrorKind::AlreadyExists);
        let again = acquire_store_lock(&root, tag).unwrap();
        assert!(again.recovered);
        assert_eq!(again.content, lock.content);
        let names: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![LOCK_NAME]);
        assert!(release_store_lock(&again));
        assert!(!again.path.exists());
        let replaced = acquire_store_lock(&root, tag).unwrap();
        std::fs::remove_file(&replaced.path).unwrap();
        std::fs::write(&replaced.path, &replaced.content).unwrap();
        assert!(!release_store_lock(&replaced));
        assert!(replaced.path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Another thread spawning processes must not keep a refused or released
    /// lease alive through the descriptor copy its child holds until `exec`.
    #[cfg(unix)]
    #[test]
    fn resumable_lock_reclaim_is_immune_to_concurrent_spawns() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = pyval::test_dir("schema_upgrade_resume_spawns");
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let spawners: Vec<_> = (0..4)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let _ = std::process::Command::new("true").status();
                    }
                })
            })
            .collect();
        let tag = "resume:jdex-publish 01J abc";
        let refused = (0..300)
            .filter(|_| {
                let lock = acquire_store_lock(&root, tag).unwrap();
                sys::release_lease(lock.fd.unwrap());
                let other = acquire_store_lock(&root, "resume:jdex-publish 01J other").unwrap_err();
                assert_eq!(other.kind(), std::io::ErrorKind::AlreadyExists);
                match acquire_store_lock(&root, tag) {
                    Ok(again) => !release_store_lock(&again),
                    Err(_) => std::fs::remove_file(root.join(LOCK_NAME)).is_ok(),
                }
            })
            .count();
        stop.store(true, Ordering::Relaxed);
        spawners.into_iter().for_each(|s| s.join().unwrap());
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(refused, 0, "{refused} of 300 dead leases could not be reclaimed");
    }

    #[test]
    fn compat_overlay_and_target() {
        let schema = json!({
            "schema_version": "1.0",
            "recall": {"enabled": true, "x": 1},
            "compile": {"page_contract": {"required": ["title"]}},
            "templates": {"by_type": {"note": {"frontmatter": {"required": ["a", "b"]}}, "bad": 1}},
        });
        let ov = compat_overlay(schema.as_object().unwrap());
        assert_eq!(
            Value::Object(ov),
            json!({"contribution_id": COMPAT_ID, "claimed_folders": [], "bindings": {
                "page-contract": {"kind": "page_contract", "predicate": {"required": ["title"]}},
                "type-note": {"kind": "page_contract", "applies_to": {"types": ["note"]}, "predicate": {"required": ["a", "b"]}},
            }, "presets": {}})
        );
        let t = target_schema(schema.as_object().unwrap());
        assert_eq!(t["recall"], json!({"enabled": false, "x": 1}));
        assert_eq!(t["schema_version"], "2.0");
    }
}

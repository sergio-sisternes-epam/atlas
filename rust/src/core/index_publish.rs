//! Port of `scripts/atlas_cli/core/index_publish.py`: atomic generation
//! publish and a simple builder lock for derived indexes.
//!
//! A builder takes `<parent>/.lock` (an [`OwnedLock`]), builds into
//! `<parent>/.tmp-<name>`, fsyncs, then publishes with one rename of the
//! directory and one of the pointer file inside [`critical_section`]. A caller
//! that finds the lock held polls for up to [`LOCK_WAIT_SECONDS`]; if a fresh
//! generation appears it is used, otherwise [`IndexBusy`] is returned.

use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::owned_lock::{OwnedLock, TAKEOVER_STALE_SECONDS};

pub const LOCK_NAME: &str = ".lock";
pub const LOCK_STALE_SECONDS: f64 = 600.0;
pub const LOCK_WAIT_SECONDS: f64 = 5.0;
pub const LOCK_POLL_SECONDS: f64 = 0.1;
pub const TMP_PREFIX: &str = ".tmp-";
pub const LOCK_LOST_MESSAGE: &str = "index build lock lost (lock_lost); generation not published";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyKind {
    /// `IndexBusy`: another builder holds the lock and no fresh generation appeared.
    Busy,
    /// `LockLost` (`code = "lock_lost"`; an `IndexBusy` and an `OwnershipLost`).
    LockLost,
    /// An `OSError` Python lets propagate from taking the lock.
    Os,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexBusy {
    pub message: String,
    pub kind: BusyKind,
}

impl IndexBusy {
    pub fn busy(message: impl Into<String>) -> Self {
        IndexBusy {
            message: message.into(),
            kind: BusyKind::Busy,
        }
    }
    pub fn lock_lost() -> Self {
        IndexBusy {
            message: LOCK_LOST_MESSAGE.into(),
            kind: BusyKind::LockLost,
        }
    }
    pub fn is_lock_lost(&self) -> bool {
        self.kind == BusyKind::LockLost
    }
    /// `isinstance(e, IndexBusy)` (false for a propagated `OSError`).
    pub fn is_busy(&self) -> bool {
        self.kind != BusyKind::Os
    }
    /// `getattr(e, "code", None)`.
    pub fn code(&self) -> Option<&'static str> {
        if self.is_lock_lost() { Some("lock_lost") } else { None }
    }
}

impl std::fmt::Display for IndexBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub fn new_name(prefix: &str) -> String {
    format!("{prefix}{}", &super::owned_lock::uuid4_hex()[..8])
}

/// Best-effort fsync of a file or directory.
pub fn fsync_path(path: &Path) {
    if path.is_dir() && cfg!(windows) {
        return;
    }
    if let Ok(f) = std::fs::File::open(path) {
        let _ = f.sync_all();
    }
}

fn rglob(path: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(path) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        out.push(p.clone());
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            rglob(&p, out);
        }
    }
}

pub fn fsync_tree(path: &Path) {
    let mut all = Vec::new();
    rglob(path, &mut all);
    all.sort();
    for child in &all {
        if child.is_file() && !child.is_symlink() {
            fsync_path(child);
        }
    }
    let mut dirs: Vec<&PathBuf> = all.iter().filter(|p| p.is_dir()).collect();
    dirs.sort();
    dirs.reverse();
    for d in dirs {
        fsync_path(d);
    }
    fsync_path(path);
}

/// Write `target` via a unique temp sibling, fsync and rename
/// (`json.dumps(data, indent=2, sort_keys=True) + "\n"`).
pub fn write_json_atomic(target: &Path, data: &Value) -> std::io::Result<()> {
    let parent = target
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&parent)?;
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = parent.join(format!("{TMP_PREFIX}{name}.{}.{}", std::process::id(), new_name("")));
    let result = (|| {
        let mut fh = std::fs::File::create(&tmp)?;
        let text = crate::pyjson::dumps_with(data, &crate::pyjson::Opts::indent(2).sorted()) + "\n";
        fh.write_all(text.as_bytes())?;
        fh.flush()?;
        fh.sync_all()?;
        drop(fh);
        std::fs::rename(&tmp, target)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    fsync_path(&parent);
    Ok(())
}

/// Atomically move a fully written temp generation to its final name.
pub fn publish_dir(tmp_dir: &Path, dest: &Path) -> std::io::Result<()> {
    fsync_tree(tmp_dir);
    let parent = dest
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&parent)?;
    replace_dir(tmp_dir, dest)?;
    fsync_path(&parent);
    Ok(())
}

/// `os.replace` for directories: replaces an empty destination directory, like POSIX rename.
fn replace_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::rename(src, dest)
}

/// Remove leftover `.tmp-*` entries (only safe while holding the lock).
pub fn clean_temp(parent: &Path) {
    if !parent.is_dir() {
        return;
    }
    let Ok(rd) = std::fs::read_dir(parent) else { return };
    for entry in rd.flatten() {
        let child = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(TMP_PREFIX) || child.is_symlink() {
            continue;
        }
        if child.is_dir() {
            let _ = std::fs::remove_dir_all(&child);
        } else {
            let _ = std::fs::remove_file(&child);
        }
    }
}

/// `<parent>/.lock` with an owner token; only the owner releases it.
pub fn build_lock(parent: &Path) -> OwnedLock {
    OwnedLock::new(parent, LOCK_NAME, LOCK_STALE_SECONDS, TAKEOVER_STALE_SECONDS)
}

/// Hold the lock's takeover guard around a publish step; `LockLost` if no longer ours.
///
/// `None` (no lock) runs the step unguarded.
pub fn critical_section<T, E: From<IndexBusy>>(
    lock: Option<&mut OwnedLock>,
    f: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    match lock {
        None => f(),
        Some(l) => l.owned_critical_section(|_m| E::from(IndexBusy::lock_lost()), f),
    }
}

/// Rename generations aside to `<into>/.tmp-retired-*` (cheap; call in the critical section).
pub fn retire(paths: &[PathBuf], into: &Path) -> Vec<PathBuf> {
    let mut moved = Vec::new();
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let aside = into.join(format!("{TMP_PREFIX}retired-{name}-{}", new_name("")));
        if std::fs::rename(path, &aside).is_err() {
            continue;
        }
        moved.push(aside);
    }
    moved
}

pub fn discard(paths: &[PathBuf]) {
    for p in paths {
        let _ = std::fs::remove_dir_all(p);
    }
}

/// `LockLost` unless `lock` is still ours (call before publishing).
pub fn ensure_owned(lock: Option<&mut OwnedLock>) -> Result<(), IndexBusy> {
    if let Some(l) = lock
        && !l.still_owned()
    {
        return Err(IndexBusy::lock_lost());
    }
    Ok(())
}

pub fn lock_lost_warning() -> Value {
    json!({
        "code": "lock_lost",
        "level": "debug",
        "message": "index builder lock was taken over by another builder before release",
    })
}

/// Return `(result, built)`: a fresh generation found while waiting, or a new build.
///
/// `fresh` is re-checked after taking the lock so two builders racing for the
/// same digest build once. `build` receives the lock and must publish only
/// inside [`critical_section`]. A lock found taken over at release time
/// appends a `lock_lost` debug warning to `warnings`.
pub fn locked_build<T, E: From<IndexBusy>>(
    parent: &Path,
    mut fresh: impl FnMut() -> Option<T>,
    build: impl FnOnce(&mut OwnedLock) -> Result<T, E>,
    wait: Option<f64>,
    warnings: Option<&mut Vec<Value>>,
) -> Result<(T, bool), E> {
    let mut lock = build_lock(parent);
    let budget = wait.unwrap_or(LOCK_WAIT_SECONDS);
    let deadline = Instant::now() + Duration::from_secs_f64(budget.max(0.0));
    loop {
        let got = lock.try_acquire().map_err(|e| {
            // Python's OSError names the parent when its `mkdir` failed, else the lock file.
            let failed = if lock.parent.is_dir() { &lock.path } else { &lock.parent };
            E::from(IndexBusy {
                message: super::jsonutil::oserror(&e, failed),
                kind: BusyKind::Os,
            })
        })?;
        if got {
            break;
        }
        if let Some(found) = fresh() {
            return Ok((found, false));
        }
        if Instant::now() >= deadline {
            return Err(E::from(IndexBusy::busy(format!(
                "index build in progress (lock {} held)",
                LOCK_NAME
            ))));
        }
        std::thread::sleep(Duration::from_secs_f64(LOCK_POLL_SECONDS));
    }
    let result = match fresh() {
        Some(found) => Ok((found, false)),
        None => {
            clean_temp(parent);
            build(&mut lock).map(|r| (r, true))
        }
    };
    if !lock.release()
        && lock.lost
        && let Some(w) = warnings
    {
        w.push(lock_lost_warning());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("index-publish-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn locked_build_builds_once_and_busy_when_held() {
        let d = scratch("build");
        std::fs::write(d.join(".tmp-old"), "x").unwrap();
        let r: Result<(i32, bool), IndexBusy> =
            locked_build(&d, || None, |lock| critical_section(Some(lock), || Ok(5)), None, None);
        assert_eq!(r.unwrap(), (5, true));
        assert!(!d.join(".tmp-old").exists());
        assert!(!d.join(".lock").exists());

        let mut holder = build_lock(&d);
        assert!(holder.try_acquire().unwrap());
        let r: Result<(i32, bool), IndexBusy> = locked_build(&d, || None, |_| Ok(1), Some(0.0), None);
        assert_eq!(r.unwrap_err().message, "index build in progress (lock .lock held)");
        let r: Result<(i32, bool), IndexBusy> = locked_build(&d, || Some(9), |_| Ok(1), Some(0.0), None);
        assert_eq!(r.unwrap(), (9, false));
        assert!(holder.release());
    }

    #[test]
    fn json_atomic_sorted() {
        let d = scratch("json");
        let t = d.join("sub/ptr.json");
        write_json_atomic(&t, &json!({"b": 1, "a": [2]})).unwrap();
        assert_eq!(
            std::fs::read_to_string(&t).unwrap(),
            "{\n  \"a\": [\n    2\n  ],\n  \"b\": 1\n}\n"
        );
    }
}

//! Port of `scripts/atlas_cli/core/owned_lock.py`: owner-token lock file
//! shared by index builders and mesh writers.
//!
//! A holder creates `<parent>/<name>` with `O_CREAT | O_EXCL` and writes JSON
//! with a per-acquisition `owner` token, pid, host and `created_at`. A lock
//! older than `stale_seconds`, or whose pid is gone on this host, is stale: a
//! new holder renames it aside to `<name>.stale-<owner>-<rand>` and then
//! creates its own. Only the owner releases a lock, and a holder checks it
//! still owns the lock before publishing anything. Takeover and release both
//! run under a short-lived `<name>.takeover` guard (see the Python module
//! docstring for the full protocol).

use serde_json::{Value, json};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const TAKEOVER_STALE_SECONDS: f64 = 30.0;
/// How long a takeover waits for a busy guard (release waits until it is stale).
pub const GUARD_WAIT_SECONDS: f64 = 2.0;
pub const GUARD_POLL_SECONDS: f64 = 0.005;

/// The lock no longer carries our token (or the guard stayed busy); nothing was written.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnershipLost(pub String);

impl std::fmt::Display for OwnershipLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `uuid.uuid4().hex`.
pub fn uuid4_hex() -> String {
    let mut b = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b))
        .is_ok();
    if !ok {
        use sha2::{Digest, Sha256};
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let seed = format!("{:?}{}{}", SystemTime::now(), std::process::id(), n);
        b.copy_from_slice(&Sha256::digest(seed.as_bytes())[..16]);
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    crate::util::hex(&b)
}

fn new_name() -> String {
    uuid4_hex()[..8].to_string()
}

/// `time.time()`.
pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// `socket.gethostname()`.
pub fn gethostname() -> String {
    if let Ok(h) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        return h.trim_end_matches('\n').to_string();
    }
    std::process::Command::new("hostname")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn pid_alive(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    if cfg!(windows) {
        return true;
    }
    if Path::new("/proc/self").exists() {
        return Path::new(&format!("/proc/{pid}")).exists();
    }
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(true)
}

fn mtime(path: &Path) -> Option<f64> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(match m.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    })
}

fn number(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

fn get<'a>(info: &'a Option<Value>, key: &str) -> Option<&'a Value> {
    info.as_ref().and_then(|i| i.get(key))
}

fn owner_is(info: &Option<Value>, owner: &str) -> bool {
    get(info, "owner").and_then(Value::as_str) == Some(owner)
}

fn create_excl(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o644);
    }
    o.open(path)
}

fn sleep(secs: f64) {
    std::thread::sleep(Duration::from_secs_f64(secs));
}

/// `<parent>/<name>` with an owner token; only the owner releases it.
#[derive(Debug, Clone)]
pub struct OwnedLock {
    pub parent: PathBuf,
    pub name: String,
    pub path: PathBuf,
    pub stale_seconds: f64,
    pub takeover_stale_seconds: f64,
    pub owner: String,
    pub held: bool,
    pub lost: bool,
}

impl OwnedLock {
    pub fn new(parent: &Path, name: &str, stale_seconds: f64, takeover_stale_seconds: f64) -> Self {
        OwnedLock {
            parent: parent.to_path_buf(),
            name: name.to_string(),
            path: parent.join(name),
            stale_seconds,
            takeover_stale_seconds,
            owner: uuid4_hex(),
            held: false,
            lost: false,
        }
    }

    fn read(path: &Path) -> Option<Value> {
        let bytes = std::fs::read(path).ok()?;
        let text = String::from_utf8(bytes).ok()?;
        match super::jsonutil::loads(&text) {
            Ok(v @ Value::Object(_)) => Some(v),
            _ => None,
        }
    }

    pub fn info(&self) -> Option<Value> {
        Self::read(&self.path)
    }

    pub fn age(&self, info: Option<&Value>) -> Option<f64> {
        let owned;
        let info = match info {
            Some(i) => Some(i),
            None => {
                owned = self.info();
                owned.as_ref()
            }
        };
        let created = info.and_then(|i| i.get("created_at").or_else(|| i.get("created")));
        if let Some(c) = number(created) {
            return Some(now() - c);
        }
        mtime(&self.path).map(|m| now() - m)
    }

    pub fn is_stale(&self, info: Option<&Value>) -> bool {
        let owned;
        let info = match info {
            Some(i) => Some(i),
            None => {
                owned = self.info();
                owned.as_ref()
            }
        };
        if let Some(age) = self.age(info)
            && age > self.stale_seconds
        {
            return true;
        }
        let pid = info.and_then(|i| i.get("pid"));
        let host = info.and_then(|i| i.get("host"));
        if host.and_then(Value::as_str) == Some(gethostname().as_str())
            && let Some(p) = pid.and_then(Value::as_i64)
        {
            return !pid_alive(p);
        }
        false
    }

    /// True while the lock file carries our token.
    pub fn still_owned(&mut self) -> bool {
        if !self.held {
            return false;
        }
        if owner_is(&self.info(), &self.owner) {
            return true;
        }
        let token = self.acquire_guard(GUARD_WAIT_SECONDS);
        let owned = owner_is(&self.info(), &self.owner);
        if let Some(t) = token {
            self.release_guard(&t);
        }
        if !owned {
            self.lost = true;
        }
        owned
    }

    /// Run the caller's commit step while holding the takeover guard and the lock.
    ///
    /// Raises `lost(message)` before running `f` if the lock is no longer ours
    /// or the guard cannot be taken.
    pub fn owned_critical_section<T, E>(
        &mut self,
        lost: impl Fn(String) -> E,
        f: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        if !self.held {
            return Err(lost(format!("{} is not held; not written", self.path.display())));
        }
        let token = match self.acquire_guard(self.takeover_stale_seconds + GUARD_WAIT_SECONDS) {
            Some(t) => t,
            None => {
                return Err(lost(format!(
                    "{} stayed busy; not written",
                    self.guard_path().display()
                )));
            }
        };
        let result = if !owner_is(&self.info(), &self.owner) {
            self.lost = true;
            Err(lost(format!(
                "{} was taken over by another holder (lock_lost); not written",
                self.path.display()
            )))
        } else {
            f()
        };
        self.release_guard(&token);
        result
    }

    fn create(&mut self) -> std::io::Result<bool> {
        let mut file = match create_excl(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
            Err(e) => return Err(e),
        };
        let body = json!({
            "owner": self.owner,
            "pid": std::process::id(),
            "host": gethostname(),
            "created_at": now(),
        });
        file.write_all((crate::pyjson::dumps(&body) + "\n").as_bytes())?;
        file.sync_all()?;
        drop(file);
        self.held = true;
        self.lost = false;
        Ok(true)
    }

    /// Put back a file we renamed by mistake, without clobbering a newer one.
    fn restore(aside: &Path, path: &Path) {
        if std::fs::hard_link(aside, path).is_err() {
            return;
        }
        let _ = std::fs::remove_file(aside);
    }

    fn identity(path: &Path) -> Option<(u64, i128)> {
        let st = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some((st.ino(), st.mtime() as i128 * 1_000_000_000 + st.mtime_nsec() as i128))
        }
        #[cfg(not(unix))]
        {
            let m = st.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos() as i128;
            Some((0, m))
        }
    }

    // --- takeover guard ---------------------------------------------------

    fn guard_path(&self) -> PathBuf {
        self.parent.join(format!("{}.takeover", self.name))
    }

    fn guard_stale(&self, info: &Option<Value>, guard: &Path) -> bool {
        if let Some(c) = number(get(info, "created_at")) {
            return now() - c > self.takeover_stale_seconds;
        }
        match mtime(guard) {
            Some(m) => now() - m > self.takeover_stale_seconds,
            None => false,
        }
    }

    /// Remove an abandoned guard, but only the one we judged stale (by its owner token).
    fn break_guard(&self, guard: &Path) {
        let seen_id = Self::identity(guard);
        let seen = Self::read(guard);
        if seen_id.is_none() || !self.guard_stale(&seen, guard) {
            return;
        }
        let aside = self.parent.join(format!("{}.takeover-stale-{}", self.name, new_name()));
        if std::fs::rename(guard, &aside).is_err() {
            return;
        }
        let aside_info = Self::read(&aside);
        if Self::identity(&aside) != seen_id || get(&aside_info, "owner") != get(&seen, "owner") {
            // Someone replaced the stale guard between our read and our rename: put theirs back.
            Self::restore(&aside, guard);
            return;
        }
        let _ = std::fs::remove_file(&aside);
    }

    /// Create `<name>.takeover` (`O_EXCL`) with our own token; `None` after `wait` seconds.
    fn acquire_guard(&self, wait: f64) -> Option<String> {
        let guard = self.guard_path();
        let deadline = Instant::now() + Duration::from_secs_f64(wait);
        loop {
            let token = uuid4_hex();
            let mut file = match create_excl(&guard) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    self.break_guard(&guard);
                    if Instant::now() >= deadline {
                        return None;
                    }
                    sleep(GUARD_POLL_SECONDS);
                    continue;
                }
                // Python lets other OSErrors propagate; treat them as a busy guard.
                Err(_) => return None,
            };
            let body = json!({"owner": token, "pid": std::process::id(), "created_at": now()});
            let _ = file.write_all((crate::pyjson::dumps(&body) + "\n").as_bytes());
            return Some(token);
        }
    }

    /// Remove the guard only if it is still the one we created.
    fn release_guard(&self, token: &str) {
        let guard = self.guard_path();
        let private = self.parent.join(format!("{}.takeover-release-{token}", self.name));
        if std::fs::rename(&guard, &private).is_err() {
            return;
        }
        if !owner_is(&Self::read(&private), token) {
            Self::restore(&private, &guard);
            return;
        }
        let _ = std::fs::remove_file(&private);
    }

    // --- lock -------------------------------------------------------------

    /// Under the guard, rename the stale lock we read aside and create ours.
    ///
    /// `Some(true)`: we own the lock. `Some(false)`: someone else does (or the
    /// guard stayed busy). `None`: the lock vanished meanwhile; try again.
    fn take_over(&mut self, seen: &Option<Value>, seen_id: Option<(u64, i128)>) -> std::io::Result<Option<bool>> {
        let token = match self.acquire_guard(GUARD_WAIT_SECONDS) {
            Some(t) => t,
            None => return Ok(Some(false)),
        };
        let result = (|| {
            let now_id = Self::identity(&self.path);
            if now_id.is_none() {
                return Ok(None);
            }
            if now_id != seen_id || &self.info() != seen {
                return Ok(Some(false));
            }
            let stale_owner = match get(seen, "owner") {
                Some(v) if super::meshfile::truthy(v) => super::meshfile::py_str(v),
                _ => "unknown".to_string(),
            };
            let aside = self
                .parent
                .join(format!("{}.stale-{stale_owner}-{}", self.name, new_name()));
            if std::fs::rename(&self.path, &aside).is_err() {
                return Ok(Some(false));
            }
            if &Self::read(&aside) != seen || Self::identity(&aside) != seen_id {
                // Only possible if the guard itself was broken as stale meanwhile.
                Self::restore(&aside, &self.path);
                return Ok(Some(false));
            }
            let _ = std::fs::remove_file(&aside);
            self.create().map(Some)
        })();
        self.release_guard(&token);
        result
    }

    /// Errors only on unexpected OS failures (Python propagates the OSError).
    pub fn try_acquire(&mut self) -> std::io::Result<bool> {
        std::fs::create_dir_all(&self.parent)?;
        for _ in 0..5 {
            if self.create()? {
                return Ok(true);
            }
            let seen_id = Self::identity(&self.path);
            if seen_id.is_none() {
                continue;
            }
            let seen = self.info();
            let now_id = Self::identity(&self.path);
            if now_id.is_none() {
                continue;
            }
            if now_id != seen_id || !self.is_stale_seen(&seen) {
                return Ok(false);
            }
            if let Some(got) = self.take_over(&seen, seen_id)? {
                return Ok(got);
            }
        }
        Ok(false)
    }

    /// `is_stale(seen)` where `seen` may be `None` (Python then re-reads).
    fn is_stale_seen(&self, seen: &Option<Value>) -> bool {
        self.is_stale(seen.as_ref())
    }

    /// Remove the lock only if we still own it; `false` (and `lost`) otherwise.
    pub fn release(&mut self) -> bool {
        if !self.held {
            return false;
        }
        self.held = false;
        let token = match self.acquire_guard(self.takeover_stale_seconds + GUARD_WAIT_SECONDS) {
            Some(t) => t,
            None => return false,
        };
        let result = (|| {
            if !owner_is(&self.info(), &self.owner) {
                self.lost = true;
                return false;
            }
            let private = self.parent.join(format!("{}.release-{}", self.name, self.owner));
            if std::fs::rename(&self.path, &private).is_err() {
                self.lost = true;
                return false;
            }
            if !owner_is(&Self::read(&private), &self.owner) {
                Self::restore(&private, &self.path);
                self.lost = true;
                return false;
            }
            let _ = std::fs::remove_file(&private);
            true
        })();
        self.release_guard(&token);
        result
    }
}

/// `str(OSError)` without the filename, e.g. `[Errno 13] Permission denied`.
pub fn strerror(e: &std::io::Error) -> String {
    let s = e.to_string();
    s.split(" (os error").next().unwrap_or(&s).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("owned-lock-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn acquire_release_and_contention() {
        let d = scratch("basic");
        let mut a = OwnedLock::new(&d, ".lock", 600.0, 30.0);
        let mut b = OwnedLock::new(&d, ".lock", 600.0, 30.0);
        assert!(a.try_acquire().unwrap());
        assert!(!b.try_acquire().unwrap());
        assert!(a.still_owned());
        let r: Result<i32, OwnershipLost> = a.owned_critical_section(OwnershipLost, || Ok(7));
        assert_eq!(r.unwrap(), 7);
        assert!(a.release());
        assert!(!d.join(".lock").exists());
        assert!(!d.join(".lock.takeover").exists());
        assert!(b.try_acquire().unwrap());
        assert!(b.release());
    }

    #[test]
    fn stale_lock_is_taken_over_and_loser_cannot_write() {
        let d = scratch("stale");
        let mut a = OwnedLock::new(&d, ".lock", 600.0, 30.0);
        assert!(a.try_acquire().unwrap());
        // Make the holder look ancient.
        std::fs::write(
            d.join(".lock"),
            format!(
                "{{\"owner\": \"{}\", \"pid\": 1, \"host\": \"elsewhere\", \"created_at\": 1.0}}\n",
                a.owner
            ),
        )
        .unwrap();
        let mut b = OwnedLock::new(&d, ".lock", 600.0, 30.0);
        assert!(b.try_acquire().unwrap());
        let r: Result<(), OwnershipLost> = a.owned_critical_section(OwnershipLost, || Ok(()));
        assert!(r.unwrap_err().0.contains("lock_lost"));
        assert!(a.lost);
        assert!(!a.release());
        assert!(b.release());
    }

    #[test]
    fn uuid_shape() {
        let u = uuid4_hex();
        assert_eq!(u.len(), 32);
        assert_eq!(&u[12..13], "4");
    }
}

//! Port of `scripts/atlas_cli/core/migration_refs.py`: coordinate the
//! protected baseline and writer lock across checkouts.

use std::path::Path;

use chrono::{Duration, Utc};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::core::deployment::deployment;
use crate::core::fleet_policy::Instant;
use crate::core::fleet_policy::pydt::{self, PyDateTime};
use crate::core::gitcmd::{self, GitError};
use crate::core::pyval;

pub const LOCK: &str = "refs/atlas-lock/migration";
pub const ATLAS: &str = "refs/heads/atlas";

const LFS_SPEC: &str = "version https://git-lfs.github.com/spec/v1";

/// The errors Python raises here: `gitcmd.GitError` or a `ValueError`
/// (deployment configuration, JSON, `int()` and `fromisoformat` failures).
#[derive(Debug, Clone, PartialEq)]
pub enum RefsError {
    Git(GitError),
    Value(String),
}

impl std::fmt::Display for RefsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RefsError::Git(e) => f.write_str(&e.0),
            RefsError::Value(m) => f.write_str(m),
        }
    }
}

impl From<GitError> for RefsError {
    fn from(e: GitError) -> Self {
        RefsError::Git(e)
    }
}

fn git_err(msg: &str) -> RefsError {
    RefsError::Git(GitError(msg.to_string()))
}

fn out(root: &Path, args: &[&str]) -> Result<String, GitError> {
    gitcmd::out(root, args, true)
}

fn now() -> Instant {
    pydt::now_utc()
}

/// `secrets.token_hex(16)`.
fn token_hex16() -> String {
    use std::io::Read;
    let mut b = [0u8; 16];
    match std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)) {
        Ok(()) => crate::util::hex(&b),
        Err(_) => pyval::uuid4_hex(),
    }
}

/// `remote_oid(root, ref)`: the oid `origin` advertises for `ref`, if any.
pub fn remote_oid(root: &Path, rref: &str) -> Result<Option<String>, GitError> {
    let rows = out(root, &["ls-remote", "--refs", "origin", rref])?;
    let suffix = format!("\t{rref}");
    Ok(rows
        .lines()
        .find(|row| row.ends_with(&suffix))
        .map(|row| row.split('\t').next().unwrap_or_default().to_string()))
}

/// `confirm_coverage(root, key, base)`: a baseline with LFS pointers needs
/// deployment-confirmed off-host backup coverage for this store and revision.
pub fn confirm_coverage(root: &Path, key: &str, base: &str) -> Result<(), RefsError> {
    let pointers = gitcmd::git(root, &["grep", "-lz", "-F", "-e", LFS_SPEC, base, "--"], false, None)?;
    if pointers.code == 1 {
        return Ok(());
    }
    if pointers.code != 0 {
        return Err(git_err("cannot inventory baseline LFS pointers"));
    }
    let names = String::from_utf8_lossy(&pointers.stdout).into_owned();
    for name in names.split('\0') {
        if name.is_empty() {
            continue;
        }
        let size = out(root, &["cat-file", "-s", name])?;
        let size: i64 = pyval::strip(&size).parse().map_err(|_| {
            RefsError::Value(format!(
                "invalid literal for int() with base 10: {}",
                crate::pyjson::py_repr_str(&size)
            ))
        })?;
        if size > 1024 {
            continue;
        }
        if !gitcmd::git(root, &["cat-file", "blob", name], true, None)?
            .stdout
            .starts_with(LFS_SPEC.as_bytes())
        {
            continue;
        }
        let doc = deployment(root).map_err(RefsError::Value)?;
        let covered = match doc.get("lfs_backups") {
            Some(Value::Object(coverage)) => matches!(coverage.get(key), Some(Value::String(b)) if b == base),
            _ => false,
        };
        if !covered {
            return Err(git_err(
                "LFS backup coverage is not confirmed for this store and baseline revision",
            ));
        }
        return Ok(());
    }
    Ok(())
}

fn holder(root: &Path) -> Result<String, RefsError> {
    let doc = deployment(root).map_err(RefsError::Value)?;
    let valid = Regex::new(r"^[a-z0-9][a-z0-9-]*$").unwrap();
    match doc.get("migration_holder") {
        Some(Value::String(h)) if valid.is_match(h) => Ok(h.clone()),
        _ => Err(git_err("deployment must identify the authenticated migration_holder")),
    }
}

/// `_check_blob(root, oid, mid, digest)`: the lock blob's expiry when it is
/// owned by this holder and plan.
pub fn check_blob(root: &Path, oid: &str, mid: &str, digest: &str) -> Result<Instant, RefsError> {
    let text = out(root, &["cat-file", "blob", oid])?;
    let blob = crate::core::jsonutil::loads(&text).map_err(|e| RefsError::Value(e.to_string()))?;
    let owned = match &blob {
        Value::Object(b) => {
            let holder = holder(root)?;
            let reason = Regex::new(&format!(
                "^{}[0-9a-f]{{32}}$",
                regex::escape(&format!("jdex {mid} {digest} "))
            ))
            .unwrap();
            matches!(b.get("holder"), Some(Value::String(h)) if *h == holder)
                && reason.is_match(&pyval::str_(b.get("reason").unwrap_or(&Value::Null)))
                && matches!(b.get("expires_at"), Some(Value::String(_)))
        }
        _ => false,
    };
    if !owned {
        return Err(git_err("migration lock is not owned by this holder and plan"));
    }
    let expires = blob["expires_at"].as_str().unwrap_or_default();
    match pydt::fromisoformat(expires).map_err(RefsError::Value)? {
        PyDateTime::Aware(t) => Ok(t),
        PyDateTime::Naive(_) => Err(git_err("invalid migration lock expiry")),
    }
}

/// `acquire(root, mid, digest)`: take (or resume) the remote writer lock.
pub fn acquire(root: &Path, mid: &str, digest: &str) -> Result<(), RefsError> {
    let local = format!("refs/atlas-client-lock/{mid}");
    let existing = gitcmd::out(root, &["rev-parse", "-q", "--verify", &local], false)?;
    let remote = remote_oid(root, LOCK)?;
    if remote.as_deref().is_some_and(|r| !r.is_empty() && r != existing) {
        return Err(git_err("migration lock held by another checkout"));
    }
    let remote_set = remote.as_deref().is_some_and(|r| !r.is_empty());
    if !existing.is_empty() {
        let expiry = check_blob(root, &existing, mid, digest)?;
        if expiry > now() {
            if !remote_set {
                // Interrupted after writing the local ref, before the server accepted it.
                gitcmd::git(
                    root,
                    &["push", "-q", "origin", &format!("{existing}:{LOCK}")],
                    true,
                    None,
                )?;
            }
            return Ok(());
        }
        if remote_set {
            release(root, mid, digest)?;
        } else {
            gitcmd::git(root, &["update-ref", "-d", &local, &existing], true, None)?;
        }
    }
    let expires = Utc::now() + Duration::hours(24);
    let mut blob = Map::new();
    blob.insert("holder".into(), json!(holder(root)?));
    blob.insert(
        "expires_at".into(),
        json!(format!("{}+00:00", expires.format("%Y-%m-%dT%H:%M:%S"))),
    );
    blob.insert("reason".into(), json!(format!("jdex {mid} {digest} {}", token_hex16())));
    let body = crate::pyjson::dumps(&Value::Object(blob));
    let oid = gitcmd::git(root, &["hash-object", "-w", "--stdin"], true, Some(body.as_bytes()))?;
    let oid = String::from_utf8_lossy(&oid.stdout).trim().to_string();
    gitcmd::git(root, &["update-ref", &local, &oid, ""], true, None)?;
    // Keep local ownership proof if the server accepted a push but its reply was lost.
    gitcmd::git(root, &["push", "-q", "origin", &format!("{oid}:{LOCK}")], true, None)?;
    Ok(())
}

/// `owned_lock(root, mid, digest, require_live=)`: our lock oid, still held remotely.
pub fn owned_lock(root: &Path, mid: &str, digest: &str, require_live: bool) -> Result<String, RefsError> {
    let oid = out(
        root,
        &["rev-parse", "--verify", &format!("refs/atlas-client-lock/{mid}")],
    )?;
    let expiry = check_blob(root, &oid, mid, digest)?;
    if remote_oid(root, LOCK)?.as_deref() != Some(oid.as_str()) {
        return Err(git_err("migration lock lost or held by another checkout"));
    }
    if require_live && expiry <= now() {
        return Err(git_err("migration lock expired; discard and re-plan"));
    }
    Ok(oid)
}

/// `release(root, mid, digest)`: compare-and-delete only our own control blob.
pub fn release(root: &Path, mid: &str, digest: &str) -> Result<(), RefsError> {
    let oid = owned_lock(root, mid, digest, false)?;
    gitcmd::git(
        root,
        &[
            "push",
            "-q",
            &format!("--force-with-lease={LOCK}:{oid}"),
            "origin",
            &format!(":{LOCK}"),
        ],
        true,
        None,
    )?;
    gitcmd::git(
        root,
        &["update-ref", "-d", &format!("refs/atlas-client-lock/{mid}"), &oid],
        true,
        None,
    )?;
    Ok(())
}

/// `check_cutover(root, mid, base, digest, publication=)`.
pub fn check_cutover(
    root: &Path,
    mid: &str,
    base: &str,
    digest: &str,
    publication: Option<&str>,
) -> Result<(), RefsError> {
    owned_lock(root, mid, digest, publication.is_none())?;
    let tag = format!("refs/tags/atlas-migration/pre-jdex-{mid}");
    if out(root, &["rev-parse", "--verify", &tag])? != base || remote_oid(root, &tag)?.as_deref() != Some(base) {
        return Err(git_err("protected migration baseline is missing or changed"));
    }
    let expected = publication.filter(|p| !p.is_empty()).unwrap_or(base);
    if remote_oid(root, ATLAS)?.as_deref() != Some(expected) {
        return Err(git_err(
            "unexpected remote atlas tip; publication uncertain, migration lock retained",
        ));
    }
    Ok(())
}

/// `secure_baseline(root, mid, base, local_only, digest)`.
pub fn secure_baseline(root: &Path, mid: &str, base: &str, local_only: bool, digest: &str) -> Result<(), RefsError> {
    let tag = format!("refs/tags/atlas-migration/pre-jdex-{mid}");
    let existing = gitcmd::out(root, &["rev-parse", "-q", "--verify", &tag], false)?;
    if existing.is_empty() {
        gitcmd::git(root, &["update-ref", &tag, base, ""], true, None)?;
    } else if existing != base {
        return Err(git_err("local baseline tag does not match the planned revision"));
    }
    if !local_only {
        if remote_oid(root, ATLAS)?.as_deref() != Some(base) {
            return Err(git_err("remote atlas tip is not the planned baseline"));
        }
        gitcmd::git(root, &["push", "-q", "origin", &format!("{tag}:{tag}")], true, None)?;
        check_cutover(root, mid, base, digest, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn git(root: &Path, args: &[&str]) -> String {
        gitcmd::out(root, args, true).unwrap()
    }

    /// A checkout with an `origin` bare remote whose `atlas` branch is the baseline.
    fn fixture(name: &str) -> (PathBuf, String) {
        let dir = pyval::test_dir(name);
        let remote = dir.join("remote.git");
        let root = dir.join("store");
        git(&dir, &["init", "-q", "--bare", &crate::core::paths::s(&remote)]);
        fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "--initial-branch=atlas"]);
        fs::write(root.join("a.md"), "a\n").unwrap();
        git(&root, &["add", "-A"]);
        git(
            &root,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "commit",
                "-q",
                "-m",
                "base",
            ],
        );
        git(&root, &["remote", "add", "origin", &crate::core::paths::s(&remote)]);
        git(&root, &["push", "-q", "origin", "atlas"]);
        let base = git(&root, &["rev-parse", "HEAD"]);
        (root, base)
    }

    #[test]
    fn remote_oid_and_coverage_without_pointers() {
        let (root, base) = fixture("mr-remote");
        assert_eq!(remote_oid(&root, ATLAS).unwrap(), Some(base.clone()));
        assert_eq!(remote_oid(&root, LOCK).unwrap(), None);
        assert_eq!(confirm_coverage(&root, "k", &base), Ok(()));
        let _ = fs::remove_dir_all(root.parent().unwrap());
    }

    #[test]
    fn coverage_requires_deployment_for_pointers() {
        let (root, _) = fixture("mr-lfs");
        fs::write(
            root.join("big.bin"),
            "version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 3\n",
        )
        .unwrap();
        git(&root, &["add", "-A"]);
        git(
            &root,
            &["-c", "user.name=T", "-c", "user.email=t@e", "commit", "-q", "-m", "lfs"],
        );
        let head = git(&root, &["rev-parse", "HEAD"]);
        // No deployment file under this XDG_CONFIG_HOME (and none in /etc in CI).
        if !Path::new("/etc/atlas-client/deployment.json").exists() {
            let err = confirm_coverage(&root, "k", &head).unwrap_err();
            assert!(
                err.to_string() == "LFS backup coverage is not confirmed for this store and baseline revision"
                    || err.to_string() == "invalid deployment configuration",
                "{err}"
            );
        }
        let _ = fs::remove_dir_all(root.parent().unwrap());
    }

    #[test]
    fn check_blob_rejects_foreign_locks() {
        let (root, _) = fixture("mr-blob");
        let blob = br#"{"holder": "x", "expires_at": "2026-01-01T00:00:00+00:00", "reason": "jdex M D 0123"}"#;
        let oid = gitcmd::git(&root, &["hash-object", "-w", "--stdin"], true, Some(blob)).unwrap();
        let oid = String::from_utf8_lossy(&oid.stdout).trim().to_string();
        // Without a deployment pin the holder lookup fails first or the blob is foreign.
        let err = check_blob(&root, &oid, "M", "D").unwrap_err().to_string();
        assert!(
            err == "deployment must identify the authenticated migration_holder"
                || err == "migration lock is not owned by this holder and plan"
                || err == "invalid deployment configuration",
            "{err}"
        );
        let not_json = gitcmd::git(&root, &["hash-object", "-w", "--stdin"], true, Some(b"xyz")).unwrap();
        let not_json = String::from_utf8_lossy(&not_json.stdout).trim().to_string();
        assert_eq!(
            check_blob(&root, &not_json, "M", "D").unwrap_err().to_string(),
            "Expecting value: line 1 column 1 (char 0)"
        );
        let _ = fs::remove_dir_all(root.parent().unwrap());
    }
}

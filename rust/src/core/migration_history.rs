//! Port of `scripts/atlas_cli/core/migration_history.py`: reconstruct
//! migration lineage from Git, not today's folder contents.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::core::gitcmd::{self, GitError};
use crate::core::paths::{self, has_symlink_component};
use crate::core::pyval;
use crate::core::redirects;

type Obj = Map<String, Value>;

pub const MIGRATION_DIR: &str = ".atlas/jdex-migration";

static REVISION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[0-9a-f]{40}|[0-9a-f]{64})$").unwrap());

thread_local! {
    static STAGING: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// The `staging_rollback(root)` context: restores the previous value on drop.
pub struct StagingRollback {
    previous: Option<PathBuf>,
}

impl Drop for StagingRollback {
    fn drop(&mut self) {
        let previous = self.previous.take();
        STAGING.with(|s| *s.borrow_mut() = previous);
    }
}

/// `with staging_rollback(root):` — keep the guard alive for the block.
pub fn staging_rollback(root: &Path) -> StagingRollback {
    let previous = STAGING.with(|s| s.replace(Some(paths::resolve(root))));
    StagingRollback { previous }
}

fn staging() -> Option<PathBuf> {
    STAGING.with(|s| s.borrow().clone())
}

/// The errors Python raises here: `gitcmd.GitError`, `ValueError` (JSON and
/// lineage checks, `OSError` reads mapped to their text) and `ReusedPath`.
#[derive(Debug, Clone, PartialEq)]
pub enum HistoryError {
    Git(GitError),
    Value(String),
    /// `ReusedPath(ValueError)`.
    Reused(String),
    Os(String),
}

impl std::fmt::Display for HistoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HistoryError::Git(e) => f.write_str(&e.0),
            HistoryError::Value(m) | HistoryError::Reused(m) | HistoryError::Os(m) => f.write_str(m),
        }
    }
}

impl From<GitError> for HistoryError {
    fn from(e: GitError) -> Self {
        HistoryError::Git(e)
    }
}

fn value_err(msg: &str) -> HistoryError {
    HistoryError::Value(msg.to_string())
}

/// An insertion-ordered `dict[str, str]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PathMap {
    order: Vec<String>,
    map: HashMap<String, String>,
}

impl PathMap {
    pub fn get(&self, key: &str) -> Option<&String> {
        self.map.get(key)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    pub fn insert(&mut self, key: String, value: String) {
        if !self.map.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.map.insert(key, value);
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.order.iter()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.order.iter().map(|k| (k, &self.map[k]))
    }
}

/// `tree(root, ref)`: path -> blob oid of every file in `ref`.
pub fn tree(root: &Path, rev: &str) -> Result<PathMap, GitError> {
    let listing = gitcmd::git(root, &["ls-tree", "-rz", rev], true, None)?;
    let listing = String::from_utf8_lossy(&listing.stdout);
    let mut result = PathMap::default();
    for row in listing.split('\0') {
        if row.is_empty() {
            continue;
        }
        let (meta, path) = row.split_once('\t').unwrap_or((row, ""));
        let oid = meta.split_whitespace().nth(2).unwrap_or_default();
        result.insert(path.to_string(), oid.to_string());
    }
    Ok(result)
}

/// `valid_moves(moves)`: a list of mappings whose `from`/`to` are safe paths.
pub fn valid_moves(moves: Option<&Value>) -> bool {
    let Some(Value::Array(moves)) = moves else {
        return false;
    };
    moves.iter().all(|m| {
        m.as_object().is_some_and(|m| {
            ["from", "to"]
                .iter()
                .all(|k| redirects::path_problem(m.get(*k).unwrap_or(&Value::Null)).is_none())
        })
    })
}

fn out(root: &Path, args: &[&str]) -> Result<String, GitError> {
    gitcmd::out(root, args, true)
}

/// `json.loads(text)`; the error is the `JSONDecodeError` text.
fn loads(text: &str) -> Result<Value, HistoryError> {
    crate::core::jsonutil::loads(text).map_err(|e| HistoryError::Value(e.to_string()))
}

/// `json.loads(path.read_bytes())` (bytes decode as `utf-8-sig`).
fn load_file(path: &Path) -> Result<Value, HistoryError> {
    let bytes = std::fs::read(path).map_err(|e| HistoryError::Os(crate::core::jsonutil::oserror(&e, path)))?;
    if let Some(msg) = pyval::utf8_decode_error(&bytes) {
        return Err(HistoryError::Value(msg));
    }
    let text = String::from_utf8(bytes).unwrap_or_default();
    loads(text.strip_prefix('\u{feff}').unwrap_or(&text))
}

fn is_revision(v: &Value) -> bool {
    matches!(v, Value::String(s) if REVISION.is_match(s))
}

fn is_int(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Number(n)) if n.is_i64() || n.is_u64())
}

fn get<'a>(o: &'a Obj, key: &str) -> &'a Value {
    o.get(key).unwrap_or(&Value::Null)
}

fn equals_str(v: &Value, s: &str) -> bool {
    matches!(v, Value::String(x) if x == s)
}

/// `reverse_files(root, data, parent)`: migrated path -> original path for a
/// receipt whose lineage is verified from its baseline to `parent`.
pub fn reverse_files(root: &Path, data: &Obj, parent: &str) -> Result<PathMap, HistoryError> {
    let mid = match data.get("migration_id") {
        Some(v) => pyval::str_(v),
        None => return Err(value_err("'migration_id'")),
    };
    let base = get(data, "base_revision").clone();
    let mut tip = get(data, "published_revision").clone();
    let rel = format!("{MIGRATION_DIR}/{mid}.json");
    if !pyval::truthy(&tip) && get(data, "local_only") == &Value::Bool(true) {
        tip = json!(out(
            root,
            &["log", "-1", "--format=%H", "--diff-filter=A", parent, "--", &rel]
        )?);
    }
    if !(is_revision(&base) && is_revision(&tip) && REVISION.is_match(parent)) {
        return Err(value_err("invalid migration revision"));
    }
    let (base, tip) = (base.as_str().unwrap_or_default(), tip.as_str().unwrap_or_default());
    if out(root, &["rev-parse", &format!("{tip}^")])? != base
        || gitcmd::git(root, &["merge-base", "--is-ancestor", tip, parent], false, None)?.code != 0
    {
        return Err(value_err("migration is not on the baseline-to-current lineage"));
    }
    let original = loads(&out(root, &["show", &format!("{tip}:{rel}")])?)?;
    let mut expected = data.clone();
    expected.insert("published_revision".into(), Value::Null);
    if !pyval::eq(&original, &Value::Object(expected))
        || !equals_str(get(data, "baseline_tag"), &format!("atlas-migration/pre-jdex-{mid}"))
    {
        return Err(value_err("migration receipt differs from its original revision"));
    }
    let before = tree(root, base)?;
    let after = tree(root, tip)?;
    let mut reverse = PathMap::default();
    if !valid_moves(data.get("moves")) {
        return Err(value_err("invalid migration moves"));
    }
    for m in data.get("moves").and_then(Value::as_array).into_iter().flatten() {
        let m = m.as_object().expect("valid_moves checked mappings");
        let src = get(m, "from").as_str().unwrap_or_default();
        let dst = get(m, "to").as_str().unwrap_or_default();
        let prefix = format!("{src}/");
        let files: Vec<&String> = before.keys().filter(|p| *p == src || p.starts_with(&prefix)).collect();
        if files.is_empty() {
            return Err(value_err("missing baseline source"));
        }
        for old in files {
            let new = format!("{dst}{}", &old[src.len()..]);
            if after.contains_key(old)
                || !after.contains_key(&new)
                || before.contains_key(&new)
                || reverse.contains_key(&new)
            {
                return Err(value_err("ambiguous migration move"));
            }
            reverse.insert(new, old.clone());
        }
    }
    if !reverse.is_empty() {
        let range = format!("{tip}..{parent}");
        let deleted = gitcmd::git(
            root,
            &[
                "log",
                "--format=",
                "--name-only",
                "-z",
                "--no-renames",
                "--diff-filter=D",
                "--full-history",
                "-m",
                "--ancestry-path",
                &range,
            ],
            true,
            None,
        )?;
        let deleted = String::from_utf8_lossy(&deleted.stdout);
        let deleted: HashSet<&str> = deleted.split('\0').collect();
        if let Some(reused) = reverse.keys().filter(|k| deleted.contains(k.as_str())).min() {
            return Err(HistoryError::Reused(format!(
                "{reused} was deleted after migration; steward resolution required"
            )));
        }
    }
    Ok(reverse)
}

/// `_completed(root, key, mid, rel)`: a published rollback that verifiably
/// restored every migrated file from Git history.
fn completed(root: &Path, key: &str, mid: &str, rel: &str) -> Result<bool, HistoryError> {
    let rollback = load_file(&root.join(rel))?;
    let Value::Object(rollback) = rollback else {
        return Ok(false);
    };
    if !is_int(rollback.get("receipt_version"))
        || !pyval::eq(get(&rollback, "receipt_version"), &json!(1))
        || !equals_str(get(&rollback, "rollback_of"), mid)
        || !equals_str(get(&rollback, "store_key"), key)
        || get(&rollback, "published_rollback") != &Value::Bool(true)
    {
        return Ok(false);
    }
    let base_revision = get(&rollback, "base_revision");
    let staged = staging() == Some(paths::resolve(root)) && {
        match gitcmd::head_commit(root) {
            Some(head) => equals_str(base_revision, &head),
            None => base_revision.is_null(),
        }
    };
    let (revision, parent) = if staged {
        (out(root, &["write-tree"])?, out(root, &["rev-parse", "HEAD"])?)
    } else {
        let revision = out(root, &["log", "-1", "--format=%H", "--", rel])?;
        if revision.is_empty() {
            return Ok(false);
        }
        let parent = out(root, &["rev-parse", &format!("{revision}^")])?;
        (revision, parent)
    };
    if !equals_str(base_revision, &parent)
        || !pyval::eq(
            &loads(&out(root, &["show", &format!("{revision}:{rel}")])?)?,
            &Value::Object(rollback.clone()),
        )
    {
        return Ok(false);
    }
    let receipt = format!("{MIGRATION_DIR}/{mid}.json");
    let data = loads(&out(root, &["show", &format!("{parent}:{receipt}")])?)?;
    let Value::Object(data) = data else {
        return Ok(false);
    };
    if !equals_str(get(&data, "store_key"), key)
        || !equals_str(get(&data, "migration_id"), mid)
        || !pyval::eq(get(&data, "receipt_version"), &json!(1))
        || has_symlink_component(root, &[&receipt])
        || !pyval::eq(&Value::Object(data.clone()), &load_file(&root.join(&receipt))?)
    {
        return Ok(false);
    }
    let files = reverse_files(root, &data, &parent)?;
    if !is_int(rollback.get("moves_reverted")) || !pyval::eq(get(&rollback, "moves_reverted"), &json!(files.len())) {
        return Ok(false);
    }
    let prior = tree(root, &parent)?;
    let result = tree(root, &revision)?;
    if files.is_empty() {
        return Ok(true);
    }
    let shown = out(root, &["show", &format!("{revision}:{}", redirects::REDIRECTS_FILE)])?;
    let (Some(red), _) = redirects::parse(&shown) else {
        return Ok(false);
    };
    let restored: BTreeSet<&str> = red
        .entries
        .iter()
        .filter_map(Value::as_object)
        .filter(|e| {
            equals_str(get(e, "migration_id"), mid)
                && equals_str(get(e, "reason"), "jdex-migration")
                && pyval::truthy(get(e, "restored_at"))
        })
        .filter_map(|e| get(e, "from").as_str())
        .collect();
    let moved: BTreeSet<&str> = data
        .get("moves")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("from").and_then(Value::as_str))
        .collect();
    if restored != moved {
        return Ok(false);
    }
    let rollback_entries: Vec<&Obj> = red
        .active()
        .into_iter()
        .filter(|e| equals_str(get(e, "reason"), "migration-rollback") && equals_str(get(e, "migration_id"), mid))
        .collect();
    let reverse = redirects::map_entries(&rollback_entries);
    for (src, dst) in files.iter() {
        if !prior.contains_key(src) || prior.contains_key(dst) || !result.contains_key(dst) {
            return Ok(false);
        }
        if result.contains_key(src) {
            if !src.ends_with("/index.md") {
                return Ok(false);
            }
        } else if redirects::step(&reverse, src).as_deref() != Some(dst.as_str()) {
            return Ok(false);
        }
        if (src.ends_with(".raw.md") || src.ends_with(".raw.blob")) && prior.get(src) != result.get(dst) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `validated_rollbacks(root, store_key)`: migration ids whose rollback is
/// verified from Git. Unverifiable evidence never cancels a regression.
pub fn validated_rollbacks(root: &Path, store_key: &str) -> BTreeSet<String> {
    let mut valid = BTreeSet::new();
    if store_key.is_empty() || has_symlink_component(root, &[MIGRATION_DIR]) {
        return valid;
    }
    let Ok(entries) = std::fs::read_dir(root.join(MIGRATION_DIR)) else {
        return valid;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(mid) = name.strip_suffix(".rollback.json") else {
            continue;
        };
        let path = entry.path();
        if !redirects::ULID_RE.is_match(mid) || mid.ends_with('\n') || path.is_symlink() || !path.is_file() {
            continue;
        }
        let rel = format!("{MIGRATION_DIR}/{name}");
        if let Ok(true) = completed(root, store_key, mid, &rel) {
            valid.insert(mid.to_string());
        }
    }
    valid
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const MID: &str = "01JABCDEFGHJKMNPQRSTVWXYZ0";

    fn git(root: &Path, args: &[&str]) -> String {
        gitcmd::out(root, args, true).unwrap()
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    fn commit(root: &Path, msg: &str) -> String {
        git(root, &["add", "-A"]);
        git(
            root,
            &["-c", "user.name=T", "-c", "user.email=t@e", "commit", "-q", "-m", msg],
        );
        git(root, &["rev-parse", "HEAD"])
    }

    fn receipt(base: &str) -> Value {
        json!({
            "receipt_version": 1, "migration_id": MID, "store_key": "example.org/o/s",
            "base_revision": base, "published_revision": null,
            "baseline_tag": format!("atlas-migration/pre-jdex-{MID}"),
            "moves": [{"from": "notes", "to": "10 Projects/10.11 Notes"}]
        })
    }

    /// Baseline -> migration commit adding a local-only receipt and moves.
    fn fixture(name: &str) -> (PathBuf, String, String) {
        let root = pyval::test_dir(name);
        git(&root, &["init", "-q", "--initial-branch=main"]);
        write(&root, "notes/a.md", "a\n");
        write(&root, "notes/index.md", "# Notes\n");
        let base = commit(&root, "base");
        fs::remove_dir_all(root.join("notes")).unwrap();
        write(&root, "10 Projects/10.11 Notes/a.md", "a\n");
        write(&root, "10 Projects/10.11 Notes/index.md", "# Notes\n");
        let mut data = receipt(&base);
        data["local_only"] = json!(true);
        write(
            &root,
            &format!("{MIGRATION_DIR}/{MID}.json"),
            &crate::pyjson::dumps2(&data),
        );
        write(
            &root,
            redirects::REDIRECTS_FILE,
            &format!(
                "version: 1\nentries:\n- {{from: notes, to: 10 Projects/10.11 Notes, moved_at: '2026-01-01', reason: jdex-migration, migration_id: {MID}}}\n"
            ),
        );
        let tip = commit(&root, "migrate");
        (root, base, tip)
    }

    #[test]
    fn reverse_files_and_lineage_errors() {
        let (root, base, tip) = fixture("mh-reverse");
        let mut data = receipt(&base).as_object().unwrap().clone();
        let err = reverse_files(&root, &data, &tip).unwrap_err();
        assert_eq!(err.to_string(), "invalid migration revision");
        data.insert("local_only".into(), json!(true));
        assert_eq!(
            reverse_files(&root, &data, "HEAD").unwrap_err().to_string(),
            "invalid migration revision"
        );
        let files = reverse_files(&root, &data, &tip).unwrap();
        let pairs: Vec<(String, String)> = files.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
        assert_eq!(
            pairs,
            vec![
                ("10 Projects/10.11 Notes/a.md".into(), "notes/a.md".into()),
                ("10 Projects/10.11 Notes/index.md".into(), "notes/index.md".into()),
            ]
        );
        data.insert("baseline_tag".into(), json!("x"));
        assert_eq!(
            reverse_files(&root, &data, &tip).unwrap_err().to_string(),
            "migration receipt differs from its original revision"
        );
        // A migrated path deleted after the migration needs steward resolution.
        data.insert("baseline_tag".into(), json!(format!("atlas-migration/pre-jdex-{MID}")));
        fs::remove_file(root.join("10 Projects/10.11 Notes/a.md")).unwrap();
        let later = commit(&root, "delete");
        let err = reverse_files(&root, &data, &later).unwrap_err();
        assert_eq!(
            err,
            HistoryError::Reused(
                "10 Projects/10.11 Notes/a.md was deleted after migration; steward resolution required".into()
            )
        );
        let mut other = data.clone();
        other.insert("base_revision".into(), json!(tip));
        assert_eq!(
            reverse_files(&root, &other, &later).unwrap_err().to_string(),
            "migration is not on the baseline-to-current lineage"
        );
        assert!(valid_moves(Some(&json!([{"from": "a", "to": "b"}]))));
        assert!(!valid_moves(Some(&json!([{"from": "../a", "to": "b"}]))));
        assert!(!valid_moves(None));
        let _ = fs::remove_dir_all(&root);
    }

    /// The migration commit adds a local-only receipt; the rollback commit
    /// restores every file and records rollback redirects.
    fn rolled_back(name: &str) -> (PathBuf, String) {
        let (root, _base, tip) = fixture(name);
        fs::remove_dir_all(root.join("10 Projects")).unwrap();
        write(&root, "notes/a.md", "a\n");
        write(&root, "notes/index.md", "# Notes\n");
        write(
            &root,
            redirects::REDIRECTS_FILE,
            &format!(
                "version: 1\nentries:\n- {{from: notes, to: 10 Projects/10.11 Notes, moved_at: '2026-01-01', reason: jdex-migration, migration_id: {MID}, restored_at: '2026-01-02'}}\n\
                 - {{from: 10 Projects/10.11 Notes, to: notes, moved_at: '2026-01-02', reason: migration-rollback, migration_id: {MID}}}\n"
            ),
        );
        let rollback = json!({
            "receipt_version": 1, "rollback_of": MID, "store_key": "example.org/o/s",
            "published_rollback": true, "base_revision": tip, "moves_reverted": 2
        });
        let rel = format!("{MIGRATION_DIR}/{MID}.rollback.json");
        write(&root, &rel, &crate::pyjson::dumps2(&rollback));
        commit(&root, "rollback");
        (root, rel)
    }

    #[test]
    fn validated_rollbacks_requires_verified_history() {
        // Expected values from Python `validated_rollbacks` on the same history.
        let (root, rel) = rolled_back("mh-rollback");
        let expected: BTreeSet<String> = [MID.to_string()].into();
        assert_eq!(validated_rollbacks(&root, "example.org/o/s"), expected);
        assert!(validated_rollbacks(&root, "example.org/o/other").is_empty());
        assert!(validated_rollbacks(&root, "").is_empty());
        // An uncommitted edit to the rollback receipt is unverifiable.
        let mut edited = load_file(&root.join(&rel)).unwrap();
        edited["moves_reverted"] = json!(1);
        write(&root, &rel, &crate::pyjson::dumps2(&edited));
        assert!(validated_rollbacks(&root, "example.org/o/s").is_empty());
        // Committing it does not help: the receipt must equal the moves reverted.
        commit(&root, "edit");
        assert!(validated_rollbacks(&root, "example.org/o/s").is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn staging_guard_restores() {
        let a = pyval::test_dir("mh-staging");
        assert_eq!(staging(), None);
        {
            let _g = staging_rollback(&a);
            assert_eq!(staging(), Some(paths::resolve(&a)));
        }
        assert_eq!(staging(), None);
        let _ = fs::remove_dir_all(&a);
    }
}

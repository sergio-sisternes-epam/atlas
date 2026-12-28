//! Port of `scripts/atlas_cli/core/index_location.py`: where derived indexes
//! live: `<project-root>/.atlas/indexes/<driver-type>/<atlas-id>/`.
//!
//! See the Python module docstring for the full resolution rule (mesh row
//! walk-up, standalone git/origin/local ids, `ATLAS_INDEX_ROOT` override).

use regex::Regex;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use super::paths::{expanduser, has_contract_file, resolve as resolve_path, s};
use super::{gitops, meshfile};

pub const DRIVER_TYPES: [&str; 3] = ["fts5", "nanograph", "tgrep"];
pub const MESH_SEGMENT: &str = "_mesh";
pub const MESH_DRIVER_TYPES: [&str; 2] = ["graph", "nanograph"];
pub const INDEXES_REL: &str = ".atlas/indexes";
pub const LEGACY_DIR: &str = ".atlas-index";
pub const OVERRIDE_ENV: &str = "ATLAS_INDEX_ROOT";
pub const LEGACY_WARNING_CODE: &str = "legacy_index_location";
pub const LEGACY_REMOVAL: &str = "0.14.x";
pub const ROOT_NOT_FOUND: &str = "root_not_found";

pub const FRESH: &str = "fresh";
pub const STALE: &str = "stale";
pub const MISSING: &str = "missing";
pub const USE_NEW: &str = "new";
pub const USE_LEGACY: &str = "legacy";
pub const BUILD: &str = "build";

pub fn legacy_name(driver_type: &str) -> Option<&'static str> {
    match driver_type {
        "fts5" => Some("recall"),
        "nanograph" => Some("nanograph"),
        "tgrep" => Some("tgrep"),
        _ => None,
    }
}

fn segment_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]*$").unwrap())
}

fn name_unsafe_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^A-Za-z0-9._-]+").unwrap())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// `IndexLocationError`.
    Location,
    /// `NotAStoreError` (an `IndexLocationError`).
    NotAStore,
    /// `RootNotFoundError` (an `IndexLocationError`, `code = "root_not_found"`).
    RootNotFound,
    /// A plain `ValueError` (unknown driver type).
    Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexLocationError {
    pub msg: String,
    pub kind: ErrorKind,
}

impl IndexLocationError {
    pub fn new(msg: impl Into<String>) -> Self {
        IndexLocationError {
            msg: msg.into(),
            kind: ErrorKind::Location,
        }
    }
    fn of(msg: impl Into<String>, kind: ErrorKind) -> Self {
        IndexLocationError { msg: msg.into(), kind }
    }
    /// `isinstance(e, IndexLocationError)`.
    pub fn is_location(&self) -> bool {
        self.kind != ErrorKind::Value
    }
}

impl std::fmt::Display for IndexLocationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

/// `path` resolved; `RootNotFound` unless it is an existing directory.
pub fn require_directory(path: &Path) -> Result<PathBuf, IndexLocationError> {
    let resolved = resolve_path(&expanduser(&s(path)));
    if !resolved.exists() {
        return Err(IndexLocationError::of(
            format!("--root {} does not exist", resolved.display()),
            ErrorKind::RootNotFound,
        ));
    }
    if !resolved.is_dir() {
        return Err(IndexLocationError::of(
            format!("--root {} is not a directory", resolved.display()),
            ErrorKind::RootNotFound,
        ));
    }
    Ok(resolved)
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexLocation {
    pub store: PathBuf,
    pub project_root: PathBuf,
    pub atlas_id: String,
    /// "mesh" | "origin" | "local"
    pub id_source: String,
    /// "mesh" | "standalone"
    pub mode: String,
}

impl IndexLocation {
    pub fn as_dict(&self) -> Value {
        json!({"mode": self.mode, "atlas_id": self.atlas_id, "id_source": self.id_source})
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeshMatch {
    pub directory: PathBuf,
    pub row: Value,
    pub doc: Value,
}

impl MeshMatch {
    pub fn mesh_file(&self) -> PathBuf {
        self.directory.join(meshfile::MESH_NAME)
    }
}

thread_local! {
    static CACHE: RefCell<HashMap<(String, String), IndexLocation>> = RefCell::new(HashMap::new());
    static PINNED: RefCell<HashMap<String, IndexLocation>> = RefCell::new(HashMap::new());
    static PINNED_MATCHES: RefCell<HashMap<String, MeshMatch>> = RefCell::new(HashMap::new());
}
static WARNED_RELATIVE: AtomicBool = AtomicBool::new(false);

pub fn clear_cache() {
    CACHE.with(|c| c.borrow_mut().clear());
}

/// Validate an atlas id as a relative path; never re-normalises it. Returns its segments.
pub fn safe_id_path(atlas_id: &str) -> Result<Vec<String>, IndexLocationError> {
    let repr = crate::pyjson::py_repr_str(atlas_id);
    if atlas_id.is_empty() {
        return Err(IndexLocationError::new("atlas id for index path is empty"));
    }
    if atlas_id.contains('\\') || atlas_id.contains('\0') {
        return Err(IndexLocationError::new(format!(
            "atlas id {repr} contains a backslash or NUL"
        )));
    }
    if atlas_id.starts_with('/') {
        return Err(IndexLocationError::new(format!(
            "atlas id {repr} must not be an absolute path"
        )));
    }
    let segments: Vec<String> = atlas_id.split('/').map(String::from).collect();
    for seg in &segments {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(IndexLocationError::new(format!(
                "atlas id {repr} has an empty, '.' or '..' segment"
            )));
        }
        // Python's `$` also matches before one trailing newline.
        let probe = seg.strip_suffix('\n').unwrap_or(seg);
        if !segment_re().is_match(probe) {
            return Err(IndexLocationError::new(format!(
                "atlas id {repr} has an unsafe segment {}",
                crate::pyjson::py_repr_str(seg)
            )));
        }
    }
    Ok(segments)
}

fn join_segments(base: &Path, segments: &[String]) -> PathBuf {
    let mut p = base.to_path_buf();
    for seg in segments {
        p.push(seg);
    }
    p
}

fn local_id(store: &Path) -> String {
    let name = store
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cleaned = name_unsafe_re().replace_all(&name, "-");
    let mut name = cleaned.trim_matches(|c| c == '-' || c == '.' || c == '_').to_string();
    if name.is_empty() {
        name = "store".into();
    }
    let digest = crate::util::sha256_hex(s(store).as_bytes());
    format!("local/{name}-{}", &digest[..8])
}

fn ancestors_from_parent(store: &Path) -> Vec<PathBuf> {
    let parent = match store.parent() {
        Some(p) => p.to_path_buf(),
        None => store.to_path_buf(),
    };
    parent.ancestors().map(Path::to_path_buf).collect()
}

/// The first `atlas-mesh.json` row (walking up from `store.parent`) whose path is `store`.
pub fn mesh_match(store: &Path) -> Result<Option<MeshMatch>, IndexLocationError> {
    let store = resolve_path(&expanduser(&s(store)));
    if let Some(m) = PINNED_MATCHES.with(|p| p.borrow().get(&s(&store)).cloned()) {
        return Ok(Some(m));
    }
    for directory in ancestors_from_parent(&store) {
        if !directory.join(meshfile::MESH_NAME).is_file() {
            continue;
        }
        let doc = match meshfile::load_for_location(&directory) {
            Ok(d) => d,
            Err(_) => {
                reject_duplicate_ids(&directory, &store)?;
                continue;
            }
        };
        let rows = doc.get("stores").and_then(Value::as_array).cloned().unwrap_or_default();
        for row in rows {
            if !row.is_object() {
                continue;
            }
            let Some(raw) = row.get("path").and_then(Value::as_str) else {
                continue;
            };
            if raw.trim().is_empty() || !row.get("id").is_some_and(Value::is_string) {
                continue;
            }
            let candidate = resolve_path(&directory.join(raw));
            if candidate == store {
                return Ok(Some(MeshMatch { directory, row, doc }));
            }
        }
    }
    Ok(None)
}

fn row_path_is(directory: &Path, row: &Value, store: &Path) -> bool {
    match row.get("path").and_then(Value::as_str) {
        Some(raw) if !raw.trim().is_empty() => resolve_path(&directory.join(raw)) == store,
        _ => false,
    }
}

/// A mesh listing `store` with duplicate store ids is an error, never skipped or guessed.
fn reject_duplicate_ids(directory: &Path, store: &Path) -> Result<(), IndexLocationError> {
    let fp = directory.join(meshfile::MESH_NAME);
    let Ok(text) = meshfile::read_text(&fp) else {
        return Ok(());
    };
    let Ok(doc) = super::jsonutil::loads(&text) else {
        return Ok(());
    };
    let errs = meshfile::duplicate_id_errors(&doc);
    let rows = doc.get("stores").and_then(Value::as_array).cloned().unwrap_or_default();
    if !errs.is_empty() && rows.iter().any(|r| row_path_is(directory, r, store)) {
        return Err(IndexLocationError::new(format!(
            "{}: {}",
            fp.display(),
            errs.join("; ")
        )));
    }
    Ok(())
}

/// The mesh row for `path` or for the nearest ancestor that is a mounted store.
pub fn mounted_store_at_or_above(path: &Path) -> Result<Option<MeshMatch>, IndexLocationError> {
    let path = require_directory(path)?;
    for candidate in path.ancestors() {
        if let Some(found) = mesh_match(candidate)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// A store directory: it holds `SCHEMA.json` or `CONTRACT.json`.
pub fn is_store(path: &Path) -> bool {
    path.is_dir() && has_contract_file(path)
}

fn standalone(store: &Path) -> (PathBuf, String, String) {
    let mut top: Option<PathBuf> = None;
    if gitops::has_git() && store.is_dir() {
        top = gitops::git_root(store).map(|f| resolve_path(&f));
    }
    let project_root = top.clone().unwrap_or_else(|| store.to_path_buf());
    if top.as_deref() == Some(store) {
        let url = gitops::origin_url(store);
        if !url.is_empty()
            && let Ok(atlas_id) = super::identity::normalise(&url)
            && safe_id_path(&atlas_id).is_ok()
        {
            return (project_root, atlas_id, "origin".into());
        }
    }
    (project_root, local_id(store), "local".into())
}

fn override_root() -> Option<PathBuf> {
    let raw = std::env::var(OVERRIDE_ENV).unwrap_or_default();
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let path = expanduser(raw);
    if !path.is_absolute() {
        if !WARNED_RELATIVE.swap(true, Ordering::SeqCst) {
            crate::out::eprintln(&format!(
                "warning: {OVERRIDE_ENV} must be an absolute path; ignoring {}",
                crate::pyjson::py_repr_str(raw)
            ));
        }
        return None;
    }
    Some(resolve_path(&path))
}

/// Within `f`, [`resolve`] returns `location` for its store without any lookup
/// (and [`mesh_match`] returns `m` when given).
pub fn pinned<T>(location: &IndexLocation, m: Option<MeshMatch>, f: impl FnOnce(&IndexLocation) -> T) -> T {
    let store_r = resolve_path(&expanduser(&s(&location.store)));
    let loc = IndexLocation {
        store: store_r.clone(),
        ..location.clone()
    };
    let key = s(&store_r);
    let previous = PINNED.with(|p| p.borrow_mut().insert(key.clone(), loc.clone()));
    let previous_match = PINNED_MATCHES.with(|p| p.borrow().get(&key).cloned());
    if let Some(m) = m {
        PINNED_MATCHES.with(|p| p.borrow_mut().insert(key.clone(), m));
    }
    struct Restore {
        key: String,
        previous: Option<IndexLocation>,
        previous_match: Option<MeshMatch>,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            PINNED.with(|p| {
                let mut p = p.borrow_mut();
                match self.previous.take() {
                    None => p.remove(&self.key),
                    Some(v) => p.insert(self.key.clone(), v),
                };
            });
            PINNED_MATCHES.with(|p| {
                let mut p = p.borrow_mut();
                match self.previous_match.take() {
                    None => p.remove(&self.key),
                    Some(v) => p.insert(self.key.clone(), v),
                };
            });
        }
    }
    let _restore = Restore {
        key,
        previous,
        previous_match,
    };
    f(&loc)
}

/// Resolve the project root and atlas id that own this store's indexes.
pub fn resolve(store: &Path) -> Result<IndexLocation, IndexLocationError> {
    let store_r = resolve_path(&expanduser(&s(store)));
    let override_ = override_root();
    if let Some(pin) = PINNED.with(|p| p.borrow().get(&s(&store_r)).cloned()) {
        if let Some(o) = override_ {
            return Ok(IndexLocation {
                store: store_r,
                project_root: o,
                ..pin
            });
        }
        return Ok(pin);
    }
    let key = (s(&store_r), override_.as_deref().map(s).unwrap_or_default());
    if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Ok(hit);
    }
    let mut loc = match mesh_match(&store_r)? {
        Some(found) => IndexLocation {
            store: store_r.clone(),
            project_root: found.directory.clone(),
            atlas_id: meshfile::py_str_opt(found.row.get("id")),
            id_source: "mesh".into(),
            mode: "mesh".into(),
        },
        None => {
            if !is_store(&store_r) {
                return Err(IndexLocationError::of(
                    format!(
                        "{} is not an Atlas store (no SCHEMA.json or CONTRACT.json) and no {} row lists it; no index id can be derived for it",
                        store_r.display(),
                        meshfile::MESH_NAME
                    ),
                    ErrorKind::NotAStore,
                ));
            }
            let (project_root, atlas_id, source) = standalone(&store_r);
            IndexLocation {
                store: store_r.clone(),
                project_root,
                atlas_id,
                id_source: source,
                mode: "standalone".into(),
            }
        }
    };
    if let Some(o) = override_ {
        loc.project_root = o;
    }
    CACHE.with(|c| c.borrow_mut().insert(key, loc.clone()));
    Ok(loc)
}

fn sorted_repr(items: &[&str]) -> String {
    let mut v: Vec<&str> = items.to_vec();
    v.sort();
    format!(
        "[{}]",
        v.iter()
            .map(|t| crate::pyjson::py_repr_str(t))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn check_type(driver_type: &str) -> Result<(), IndexLocationError> {
    if !DRIVER_TYPES.contains(&driver_type) {
        return Err(IndexLocationError::of(
            format!(
                "unknown index driver type {}; expected one of {}",
                crate::pyjson::py_repr_str(driver_type),
                sorted_repr(&DRIVER_TYPES)
            ),
            ErrorKind::Value,
        ));
    }
    Ok(())
}

pub fn indexes_base(store: &Path) -> Result<PathBuf, IndexLocationError> {
    Ok(resolve(store)?.project_root.join(INDEXES_REL))
}

/// `external_project_root(store)`: new derived artifacts cannot use an
/// in-store standalone index root.
pub fn external_project_root(store: &Path) -> Result<PathBuf, IndexLocationError> {
    let loc = resolve(store)?;
    let mut project = resolve_path(&loc.project_root);
    if project == loc.store {
        project = loc
            .store
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| loc.store.clone());
    }
    if project.starts_with(&loc.store) {
        return Err(IndexLocationError::new("project root must be outside the store"));
    }
    Ok(project)
}

/// Lexical `PurePath.relative_to` returning the parts.
fn rel_parts(path: &Path, anchor: &Path) -> Option<Vec<String>> {
    let rest = path.strip_prefix(anchor).ok()?;
    Some(
        rest.components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect(),
    )
}

/// Reject `path` when it is outside `anchor` or crosses a symlink below it.
pub fn reject_symlink_escape(anchor: &Path, path: &Path) -> Result<(), IndexLocationError> {
    let anchor_r = resolve_path(anchor);
    let parts = rel_parts(path, anchor).ok_or_else(|| IndexLocationError::new("index path escapes its base"))?;
    if parts.iter().any(|p| p == "..") {
        return Err(IndexLocationError::new("index path escapes its base"));
    }
    let mut acc = anchor.to_path_buf();
    for part in parts {
        acc.push(part);
        if acc.is_symlink() {
            return Err(IndexLocationError::new("index path must not be a symlink"));
        }
        if acc.exists() && !resolve_path(&acc).starts_with(&anchor_r) {
            return Err(IndexLocationError::new("index path escapes its base"));
        }
    }
    Ok(())
}

fn guard_base(base: &Path) -> Result<(), IndexLocationError> {
    let parent = base
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| base.to_path_buf());
    for guarded in [parent.as_path(), base] {
        if guarded.is_symlink() {
            return Err(IndexLocationError::new(format!(
                "{} must not be a symlink",
                guarded.display()
            )));
        }
    }
    Ok(())
}

/// `<project_root>/.atlas/indexes/<driver_type>/<atlas-id path>`, validated.
pub fn index_dir(store: &Path, driver_type: &str) -> Result<PathBuf, IndexLocationError> {
    check_type(driver_type)?;
    let loc = resolve(store)?;
    let base = loc.project_root.join(INDEXES_REL);
    guard_base(&base)?;
    let type_base = base.join(driver_type);
    let path = join_segments(&type_base, &safe_id_path(&loc.atlas_id)?);
    reject_symlink_escape(&base, &path)?;
    if !resolve_path(&path).starts_with(resolve_path(&type_base)) {
        return Err(IndexLocationError::new("index path escapes its driver-type base"));
    }
    Ok(path)
}

/// `<project>/.atlas/indexes/<driver_type>/_mesh`, with [`index_dir`]'s guards.
pub fn mesh_index_dir(project: &Path, driver_type: &str) -> Result<PathBuf, IndexLocationError> {
    if !MESH_DRIVER_TYPES.contains(&driver_type) {
        return Err(IndexLocationError::of(
            format!(
                "unknown mesh index driver type {}; expected one of {}",
                crate::pyjson::py_repr_str(driver_type),
                sorted_repr(&MESH_DRIVER_TYPES)
            ),
            ErrorKind::Value,
        ));
    }
    let base = resolve_path(&expanduser(&s(project))).join(INDEXES_REL);
    guard_base(&base)?;
    let type_base = base.join(driver_type);
    let path = type_base.join(MESH_SEGMENT);
    reject_symlink_escape(&base, &path)?;
    if !resolve_path(&path).starts_with(resolve_path(&type_base)) {
        return Err(IndexLocationError::new("mesh index path escapes its driver-type base"));
    }
    Ok(path)
}

/// Deprecated in-store location (`.atlas-index/...`); read-only for 0.14.x.
pub fn legacy_dir(store: &Path, driver_type: &str) -> Result<PathBuf, IndexLocationError> {
    check_type(driver_type)?;
    Ok(store
        .join(LEGACY_DIR)
        .join(legacy_name(driver_type).unwrap_or(driver_type)))
}

/// Shared fts5/nanograph/tgrep rule: which index a reader uses.
pub fn choose_source(new_state: &str, legacy_fresh: impl FnOnce() -> bool) -> &'static str {
    if new_state == FRESH {
        return USE_NEW;
    }
    if new_state == MISSING && legacy_fresh() {
        return USE_LEGACY;
    }
    BUILD
}

fn as_posix(p: &Path) -> String {
    let t = s(p);
    if t.is_empty() { ".".into() } else { t }
}

pub fn project_relative(store: &Path, path: &Path) -> Result<String, IndexLocationError> {
    let root = resolve(store)?.project_root;
    if let Ok(r) = path.strip_prefix(&root) {
        return Ok(as_posix(r));
    }
    let pr = resolve_path(path);
    let rr = resolve_path(&root);
    if let Ok(r) = pr.strip_prefix(&rr) {
        return Ok(as_posix(r));
    }
    Ok(s(path))
}

/// `{"index_dir": <project-relative POSIX>, "index_location": {...}}` for payloads.
pub fn describe(store: &Path, driver_type: &str) -> Result<Value, IndexLocationError> {
    let loc = resolve(store)?;
    let rel = match index_dir(store, driver_type) {
        Ok(d) => Some(project_relative(store, &d)?),
        Err(e) if e.is_location() => None,
        Err(e) => return Err(e),
    };
    Ok(json!({"index_dir": rel, "index_location": loc.as_dict()}))
}

pub fn legacy_warning(store: &Path, driver_type: &str) -> Result<Value, IndexLocationError> {
    let old = format!("{LEGACY_DIR}/{}", legacy_name(driver_type).unwrap_or(driver_type));
    let new = match index_dir(store, driver_type) {
        Ok(d) => project_relative(store, &d)?,
        Err(e) if e.is_location() => format!("{INDEXES_REL}/{driver_type}"),
        Err(e) => return Err(e),
    };
    Ok(json!({
        "code": LEGACY_WARNING_CODE,
        "level": "warning",
        "message": format!(
            "reading deprecated index at {old}; rebuild with `atlas index build` (or rerun) to move it to {new}; legacy {LEGACY_DIR}/ support will be removed after {LEGACY_REMOVAL}"
        ),
    }))
}

pub fn warning_text(item: &Value) -> String {
    if let Value::Object(o) = item {
        for k in ["message", "msg"] {
            if let Some(v) = o.get(k).filter(|v| meshfile::truthy(v)) {
                return meshfile::py_str(v);
            }
        }
    }
    meshfile::py_str(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_id_path_rules() {
        assert_eq!(safe_id_path("github.com/o/r").unwrap(), vec!["github.com", "o", "r"]);
        assert_eq!(safe_id_path("").unwrap_err().msg, "atlas id for index path is empty");
        assert_eq!(
            safe_id_path("/a").unwrap_err().msg,
            "atlas id '/a' must not be an absolute path"
        );
        assert_eq!(
            safe_id_path("a//b").unwrap_err().msg,
            "atlas id 'a//b' has an empty, '.' or '..' segment"
        );
        assert_eq!(
            safe_id_path("a/_mesh").unwrap_err().msg,
            "atlas id 'a/_mesh' has an unsafe segment '_mesh'"
        );
    }

    #[test]
    fn local_id_shape() {
        let id = local_id(Path::new("/x/My Store!"));
        assert!(id.starts_with("local/My-Store-"), "{id}");
        assert_eq!(local_id(Path::new("/x/..."))[..12].to_string(), "local/store-");
    }

    #[test]
    fn choose_source_rule() {
        assert_eq!(choose_source(FRESH, || true), USE_NEW);
        assert_eq!(choose_source(MISSING, || true), USE_LEGACY);
        assert_eq!(choose_source(STALE, || true), BUILD);
    }
}

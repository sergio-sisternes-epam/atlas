//! Port of `scripts/atlas_cli/core/recall_index.py`: immutable recall index generations.

use crate::core::ignore_guard::ensure_indexes_ignored;
use crate::core::index_location::{self, IndexLocationError};
use crate::core::index_publish::{self, IndexBusy};
use crate::core::owned_lock::OwnedLock;
use crate::core::paths::{
    self, is_symlink_entry, leading_symlink, mesh_symlink, note_skipped_symlink, skipping_symlinks,
};
use crate::core::projection::{
    ProjectedPage, Projection, ProjectionError, cheap_fingerprint, content_digest, eligible_paths, project_store,
};
use crate::core::pyval;
use crate::core::recall_config::{fts5_available, recall_enabled};
use crate::pyjson::{Opts, dumps_with};
use rusqlite::{Connection, OpenFlags, types::Value as SqlValue};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::path::{Component, Path, PathBuf};

pub type Obj = Map<String, Value>;

pub const INDEX_DIR: &str = index_location::LEGACY_DIR;
pub const CURRENT_NAME: &str = "current.json";
pub const DRIVER_TYPE: &str = "fts5";
pub const DB_NAME: &str = "projection.sqlite";
/// The pointer's generation plus one previous one.
pub const KEEP_GENERATIONS: usize = 2;
/// Recorded in every new-location pointer; a pointer with another format is never fresh.
pub const INDEX_FORMAT: i64 = 2;

/// Everything `ensure_fresh` and friends may raise.
#[derive(Debug, Clone)]
pub enum IndexError {
    /// `IndexLocationError` (or a `ValueError` from it).
    Location(IndexLocationError),
    /// `IndexNotBuilt(reason)`.
    NotBuilt(String),
    /// `index_publish.IndexBusy` / `LockLost` / lock `OSError`.
    Busy(IndexBusy),
    /// `OSError` (`str(e)`).
    Os(String),
    /// `sqlite3.Error` (`str(e)`).
    Sqlite(String),
    /// `ProjectionError` (from `project_store(allow_partial=False)`).
    Projection(String),
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IndexError::Location(e) => f.write_str(&e.msg),
            IndexError::NotBuilt(r) => f.write_str(r),
            IndexError::Busy(b) => f.write_str(&b.message),
            IndexError::Os(m) | IndexError::Sqlite(m) | IndexError::Projection(m) => f.write_str(m),
        }
    }
}

impl From<IndexLocationError> for IndexError {
    fn from(e: IndexLocationError) -> Self {
        IndexError::Location(e)
    }
}
impl From<IndexBusy> for IndexError {
    fn from(e: IndexBusy) -> Self {
        match e.kind {
            index_publish::BusyKind::Os => IndexError::Os(e.message),
            _ => IndexError::Busy(e),
        }
    }
}
impl From<ProjectionError> for IndexError {
    fn from(e: ProjectionError) -> Self {
        IndexError::Projection(e.0)
    }
}
impl From<rusqlite::Error> for IndexError {
    fn from(e: rusqlite::Error) -> Self {
        IndexError::Sqlite(sqlite_error_text(&e))
    }
}

/// `str(sqlite3.Error)`.
pub fn sqlite_error_text(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(_, Some(m)) => m.clone(),
        other => other.to_string(),
    }
}

fn os_err(e: &std::io::Error, path: &Path) -> IndexError {
    IndexError::Os(crate::core::jsonutil::oserror(e, path))
}

/// A published generation a reader may use; `legacy` marks the deprecated location.
#[derive(Debug, Clone, PartialEq)]
pub struct Generation {
    pub db: PathBuf,
    pub pointer: Obj,
    pub legacy: bool,
}

pub fn index_root(store: &Path) -> Result<PathBuf, IndexLocationError> {
    index_location::index_dir(store, DRIVER_TYPE)
}

pub fn legacy_root(store: &Path) -> PathBuf {
    store
        .join(INDEX_DIR)
        .join(index_location::legacy_name(DRIVER_TYPE).unwrap_or(DRIVER_TYPE))
}

pub fn current_pointer(store: &Path) -> Result<PathBuf, IndexLocationError> {
    Ok(index_root(store)?.join(CURRENT_NAME))
}

pub fn read_pointer(path: &Path) -> Option<Obj> {
    if skipping_symlinks()
        && let Some(link) = leading_symlink(path)
    {
        note_skipped_symlink(&link, "index pointer");
        return None;
    }
    if !path.is_file() {
        return None;
    }
    let text = std::fs::read(path).ok()?;
    let text = String::from_utf8(text).ok()?;
    match crate::core::jsonutil::loads(&text) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    }
}

fn new_pointer(store: &Path) -> (Option<PathBuf>, Option<Obj>) {
    match index_root(store) {
        Err(_) => (None, None),
        Ok(root) => {
            let cur = read_pointer(&root.join(CURRENT_NAME));
            (Some(root), cur)
        }
    }
}

/// Any index at the new location: a `current.json` pointer or a published generation directory.
pub fn has_new_index(root: &Path) -> bool {
    let pointer = root.join(CURRENT_NAME);
    if mesh_symlink(&pointer) {
        note_skipped_symlink(&pointer, "index pointer");
        return false;
    }
    if pointer.exists() || pointer.is_symlink() {
        return true;
    }
    let gens = root.join("generations");
    if skipping_symlinks() && is_symlink_entry(&gens) {
        note_skipped_symlink(&gens, "index generations");
        return false;
    }
    if !gens.is_dir() {
        return false;
    }
    let mut found = false;
    let mut children: Vec<PathBuf> = match std::fs::read_dir(&gens) {
        Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| e.path()).collect(),
        Err(_) => return false,
    };
    children.sort();
    for child in children {
        let name = file_name(&child);
        if name.starts_with(index_publish::TMP_PREFIX) {
            continue;
        }
        if mesh_symlink(&child) {
            note_skipped_symlink(&child, "index generation");
            continue;
        }
        if child.is_dir() || child.is_symlink() {
            found = true;
        }
    }
    found
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn candidates(store: &Path) -> Vec<Generation> {
    let mut out = Vec::new();
    let (root, cur) = new_pointer(store);
    if let Some(root) = &root
        && let Some(cur) = cur.as_ref().filter(|c| usable_pointer(Some(c)))
        && let Some(db) = pointer_db(root, cur.get("db"))
    {
        out.push(Generation {
            db,
            pointer: cur.clone(),
            legacy: false,
        });
    }
    if let Some(root) = &root
        && has_new_index(root)
    {
        return out;
    }
    if let Some(legacy) = read_pointer(&legacy_root(store).join(CURRENT_NAME))
        && !legacy.is_empty()
        && pyval::truthy_opt(legacy.get("complete"))
        && let Some(db) = legacy_pointer_db(store, legacy.get("db"))
    {
        out.push(Generation {
            db,
            pointer: legacy,
            legacy: true,
        });
    }
    out
}

/// The pointer readers see: new location when usable, else a usable legacy one.
pub fn load_current(store: &Path) -> Option<Obj> {
    let found = candidates(store);
    if let Some(g) = found.into_iter().next() {
        return Some(g.pointer);
    }
    new_pointer(store).1
}

pub fn active_generation(store: &Path) -> Option<Generation> {
    candidates(store).into_iter().next()
}

fn write_sqlite(path: &Path, pages: &[ProjectedPage], digest: &str) -> Result<i64, rusqlite::Error> {
    let mut conn = Connection::open(path)?;
    let opts = Opts::default().unicode();
    conn.execute(
        "CREATE TABLE pages (id TEXT PRIMARY KEY, path TEXT, role TEXT, digest TEXT, title TEXT, description TEXT, body TEXT, meta_json TEXT, edges_json TEXT)",
        [],
    )?;
    let have_fts = fts5_available();
    if have_fts {
        conn.execute(
            "CREATE VIRTUAL TABLE pages_fts USING fts5(id, title, description, body, tokenize='unicode61')",
            [],
        )?;
    }
    conn.execute("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT)", [])?;
    let tx = conn.transaction()?;
    let mut inserted: i64 = 0;
    for page in pages {
        if page.role == "log"
            || crate::core::frontmatter::is_raw_type(&page.meta)
            || page.path.ends_with(".raw.md")
            || page.path.ends_with(".raw.blob")
        {
            continue;
        }
        tx.execute(
            "INSERT INTO pages VALUES (?,?,?,?,?,?,?,?,?)",
            rusqlite::params![
                page.page_id,
                page.path,
                page.role,
                page.digest,
                page.title,
                page.description,
                page.body,
                dumps_with(&Value::Object(page.meta.clone()), &opts),
                dumps_with(&Value::Array(page.edges.clone()), &opts),
            ],
        )?;
        if have_fts {
            tx.execute(
                "INSERT INTO pages_fts(id, title, description, body) VALUES (?,?,?,?)",
                rusqlite::params![page.page_id, page.title, page.description, page.body],
            )?;
        }
        inserted += 1;
    }
    tx.execute("INSERT INTO meta VALUES ('corpus_digest', ?)", [digest])?;
    tx.execute("INSERT INTO meta VALUES ('page_count', ?)", [inserted.to_string()])?;
    tx.commit()?;
    Ok(inserted)
}

fn write_pointer(root: &Path, pointer: &Obj) -> std::io::Result<()> {
    index_publish::write_json_atomic(&root.join(CURRENT_NAME), &Value::Object(pointer.clone()))
}

/// Outcome of [`ensure_fresh`]: the generation to read and whether it was just built.
#[derive(Debug, Clone, PartialEq)]
pub struct Freshness {
    pub generation: Generation,
    pub rebuilt: bool,
    pub previous: Option<String>,
    pub warnings: Vec<Value>,
}

/// A complete new-location pointer written by this index format.
pub fn usable_pointer(cur: Option<&Obj>) -> bool {
    match cur {
        Some(c) if !c.is_empty() => {
            pyval::truthy_opt(c.get("complete")) && c.get("format").is_some_and(|f| pyval::eq(f, &json!(INDEX_FORMAT)))
        }
        _ => false,
    }
}

fn get_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => pyval::eq(x, y),
        (Some(Value::Null), None) | (None, Some(Value::Null)) => true,
        _ => false,
    }
}

/// Best effort: record a new cheap fingerprint, only if the lock is free and the pointer unchanged.
fn refresh_fingerprint(root: &Path, pointer: &Obj) {
    let mut lock = index_publish::build_lock(root);
    match lock.try_acquire() {
        Ok(true) => {}
        _ => return,
    }
    let _ = index_publish::critical_section(Some(&mut lock), || -> Result<(), IndexError> {
        let cur = read_pointer(&root.join(CURRENT_NAME)).unwrap_or_default();
        if get_eq(cur.get("generation"), pointer.get("generation"))
            && get_eq(cur.get("corpus_digest"), pointer.get("corpus_digest"))
        {
            write_pointer(root, pointer).map_err(|e| IndexError::Os(e.to_string()))?;
        }
        Ok(())
    });
    lock.release();
}

/// The current new-location generation when its recorded corpus digest equals `digest`.
fn fresh_new(root: &Path, digest: Option<&str>) -> Option<Generation> {
    let cur = read_pointer(&root.join(CURRENT_NAME));
    if !usable_pointer(cur.as_ref()) {
        return None;
    }
    let cur = cur?;
    let digest = digest?;
    if cur.get("corpus_digest") != Some(&json!(digest)) {
        return None;
    }
    let db = pointer_db(root, cur.get("db"))?;
    Some(Generation {
        db,
        pointer: cur,
        legacy: false,
    })
}

/// Retire all but the pointer's generation and one other.
fn prune(root: &Path, keep: Option<&str>, previous: Option<&str>) -> Vec<PathBuf> {
    let gens = root.join("generations");
    if !gens.is_dir() {
        return Vec::new();
    }
    let mut others: Vec<(i32, i128, String, PathBuf)> = Vec::new();
    let Ok(rd) = std::fs::read_dir(&gens) else {
        return Vec::new();
    };
    for entry in rd.filter_map(|e| e.ok()) {
        let child = entry.path();
        let name = file_name(&child);
        if Some(name.as_str()) == keep || child.is_symlink() || !child.is_dir() {
            continue;
        }
        if name.starts_with(index_publish::TMP_PREFIX) {
            continue;
        }
        let Ok(md) = std::fs::metadata(&child) else {
            continue;
        };
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i128)
            .unwrap_or(0);
        others.push((i32::from(Some(name.as_str()) == previous), mtime, name, child));
    }
    others.sort_by(|a, b| b.cmp(a));
    let old: Vec<PathBuf> = others
        .into_iter()
        .skip(KEEP_GENERATIONS - 1)
        .map(|(_, _, _, p)| p)
        .collect();
    index_publish::retire(&old, root)
}

fn str_or_none(v: Option<&Value>) -> Option<String> {
    match v {
        Some(x) if pyval::truthy(x) => {
            let s = pyval::str_(x);
            if s.is_empty() { None } else { Some(s) }
        }
        _ => None,
    }
}

/// Return a generation matching the current corpus, building one when needed.
#[allow(clippy::too_many_arguments)]
pub fn ensure_fresh(
    store: &Path,
    schema: Option<&Obj>,
    projection: Option<&Projection>,
    allow_legacy: bool,
    wait: Option<f64>,
    guard_ignore: bool,
    force: bool,
) -> Result<Freshness, IndexError> {
    let root = index_root(store)?;
    let base = index_location::indexes_base(store)?;
    index_location::reject_symlink_escape(&base, &root)?;
    let paths_ = eligible_paths(store, schema);
    let fingerprint = cheap_fingerprint(store, schema, Some(&paths_));
    let digest: Option<String> = match projection {
        Some(p) => {
            if !p.complete {
                return Err(IndexError::NotBuilt("incomplete".into()));
            }
            Some(p.corpus_digest.clone())
        }
        None if force => None,
        None => content_digest(store, schema, Some(&paths_)),
    };
    let hit = if force || digest.is_none() {
        None
    } else {
        fresh_new(&root, digest.as_deref())
    };
    if let Some(hit) = hit {
        let mut pointer = hit.pointer;
        if pointer.get("cheap_fingerprint") != Some(&json!(fingerprint)) {
            pointer.insert("cheap_fingerprint".into(), json!(fingerprint));
            refresh_fingerprint(&root, &pointer);
        }
        return Ok(Freshness {
            generation: Generation {
                db: hit.db,
                pointer,
                legacy: false,
            },
            rebuilt: false,
            previous: None,
            warnings: Vec::new(),
        });
    }
    let owned;
    let projection: &Projection = match projection {
        Some(p) => p,
        None => {
            owned = project_store(store, schema, false)?;
            if !owned.complete {
                return Err(IndexError::NotBuilt("incomplete".into()));
            }
            &owned
        }
    };
    let digest = projection.corpus_digest.clone();
    let current = read_pointer(&root.join(CURRENT_NAME));
    if allow_legacy && !force {
        let mut found: Vec<Generation> = Vec::new();
        let state = if has_new_index(&root) {
            index_location::STALE
        } else {
            index_location::MISSING
        };
        let choice = index_location::choose_source(state, || {
            if let Some(legacy) = read_pointer(&legacy_root(store).join(CURRENT_NAME))
                && !legacy.is_empty()
                && pyval::truthy_opt(legacy.get("complete"))
                && legacy.get("corpus_digest") == Some(&json!(digest))
                && let Some(db) = legacy_pointer_db(store, legacy.get("db"))
            {
                found.push(Generation {
                    db,
                    pointer: legacy,
                    legacy: true,
                });
            }
            !found.is_empty()
        });
        if choice == index_location::USE_LEGACY {
            return Ok(Freshness {
                generation: found.remove(0),
                rebuilt: false,
                previous: None,
                warnings: Vec::new(),
            });
        }
    }
    let previous = str_or_none(current.as_ref().and_then(|c| c.get("generation")));
    let guard_warnings: RefCell<Vec<Value>> = RefCell::new(Vec::new());
    let mut lock_warnings: Vec<Value> = Vec::new();

    let build = |lock: &mut OwnedLock| -> Result<Generation, IndexError> {
        if guard_ignore
            && let Some(guarded) = ensure_indexes_ignored(store)
            && guarded.get("level") == Some(&json!("warning"))
        {
            guard_warnings.borrow_mut().push(guarded);
        }
        let gen_id = format!(
            "{}-{}",
            chrono::Local::now().format("%Y%m%dT%H%M%S"),
            &pyval::uuid4_hex()[..8]
        );
        let tmp_dir = root.join(format!("{}{gen_id}", index_publish::TMP_PREFIX));
        let dest = root.join("generations").join(&gen_id);
        index_location::reject_symlink_escape(&base, &tmp_dir)?;
        index_location::reject_symlink_escape(&base, &dest)?;
        std::fs::create_dir_all(&tmp_dir).map_err(|e| os_err(&e, &tmp_dir))?;
        let built = (|| -> Result<i64, IndexError> {
            let inserted = write_sqlite(&tmp_dir.join(DB_NAME), &projection.pages, &digest)?;
            index_publish::ensure_owned(Some(lock))?;
            index_publish::publish_dir(&tmp_dir, &dest).map_err(|e| os_err(&e, &dest))?;
            Ok(inserted)
        })();
        let inserted = match built {
            Ok(n) => n,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(e);
            }
        };
        let mut pointer = Obj::new();
        pointer.insert("format".into(), json!(INDEX_FORMAT));
        pointer.insert("generation".into(), json!(gen_id));
        pointer.insert("corpus_digest".into(), json!(digest));
        pointer.insert("cheap_fingerprint".into(), json!(fingerprint));
        pointer.insert("db".into(), json!(format!("generations/{gen_id}/{DB_NAME}")));
        pointer.insert("complete".into(), json!(true));
        pointer.insert("count".into(), json!(inserted));
        let retired = index_publish::critical_section(Some(lock), || -> Result<Vec<PathBuf>, IndexError> {
            let before = read_pointer(&root.join(CURRENT_NAME)).unwrap_or_default();
            write_pointer(&root, &pointer).map_err(|e| os_err(&e, &root.join(CURRENT_NAME)))?;
            let prev = str_or_none(before.get("generation"));
            Ok(prune(&root, Some(&gen_id), prev.as_deref()))
        });
        let retired = match retired {
            Ok(r) => r,
            Err(IndexError::Busy(b)) if b.is_lock_lost() => {
                let _ = std::fs::remove_dir_all(&dest);
                return Err(IndexError::Busy(b));
            }
            Err(e) => return Err(e),
        };
        index_publish::discard(&retired);
        Ok(Generation {
            db: dest.join(DB_NAME),
            pointer,
            legacy: false,
        })
    };
    let (generation, built) = index_publish::locked_build(
        &root,
        || if force { None } else { fresh_new(&root, Some(&digest)) },
        build,
        wait,
        Some(&mut lock_warnings),
    )?;
    let mut warnings = guard_warnings.into_inner();
    warnings.extend(lock_warnings);
    Ok(Freshness {
        generation,
        rebuilt: built,
        previous: if built { previous } else { None },
        warnings,
    })
}

/// Publish a complete generation of a recall-enabled store under the project-owned root.
pub fn publish_generation(
    store: &Path,
    schema: Option<&Obj>,
    focused: bool,
    projection: Option<&Projection>,
    force: bool,
) -> Result<Value, IndexError> {
    if focused {
        return Err(IndexError::Location(IndexLocationError::new(
            "focused compile cannot publish a complete generation",
        )));
    }
    if !recall_enabled(schema) {
        return Ok(json!({"published": false, "reason": "recall_disabled"}));
    }
    publish_fts5(store, schema, projection, force)
}

/// Make the new-location fts5 index fresh (any store); legacy is never used or written.
pub fn publish_fts5(
    store: &Path,
    schema: Option<&Obj>,
    projection: Option<&Projection>,
    force: bool,
) -> Result<Value, IndexError> {
    let where_ = index_location::describe(store, DRIVER_TYPE)?;
    let fresh = match ensure_fresh(store, schema, projection, false, None, false, force) {
        Err(IndexError::NotBuilt(reason)) => {
            let mut out = Obj::new();
            out.insert("published".into(), json!(false));
            out.insert("reason".into(), json!(reason));
            extend(&mut out, &where_);
            return Ok(Value::Object(out));
        }
        other => other?,
    };
    let pointer = &fresh.generation.pointer;
    let get = |k: &str| pointer.get(k).cloned().unwrap_or(Value::Null);
    let mut out = Obj::new();
    out.insert("published".into(), json!(true));
    out.insert("reused".into(), json!(!fresh.rebuilt));
    out.insert("generation".into(), get("generation"));
    out.insert("corpus_digest".into(), get("corpus_digest"));
    out.insert("cheap_fingerprint".into(), get("cheap_fingerprint"));
    out.insert("db".into(), get("db"));
    out.insert("complete".into(), json!(true));
    out.insert("count".into(), get("count"));
    extend(&mut out, &where_);
    if let Some(prev) = fresh.previous.as_ref().filter(|p| !p.is_empty()) {
        out.insert("previous_generation".into(), json!(prev));
    }
    if !fresh.warnings.is_empty() {
        out.insert("warnings".into(), Value::Array(fresh.warnings.clone()));
    }
    Ok(Value::Object(out))
}

fn extend(out: &mut Obj, extra: &Value) {
    if let Value::Object(m) = extra {
        for (k, v) in m {
            out.insert(k.clone(), v.clone());
        }
    }
}

/// `Path(str(raw or "").strip().replace("\\", "/"))` as normal parts, unless absolute or `..`.
fn relative_pointer(raw: Option<&Value>) -> Option<Vec<String>> {
    let text = match raw {
        Some(v) if pyval::truthy(v) => pyval::str_(v),
        _ => String::new(),
    };
    let text = pyval::strip(&text).replace('\\', "/");
    if text.is_empty() || text.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for c in Path::new(&text).components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => return None,
            Component::Normal(n) => parts.push(n.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    Some(parts)
}

fn join_parts(base: &Path, parts: &[String]) -> PathBuf {
    let mut p = base.to_path_buf();
    for part in parts {
        p.push(part);
    }
    p
}

/// Resolve a pointer `db` stored relative to the index root `root`.
pub fn pointer_db(root: &Path, raw: Option<&Value>) -> Option<PathBuf> {
    let rel = relative_pointer(raw)?;
    if rel.first().map(String::as_str) != Some("generations") {
        return None;
    }
    let lexical = join_parts(root, &rel);
    if skipping_symlinks() && is_symlink_entry(&lexical) {
        note_skipped_symlink(&lexical, "index database");
        return None;
    }
    index_location::reject_symlink_escape(root, &lexical).ok()?;
    let candidate = paths::resolve(&lexical);
    if !candidate.starts_with(paths::resolve(root)) {
        return None;
    }
    candidate.is_file().then_some(candidate)
}

/// Deprecated layout: `db` relative to the store under `.atlas-index/recall`.
pub fn legacy_pointer_db(store: &Path, raw: Option<&Value>) -> Option<PathBuf> {
    let rel = relative_pointer(raw)?;
    let legacy = index_location::legacy_name(DRIVER_TYPE).unwrap_or(DRIVER_TYPE);
    if rel.len() < 2 || rel[0] != INDEX_DIR || rel[1] != legacy {
        return None;
    }
    let lexical = join_parts(store, &rel);
    if mesh_symlink(&lexical) {
        note_skipped_symlink(&lexical, "index database");
        return None;
    }
    let candidate = paths::resolve(&lexical);
    if !candidate.starts_with(paths::resolve(store)) {
        return None;
    }
    candidate.is_file().then_some(candidate)
}

/// First usable generation whose recorded corpus digest is current.
pub fn find_generation(
    store: &Path,
    digest: Option<&str>,
    schema: Option<&Obj>,
    fast_path: bool,
) -> Option<Generation> {
    let mut fingerprint: Option<String> = None;
    let mut current: Option<String> = digest.map(str::to_string);
    let mut hashed = !fast_path;
    let paths_ = if fast_path {
        Some(eligible_paths(store, schema))
    } else {
        None
    };
    for g in candidates(store) {
        let cur = &g.pointer;
        if fast_path {
            if fingerprint.is_none() {
                fingerprint = Some(cheap_fingerprint(store, schema, paths_.as_deref()));
            }
            let fp_ok = match cur.get("cheap_fingerprint") {
                Some(v) if pyval::truthy(v) => Some(v) == fingerprint.as_ref().map(|f| json!(f)).as_ref(),
                _ => false,
            };
            if !fp_ok {
                continue;
            }
            if !hashed {
                current = content_digest(store, schema, paths_.as_deref());
                hashed = true;
            }
        }
        match &current {
            Some(c) if cur.get("corpus_digest") == Some(&json!(c)) => return Some(g),
            _ => continue,
        }
    }
    None
}

pub fn matching_generation(store: &Path, digest: &str) -> Option<PathBuf> {
    find_generation(store, Some(digest), None, false).map(|g| g.db)
}

pub fn matching_fast_path(store: &Path, schema: Option<&Obj>) -> Option<PathBuf> {
    find_generation(store, None, schema, true).map(|g| g.db)
}

pub fn legacy_warning(store: &Path) -> Result<Value, IndexLocationError> {
    index_location::legacy_warning(store, DRIVER_TYPE)
}

/// `str(value or default)` of a sqlite column.
fn col_text(v: &SqlValue, default: &str) -> String {
    match v {
        SqlValue::Null => default.into(),
        SqlValue::Integer(0) => default.into(),
        SqlValue::Integer(i) => i.to_string(),
        SqlValue::Real(f) if *f == 0.0 => default.into(),
        SqlValue::Real(f) => pyval::float_repr(*f),
        SqlValue::Text(s) if s.is_empty() => default.into(),
        SqlValue::Text(s) => s.clone(),
        SqlValue::Blob(b) if b.is_empty() => default.into(),
        SqlValue::Blob(b) => format!("b{}", crate::pyjson::py_repr_str(&String::from_utf8_lossy(b))),
    }
}

pub fn pages_from_db(db_path: &Path) -> Result<Vec<ProjectedPage>, IndexError> {
    let conn = open_db(db_path)?;
    let mut stmt =
        conn.prepare("SELECT id, path, role, digest, title, description, body, meta_json, edges_json FROM pages")?;
    let mut rows = stmt.query([])?;
    let mut pages = Vec::new();
    while let Some(row) = rows.next()? {
        let cols: Vec<SqlValue> = (0..9)
            .map(|i| row.get::<_, SqlValue>(i).unwrap_or(SqlValue::Null))
            .collect();
        let meta = match crate::core::jsonutil::loads(&col_text(&cols[7], "{}")) {
            Ok(Value::Object(m)) => m,
            _ => Obj::new(),
        };
        let edges = match crate::core::jsonutil::loads(&col_text(&cols[8], "[]")) {
            Ok(Value::Array(a)) => a,
            _ => Vec::new(),
        };
        pages.push(ProjectedPage {
            page_id: col_text(&cols[0], "None"),
            path: col_text(&cols[1], "None"),
            role: col_text(&cols[2], "concept"),
            digest: col_text(&cols[3], ""),
            meta,
            body: col_text(&cols[6], ""),
            title: col_text(&cols[4], ""),
            description: col_text(&cols[5], ""),
            edges,
            error: None,
        });
    }
    Ok(pages)
}

/// Open a published index read-only (`file:...?mode=ro`).
pub fn open_db(path: &Path) -> Result<Connection, IndexError> {
    if mesh_symlink(path) {
        note_skipped_symlink(path, "index database");
        return Err(IndexError::Sqlite(format!(
            "mesh scope skipped symlink index database: {}",
            paths::s(path)
        )));
    }
    let resolved = paths::resolve(path);
    Ok(Connection::open_with_flags(
        &resolved,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?)
}

/// Build a throw-away index in the system temp directory (`atlas-recall-eph-*.sqlite`).
pub fn build_ephemeral(projection: &Projection) -> Result<PathBuf, IndexError> {
    let path = mkstemp_sqlite().map_err(|e| IndexError::Os(e.to_string()))?;
    write_sqlite(&path, &projection.pages, &projection.corpus_digest)?;
    Ok(path)
}

fn mkstemp_sqlite() -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir();
    loop {
        let name = format!("atlas-recall-eph-{}.sqlite", &pyval::uuid4_hex()[..8]);
        let p = dir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_pointer_rules() {
        assert_eq!(
            relative_pointer(Some(&json!(" generations/x/./p.sqlite "))),
            Some(vec!["generations".into(), "x".into(), "p.sqlite".into()])
        );
        assert_eq!(relative_pointer(Some(&json!("/abs"))), None);
        assert_eq!(relative_pointer(Some(&json!("a/../b"))), None);
        assert_eq!(relative_pointer(Some(&json!(0))), None);
    }

    #[test]
    fn usable_pointer_requires_format_and_complete() {
        let p = json!({"format": 2.0, "complete": 1});
        assert!(usable_pointer(p.as_object()));
        let p = json!({"format": 1, "complete": true});
        assert!(!usable_pointer(p.as_object()));
    }
}

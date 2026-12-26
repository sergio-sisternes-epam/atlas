//! Port of `scripts/atlas_cli/core/meshfile.py`: project-root
//! `atlas-mesh.json` — catalogue only, no tokens.
//!
//! Also hosts the small Python-value helpers (`truthy`, `py_eq`, `py_repr`,
//! `py_str`) shared by the ports in this cluster, and a hand-written
//! Draft 2020-12 validator for exactly the keywords
//! `schemas/atlas-mesh.schema.json` uses.

use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::identity::normalise;
use super::owned_lock::OwnedLock;

pub const MESH_NAME: &str = "atlas-mesh.json";
/// Python iterates a `frozenset` here (hash order); this port uses the listed order.
pub const FORBIDDEN: [&str; 5] = ["token", "pat", "password", "secret", "credential"];
pub const STRATEGIES: [&str; 2] = ["shared", "dedicated"];
pub const DEFAULT_STRATEGY: &str = "dedicated";
pub const SHARED_REF: &str = "atlas";
pub const RECALL_ENGINES: [&str; 3] = ["grep", "bm25", "nanograph"];
pub const RECALL_KEYS: [&str; 1] = ["engine"];
pub const SCOPES: [&str; 2] = ["store", "mesh"];
pub const GRAPH_DRIVERS: [&str; 2] = ["native", "nanograph"];
pub const GRAPH_KEYS: [&str; 2] = ["driver", "scope"];
pub const MESH_RECALL_KEYS: [&str; 2] = ["rrf_k", "scope"];
pub const TOP_RECALL_KEYS: [&str; 3] = ["engine", "rrf_k", "scope"];
pub const RRF_K_MIN: i64 = 1;
pub const RRF_K_MAX: i64 = 1000;
pub const DEFAULT_RRF_K: i64 = 60;
pub const MESH_MEMBER_KEY: &str = "mesh_member";
pub const LOCK_NAME: &str = "atlas-mesh.json.lock";
pub const MESH_LOCK_STALE_SECONDS: f64 = 60.0;
pub const MESH_LOCK_WAIT_SECONDS: f64 = 10.0;
pub const MESH_LOCK_POLL_SECONDS: f64 = 0.05;
pub const DEFAULT_TARGET: &str = "default";

const SCHEMA_TEXT: &str = include_str!("../../../scripts/atlas_cli/schemas/atlas-mesh.schema.json");

// --- Python value helpers ------------------------------------------------

/// `bool(value)`.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn num_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// Python `==` between JSON-loaded values (`True == 1 == 1.0`).
pub fn py_value_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64()) {
            (Some(i), Some(j)) => i == j,
            _ => match (x.as_u64(), y.as_u64()) {
                (Some(i), Some(j)) => i == j,
                _ => x.as_f64() == y.as_f64(),
            },
        },
        (Value::Bool(_) | Value::Number(_), Value::Bool(_) | Value::Number(_)) => num_f64(a) == num_f64(b),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_value_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_value_eq(v, w)))
        }
        _ => a == b,
    }
}

/// `d.get(key) == value` (a missing key is `None`).
pub fn py_eq(a: Option<&Value>, b: &Value) -> bool {
    py_value_eq(a.unwrap_or(&Value::Null), b)
}

/// `repr(value)` of a JSON-loaded Python value.
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => {
            if n.is_f64() {
                crate::pyjson::py_float_repr(n.as_f64().unwrap_or(0.0))
            } else {
                n.to_string()
            }
        }
        Value::String(s) => crate::pyjson::py_repr_str(s),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", crate::pyjson::py_repr_str(k), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// `str(value)`.
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// `str(d.get(key))` (a missing key is `"None"`).
pub fn py_str_opt(v: Option<&Value>) -> String {
    v.map(py_str).unwrap_or_else(|| "None".into())
}

fn is_int(v: &Value) -> bool {
    matches!(v, Value::Number(n) if n.is_i64() || n.is_u64())
}

// --- errors --------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshErrorKind {
    /// `MeshFileError`.
    Mesh,
    /// `MeshLockTimeout` (a `MeshFileError`).
    LockTimeout,
    /// `MeshLockLost` (a `MeshFileError`).
    LockLost,
    /// An `OSError` that Python lets propagate.
    Os,
    /// A non-mesh `ValueError` (`JSONDecodeError`, `UnicodeDecodeError`).
    Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeshFileError {
    pub msg: String,
    pub kind: MeshErrorKind,
}

impl MeshFileError {
    pub fn new(msg: impl Into<String>) -> Self {
        MeshFileError {
            msg: msg.into(),
            kind: MeshErrorKind::Mesh,
        }
    }
    fn of(msg: impl Into<String>, kind: MeshErrorKind) -> Self {
        MeshFileError { msg: msg.into(), kind }
    }
    /// `isinstance(e, MeshFileError)`.
    pub fn is_mesh(&self) -> bool {
        matches!(
            self.kind,
            MeshErrorKind::Mesh | MeshErrorKind::LockTimeout | MeshErrorKind::LockLost
        )
    }
}

impl MeshFileError {
    /// Python exception class name (used when the error escapes as a traceback).
    pub fn exc_name(&self) -> &'static str {
        match self.kind {
            MeshErrorKind::Mesh => "atlas_cli.core.meshfile.MeshFileError",
            MeshErrorKind::LockTimeout => "atlas_cli.core.meshfile.MeshLockTimeout",
            MeshErrorKind::LockLost => "atlas_cli.core.meshfile.MeshLockLost",
            MeshErrorKind::Os => "OSError",
            MeshErrorKind::Value => "ValueError",
        }
    }

    /// Print a Python-style uncaught exception tail and return exit code 1.
    pub fn uncaught(&self) -> i32 {
        crate::out::eprintln("Traceback (most recent call last):");
        crate::out::eprintln(&format!("{}: {}", self.exc_name(), self.msg));
        1
    }
}

impl std::fmt::Display for MeshFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

/// Result of a mesh row write: the file and any non-fatal warning items.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshWrite {
    pub path: PathBuf,
    pub warnings: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecallWrite {
    pub path: PathBuf,
    pub target: String,
    pub previous: Option<Value>,
    pub value: Option<String>,
    pub changed: bool,
    pub warnings: Vec<Value>,
}

/// `str(UnicodeDecodeError)` for a utf-8 read.
pub fn unicode_error(bytes: &[u8], e: &std::str::Utf8Error) -> String {
    let pos = e.valid_up_to();
    let byte = bytes.get(pos).copied().unwrap_or(0);
    let reason = match e.error_len() {
        None => "unexpected end of data",
        Some(_) if (0x80..0xc2).contains(&byte) || byte >= 0xf5 => "invalid start byte",
        Some(_) => "invalid continuation byte",
    };
    format!("'utf-8' codec can't decode byte 0x{byte:02x} in position {pos}: {reason}")
}

/// `path.read_text(encoding="utf-8")` with Python-shaped errors.
pub fn read_text(path: &Path) -> Result<String, MeshFileError> {
    let bytes =
        std::fs::read(path).map_err(|e| MeshFileError::of(super::jsonutil::oserror(&e, path), MeshErrorKind::Os))?;
    match std::str::from_utf8(&bytes) {
        Ok(_) => Ok(String::from_utf8(bytes).unwrap_or_default()),
        Err(e) => Err(MeshFileError::of(unicode_error(&bytes, &e), MeshErrorKind::Value)),
    }
}

// --- lock ------------------------------------------------------------------

/// Serialise every mesh mutation on `<project>/atlas-mesh.json.lock`.
///
/// Waits up to [`MESH_LOCK_WAIT_SECONDS`], taking over a stale lock; returns
/// a `LockTimeout` error otherwise. Nothing is written without it. When the
/// ignore rules for the lock cannot be added, the
/// `atlas_mesh_lock_ignore_failed` warning item is appended to `warnings`.
pub fn with_mesh_lock<T>(
    project: &Path,
    warnings: Option<&mut Vec<Value>>,
    f: impl FnOnce(&mut OwnedLock) -> Result<T, MeshFileError>,
) -> Result<T, MeshFileError> {
    let mut lock = OwnedLock::new(
        project,
        LOCK_NAME,
        MESH_LOCK_STALE_SECONDS,
        super::owned_lock::TAKEOVER_STALE_SECONDS,
    );
    let deadline = Instant::now() + Duration::from_secs_f64(MESH_LOCK_WAIT_SECONDS);
    loop {
        let got = lock.try_acquire().map_err(|e| {
            MeshFileError::new(format!(
                "cannot take {}: {}; not modified",
                lock.path.display(),
                super::owned_lock::strerror(&e)
            ))
        })?;
        if got {
            break;
        }
        if Instant::now() >= deadline {
            return Err(MeshFileError::of(
                format!(
                    "{} is held by another atlas process (waited 10s); retry, or remove the lock file if no atlas command is running; not modified",
                    lock.path.display()
                ),
                MeshErrorKind::LockTimeout,
            ));
        }
        std::thread::sleep(Duration::from_secs_f64(MESH_LOCK_POLL_SECONDS));
    }
    let item = super::ignore_guard::ensure_mesh_lock_ignored(project).item();
    if let Some(item) = item
        && item.get("level").and_then(Value::as_str) == Some("warning")
        && let Some(w) = warnings
    {
        w.push(item);
    }
    let result = f(&mut lock);
    lock.release();
    result
}

/// Re-check ownership and replace `fp` under the lock's takeover guard.
fn write_locked(
    lock: &mut OwnedLock,
    fp: &Path,
    doc: &Value,
    indent: Indent,
    trailing_newline: bool,
) -> Result<(), MeshFileError> {
    let lost_msg = format!(
        "{} was taken over by another writer (lock_lost); {} not modified",
        lock.path.display(),
        fp.display()
    );
    lock.owned_critical_section(
        |_m| MeshFileError::of(lost_msg.clone(), MeshErrorKind::LockLost),
        || {
            write_json_atomic(fp, doc, indent, trailing_newline)
                .map_err(|e| MeshFileError::of(super::jsonutil::oserror(&e, fp), MeshErrorKind::Os))
        },
    )
}

pub fn find_project_root(start: Option<&Path>) -> PathBuf {
    let cur = super::paths::resolve(&start.map(Path::to_path_buf).unwrap_or_else(super::paths::cwd));
    for d in cur.ancestors() {
        if d.join(".git").exists() || d.join(MESH_NAME).exists() {
            return d.to_path_buf();
        }
    }
    cur
}

pub fn mesh_path(project: &Path) -> PathBuf {
    project.join(MESH_NAME)
}

fn invalid_json(fp: &Path, e: &super::jsonutil::StrictJsonError) -> String {
    format!("invalid JSON in {}: {}", fp.display(), e.0)
}

pub fn load(project: &Path) -> Result<Value, MeshFileError> {
    load_opts(project, false)
}

/// `load(project, required=True)`: read a listing, or fail if it cannot be opened.
pub fn load_required(project: &Path) -> Result<Value, MeshFileError> {
    load_opts(project, true)
}

/// `load(project, required=)`: read a listing, or raise if a caller requires it and it cannot be opened.
pub fn load_opts(project: &Path, required: bool) -> Result<Value, MeshFileError> {
    let fp = mesh_path(project);
    if !required && !fp.is_file() {
        return Ok(json!({"version": 1, "stores": []}));
    }
    let text = read_text(&fp)?;
    let data = super::jsonutil::loads(&text).map_err(|e| MeshFileError::new(invalid_json(&fp, &e)))?;
    let errs = validate_doc(&data, Some(&fp.to_string_lossy()));
    if !errs.is_empty() {
        return Err(MeshFileError::new(errs.join("; ")));
    }
    Ok(data)
}

/// Like [`load`], but a bad `recall`, `graph` or `mesh_member` key does not hide the store rows.
pub fn load_for_location(project: &Path) -> Result<Value, MeshFileError> {
    let fp = mesh_path(project);
    let original = match load(project) {
        Ok(v) => return Ok(v),
        Err(e) if e.is_mesh() => e,
        Err(e) => return Err(e),
    };
    let text = read_text(&fp)?;
    let data = super::jsonutil::loads(&text).map_err(|e| MeshFileError::of(e.0, MeshErrorKind::Value))?;
    let src = fp.to_string_lossy().into_owned();
    if !data.is_object()
        || (recall_errors(&data, Some(&src)).is_empty() && mesh_key_errors(&data, Some(&src)).is_empty())
    {
        return Err(original);
    }
    if !validate_doc(&strip_preferences(&data), None).is_empty() {
        return Err(original);
    }
    Ok(data)
}

fn strip_preferences(data: &Value) -> Value {
    let mut out = strip_recall(data);
    if let Value::Object(o) = &mut out {
        o.shift_remove("graph");
        if let Some(Value::Array(stores)) = o.get_mut("stores") {
            for row in stores.iter_mut() {
                if let Value::Object(r) = row {
                    r.shift_remove(MESH_MEMBER_KEY);
                }
            }
        }
    }
    out
}

/// A copy of a mesh document without any `recall` blocks.
pub fn strip_recall(data: &Value) -> Value {
    let Value::Object(src) = data else {
        return data.clone();
    };
    let mut out: Map<String, Value> = src
        .iter()
        .filter(|(k, _)| *k != "recall")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if let Some(Value::Array(stores)) = src.get("stores") {
        let rows = stores
            .iter()
            .map(|row| match row {
                Value::Object(r) => Value::Object(
                    r.iter()
                        .filter(|(k, _)| *k != "recall")
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                ),
                other => other.clone(),
            })
            .collect();
        out.insert("stores".into(), Value::Array(rows));
    }
    Value::Object(out)
}

/// Errors for one `recall` block; `top_level` also allows `scope` and `rrf_k`.
pub fn recall_block_errors(block: &Value, where_: &str, top_level: bool) -> Vec<String> {
    let allowed = RECALL_ENGINES.join(", ");
    let Value::Object(b) = block else {
        return vec![format!(
            "{where_}: recall must be an object like {{\"engine\": \"bm25\"}}; allowed engine values: {allowed}"
        )];
    };
    let mut errs = Vec::new();
    let keys: &[&str] = if top_level { &TOP_RECALL_KEYS } else { &RECALL_KEYS };
    let mut unknown: Vec<&String> = b.keys().filter(|k| !keys.contains(&k.as_str())).collect();
    unknown.sort();
    for key in unknown {
        if !top_level && MESH_RECALL_KEYS.contains(&key.as_str()) {
            errs.push(format!(
                "{where_}: recall.{key} is a mesh-level setting and is not allowed on a store row; set it in the top-level recall block"
            ));
            continue;
        }
        errs.push(format!(
            "{where_}: unknown key {} in recall; allowed keys: {}",
            crate::pyjson::py_repr_str(key),
            keys.join(", ")
        ));
    }
    if let Some(e) = b.get("engine")
        && !e.as_str().is_some_and(|s| RECALL_ENGINES.contains(&s))
    {
        errs.push(format!(
            "{where_}: recall.engine {} is not allowed; allowed values: {allowed}",
            py_repr(e)
        ));
    }
    if top_level
        && let Some(s) = b.get("scope")
        && !s.as_str().is_some_and(|x| SCOPES.contains(&x))
    {
        errs.push(format!(
            "{where_}: recall.scope {} is not allowed; allowed values: {}",
            py_repr(s),
            SCOPES.join(", ")
        ));
    }
    if top_level
        && let Some(k) = b.get("rrf_k")
        && !valid_rrf_k(k)
    {
        errs.push(format!(
            "{where_}: recall.rrf_k {} is not allowed; expected an integer from {RRF_K_MIN} to {RRF_K_MAX}",
            py_repr(k)
        ));
    }
    errs
}

/// An integer in 1..1000; booleans and floats (even 60.0) are rejected.
pub fn valid_rrf_k(value: &Value) -> bool {
    is_int(value) && value.as_i64().is_some_and(|v| (RRF_K_MIN..=RRF_K_MAX).contains(&v))
}

pub fn graph_block_errors(block: &Value, where_: &str) -> Vec<String> {
    let Value::Object(b) = block else {
        return vec![format!(
            "{where_}: graph must be an object like {{\"scope\": \"store\", \"driver\": \"native\"}}"
        )];
    };
    let mut errs = Vec::new();
    let mut unknown: Vec<&String> = b.keys().filter(|k| !GRAPH_KEYS.contains(&k.as_str())).collect();
    unknown.sort();
    for key in unknown {
        errs.push(format!(
            "{where_}: unknown key {} in graph; allowed keys: {}",
            crate::pyjson::py_repr_str(key),
            GRAPH_KEYS.join(", ")
        ));
    }
    if let Some(s) = b.get("scope")
        && !s.as_str().is_some_and(|x| SCOPES.contains(&x))
    {
        errs.push(format!(
            "{where_}: graph.scope {} is not allowed; allowed values: {}",
            py_repr(s),
            SCOPES.join(", ")
        ));
    }
    if let Some(d) = b.get("driver")
        && !d.as_str().is_some_and(|x| GRAPH_DRIVERS.contains(&x))
    {
        errs.push(format!(
            "{where_}: graph.driver {} is not allowed; allowed values: {}",
            py_repr(d),
            GRAPH_DRIVERS.join(", ")
        ));
    }
    errs
}

/// `str(row.get("id") or fallback)`.
fn row_label(row: &Map<String, Value>, fallback: String) -> String {
    match row.get("id") {
        Some(v) if truthy(v) => py_str(v),
        _ => fallback,
    }
}

/// Clear messages for the top-level `graph` block and row `mesh_member` flags.
pub fn mesh_key_errors(data: &Value, source: Option<&str>) -> Vec<String> {
    let Value::Object(d) = data else {
        return Vec::new();
    };
    let label = source.unwrap_or(MESH_NAME);
    let mut errs = Vec::new();
    if let Some(g) = d.get("graph") {
        errs.extend(graph_block_errors(g, &format!("{label}: project default")));
    }
    if let Some(Value::Array(stores)) = d.get("stores") {
        for (i, row) in stores.iter().enumerate() {
            if let Value::Object(r) = row
                && let Some(m) = r.get(MESH_MEMBER_KEY)
                && !m.is_boolean()
            {
                let sid = row_label(r, format!("stores[{i}]"));
                errs.push(format!(
                    "{label}: store {sid}: {MESH_MEMBER_KEY} must be true or false, got {}",
                    py_repr(m)
                ));
            }
        }
    }
    errs
}

/// `mesh_member` defaults to true; only an explicit `false` excludes a row.
pub fn is_mesh_member(row: Option<&Value>) -> bool {
    !matches!(row.and_then(|r| r.get(MESH_MEMBER_KEY)), Some(Value::Bool(false)))
}

/// Clear messages for invalid `recall` blocks (top level and store rows).
pub fn recall_errors(data: &Value, source: Option<&str>) -> Vec<String> {
    let Value::Object(d) = data else {
        return Vec::new();
    };
    let label = source.unwrap_or(MESH_NAME);
    let mut errs = Vec::new();
    if let Some(r) = d.get("recall") {
        errs.extend(recall_block_errors(r, &format!("{label}: project default"), true));
    }
    if let Some(Value::Array(stores)) = d.get("stores") {
        for (i, row) in stores.iter().enumerate() {
            if let Value::Object(r) = row
                && let Some(block) = r.get("recall")
            {
                let sid = row_label(r, format!("stores[{i}]"));
                errs.extend(recall_block_errors(block, &format!("{label}: store {sid}"), false));
            }
        }
    }
    errs
}

/// A path element of a jsonschema `absolute_path`.
#[derive(Debug, Clone, PartialEq)]
enum PathElem {
    Key(String),
    Index(usize),
}

fn key_is(p: Option<&PathElem>, k: &str) -> bool {
    matches!(p, Some(PathElem::Key(x)) if x == k)
}

fn in_recall(parts: &[PathElem]) -> bool {
    key_is(parts.first(), "recall")
        || (parts.len() >= 3 && key_is(parts.first(), "stores") && key_is(parts.get(2), "recall"))
}

/// Schema paths reported by `recall_errors` or `mesh_key_errors` with clearer text.
fn custom_checked(parts: &[PathElem]) -> bool {
    if in_recall(parts) || key_is(parts.first(), "graph") {
        return true;
    }
    parts.len() >= 3 && key_is(parts.first(), "stores") && key_is(parts.get(2), MESH_MEMBER_KEY)
}

// --- minimal Draft 2020-12 validator ---------------------------------------

fn schema() -> &'static Value {
    static S: OnceLock<Value> = OnceLock::new();
    S.get_or_init(|| serde_json::from_str(SCHEMA_TEXT).expect("atlas-mesh schema is valid JSON"))
}

fn is_type(v: &Value, t: &str) -> bool {
    match t {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        "number" => v.is_number(),
        "integer" => match v {
            Value::Number(n) => n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0),
            _ => false,
        },
        _ => false,
    }
}

fn resolve_ref<'a>(root: &'a Value, r: &str) -> Option<&'a Value> {
    let mut cur = root;
    for part in r.strip_prefix("#/")?.split('/') {
        cur = cur.get(part)?;
    }
    Some(cur)
}

fn num_cmp(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64()) {
            (Some(i), Some(j)) => Some(i.cmp(&j)),
            _ => x.as_f64()?.partial_cmp(&y.as_f64()?),
        },
        _ => None,
    }
}

/// jsonschema's `equal` (bools are not numbers; `1 == 1.0`).
fn schema_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Bool(_), Value::Number(_)) | (Value::Number(_), Value::Bool(_)) => false,
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| schema_equal(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| schema_equal(v, w)))
        }
        _ => py_value_eq(a, b),
    }
}

fn iter_errors(
    root: &Value,
    schema: &Value,
    inst: &Value,
    path: &mut Vec<PathElem>,
    out: &mut Vec<(Vec<PathElem>, String)>,
) {
    let Value::Object(s) = schema else { return };
    for (kw, val) in s {
        match kw.as_str() {
            "$ref" => {
                if let Some(target) = val.as_str().and_then(|r| resolve_ref(root, r)) {
                    iter_errors(root, target, inst, path, out);
                }
            }
            "type" => {
                let types: Vec<&str> = match val {
                    Value::String(t) => vec![t.as_str()],
                    Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                    _ => vec![],
                };
                if !types.iter().any(|t| is_type(inst, t)) {
                    let reprs: Vec<String> = types.iter().map(|t| crate::pyjson::py_repr_str(t)).collect();
                    out.push((
                        path.clone(),
                        format!("{} is not of type {}", py_repr(inst), reprs.join(", ")),
                    ));
                }
            }
            "additionalProperties" => {
                if let (Value::Object(o), Value::Bool(false)) = (inst, val) {
                    let props = s.get("properties").and_then(Value::as_object);
                    let mut extras: Vec<&String> = o
                        .keys()
                        .filter(|k| !props.is_some_and(|p| p.contains_key(*k)))
                        .collect();
                    if !extras.is_empty() {
                        extras.sort();
                        let verb = if extras.len() == 1 { "was" } else { "were" };
                        let names: Vec<String> = extras.iter().map(|k| crate::pyjson::py_repr_str(k)).collect();
                        out.push((
                            path.clone(),
                            format!(
                                "Additional properties are not allowed ({} {verb} unexpected)",
                                names.join(", ")
                            ),
                        ));
                    }
                }
            }
            "required" => {
                if let (Value::Object(o), Value::Array(req)) = (inst, val) {
                    for r in req.iter().filter_map(Value::as_str) {
                        if !o.contains_key(r) {
                            out.push((
                                path.clone(),
                                format!("{} is a required property", crate::pyjson::py_repr_str(r)),
                            ));
                        }
                    }
                }
            }
            "properties" => {
                if let (Value::Object(o), Value::Object(props)) = (inst, val) {
                    for (name, sub) in props {
                        if let Some(child) = o.get(name) {
                            path.push(PathElem::Key(name.clone()));
                            iter_errors(root, sub, child, path, out);
                            path.pop();
                        }
                    }
                }
            }
            "items" => {
                if let Value::Array(a) = inst {
                    for (i, item) in a.iter().enumerate() {
                        path.push(PathElem::Index(i));
                        iter_errors(root, val, item, path, out);
                        path.pop();
                    }
                }
            }
            "const" => {
                if !schema_equal(inst, val) {
                    out.push((path.clone(), format!("{} was expected", py_repr(val))));
                }
            }
            "enum" => {
                if let Value::Array(opts) = val
                    && !opts.iter().any(|o| schema_equal(inst, o))
                {
                    out.push((
                        path.clone(),
                        format!("{} is not one of {}", py_repr(inst), py_repr(val)),
                    ));
                }
            }
            "minLength" => {
                if let (Value::String(t), Some(min)) = (inst, val.as_u64())
                    && (t.chars().count() as u64) < min
                {
                    let msg = if min == 1 {
                        "should be non-empty"
                    } else {
                        "is too short"
                    };
                    out.push((path.clone(), format!("{} {msg}", py_repr(inst))));
                }
            }
            "minimum" => {
                if inst.is_number() && num_cmp(inst, val) == Some(std::cmp::Ordering::Less) {
                    out.push((
                        path.clone(),
                        format!("{} is less than the minimum of {}", py_repr(inst), py_repr(val)),
                    ));
                }
            }
            "maximum" if inst.is_number() && num_cmp(inst, val) == Some(std::cmp::Ordering::Greater) => {
                out.push((
                    path.clone(),
                    format!("{} is greater than the maximum of {}", py_repr(inst), py_repr(val)),
                ));
            }
            _ => {}
        }
    }
}

fn schema_errors(data: &Value) -> Vec<(Vec<PathElem>, String)> {
    let root = schema();
    let mut out = Vec::new();
    iter_errors(root, root, data, &mut Vec::new(), &mut out);
    out
}

pub fn validate_doc(data: &Value, source: Option<&str>) -> Vec<String> {
    let mut errs: Vec<String> = Vec::new();
    for (path, msg) in schema_errors(data) {
        if custom_checked(&path) {
            continue;
        }
        errs.push(msg);
    }
    errs.extend(recall_errors(data, source));
    errs.extend(mesh_key_errors(data, source));
    let Value::Object(d) = data else {
        if errs.is_empty() {
            return vec!["mesh root must be an object".into()];
        }
        return errs;
    };
    if !py_eq(d.get("version"), &json!(1)) {
        errs.push("version must be 1".into());
    }
    let Some(Value::Array(stores)) = d.get("stores") else {
        errs.push("stores must be a list".into());
        return errs;
    };
    for (i, row) in stores.iter().enumerate() {
        let Value::Object(r) = row else {
            errs.push(format!("stores[{i}] must be an object"));
            continue;
        };
        for bad in FORBIDDEN {
            if r.contains_key(bad) {
                errs.push(format!("stores[{i}] forbids field '{bad}'"));
            }
        }
        let sid = row_label(r, String::new()).trim().to_string();
        if sid.is_empty() {
            errs.push(format!("stores[{i}] missing id"));
            continue;
        }
        match normalise(&sid) {
            Ok(n) if n != sid => errs.push(format!("stores[{i}] id is not canonical: {sid}")),
            Ok(_) => {}
            Err(_) => errs.push(format!("stores[{i}] id is not host/org/repo: {sid}")),
        }
        errs.extend(strategy_errors(r, &i.to_string()));
    }
    errs.extend(duplicate_id_errors(data));
    errs
}

/// Comparison key for atlas ids: the normalisation duplicate detection uses.
pub fn id_key(sid: &str) -> String {
    normalise(sid).unwrap_or_else(|_| sid.to_string()).to_lowercase()
}

/// Store ids must be unique after normalisation, ignoring case.
pub fn duplicate_id_errors(data: &Value) -> Vec<String> {
    let mut errs = Vec::new();
    let Some(Value::Array(stores)) = data.get("stores") else {
        return errs;
    };
    let mut seen: Vec<(String, usize, String)> = Vec::new();
    for (i, row) in stores.iter().enumerate() {
        let Some(id) = row.as_object().and_then(|r| r.get("id")).and_then(Value::as_str) else {
            continue;
        };
        if id.trim().is_empty() {
            continue;
        }
        let sid = id.trim();
        let key = id_key(sid);
        let path = py_str_opt(row.get("path"));
        if let Some((_, first, first_path)) = seen.iter().find(|(k, _, _)| *k == key) {
            let shown = normalise(sid).unwrap_or_else(|_| sid.to_string());
            errs.push(format!(
                "duplicate store id {shown}: stores[{first}] (path {first_path}) and stores[{i}] (path {path})"
            ));
        } else {
            seen.push((key, i, path));
        }
    }
    errs
}

/// Missing strategy is dedicated. Do not infer from id+ref.
pub fn effective_strategy(row: Option<&Value>) -> String {
    match row.and_then(|r| r.get("strategy")) {
        None | Some(Value::Null) => DEFAULT_STRATEGY.into(),
        Some(Value::String(s)) if s.is_empty() => DEFAULT_STRATEGY.into(),
        Some(v) => py_str(v),
    }
}

/// `strategy_errors(row, index)`; pass `""` for no index.
pub fn strategy_errors(row: &Map<String, Value>, index: &str) -> Vec<String> {
    let prefix = if index.is_empty() {
        String::new()
    } else {
        format!("stores[{index}] ")
    };
    let raw = match row.get("strategy") {
        None | Some(Value::Null) => return Vec::new(),
        Some(Value::String(s)) if s.is_empty() => return Vec::new(),
        Some(v) => v,
    };
    let Some(raw) = raw.as_str().filter(|s| STRATEGIES.contains(s)) else {
        return vec![format!("{prefix}strategy must be shared or dedicated")];
    };
    let r = match row.get("ref") {
        Some(v) if truthy(v) => py_str(v),
        _ => String::new(),
    };
    let r = r.trim();
    if raw == "shared" && r != SHARED_REF {
        if r.is_empty() {
            return vec![format!("{prefix}strategy shared requires ref {SHARED_REF}")];
        }
        return vec![format!("{prefix}strategy shared requires ref {SHARED_REF}, have {r}")];
    }
    Vec::new()
}

/// Add or replace a store row (keeping its `recall` and `mesh_member` keys) under the mesh lock.
pub fn upsert(project: &Path, row: &Map<String, Value>) -> Result<MeshWrite, MeshFileError> {
    let mut warnings = Vec::new();
    let fp = with_mesh_lock(project, Some(&mut warnings), |lock| upsert_locked(lock, project, row))?;
    Ok(MeshWrite { path: fp, warnings })
}

fn rows_of(doc: &Value) -> Vec<Value> {
    doc.get("stores").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn upsert_locked(lock: &mut OwnedLock, project: &Path, row: &Map<String, Value>) -> Result<PathBuf, MeshFileError> {
    let mut doc = load(project)?;
    let sid = row.get("id").cloned().unwrap_or(Value::Null);
    let all = rows_of(&doc);
    let previous = all.iter().find(|s| py_eq(s.get("id"), &sid)).cloned();
    let mut stores: Vec<Value> = all.into_iter().filter(|s| !py_eq(s.get("id"), &sid)).collect();
    let mut clean: Map<String, Value> = row
        .iter()
        .filter(|(_, v)| truthy(v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for kept in ["recall", MESH_MEMBER_KEY] {
        if let Some(Value::Object(p)) = &previous
            && truthy(previous.as_ref().unwrap_or(&Value::Null))
            && let Some(v) = p.get(kept)
            && !clean.contains_key(kept)
        {
            clean.insert(kept.into(), v.clone());
        }
    }
    stores.push(Value::Object(clean));
    doc["stores"] = Value::Array(stores);
    let errs = validate_doc(&doc, None);
    if !errs.is_empty() {
        return Err(MeshFileError::new(errs.join("; ")));
    }
    let fp = mesh_path(project);
    write_locked(lock, &fp, &doc, Indent::Spaces(2), true)?;
    Ok(fp)
}

/// JSON indentation: a tab or a number of spaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indent {
    Tab,
    Spaces(usize),
}

/// Indentation of an existing JSON file: a tab, or the width of the first indented line (default 2).
pub fn detect_indent(text: &str) -> Indent {
    for line in crate::util::splitlines(text).into_iter().skip(1) {
        let stripped = line.trim_start_matches([' ', '\t']);
        if stripped.is_empty() || stripped.len() == line.len() {
            continue;
        }
        let lead = &line[..line.len() - stripped.len()];
        if lead.starts_with('\t') {
            return Indent::Tab;
        }
        return Indent::Spaces(lead.chars().count());
    }
    Indent::Spaces(2)
}

/// `json.dumps(doc, indent=indent, ensure_ascii=False)`.
pub fn dumps_indent(doc: &Value, indent: Indent) -> String {
    match indent {
        Indent::Spaces(n) => crate::pyjson::dumps_with(doc, &crate::pyjson::Opts::indent(n).unicode()),
        Indent::Tab => {
            let text = crate::pyjson::dumps_with(doc, &crate::pyjson::Opts::indent(1).unicode());
            let mut out = String::with_capacity(text.len());
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    out.push('\n');
                    let n = line.len() - line.trim_start_matches(' ').len();
                    out.push_str(&"\t".repeat(n));
                    out.push_str(&line[n..]);
                } else {
                    out.push_str(line);
                }
            }
            out
        }
    }
}

/// The process umask without changing it.
fn current_umask() -> u32 {
    if let Ok(text) = std::fs::read_to_string("/proc/self/status") {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("Umask:")
                && let Some(v) = rest.split_whitespace().next()
                && let Ok(m) = u32::from_str_radix(v, 8)
            {
                return m;
            }
        }
    }
    0o022
}

/// `tempfile.mkstemp(prefix=..., suffix=..., dir=...)` (mode 0600).
pub fn mkstemp(dir: &Path, prefix: &str, suffix: &str) -> std::io::Result<(std::fs::File, PathBuf)> {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    for _ in 0..10_000 {
        let rnd = super::owned_lock::uuid4_hex();
        let name: String = rnd.as_bytes()[..16]
            .chunks(2)
            .map(|c| {
                let v = u8::from_str_radix(std::str::from_utf8(c).unwrap_or("00"), 16).unwrap_or(0);
                CHARS[v as usize % CHARS.len()] as char
            })
            .collect();
        let path = dir.join(format!("{prefix}{name}{suffix}"));
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        match o.open(&path) {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "No usable temporary file name found",
    ))
}

/// Temp file in the same directory, flush + fsync, then rename; no temp file survives.
pub fn write_json_atomic(fp: &Path, doc: &Value, indent: Indent, trailing_newline: bool) -> std::io::Result<()> {
    use std::io::Write;
    let mut text = dumps_indent(doc, indent);
    if trailing_newline {
        text.push('\n');
    }
    let name = fp
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parent = match fp.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let (mut fh, tmp) = mkstemp(&parent, &format!(".{name}."), ".tmp")?;
    let result = (|| {
        fh.write_all(text.as_bytes())?;
        fh.flush()?;
        fh.sync_all()?;
        drop(fh);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = match std::fs::metadata(fp) {
                Ok(m) => m.permissions().mode() & 0o7777,
                Err(_) => 0o666 & !current_umask(),
            };
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode));
        }
        std::fs::rename(&tmp, fp)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Ok(d) = std::fs::File::open(&parent) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Set (or clear, with `value=None`) `recall.engine` on a store row or the project default.
pub fn set_recall_engine(
    project: &Path,
    target: Option<&str>,
    value: Option<&str>,
) -> Result<RecallWrite, MeshFileError> {
    let fp = mesh_path(project);
    if !fp.is_file() {
        return Err(MeshFileError::new(format!("{} not found", fp.display())));
    }
    if let Some(v) = value
        && !RECALL_ENGINES.contains(&v)
    {
        return Err(MeshFileError::new(format!(
            "engine {} is not allowed; allowed values: {}",
            crate::pyjson::py_repr_str(v),
            RECALL_ENGINES.join(", ")
        )));
    }
    let mut warnings = Vec::new();
    let mut result = with_mesh_lock(project, Some(&mut warnings), |lock| {
        set_recall_engine_locked(lock, &fp, target, value)
    })?;
    result.warnings = warnings;
    Ok(result)
}

fn set_recall_engine_locked(
    lock: &mut OwnedLock,
    fp: &Path,
    target: Option<&str>,
    value: Option<&str>,
) -> Result<RecallWrite, MeshFileError> {
    if !fp.is_file() {
        return Err(MeshFileError::new(format!("{} not found", fp.display())));
    }
    let raw = read_text(fp)?;
    let mut doc = super::jsonutil::loads(&raw)
        .map_err(|e| MeshFileError::new(format!("invalid JSON in {}: {}; not modified", fp.display(), e.0)))?;
    if !doc.is_object() || !doc.get("stores").is_some_and(Value::is_array) {
        let mut errs = validate_doc(&doc, Some(&fp.to_string_lossy()));
        if errs.is_empty() {
            errs.push(format!("{}: mesh root must be an object with stores", fp.display()));
        }
        return Err(MeshFileError::new(errs.join("; ") + "; not modified"));
    }
    let label = match target {
        None => DEFAULT_TARGET.to_string(),
        Some(t) if t == DEFAULT_TARGET => DEFAULT_TARGET.to_string(),
        Some(t) => t.to_string(),
    };
    let obj: &mut Map<String, Value> = if label == DEFAULT_TARGET {
        doc.as_object_mut().expect("checked object")
    } else {
        let stores = doc
            .get_mut("stores")
            .and_then(Value::as_array_mut)
            .expect("checked list");
        match stores
            .iter_mut()
            .filter_map(Value::as_object_mut)
            .find(|s| s.get("id").and_then(Value::as_str) == Some(label.as_str()))
        {
            Some(o) => o,
            None => {
                return Err(MeshFileError::new(format!(
                    "{}: no store row with id {label}",
                    fp.display()
                )));
            }
        }
    };
    let block = obj.get("recall").cloned();
    let previous = match &block {
        Some(Value::Object(b)) => Some(b.get("engine").cloned().unwrap_or(Value::Null)),
        _ => None,
    }
    .filter(|v| !v.is_null());
    let mut new_block: Map<String, Value> = match &block {
        Some(Value::Object(b)) => b.clone(),
        _ => Map::new(),
    };
    match value {
        None => {
            new_block.shift_remove("engine");
        }
        Some(v) => {
            new_block.insert("engine".into(), Value::String(v.into()));
        }
    }
    let new_block = if new_block.is_empty() {
        None
    } else {
        Some(Value::Object(new_block))
    };
    let current = block.filter(|b| !b.is_null());
    let same = match (&new_block, &current) {
        (None, None) => true,
        (Some(a), Some(b)) => py_value_eq(a, b),
        _ => false,
    };
    if same {
        return Ok(RecallWrite {
            path: fp.to_path_buf(),
            target: label,
            previous,
            value: value.map(String::from),
            changed: false,
            warnings: Vec::new(),
        });
    }
    match new_block {
        None => {
            obj.shift_remove("recall");
        }
        Some(b) => {
            obj.insert("recall".into(), b);
        }
    }
    let errs = validate_doc(&doc, Some(&fp.to_string_lossy()));
    if !errs.is_empty() {
        return Err(MeshFileError::new(errs.join("; ") + "; not modified"));
    }
    write_locked(lock, fp, &doc, detect_indent(&raw), raw.ends_with('\n'))?;
    Ok(RecallWrite {
        path: fp.to_path_buf(),
        target: label,
        previous,
        value: value.map(String::from),
        changed: true,
        warnings: Vec::new(),
    })
}

pub fn find_store(project: &Path, atlas_id: &str) -> Result<Option<Value>, MeshFileError> {
    let doc = load(project)?;
    Ok(rows_of(&doc)
        .into_iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(atlas_id)))
}

pub fn known_ids(project: &Path) -> Result<BTreeSet<String>, MeshFileError> {
    let doc = load(project)?;
    Ok(rows_of(&doc)
        .iter()
        .filter_map(|s| s.get("id").filter(|v| truthy(v)).map(py_str))
        .collect())
}

/// Drop a store row under the mesh lock (re-read, validate, atomic write).
pub fn remove_store(project: &Path, atlas_id: &str) -> Result<MeshWrite, MeshFileError> {
    let mut warnings = Vec::new();
    let fp = with_mesh_lock(project, Some(&mut warnings), |lock| {
        let mut doc = load(project)?;
        let kept: Vec<Value> = rows_of(&doc)
            .into_iter()
            .filter(|s| s.get("id").and_then(Value::as_str) != Some(atlas_id))
            .collect();
        doc["stores"] = Value::Array(kept);
        let errs = validate_doc(&doc, None);
        if !errs.is_empty() {
            return Err(MeshFileError::new(errs.join("; ")));
        }
        let fp = mesh_path(project);
        write_locked(lock, &fp, &doc, Indent::Spaces(2), true)?;
        Ok(fp)
    })?;
    Ok(MeshWrite { path: fp, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(t: &str) -> Value {
        serde_json::from_str(t).unwrap()
    }

    #[test]
    fn schema_messages_match_jsonschema() {
        let errs = validate_doc(
            &v(r#"{"version": 2, "stores": [{"id": "ab", "x": 1, "strategy": "s"}], "zz": 1}"#),
            None,
        );
        assert_eq!(
            errs,
            vec![
                "Additional properties are not allowed ('zz' was unexpected)",
                "1 was expected",
                "Additional properties are not allowed ('x' was unexpected)",
                "'ab' is too short",
                "'s' is not one of ['shared', 'dedicated']",
                "version must be 1",
                "stores[0] id is not host/org/repo: ab",
                "stores[0] strategy must be shared or dedicated",
            ]
        );
        let errs = validate_doc(&v(r#"[1]"#), None);
        assert_eq!(errs, vec!["[1] is not of type 'object'"]);
        let errs = validate_doc(&v(r#"{"stores": {}}"#), None);
        assert_eq!(
            errs,
            vec![
                "'version' is a required property",
                "{} is not of type 'array'",
                "version must be 1",
                "stores must be a list"
            ]
        );
    }

    #[test]
    fn schema_messages_more_cases() {
        let cases: [(&str, &[&str]); 4] = [
            (
                r#"{"version": true, "stores": {}}"#,
                &[
                    "True is not of type 'integer'",
                    "1 was expected",
                    "{} is not of type 'array'",
                    "stores must be a list",
                ],
            ),
            (
                r#"{"stores":[{"id":5,"strategy":null,"mesh_member":3,"recall":1}]}"#,
                &[
                    "'version' is a required property",
                    "5 is not of type 'string'",
                    "None is not of type 'string'",
                    "None is not one of ['shared', 'dedicated']",
                    "atlas-mesh.json: store 5: recall must be an object like {\"engine\": \"bm25\"}; allowed engine values: grep, bm25, nanograph",
                    "atlas-mesh.json: store 5: mesh_member must be true or false, got 3",
                    "version must be 1",
                    "stores[0] id is not host/org/repo: 5",
                ],
            ),
            ("[]", &["[] is not of type 'object'"]),
            (
                r#"{"version":1,"stores":[1,"a"]}"#,
                &[
                    "1 is not of type 'object'",
                    "'a' is not of type 'object'",
                    "stores[0] must be an object",
                    "stores[1] must be an object",
                ],
            ),
        ];
        for (doc, want) in cases {
            assert_eq!(validate_doc(&v(doc), None), want, "{doc}");
        }
    }

    #[test]
    fn recall_and_graph_errors_replace_schema_text() {
        let errs = validate_doc(
            &v(r#"{"version": 1, "stores": [], "recall": {"engine": "x", "rrf_k": true}, "graph": 3}"#),
            Some("m.json"),
        );
        assert_eq!(
            errs,
            vec![
                "m.json: project default: recall.engine 'x' is not allowed; allowed values: grep, bm25, nanograph",
                "m.json: project default: recall.rrf_k True is not allowed; expected an integer from 1 to 1000",
                "m.json: project default: graph must be an object like {\"scope\": \"store\", \"driver\": \"native\"}",
            ]
        );
    }

    #[test]
    fn version_true_and_float() {
        let errs = validate_doc(&v(r#"{"version": 1.0, "stores": []}"#), None);
        assert!(errs.is_empty(), "{errs:?}");
        let errs = validate_doc(&v(r#"{"version": true, "stores": []}"#), None);
        assert_eq!(errs, vec!["True is not of type 'integer'", "1 was expected"]);
    }

    #[test]
    fn indent_detection_and_tab_dump() {
        assert_eq!(detect_indent("{\n\t\"a\": 1\n}"), Indent::Tab);
        assert_eq!(detect_indent("{\n    \"a\": 1\n}"), Indent::Spaces(4));
        assert_eq!(detect_indent("{}"), Indent::Spaces(2));
        assert_eq!(
            dumps_indent(&v(r#"{"a": [1]}"#), Indent::Tab),
            "{\n\t\"a\": [\n\t\t1\n\t]\n}"
        );
    }
}

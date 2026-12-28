//! Port of `scripts/atlas_cli/commands/index.py`: manage the preferred recall
//! engine (`recall.engine` in `atlas-mesh.json`) and build its indexes.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::core::engine_preference::{self as ep, EnginePreference};
use crate::core::gitops::relpath;
use crate::core::identity::normalise;
use crate::core::ignore_guard::{ensure_index_ignored, ensure_indexes_ignored, indexes_ignore_status};
use crate::core::index_location::{self, ErrorKind, MeshMatch, warning_text};
use crate::core::meshfile::{self, MESH_NAME, MeshErrorKind};
use crate::core::paths;
use crate::core::pyval::{self, str_, truthy, truthy_opt};
use crate::core::recall_config::{recall_enabled, resolve_profile};
use crate::core::recall_index;
use crate::out;
use crate::pyjson;

type Obj = Map<String, Value>;

pub const DEPRECATED_CODE: &str = "deprecated_command";
pub const UNAVAILABLE_CODE: &str = "engine_unavailable_here";
pub const MOUNT_HINT: &str = "register the store with `atlas mount <source>` (from the project root) first";
pub const STORE_REQUIRED: &str = "store_required";
pub const NOT_A_STORE: &str = "not_a_store";

fn deprecation() -> Value {
    json!({
        "code": DEPRECATED_CODE,
        "level": "warning",
        "message": "`atlas recall index build` is deprecated; use `atlas index build` (removal after 0.14.x)",
    })
}

/// Bad target or arguments; exit 2 and nothing written.
#[derive(Debug, Clone)]
struct UsageError {
    msg: String,
    code: Option<String>,
    hint: Option<String>,
    extra: Vec<(String, Value)>,
}

impl UsageError {
    fn new(msg: impl Into<String>) -> Self {
        UsageError {
            msg: msg.into(),
            code: None,
            hint: None,
            extra: Vec::new(),
        }
    }
    fn code(mut self, code: &str) -> Self {
        self.code = Some(code.into());
        self
    }
    fn hint(mut self, hint: &str) -> Self {
        self.hint = Some(hint.into());
        self
    }
    fn extra(mut self, k: &str, v: Value) -> Self {
        self.extra.push((k.into(), v));
        self
    }
}

struct Located {
    root: PathBuf,
    project: Option<PathBuf>,
    matched: Option<MeshMatch>,
    doc: Option<Value>,
    error: Option<String>,
    code: Option<String>,
}

impl Located {
    fn new(root: PathBuf, project: Option<PathBuf>, matched: Option<MeshMatch>) -> Self {
        Located {
            root,
            project,
            matched,
            doc: None,
            error: None,
            code: None,
        }
    }
    fn mesh_file(&self) -> Option<PathBuf> {
        self.project.as_deref().map(meshfile::mesh_path)
    }
}

#[derive(Clone)]
struct StoreRef {
    store_id: String,
    path: PathBuf,
    row: Option<Value>,
    rel: Option<String>,
    selected: Option<String>,
}

impl StoreRef {
    fn mounted(&self) -> bool {
        self.path.is_dir()
    }
}

fn get<'a>(o: &'a Obj, k: &str) -> &'a Value {
    o.get(k).unwrap_or(&Value::Null)
}

fn opt_str(v: &Option<String>) -> Value {
    v.as_ref().map_or(Value::Null, |s| json!(s))
}

// --- output -------------------------------------------------------------------

fn dumps(v: &Value) -> String {
    pyjson::dumps_with(v, &pyjson::Opts::indent(2))
}

fn emit(as_json: bool, payload: &Obj, lines: &[String]) {
    if as_json {
        out::println(&dumps(&Value::Object(payload.clone())));
        return;
    }
    if let Some(Value::Array(ws)) = payload.get("warnings") {
        for item in ws {
            out::eprintln(&format!("warning: {}", warning_text(item)));
        }
    }
    for line in lines {
        out::println(line);
    }
}

fn fail(as_json: bool, error: &str, extra: Vec<(String, Value)>) -> i32 {
    let mut payload = Obj::new();
    payload.insert("ok".into(), json!(false));
    payload.insert("error".into(), json!(error));
    for (k, v) in extra {
        payload.insert(k, v);
    }
    if as_json {
        out::println(&dumps(&Value::Object(payload)));
    } else {
        out::eprintln(&format!("atlas index — error: {error}"));
        if let Some(Value::String(hint)) = payload.get("hint")
            && !hint.is_empty()
            && !error.contains(hint.as_str())
        {
            out::eprintln(&format!("hint: {hint}"));
        }
    }
    2
}

fn locate_fail(as_json: bool, loc: &Located) -> i32 {
    let mut extra = Vec::new();
    if let Some(c) = &loc.code {
        extra.push(("code".into(), json!(c)));
    }
    extra.push(("root".into(), json!(paths::s(&loc.root))));
    fail(as_json, loc.error.as_deref().unwrap_or_default(), extra)
}

fn usage_fail(as_json: bool, e: &UsageError, root: &Path) -> i32 {
    let mut extra = Vec::new();
    if let Some(c) = &e.code {
        extra.push(("code".into(), json!(c)));
    }
    extra.push(("root".into(), json!(paths::s(root))));
    if let Some(h) = &e.hint {
        extra.push(("hint".into(), json!(h)));
    }
    extra.extend(e.extra.iter().cloned());
    fail(as_json, &e.msg, extra)
}

// --- locating the project and stores ------------------------------------------------

fn nearest_mesh(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|d| meshfile::mesh_path(d).is_file())
        .map(Path::to_path_buf)
}

/// The mounted store at or above `--root` (a mesh row) and the project that owns the mesh file.
fn locate(root: Option<&str>) -> Located {
    let r = paths::store_root(root);
    if root.is_some_and(|x| !x.is_empty())
        && let Err(e) = index_location::require_directory(&r)
        && e.kind == ErrorKind::RootNotFound
    {
        let mut loc = Located::new(r, None, None);
        loc.error = Some(e.msg);
        loc.code = Some("root_not_found".into());
        return loc;
    }
    index_location::clear_cache();
    let found = index_location::mesh_match(&r).and_then(|m| match m {
        None if !index_location::is_store(&r) => index_location::mounted_store_at_or_above(&r),
        other => Ok(other),
    });
    match found {
        Err(e) => {
            let project = nearest_mesh(&r);
            let mut loc = Located::new(r, project, None);
            loc.error = Some(e.msg);
            loc
        }
        Ok(Some(m)) => {
            let dir = m.directory.clone();
            Located::new(r, Some(dir), Some(m))
        }
        Ok(None) => {
            let project = nearest_mesh(&r);
            Located::new(r, project, None)
        }
    }
}

fn load_doc(loc: &mut Located) -> Result<Value, UsageError> {
    if loc.doc.is_none() {
        let project = loc.project.clone().unwrap_or_default();
        let mesh_file = loc.mesh_file().map(|p| paths::s(&p)).unwrap_or_default();
        match meshfile::load_for_location(&project) {
            Ok(d) => loc.doc = Some(d),
            Err(e) if e.kind == MeshErrorKind::Os => {
                return Err(UsageError::new(format!("{mesh_file}: cannot read ({})", e.msg)));
            }
            Err(e) => return Err(UsageError::new(format!("{mesh_file}: {}", e.msg))),
        }
    }
    Ok(loc.doc.clone().unwrap_or(Value::Null))
}

fn not_a_store_error(loc: &Located) -> UsageError {
    UsageError::new(format!(
        "{} is not an Atlas store and no {MESH_NAME} is at or above it; {MOUNT_HINT}",
        paths::s(&loc.root)
    ))
    .code(NOT_A_STORE)
    .hint(MOUNT_HINT)
}

fn no_mesh_error(loc: &Located) -> UsageError {
    UsageError::new(format!(
        "no {MESH_NAME} at or above {}; {MOUNT_HINT}. \
         For one-off use, set ATLAS_RECALL_ENGINE or pass --engine to `atlas recall run`",
        paths::s(&loc.root)
    ))
}

fn rows(doc: &Value) -> Vec<Obj> {
    doc.get("stores")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_object)
                .filter(|r| r.get("id").is_some_and(Value::is_string))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn row_id(row: &Obj) -> String {
    str_(get(row, "id"))
}

fn known_ids(doc: &Value) -> Vec<String> {
    rows(doc).iter().map(row_id).collect()
}

fn known(doc: &Value) -> String {
    let ids = known_ids(doc);
    if ids.is_empty() {
        "(none)".into()
    } else {
        ids.join(", ")
    }
}

fn make_ref(project: &Path, row: &Obj) -> StoreRef {
    let rel = match row.get("path") {
        Some(Value::String(s)) if !pyval::strip(s).is_empty() => Some(s.clone()),
        _ => None,
    };
    let path = match &rel {
        Some(r) => paths::resolve(&project.join(r)),
        None => project.join(".atlas-missing-path").join(row_id(row)),
    };
    StoreRef {
        store_id: row_id(row),
        path,
        row: Some(Value::Object(row.clone())),
        rel,
        selected: None,
    }
}

fn row_for(loc: &mut Located, raw_id: &str) -> Result<StoreRef, UsageError> {
    let Some(project) = loc.project.clone() else {
        return Err(no_mesh_error(loc));
    };
    let doc = load_doc(loc)?;
    let wanted = normalise(raw_id).unwrap_or_else(|_| pyval::strip(raw_id).to_string());
    let all = rows(&doc);
    if let Some(row) = all.iter().find(|r| row_id(r) == wanted) {
        return Ok(make_ref(&project, row));
    }
    // normalise() keeps org/repo case; accept a different spelling when exactly one row matches case-insensitively.
    let folded: Vec<&Obj> = all
        .iter()
        .filter(|r| row_id(r).to_lowercase() == wanted.to_lowercase())
        .collect();
    if folded.len() == 1 {
        return Ok(make_ref(&project, folded[0]));
    }
    let mesh_file = loc.mesh_file().map(|p| paths::s(&p)).unwrap_or_default();
    Err(UsageError::new(format!(
        "unknown store id {} in {mesh_file}; known ids: {}",
        pyjson::py_repr_str(raw_id),
        known(&doc)
    ))
    .code("unknown_store")
    .extra("known_ids", json!(known_ids(&doc))))
}

/// The store at `--root`. Never derives an id for a directory that is not a store.
fn root_store(loc: &mut Located, need_row: bool, verb: &str) -> Result<StoreRef, UsageError> {
    if let Some(m) = &loc.matched {
        let project = loc.project.clone().unwrap_or_default();
        let row = m.row.as_object().cloned().unwrap_or_default();
        return Ok(make_ref(&project, &row));
    }
    let root_s = paths::s(&loc.root);
    if need_row {
        if loc.project.is_none() {
            return Err(UsageError::new(format!(
                "store at {root_s} has no row in any {MESH_NAME}; {MOUNT_HINT}"
            )));
        }
        let doc = load_doc(loc)?;
        let mesh_file = loc.mesh_file().map(|p| paths::s(&p)).unwrap_or_default();
        return Err(UsageError::new(format!(
            "{root_s} is not a store listed in {mesh_file}; pass --store <atlas-id> (known ids: {}) or --default",
            known(&doc)
        ))
        .code(STORE_REQUIRED)
        .extra("known_ids", json!(known_ids(&doc))));
    }
    if index_location::is_store(&loc.root) {
        return match index_location::resolve(&loc.root) {
            Ok(l) => Ok(StoreRef {
                store_id: l.atlas_id,
                path: loc.root.clone(),
                row: None,
                rel: None,
                selected: None,
            }),
            Err(e) => Err(UsageError::new(e.msg)),
        };
    }
    let Some(project) = loc.project.clone() else {
        return Err(not_a_store_error(loc));
    };
    let doc = load_doc(loc)?;
    let all = rows(&doc);
    if all.len() == 1 {
        let mut r = make_ref(&project, &all[0]);
        r.selected = Some("only_mesh_row".into());
        return Ok(r);
    }
    let what = if loc.root == project {
        "a project root, not a store".to_string()
    } else {
        format!("not a store (project root: {})", paths::s(&project))
    };
    let (other, hint) = if verb == "build" {
        (
            "--all for every store",
            "run `atlas index build --store <atlas-id>` for one store or `atlas index build --all` for every mounted store",
        )
    } else {
        (
            "run `atlas index status` for every store",
            "run `atlas index show --store <atlas-id>` for one store or `atlas index status` for every store",
        )
    };
    let mesh_file = loc.mesh_file();
    Err(UsageError::new(format!(
        "{root_s} is {what}; pass --store <atlas-id> (known: {}) or {other}",
        known(&doc)
    ))
    .code(STORE_REQUIRED)
    .hint(hint)
    .extra("known_ids", json!(known_ids(&doc)))
    .extra("project", json!(paths::s(&project)))
    .extra("mesh_file", rel_of(loc, mesh_file.as_deref())))
}

fn rel_of(loc: &Located, path: Option<&Path>) -> Value {
    let (Some(path), Some(project)) = (path, loc.project.as_deref()) else {
        return Value::Null;
    };
    match paths::relative_to(path, project) {
        Some(r) => json!(r),
        None => json!(relpath(path, project)),
    }
}

fn effective_schema(store: &Path) -> (Option<Obj>, Option<String>) {
    super::recall::effective(store)
}

fn preset(schema: &Obj) -> String {
    match resolve_profile(schema, None, None) {
        Ok(r) => str_(get(&r, "preset")),
        Err(_) => {
            let recall = schema.get("recall").filter(|r| truthy(r));
            str_(recall.and_then(|r| r.get("preset")).unwrap_or(&Value::Null))
        }
    }
}

// --- availability warnings ------------------------------------------------------

pub fn unavailable_warning(value: &str) -> Option<Value> {
    ep::index_type(value)?;
    let eff = ep::effective_engine(value);
    let (engine, reason) = eff.unavailable.first()?;
    let what = if reason.starts_with("unavailable") {
        format!("{engine} {reason}")
    } else {
        format!("{engine} unavailable ({reason})")
    };
    Some(json!({
        "code": UNAVAILABLE_CODE,
        "level": "warning",
        "message": format!("{what}; recall here will fall back to {}", eff.engine),
    }))
}

// --- build (shared with the deprecated `atlas recall index build`) ------------------------

fn merge(into: &mut Obj, from: &Obj) {
    for (k, v) in from {
        into.insert(k.clone(), v.clone());
    }
}

/// Build or refresh the index the store's effective engine reads. Never fails.
fn build_store(r: &StoreRef, force: bool) -> Obj {
    let mut res = Obj::new();
    res.insert("store_id".into(), json!(r.store_id));
    res.insert("root".into(), json!(paths::s(&r.path)));
    res.insert("mounted".into(), json!(r.mounted()));
    if let Some(rel) = &r.rel {
        res.insert("path".into(), json!(rel));
    }
    if !r.mounted() {
        res.insert("status".into(), json!("skipped"));
        res.insert("message".into(), json!("skipped: store not mounted"));
        return res;
    }
    let (schema, err) = effective_schema(&r.path);
    let Some(schema) = schema else {
        res.insert("status".into(), json!("failed"));
        let err = err
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "store contract unreadable".into());
        res.insert("error".into(), json!(err));
        res.insert("config_error".into(), json!(true));
        return res;
    };
    let mut info: Vec<Value> = Vec::new();
    let pref = match ep::resolve_engine(&r.path, None, Some(&schema)) {
        Ok(p) => p,
        Err(e) => {
            res.insert("status".into(), json!("failed"));
            res.insert("error".into(), json!(e.0));
            res.insert("config_error".into(), json!(true));
            return res;
        }
    };
    res.insert("engine_requested".into(), json!(pref.requested));
    res.insert("engine_source".into(), json!(pref.source));
    if recall_enabled(Some(&schema)) {
        let preset = preset(&schema);
        res.insert("profile".into(), json!(preset));
        res.insert("engine_effective".into(), json!(format!("profile:{preset}")));
        res.insert("driver".into(), json!("sqlite-fts5"));
        res.insert("driver_type".into(), json!("fts5"));
        if pref.is_preference() && pref.requested != "bm25" {
            info.push(ep::ignored_notice(&preset, &pref));
        }
        match recall_index::publish_generation(&r.path, Some(&schema), false, None, force) {
            Err(e) => {
                res.insert("status".into(), json!("failed"));
                res.insert("error".into(), json!(e.to_string()));
            }
            Ok(out) => {
                let out = out.as_object().cloned().unwrap_or_default();
                merge(&mut res, &out);
                if truthy_opt(out.get("published")) {
                    let rebuilt = !truthy_opt(out.get("reused"));
                    res.insert("rebuilt".into(), json!(rebuilt));
                    res.insert("status".into(), json!(if rebuilt { "built" } else { "fresh" }));
                } else {
                    res.insert("status".into(), json!("failed"));
                    res.insert(
                        "error".into(),
                        json!(format!("profile index not published: {}", str_(get(&out, "reason")))),
                    );
                }
            }
        }
    } else {
        let eff = ep::effective_engine(&pref.requested);
        res.insert("engine_effective".into(), json!(eff.engine));
        res.insert("driver".into(), json!(eff.driver));
        if let Some(n) = eff.note() {
            res.insert("driver_note".into(), json!(n));
        }
        match ep::index_type(&eff.engine) {
            None => {
                let why = if eff.engine != pref.requested {
                    "grep fallback"
                } else {
                    "grep"
                };
                res.insert("status".into(), json!("no_index_needed"));
                res.insert("published".into(), json!(false));
                res.insert("reason".into(), json!("no_index_needed"));
                res.insert("message".into(), json!(format!("no index needed ({why})")));
            }
            Some(driver_type) => match ep::refresh_index(&r.path, Some(&schema), &eff.engine, force) {
                Err(e) => {
                    res.insert("status".into(), json!("failed"));
                    res.insert("driver_type".into(), json!(driver_type));
                    res.insert("error".into(), json!(e));
                    if let Ok(Value::Object(d)) = index_location::describe(&r.path, driver_type) {
                        merge(&mut res, &d);
                    }
                }
                Ok(out) => {
                    let notes: Vec<String> = [res.get("driver_note"), out.get("driver_note")]
                        .into_iter()
                        .flatten()
                        .filter(|n| truthy(n))
                        .map(str_)
                        .collect();
                    merge(&mut res, &out);
                    if !notes.is_empty() {
                        res.insert("driver_note".into(), json!(notes.join("; ")));
                    }
                    let out_type = str_(get(&out, "driver_type"));
                    if let Ok(d) = index_location::describe(&r.path, &out_type) {
                        res.insert("index_location".into(), d["index_location"].clone());
                    }
                    res.insert("published".into(), json!(true));
                    let rebuilt = truthy_opt(out.get("rebuilt"));
                    res.insert("status".into(), json!(if rebuilt { "built" } else { "fresh" }));
                    let prefix = if pref.is_preference() {
                        "preferred_index"
                    } else {
                        "index"
                    };
                    let verb = if rebuilt { "rebuilt" } else { "already fresh" };
                    let path = if truthy_opt(out.get("index_dir")) {
                        out["index_dir"].clone()
                    } else {
                        get(&out, "driver_type").clone()
                    };
                    info.push(json!({
                        "id": if rebuilt { format!("{prefix}_refreshed") } else { format!("{prefix}_fresh") },
                        "level": "info",
                        "path": path,
                        "msg": format!(
                            "{} index for engine {} ({}) {verb}: generation {}",
                            str_(get(&out, "driver")),
                            pref.requested,
                            pref.source,
                            str_(get(&out, "generation"))
                        ),
                        "driver": get(&out, "driver"),
                        "driver_type": get(&out, "driver_type"),
                        "generation": get(&out, "generation"),
                        "engine_requested": pref.requested,
                        "engine_source": pref.source,
                    }));
                }
            },
        }
    }
    let mut warnings: Vec<Value> = res
        .get("warnings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for item in [ensure_indexes_ignored(&r.path), ensure_index_ignored(&r.path)]
        .into_iter()
        .flatten()
    {
        if item.get("level") == Some(&json!("warning")) {
            warnings.push(item);
        } else {
            info.push(item);
        }
    }
    if !info.is_empty() {
        res.insert("info".into(), Value::Array(info));
    }
    if !warnings.is_empty() {
        res.insert("warnings".into(), Value::Array(dedupe_items(warnings)));
    }
    res
}

/// Drop repeats of the same warning (a driver build and the command may both guard).
fn dedupe_items(items: Vec<Value>) -> Vec<Value> {
    let or = |a: Option<&Value>, b: Option<&Value>| -> Value {
        match a {
            Some(v) if truthy(v) => v.clone(),
            _ => b.cloned().unwrap_or(Value::Null),
        }
    };
    let mut seen: Vec<Value> = Vec::new();
    let mut out = Vec::new();
    for item in items {
        let key = json!([
            or(item.get("code"), item.get("id")),
            item.get("path").cloned().unwrap_or(Value::Null),
            or(item.get("message"), item.get("msg")),
        ]);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(item);
    }
    out
}

fn build_line(res: &Obj) -> String {
    let sid = str_(get(res, "store_id"));
    let status = get(res, "status").as_str().unwrap_or_default();
    match status {
        "skipped" => format!("{sid}: {}", str_(get(res, "message"))),
        "failed" => format!("{sid}: FAILED: {}", str_(get(res, "error"))),
        "no_index_needed" => format!(
            "{sid}: {} — {}",
            str_(get(res, "engine_effective")),
            str_(get(res, "message"))
        ),
        _ => {
            let verb = if status == "built" {
                "built"
            } else {
                "fresh (not rebuilt)"
            };
            format!(
                "{sid}: {} {verb} generation={} index={}",
                str_(get(res, "engine_effective")),
                str_(get(res, "generation")),
                str_(get(res, "index_dir"))
            )
        }
    }
}

pub fn build(
    root: Option<&str>,
    store: Option<&str>,
    all_stores: bool,
    force: bool,
    as_json: bool,
    deprecated: bool,
) -> i32 {
    let store = store.filter(|s| !s.is_empty());
    if store.is_some() && all_stores {
        return fail(as_json, "--store and --all are mutually exclusive", Vec::new());
    }
    let mut loc = locate(root);
    if loc.error.is_some() {
        return locate_fail(as_json, &loc);
    }
    let refs: Result<Vec<StoreRef>, UsageError> = if all_stores {
        match loc.project.clone() {
            None => Err(no_mesh_error(&loc)),
            Some(project) => load_doc(&mut loc).map(|doc| rows(&doc).iter().map(|r| make_ref(&project, r)).collect()),
        }
    } else if let Some(s) = store {
        row_for(&mut loc, s).map(|r| vec![r])
    } else {
        root_store(&mut loc, false, "build").map(|r| vec![r])
    };
    let refs = match refs {
        Ok(r) => r,
        Err(e) => return usage_fail(as_json, &e, &loc.root),
    };
    let results: Vec<Obj> = refs.iter().map(|r| build_store(r, force)).collect();
    let failed = results.iter().filter(|r| get(r, "status") == "failed").count();
    let mut payload = Obj::new();
    if all_stores {
        payload.insert("ok".into(), json!(failed == 0));
        payload.insert("root".into(), json!(paths::s(&loc.root)));
        payload.insert("project".into(), json!(loc.project.as_deref().map(paths::s)));
        let mf = loc.mesh_file();
        payload.insert("mesh_file".into(), rel_of(&loc, mf.as_deref()));
        payload.insert("stores".into(), json!(results));
    } else {
        let only = &results[0];
        if truthy_opt(only.get("config_error")) {
            return fail(
                as_json,
                &str_(get(only, "error")),
                vec![("root".into(), json!(paths::s(&refs[0].path)))],
            );
        }
        payload.insert("ok".into(), json!(failed == 0));
        payload.insert("root".into(), json!(paths::s(&refs[0].path)));
        merge(&mut payload, only);
        payload.insert("stores".into(), json!(results));
        if let Some(sel) = &refs[0].selected {
            payload.insert("selected".into(), json!(sel));
        }
    }
    let code = if failed > 0 { 1 } else { 0 };
    if deprecated {
        let mut w = vec![deprecation()];
        if let Some(Value::Array(existing)) = payload.get("warnings") {
            w.extend(existing.iter().cloned());
        }
        payload.insert("warnings".into(), Value::Array(w));
    }
    let mut lines: Vec<String> = results.iter().map(build_line).collect();
    if failed > 0 {
        lines.push(format!("{failed} build(s) failed"));
    }
    emit(as_json, &payload, &lines);
    code
}

pub fn run_build(m: &Matches) -> i32 {
    build(
        m.str("root").as_deref(),
        m.str("store").as_deref(),
        m.flag("all_stores"),
        m.flag("force"),
        m.json(),
        false,
    )
}

// --- set / unset ----------------------------------------------------------------

type Target = (PathBuf, Option<String>, Option<StoreRef>);

fn write_target(loc: &mut Located, store: Option<&str>, default: bool) -> Result<Target, UsageError> {
    if store.is_some() && default {
        return Err(UsageError::new("--store and --default are mutually exclusive"));
    }
    if let Some(s) = store {
        let r = row_for(loc, s)?;
        return Ok((
            loc.project.clone().unwrap_or_default(),
            Some(r.store_id.clone()),
            Some(r),
        ));
    }
    if default {
        let Some(project) = loc.project.clone() else {
            return Err(no_mesh_error(loc));
        };
        load_doc(loc)?;
        return Ok((project, None, None));
    }
    let r = root_store(loc, true, "show")?;
    Ok((
        loc.project.clone().unwrap_or_default(),
        Some(r.store_id.clone()),
        Some(r),
    ))
}

fn write(
    root: Option<&str>,
    store: Option<&str>,
    default: bool,
    value: Option<&str>,
    do_build: bool,
    as_json: bool,
) -> i32 {
    let store = store.filter(|s| !s.is_empty());
    let mut loc = locate(root);
    if loc.error.is_some() {
        return locate_fail(as_json, &loc);
    }
    let (project, target, sref) = match write_target(&mut loc, store, default) {
        Ok(t) => t,
        Err(e) => return usage_fail(as_json, &e, &loc.root),
    };
    let result = match meshfile::set_recall_engine(&project, target.as_deref(), value) {
        Ok(r) => r,
        Err(e) if e.is_mesh() || e.kind == MeshErrorKind::Os => {
            let mf = loc.mesh_file();
            return fail(
                as_json,
                &e.msg,
                vec![
                    ("root".into(), json!(paths::s(&loc.root))),
                    ("mesh_file".into(), rel_of(&loc, mf.as_deref())),
                ],
            );
        }
        Err(e) => return e.uncaught(),
    };
    index_location::clear_cache();
    loc.doc = None;
    let mut payload = Obj::new();
    payload.insert("ok".into(), json!(true));
    payload.insert("changed".into(), json!(result.changed));
    payload.insert("target".into(), json!(result.target));
    payload.insert("previous".into(), result.previous.clone().unwrap_or(Value::Null));
    payload.insert("value".into(), json!(result.value));
    payload.insert("mesh_file".into(), rel_of(&loc, Some(&result.path)));
    payload.insert("project".into(), json!(paths::s(&project)));
    let mut warnings: Vec<Value> = result.warnings.clone();
    let mut info: Vec<Value> = Vec::new();
    if let Some(v) = value
        && let Some(w) = unavailable_warning(v)
    {
        warnings.push(w);
    }
    let env_raw = std::env::var(ep::ENV).unwrap_or_default();
    let env_raw = pyval::strip(&env_raw);
    if !env_raw.is_empty() {
        info.push(json!({
            "code": "env_overrides",
            "level": "info",
            "message": format!("{}={env_raw} overrides atlas-mesh.json in this environment", ep::ENV),
        }));
    }
    let doc = match load_doc(&mut loc) {
        Ok(d) => d,
        Err(e) => return usage_fail(as_json, &e, &loc.root),
    };
    let own_engine = |r: &Obj| -> bool {
        r.get("recall")
            .and_then(Value::as_object)
            .is_some_and(|rc| truthy_opt(rc.get("engine")))
    };
    match (&target, &sref) {
        (None, _) => {
            let own: Vec<String> = rows(&doc).iter().filter(|r| own_engine(r)).map(row_id).collect();
            if !own.is_empty() {
                info.push(json!({
                    "code": "store_overrides_default",
                    "level": "info",
                    "message": format!("stores with their own engine keep it: {}", own.join(", ")),
                }));
            }
        }
        (Some(t), Some(r)) if r.mounted() && value.is_some() => {
            let (schema, _) = effective_schema(&r.path);
            if let Some(schema) = schema
                && recall_enabled(Some(&schema))
                && value != Some("bm25")
            {
                let pref = EnginePreference {
                    requested: value.unwrap_or_default().to_string(),
                    source: "store".into(),
                    origin: format!("{} (store {t})", paths::s(&result.path)),
                    mesh_file: None,
                    store_id: None,
                };
                info.push(ep::ignored_notice(&preset(&schema), &pref));
            }
        }
        _ => {}
    }
    if value.is_none() {
        let sid = target.clone().unwrap_or_else(|| "<atlas-id>".into());
        payload.insert(
            "note".into(),
            json!(format!(
                "index files are not deleted; .atlas/indexes/<type>/{sid}/ can be deleted by hand if no longer needed"
            )),
        );
    }
    if !warnings.is_empty() {
        payload.insert("warnings".into(), Value::Array(warnings));
    }
    if !info.is_empty() {
        payload.insert("info".into(), Value::Array(info.clone()));
    }
    let mut code = 0;
    if do_build {
        let refs: Vec<StoreRef> = match &target {
            None => rows(&doc)
                .iter()
                .filter(|r| !own_engine(r))
                .map(|r| make_ref(&project, r))
                .collect(),
            Some(t) => match row_for(&mut loc, t) {
                Ok(r) => vec![r],
                Err(e) => return usage_fail(as_json, &e, &loc.root),
            },
        };
        let builds: Vec<Obj> = refs.iter().map(|r| build_store(r, false)).collect();
        if builds.iter().any(|b| get(b, "status") == "failed") {
            payload.insert("ok".into(), json!(false));
            code = 1;
        }
        payload.insert("builds".into(), json!(builds));
    }
    let where_ = match &target {
        None => "project default".to_string(),
        Some(t) => format!("store {t}"),
    };
    let mesh_file = str_(get(&payload, "mesh_file"));
    let value_s = value.unwrap_or("(unset)");
    let mut lines = if result.changed {
        let prev = match &result.previous {
            Some(p) if truthy(p) => str_(p),
            _ => "(unset)".into(),
        };
        vec![format!("{mesh_file}: {where_} recall.engine {prev} -> {value_s}")]
    } else {
        vec![format!(
            "{mesh_file}: {where_} recall.engine already {value_s} (unchanged)"
        )]
    };
    for item in &info {
        lines.push(format!(
            "info: {}",
            str_(get(item.as_object().unwrap_or(&Obj::new()), "message"))
        ));
    }
    if let Some(n) = payload.get("note") {
        lines.push(format!("note: {}", str_(n)));
    }
    if let Some(Value::Array(bs)) = payload.get("builds") {
        for b in bs {
            lines.push(format!("build {}", build_line(b.as_object().unwrap_or(&Obj::new()))));
        }
    }
    emit(as_json, &payload, &lines);
    code
}

pub fn run_set(m: &Matches) -> i32 {
    let as_json = m.json();
    let value = m.str("engine").unwrap_or_default();
    let engine = pyval::strip(&value).to_lowercase();
    if !ep::ENGINES.contains(&engine.as_str()) {
        return fail(
            as_json,
            &format!(
                "engine {} is not allowed; allowed values: {}",
                pyjson::py_repr_str(&value),
                ep::allowed_text()
            ),
            Vec::new(),
        );
    }
    write(
        m.str("root").as_deref(),
        m.str("store").as_deref(),
        m.flag("default"),
        Some(&engine),
        m.flag("build"),
        as_json,
    )
}

pub fn run_unset(m: &Matches) -> i32 {
    write(
        m.str("root").as_deref(),
        m.str("store").as_deref(),
        m.flag("default"),
        None,
        false,
        m.json(),
    )
}

// --- show / status ----------------------------------------------------------------

fn levels(r: &StoreRef, doc: Option<&Value>, schema: Option<&Obj>) -> Value {
    let engine_of = |block: Option<&Value>| -> Value {
        match block {
            Some(Value::Object(o)) => o.get("engine").cloned().unwrap_or(Value::Null),
            _ => Value::Null,
        }
    };
    let row_recall = r.row.as_ref().and_then(|row| row.get("recall"));
    let top_recall = if r.row.is_some() {
        doc.and_then(|d| d.get("recall"))
    } else {
        None
    };
    let env = std::env::var(ep::ENV).unwrap_or_default();
    let env = pyval::strip(&env);
    json!({
        "env": if env.is_empty() { Value::Null } else { json!(env) },
        "store": engine_of(row_recall),
        "project": engine_of(top_recall),
        "default": ep::schema_default(schema),
    })
}

/// Read-only resolution for one store: preference, effective engine, profile and index freshness.
fn describe_store(r: &StoreRef, doc: Option<&Value>) -> Obj {
    let mut out = Obj::new();
    out.insert("store_id".into(), json!(r.store_id));
    out.insert("root".into(), json!(paths::s(&r.path)));
    out.insert("mounted".into(), json!(r.mounted()));
    if let Some(rel) = &r.rel {
        out.insert("path".into(), json!(rel));
    }
    let (schema, err) = if r.mounted() {
        effective_schema(&r.path)
    } else {
        (None, None)
    };
    if let Some(e) = err.filter(|e| !e.is_empty()) {
        out.insert("schema_error".into(), json!(e));
    }
    out.insert("levels".into(), levels(r, doc, schema.as_ref()));
    let pref = match ep::resolve_engine(&r.path, None, schema.as_ref()) {
        Ok(p) => p,
        Err(e) => {
            out.insert("error".into(), json!(e.0));
            return out;
        }
    };
    out.insert("engine_requested".into(), json!(pref.requested));
    out.insert("engine_source".into(), json!(pref.source));
    out.insert("origin".into(), json!(pref.origin));
    let profile = match &schema {
        Some(s) if recall_enabled(Some(s)) => Some(preset(s)),
        _ => None,
    };
    out.insert("profile".into(), opt_str(&profile));
    let index_engine = match profile.as_deref().filter(|p| !p.is_empty()) {
        Some(p) => {
            out.insert("engine_effective".into(), json!(format!("profile:{p}")));
            out.insert("driver_used".into(), json!("sqlite-fts5"));
            out.insert(
                "preference_ignored".into(),
                json!(pref.is_preference() && pref.requested != "bm25"),
            );
            "bm25".to_string()
        }
        None => {
            let eff = ep::effective_engine(&pref.requested);
            out.insert("engine_effective".into(), json!(eff.engine));
            out.insert("driver_used".into(), json!(eff.driver));
            out.insert("preference_ignored".into(), json!(false));
            let fallback: Vec<Value> = eff
                .unavailable
                .iter()
                .map(|(e, why)| json!({"engine": e, "reason": why}))
                .collect();
            out.insert("fallback".into(), Value::Array(fallback));
            if let Some(n) = eff.note() {
                out.insert("driver_note".into(), json!(n));
            }
            eff.engine.clone()
        }
    };
    if r.mounted() {
        out.insert(
            "index".into(),
            Value::Object(ep::index_status(&r.path, schema.as_ref(), &index_engine)),
        );
    } else {
        let driver_type = ep::index_type(&index_engine);
        let mut idx = Obj::new();
        idx.insert("driver_type".into(), json!(driver_type));
        idx.insert("freshness".into(), Value::Null);
        idx.insert("fresh".into(), Value::Null);
        if let Some(dt) = driver_type {
            match index_location::describe(&r.path, dt) {
                Ok(Value::Object(d)) => merge(&mut idx, &d),
                _ => {
                    idx.insert("index_dir".into(), Value::Null);
                }
            }
        }
        out.insert("index".into(), Value::Object(idx));
    }
    out
}

fn freshness_text(idx: &Obj, mounted: bool) -> String {
    if !truthy_opt(idx.get("driver_type")) {
        return "no index needed".into();
    }
    if !mounted {
        return "n/a (not mounted)".into();
    }
    let mut text = str_(get(idx, "freshness"));
    if truthy_opt(idx.get("generation")) {
        text.push_str(&format!(" generation={}", str_(&idx["generation"])));
    }
    if truthy_opt(idx.get("digest")) {
        text.push_str(&format!(" digest={}", str_(&idx["digest"])));
    }
    if truthy_opt(idx.get("corpus_digest")) && idx.get("freshness") != Some(&json!("fresh")) {
        text.push_str(&format!(" corpus={}", str_(&idx["corpus_digest"])));
    }
    text
}

fn or_dash(v: &Value) -> String {
    if truthy(v) { str_(v) } else { "-".into() }
}

pub fn run_show(m: &Matches) -> i32 {
    let as_json = m.json();
    let store = m.str("store").filter(|s| !s.is_empty());
    let mut loc = locate(m.str("root").as_deref());
    if loc.error.is_some() {
        return locate_fail(as_json, &loc);
    }
    let found = match &store {
        Some(s) => row_for(&mut loc, s),
        None => root_store(&mut loc, false, "show"),
    }
    .and_then(|r| {
        let doc = if r.row.is_some() {
            Some(load_doc(&mut loc)?)
        } else {
            None
        };
        Ok((r, doc))
    });
    let (r, doc) = match found {
        Ok(x) => x,
        Err(e) => return usage_fail(as_json, &e, &loc.root),
    };
    let info = describe_store(&r, doc.as_ref());
    if let Some(e) = info.get("error").filter(|e| truthy(e)) {
        return fail(as_json, &str_(e), vec![("root".into(), json!(paths::s(&r.path)))]);
    }
    let ignore = indexes_ignore_status(Some(&r.path), loc.project.as_deref());
    let mut payload = Obj::new();
    payload.insert("ok".into(), json!(true));
    let mf = loc.mesh_file();
    payload.insert(
        "mesh_file".into(),
        if r.row.is_some() {
            rel_of(&loc, mf.as_deref())
        } else {
            Value::Null
        },
    );
    merge(&mut payload, &info);
    payload.insert("ignore".into(), ignore.clone());
    if let Some(sel) = &r.selected {
        payload.insert("selected".into(), json!(sel));
    }
    if let Some(se) = info.get("schema_error").filter(|e| truthy(e)) {
        payload.insert("ok".into(), json!(false));
        payload.insert("error".into(), se.clone());
    }
    let lv = info
        .get("levels")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut head = format!("store: {}", r.store_id);
    if let Some(rel) = &r.rel {
        head.push_str(&format!(" ({rel})"));
    }
    if !r.mounted() {
        head.push_str(" — not mounted");
    }
    let mut lines = vec![
        head,
        format!("  {}: {}", ep::ENV, or_dash(get(&lv, "env"))),
        format!("  store row:        {}", or_dash(get(&lv, "store"))),
        format!("  project default:  {}", or_dash(get(&lv, "project"))),
        format!("  built-in default: {}", str_(get(&lv, "default"))),
        format!(
            "requested: {} (source: {}; {})",
            str_(get(&info, "engine_requested")),
            str_(get(&info, "engine_source")),
            str_(get(&info, "origin"))
        ),
    ];
    let mut eff_line = format!(
        "effective: {} (driver {})",
        str_(get(&info, "engine_effective")),
        str_(get(&info, "driver_used"))
    );
    if let Some(Value::Array(fb)) = info.get("fallback")
        && !fb.is_empty()
    {
        let parts: Vec<String> = fb
            .iter()
            .map(|f| format!("{}: {}", str_(&f["engine"]), str_(&f["reason"])))
            .collect();
        eff_line.push_str(&format!(" — {}", parts.join("; ")));
    }
    lines.push(eff_line);
    if truthy_opt(info.get("profile")) {
        let state = if truthy_opt(info.get("preference_ignored")) {
            "preference ignored"
        } else {
            "profile is authoritative"
        };
        lines.push(format!("profile: {} ({state})", str_(&info["profile"])));
    }
    let idx = info
        .get("index")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    lines.push(format!(
        "index: {} {}",
        or_dash(get(&idx, "index_dir")),
        freshness_text(&idx, r.mounted())
    ));
    lines.push(ignore_line(&ignore));
    if r.selected.is_some() {
        lines.insert(
            0,
            format!(
                "note: {} is not a store; showing the only store in {}",
                paths::s(&loc.root),
                str_(&rel_of(&loc, mf.as_deref()))
            ),
        );
    }
    if let Some(e) = payload.get("error").filter(|e| truthy(e)) {
        lines.push(format!("error: {}", str_(e)));
    }
    emit(as_json, &payload, &lines);
    if truthy_opt(payload.get("ok")) { 0 } else { 1 }
}

fn ignore_line(ignore: &Value) -> String {
    let status = str_(ignore.get("status").unwrap_or(&Value::Null));
    match ignore.get("reason") {
        Some(reason) if truthy(reason) && ignore.get("status") != Some(&json!("ok")) => {
            format!("ignore: {status} ({})", str_(reason))
        }
        _ => format!("ignore: {status}"),
    }
}

fn ljust(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n >= w {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

pub fn run_status(m: &Matches) -> i32 {
    let as_json = m.json();
    let mut loc = locate(m.str("root").as_deref());
    if loc.error.is_some() {
        return locate_fail(as_json, &loc);
    }
    let mut current: Option<String> = None;
    let (refs, doc, mode) = match loc.project.clone() {
        None => match root_store(&mut loc, false, "show") {
            Ok(r) => (vec![r], None, "standalone"),
            Err(e) => return usage_fail(as_json, &e, &loc.root),
        },
        Some(project) => {
            let doc = match load_doc(&mut loc) {
                Ok(d) => d,
                Err(e) => return usage_fail(as_json, &e, &loc.root),
            };
            let refs: Vec<StoreRef> = rows(&doc).iter().map(|r| make_ref(&project, r)).collect();
            if let Some(mm) = &loc.matched {
                current = Some(str_(mm.row.get("id").unwrap_or(&Value::Null)));
            }
            (refs, Some(doc), "mesh")
        }
    };
    let default = match doc.as_ref().and_then(|d| d.get("recall")) {
        Some(Value::Object(top)) => top.get("engine").cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let current = current.filter(|c| !c.is_empty());
    let mut rows_out: Vec<Obj> = Vec::new();
    for r in &refs {
        let d = describe_store(r, doc.as_ref());
        let lv = d.get("levels").and_then(Value::as_object).cloned().unwrap_or_default();
        let (configured, source) = if truthy_opt(lv.get("store")) {
            (lv["store"].clone(), "store")
        } else if truthy_opt(lv.get("project")) {
            (lv["project"].clone(), "project")
        } else {
            (Value::Null, "default")
        };
        let idx = d.get("index").and_then(Value::as_object).cloned().unwrap_or_default();
        let error = match d.get("error") {
            Some(e) if truthy(e) => Some(e.clone()),
            _ => d.get("schema_error").filter(|e| truthy(e)).cloned(),
        };
        let mounted = r.mounted();
        let mut row = Obj::new();
        row.insert("store_id".into(), json!(r.store_id));
        if let Some(c) = &current {
            row.insert("current".into(), json!(&r.store_id == c));
        }
        row.insert("path".into(), opt_str(&r.rel));
        row.insert("mounted".into(), json!(mounted));
        row.insert("configured".into(), configured);
        row.insert("configured_source".into(), json!(source));
        row.insert("engine_requested".into(), get(&d, "engine_requested").clone());
        row.insert("engine_source".into(), get(&d, "engine_source").clone());
        row.insert("engine_effective".into(), get(&d, "engine_effective").clone());
        row.insert("profile".into(), get(&d, "profile").clone());
        row.insert(
            "freshness".into(),
            if mounted {
                get(&idx, "freshness").clone()
            } else {
                Value::Null
            },
        );
        row.insert(
            "generation".into(),
            if mounted {
                get(&idx, "generation").clone()
            } else {
                Value::Null
            },
        );
        row.insert("index_dir".into(), get(&idx, "index_dir").clone());
        if let Some(e) = error {
            row.insert("error".into(), e);
        }
        rows_out.push(row);
    }
    let ignore_store = refs.first().map_or(loc.root.clone(), |r| r.path.clone());
    let ignore = indexes_ignore_status(Some(&ignore_store), loc.project.as_deref());
    let errors = rows_out.iter().filter(|r| truthy_opt(r.get("error"))).count();
    let mf = loc.mesh_file();
    let mesh_file = rel_of(&loc, mf.as_deref());
    let mut payload = Obj::new();
    payload.insert("ok".into(), json!(errors == 0));
    payload.insert("mode".into(), json!(mode));
    payload.insert("project".into(), json!(loc.project.as_deref().map(paths::s)));
    payload.insert("mesh_file".into(), mesh_file.clone());
    payload.insert("current_store".into(), opt_str(&current));
    payload.insert("default".into(), default.clone());
    payload.insert("ignore".into(), ignore.clone());
    payload.insert("stores".into(), json!(rows_out));
    let mut first = format!("project default: {}", or_dash(&default));
    if truthy(&mesh_file) {
        first.push_str(&format!(" ({})", str_(&mesh_file)));
    } else {
        first.push_str(" (standalone store)");
    }
    let mut lines = vec![first];
    if let Some(c) = &current {
        lines.push(format!("current store: {c}"));
    }
    let header = ["ID", "MOUNTED", "CONFIGURED", "EFFECTIVE", "FRESHNESS", "INDEX"];
    let mut table: Vec<Vec<String>> = vec![header.iter().map(|s| s.to_string()).collect()];
    for row in &rows_out {
        let conf = if truthy_opt(row.get("configured")) {
            format!("{} ({})", str_(&row["configured"]), str_(&row["configured_source"]))
        } else {
            "- (default)".into()
        };
        let mounted = truthy_opt(row.get("mounted"));
        let (eff, fresh) = if truthy_opt(row.get("error")) {
            ("error".to_string(), str_(&row["error"]))
        } else {
            let fresh = if truthy_opt(row.get("freshness")) {
                str_(&row["freshness"])
            } else if !mounted {
                "n/a".into()
            } else {
                "no index needed".into()
            };
            (str_(get(row, "engine_effective")), fresh)
        };
        table.push(vec![
            str_(&row["store_id"]),
            if mounted { "yes" } else { "no" }.into(),
            conf,
            eff,
            fresh,
            or_dash(get(row, "index_dir")),
        ]);
    }
    let widths: Vec<usize> = (0..header.len())
        .map(|i| table.iter().map(|r| r[i].chars().count()).max().unwrap_or(0))
        .collect();
    for r in &table {
        let cells: Vec<String> = r.iter().zip(&widths).map(|(c, w)| ljust(c, *w)).collect();
        lines.push(pyval::rstrip(&cells.join("  ")).to_string());
    }
    lines.push(ignore_line(&ignore));
    if errors > 0 {
        lines.push(format!("{errors} store(s) with errors"));
    }
    emit(as_json, &payload, &lines);
    if truthy_opt(payload.get("ok")) { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupe_items_keys_on_code_or_id_path_and_message() {
        let items = vec![
            json!({"id": "a", "path": "p", "msg": "m"}),
            json!({"code": "a", "path": "p", "message": "m", "extra": 1}),
            json!({"id": "a", "path": "q", "msg": "m"}),
        ];
        let out = dedupe_items(items);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1]["path"], "q");
    }
}

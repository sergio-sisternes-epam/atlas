//! Port of `scripts/atlas_cli/core/engine_preference.py`: preferred recall
//! engine — one resolver, availability fallback and index refresh.
//!
//! Precedence, highest first: `--engine` (`cli`), `ATLAS_RECALL_ENGINE`
//! (`env`), the store's mesh row `recall.engine` (`store`), the mesh file's
//! top-level `recall.engine` (`project`), then the built-in default.

use crate::core::drivers::nanograph::NanographDriver;
use crate::core::index_location;
use crate::core::meshfile;
use crate::core::paths::{mesh_symlink, note_skipped_symlink};
use crate::core::pyval;
use crate::core::recall_index;
use serde_json::{Map, Value, json};
use std::path::Path;

pub type Obj = Map<String, Value>;

pub const ENGINES: [&str; 3] = meshfile::RECALL_ENGINES;
pub const ENV: &str = "ATLAS_RECALL_ENGINE";
pub const SOURCES: [&str; 5] = ["cli", "env", "store", "project", "default"];
pub const PREFERENCE_SOURCES: [&str; 3] = ["env", "store", "project"];
pub const IGNORED_CODE: &str = "preferred_engine_ignored";
pub const FRESHNESS: [&str; 4] = ["fresh", "stale", "missing", "legacy-only"];
pub const DIGEST_PREFIX: usize = 12;

/// `INDEX_TYPES`: indexed engine -> driver type.
pub fn index_type(engine: &str) -> Option<&'static str> {
    match engine {
        "bm25" => Some("fts5"),
        "nanograph" => Some("nanograph"),
        _ => None,
    }
}

/// `ENGINE_DRIVERS`.
pub fn engine_driver(engine: &str) -> &'static str {
    match engine {
        "bm25" => "sqlite-fts5",
        "nanograph" => "nanograph",
        _ => "grep",
    }
}

fn fallback(engine: &str) -> &'static str {
    if engine == "nanograph" { "bm25" } else { "grep" }
}

/// An engine preference is invalid; the message names where it was set.
#[derive(Debug, Clone, PartialEq)]
pub struct EnginePreferenceError(pub String);

impl std::fmt::Display for EnginePreferenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnginePreference {
    pub requested: String,
    pub source: String,
    pub origin: String,
    pub mesh_file: Option<String>,
    pub store_id: Option<String>,
}

impl EnginePreference {
    /// Set by configuration (env or mesh) rather than the command or a default.
    pub fn is_preference(&self) -> bool {
        PREFERENCE_SOURCES.contains(&self.source.as_str())
    }

    /// Whether an indexed engine should keep its index fresh on disk.
    pub fn persist(&self) -> bool {
        self.source != "default"
    }

    pub fn as_dict(&self) -> Obj {
        let mut m = Obj::new();
        m.insert("requested".into(), json!(self.requested));
        m.insert("source".into(), json!(self.source));
        m.insert("origin".into(), json!(self.origin));
        m.insert("mesh_file".into(), json!(self.mesh_file));
        m.insert("store_id".into(), json!(self.store_id));
        m
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveEngine {
    pub requested: String,
    pub engine: String,
    pub driver: String,
    pub unavailable: Vec<(String, String)>,
}

impl EffectiveEngine {
    pub fn note(&self) -> Option<String> {
        fallback_note(&self.requested, &self.unavailable, &self.engine)
    }
}

pub fn allowed_text() -> String {
    ENGINES.join(", ")
}

fn check(value: &str, where_: &str) -> Result<String, EnginePreferenceError> {
    let text = pyval::strip(value).to_lowercase();
    if !ENGINES.contains(&text.as_str()) {
        return Err(EnginePreferenceError(format!(
            "{where_}: engine {} is not allowed; allowed values: {}",
            crate::pyjson::py_repr_str(value),
            allowed_text()
        )));
    }
    Ok(text)
}

fn query_block(schema: Option<&Obj>) -> Option<&Value> {
    schema.and_then(|s| s.get("query")).filter(|q| pyval::truthy(q))
}

pub fn schema_default(schema: Option<&Obj>) -> &'static str {
    let raw = match query_block(schema) {
        Some(Value::Object(q)) => match q.get("search_engine") {
            Some(v) if pyval::truthy(v) => pyval::strip(&pyval::str_(v)).to_lowercase(),
            _ => "grep".into(),
        },
        _ => "grep".into(),
    };
    if raw == "bm25" { "bm25" } else { "grep" }
}

fn engine_of(block: Option<&Value>) -> Option<String> {
    let v = block.filter(|b| pyval::truthy(b))?.as_object()?.get("engine")?;
    if pyval::truthy(v) { Some(pyval::str_(v)) } else { None }
}

/// Resolve the requested engine and where it came from.
pub fn resolve_engine(
    store: &Path,
    cli_engine: Option<&str>,
    schema: Option<&Obj>,
) -> Result<EnginePreference, EnginePreferenceError> {
    let cli_value = match cli_engine.filter(|c| !c.is_empty()) {
        Some(c) => Some(check(c, "--engine")?),
        None => None,
    };
    let env_raw = std::env::var(ENV).unwrap_or_default();
    let env_value = if pyval::strip(&env_raw).is_empty() {
        None
    } else {
        Some(check(&env_raw, ENV)?)
    };
    let (mut store_value, mut project_value, mut mesh_file, mut store_id) = (None, None, None, None);
    let m = index_location::mesh_match(store).map_err(|e| EnginePreferenceError(e.msg))?;
    if let Some(m) = m {
        let mf = crate::core::paths::s(&m.mesh_file());
        let sid = pyval::str_(m.row.get("id").unwrap_or(&Value::Null));
        let mut errs = match m.row.get("recall") {
            Some(r) => meshfile::recall_block_errors(r, &format!("{mf}: store {sid}"), false),
            None => Vec::new(),
        };
        if let Some(r) = m.doc.get("recall") {
            errs.extend(meshfile::recall_block_errors(
                r,
                &format!("{mf}: project default"),
                true,
            ));
        }
        if !errs.is_empty() {
            return Err(EnginePreferenceError(errs.join("; ")));
        }
        store_value = engine_of(m.row.get("recall"));
        project_value = engine_of(m.doc.get("recall"));
        mesh_file = Some(mf);
        store_id = Some(sid);
    }
    let pref = |requested: String, source: &str, origin: String| EnginePreference {
        requested,
        source: source.into(),
        origin,
        mesh_file: mesh_file.clone(),
        store_id: store_id.clone(),
    };
    if let Some(c) = cli_value {
        return Ok(pref(c, "cli", "--engine".into()));
    }
    if let Some(e) = env_value {
        return Ok(pref(e, "env", ENV.into()));
    }
    let mf = mesh_file.clone().unwrap_or_else(|| "None".into());
    let sid = store_id.clone().unwrap_or_else(|| "None".into());
    if let Some(s) = store_value {
        return Ok(pref(s, "store", format!("{mf} (store {sid})")));
    }
    if let Some(p) = project_value {
        return Ok(pref(p, "project", format!("{mf} (project default)")));
    }
    let origin = match schema.and_then(|s| s.get("query")) {
        Some(Value::Object(q)) if q.get("search_engine").is_some_and(pyval::truthy) => "SCHEMA query.search_engine",
        _ => "built-in default",
    };
    Ok(pref(schema_default(schema).into(), "default", origin.into()))
}

pub fn fallback_note(requested: &str, unavailable: &[(String, String)], used: &str) -> Option<String> {
    let _ = requested;
    let ((first, reason), rest) = unavailable.split_first()?;
    let mut parts = vec![format!("preferred engine {first} unavailable: {reason}")];
    parts.extend(rest.iter().map(|(e, w)| format!("{e} unavailable: {w}")));
    Some(parts.join("; ") + &format!("; used {used}"))
}

pub fn failure_note(engine: &str, error: &str, used: &str) -> String {
    format!("preferred engine {engine} failed: {error}; used {used}")
}

/// Walk the fallback chain using driver detection; never builds anything.
pub fn effective_engine(requested: &str) -> EffectiveEngine {
    let mut engine = requested.to_string();
    let mut unavailable = Vec::new();
    loop {
        if engine == "nanograph" {
            let det = NanographDriver::new().detect();
            if det.available {
                break;
            }
            unavailable.push(("nanograph".to_string(), det.reason));
        } else if engine == "bm25" {
            if crate::core::recall_config::fts5_available() {
                break;
            }
            unavailable.push(("bm25".to_string(), "sqlite3 lacks FTS5".to_string()));
        } else {
            break;
        }
        engine = fallback(&engine).into();
    }
    EffectiveEngine {
        requested: requested.into(),
        driver: engine_driver(&engine).into(),
        engine,
        unavailable,
    }
}

pub fn ignored_notice(profile: &str, pref: &EnginePreference) -> Value {
    json!({
        "code": IGNORED_CODE,
        "level": "info",
        "message": format!(
            "store recall profile {profile} is authoritative; preferred engine {} from {} not applied",
            pref.requested, pref.source
        ),
    })
}

fn short(digest: Option<&Value>) -> Value {
    let text = match digest {
        Some(v) if pyval::truthy(v) => pyval::str_(v),
        _ => String::new(),
    };
    let s: String = text.chars().take(DIGEST_PREFIX).collect();
    if s.is_empty() { Value::Null } else { json!(s) }
}

fn get(o: &Obj, k: &str) -> Value {
    o.get(k).cloned().unwrap_or(Value::Null)
}

fn fts5_freshness(store: &Path, schema: Option<&Obj>) -> Result<Obj, String> {
    let digest = crate::core::projection::content_digest(store, schema, None).unwrap_or_default();
    let mut out = Obj::new();
    out.insert("corpus_digest".into(), short(Some(&json!(digest))));
    let root = recall_index::index_root(store).map_err(|e| e.msg)?;
    let cur = recall_index::read_pointer(&root.join(recall_index::CURRENT_NAME));
    if let Some(c) = &cur
        && c.get("complete").is_some_and(pyval::truthy)
        && recall_index::pointer_db(&root, c.get("db")).is_some()
    {
        let fresh = recall_index::usable_pointer(Some(c))
            && !digest.is_empty()
            && c.get("corpus_digest") == Some(&json!(digest));
        out.insert("freshness".into(), json!(if fresh { "fresh" } else { "stale" }));
        out.insert("generation".into(), get(c, "generation"));
        out.insert("digest".into(), short(c.get("corpus_digest")));
        return Ok(out);
    }
    if recall_index::has_new_index(&root) {
        let c = cur.unwrap_or_default();
        out.insert("freshness".into(), json!("stale"));
        out.insert("generation".into(), get(&c, "generation"));
        out.insert("digest".into(), short(c.get("corpus_digest")));
        return Ok(out);
    }
    let legacy = recall_index::read_pointer(&recall_index::legacy_root(store).join(recall_index::CURRENT_NAME));
    if let Some(l) = legacy
        && l.get("complete").is_some_and(pyval::truthy)
        && recall_index::legacy_pointer_db(store, l.get("db")).is_some()
    {
        out.insert("freshness".into(), json!("legacy-only"));
        out.insert("generation".into(), get(&l, "generation"));
        out.insert("digest".into(), short(l.get("corpus_digest")));
        out.insert(
            "legacy_fresh".into(),
            json!(!digest.is_empty() && l.get("corpus_digest") == Some(&json!(digest))),
        );
        return Ok(out);
    }
    out.insert("freshness".into(), json!("missing"));
    out.insert("generation".into(), Value::Null);
    out.insert("digest".into(), Value::Null);
    Ok(out)
}

/// `nanograph_source(store, predicate)`: bind a recall generation to its exact
/// subset, separate from graph queries.
pub fn nanograph_source(
    store: &Path,
    predicate: Option<&dyn Fn(&crate::core::projection::ProjectedPage) -> bool>,
) -> Result<crate::core::graph::Source, String> {
    let mut source = crate::core::graph::load_source(store, false, None).map_err(|e| e.0)?;
    let pages: Vec<crate::core::projection::ProjectedPage> = match predicate {
        None => {
            let manifest =
                crate::core::eligibility::compute(store, Some(&source.schema), None, false, false).map_err(|e| e.0)?;
            let allowed: std::collections::BTreeSet<String> = manifest
                .get("default")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(pyval::str_).collect())
                .unwrap_or_default();
            source
                .pages
                .iter()
                .filter(|p| allowed.contains(&p.path))
                .cloned()
                .collect()
        }
        Some(pred) => source.pages.iter().filter(|p| pred(p)).cloned().collect(),
    };
    if pages.len() == source.pages.len() {
        return Ok(source);
    }
    let ids: Vec<String> = pages.iter().map(|p| p.page_id.clone()).collect();
    let key = json!([source.corpus_digest, ids]);
    source.corpus_digest = crate::util::sha256_hex(crate::pyjson::dumps(&key).as_bytes());
    source.pages = pages;
    Ok(source)
}

fn nanograph_freshness(store: &Path) -> Result<Obj, String> {
    let mut driver = NanographDriver::new();
    let source = nanograph_source(store, None)?;
    let digest = source.corpus_digest.clone();
    let mut out = Obj::new();
    out.insert("corpus_digest".into(), short(Some(&json!(digest))));
    let det = driver.detect();
    let base = NanographDriver::index_base(store).map_err(|e| e.0)?;
    let pointer_path = base.join("current.json");
    let pointer: Obj = if mesh_symlink(&pointer_path) {
        note_skipped_symlink(&pointer_path, "nanograph index pointer");
        Obj::new()
    } else {
        std::fs::read_to_string(&pointer_path)
            .ok()
            .and_then(|t| crate::core::jsonutil::loads(&t).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    };
    if det.available
        && !digest.is_empty()
        && let Some(g) = NanographDriver::current(&base, &digest, det.version.as_deref())
    {
        let ready = NanographDriver::read_ready(&g).unwrap_or_default();
        out.insert("freshness".into(), json!("fresh"));
        out.insert(
            "generation".into(),
            json!(g.file_name().map(|n| n.to_string_lossy().into_owned())),
        );
        out.insert("digest".into(), short(ready.get("corpus_digest")));
        return Ok(out);
    }
    if NanographDriver::has_new_index(&base) {
        out.insert("freshness".into(), json!("stale"));
        out.insert("generation".into(), get(&pointer, "generation"));
        out.insert("digest".into(), short(pointer.get("corpus_digest")));
        return Ok(out);
    }
    let legacy = NanographDriver::legacy_base(store).map_err(|e| e.0)?;
    if mesh_symlink(&legacy) {
        note_skipped_symlink(&legacy, "nanograph index");
    } else if legacy.is_dir()
        && std::fs::read_dir(&legacy)
            .map(|es| es.flatten().any(|e| e.path().is_dir()))
            .unwrap_or(false)
    {
        out.insert("freshness".into(), json!("legacy-only"));
        out.insert("generation".into(), Value::Null);
        out.insert("digest".into(), Value::Null);
        return Ok(out);
    }
    out.insert("freshness".into(), json!("missing"));
    out.insert("generation".into(), Value::Null);
    out.insert("digest".into(), Value::Null);
    Ok(out)
}

/// Read-only: index directory and freshness for an effective engine (never builds).
pub fn index_status(store: &Path, schema: Option<&Obj>, engine: &str) -> Obj {
    let mut out = Obj::new();
    let Some(driver_type) = index_type(engine) else {
        out.insert("driver_type".into(), Value::Null);
        out.insert("index_dir".into(), Value::Null);
        out.insert("freshness".into(), Value::Null);
        out.insert("fresh".into(), Value::Null);
        return out;
    };
    out.insert("driver_type".into(), json!(driver_type));
    match index_location::describe(store, driver_type) {
        Ok(Value::Object(m)) => out.extend(m),
        _ => {
            out.insert("index_dir".into(), Value::Null);
        }
    }
    let res = if engine == "bm25" {
        fts5_freshness(store, schema)
    } else {
        nanograph_freshness(store)
    };
    match res {
        Ok(m) => out.extend(m),
        Err(e) => {
            out.entry("freshness").or_insert(json!("missing"));
            out.insert("reason".into(), json!(e));
        }
    }
    let fresh = out.get("freshness") == Some(&json!("fresh"));
    out.insert("fresh".into(), json!(fresh));
    out
}

/// Make the effective engine's new-location index fresh (`force`: always rebuild).
pub fn refresh_index(store: &Path, schema: Option<&Obj>, engine: &str, force: bool) -> Result<Obj, String> {
    let driver_type = index_type(engine).ok_or_else(|| format!("'{engine}'"))?;
    let (generation, rebuilt, lock_warnings, build_note) = if engine == "bm25" {
        let fresh =
            recall_index::ensure_fresh(store, schema, None, false, None, false, force).map_err(|e| e.to_string())?;
        (
            get(&fresh.generation.pointer, "generation"),
            fresh.rebuilt,
            fresh.warnings,
            None,
        )
    } else {
        let mut driver = NanographDriver::new();
        let source = nanograph_source(store, None)?;
        driver
            .ensure_index(store, &source, None, false, force)
            .map_err(|e| e.0)?;
        let info = driver.last_index.clone().unwrap_or_default();
        let reused = info.get("reused").map(pyval::truthy).unwrap_or(true);
        let warnings = match info.get("warnings") {
            Some(Value::Array(a)) => a.clone(),
            _ => Vec::new(),
        };
        let note = info.get("driver_note").filter(|n| pyval::truthy(n)).map(pyval::str_);
        (get(&info, "generation"), !reused, warnings, note)
    };
    let where_ = index_location::describe(store, driver_type).map_err(|e| e.msg)?;
    let mut out = Obj::new();
    out.insert("driver".into(), json!(engine_driver(engine)));
    out.insert("driver_type".into(), json!(driver_type));
    out.insert("generation".into(), generation);
    out.insert("rebuilt".into(), json!(rebuilt));
    out.insert(
        "index_dir".into(),
        where_.get("index_dir").cloned().unwrap_or(Value::Null),
    );
    if !lock_warnings.is_empty() {
        out.insert("warnings".into(), Value::Array(lock_warnings));
    }
    if let Some(n) = build_note {
        out.insert("driver_note".into(), json!(n));
    }
    Ok(out)
}

/// Compile/validate/index-build hook. Returns info or warning items; never fails.
pub fn refresh_preferred(store: &Path, schema: Option<&Obj>) -> Vec<Value> {
    let pref = match resolve_engine(store, None, schema) {
        Ok(p) => p,
        Err(e) => {
            return vec![json!({
                "id": "preferred_engine_invalid",
                "level": "warning",
                "path": meshfile::MESH_NAME,
                "msg": e.0,
            })];
        }
    };
    if !pref.is_preference() || crate::core::recall_config::recall_enabled(schema) {
        return Vec::new();
    }
    let eff = effective_engine(&pref.requested);
    let Some(itype) = index_type(&eff.engine) else {
        return Vec::new();
    };
    let res = match refresh_index(store, schema, &eff.engine, false) {
        Ok(r) => r,
        Err(e) => {
            return vec![json!({
                "id": "preferred_index_failed",
                "level": "warning",
                "path": itype,
                "msg": format!(
                    "could not refresh the {} index for preferred engine {}: {e}",
                    eff.driver, pref.requested
                ),
                "driver": eff.driver,
            })];
        }
    };
    let rebuilt = res.get("rebuilt").is_some_and(pyval::truthy);
    let code = if rebuilt {
        "preferred_index_refreshed"
    } else {
        "preferred_index_fresh"
    };
    let verb = if rebuilt { "rebuilt" } else { "already fresh" };
    let path = match res.get("index_dir") {
        Some(v) if pyval::truthy(v) => v.clone(),
        _ => json!(itype),
    };
    let generation = get(&res, "generation");
    let mut item = Obj::new();
    item.insert("id".into(), json!(code));
    item.insert("level".into(), json!("info"));
    item.insert("path".into(), path);
    item.insert(
        "msg".into(),
        json!(format!(
            "{} index for preferred engine {} ({}) {verb}: generation {}",
            eff.driver,
            pref.requested,
            pref.source,
            pyval::str_(&generation)
        )),
    );
    item.insert("driver".into(), json!(eff.driver));
    item.insert("driver_type".into(), get(&res, "driver_type"));
    item.insert("generation".into(), generation);
    item.insert("engine_requested".into(), json!(pref.requested));
    item.insert("engine_source".into(), json!(pref.source));
    let notes: Vec<String> = [eff.note(), res.get("driver_note").map(pyval::str_)]
        .into_iter()
        .flatten()
        .filter(|n| !n.is_empty())
        .collect();
    if !notes.is_empty() {
        item.insert("driver_note".into(), json!(notes.join("; ")));
    }
    vec![Value::Object(item)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_and_defaults() {
        let u = vec![
            ("nanograph".to_string(), "x".to_string()),
            ("bm25".to_string(), "y".to_string()),
        ];
        assert_eq!(
            fallback_note("nanograph", &u, "grep").unwrap(),
            "preferred engine nanograph unavailable: x; bm25 unavailable: y; used grep"
        );
        let s = json!({"query": {"search_engine": " BM25 "}});
        assert_eq!(schema_default(s.as_object()), "bm25");
        assert_eq!(
            check("bad", "--engine").unwrap_err().0,
            "--engine: engine 'bad' is not allowed; allowed values: grep, bm25, nanograph"
        );
    }
}

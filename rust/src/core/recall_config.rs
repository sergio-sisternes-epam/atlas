//! Port of `scripts/atlas_cli/core/recall_config.py`: closed recall
//! configuration, built-in profiles and capability matrix.

use crate::core::jsonschema::{SchemaError, Validator};
use crate::core::overlay::extension_key;
use crate::core::pyval::{self, strip};
use serde_json::{Map, Value, json};
use std::path::Path;

pub type Obj = Map<String, Value>;

pub const RECALL_VERSION: i64 = 1;

/// Ordered `(key, value)` pairs of `DEFAULT_CEILINGS`.
pub const DEFAULT_CEILINGS: [(&str, i64); 5] = [
    ("max_hits", 100),
    ("max_hops", 3),
    ("max_nodes", 200),
    ("max_edges", 1000),
    ("max_evidence_bytes", 65536),
];
pub const DEFAULT_LIMITS: [(&str, i64); 5] = [
    ("max_hits", 20),
    ("max_hops", 0),
    ("max_nodes", 200),
    ("max_edges", 1000),
    ("max_evidence_bytes", 32768),
];
pub const DEFAULT_WEIGHTS: [(&str, f64); 3] = [("primary", 5.0), ("secondary", 2.0), ("body", 1.0)];

fn pairs_obj<T: Into<Value> + Copy>(pairs: &[(&str, T)]) -> Obj {
    pairs.iter().map(|(k, v)| (k.to_string(), (*v).into())).collect()
}

pub fn default_ceilings() -> Obj {
    pairs_obj(&DEFAULT_CEILINGS)
}

pub fn default_limits() -> Obj {
    pairs_obj(&DEFAULT_LIMITS)
}

pub fn default_weights() -> Obj {
    pairs_obj(&DEFAULT_WEIGHTS)
}

fn default_limit(key: &str) -> Option<i64> {
    DEFAULT_LIMITS.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// `BUILTIN_PROFILES` (insertion ordered).
pub fn builtin_profiles() -> Obj {
    let limits = Value::Object(default_limits());
    let weights = Value::Object(default_weights());
    let mut graph_limits = default_limits();
    graph_limits.insert("max_hops".into(), json!(1));
    let v = json!({
        "atlas:scan": {
            "description": "Current-tree substring scan without an index",
            "coarse": {"driver": "scan"},
            "rank": {"driver": "scan"},
            "retrieve": {"driver": "pages-graph", "max_hops": 0},
            "limits": limits,
        },
        "atlas:ranked": {
            "description": "Fused SQLite FTS5 coarse and rank",
            "coarse": {"driver": "sqlite-fts5"},
            "rank": {"driver": "sqlite-fts5", "weights": weights},
            "retrieve": {"driver": "pages-graph", "max_hops": 0},
            "limits": limits,
        },
        "atlas:ranked-graph": {
            "description": "FTS5 ranking plus explicit one-hop graph context",
            "coarse": {"driver": "sqlite-fts5"},
            "rank": {"driver": "sqlite-fts5", "weights": weights},
            "retrieve": {"driver": "pages-graph", "max_hops": 1},
            "limits": graph_limits,
        },
        "atlas:tgrep": {
            "description": "Advanced: tgrep coarse over an Atlas-owned on-disk index; never serve. Limited benefits vs atlas:ranked on small stores",
            "coarse": {"driver": "tgrep"},
            "rank": {"driver": "sqlite-fts5"},
            "retrieve": {"driver": "pages-graph", "max_hops": 0},
            "limits": limits,
        },
    });
    v.as_object().cloned().unwrap_or_default()
}

pub const BUILTIN_PROFILE_NAMES: [&str; 4] = ["atlas:scan", "atlas:ranked", "atlas:ranked-graph", "atlas:tgrep"];

/// `DRIVER_CAPABILITIES` (insertion ordered).
pub fn driver_capabilities() -> Obj {
    let v = json!({
        "scan": {"stages": ["coarse", "rank"], "supported": true, "fused": true},
        "sqlite-fts5": {"stages": ["coarse", "rank"], "supported": true, "fused": true, "requires": "fts5"},
        "pages-graph": {"stages": ["retrieve"], "supported": true, "fused": false},
        "tgrep": {"stages": ["coarse"], "supported": true, "fused": false, "serve": false, "requires": "tgrep_binary"},
    });
    v.as_object().cloned().unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecallConfigError(pub String);

impl std::fmt::Display for RecallConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Raw jsonschema errors for a bundled schema (`recall-v1.schema.json`, ...).
pub fn schema_errors(schema_name: &str, data: &Value) -> Vec<SchemaError> {
    match Validator::bundled(schema_name) {
        Some(v) => v.iter_errors(data),
        None => Vec::new(),
    }
}

/// `validate_against(schema_name, data)`: `"{json_path}: {message}"` strings.
pub fn validate_against(schema_name: &str, data: &Value) -> Vec<String> {
    schema_errors(schema_name, data)
        .iter()
        .map(SchemaError::render)
        .collect()
}

pub fn fts5_available() -> bool {
    match rusqlite::Connection::open_in_memory() {
        Ok(conn) => conn.execute_batch("CREATE VIRTUAL TABLE t USING fts5(x)").is_ok(),
        Err(_) => false,
    }
}

/// `driver_supported(name)` -> `(ok, reason)`.
pub fn driver_supported(name: &str) -> (bool, Option<String>) {
    let caps = driver_capabilities();
    let Some(cap) = caps.get(name) else {
        return (false, Some(format!("unknown_driver: {name}")));
    };
    if !pyval::truthy_opt(cap.get("supported")) {
        let reason = match cap.get("reason") {
            Some(r) if pyval::truthy(r) => pyval::str_(r),
            _ => format!("unsupported_driver: {name}"),
        };
        return (false, Some(reason));
    }
    if cap.get("requires").and_then(Value::as_str) == Some("fts5") && !fts5_available() {
        return (false, Some("unsupported_capability: sqlite_fts5".into()));
    }
    (true, None)
}

pub fn default_recall_block() -> Value {
    json!({
        "version": RECALL_VERSION,
        "enabled": false,
        "preset": null,
        "overrides": {},
        "ceilings": default_ceilings(),
    })
}

pub fn deep_merge(base: &Obj, overlay: &Obj) -> Obj {
    let mut out = base.clone();
    for (key, val) in overlay {
        if let (Value::Object(v), Some(Value::Object(cur))) = (val, out.get(key)) {
            let merged = deep_merge(cur, v);
            out.insert(key.clone(), Value::Object(merged));
        } else {
            out.insert(key.clone(), val.clone());
        }
    }
    out
}

/// `_clamp_limits(limits, ceilings)` -> `(limits, notes)`.
pub fn clamp_limits(limits: &Obj, ceilings: &[(String, i64)]) -> (Obj, Vec<String>) {
    let mut out = Obj::new();
    let mut notes = Vec::new();
    for (key, ceiling) in ceilings {
        let raw = match limits.get(key) {
            Some(v) => v.clone(),
            None => json!(default_limit(key).unwrap_or(*ceiling)),
        };
        let mut n = pyval::int_(&raw).unwrap_or_else(|| default_limit(key).unwrap_or(0));
        let cap = *ceiling;
        if n > cap {
            notes.push(format!("limit {key}={n} clamped to host ceiling {cap}"));
            n = cap;
        }
        if n < 0 {
            n = 0;
        }
        out.insert(key.clone(), json!(n));
    }
    (out, notes)
}

pub fn list_profiles(effective: Option<&Obj>) -> Obj {
    let mut profiles = builtin_profiles();
    if let Some(effective) = effective
        && let Some(Value::Object(extra)) = effective.get("presets")
    {
        for (name, body) in extra {
            if body.is_object() {
                if BUILTIN_PROFILE_NAMES.contains(&name.as_str()) {
                    continue;
                }
                profiles.insert(name.clone(), body.clone());
            }
        }
    }
    profiles
}

/// `resolve_profile(effective, preset, overrides)`.
pub fn resolve_profile(
    effective: &Obj,
    preset: Option<&str>,
    overrides: Option<&Obj>,
) -> Result<Obj, RecallConfigError> {
    let empty = Obj::new();
    let recall = effective.get("recall").and_then(Value::as_object).unwrap_or(&empty);
    let chosen: Value = match preset {
        Some(p) => json!(p),
        None => recall.get("preset").cloned().unwrap_or(Value::Null),
    };
    let profiles = list_profiles(Some(effective));
    let (chosen, mut base, mut provenance) = if pyval::truthy(&chosen) {
        let body = chosen.as_str().and_then(|c| profiles.get(c));
        let Some(body) = body else {
            return Err(RecallConfigError(format!("unknown preset {}", pyval::repr(&chosen))));
        };
        let name = chosen.as_str().unwrap_or_default().to_string();
        (
            chosen.clone(),
            body.as_object().cloned().unwrap_or_default(),
            vec![format!("preset:{name}")],
        )
    } else {
        (
            json!("atlas:ranked"),
            profiles["atlas:ranked"].as_object().cloned().unwrap_or_default(),
            vec!["default:atlas:ranked".to_string()],
        )
    };
    if let Some(Value::Object(host_over)) = recall.get("overrides")
        && !host_over.is_empty()
    {
        base = deep_merge(&base, host_over);
        provenance.push("host.overrides".into());
    }
    if let Some(ov) = overrides.filter(|o| !o.is_empty()) {
        base = deep_merge(&base, ov);
        provenance.push("request.overrides".into());
    }
    let mut merged_ceil: Vec<(String, i64)> = DEFAULT_CEILINGS.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    if let Some(Value::Object(ceilings)) = recall.get("ceilings") {
        for (k, v) in ceilings {
            let Some(slot) = merged_ceil.iter_mut().find(|(n, _)| n == k) else {
                continue;
            };
            match pyval::int_(v) {
                Some(n) => slot.1 = n,
                None => return Err(RecallConfigError(format!("ceilings.{k} must be an integer"))),
            }
        }
    }
    let limits_in = base
        .get("limits")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let (limits, clamp_notes) = clamp_limits(&limits_in, &merged_ceil);
    base.insert("limits".into(), Value::Object(limits));
    for stage in ["coarse", "rank", "retrieve"] {
        let driver = base
            .get(stage)
            .and_then(Value::as_object)
            .map(|b| pyval::str_or_empty(b.get("driver")))
            .unwrap_or_default();
        let (ok, reason) = driver_supported(&driver);
        if !ok {
            return Err(RecallConfigError(
                reason.unwrap_or_else(|| format!("unsupported driver {driver}")),
            ));
        }
    }
    let ceil_obj: Obj = merged_ceil.into_iter().map(|(k, v)| (k, json!(v))).collect();
    let mut out = Obj::new();
    out.insert("preset".into(), chosen);
    out.insert("effective".into(), Value::Object(base));
    out.insert("provenance".into(), json!(provenance));
    out.insert("ceilings".into(), Value::Object(ceil_obj));
    out.insert("notes".into(), json!(clamp_notes));
    Ok(out)
}

pub fn validate_store_v2(data: &Value) -> Vec<String> {
    let Some(obj) = data.as_object() else {
        return vec!["store must be an object".into()];
    };
    let mut errs = validate_against("store-v2.schema.json", data);
    match obj.get("recall") {
        None | Some(Value::Null) => {}
        Some(Value::Object(recall)) => {
            if let Err(e) = resolve_profile(obj, None, None)
                && pyval::truthy_opt(recall.get("enabled"))
            {
                errs.push(e.0);
            }
        }
        Some(_) => errs.push("recall must be an object".into()),
    }
    errs
}

/// Validate an Atlas overlay for a SCHEMA 2.0 host.
pub fn validate_contribution(data: &Value) -> Vec<String> {
    let Some(obj) = data.as_object() else {
        return vec!["contribution must be an object".into()];
    };
    let mut errs = Vec::new();
    let mut body = obj.clone();
    let ext = extension_key(&pyval::str_or_empty(obj.get("contribution_id")));
    if let Some(ext) = &ext
        && let Some(v) = body.get(ext)
    {
        if !v.is_object() {
            errs.push(format!("$.{ext}: extension metadata must be an object"));
        }
        body.shift_remove(ext);
    }
    errs.extend(validate_against("contribution-v1.schema.json", &Value::Object(body)));
    if let Some(ext) = &ext
        && errs.iter().any(|e| e.contains("Unevaluated properties"))
    {
        errs.push(format!(
            "hint: package metadata may only live under the extension key '{ext}'"
        ));
    }
    errs
}

pub fn load_json_file(path: &Path) -> Result<Value, RecallConfigError> {
    crate::core::jsonutil::load_strict(path).map_err(|e| RecallConfigError(e.0))
}

pub fn parse_json_text(text: &str) -> Result<Value, RecallConfigError> {
    crate::core::jsonutil::loads_strict(text).map_err(|e| RecallConfigError(e.0))
}

pub fn schema_version(schema: Option<&Obj>) -> String {
    let Some(schema) = schema.filter(|s| !s.is_empty()) else {
        return "1.0".into();
    };
    let v = match schema.get("schema_version") {
        Some(v) if pyval::truthy(v) => pyval::str_(v),
        _ => "1.0".into(),
    };
    let v = strip(&v);
    if v.is_empty() { "1.0".into() } else { v.to_string() }
}

pub fn recall_enabled(schema: Option<&Obj>) -> bool {
    let Some(s) = schema.filter(|s| !s.is_empty()) else {
        return false;
    };
    if schema_version(Some(s)) != "2.0" {
        return false;
    }
    match s.get("recall") {
        Some(Value::Object(r)) => pyval::truthy_opt(r.get("enabled")),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_profile_clamps_and_merges() {
        let eff = json!({"recall": {"preset": "atlas:ranked-graph", "overrides": {"limits": {"max_hits": 500, "max_nodes": "x"}},
            "ceilings": {"max_hits": "50", "other": 1}}});
        let r = resolve_profile(eff.as_object().unwrap(), None, None).unwrap();
        assert_eq!(r["preset"], json!("atlas:ranked-graph"));
        assert_eq!(r["provenance"], json!(["preset:atlas:ranked-graph", "host.overrides"]));
        assert_eq!(
            r["effective"]["limits"],
            json!({"max_hits": 50, "max_hops": 1, "max_nodes": 200, "max_edges": 1000, "max_evidence_bytes": 32768})
        );
        assert_eq!(r["notes"], json!(["limit max_hits=500 clamped to host ceiling 50"]));
        assert_eq!(
            crate::pyjson::dumps(&r["effective"]["rank"]["weights"]),
            r#"{"primary": 5.0, "secondary": 2.0, "body": 1.0}"#
        );
        let bad = json!({"recall": {"preset": 3}});
        assert_eq!(
            resolve_profile(bad.as_object().unwrap(), None, None).unwrap_err().0,
            "unknown preset 3"
        );
    }

    #[test]
    fn contribution_extension_slot() {
        let errs = validate_contribution(&json!({"contribution_id": "atlas-tasks", "atlas_tasks": 1, "foo": {}}));
        assert_eq!(
            errs,
            vec![
                "$.atlas_tasks: extension metadata must be an object",
                "$: Unevaluated properties are not allowed ('foo' was unexpected)",
                "hint: package metadata may only live under the extension key 'atlas_tasks'",
            ]
        );
    }
}

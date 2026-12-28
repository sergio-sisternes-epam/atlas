//! Port of `scripts/atlas_cli/commands/recall.py`: recall configuration and index CLI.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::core::drivers::tgrep;
use crate::core::index_location::{self, IndexLocationError, warning_text};
use crate::core::jsonutil::{loads_strict, oserror};
use crate::core::overlay::merge_overlays;
use crate::core::paths;
use crate::core::pyval::{str_, truthy, truthy_opt};
use crate::core::recall_config::{
    RecallConfigError, default_recall_block, driver_capabilities, driver_supported, list_profiles, recall_enabled,
    resolve_profile, schema_version, validate_against, validate_store_v2,
};
use crate::core::recall_index::{active_generation, legacy_warning, load_current};
use crate::core::schema::{find_contract_path, load_schema};
use crate::core::schema_upgrade::{
    LOCK_NAME, RECALL_LOCK_TAG, acquire_store_lock, lock_held_message, release_store_lock,
};
use crate::out;
use crate::pyjson;

type Obj = Map<String, Value>;

fn dumps(v: &Value) -> String {
    pyjson::dumps_with(v, &pyjson::Opts::indent(2))
}

fn err_payload(error: &Value, root: &Path) -> Obj {
    let mut p = Obj::new();
    p.insert("ok".into(), json!(false));
    p.insert("error".into(), error.clone());
    p.insert("root".into(), json!(paths::s(root)));
    p
}

fn print(as_json: bool, payload: &Obj) {
    if as_json {
        out::println(&dumps(&Value::Object(payload.clone())));
        return;
    }
    if payload.get("ok") == Some(&json!(false)) {
        out::println(&format!(
            "atlas recall — FAIL: {}",
            str_(payload.get("error").unwrap_or(&Value::Null))
        ));
        return;
    }
    out::println("atlas recall — ok");
    for key in ["preset", "enabled", "version", "error"] {
        if let Some(v) = payload.get(key).filter(|v| !v.is_null()) {
            out::println(&format!("{key}: {}", str_(v)));
        }
    }
    if let Some(Value::Array(notes)) = payload.get("notes") {
        for line in notes {
            out::println(&str_(line));
        }
    }
}

fn print_err(as_json: bool, error: &str, root: &Path) -> i32 {
    print(as_json, &err_payload(&json!(error), root));
    2
}

/// Exit 2 for an index location that cannot be resolved (no traceback).
fn index_location_fail(as_json: bool, root: &Path, err: &IndexLocationError) -> i32 {
    if as_json {
        let payload = json!({
            "ok": false,
            "error": {"code": "index_location_error", "message": err.msg},
            "root": paths::s(root),
        });
        out::println(&dumps(&payload));
    } else {
        out::eprintln(&format!("error: {}", err.msg));
    }
    2
}

/// `_effective(root)`: the merged SCHEMA (core + overlays) or an error.
pub fn effective(root: &Path) -> (Option<Obj>, Option<String>) {
    let schema = match load_schema(root) {
        Ok(s) => s,
        Err(e) => return (None, Some(e)),
    };
    let (merged, critical, _) = merge_overlays(&schema, root);
    if !critical.is_empty() {
        let msgs: Vec<String> = critical
            .iter()
            .map(|i| str_(i.get("msg").unwrap_or(&Value::Null)))
            .collect();
        return (None, Some(msgs.join("; ")));
    }
    (Some(merged), None)
}

fn write_recall(root: &Path, recall: Value) -> Result<(), RecallConfigError> {
    let path = find_contract_path(root).map_err(|e| {
        RecallConfigError(if e.is_empty() {
            "missing contract file".into()
        } else {
            e
        })
    })?;
    let text = std::fs::read_to_string(&path).map_err(|e| RecallConfigError(oserror(&e, &path)))?;
    let data = loads_strict(&text).map_err(|e| RecallConfigError(e.0))?;
    let Value::Object(mut data) = data else {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Err(RecallConfigError(format!("{name} must be an object")));
    };
    if schema_version(Some(&data)) != "2.0" {
        return Err(RecallConfigError("SCHEMA 2.0 required".into()));
    }
    data.insert("recall".into(), recall);
    let (merged, critical, _) = merge_overlays(&data, root);
    if !critical.is_empty() {
        let msgs: Vec<String> = critical
            .iter()
            .map(|i| str_(i.get("msg").unwrap_or(&Value::Null)))
            .collect();
        return Err(RecallConfigError(msgs.join("; ")));
    }
    let errs = validate_store_v2(&Value::Object(merged));
    if !errs.is_empty() {
        return Err(RecallConfigError(errs.join("; ")));
    }
    std::fs::write(&path, dumps(&Value::Object(data)) + "\n").map_err(|e| RecallConfigError(oserror(&e, &path)))
}

fn driver_of(body: &Value, stage: &str) -> Value {
    match body.get(stage) {
        Some(s) if truthy(s) => s.get("driver").cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

pub fn run_profiles(m: &Matches) -> i32 {
    let as_json = m.json();
    let r = paths::store_root(m.str("root").as_deref());
    let (schema, err) = effective(&r);
    let Some(schema) = schema else {
        return print_err(as_json, &err.unwrap_or_default(), &r);
    };
    let mut profiles = Obj::new();
    for (name, body) in list_profiles(Some(&schema)) {
        let mut unsupported: Vec<String> = Vec::new();
        for stage in ["coarse", "rank", "retrieve"] {
            let d = driver_of(&body, stage);
            let drv = if truthy(&d) { str_(&d) } else { String::new() };
            if drv.is_empty() {
                continue;
            }
            let (ok, reason) = driver_supported(&drv);
            if !ok {
                unsupported.push(reason.filter(|r| !r.is_empty()).unwrap_or(drv));
            }
        }
        profiles.insert(
            name,
            json!({
                "description": body.get("description").cloned().unwrap_or(Value::Null),
                "drivers": {
                    "coarse": driver_of(&body, "coarse"),
                    "rank": driver_of(&body, "rank"),
                    "retrieve": driver_of(&body, "retrieve"),
                },
                "supported": unsupported.is_empty(),
                "unsupported": unsupported,
            }),
        );
    }
    let tgrep_cap = match tgrep::capability(None, Some(&r)) {
        Ok(c) => c,
        Err(e) => return index_location_fail(as_json, &r, &e),
    };
    if as_json {
        let payload = json!({"ok": true, "root": paths::s(&r), "profiles": profiles, "tgrep": tgrep_cap});
        out::println(&dumps(&payload));
    } else {
        out::println("atlas recall profiles");
        for (name, info) in &profiles {
            let flag = if truthy_opt(info.get("supported")) {
                "ok"
            } else {
                "unsupported"
            };
            out::println(&format!("  {name} [{flag}]"));
        }
    }
    0
}

pub fn run_show(m: &Matches) -> i32 {
    let as_json = m.json();
    let r = paths::store_root(m.str("root").as_deref());
    let (schema, err) = effective(&r);
    let Some(schema) = schema else {
        return print_err(as_json, &err.unwrap_or_default(), &r);
    };
    let resolved = match resolve_profile(&schema, None, None) {
        Ok(x) => x,
        Err(e) => return print_err(as_json, &e.0, &r),
    };
    let g = |k: &str| resolved.get(k).cloned().unwrap_or(Value::Null);
    let payload = json!({
        "ok": true,
        "root": paths::s(&r),
        "schema_version": schema_version(Some(&schema)),
        "enabled": recall_enabled(Some(&schema)),
        "preset": g("preset"),
        "provenance": g("provenance"),
        "effective": g("effective"),
        "ceilings": g("ceilings"),
        "notes": g("notes"),
    });
    if as_json {
        out::println(&dumps(&payload));
    } else {
        out::println(&format!(
            "enabled={} preset={}",
            str_(&payload["enabled"]),
            str_(&payload["preset"])
        ));
        let prov: Vec<String> = payload["provenance"]
            .as_array()
            .map(|a| a.iter().map(str_).collect())
            .unwrap_or_default();
        out::println(&format!("provenance: {}", prov.join(", ")));
    }
    0
}

pub fn run_status(m: &Matches) -> i32 {
    let as_json = m.json();
    let r = paths::store_root(m.str("root").as_deref());
    let (schema, err) = effective(&r);
    let mut caps = Obj::new();
    for (name, cap) in driver_capabilities() {
        let mut c = cap.as_object().cloned().unwrap_or_default();
        c.insert("available".into(), json!(driver_supported(&name).0));
        caps.insert(name, Value::Object(c));
    }
    // A non-store has no atlas id: report the schema error without index fields.
    let mut store: Option<&Path> = Some(&r);
    if schema.is_none() && !index_location::is_store(&r) {
        match index_location::mesh_match(&r) {
            Ok(None) => store = None,
            Ok(Some(_)) => {}
            Err(e) => return index_location_fail(as_json, &r, &e),
        }
    }
    let tgrep_cap = match tgrep::capability(None, store) {
        Ok(c) => c,
        Err(e) => return index_location_fail(as_json, &r, &e),
    };
    let where_ = match store {
        Some(s) => match index_location::describe(s, "fts5") {
            Ok(Value::Object(w)) => w,
            Ok(_) => Obj::new(),
            Err(e) if e.is_location() => return index_location_fail(as_json, &r, &e),
            Err(_) => Obj::new(),
        },
        None => Obj::new(),
    };
    let schema_ref = schema.as_ref().filter(|s| !s.is_empty());
    let mut payload = Obj::new();
    payload.insert("ok".into(), json!(schema.is_some()));
    payload.insert("root".into(), json!(paths::s(&r)));
    payload.insert("error".into(), json!(err));
    payload.insert(
        "schema_version".into(),
        schema_ref.map_or(Value::Null, |s| json!(schema_version(Some(s)))),
    );
    payload.insert(
        "enabled".into(),
        json!(schema_ref.is_some_and(|s| recall_enabled(Some(s)))),
    );
    payload.insert("capabilities".into(), Value::Object(caps));
    payload.insert("generation".into(), load_current(&r).map_or(Value::Null, Value::Object));
    payload.insert("tgrep".into(), Value::Object(tgrep_cap));
    for (k, v) in where_ {
        payload.insert(k, v);
    }
    if let Some(active) = active_generation(&r)
        && active.legacy
        && let Ok(w) = legacy_warning(&r)
    {
        payload.insert("warnings".into(), json!([w]));
    }
    if as_json {
        out::println(&dumps(&Value::Object(payload)));
    } else {
        if let Some(Value::Array(ws)) = payload.get("warnings") {
            for item in ws {
                out::eprintln(&format!("warning: {}", warning_text(item)));
            }
        }
        if let Some(d) = payload.get("index_dir").filter(|d| truthy(d)) {
            out::println(&format!("index: {}", str_(d)));
        }
        out::println(&format!(
            "schema={} enabled={}",
            str_(&payload["schema_version"]),
            str_(&payload["enabled"])
        ));
        let tg = &payload["tgrep"];
        let tline = [tg.get("reason"), tg.get("binary")]
            .into_iter()
            .flatten()
            .find(|v| truthy(v))
            .map_or("unavailable".to_string(), str_);
        out::println(&format!("tgrep: {tline}"));
        match payload.get("generation").filter(|g| truthy(g)) {
            Some(g) => out::println(&format!(
                "generation: {} digest={}",
                str_(g.get("generation").unwrap_or(&Value::Null)),
                str_(g.get("corpus_digest").unwrap_or(&Value::Null))
            )),
            None => out::println("generation: none"),
        }
    }
    if schema.is_some() { 0 } else { 2 }
}

pub fn run_validate(m: &Matches) -> i32 {
    let as_json = m.json();
    let r = paths::store_root(m.str("root").as_deref());
    let errs: Vec<String> = match m.str("config").filter(|c| !c.is_empty()) {
        Some(config) => {
            let path = Path::new(&config);
            let data = std::fs::read_to_string(path)
                .map_err(|e| oserror(&e, path))
                .and_then(|t| loads_strict(&t).map_err(|e| e.0));
            match data {
                Ok(d) => validate_against("recall-v1.schema.json", &d),
                Err(e) => return print_err(as_json, &e, &r),
            }
        }
        None => {
            let (schema, err) = effective(&r);
            let Some(schema) = schema else {
                return print_err(as_json, &err.unwrap_or_default(), &r);
            };
            if schema_version(Some(&schema)) == "2.0" {
                validate_store_v2(&Value::Object(schema))
            } else {
                vec!["SCHEMA is not 2.0".into()]
            }
        }
    };
    if as_json {
        let payload = json!({"ok": errs.is_empty(), "root": paths::s(&r), "errors": errs});
        out::println(&dumps(&payload));
    } else {
        out::println(
            if errs.is_empty() {
                "ok".to_string()
            } else {
                errs.join("\n")
            }
            .as_str(),
        );
    }
    if errs.is_empty() { 0 } else { 2 }
}

/// Run a recall contract read-modify-write under the shared store lock. On a
/// failure inside `body` the lock is kept for an operator to check the store.
fn locked(r: &Path, as_json: bool, body: impl FnOnce() -> i32) -> i32 {
    if !r.is_dir() {
        return body();
    }
    let lock = match acquire_store_lock(r, RECALL_LOCK_TAG) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return print_err(as_json, &lock_held_message(r), r);
        }
        Err(e) => {
            return print_err(
                as_json,
                &format!("cannot lock store: {}", oserror(&e, &r.join(LOCK_NAME))),
                r,
            );
        }
    };
    let code = body();
    release_store_lock(&lock);
    code
}

fn recall_block(schema: &Obj) -> Obj {
    match schema.get("recall") {
        Some(Value::Object(o)) => o.clone(),
        _ => default_recall_block().as_object().cloned().unwrap_or_default(),
    }
}

pub fn run_activate(m: &Matches) -> i32 {
    let as_json = m.json();
    let r = paths::store_root(m.str("root").as_deref());
    let profile = m.str("profile").unwrap_or_else(|| "atlas:ranked".into());
    locked(&r, as_json, || activate_locked(&r, &profile, as_json))
}

fn activate_locked(r: &Path, profile: &str, as_json: bool) -> i32 {
    let (schema, err) = effective(r);
    let Some(schema) = schema else {
        return print_err(as_json, &err.unwrap_or_default(), r);
    };
    if schema_version(Some(&schema)) != "2.0" {
        return print_err(as_json, "SCHEMA 2.0 required", r);
    }
    if let Err(e) = resolve_profile(&schema, Some(profile), None) {
        return print_err(as_json, &e.0, r);
    }
    let mut recall = recall_block(&schema);
    recall.insert("version".into(), json!(1));
    recall.insert("enabled".into(), json!(true));
    recall.insert("preset".into(), json!(profile));
    if let Err(e) = write_recall(r, Value::Object(recall)) {
        return print_err(as_json, &e.0, r);
    }
    let payload = json!({"ok": true, "root": paths::s(r), "enabled": true, "preset": profile});
    print(as_json, payload.as_object().unwrap_or(&Obj::new()));
    0
}

pub fn run_disable(m: &Matches) -> i32 {
    let as_json = m.json();
    let r = paths::store_root(m.str("root").as_deref());
    locked(&r, as_json, || disable_locked(&r, as_json))
}

fn disable_locked(r: &Path, as_json: bool) -> i32 {
    let schema = match load_schema(r) {
        Ok(s) => s,
        Err(e) => return print_err(as_json, &e, r),
    };
    if schema_version(Some(&schema)) != "2.0" {
        return print_err(as_json, "SCHEMA 2.0 required", r);
    }
    let mut recall = recall_block(&schema);
    recall.insert("enabled".into(), json!(false));
    let preset = recall.get("preset").cloned().unwrap_or(Value::Null);
    if let Err(e) = write_recall(r, Value::Object(recall)) {
        return print_err(as_json, &e.0, r);
    }
    let payload = json!({"ok": true, "root": paths::s(r), "enabled": false, "preset": preset});
    print(as_json, payload.as_object().unwrap_or(&Obj::new()));
    0
}

/// Deprecated alias of `atlas index build` for the store from --root (removal after 0.14.x).
pub fn run_index_build(m: &Matches) -> i32 {
    super::index::build(m.str("root").as_deref(), None, false, false, m.json(), true)
}

//! Port of `scripts/atlas_cli/core/schema_upgrade.py`: SCHEMA 1.0 -> 2.0
//! upgrade with a store-local compatibility contribution, plus the shared
//! store write lock (`.atlas-upgrade.lock`).

use crate::core::jsonutil::{load_strict, oserror};
use crate::core::overlay::{
    SCHEMA_D, list_overlays, load_overlay, merge_overlays, overlay_path, write_json, write_receipt,
};
use crate::core::pyval;
use crate::core::recall_config::{default_recall_block, schema_version, validate_contribution, validate_store_v2};
use crate::core::schema::{find_contract_path, load_schema};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

pub type Obj = Map<String, Value>;

pub const KNOWN_ROOT_KEYS: [&str; 18] = [
    "schema_version",
    "atlas_id",
    "title",
    "description",
    "structure",
    "compile",
    "templates",
    "types",
    "query",
    "relations",
    "mesh",
    "sources_profile",
    "required_root_fields",
    "recall",
    "bindings",
    "presets",
    "memory",
    "atlas_release",
];
pub const COMPAT_ID: &str = "atlas-compat-v1";
pub const LOCK_NAME: &str = ".atlas-upgrade.lock";
pub const UPGRADE_LOCK_TAG: &str = "schema-upgrade-2.0";
pub const INSTALL_LOCK_TAG: &str = "schema-install";
pub const UNINSTALL_LOCK_TAG: &str = "schema-uninstall";
pub const NEW_LOCK_TAG: &str = "schema-new";
pub const MEMORY_RUNG_LOCK_TAG: &str = "schema-memory-rung";
pub const INIT_FORCE_LOCK_TAG: &str = "init-force";
pub const MEMORY_MIGRATE_LOCK_TAG: &str = "memory-migrate-apply";
pub const RECALL_LOCK_TAG: &str = "recall-config";

#[derive(Clone, Debug, PartialEq)]
pub struct UpgradeError(pub String);

impl std::fmt::Display for UpgradeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreLock {
    pub path: PathBuf,
    pub content: String,
}

/// Create the store's upgrade/install lock exclusively. An error of kind
/// `AlreadyExists` is Python's `FileExistsError` (the lock is held).
pub fn acquire_store_lock(root: &Path, tag: &str) -> std::io::Result<StoreLock> {
    let path = root.join(LOCK_NAME);
    let content = format!("{tag} {}\n", pyval::uuid4_hex());
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&path)?;
    f.write_all(content.as_bytes())?;
    Ok(StoreLock { path, content })
}

/// Remove the lock only if it is still the one this process created.
pub fn release_store_lock(lock: &StoreLock) -> bool {
    match std::fs::read(&lock.path) {
        Ok(b) => match String::from_utf8(b) {
            Ok(t) if t == lock.content => {}
            _ => return false,
        },
        Err(_) => return false,
    }
    let _ = std::fs::remove_file(&lock.path);
    true
}

/// Explain an existing lock. Locks are never reclaimed automatically.
pub fn lock_held_message(root: &Path) -> String {
    let holder = std::fs::read(root.join(LOCK_NAME))
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|t| t.split_whitespace().next().map(str::to_string))
        .unwrap_or_default();
    let what = match holder.as_str() {
        INSTALL_LOCK_TAG => "a schema install is running or was interrupted",
        UPGRADE_LOCK_TAG => "a schema upgrade is running or was interrupted",
        UNINSTALL_LOCK_TAG => "a schema uninstall is running or was interrupted",
        NEW_LOCK_TAG => "a schema new is running or was interrupted",
        MEMORY_RUNG_LOCK_TAG => "a schema memory-rung is running or was interrupted",
        INIT_FORCE_LOCK_TAG => "an init --force is running or was interrupted",
        MEMORY_MIGRATE_LOCK_TAG => "a memory-migrate apply is running or was interrupted",
        RECALL_LOCK_TAG => "a recall activate/disable is running or was interrupted",
        _ => "an Atlas command that writes the contract file or schema.d/ is running or was interrupted",
    };
    format!(
        "{LOCK_NAME} present: {what}; retry when it finishes. Remove the lock only if \
         no Atlas command is running and the contract file and schema.d/ have been checked"
    )
}

pub fn preview(root: &Path) -> Result<Obj, UpgradeError> {
    let schema =
        load_schema(root).map_err(|e| UpgradeError(if e.is_empty() { "missing SCHEMA.json".into() } else { e }))?;
    let version = schema_version(Some(&schema));
    let mut unknown: Vec<String> = schema
        .keys()
        .filter(|k| !KNOWN_ROOT_KEYS.contains(&k.as_str()))
        .cloned()
        .collect();
    unknown.sort();
    let mut notes: Vec<String> = Vec::new();
    if version == "2.0" {
        notes.push("already SCHEMA 2.0".into());
    }
    if !unknown.is_empty() {
        notes.push(format!("unknown root keys block upgrade: {}", unknown.join(", ")));
    }
    let overlay = compat_overlay(&schema);
    let target = target_schema(&schema);
    let mut v2_errs = if unknown.is_empty() {
        validate_store_v2(&Value::Object(target.clone()))
    } else {
        Vec::new()
    };
    if unknown.is_empty() && v2_errs.is_empty() {
        let (merged, critical, _) = merge_overlays(&target, root);
        v2_errs = critical
            .iter()
            .map(|i| {
                format!(
                    "installed overlays: {}: {}: {}",
                    pyval::str_(&i["path"]),
                    pyval::str_(&i["id"]),
                    pyval::str_(&i["msg"])
                )
            })
            .collect();
        v2_errs.extend(
            validate_store_v2(&Value::Object(merged))
                .into_iter()
                .map(|e| format!("installed overlays: {e}")),
        );
        v2_errs.extend(overlay_envelope_errors(root));
    }
    let mut out = Obj::new();
    out.insert(
        "ok".into(),
        json!(version != "2.0" && unknown.is_empty() && v2_errs.is_empty()),
    );
    out.insert("from".into(), json!(version));
    out.insert("to".into(), json!("2.0"));
    out.insert("unknown_keys".into(), json!(unknown));
    out.insert("target_errors".into(), json!(v2_errs));
    out.insert("compat_contribution".into(), json!(COMPAT_ID));
    out.insert("recall_enabled".into(), json!(false));
    out.insert("notes".into(), json!(notes));
    out.insert("overlay".into(), Value::Object(overlay));
    Ok(out)
}

/// Check every installed overlay against contribution-v1, as a 2.0 install would.
fn overlay_envelope_errors(root: &Path) -> Vec<String> {
    let mut errs = Vec::new();
    for cid in list_overlays(root) {
        if cid == COMPAT_ID {
            continue;
        }
        let (ov, err) = load_overlay(root, &cid);
        let Some(ov) = ov else {
            continue;
        };
        if err.is_some() {
            continue;
        }
        let relp = format!("{SCHEMA_D}/{cid}.json");
        for e in validate_contribution(&Value::Object(ov)) {
            errs.push(format!("installed overlays: {relp}: overlay_contribution: {e}"));
        }
    }
    errs
}

/// `_target_schema`.
pub fn target_schema(schema: &Obj) -> Obj {
    let mut target = schema.clone();
    target.insert("schema_version".into(), json!("2.0"));
    match target.get_mut("recall") {
        Some(Value::Object(r)) => {
            r.insert("enabled".into(), json!(false));
        }
        _ => {
            target.insert("recall".into(), default_recall_block());
        }
    }
    target
}

/// Python `list(x)` for a JSON value (`None` when Python would raise).
fn py_list(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::Array(a) => Some(a.clone()),
        Value::String(s) => Some(s.chars().map(|c| json!(c.to_string())).collect()),
        Value::Object(m) => Some(m.keys().map(|k| json!(k)).collect()),
        _ => None,
    }
}

/// `_compat_overlay`.
pub fn compat_overlay(schema: &Obj) -> Obj {
    let empty = Value::Object(Obj::new());
    let compile_cfg = match schema.get("compile") {
        Some(v @ Value::Object(_)) => v,
        _ => &empty,
    };
    let page_contract = compile_cfg.get("page_contract");
    let by_type: Option<&Value> = match schema.get("templates") {
        Some(Value::Object(t)) => match t.get("by_type") {
            Some(b) if pyval::truthy(b) => Some(b),
            _ => Some(&empty),
        },
        _ => Some(&empty),
    };
    let mut bindings = Obj::new();
    if let Some(Value::Object(pc)) = page_contract
        && !pc.is_empty()
    {
        bindings.insert(
            "page-contract".into(),
            json!({"kind": "page_contract", "predicate": Value::Object(pc.clone())}),
        );
    }
    if let Some(Value::Object(bt)) = by_type {
        for (tname, block) in bt {
            let Value::Object(block) = block else {
                continue;
            };
            let fm = block
                .get("frontmatter")
                .and_then(Value::as_object)
                .and_then(|f| f.get("required"))
                .filter(|v| pyval::truthy(v));
            if let Some(fm) = fm
                && let Some(list) = py_list(fm)
            {
                bindings.insert(
                    format!("type-{tname}"),
                    json!({
                        "kind": "page_contract",
                        "applies_to": {"types": [tname]},
                        "predicate": {"required": list},
                    }),
                );
            }
        }
    }
    let mut out = Obj::new();
    out.insert("contribution_id".into(), json!(COMPAT_ID));
    out.insert("claimed_folders".into(), json!([]));
    out.insert("bindings".into(), Value::Object(bindings));
    out.insert("presets".into(), json!({}));
    out
}

fn blocked(pre: &Obj) -> UpgradeError {
    let pick = |k: &str| -> Option<Vec<String>> {
        match pre.get(k) {
            Some(Value::Array(a)) if !a.is_empty() => Some(a.iter().map(pyval::str_).collect()),
            _ => None,
        }
    };
    let parts = pick("notes")
        .or_else(|| pick("target_errors"))
        .unwrap_or_else(|| vec!["upgrade blocked".into()]);
    UpgradeError(parts.join("; "))
}

pub fn apply(root: &Path) -> Result<Obj, UpgradeError> {
    let pre = preview(root)?;
    if pre["ok"] != json!(true) {
        return Err(blocked(&pre));
    }
    let lock = match acquire_store_lock(root, UPGRADE_LOCK_TAG) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(UpgradeError(lock_held_message(root)));
        }
        Err(e) => return Err(UpgradeError(oserror(&e, &root.join(LOCK_NAME)))),
    };
    let pre = match preview(root) {
        Ok(p) => p,
        Err(e) => {
            release_store_lock(&lock);
            return Err(e);
        }
    };
    if pre["ok"] != json!(true) {
        release_store_lock(&lock);
        return Err(blocked(&pre));
    }
    // On any failure from here the lock is left: a partial upgrade needs an
    // operator to check the store.
    let schema = load_schema(root).map_err(|e| {
        UpgradeError(if e.is_empty() {
            "missing SCHEMA.json or CONTRACT.json".into()
        } else {
            e
        })
    })?;
    let contract_path = find_contract_path(root).map_err(|e| {
        UpgradeError(if e.is_empty() {
            "missing SCHEMA.json or CONTRACT.json".into()
        } else {
            e
        })
    })?;
    let live = load_strict(&contract_path).map_err(|e| UpgradeError(e.to_string()))?;
    let cname = contract_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !pyval::eq(&live, &Value::Object(schema.clone())) {
        return Err(UpgradeError(format!("{cname} is not strict JSON")));
    }
    let target = target_schema(&schema);
    let overlay = compat_overlay(&schema);
    let dest = overlay_path(root, COMPAT_ID);
    let io = |e: std::io::Error, p: &Path| UpgradeError(oserror(&e, p));
    if let Some(parent) = dest.parent() {
        match std::fs::create_dir(parent) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && parent.is_dir() => {}
            Err(e) => return Err(io(e, parent)),
        }
    }
    write_json(&dest, &Value::Object(overlay)).map_err(|e| io(e, &dest))?;
    write_receipt(
        root,
        COMPAT_ID,
        &[
            format!("{SCHEMA_D}/{COMPAT_ID}.json"),
            format!("{SCHEMA_D}/{COMPAT_ID}.receipt.json"),
        ],
        Some(&[]),
    )
    .map_err(|e| io(e, root))?;
    let mut tmp_name = contract_path.clone().into_os_string();
    tmp_name.push(".upgrade");
    let tmp = PathBuf::from(tmp_name);
    std::fs::write(&tmp, crate::pyjson::dumps2(&Value::Object(target)) + "\n").map_err(|e| io(e, &tmp))?;
    std::fs::rename(&tmp, &contract_path).map_err(|e| io(e, &tmp))?;
    release_store_lock(&lock);
    let mut out = Obj::new();
    out.insert("ok".into(), json!(true));
    out.insert("from".into(), pre["from"].clone());
    out.insert("to".into(), json!("2.0"));
    out.insert("compat_contribution".into(), json!(COMPAT_ID));
    out.insert("recall_enabled".into(), json!(false));
    out.insert("schema".into(), json!(cname));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_exclusive_and_owned() {
        let root = pyval::test_dir("schema_upgrade_lock");
        let lock = acquire_store_lock(&root, NEW_LOCK_TAG).unwrap();
        let again = acquire_store_lock(&root, NEW_LOCK_TAG).unwrap_err();
        assert_eq!(again.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(lock_held_message(&root).contains("a schema new is running"));
        let other = StoreLock {
            path: lock.path.clone(),
            content: "x\n".into(),
        };
        assert!(!release_store_lock(&other));
        assert!(release_store_lock(&lock));
        assert!(!lock.path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compat_overlay_and_target() {
        let schema = json!({
            "schema_version": "1.0",
            "recall": {"enabled": true, "x": 1},
            "compile": {"page_contract": {"required": ["title"]}},
            "templates": {"by_type": {"note": {"frontmatter": {"required": ["a", "b"]}}, "bad": 1}},
        });
        let ov = compat_overlay(schema.as_object().unwrap());
        assert_eq!(
            Value::Object(ov),
            json!({"contribution_id": COMPAT_ID, "claimed_folders": [], "bindings": {
                "page-contract": {"kind": "page_contract", "predicate": {"required": ["title"]}},
                "type-note": {"kind": "page_contract", "applies_to": {"types": ["note"]}, "predicate": {"required": ["a", "b"]}},
            }, "presets": {}})
        );
        let t = target_schema(schema.as_object().unwrap());
        assert_eq!(t["recall"], json!({"enabled": false, "x": 1}));
        assert_eq!(t["schema_version"], "2.0");
    }
}

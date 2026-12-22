//! Port of `scripts/atlas_cli/core/mesh.py`: discover and consolidate partial
//! mesh fragments into `mesh.json`.

use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

use super::meshfile::{py_repr, py_str, py_value_eq, truthy};
use super::paths::{resolve, s};

pub const ACCESS_ENUM: [&str; 2] = ["read", "read/write"];
pub const REQUIRED_ENTRY: [&str; 3] = ["id", "root", "access"];

fn load_json(path: &Path) -> (Option<Value>, Option<String>) {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => return (None, Some(super::jsonutil::oserror(&e, path))),
    };
    let text = match std::str::from_utf8(&bytes) {
        Ok(t) => t,
        // Python lets UnicodeDecodeError propagate here; report it like a bad file.
        Err(e) => return (None, Some(super::meshfile::unicode_error(&bytes, &e))),
    };
    match super::jsonutil::loads(text) {
        Ok(v) => (Some(v), None),
        Err(e) => (None, Some(format!("invalid JSON: {}", e.0))),
    }
}

/// `Path.rglob("*.json")` (Python 3.13: symlinked directories are not followed).
fn rglob_json(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".json") {
            out.push(p.clone());
        }
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            rglob_json(&p, out);
        }
    }
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Find partial mesh fragment files under the Atlas root.
pub fn discover_fragments(root: &Path) -> Vec<PathBuf> {
    let names = ["mesh.fragment.json", "mesh.partial.json", "mesh-fragment.json"];
    let mut all = Vec::new();
    rglob_json(root, &mut all);
    all.sort();
    let mut found: Vec<PathBuf> = Vec::new();
    for p in all {
        let name = name_of(&p);
        if names.contains(&name.as_str()) || name.ends_with(".mesh.fragment.json") {
            found.push(p.clone());
        }
        let Ok(rel) = p.strip_prefix(root) else { continue };
        let parts: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if parts.len() >= 2
            && parts[0] == "mesh"
            && (parts[1] == "fragments" || parts[1] == "partial")
            && p.extension().is_some_and(|e| e == "json")
            && name != "mesh.json"
        {
            found.push(p.clone());
        }
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut out = Vec::new();
    for p in found {
        let rp = resolve(&p);
        if !seen.contains(&rp) {
            seen.push(rp);
            out.push(p);
        }
    }
    out
}

fn entries_from_doc(data: &Value, source: &str) -> (Vec<Map<String, Value>>, Vec<String>) {
    let mut errs = Vec::new();
    let mut entries = Vec::new();
    let raw: Value = match data {
        Value::Object(d) => {
            let pick = ["atlases", "entries", "mesh"]
                .iter()
                .map(|k| d.get(*k))
                .find(|v| v.is_some_and(truthy))
                .flatten()
                .cloned()
                // `a or b or c` yields the last operand when all are falsy.
                .or_else(|| d.get("mesh").cloned());
            match pick {
                Some(Value::Null) | None if d.contains_key("id") => Value::Array(vec![data.clone()]),
                Some(Value::Null) | None => {
                    errs.push(format!("{source}: no atlases/entries list"));
                    return (entries, errs);
                }
                Some(v) => v,
            }
        }
        Value::Array(_) => data.clone(),
        _ => {
            errs.push(format!("{source}: root must be object or array"));
            return (entries, errs);
        }
    };
    let Value::Array(items) = raw else {
        errs.push(format!("{source}: atlases must be a list"));
        return (entries, errs);
    };
    for (i, item) in items.iter().enumerate() {
        let Value::Object(o) = item else {
            errs.push(format!("{source}[{i}]: entry must be object"));
            continue;
        };
        let mut e = o.clone();
        e.insert("_source".into(), Value::String(source.into()));
        entries.push(e);
    }
    (entries, errs)
}

/// `str(d.get(key) or "").strip()`.
fn field(entry: &Map<String, Value>, key: &str) -> String {
    match entry.get(key) {
        Some(v) if truthy(v) => py_str(v).trim().to_string(),
        _ => String::new(),
    }
}

pub fn validate_entry(entry: &Map<String, Value>, source: &str) -> Vec<String> {
    let mut errs = Vec::new();
    for key in REQUIRED_ENTRY {
        if field(entry, key).is_empty() {
            errs.push(format!("{source}: missing required field '{key}'"));
        }
    }
    let access = field(entry, "access");
    if !access.is_empty() && !ACCESS_ENUM.contains(&access.as_str()) {
        errs.push(format!(
            "{source}: invalid access '{access}' (expected read | read/write)"
        ));
    }
    if let Some(c) = entry.get("contribution")
        && !c.is_null()
        && !c.is_object()
    {
        errs.push(format!("{source}: contribution must be an object"));
    }
    errs
}

fn rel_str(p: &Path, root: &Path) -> String {
    s(p.strip_prefix(root).unwrap_or(p)).replace('\\', "/")
}

fn empty_like(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(t) => t.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// Merge all partial fragments; returns `ok, critical[], warnings[], mesh, written, ...`.
///
/// When `write` is false (dry-run), `mesh.json` is never written and
/// `written` is always null.
pub fn consolidate(root: &Path, write: bool) -> std::io::Result<Value> {
    let mut critical: Vec<Value> = Vec::new();
    let warnings: Vec<Value> = Vec::new();
    let fragments = discover_fragments(root);

    if fragments.is_empty() {
        return Ok(json!({
            "ok": true,
            "critical": [],
            "warnings": [],
            "mesh": null,
            "written": null,
            "fragment_count": 0,
            "note": "no mesh fragments found — mesh step skipped",
        }));
    }

    let mut all_entries: Vec<Map<String, Value>> = Vec::new();
    for fp in &fragments {
        let rel = rel_str(fp, root);
        let (data, err) = load_json(fp);
        if let Some(err) = err.filter(|e| !e.is_empty()) {
            critical.push(json!({"id": "mesh_fragment", "path": rel, "msg": err}));
            continue;
        }
        let (entries, errs) = entries_from_doc(&data.unwrap_or(Value::Null), &rel);
        for e in errs {
            critical.push(json!({"id": "mesh_fragment", "path": rel, "msg": e}));
        }
        for ent in entries {
            for ve in validate_entry(&ent, &rel) {
                critical.push(json!({"id": "mesh_schema", "path": rel, "msg": ve}));
            }
            all_entries.push(ent);
        }
    }

    let mut by_id: Vec<(String, Map<String, Value>)> = Vec::new();
    for ent in all_entries {
        let eid = field(&ent, "id");
        if eid.is_empty() {
            continue;
        }
        let Some(idx) = by_id.iter().position(|(k, _)| *k == eid) else {
            by_id.push((eid, ent));
            continue;
        };
        let prev = &mut by_id[idx].1;
        let src = |m: &Map<String, Value>| super::meshfile::py_str_opt(m.get("_source"));
        for f in ["root", "access"] {
            let a = field(prev, f);
            let b = field(&ent, f);
            if !a.is_empty() && !b.is_empty() && a != b {
                critical.push(json!({
                    "id": "mesh_conflict",
                    "path": eid,
                    "msg": format!(
                        "conflict on '{f}': {} has {}, {} has {}",
                        src(prev),
                        py_repr(&Value::String(a)),
                        src(&ent),
                        py_repr(&Value::String(b))
                    ),
                }));
            }
        }
        if let (Some(ca @ Value::Object(_)), Some(cb @ Value::Object(_))) =
            (prev.get("contribution"), ent.get("contribution"))
            && !py_value_eq(ca, cb)
        {
            critical.push(json!({
                "id": "mesh_conflict",
                "path": eid,
                "msg": format!("conflict on contribution between {} and {}", src(prev), src(&ent)),
            }));
        }
        for (k, v) in &ent {
            if k == "_source" {
                continue;
            }
            if prev.get(k).is_none_or(empty_like) {
                prev.insert(k.clone(), v.clone());
            }
        }
    }

    if !critical.is_empty() {
        return Ok(json!({
            "ok": false,
            "critical": critical,
            "warnings": warnings,
            "mesh": null,
            "written": null,
            "fragment_count": fragments.len(),
        }));
    }

    by_id.sort_by(|a, b| a.0.cmp(&b.0));
    let atlases: Vec<Value> = by_id
        .iter()
        .map(|(_, ent)| {
            Value::Object(
                ent.iter()
                    .filter(|(k, _)| !k.starts_with('_'))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            )
        })
        .collect();
    let atlas_count = atlases.len();
    let mesh = json!({
        "schema_version": "1.0",
        "atlases": atlases,
        "consolidated_from": fragments.iter().map(|p| rel_str(p, root)).collect::<Vec<_>>(),
    });

    let mut written: Option<&str> = None;
    if write {
        std::fs::write(root.join("mesh.json"), crate::pyjson::dumps2(&mesh) + "\n")?;
        written = Some("mesh.json");
    }

    Ok(json!({
        "ok": true,
        "critical": [],
        "warnings": warnings,
        "mesh": mesh,
        "written": written,
        "fragment_count": fragments.len(),
        "atlas_count": atlas_count,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn consolidate_matches_python() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("mesh-consolidate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        w(
            &root,
            "mesh/fragments/one.json",
            r#"{"atlases":[{"id":"b","root":"r1","access":"read"},{"id":"a","root":"x","access":"write"}]}"#,
        );
        w(
            &root,
            "sub/mesh.fragment.json",
            r#"[{"id":"b","root":"r2","access":"read","contribution":{"type":"t"}}, 5]"#,
        );
        w(
            &root,
            "sub/x.mesh.fragment.json",
            r#"{"id":"c","root":"rc","access":"read/write","extra":[]}"#,
        );
        w(&root, "mesh/fragments/bad.json", "{bad\n");
        let dump = |v: Value| crate::pyjson::dumps(&v);
        assert_eq!(
            dump(consolidate(&root, false).unwrap()),
            r#"{"ok": false, "critical": [{"id": "mesh_fragment", "path": "mesh/fragments/bad.json", "msg": "invalid JSON: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"}, {"id": "mesh_schema", "path": "mesh/fragments/one.json", "msg": "mesh/fragments/one.json: invalid access 'write' (expected read | read/write)"}, {"id": "mesh_fragment", "path": "sub/mesh.fragment.json", "msg": "sub/mesh.fragment.json[1]: entry must be object"}, {"id": "mesh_conflict", "path": "b", "msg": "conflict on 'root': mesh/fragments/one.json has 'r1', sub/mesh.fragment.json has 'r2'"}], "warnings": [], "mesh": null, "written": null, "fragment_count": 4}"#
        );
        std::fs::remove_file(root.join("mesh/fragments/bad.json")).unwrap();
        w(
            &root,
            "sub/mesh.fragment.json",
            r#"[{"id":"b","root":"r1","access":"read","contribution":{"type":"t"}}]"#,
        );
        w(
            &root,
            "mesh/fragments/one.json",
            r#"{"atlases":[{"id":"b","root":"r1","access":"read", "note": ""},{"id":"a","root":"x","access":"read"}]}"#,
        );
        assert_eq!(
            dump(consolidate(&root, false).unwrap()),
            r#"{"ok": true, "critical": [], "warnings": [], "mesh": {"schema_version": "1.0", "atlases": [{"id": "a", "root": "x", "access": "read"}, {"id": "b", "root": "r1", "access": "read", "note": "", "contribution": {"type": "t"}}, {"id": "c", "root": "rc", "access": "read/write", "extra": []}], "consolidated_from": ["mesh/fragments/one.json", "sub/mesh.fragment.json", "sub/x.mesh.fragment.json"]}, "written": null, "fragment_count": 3, "atlas_count": 3}"#
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

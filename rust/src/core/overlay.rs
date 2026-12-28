//! Port of `scripts/atlas_cli/core/overlay.py`.

use crate::core::paths::{is_symlink_entry, note_skipped_symlink, regular_dir, regular_file, skipping_symlinks};
use crate::core::pyval::{self, strip};
use crate::pyjson::py_repr_str;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub const SCHEMA_D: &str = "schema.d";
static KEBAB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$").unwrap());
pub const META_KEYS: [&str; 2] = ["contribution_id", "claimed_folders"];
pub const FORBIDDEN_CORE: [&str; 11] = [
    "schema_version",
    "atlas_id",
    "title",
    "description",
    "structure",
    "compile",
    "query",
    "mesh",
    "sources_profile",
    "recall",
    "memory",
];
pub const CONTRIB_MERGE: [&str; 2] = ["bindings", "presets"];
const EXTRA_RESERVED: [&str; 5] = [
    "templates",
    "types",
    "relations",
    "required_root_fields",
    "atlas_release",
];
pub const ALLOW_UNION: [&str; 1] = ["types"];
pub const RESERVED_CORE_TYPES: [&str; 11] = [
    "experience",
    "decision",
    "work",
    "document",
    "protostar",
    "lesson",
    "recipe",
    "memory",
    "gist",
    "frame",
    "schema",
];

pub type Obj = Map<String, Value>;

pub fn is_reserved_root_key(key: &str) -> bool {
    META_KEYS.contains(&key)
        || FORBIDDEN_CORE.contains(&key)
        || CONTRIB_MERGE.contains(&key)
        || EXTRA_RESERVED.contains(&key)
}

/// Python `re.match(r"...$")`: `$` also matches before one trailing newline.
fn kebab(s: &str) -> bool {
    KEBAB.is_match(s.strip_suffix('\n').unwrap_or(s))
}

/// The one package-metadata slot a contribution may carry, or `None`.
pub fn extension_key(cid: &str) -> Option<String> {
    let cid = strip(cid);
    if validate_id(cid).is_some() {
        return None;
    }
    let key = cid.replace('-', "_");
    if is_reserved_root_key(&key) {
        return None;
    }
    Some(key)
}

pub fn overlay_dir(root: &Path) -> PathBuf {
    root.join(SCHEMA_D)
}

pub fn overlay_path(root: &Path, cid: &str) -> PathBuf {
    overlay_dir(root).join(format!("{cid}.json"))
}

pub fn receipt_path(root: &Path, cid: &str) -> PathBuf {
    overlay_dir(root).join(format!("{cid}.receipt.json"))
}

pub fn validate_id(cid: &str) -> Option<String> {
    if !kebab(cid) {
        return Some(format!("contribution id must be kebab-case (got {})", py_repr_str(cid)));
    }
    None
}

pub fn validate_type_name(tname: &str) -> Option<String> {
    if !kebab(tname) {
        return Some(format!(
            "type name must be kebab-case with no path separators (got {})",
            py_repr_str(tname)
        ));
    }
    None
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `_read_json`: `(data, error)`; both `None` when mesh scope skipped a symlink.
fn read_json(path: &Path) -> (Option<Obj>, Option<String>) {
    if skipping_symlinks() && is_symlink_entry(path) {
        note_skipped_symlink(path, "overlay");
        return (None, None);
    }
    let name = name_of(path);
    if !path.is_file() {
        return (None, Some(format!("missing {name}")));
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => return (None, Some(crate::core::jsonutil::oserror(&e, path))),
    };
    match crate::core::jsonutil::loads(&text) {
        Err(e) => (None, Some(format!("invalid JSON in {name}: {}", e.0))),
        Ok(Value::Object(m)) => (Some(m), None),
        Ok(_) => (None, Some(format!("{name} must be a JSON object"))),
    }
}

fn mesh_overlay_files(directory: &Path) -> Vec<PathBuf> {
    if is_symlink_entry(directory) {
        note_skipped_symlink(directory, "schema.d");
        return Vec::new();
    }
    if !regular_dir(directory) {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        if !name.ends_with(".json") || name.ends_with(".receipt.json") {
            continue;
        }
        let path = directory.join(&name);
        if is_symlink_entry(&path) {
            note_skipped_symlink(&path, "overlay");
            continue;
        }
        if regular_file(&path) {
            out.push(path);
        }
    }
    out
}

/// Overlay files `merge_overlays` reads, in order (receipts excluded).
pub fn overlay_files(root: &Path) -> Vec<PathBuf> {
    let d = overlay_dir(root);
    if skipping_symlinks() {
        return mesh_overlay_files(&d);
    }
    if !d.is_dir() {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(&d) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".json") && !n.ends_with(".receipt.json"))
        .collect();
    names.sort();
    names.into_iter().map(|n| d.join(n)).collect()
}

/// Python `PurePath.stem`.
pub fn py_stem(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => name[..i].to_string(),
        _ => name.to_string(),
    }
}

pub fn list_overlays(root: &Path) -> Vec<String> {
    overlay_files(root).iter().map(|p| py_stem(&name_of(p))).collect()
}

pub fn load_overlay(root: &Path, cid: &str) -> (Option<Obj>, Option<String>) {
    read_json(&overlay_path(root, cid))
}

pub fn load_receipt(root: &Path, cid: &str) -> (Option<Obj>, Option<String>) {
    read_json(&receipt_path(root, cid))
}

/// `required_fingerprint(overlay)`: type -> sorted unique required keys.
pub fn required_fingerprint(overlay: &Obj) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    let Ok(by_type) = overlay_by_type(overlay) else {
        return out;
    };
    for (tname, block) in &by_type {
        let Some(block) = block.as_object() else {
            continue;
        };
        let req = block
            .get("frontmatter")
            .and_then(Value::as_object)
            .and_then(|fm| fm.get("required"))
            .and_then(Value::as_array);
        let mut names: Vec<String> = Vec::new();
        let mut seen = BTreeSet::new();
        for x in req.into_iter().flatten() {
            if x.is_object() || x.is_array() {
                continue;
            }
            let s = strip(&pyval::str_(x)).to_string();
            if !s.is_empty() && seen.insert(s.clone()) {
                names.push(s);
            }
        }
        names.sort();
        out.insert(tname.clone(), names);
    }
    out
}

/// `overlay_by_type(overlay)`: `Ok(by_type)` or `Err(message)`.
pub fn overlay_by_type(overlay: &Obj) -> Result<Obj, String> {
    let tmpl = match overlay.get("templates") {
        None | Some(Value::Null) => return Ok(Obj::new()),
        Some(Value::Object(t)) => t,
        Some(_) => return Err("templates must be an object".into()),
    };
    if !tmpl.contains_key("by_type") {
        return Ok(Obj::new());
    }
    match tmpl.get("by_type") {
        Some(Value::Object(by)) => Ok(by.clone()),
        _ => Err("templates.by_type must be an object".into()),
    }
}

pub fn added_types(overlay: &Obj) -> Vec<String> {
    required_fingerprint(overlay).into_keys().collect()
}

/// `json.dumps(data, indent=2) + "\n"` written to `path` (parents created).
pub fn write_json(path: &Path, data: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, crate::pyjson::dumps2(data) + "\n")
}

pub fn write_receipt(root: &Path, cid: &str, written: &[String], types: Option<&[String]>) -> std::io::Result<PathBuf> {
    let w: BTreeSet<&String> = written.iter().collect();
    let mut payload = Obj::new();
    payload.insert("id".into(), json!(cid));
    payload.insert("written".into(), json!(w));
    if let Some(t) = types.filter(|t| !t.is_empty()) {
        let t: BTreeSet<&String> = t.iter().collect();
        payload.insert("added_types".into(), json!(t));
    }
    let dest = receipt_path(root, cid);
    write_json(&dest, &Value::Object(payload))?;
    Ok(dest)
}

pub fn issue(iid: &str, path: &str, msg: &str) -> Value {
    json!({"id": iid, "path": path, "msg": msg, "severity": "critical"})
}

/// Store-relative POSIX path with no `..` or absolute form. `None` if unsafe.
pub fn normalize_rel_path(wp: &str) -> Option<String> {
    let replaced = wp.replace('\\', "/");
    let raw = strip(&replaced);
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.starts_with('~')
        || raw.split('/').next().unwrap_or("").contains(':')
    {
        return None;
    }
    let mut parts = Vec::new();
    for p in raw.split('/') {
        if p.is_empty() || p == "." {
            continue;
        }
        if p == ".." {
            return None;
        }
        parts.push(p);
    }
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

pub fn resolve_under_root(root: &Path, wp: &str) -> Option<PathBuf> {
    let relp = normalize_rel_path(wp)?;
    let cand = crate::core::paths::resolve(&root.join(relp));
    if cand.starts_with(crate::core::paths::resolve(root)) {
        Some(cand)
    } else {
        None
    }
}

/// claimed_folders are prefixes. `foo/bar` allows `foo/bar` and `foo/bar/...`.
pub fn claimed_allows(claimed: &[String], wp: &str) -> bool {
    let Some(relp) = normalize_rel_path(wp) else {
        return false;
    };
    if relp == SCHEMA_D || relp.starts_with(&format!("{SCHEMA_D}/")) {
        return true;
    }
    if relp == "templates" || relp.starts_with("templates/") {
        return true;
    }
    for c in claimed {
        let Some(prefix) = normalize_rel_path(c) else {
            continue;
        };
        if relp == prefix || relp.starts_with(&format!("{prefix}/")) {
            return true;
        }
    }
    false
}

/// `merged.setdefault(key, {})` returning it if it is an object (or replacing a
/// non-object with `{}` when `replace` is set).
fn setdefault_obj<'a>(m: &'a mut Obj, key: &str, replace: bool) -> Option<&'a mut Obj> {
    let entry = m.entry(key.to_string()).or_insert_with(|| Value::Object(Obj::new()));
    if !entry.is_object() {
        if !replace {
            return None;
        }
        *entry = Value::Object(Obj::new());
    }
    entry.as_object_mut()
}

/// Return `(effective_schema, critical, warnings)`. Core is not mutated.
pub fn merge_overlays(core: &Obj, root: &Path) -> (Obj, Vec<Value>, Vec<Value>) {
    let mut merged = core.clone();
    let mut critical: Vec<Value> = Vec::new();
    let warnings: Vec<Value> = Vec::new();
    let mut extra_owners: HashMap<String, String> = HashMap::new();
    setdefault_obj(&mut merged, "templates", true);
    let live: Vec<String> = core
        .get("templates")
        .and_then(Value::as_object)
        .and_then(|t| t.get("by_type"))
        .and_then(Value::as_object)
        .map(|b| b.keys().cloned().collect())
        .unwrap_or_default();
    let is_core_type = |t: &str| RESERVED_CORE_TYPES.contains(&t) || live.iter().any(|x| x == t);
    let host_v2 = strip(&pyval::str_or_empty(core.get("schema_version"))) == "2.0";

    for cid in list_overlays(root) {
        let (ov, err) = load_overlay(root, &cid);
        let relp = format!("{SCHEMA_D}/{cid}.json");
        let ov = match (ov, err) {
            (Some(ov), None) => ov,
            (_, err) => {
                critical.push(issue(
                    "overlay_json",
                    &relp,
                    err.as_deref().unwrap_or("unreadable overlay"),
                ));
                continue;
            }
        };
        if let Some(id_err) = validate_id(&cid) {
            critical.push(issue("overlay_id", &relp, &id_err));
            continue;
        }
        let oid = match ov.get("contribution_id") {
            Some(v) if pyval::truthy(v) => strip(&pyval::str_(v)).to_string(),
            _ => strip(&cid).to_string(),
        };
        if oid != cid {
            critical.push(issue(
                "overlay_id",
                &relp,
                &format!("contribution_id {} does not match filename {cid}", py_repr_str(&oid)),
            ));
            continue;
        }
        if let Some(claimed) = ov.get("claimed_folders")
            && pyval::truthy(claimed)
            && !claimed.is_array()
        {
            critical.push(issue("overlay_claimed", &relp, "claimed_folders must be a list"));
        }

        let ext_key = extension_key(&cid);
        for (key, val) in &ov {
            let key = key.as_str();
            if META_KEYS.contains(&key) {
                continue;
            }
            if ext_key.as_deref() == Some(key) && !core.contains_key(key) {
                if val.is_object() {
                    if let Some(owner) = extra_owners.get(key)
                        && !owner.is_empty()
                        && *owner != cid
                    {
                        critical.push(issue(
                            "overlay_key_clash",
                            &relp,
                            &format!("two overlays claim extra key '{key}' ({owner} and {cid})"),
                        ));
                        continue;
                    }
                    extra_owners.insert(key.to_string(), cid.clone());
                    continue;
                }
                if host_v2 {
                    critical.push(issue(
                        "overlay_extension",
                        &relp,
                        &format!("extension metadata '{key}' must be an object"),
                    ));
                    continue;
                }
            }
            if FORBIDDEN_CORE.contains(&key) {
                critical.push(issue(
                    "overlay_core_clash",
                    &relp,
                    &format!("overlay must not set core key '{key}'"),
                ));
                continue;
            }
            if key == "templates" {
                let Some(valo) = val.as_object() else {
                    critical.push(issue("overlay_templates", &relp, "templates must be an object"));
                    continue;
                };
                if valo.contains_key("by_type") && !valo.get("by_type").is_some_and(Value::is_object) {
                    critical.push(issue("overlay_templates", &relp, "templates.by_type must be an object"));
                    continue;
                }
                let add_by = valo
                    .get("by_type")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let dest_t = setdefault_obj(&mut merged, "templates", true).unwrap();
                let dest_by = setdefault_obj(dest_t, "by_type", true).unwrap();
                for (tname, block) in &add_by {
                    if let Some(t_err) = validate_type_name(tname) {
                        critical.push(issue("overlay_type_name", &relp, &t_err));
                        continue;
                    }
                    if !block.is_object() {
                        critical.push(issue(
                            "overlay_templates",
                            &relp,
                            &format!("templates.by_type.{tname} must be an object"),
                        ));
                        continue;
                    }
                    if is_core_type(tname) {
                        critical.push(issue(
                            "overlay_core_type",
                            &relp,
                            &format!("overlay must not mutate core type '{tname}'"),
                        ));
                        continue;
                    }
                    if let Some(existing) = dest_by.get(tname)
                        && !pyval::eq(existing, block)
                    {
                        critical.push(issue(
                            "overlay_key_clash",
                            &relp,
                            &format!("two overlays both define type '{tname}'"),
                        ));
                        continue;
                    }
                    dest_by.insert(tname.clone(), block.clone());
                }
                continue;
            }
            if CONTRIB_MERGE.contains(&key) {
                let Some(valo) = val.as_object() else {
                    critical.push(issue("overlay_bindings", &relp, &format!("{key} must be an object")));
                    continue;
                };
                let Some(dest) = setdefault_obj(&mut merged, key, false) else {
                    critical.push(issue(
                        "overlay_bindings",
                        &relp,
                        &format!("host {key} must be an object"),
                    ));
                    continue;
                };
                for (raw_name, body) in valo {
                    let mut qn = raw_name.clone();
                    if !qn.contains(':') {
                        qn = format!("{cid}:{qn}");
                    } else if !qn.starts_with(&format!("{cid}:")) {
                        critical.push(issue(
                            "overlay_namespace",
                            &relp,
                            &format!("{key} '{qn}' must be in contribution namespace '{cid}:'"),
                        ));
                        continue;
                    }
                    if let Some(existing) = dest.get(&qn)
                        && !pyval::eq(existing, body)
                    {
                        critical.push(issue(
                            "overlay_key_clash",
                            &relp,
                            &format!("two overlays both define {key} '{qn}'"),
                        ));
                        continue;
                    }
                    dest.insert(qn, body.clone());
                }
                continue;
            }
            if ALLOW_UNION.contains(&key)
                && let Some(valo) = val.as_object()
                && let Some(Value::Object(dest)) = merged.get_mut(key)
            {
                for (sub, sval) in valo {
                    if (sub == "recommended" || sub == "unconstrained")
                        && let Some(slist) = sval.as_array()
                    {
                        let existing: Vec<Value> = match dest.get(sub) {
                            Some(Value::Array(a)) => a.clone(),
                            _ => Vec::new(),
                        };
                        let mut merged_list: Vec<Value> = Vec::new();
                        let mut seen_t = BTreeSet::new();
                        for x in existing.iter().chain(slist) {
                            if x.is_object() || x.is_array() {
                                continue;
                            }
                            let s = strip(&pyval::str_(x)).to_string();
                            if !s.is_empty() && seen_t.insert(s.clone()) {
                                merged_list.push(Value::String(s));
                            }
                        }
                        dest.insert(sub.clone(), Value::Array(merged_list));
                    } else if dest.get(sub).is_some_and(|d| !pyval::eq(d, sval)) {
                        critical.push(issue(
                            "overlay_key_clash",
                            &relp,
                            &format!("two overlays clash on types.{sub}"),
                        ));
                    } else {
                        dest.insert(sub.clone(), sval.clone());
                    }
                }
                continue;
            }
            if core.contains_key(key) {
                critical.push(issue(
                    "overlay_core_clash",
                    &relp,
                    &format!("overlay must not set core key '{key}'"),
                ));
                continue;
            }
            if let Some(owner) = extra_owners.get(key)
                && !owner.is_empty()
                && *owner != cid
            {
                critical.push(issue(
                    "overlay_key_clash",
                    &relp,
                    &format!("two overlays claim extra key '{key}' ({owner} and {cid})"),
                ));
                continue;
            }
            extra_owners.insert(key.to_string(), cid.clone());
            merged.insert(key.to_string(), val.clone());
        }
    }
    (merged, critical, warnings)
}

/// Critical if a receipt lists a write outside schema.d and claimed prefixes.
pub fn receipt_issues(root: &Path) -> Vec<Value> {
    let mut issues = Vec::new();
    for cid in list_overlays(root) {
        let (rec, rec_err) = load_receipt(root, &cid);
        let relp = format!("{SCHEMA_D}/{cid}.receipt.json");
        let Some(rec) = rec else {
            issues.push(issue(
                "overlay_receipt",
                &relp,
                rec_err.as_deref().unwrap_or("missing receipt for installed overlay"),
            ));
            continue;
        };
        let written = match rec.get("written") {
            Some(v) if pyval::truthy(v) => match v.as_array() {
                Some(a) => a.clone(),
                None => {
                    issues.push(issue("overlay_receipt", &relp, "written must be a list"));
                    continue;
                }
            },
            _ => Vec::new(),
        };
        let (ov, _) = load_overlay(root, &cid);
        let mut claimed: Vec<String> = Vec::new();
        if let Some(ov) = ov.filter(|o| !o.is_empty())
            && let Some(Value::Array(cf)) = ov.get("claimed_folders")
        {
            for x in cf {
                let sx = pyval::str_(x);
                if !strip(&sx).is_empty() {
                    claimed.push(strip(&sx).trim_matches('/').to_string());
                }
            }
        }
        for raw in &written {
            let raw_s = pyval::str_(raw);
            let Some(wp) = normalize_rel_path(&raw_s) else {
                issues.push(issue(
                    "overlay_undeclared_root",
                    &raw_s,
                    &format!("overlay {cid} receipt path escapes the store or is not relative"),
                ));
                continue;
            };
            if claimed_allows(&claimed, &wp) {
                continue;
            }
            issues.push(issue(
                "overlay_undeclared_root",
                &wp,
                &format!("overlay {cid} receipt lists undeclared path (not claimed prefix, not {SCHEMA_D}/)"),
            ));
        }
    }
    issues
}

/// Always empty (orphans are handled at uninstall); still reads receipts and
/// overlays like Python so mesh-scope symlink notes match.
pub fn orphan_type_warnings(root: &Path, _pages_types: &BTreeSet<String>, _effective: &Obj) -> Vec<Value> {
    for cid in list_overlays(root) {
        let _ = load_receipt(root, &cid);
        let _ = load_overlay(root, &cid);
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_overlays_merges_and_reports_clashes() {
        let dir = crate::core::pyval::test_dir("overlay");
        let d = dir.join(SCHEMA_D);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("a-pack.json"),
            r#"{"contribution_id":"a-pack","templates":{"by_type":{"task":{"frontmatter":{"required":["b","a","b"]}},"gist":{}}},
                "bindings":{"x":1,"other:y":2},"types":{"recommended":["task"," t2 "]},"a_pack":{"v":1},"atlas_id":"z","extra":1}"#,
        )
        .unwrap();
        std::fs::write(
            d.join("b-pack.json"),
            r#"{"templates":{"by_type":{"task":{}}},"extra":1.0,"bindings":{"b-pack:x":1}}"#,
        )
        .unwrap();
        std::fs::write(d.join("a-pack.receipt.json"), "{}").unwrap();
        let core = json!({"schema_version": "2.0", "types": {"recommended": ["memory", 3]}});
        let (merged, crit, _) = merge_overlays(core.as_object().unwrap(), &dir);
        let ids: Vec<String> = crit.iter().map(|c| c["msg"].as_str().unwrap().to_string()).collect();
        assert_eq!(
            ids,
            vec![
                "overlay must not mutate core type 'gist'",
                "bindings 'other:y' must be in contribution namespace 'a-pack:'",
                "overlay must not set core key 'atlas_id'",
                "two overlays both define type 'task'",
                "two overlays claim extra key 'extra' (a-pack and b-pack)",
            ]
        );
        assert_eq!(merged["types"]["recommended"], json!(["memory", "3", "task", "t2"]));
        assert_eq!(merged["bindings"], json!({"a-pack:x": 1, "b-pack:x": 1}));
        assert!(!merged.contains_key("a_pack"));
        let fp = required_fingerprint(&load_overlay(&dir, "a-pack").0.unwrap());
        assert_eq!(fp["task"], vec!["a", "b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rel_paths() {
        assert_eq!(normalize_rel_path(" a\\./b/ "), Some("a/b".into()));
        assert_eq!(normalize_rel_path("c:/x"), None);
        assert_eq!(normalize_rel_path("a/../b"), None);
        assert!(claimed_allows(&["docs/".into()], "docs/x.md"));
        assert!(!claimed_allows(&["docs".into()], "docsx/y"));
    }
}

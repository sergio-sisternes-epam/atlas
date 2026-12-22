//! Port of `scripts/atlas_cli/commands/schema_cmd.py`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::core::frontmatter::read_page;
use crate::core::jsonutil::{self, oserror};
use crate::core::overlay::{
    SCHEMA_D, added_types, extension_key, load_overlay, load_receipt, overlay_by_type, overlay_path, receipt_path,
    required_fingerprint, resolve_under_root, validate_id, validate_type_name, write_json, write_receipt,
};
use crate::core::paths::{self, iter_concept_md, rel, store_root};
use crate::core::pyval;
use crate::core::recall_config::{schema_version, validate_contribution};
use crate::core::schema::{
    BETA3_LAYERS, IN_BETA_LAYERS, SHIPPED_BETA_LAYERS, compute_stamp_shape, find_contract_path, load_schema,
    staging_dir_name,
};
use crate::core::schema_upgrade::{
    self, INSTALL_LOCK_TAG, LOCK_NAME, MEMORY_RUNG_LOCK_TAG, NEW_LOCK_TAG, StoreLock, UNINSTALL_LOCK_TAG,
    acquire_store_lock, lock_held_message, release_store_lock,
};
use crate::out;
use crate::pyjson;

type Obj = Map<String, Value>;

/// An uncaught Python exception inside a command body.
struct Crash(String);

impl From<std::io::Error> for Crash {
    fn from(e: std::io::Error) -> Self {
        Crash(e.to_string())
    }
}

fn print_payload(as_json: bool, payload: &Value) {
    if as_json {
        out::json2(payload);
        return;
    }
    let ok = payload.get("ok").is_some_and(pyval::truthy);
    out::println(&format!("atlas schema — {}", if ok { "ok" } else { "FAIL" }));
    if let Some(e) = payload.get("error").filter(|e| pyval::truthy(e)) {
        out::println(&pyval::str_(e));
    }
    if let Some(Value::Array(notes)) = payload.get("notes") {
        for line in notes {
            out::println(&pyval::str_(line));
        }
    }
}

fn fail(as_json: bool, r: &Path, error: &str, cid: Option<&str>) -> i32 {
    let mut p = json!({"ok": false, "error": error, "root": paths::s(r)});
    if let Some(c) = cid {
        p["id"] = json!(c);
    }
    print_payload(as_json, &p);
    2
}

fn finish(res: Result<i32, Crash>) -> i32 {
    match res {
        Ok(c) => c,
        Err(Crash(msg)) => {
            out::eprintln(&msg);
            1
        }
    }
}

/// Acquire the shared upgrade lock; `Err(exit_code)` after reporting a failure.
fn lock_or_fail(r: &Path, tag: &str, as_json: bool, cid: Option<&str>) -> Result<StoreLock, i32> {
    acquire_store_lock(r, tag).map_err(|e| {
        let msg = if e.kind() == std::io::ErrorKind::AlreadyExists {
            lock_held_message(r)
        } else {
            format!("cannot lock store: {}", oserror(&e, &r.join(LOCK_NAME)))
        };
        fail(as_json, r, &msg, cid)
    })
}

/// Run `body` under the store lock; the lock is kept when `body` crashes.
fn locked(lock: StoreLock, body: impl FnOnce() -> Result<i32, Crash>) -> i32 {
    match body() {
        Ok(code) => {
            release_store_lock(&lock);
            code
        }
        Err(c) => finish(Err(c)),
    }
}

/// Python `f"{value}"` of `dict.get(...)`.
fn str_opt(v: Option<&Value>) -> String {
    v.map(pyval::str_).unwrap_or_else(|| "None".into())
}

// --- new ----------------------------------------------------------------------

pub fn run_new(m: &Matches) -> i32 {
    let as_json = m.json();
    let cid = m.str("cid").unwrap_or_default();
    let claims = m.list("claims");
    let r = store_root(m.str("root").as_deref());
    if let Some(err) = validate_id(&cid) {
        return fail(as_json, &r, &err, None);
    }
    if !r.is_dir() {
        return finish(new_locked(&r, &cid, &claims, as_json));
    }
    match lock_or_fail(&r, NEW_LOCK_TAG, as_json, Some(&cid)) {
        Err(code) => code,
        Ok(lock) => locked(lock, || new_locked(&r, &cid, &claims, as_json)),
    }
}

fn new_locked(r: &Path, cid: &str, claims: &[String], as_json: bool) -> Result<i32, Crash> {
    let dest = overlay_path(r, cid);
    if dest.is_file() {
        return Ok(fail(as_json, r, &format!("{SCHEMA_D}/{cid}.json already exists"), None));
    }
    let claimed: Vec<String> = claims
        .iter()
        .filter(|c| !pyval::strip(c).is_empty())
        .map(|c| pyval::strip(c).trim_matches('/').to_string())
        .collect();
    let overlay = json!({"contribution_id": cid, "claimed_folders": claimed, "templates": {"by_type": {}}});
    write_json(&dest, &overlay).map_err(|e| Crash(oserror(&e, &dest)))?;
    let written = vec![
        format!("{SCHEMA_D}/{cid}.json"),
        format!("{SCHEMA_D}/{cid}.receipt.json"),
    ];
    let rec = write_receipt(r, cid, &written, Some(&[])).map_err(|e| Crash(oserror(&e, &receipt_path(r, cid))))?;
    print_payload(
        as_json,
        &json!({
            "ok": true,
            "root": paths::s(r),
            "id": cid,
            "overlay": rel(r, &dest),
            "receipt": rel(r, &rec),
            "claimed_folders": claimed,
        }),
    );
    Ok(0)
}

// --- install --------------------------------------------------------------------

type SourceOverlay = Result<(Obj, PathBuf), String>;

fn source_overlay(source: &Path) -> Result<SourceOverlay, Crash> {
    if source.is_file() {
        let bytes = match std::fs::read(source) {
            Ok(b) => b,
            Err(e) => return Ok(Err(format!("cannot read overlay: {}", oserror(&e, source)))),
        };
        if let Some(msg) = pyval::utf8_decode_error(&bytes) {
            return Err(Crash(msg));
        }
        let text = String::from_utf8_lossy(&bytes);
        let data = match jsonutil::loads(&text) {
            Ok(d) => d,
            Err(e) => return Ok(Err(format!("cannot read overlay: {}", e.0))),
        };
        let Value::Object(data) = data else {
            return Ok(Err("overlay must be a JSON object".into()));
        };
        let parent = source.parent().map(Path::to_path_buf).unwrap_or_default();
        return Ok(Ok((data, parent)));
    }
    if source.is_dir() {
        for name in ["SCHEMA.overlay.json", "overlay.json"] {
            let cand = source.join(name);
            if cand.is_file() {
                return source_overlay(&cand);
            }
        }
        let contrib = source.join("contributions");
        if contrib.is_dir() {
            let subs: Vec<PathBuf> = std::fs::read_dir(&contrib)?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            if subs.len() == 1 {
                return source_overlay(&subs[0]);
            }
        }
        return Ok(Err(format!("no SCHEMA.overlay.json under {}", paths::s(source))));
    }
    Ok(Err(format!("source not found: {}", paths::s(source))))
}

pub fn run_install(m: &Matches) -> i32 {
    let as_json = m.json();
    let force = m.flag("force");
    let r = store_root(m.str("root").as_deref());
    let src = paths::resolve(&paths::expanduser(&m.str("source").unwrap_or_default()));
    let (ov, src_dir) = match source_overlay(&src) {
        Err(c) => return finish(Err(c)),
        Ok(Err(e)) => return fail(as_json, &r, &e, None),
        Ok(Ok(x)) => x,
    };
    let cid = pyval::strip(&pyval::str_or_empty(ov.get("contribution_id"))).to_string();
    if let Some(err) = validate_id(&cid) {
        return fail(as_json, &r, &err, None);
    }
    if !r.is_dir() {
        return finish(install_locked(&r, &ov, Some(&src_dir), &cid, force, as_json));
    }
    match lock_or_fail(&r, INSTALL_LOCK_TAG, as_json, Some(&cid)) {
        Err(code) => code,
        Ok(lock) => locked(lock, || install_locked(&r, &ov, Some(&src_dir), &cid, force, as_json)),
    }
}

fn copy2(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::copy(src, dst)?;
    if let Ok(mtime) = std::fs::metadata(src).and_then(|m| m.modified()) {
        if let Ok(f) = std::fs::File::options().write(true).open(dst) {
            let _ = f.set_modified(mtime);
        }
    }
    Ok(())
}

fn install_locked(
    r: &Path,
    ov: &Obj,
    src_dir: Option<&Path>,
    cid: &str,
    force: bool,
    as_json: bool,
) -> Result<i32, Crash> {
    let host = load_schema(r).ok();
    let mut notes: Vec<String> = Vec::new();
    if host.is_some() && schema_version(host.as_ref()) == "2.0" {
        let cerrs = validate_contribution(&Value::Object(ov.clone()));
        if !cerrs.is_empty() {
            return Ok(fail(as_json, r, &cerrs.join("; "), Some(cid)));
        }
        if let Some(ext) = extension_key(cid) {
            if ov.get(&ext).is_some_and(Value::is_object) {
                notes.push(format!(
                    "note: extension slot '{ext}' accepted. While this overlay is installed, \
                     this SCHEMA 2.0 store needs Atlas >= 0.13.1 to compile. Before using an older \
                     Atlas, reinstall a slot-free overlay or uninstall it (see path schema)."
                ));
            }
        }
    }
    let dest = overlay_path(r, cid);
    if let Err(by_err) = overlay_by_type(ov) {
        return Ok(fail(as_json, r, &by_err, Some(cid)));
    }
    let add = added_types(ov);
    for tname in &add {
        if let Some(t_err) = validate_type_name(tname) {
            return Ok(fail(as_json, r, &t_err, Some(cid)));
        }
    }
    if dest.is_file() && !force {
        let (existing, ex_err) = load_overlay(r, cid);
        match existing {
            None => {
                return Ok(fail(
                    as_json,
                    r,
                    &format!(
                        "existing overlay unreadable; pass --force to replace ({})",
                        ex_err.unwrap_or_else(|| "None".into())
                    ),
                    Some(cid),
                ));
            }
            Some(existing) => {
                if required_fingerprint(&existing) != required_fingerprint(ov) {
                    return Ok(fail(
                        as_json,
                        r,
                        "overlay required keys changed; pass --force to replace",
                        Some(cid),
                    ));
                }
            }
        }
    }
    write_json(&dest, &Value::Object(ov.clone())).map_err(|e| Crash(oserror(&e, &dest)))?;
    let mut written = vec![format!("{SCHEMA_D}/{cid}.json")];
    let mut copied: Vec<String> = Vec::new();
    if let Some(src_dir) = src_dir {
        let mut tmpl_src = src_dir.join("templates");
        let dir_name = src_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !tmpl_src.is_dir() && dir_name != "templates" {
            tmpl_src = src_dir.parent().unwrap_or(src_dir).join("templates");
        }
        if tmpl_src.is_dir() {
            let tmpl_dst = r.join("templates");
            if let Err(e) = std::fs::create_dir(&tmpl_dst) {
                if e.kind() != std::io::ErrorKind::AlreadyExists || !tmpl_dst.is_dir() {
                    return Err(Crash(oserror(&e, &tmpl_dst)));
                }
            }
            for tname in &add {
                let src_f = tmpl_src.join(format!("{tname}.md"));
                let dest_f = tmpl_dst.join(format!("{tname}.md"));
                if src_f.is_file() && !dest_f.exists() {
                    copy2(&src_f, &dest_f).map_err(|e| Crash(oserror(&e, &src_f)))?;
                    written.push(format!("templates/{tname}.md"));
                    copied.push(tname.clone());
                }
            }
        }
    }
    written.push(format!("{SCHEMA_D}/{cid}.receipt.json"));
    let rec = write_receipt(r, cid, &written, Some(&add)).map_err(|e| Crash(oserror(&e, &receipt_path(r, cid))))?;
    let mut payload = json!({
        "ok": true,
        "root": paths::s(r),
        "id": cid,
        "overlay": rel(r, &dest),
        "receipt": rel(r, &rec),
        "templates_copied": copied,
    });
    if !notes.is_empty() {
        payload["notes"] = json!(notes);
    }
    print_payload(as_json, &payload);
    Ok(0)
}

// --- uninstall --------------------------------------------------------------------

pub fn run_uninstall(m: &Matches) -> i32 {
    let as_json = m.json();
    let cid = m.str("cid").unwrap_or_default();
    let r = store_root(m.str("root").as_deref());
    if let Some(err) = validate_id(&cid) {
        return fail(as_json, &r, &err, None);
    }
    if !r.is_dir() {
        return finish(uninstall_locked(&r, &cid, as_json));
    }
    match lock_or_fail(&r, UNINSTALL_LOCK_TAG, as_json, Some(&cid)) {
        Err(code) => code,
        Ok(lock) => locked(lock, || uninstall_locked(&r, &cid, as_json)),
    }
}

fn uninstall_locked(r: &Path, cid: &str, as_json: bool) -> Result<i32, Crash> {
    let dest = overlay_path(r, cid);
    if !dest.is_file() {
        return Ok(fail(as_json, r, &format!("no overlay {cid}"), None));
    }
    let host = load_schema(r).ok();
    let (ov_live, _) = load_overlay(r, cid);
    let preset = host
        .as_ref()
        .and_then(|h| pyval::as_obj(h.get("recall")))
        .and_then(|rc| rc.get("preset"))
        .cloned();
    if let Some(preset) = preset.filter(pyval::truthy) {
        let mut names: BTreeSet<String> = BTreeSet::new();
        if let Some(presets) = ov_live.as_ref().and_then(|o| pyval::as_obj(o.get("presets"))) {
            for k in presets.keys() {
                names.insert(k.clone());
                names.insert(format!("{cid}:{k}"));
            }
        }
        let ps = pyval::str_(&preset);
        if ps == cid || ps.starts_with(&format!("{cid}:")) || names.contains(&ps) {
            return Ok(fail(
                as_json,
                r,
                &format!(
                    "recall preset {} still selected; disable or change it before uninstall",
                    pyval::repr(&preset)
                ),
                Some(cid),
            ));
        }
    }
    let (rec, rec_err) = load_receipt(r, cid);
    let mut notes: Vec<String> = Vec::new();
    if let Some(rec_err) = &rec_err {
        if receipt_path(r, cid).is_file() {
            return Ok(fail(
                as_json,
                r,
                &format!("receipt unreadable; refusing uninstall so files are not silently left: {rec_err}"),
                Some(cid),
            ));
        }
    }
    let rec = match rec {
        Some(rec) => rec,
        None => {
            notes.push(
                "warning: no receipt — overlay file will be removed; other CLI writes cannot be cleaned up".into(),
            );
            Obj::new()
        }
    };
    let written: Vec<String> = match rec.get("written") {
        Some(Value::Array(a)) => a.iter().map(pyval::str_).collect(),
        Some(Value::Object(o)) => o.keys().cloned().collect(),
        Some(Value::String(s)) => s.chars().map(String::from).collect(),
        _ => Vec::new(),
    };
    let (ov, _) = load_overlay(r, cid);
    let mut gone_types: BTreeSet<String> = match &ov {
        Some(o) if !o.is_empty() => added_types(o).into_iter().collect(),
        _ => BTreeSet::new(),
    };
    if let Some(Value::Array(items)) = rec.get("added_types") {
        for x in items {
            if x.is_object() || x.is_array() {
                continue;
            }
            let s = pyval::strip(&pyval::str_(x)).to_string();
            if !s.is_empty() {
                gone_types.insert(s);
            }
        }
    }
    if !gone_types.is_empty() {
        let schema = load_schema(r).ok();
        let staging = staging_dir_name(schema.as_ref());
        let mut orphans: Vec<String> = Vec::new();
        for path in iter_concept_md(r, &staging) {
            let meta = match read_page(&path, "1.0") {
                Ok((meta, _)) => meta,
                Err(e) => return Err(Crash(format!("{e:?}"))),
            };
            if meta.is_empty() {
                continue;
            }
            let t = pyval::strip(&pyval::str_or_empty(meta.get("type"))).to_string();
            if gone_types.contains(&t) {
                orphans.push(format!("{} type={t}", rel(r, &path)));
            }
        }
        if !orphans.is_empty() {
            notes.push("pages still use overlay types (not deleted):".into());
            notes.extend(orphans.iter().take(20).map(|o| format!("  {o}")));
        }
    }

    let mut deleted: Vec<String> = Vec::new();
    let root_res = paths::resolve(r);
    let dest_res = paths::resolve(&dest);
    for wp in &written {
        let Some(p) = resolve_under_root(r, wp) else {
            continue;
        };
        if !p.is_file() {
            continue;
        }
        let pname = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if p == dest_res || pname.ends_with(".receipt.json") {
            continue;
        }
        let Ok(relp) = p.strip_prefix(&root_res) else {
            continue;
        };
        let parts: Vec<String> = relp.iter().map(|c| c.to_string_lossy().into_owned()).collect();
        let delete = if parts.first().map(String::as_str) == Some(SCHEMA_D) {
            true
        } else {
            parts.len() == 2
                && parts[0] == "templates"
                && parts[1].ends_with(".md")
                && gone_types.contains(&parts[1][..parts[1].len() - 3])
        };
        if delete {
            std::fs::remove_file(&p).map_err(|e| Crash(oserror(&e, &p)))?;
            deleted.push(parts.join("/"));
        }
    }
    if let Err(e) = std::fs::remove_file(&dest) {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(Crash(oserror(&e, &dest)));
        }
    }
    deleted.push(format!("{SCHEMA_D}/{cid}.json"));
    let rp = receipt_path(r, cid);
    if rp.is_file() {
        std::fs::remove_file(&rp).map_err(|e| Crash(oserror(&e, &rp)))?;
        deleted.push(format!("{SCHEMA_D}/{cid}.receipt.json"));
    }
    let mut payload = json!({"ok": true, "root": paths::s(r), "id": cid, "deleted": deleted, "notes": notes});
    if !notes.is_empty() {
        payload["warning"] = json!("orphan overlay types remain on pages");
    }
    print_payload(as_json, &payload);
    Ok(0)
}

// --- memory-rung ------------------------------------------------------------------

pub fn run_memory_rung(m: &Matches) -> i32 {
    let as_json = m.json();
    let rung = m.str("rung").unwrap_or_default();
    let r = store_root(m.str("root").as_deref());
    let value = pyval::strip(&rung).to_lowercase();
    if !matches!(value.as_str(), "info" | "warn" | "error") {
        return fail(as_json, &r, &format!("unsupported --set {rung}"), None);
    }
    if !r.is_dir() {
        return finish(memory_rung_locked(&r, &value, as_json));
    }
    match lock_or_fail(&r, MEMORY_RUNG_LOCK_TAG, as_json, None) {
        Err(code) => code,
        Ok(lock) => locked(lock, || memory_rung_locked(&r, &value, as_json)),
    }
}

fn memory_rung_locked(r: &Path, value: &str, as_json: bool) -> Result<i32, Crash> {
    let mut schema = match load_schema(r) {
        Ok(s) => s,
        Err(e) => return Ok(fail(as_json, r, &e, None)),
    };
    let contract_path = match find_contract_path(r) {
        Ok(p) => p,
        Err(e) => return Ok(fail(as_json, r, &e, None)),
    };
    let cname = contract_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let shape = match compute_stamp_shape(&cname, &schema) {
        Ok(s) => s,
        Err(e) => return Ok(fail(as_json, r, &e, None)),
    };
    let layers: &[&str] = match shape {
        "shipped_beta" => &SHIPPED_BETA_LAYERS,
        "in_beta" => &IN_BETA_LAYERS,
        _ => &BETA3_LAYERS,
    };
    schema.insert(
        "memory".into(),
        json!({"rung": value, "layers": layers, "legacy_types": ["document"]}),
    );
    std::fs::write(&contract_path, pyjson::dumps2(&Value::Object(schema)) + "\n")
        .map_err(|e| Crash(oserror(&e, &contract_path)))?;
    print_payload(
        as_json,
        &json!({
            "ok": true,
            "root": paths::s(r),
            "rung": value,
            "notes": [format!("wrote {cname} memory.rung={value}")],
        }),
    );
    Ok(0)
}

// --- upgrade -----------------------------------------------------------------------

pub fn run_upgrade(m: &Matches) -> i32 {
    let as_json = m.json();
    let apply = m.flag("apply_upgrade");
    let to = m.str("to_version").unwrap_or_else(|| "2.0".into());
    let r = store_root(m.str("root").as_deref());
    if to != "2.0" {
        return fail(as_json, &r, &format!("unsupported target {to}"), None);
    }
    let res = if apply {
        schema_upgrade::apply(&r)
    } else {
        schema_upgrade::preview(&r)
    };
    let body = match res {
        Ok(p) => p,
        Err(e) => return fail(as_json, &r, &e.0, None),
    };
    let mut payload = Obj::new();
    payload.insert("root".into(), json!(paths::s(&r)));
    for (k, v) in body {
        payload.insert(k, v);
    }
    if as_json {
        out::json2(&Value::Object(payload.clone()));
    } else {
        out::println(&format!(
            "atlas schema upgrade — {}",
            if apply { "apply" } else { "dry-run" }
        ));
        out::println(&format!(
            "from={} to={} ok={}",
            str_opt(payload.get("from")),
            str_opt(payload.get("to")),
            str_opt(payload.get("ok"))
        ));
        if let Some(Value::Array(notes)) = payload.get("notes") {
            for n in notes {
                out::println(&pyval::str_(n));
            }
        }
        if let Some(Value::Array(keys)) = payload.get("unknown_keys").filter(|k| pyval::truthy(k)) {
            let ks: Vec<String> = keys.iter().map(pyval::str_).collect();
            out::println(&format!("unknown keys: {}", ks.join(", ")));
        }
    }
    if payload.get("ok").is_some_and(pyval::truthy) {
        0
    } else {
        2
    }
}

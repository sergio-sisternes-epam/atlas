//! `atlas jdex migrate` (plan / apply / publish / rollback) — part of the
//! `jdex_cmd.py` port.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::{
    E, MIGRATION_DIR, Obj, VerifyOpts, acquire_lock, atlas_id, boundary, consumer_problems, crash, critical_line,
    dirty, emit, emit_error, find_pos, load_contract, loads, mesh_context, mkdirs, obj, opt_value, outside, project,
    pstr, raw_oids, read_text, receipt_binding_problems, receipt_id, symlinked, today, tool_version, truthy,
    unresolved, update_registry_entry, utc_stamp, verify_migration, write_contract, write_text,
};
use crate::commands::mv::{self as mvcmd, ExecOpts, MvError, PlanOpts};
use crate::core::capabilities::effective;
use crate::core::fleet_policy::{self, Instant};
use crate::core::jdex::{self, Registry};
use crate::core::paths::{CONTRACT_NAME, SCHEMA_NAME, store_root};
use crate::core::schema::{CAPABILITY_RELEASE, load_schema, staging_dir_name};
use crate::core::schema_upgrade::{StoreLock, release_store_lock};
use crate::core::{gitcmd, migration_history, migration_refs, pyval, raw, redirects, xref};
use crate::pyjson::{self, Opts};
use crate::util::sha256_hex;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const RESERVED_TOP: [&str; 8] = [
    "staging",
    "schema.d",
    "tasks",
    "templates",
    ".atlas",
    ".git",
    "mesh",
    ".atlas-index",
];
const DEFAULT_REGISTRY: &str = "00 System/00.00 JDex/jdex.md";

/// `ulid(now)`: 48-bit millisecond time plus 80 random bits, Crockford base32.
pub(crate) fn ulid(now: &Instant) -> String {
    let t = now.timestamp_millis();
    let mut s: String = (0..10)
        .rev()
        .map(|i| CROCKFORD[((t >> (5 * i)) & 31) as usize] as char)
        .collect();
    let mut buf = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_ok();
    if !ok {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for (i, b) in buf.iter_mut().enumerate() {
            *b = (nanos >> ((i % 12) * 8)) as u8 ^ (std::process::id() as u8).wrapping_mul(i as u8 + 1);
        }
    }
    s.extend(buf.iter().map(|b| CROCKFORD[(b & 31) as usize] as char));
    s
}

/// `canonical(obj)`.
fn canonical(v: &Value) -> String {
    pyjson::dumps_canonical(v)
}

/// `plan_digest(plan)`.
pub(crate) fn plan_digest(plan: &Obj) -> String {
    let mut p = plan.clone();
    p.shift_remove("digest");
    format!("sha256:{}", sha256_hex(canonical(&Value::Object(p)).as_bytes()))
}

fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

fn dirname(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => {
            let head = &p[..=i];
            let trimmed = head.trim_end_matches('/');
            if trimmed.is_empty() { head } else { trimmed }
        }
        None => "",
    }
}

/// `_read_mapping(path)`.
fn read_mapping(path: Option<&str>) -> Result<Vec<Obj>, E> {
    let Some(path) = path.filter(|p| !p.is_empty()) else {
        return Ok(Vec::new());
    };
    let text = read_text(Path::new(path))?;
    let mut rows = Vec::new();
    for (n, line) in crate::util::splitlines(&text).into_iter().enumerate() {
        let n = n + 1;
        if pyval::strip(line).is_empty() || pyval::lstrip(line).starts_with('#') {
            continue;
        }
        let row = loads(line).map_err(|e| E::cmd(2, format!("mapping line {n}: {}", e.msg())))?;
        match row {
            Value::Object(o) if o.get("src").is_some_and(Value::is_string) => rows.push(o),
            _ => return Err(E::cmd(2, format!("mapping line {n}: each row needs a string 'src'"))),
        }
    }
    Ok(rows)
}

fn sys_of(row: &Obj) -> Result<Option<String>, ()> {
    match row.get("sys") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        // A non-string `sys` never equals a registry system code.
        Some(_) => Err(()),
    }
}

/// `cat_folder(ac, sys_code)` inside `build_plan` (`Err` is the KeyError).
fn cat_folder(root: &Path, reg: &Registry, ac: &str, row: &Obj) -> Result<String, ()> {
    let sys = sys_of(row)?;
    let cat = reg.category(ac, sys.as_deref()).ok_or(())?;
    if let Some(found) = jdex::category_folder(root, reg, cat).filter(|f| !f.is_empty()) {
        return Ok(found);
    }
    let base = match &cat.sys {
        Some(s) if !s.is_empty() => jdex::system_root(root, reg, Some(s)).unwrap_or_default(),
        _ => String::new(),
    };
    let name = pyval::strip(&format!("{} {}", cat.ac, cat.name)).to_string();
    Ok(if base.is_empty() {
        name
    } else {
        format!("{base}/{name}")
    })
}

fn blocker(code: &str, detail: String) -> Value {
    json!({"code": code, "detail": detail})
}

/// `build_plan(root, schema, ...)`.
fn build_plan(
    root: &Path,
    schema: &Obj,
    draft: Option<&str>,
    mapping_path: Option<&str>,
    now: &Instant,
    local_only: bool,
    fleet_policy_src: Option<&str>,
) -> Result<Obj, E> {
    if !gitcmd::is_repo(root) || gitcmd::head_commit(root).is_none() {
        return Err(E::cmd(
            2,
            "the store root must be a Git repository with at least one commit",
        ));
    }
    let store_key = atlas_id(schema);
    let state = fleet_policy::load_state(&store_key, fleet_policy_src, &project(root), now, true, false);
    let bound = boundary(schema, Some(&state));
    if bound == "confidential_local_only" && !local_only {
        return Err(E::cmd(6, "confidential_local_only stores require --local-only"));
    }
    let reg_rel = jdex::registry_rel(Some(schema));
    let jdex_err = |e: jdex::JdexError| E::cmd(2, format!("check-index failed: {}", e.0));
    let reg_path = jdex::registry_path(root, &reg_rel).map_err(jdex_err)?;
    let store_text = if reg_path.is_file() {
        Some(read_text(&reg_path)?)
    } else {
        None
    };
    let mut reg_text = match draft.filter(|d| !d.is_empty()) {
        Some(d) => read_text(Path::new(d))?,
        None => match &store_text {
            Some(t) => t.clone(),
            None => {
                return Err(E::cmd(
                    2,
                    format!("no JDex registry: pass --jdex <draft jdex.md> or create {reg_rel} (R11 JDex first)"),
                ));
            }
        },
    };
    let mut reg = jdex::parse_registry_text(&reg_text).map_err(jdex_err)?;
    let checker = jdex::find_checker(root).map_err(|e| E::cmdf(2, e.0, "JDEX-RULE"))?;
    let check_index = |text: &str| -> Result<(), E> {
        let tmp = crate::util::mkdtemp("atlas-jdex-plan-").map_err(|e| E::Os(e.to_string()))?;
        let p = tmp.join("jdex.md");
        let res = write_text(&p, text)
            .map(|_| jdex::run_checker(&checker, &["check-index".into(), crate::core::paths::s(&p)]));
        let _ = std::fs::remove_dir_all(&tmp);
        let (code, payload) = res?;
        if code != 0 {
            let detail = match payload.get("error").filter(|v| pyval::truthy(v)) {
                Some(e) => pyval::str_(e),
                None => pstr(payload.get("findings")),
            };
            return Err(E::cmd(2, format!("check-index failed: {detail}")));
        }
        Ok(())
    };
    check_index(&reg_text)?;
    let initial_registry = reg_text.clone();
    let files_list = gitcmd::tracked_files(root)?;
    let files: HashSet<&str> = files_list.iter().map(String::as_str).collect();
    let mut blockers: Vec<Value> = Vec::new();
    let inbound_refs = if store_key.is_empty() {
        Vec::new()
    } else {
        xref::inbound(root, &store_key).unwrap_or_else(|_| {
            blockers.push(blocker(
                "JDEX-LINK-UNRESOLVED",
                "consumer unavailable: incomplete link scan".into(),
            ));
            Vec::new()
        })
    };
    let mut moves: Vec<Obj> = Vec::new();
    let mut inbox: Vec<Value> = Vec::new();
    let mut triage: Vec<Value> = Vec::new();
    let mut legacy_units: Vec<Value> = Vec::new();
    let mut targets: HashMap<String, String> = HashMap::new();
    let is_dir_src = |src: &str| {
        let pre = format!("{src}/");
        files.iter().any(|f| f.starts_with(&pre))
    };
    let refs_into = |src: &str| {
        let pre = format!("{src}/");
        inbound_refs
            .iter()
            .any(|r| r.target_path == src || r.target_path.starts_with(&pre))
    };
    let rows = read_mapping(mapping_path)?;
    let staging_dir = staging_dir_name(Some(schema));
    let is_reserved_top = |top: &str| RESERVED_TOP.contains(&top) || top == staging_dir;
    for row in rows.clone() {
        let src = mvcmd::norm(row.get("src").and_then(Value::as_str).unwrap_or_default());
        let top = src.split('/').next().unwrap_or("");
        if is_reserved_top(top) || mvcmd::RESERVED.contains(&src.as_str()) {
            blockers.push(blocker(
                "PLAN-RESERVED-ADDRESS",
                format!("{src} is a reserved Atlas path and is not moved"),
            ));
            continue;
        }
        let kind = if is_dir_src(&src) { "folder" } else { "file" };
        let inbox_ac = |row: &Obj| pstr(row.get("inbox")).split('.').next().unwrap_or("").to_string();
        if kind == "file" && !files.contains(src.as_str()) {
            if let Some(moved_to) = redirects::resolve_path(root, &src)
                && !moved_to.is_empty()
                && moved_to != src
                && root.join(&moved_to).exists()
            {
                continue;
            }
            blockers.push(blocker(
                "PLAN-UNVERIFIED-DEPENDENCY",
                format!("{src} is not a tracked file or folder"),
            ));
            continue;
        }
        if truthy(row.get("triage")) {
            let reason = match row.get("triage") {
                Some(Value::String(s)) => s.clone(),
                _ => "unplaceable legacy folder".into(),
            };
            triage.push(json!({"src": src, "reason": reason}));
            continue;
        }
        let dst;
        if truthy(row.get("inbox")) {
            let ac = inbox_ac(&row);
            if refs_into(&src) {
                blockers.push(blocker(
                    "JDEX-LINK-UNRESOLVED",
                    format!(
                        "{src} has inbound cross-store references and may not go to {ac}.01; assign a permanent ID"
                    ),
                ));
                continue;
            }
            if kind == "folder" {
                triage.push(json!({"src": src, "reason": "unplaceable legacy folder (folders never go to .01)"}));
                continue;
            }
            let Ok(cfolder) = cat_folder(root, &reg, &ac, &row) else {
                blockers.push(blocker(
                    "PLAN-UNVERIFIED-DEPENDENCY",
                    format!("category {ac} is not in the JDex"),
                ));
                continue;
            };
            dst = format!("{cfolder}/{ac}.01 Inbox/{}", basename(&src));
            let reason = match row.get("reason") {
                Some(v) if pyval::truthy(v) => pyval::str_(v),
                _ => "uncertain placement".into(),
            };
            inbox.push(json!({"src": src, "to": format!("{ac}.01"), "reason": reason}));
        } else {
            let rref = match row.get("id") {
                Some(v) if pyval::truthy(v) => pyval::str_(v),
                _ => String::new(),
            };
            if reg.ids().iter().filter(|i| i.id == rref).count() > 1 {
                blockers.push(blocker(
                    "PLAN-UNVERIFIED-DEPENDENCY",
                    format!("{src}: ID {rref} is registered in more than one system; pass <SYS>.{rref}"),
                ));
                continue;
            }
            let Some(pos) = find_pos(&reg, &rref) else {
                let shown = if rref.is_empty() { "?" } else { &rref };
                blockers.push(blocker(
                    "PLAN-UNVERIFIED-DEPENDENCY",
                    format!("{src}: ID {shown} is not registered in the JDex"),
                ));
                continue;
            };
            let ident = reg.ids()[pos].clone();
            let nn = ident.id.rsplit('.').next().unwrap_or("");
            if ident.status == "closed" || ["06", "07", "08", "09"].contains(&nn) {
                blockers.push(blocker(
                    "PLAN-RESERVED-ADDRESS",
                    format!("{src}: {} is closed or reserved (the plan never archives)", ident.id),
                ));
                continue;
            }
            if truthy(row.get("to")) {
                dst = mvcmd::norm(&pstr(row.get("to")));
            } else {
                let id_dir = jdex::expected_id_folder(&reg, &ident, Some(root));
                dst = if truthy(row.get("legacy")) && kind == "folder" {
                    id_dir
                } else {
                    format!("{id_dir}/{}", basename(&src))
                };
            }
            if truthy(row.get("legacy")) || ident.legacy {
                legacy_units.push(json!({"src": src, "id": ident.id, "legacy": true}));
                if !ident.legacy {
                    match update_registry_entry(&reg_text, &reg, pos, &[("legacy", "true")], |i| i.legacy = true) {
                        Ok(t) => reg_text = t,
                        Err(E::Cmd { .. }) => {
                            blockers.push(blocker(
                                "PLAN-UNVERIFIED-DEPENDENCY",
                                format!("{src}: cannot mark {} legacy in the JDex registry", ident.id),
                            ));
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                    set_legacy(&mut reg, pos);
                }
            }
        }
        if src == dst {
            continue;
        }
        if targets.contains_key(&dst) || root.join(&dst).exists() || redirects::path_problem(&json!(dst)).is_some() {
            let with = targets
                .get(&dst)
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| "an existing path".into());
            blockers.push(blocker(
                "PLAN-COLLISION",
                format!("{src} -> {dst} collides with {with}"),
            ));
            continue;
        }
        if jdex::is_archive_path(&dst) {
            blockers.push(blocker(
                "PLAN-RESERVED-ADDRESS",
                format!("{dst}: the plan never maps into .09"),
            ));
            continue;
        }
        targets.insert(dst.clone(), src.clone());
        let oid = if kind == "file" {
            opt_value(gitcmd::blob_oid_head(root, &src)?)
        } else {
            json!(gitcmd::out(root, &["rev-parse", &format!("HEAD:{src}")], true)?)
        };
        moves.push(super::obj(vec![
            ("from", json!(src)),
            ("to", json!(dst)),
            ("kind", json!(kind)),
            ("raw", json!(raw::is_raw_path(&src))),
            ("blob_oid", oid),
        ]));
    }
    if !truthy(effective(Some(schema)).jdex.get("enabled")) {
        let assigned: Vec<String> = rows
            .iter()
            .map(|row| mvcmd::norm(row.get("src").and_then(Value::as_str).unwrap_or_default()))
            .collect();
        let mut unplaced: std::collections::BTreeSet<String> = Default::default();
        for path in &files_list {
            let top = path.split('/').next().unwrap_or("");
            if is_reserved_top(top) || mvcmd::RESERVED.contains(&path.as_str()) || *path == reg_rel {
                continue;
            }
            if assigned
                .iter()
                .any(|src| path == src || path.starts_with(&format!("{src}/")))
            {
                continue;
            }
            if jdex::placement_problem(root, &reg, path, false).is_some() {
                let top_pre = format!("{top}/");
                if assigned.iter().any(|src| src.starts_with(&top_pre)) {
                    unplaced.insert(path.clone());
                } else {
                    unplaced.insert(top.to_string());
                }
            }
        }
        triage.extend(
            unplaced
                .into_iter()
                .map(|src| json!({"src": src, "reason": "no placement supplied; assign an ID or category"})),
        );
    }
    let froms: Vec<String> = moves.iter().map(|m| pstr(m.get("from"))).collect();
    for (ai, a) in froms.iter().enumerate() {
        for (bi, b) in froms.iter().enumerate() {
            if ai != bi && b.starts_with(&format!("{a}/")) {
                blockers.push(blocker("PLAN-COLLISION", format!("{b} is inside moved folder {a}")));
            }
        }
    }
    let mut outbound = 0i64;
    for f in &files_list {
        if !f.ends_with(".md") || f.ends_with(".raw.md") || symlinked(root, f) {
            continue;
        }
        let Ok(text) = read_text(&root.join(f)) else {
            continue;
        };
        let d = dirname(f);
        let start = if d.is_empty() { "." } else { d };
        for src in &froms {
            if text.contains(src.as_str()) || text.contains(&mvcmd::relpath(src, start)) {
                outbound += 1;
            }
        }
    }
    let mut consumers: BTreeMap<String, i64> = BTreeMap::new();
    for r in &inbound_refs {
        if froms
            .iter()
            .any(|s| r.target_path == *s || r.target_path.starts_with(&format!("{s}/")))
        {
            *consumers.entry(r.store.clone()).or_default() += 1;
        }
    }
    if reg_text != initial_registry {
        check_index(&reg_text)?;
    }
    let reg_digest = format!("sha256:{}", sha256_hex(reg_text.as_bytes()));
    let already =
        store_text.as_deref() == Some(reg_text.as_str()) && truthy(effective(Some(schema)).jdex.get("enabled"));
    let systems: Vec<Value> = reg
        .systems
        .iter()
        .filter_map(|s| s.as_object())
        .filter(|s| truthy(s.get("sys")))
        .map(|s| json!(pstr(s.get("sys"))))
        .collect();
    let expected = moves.len();
    let inbound_impact: Vec<Value> = if local_only {
        vec![json!({"references": consumers.values().sum::<i64>()})]
    } else {
        consumers
            .iter()
            .map(|(k, v)| json!({"consumer": k, "references": v}))
            .collect()
    };
    let mut plan = obj(vec![
        ("plan_version", json!(1)),
        ("migration_id", json!(ulid(now))),
        ("store_key", json!(store_key)),
        ("base_revision", opt_value(gitcmd::head_commit(root))),
        ("generated_at", json!(utc_stamp(now))),
        ("tool_version", json!(tool_version())),
        ("confidentiality_boundary", json!(bound)),
        ("jdex_registry_digest", json!(reg_digest)),
        (
            "allocation",
            json!({
                "systems": systems,
                "categories": reg.categories.iter().map(|c| c.ac.clone()).collect::<Vec<_>>(),
                "ids": reg.ids().iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
            }),
        ),
        ("legacy_units", json!(legacy_units)),
        ("moves", Value::Array(moves.into_iter().map(Value::Object).collect())),
        ("inbox", json!(inbox)),
        ("triage", json!(triage)),
        (
            "link_impact",
            json!({
                "outbound": outbound,
                "inbound": inbound_impact,
            }),
        ),
        ("blockers", json!(blockers)),
        ("expected_redirects", json!(expected)),
        ("registry_path", json!(reg_rel)),
        ("jdex_registry", if already { Value::Null } else { json!(reg_text) }),
        ("local_only", json!(local_only)),
    ]);
    let digest = plan_digest(&plan);
    plan.insert("digest".into(), json!(digest));
    Ok(plan)
}

fn set_legacy(reg: &mut Registry, pos: usize) {
    let mut n = 0;
    for c in reg.categories.iter_mut() {
        for i in c.ids.iter_mut() {
            if n == pos {
                i.legacy = true;
                return;
            }
            n += 1;
        }
    }
}

pub(crate) struct DryRunArgs<'a> {
    pub root: Option<&'a str>,
    pub draft: Option<&'a str>,
    pub mapping: Option<&'a str>,
    pub out: Option<&'a str>,
    pub now: Option<&'a str>,
    pub local_only: bool,
    pub fleet_policy: Option<&'a str>,
    pub as_json: bool,
}

/// `migrate_dry_run(...)`.
pub(crate) fn dry_run(a: &DryRunArgs) -> i32 {
    let title = "migrate --dry-run";
    let r = store_root(a.root);
    let out_dir = a.out.filter(|o| !o.is_empty());
    let res = (|| -> Result<Obj, E> {
        let schema = super::schema_or(&r, 2)?;
        let when = fleet_policy::parse_now(a.now)?;
        if let Some(o) = out_dir
            && !outside(&r, Path::new(o))
        {
            return Err(E::cmd(2, "--out must be outside the store"));
        }
        build_plan(&r, &schema, a.draft, a.mapping, &when, a.local_only, a.fleet_policy)
    })();
    let plan = match res {
        Ok(p) => p,
        Err(e @ (E::Cmd { .. } | E::Policy(_) | E::Os(_))) => {
            let code = if let E::Cmd { code, .. } = &e { *code } else { 2 };
            emit_error(&e.msg(), a.as_json, title);
            return code;
        }
        Err(e) => return crash(&e),
    };
    let written = (|| -> Result<PathBuf, String> {
        let d = match out_dir {
            Some(o) => crate::core::paths::pure(Path::new(o)),
            None => crate::util::mkdtemp("atlas-jdex-plan-").map_err(|e| e.to_string())?,
        };
        if !outside(&r, &d) {
            return Err("plan directory must be outside the store".into());
        }
        std::fs::create_dir_all(&d).map_err(|e| crate::core::jsonutil::oserror(&e, &d))?;
        let p = d.join(format!("{}.plan.json", pstr(plan.get("migration_id"))));
        let text = pyjson::dumps_with(&Value::Object(plan.clone()), &Opts::indent(2).unicode());
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)
            .map_err(|e| crate::core::jsonutil::oserror(&e, &p))?;
        use std::io::Write;
        crate::fsx::chmod(&p, 0o600).map_err(|e| crate::core::jsonutil::oserror(&e, &p))?;
        f.write_all(format!("{text}\n").as_bytes())
            .map_err(|e| crate::core::jsonutil::oserror(&e, &p))?;
        Ok(p)
    })();
    let plan_path = match written {
        Ok(p) => json!(crate::core::paths::s(&p)),
        Err(e) => {
            emit_error(&e, a.as_json, title);
            return 2;
        }
    };
    let mut payload = plan.clone();
    let ok = !truthy(plan.get("blockers")) && !truthy(plan.get("triage"));
    payload.insert("ok".into(), json!(ok));
    payload.insert("plan_path".into(), plan_path);
    if !a.as_json {
        payload.shift_remove("jdex_registry");
    }
    emit(&payload, a.as_json, title);
    if ok { 0 } else { 1 }
}

// ---------------------------------------------------------------- apply

/// `_staged_raw_oids(root)`.
fn staged_raw_oids(root: &Path) -> Result<Vec<String>, E> {
    let out = gitcmd::out(root, &["ls-files", "-sz"], true)?;
    let mut oids = Vec::new();
    for line in out.split('\0') {
        let (meta, path) = line.split_once('\t').unwrap_or((line, ""));
        if raw::is_raw_path(path) {
            oids.push(meta.split_whitespace().nth(1).unwrap_or_default().to_string());
        }
    }
    oids.sort();
    Ok(oids)
}

fn is_one(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Number(n)) => n.as_f64() == Some(1.0),
        Some(Value::Bool(b)) => *b,
        _ => false,
    }
}

fn str_eq(v: Option<&Value>, s: &str) -> bool {
    v.and_then(Value::as_str) == Some(s)
}

fn head_matches(root: &Path, v: Option<&Value>) -> bool {
    match (gitcmd::head_commit(root), v) {
        (None, None | Some(Value::Null)) => true,
        (Some(h), Some(Value::String(b))) => h == *b,
        _ => false,
    }
}

fn verify_ref(root: &Path, spec: &str) -> Result<String, E> {
    Ok(gitcmd::out(root, &["rev-parse", "-q", "--verify", spec], false)?)
}

/// `_staged_receipt(root, tip, plan, approved_by, local_only)`.
fn staged_receipt(root: &Path, tip: &str, plan: &Obj, approved_by: &str, local_only: bool) -> Result<Obj, E> {
    let mid = pstr(plan.get("migration_id"));
    let data = loads(&gitcmd::out(
        root,
        &["show", &format!("{tip}:{MIGRATION_DIR}/{mid}.json")],
        true,
    )?)?;
    let store_key = plan.get("store_key").and_then(Value::as_str).unwrap_or_default();
    let base = plan.get("base_revision").cloned().unwrap_or(Value::Null);
    let belongs = receipt_binding_problems(&data, &mid, store_key).is_empty() && {
        let d = data.as_object().cloned().unwrap_or_default();
        let parent = gitcmd::out(root, &["show", "-s", "--format=%P", tip], true)?;
        json!(parent) == base
            && pyval::eq(d.get("base_revision").unwrap_or(&Value::Null), &base)
            && pyval::eq(
                d.get("plan_digest").unwrap_or(&Value::Null),
                plan.get("digest").unwrap_or(&Value::Null),
            )
            && str_eq(d.get("branch"), &format!("atlas-migration/{mid}"))
            && str_eq(d.get("approved_by"), approved_by)
            && d.get("local_only") == Some(&Value::Bool(local_only))
            && matches!(d.get("published_revision"), None | Some(Value::Null))
    };
    if !belongs {
        return Err(E::cmd(
            4,
            "existing staging commit does not belong to this migration plan",
        ));
    }
    Ok(data.as_object().cloned().unwrap_or_default())
}

/// `git worktree list --porcelain -z` records as field lists.
fn worktree_listing(root: &Path) -> Result<Vec<Vec<String>>, E> {
    let proc = gitcmd::git(root, &["worktree", "list", "--porcelain", "-z"], true, None)?;
    let listing = String::from_utf8_lossy(&proc.stdout).into_owned();
    Ok(listing
        .split("\0\0")
        .map(|record| record.split('\0').map(str::to_string).collect())
        .collect())
}

/// `_discard_staging(root, name, plan, approved_by, local_only)`.
fn discard_staging(root: &Path, name: &str, plan: &Obj, approved_by: &str, local_only: bool) -> Result<(), E> {
    for fields in worktree_listing(root)? {
        let first = fields.first().map(String::as_str).unwrap_or("");
        let path = PathBuf::from(first.strip_prefix("worktree ").unwrap_or(first));
        if path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
            != name
        {
            continue;
        }
        if !fields.iter().any(|f| f == "detached")
            || crate::core::paths::resolve(&path) != path
            || !outside(root, &path)
            || fields.iter().any(|f| f.starts_with("locked"))
        {
            return Err(E::cmd(4, "cannot establish ownership of stale migration staging"));
        }
        let head = fields
            .iter()
            .find_map(|f| f.strip_prefix("HEAD "))
            .unwrap_or("")
            .to_string();
        if !str_eq(plan.get("base_revision"), &head) {
            staged_receipt(root, &head, plan, approved_by, local_only)?;
        }
        gitcmd::git(
            root,
            &["worktree", "remove", "--force", &crate::core::paths::s(&path)],
            true,
            None,
        )?;
    }
    Ok(())
}

/// Arguments of `migrate_apply(...)`.
pub(crate) struct ApplyArgs<'a> {
    pub plan_file: &'a str,
    pub root: Option<&'a str>,
    pub approved_by: Option<&'a str>,
    pub staging: Option<&'a str>,
    pub local_only: bool,
    pub now: Option<&'a str>,
    pub as_json: bool,
    pub fleet_policy: Option<&'a str>,
}

/// `migrate_apply(...)`.
pub(crate) fn apply(a: &ApplyArgs) -> i32 {
    let title = "migrate --apply";
    let r = store_root(a.root);
    let mut lock: Option<StoreLock> = None;
    let mut payload = obj(vec![("ok", json!(false))]);
    let res = apply_inner(&r, a, &mut lock, &mut payload);
    let held = lock.is_some();
    if let Some(l) = &lock {
        release_store_lock(l);
    }
    match res {
        Ok(()) => {
            emit(&payload, a.as_json, title);
            0
        }
        Err(E::Cmd { code, msg, finding }) => {
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(msg));
            payload.insert("code".into(), opt_value(finding));
            emit(&payload, a.as_json, title);
            code
        }
        Err(
            e @ (E::Os(_)
            | E::Unicode(_)
            | E::Json(_)
            | E::Git(_)
            | E::Policy(_)
            | E::Jdex(_)
            | E::Value(_)
            | E::Reused(_)),
        ) => {
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(e.msg()));
            emit(&payload, a.as_json, title);
            if held { 4 } else { 2 }
        }
        Err(e) => crash(&e),
    }
}

fn lock_mtime(lock: &StoreLock) -> Result<Instant, E> {
    let meta = std::fs::metadata(&lock.path).map_err(|e| E::Os(crate::core::jsonutil::oserror(&e, &lock.path)))?;
    let modified = meta
        .modified()
        .map_err(|e| E::Os(crate::core::jsonutil::oserror(&e, &lock.path)))?;
    let micros = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_micros() as i64,
        Err(e) => -(e.duration().as_micros() as i64),
    };
    let utc = chrono::DateTime::from_timestamp_micros(micros).unwrap_or_default();
    Ok(utc.fixed_offset())
}

fn apply_inner(r: &Path, a: &ApplyArgs, lock: &mut Option<StoreLock>, payload: &mut Obj) -> Result<(), E> {
    static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]*\n?\z").unwrap());
    let approved_by = match a.approved_by {
        Some(s) if !s.is_empty() && SLUG.is_match(s) => s,
        _ => return Err(E::cmd(2, "--approved-by <steward-slug> is required")),
    };
    let local_only = a.local_only;
    let mut when = fleet_policy::parse_now(a.now)?;
    let plan = loads(&read_text(Path::new(a.plan_file))?)?;
    let plan = match plan {
        Value::Object(o) if is_one(o.get("plan_version")) => o,
        _ => return Err(E::cmd(2, "not a plan_version 1 plan")),
    };
    if !str_eq(plan.get("digest"), &plan_digest(&plan)) {
        return Err(E::cmdf(
            3,
            "plan digest does not verify (the plan was modified)",
            "PLAN-DIGEST",
        ));
    }
    if !migration_history::valid_moves(plan.get("moves")) {
        return Err(E::cmd(2, "plan moves must name store-relative from/to paths"));
    }
    let mid = receipt_id(&match plan.get("migration_id") {
        Some(v) => pyval::str_(v),
        None => "None".into(),
    })?;
    if !str_eq(plan.get("migration_id"), &mid) {
        return Err(E::cmd(2, "invalid migration id"));
    }
    if (truthy(plan.get("local_only")) || str_eq(plan.get("confidentiality_boundary"), "confidential_local_only"))
        && !local_only
    {
        return Err(E::cmd(6, "this plan requires --local-only"));
    }
    let preflight = |r: &Path| -> Result<(), E> {
        let schema = super::schema_or(r, 2)?;
        if !str_eq(plan.get("store_key"), &atlas_id(&schema)) {
            return Err(E::cmdf(3, "plan store_key does not match this store", "PLAN-STALE"));
        }
        if !head_matches(r, plan.get("base_revision")) {
            return Err(E::cmdf(3, "HEAD is not the plan base_revision", "PLAN-STALE"));
        }
        if !dirty(r)?.is_empty() {
            return Err(E::cmd(5, "working tree is not clean"));
        }
        Ok(())
    };
    preflight(r)?;
    let digest = pstr(plan.get("digest"));
    let tag_text = format!(
        "resume:jdex-migrate {mid} {digest} {approved_by} {}",
        if local_only { "True" } else { "False" }
    );
    *lock = Some(acquire_lock(r, &tag_text)?);
    preflight(r)?;
    let blockers = match plan.get("blockers") {
        Some(Value::Array(b)) => b.clone(),
        _ => Vec::new(),
    };
    if blockers.iter().any(|b| {
        b.as_object()
            .is_some_and(|o| str_eq(o.get("code"), "JDEX-LINK-UNRESOLVED"))
    }) {
        return Err(E::cmdf(
            3,
            "plan has an incomplete consumer scan; re-plan",
            "JDEX-LINK-UNRESOLVED",
        ));
    }
    if truthy(plan.get("blockers")) || truthy(plan.get("triage")) {
        return Err(E::cmd(3, "plan has blockers or triage items"));
    }
    let branch = format!("atlas-migration/{mid}");
    let tag = format!("atlas-migration/pre-jdex-{mid}");
    let parent = match a.staging.filter(|s| !s.is_empty()) {
        Some(s) => crate::core::paths::resolve(Path::new(s)),
        None => crate::core::paths::resolve(&std::env::temp_dir()),
    };
    if !outside(r, &parent) {
        return Err(E::cmd(2, "staging worktree must be outside the store"));
    }
    let lk = lock.as_ref().unwrap();
    let token = lk.content.split_whitespace().last().unwrap_or("").to_string();
    let worktree = parent.join(format!("atlas-jdex-staging-{token}"));
    if lk.recovered {
        let name = worktree.file_name().unwrap().to_string_lossy().into_owned();
        discard_staging(r, &name, &plan, approved_by, local_only)?;
        if worktree.is_dir() && !worktree.is_symlink() {
            std::fs::remove_dir(&worktree).map_err(|e| E::Os(crate::core::jsonutil::oserror(&e, &worktree)))?;
        }
    }
    if a.now.is_none_or(str::is_empty) {
        // A restart must stage the same dated redirects and receipt as the first attempt.
        when = lock_mtime(lk)?;
    }
    let base = pstr(plan.get("base_revision"));
    let rref = format!("refs/heads/{branch}");
    let existing = verify_ref(r, &rref)?;
    let mut data = None;
    if !existing.is_empty() {
        data = Some(staged_receipt(r, &existing, &plan, approved_by, local_only)?);
    }
    if !verify_ref(r, &format!("refs/atlas-client-publication/{mid}"))?.is_empty() {
        return Err(E::cmd(4, "publication pending; retry --publish to verify it"));
    }
    if local_only && !verify_ref(r, &format!("refs/atlas-client-lock/{mid}"))?.is_empty() {
        return Err(E::cmd(6, "cannot resume a coordinated migration under --local-only"));
    }
    let raw_before = raw_oids(r, &base)?;
    if !local_only {
        check_publish_boundary(r, a.fleet_policy, a.now)?;
        if migration_refs::remote_oid(r, migration_refs::ATLAS)?.as_deref() != Some(base.as_str()) {
            return Err(E::cmd(
                4,
                "remote atlas is not at baseline; reconcile publication before retrying",
            ));
        }
    }
    migration_refs::confirm_coverage(r, plan.get("store_key").and_then(Value::as_str).unwrap_or(""), &base)?;
    if !local_only {
        migration_refs::acquire(r, &mid, &digest)?;
    }
    let staged = (|| -> Result<String, E> {
        migration_refs::secure_baseline(r, &mid, &base, local_only, &digest)?;
        payload.insert("baseline_tag".into(), json!(tag));
        crate::fsx::mkdir_private(&worktree)
            .or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    std::fs::create_dir_all(worktree.parent().unwrap_or(Path::new("/")))?;
                    crate::fsx::mkdir_private(&worktree)
                } else {
                    Err(e)
                }
            })
            .map_err(|e| E::Os(crate::core::jsonutil::oserror(&e, &worktree)))?;
        let wt_s = crate::core::paths::s(&worktree);
        let start = if existing.is_empty() {
            base.as_str()
        } else {
            existing.as_str()
        };
        gitcmd::git(r, &["worktree", "add", "-q", "--detach", &wt_s, start], true, None)?;
        let inner = (|| -> Result<String, E> {
            if let Some(d) = &data {
                require_verified(&worktree, r, &mid, d, a.fleet_policy, a.now)?;
                Ok(existing.clone())
            } else {
                let commit = stage_migration(
                    &worktree,
                    &plan,
                    approved_by,
                    &when,
                    &raw_before,
                    &tag,
                    &branch,
                    local_only,
                    Some(r),
                    a.fleet_policy,
                    a.now,
                )?;
                // Atomically expose only the finished commit, never a half-staged branch.
                gitcmd::git(r, &["update-ref", &rref, &commit, ""], true, None)?;
                Ok(commit)
            }
        })();
        let removed = gitcmd::git(r, &["worktree", "remove", "--force", &wt_s], true, None);
        let commit = inner?;
        removed?;
        Ok(commit)
    })();
    let commit = match staged {
        Ok(c) => c,
        Err(e) => {
            if !local_only
                && !branch_exists(r, &branch)?
                && migration_refs::remote_oid(r, migration_refs::ATLAS)?.as_deref() == Some(base.as_str())
            {
                migration_refs::release(r, &mid, &digest)?;
            }
            return Err(e);
        }
    };
    let n_moves = match plan.get("moves") {
        Some(Value::Array(m)) => m.len(),
        _ => 0,
    };
    for (k, v) in [
        ("ok", json!(true)),
        ("migration_id", json!(mid)),
        ("branch", json!(branch)),
        ("commit", json!(commit)),
        ("baseline_tag", json!(tag)),
        ("receipt", json!(format!("{MIGRATION_DIR}/{mid}.json"))),
        ("moves", json!(n_moves)),
        ("compliance_state", json!("migrated")),
    ] {
        payload.insert(k.into(), v);
    }
    Ok(())
}

fn plan_moves(plan: &Obj) -> Vec<Value> {
    match plan.get("moves") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    }
}

/// `_stage_migration(wt, plan, ...)`.
#[allow(clippy::too_many_arguments)]
fn stage_migration(
    wt: &Path,
    plan: &Obj,
    approved_by: &str,
    when: &Instant,
    raw_before: &[String],
    tag: &str,
    branch: &str,
    local_only: bool,
    mesh_root: Option<&Path>,
    fleet_policy_src: Option<&str>,
    now: Option<&str>,
) -> Result<String, E> {
    let mid = pstr(plan.get("migration_id"));
    let day = today(when);
    let reg_rel = match plan.get("registry_path") {
        Some(v) if pyval::truthy(v) => pyval::str_(v),
        _ => DEFAULT_REGISTRY.into(),
    };
    let receipt_rel = format!("{MIGRATION_DIR}/{mid}.json");
    if redirects::path_problem(&json!(receipt_rel)).is_some() || symlinked(wt, &receipt_rel) {
        return Err(E::cmd(
            4,
            "migration receipt must be a non-symlink path inside the store",
        ));
    }
    let rule = |e: jdex::JdexError| E::cmdf(4, e.0, "JDEX-RULE");
    let p = jdex::registry_path(wt, &reg_rel).map_err(rule)?;
    let draft = plan.get("jdex_registry").filter(|v| pyval::truthy(v)).map(pyval::str_);
    let reg_text = match &draft {
        Some(t) => t.clone(),
        None => read_text(&p)?,
    };
    let reg = jdex::parse_registry_text(&reg_text).map_err(rule)?;
    let add = |rel: &str| gitcmd::git(wt, &["add", "--", rel], true, None).map(|_| ());
    if !str_eq(
        plan.get("jdex_registry_digest"),
        &format!("sha256:{}", sha256_hex(reg_text.as_bytes())),
    ) {
        return Err(E::cmd(4, "registry text does not match jdex_registry_digest"));
    }
    if draft.is_some() {
        let parent = p.parent().unwrap_or(wt).to_path_buf();
        let idx = parent.join("index.md");
        let idx_rel = crate::core::paths::rel(wt, &idx);
        if symlinked(wt, &idx_rel) {
            return Err(E::cmdf(4, "JDex registry index crosses a symlink", "JDEX-RULE"));
        }
        mkdirs(&parent)?;
        write_text(&p, &reg_text)?;
        if !idx.exists() {
            let name = basename(reg_rel.trim_end_matches('/'));
            write_text(&idx, &format!("# JDex\n\n- [Registry]({name})\n"))?;
        }
        gitcmd::git(wt, &["add", "--", &reg_rel, &idx_rel], true, None)?;
    }
    let planned_targets: HashSet<String> = plan_moves(plan).iter().map(|m| pstr(m.get("to"))).collect();
    for ident in reg.ids() {
        if jdex::id_folder(wt, &reg, ident).is_some() {
            continue;
        }
        let folder = jdex::expected_id_folder(&reg, ident, Some(wt));
        if planned_targets.contains(&folder) {
            continue;
        }
        let rel = format!("{folder}/index.md");
        mvcmd::check_path(wt, &rel, "JDex ID index").map_err(|e| match e {
            MvError::Mv { msg, .. } => E::cmdf(4, msg, "JDEX-RULE"),
            e => E::from(e),
        })?;
        let idx = wt.join(&rel);
        if let Some(parent) = idx.parent() {
            mkdirs(parent)?;
        }
        write_text(&idx, &format!("# {} {}\n", ident.id, ident.name))?;
        add(&crate::core::paths::rel(wt, &idx))?;
    }
    let (contract_path, mut contract) = load_contract(wt)?;
    let mut caps = match contract.get("capabilities") {
        Some(Value::Object(c)) => c.clone(),
        None => Obj::new(),
        Some(_) => return Err(E::Other("capabilities is not an object".into())),
    };
    let mut block = match caps.get("jdex") {
        Some(Value::Object(b)) => b.clone(),
        _ => Obj::new(),
    };
    for (k, v) in [
        ("enabled", json!(true)),
        ("profile", json!(jdex::JDEX_PROFILE)),
        ("registry", json!(reg_rel)),
        ("redirects", json!(redirects::REDIRECTS_FILE)),
        ("migrated_at", json!(day)),
        ("migration_receipt", json!(receipt_rel)),
    ] {
        block.insert(k.into(), v);
    }
    caps.insert("jdex".into(), Value::Object(block));
    contract.insert("capabilities".into(), Value::Object(caps));
    contract.insert("atlas_release".into(), json!(CAPABILITY_RELEASE));
    write_contract(&contract_path, &contract)?;
    add(&contract_path.file_name().unwrap_or_default().to_string_lossy())?;
    let schema = load_schema(wt).map_err(E::Other)?;
    let mut actual_moves: Vec<Value> = Vec::new();
    for m in plan_moves(plan) {
        let (from, to) = (pstr(m.get("from")), pstr(m.get("to")));
        let mut o = PlanOpts::new(false, "jdex-migration", &day);
        o.extra = vec![("migration_id", json!(mid))];
        o.check_placement = false;
        o.mesh_root = mesh_root;
        let (mplan, mut red) = mvcmd::plan_move(wt, &schema, &from, &to, &o).map_err(|e| match e {
            MvError::Mv { msg, finding, .. } if finding.as_deref() == Some("JDEX-LINK-UNRESOLVED") => {
                E::Cmd { code: 3, msg, finding }
            }
            MvError::Mv { msg, .. } => E::cmd(4, format!("move {from} -> {to}: {msg}")),
            e => E::from(e),
        })?;
        if !mplan.unresolved.is_empty() {
            return Err(E::cmdf(3, "unresolved migration reference", "JDEX-LINK-UNRESOLVED"));
        }
        let field = |k: &str| m.get(k).cloned().unwrap_or(Value::Null);
        actual_moves
            .push(json!({"from": field("from"), "to": field("to"), "kind": field("kind"), "raw": field("raw")}));
        let prefix = format!("{from}/");
        for item in &mplan.moves {
            let (ifrom, ito) = (pyval::str_(&item["from"]), pyval::str_(&item["to"]));
            if ifrom != from && !ifrom.starts_with(&prefix) {
                actual_moves.push(json!({"from": ifrom, "to": ito, "kind": "file", "raw": true}));
                red = redirects::append(
                    Some(red),
                    &ifrom,
                    &ito,
                    &day,
                    "jdex-migration",
                    &[("migration_id", json!(mid))],
                )
                .0;
            }
        }
        let eo = ExecOpts {
            no_commit: true,
            message: "",
            validate: false,
            fleet_policy: None,
            now: None,
        };
        mvcmd::execute(wt, &schema, &mplan, &red, &eo).map_err(|e| match e {
            MvError::Mv { msg, finding, .. } => E::Cmd { code: 4, msg, finding },
            e => E::from(e),
        })?;
    }
    let receipt = obj(vec![
        ("receipt_version", json!(1)),
        ("migration_id", json!(mid)),
        ("store_key", plan.get("store_key").cloned().unwrap_or(Value::Null)),
        ("plan_digest", plan.get("digest").cloned().unwrap_or(Value::Null)),
        (
            "base_revision",
            plan.get("base_revision").cloned().unwrap_or(Value::Null),
        ),
        ("approved_by", json!(approved_by)),
        ("applied_at", json!(utc_stamp(when))),
        ("tool_version", json!(tool_version())),
        ("baseline_tag", json!(tag)),
        ("branch", json!(branch)),
        (
            "local_only",
            json!(
                local_only
                    || truthy(plan.get("local_only"))
                    || str_eq(plan.get("confidentiality_boundary"), "confidential_local_only")
            ),
        ),
        ("registry", json!(reg_rel)),
        (
            "jdex_registry_digest",
            plan.get("jdex_registry_digest").cloned().unwrap_or(Value::Null),
        ),
        ("redirects_appended", json!(actual_moves.len())),
        ("moves", Value::Array(actual_moves)),
        ("raw_blob_oids", json!(raw_before.len())),
        ("link_impact", plan.get("link_impact").cloned().unwrap_or(Value::Null)),
        ("published_revision", Value::Null),
    ]);
    // Python's dict order: moves before redirects_appended.
    let receipt = reorder(receipt, &["moves", "redirects_appended"]);
    let rp = wt.join(&receipt_rel);
    if let Some(parent) = rp.parent() {
        mkdirs(parent)?;
    }
    let text = format!("{}\n", pyjson::dumps2(&Value::Object(receipt.clone())));
    write_text(&rp, &text)?;
    if text.len() > 1024 * 1024 {
        return Err(E::cmd(4, "migration receipt exceeds 1 MiB"));
    }
    add(&receipt_rel)?;
    if staged_raw_oids(wt)? != raw_before {
        return Err(E::cmd(4, "raw blob oids changed during staging"));
    }
    let mesh = mesh_root.unwrap_or(wt);
    let problems = consumer_problems(mesh, &receipt);
    if !problems.is_empty() {
        return Err(E::cmdf(3, problems.join("; "), "JDEX-LINK-UNRESOLVED"));
    }
    let (code, critical) = mesh_context(wt, mesh, || mvcmd::compile_exit(wt, fleet_policy_src, now));
    if code != 0 {
        if unresolved(&critical) {
            return Err(E::cmdf(3, "unresolved migration reference", "JDEX-LINK-UNRESOLVED"));
        }
        let detail: Vec<String> = critical.iter().take(3).map(|c| critical_line(c, true)).collect();
        return Err(E::cmd(
            4,
            format!("compile --migration-check failed in staging: {}", detail.join("; ")),
        ));
    }
    gitcmd::git(
        wt,
        &[
            "commit",
            "-q",
            "-m",
            &format!("atlas jdex migrate: {mid} (approved by {approved_by})"),
        ],
        true,
        None,
    )?;
    Ok(gitcmd::head_commit(wt).unwrap_or_default())
}

/// Move `keys` (in order) to sit before the next key that followed the first.
fn reorder(o: Obj, keys: &[&str]) -> Obj {
    let first = keys[0];
    let mut out = Obj::new();
    for (k, v) in &o {
        if keys.contains(&k.as_str()) && k != first {
            continue;
        }
        if k == first {
            for key in keys {
                if let Some(v) = o.get(*key) {
                    out.insert((*key).to_string(), v.clone());
                }
            }
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    out
}

// ---------------------------------------------------------------- publish / rollback

fn branch_exists(root: &Path, branch: &str) -> Result<bool, E> {
    let spec = format!("refs/heads/{branch}");
    Ok(gitcmd::git(root, &["rev-parse", "-q", "--verify", &spec], false, None)?.code == 0)
}

fn is_ancestor(root: &Path, a: &str, b: &str) -> Result<bool, E> {
    Ok(gitcmd::git(root, &["merge-base", "--is-ancestor", a, b], false, None)?.code == 0)
}

/// `_check_publish_boundary(root, fleet_policy_src, now)`.
fn check_publish_boundary(root: &Path, flag: Option<&str>, now: Option<&str>) -> Result<(), E> {
    let schema = super::schema_or(root, 4)?;
    let when = fleet_policy::parse_now(now)?;
    let state = fleet_policy::load_state(&atlas_id(&schema), flag, &project(root), &when, true, false);
    if let Some(reason) = state.unknown_reason.as_deref().filter(|r| !r.is_empty()) {
        return Err(E::cmd(6, format!("fleet policy unavailable: {reason}")));
    }
    if state.binding.is_some() && state.source.as_deref() != Some("live") {
        return Err(E::cmd(
            6,
            "fleet policy unavailable: publication requires the current authoritative policy",
        ));
    }
    if str_eq(schema.get("confidentiality_boundary"), "confidential_local_only")
        || boundary(&schema, Some(&state)) == "confidential_local_only"
    {
        return Err(E::cmd(
            6,
            "confidential_local_only stores are never published by the tool",
        ));
    }
    Ok(())
}

/// `_require_verified(wt, root, mid, data, fleet_policy_src, now)`.
fn require_verified(
    wt: &Path,
    root: &Path,
    mid: &str,
    data: &Obj,
    flag: Option<&str>,
    now: Option<&str>,
) -> Result<(), E> {
    let verification = verify_migration(
        wt,
        mid,
        &Value::Object(data.clone()),
        VerifyOpts {
            mesh_root: Some(root),
            fleet_policy: flag,
            now,
            skip_lineage: true,
        },
    )?;
    if truthy(verification.get("rolled_back")) {
        return Err(E::cmd(4, "cannot publish a rolled-back migration"));
    }
    if !truthy(verification.get("ok")) {
        let problems: Vec<String> = match verification.get("problems") {
            Some(Value::Array(a)) => a.iter().map(pyval::str_).collect(),
            _ => Vec::new(),
        };
        let unresolved = truthy(verification.get("unresolved"));
        return Err(E::Cmd {
            code: if unresolved { 3 } else { 4 },
            msg: format!("publication verification failed: {}", problems.join("; ")),
            finding: unresolved.then(|| "JDEX-LINK-UNRESOLVED".to_string()),
        });
    }
    Ok(())
}

fn root_token(root: &Path) -> String {
    let resolved = crate::core::paths::s(&crate::core::paths::resolve(root));
    sha256_hex(resolved.as_bytes())[..12].to_string()
}

/// `_publish_worktree_marker(root, mid)`.
fn publish_worktree_marker(root: &Path, mid: &str) -> Result<PathBuf, E> {
    let common = PathBuf::from(gitcmd::out(root, &["rev-parse", "--git-common-dir"], true)?);
    let common = if common.is_absolute() {
        common
    } else {
        root.join(common)
    };
    Ok(crate::core::paths::resolve(&common).join(format!("atlas-jdex-publish-{mid}.json")))
}

/// `_owned_publish_worktree_path(root, mid, worktree)`.
fn owned_publish_worktree_path(root: &Path, mid: &str, worktree: &Path) -> bool {
    let token = root_token(root);
    let name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    worktree.is_absolute()
        && name(worktree) == "store"
        && worktree
            .parent()
            .is_some_and(|p| name(p) == format!("atlas-jdex-publish-{token}-{mid}"))
        && crate::core::paths::resolve(worktree) == worktree
        && outside(root, worktree)
}

/// `_publish_worktree_path(root, mid)`.
fn publish_worktree_path(root: &Path, mid: &str) -> Result<PathBuf, E> {
    let token = root_token(root);
    let fallback = crate::core::paths::resolve(&std::env::temp_dir())
        .join(format!("atlas-jdex-publish-{token}-{mid}"))
        .join("store");
    let marker = publish_worktree_marker(root, mid)?;
    if marker.is_file()
        && !marker.is_symlink()
        && let Ok(text) = std::fs::read(&marker)
        && let Ok(text) = String::from_utf8(text)
        && let Ok(record) = serde_json::from_str::<Value>(&text)
    {
        let Some(record) = record.as_object() else {
            return Ok(fallback);
        };
        let candidate = match record.get("worktree") {
            Some(Value::String(s)) => PathBuf::from(s),
            None => PathBuf::new(),
            Some(_) => return Ok(fallback),
        };
        let store = crate::core::paths::s(&crate::core::paths::resolve(root));
        if str_eq(record.get("store"), &store)
            && str_eq(record.get("migration_id"), mid)
            && owned_publish_worktree_path(root, mid, &candidate)
        {
            return Ok(candidate);
        }
    }
    Ok(fallback)
}

#[cfg(unix)]
mod sys {
    use std::os::raw::c_int;

    unsafe extern "C" {
        safe fn getuid() -> u32;
    }

    pub fn uid() -> u32 {
        getuid()
    }

    pub const O_DIRECTORY: c_int = if cfg!(not(any(target_os = "linux", target_os = "android"))) {
        0x100000
    } else if cfg!(any(target_arch = "aarch64", target_arch = "arm")) {
        0o40000
    } else {
        0o200000
    };
    pub const O_NOFOLLOW: c_int = if cfg!(not(any(target_os = "linux", target_os = "android"))) {
        0x0100
    } else if cfg!(any(target_arch = "aarch64", target_arch = "arm")) {
        0o100000
    } else {
        0o400000
    };
}

fn strerror_os(e: &std::io::Error, p: &Path) -> String {
    crate::core::jsonutil::oserror(e, p)
}

/// `_private_publish_parent(parent)`.
#[cfg(unix)]
fn private_publish_parent(parent: &Path) -> Result<(), E> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    let created = match std::fs::DirBuilder::new().mode(0o700).create(parent) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(e) => {
            return Err(E::cmd(
                4,
                format!("cannot create the publish worktree parent: {}", strerror_os(&e, parent)),
            ));
        }
    };
    let not_private = || {
        E::cmd(
            4,
            "publish worktree parent is not a private directory owned by this user",
        )
    };
    let fd = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(sys::O_DIRECTORY | sys::O_NOFOLLOW)
        .open(parent)
        .map_err(|_| not_private())?;
    let unavailable = |e: std::io::Error| {
        E::cmd(
            4,
            format!("publish worktree parent is unavailable: {}", strerror_os(&e, parent)),
        )
    };
    if created {
        fd.set_permissions(std::fs::Permissions::from_mode(0o700))
            .map_err(unavailable)?;
    }
    let info = fd.metadata().map_err(unavailable)?;
    let entry = std::fs::symlink_metadata(parent).map_err(unavailable)?;
    drop(fd);
    let mode = info.mode() & 0o7777;
    if !entry.is_dir()
        || (entry.dev(), entry.ino()) != (info.dev(), info.ino())
        || info.uid() != sys::uid()
        || mode & 0o077 != 0
        || mode & 0o700 != 0o700
    {
        return Err(not_private());
    }
    Ok(())
}

/// `_private_publish_parent(parent)` without POSIX ownership: Python creates the
/// directory, cannot `os.open` it (directories do not open on Windows) and
/// refuses, as this does.
#[cfg(not(unix))]
fn private_publish_parent(parent: &Path) -> Result<(), E> {
    match crate::fsx::mkdir_private(parent) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => {
            return Err(E::cmd(
                4,
                format!("cannot create the publish worktree parent: {}", strerror_os(&e, parent)),
            ));
        }
    }
    Err(E::cmd(
        4,
        "publish worktree parent is not a private directory owned by this user",
    ))
}

/// `_worktree_records(root)`.
fn worktree_records(root: &Path) -> Result<HashMap<String, Vec<String>>, E> {
    let mut records = HashMap::new();
    for fields in worktree_listing(root)? {
        if let Some(first) = fields.first()
            && let Some(path) = first.strip_prefix("worktree ")
        {
            records.insert(path.to_string(), fields[1..].to_vec());
        }
    }
    Ok(records)
}

fn show_json(root: &Path, spec: &str) -> Result<Option<Result<Value, String>>, E> {
    let proc = gitcmd::git(root, &["show", spec], false, None)?;
    if proc.code != 0 {
        return Ok(None);
    }
    Ok(Some(match std::str::from_utf8(&proc.stdout) {
        Err(_) => Err(pyval::utf8_decode_error(&proc.stdout).unwrap_or_default()),
        Ok(t) => crate::core::jsonutil::loads(t).map_err(|e| e.0),
    }))
}

/// `_cleanup_publish_worktree(root, mid, tip, pending, staged_data)`.
fn cleanup_publish_worktree(root: &Path, mid: &str, tip: &str, pending: &str, staged_data: &Obj) -> Result<(), E> {
    let marker = publish_worktree_marker(root, mid)?;
    let worktree = publish_worktree_path(root, mid)?;
    let wt_s = crate::core::paths::s(&worktree);
    if !marker.exists() && !marker.is_symlink() {
        if worktree.exists() || worktree.is_symlink() || worktree_records(root)?.contains_key(&wt_s) {
            return Err(E::cmd(
                4,
                "publish worktree path is occupied without this migration's ownership record",
            ));
        }
        return Ok(());
    }
    if marker.is_symlink() {
        return Err(E::cmd(4, "publish worktree ownership record crosses a symlink"));
    }
    let record = match read_text(&marker).and_then(|t| loads(&t)) {
        Ok(v) => v,
        Err(e @ (E::Os(_) | E::Unicode(_) | E::Json(_))) => {
            return Err(E::cmd(
                4,
                format!("publish worktree ownership record is unreadable: {}", e.msg()),
            ));
        }
        Err(e) => return Err(e),
    };
    let store = crate::core::paths::s(&crate::core::paths::resolve(root));
    let matches = record
        .as_object()
        .is_some_and(|o| str_eq(o.get("store"), &store) && str_eq(o.get("migration_id"), mid))
        && owned_publish_worktree_path(root, mid, &worktree);
    if !matches {
        return Err(E::cmd(
            4,
            "publish worktree ownership record does not match this migration",
        ));
    }
    let records = worktree_records(root)?;
    let Some(fields) = records.get(&wt_s) else {
        if worktree.exists() || worktree.is_symlink() {
            return Err(E::cmd(
                4,
                "cannot establish ownership of an unregistered publish worktree",
            ));
        }
        let parent = worktree.parent().unwrap_or(Path::new("/"));
        if parent.is_dir()
            && std::fs::read_dir(parent)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false)
        {
            return Err(E::cmd(4, "publish worktree parent contains unowned files"));
        }
        if parent.is_dir() {
            std::fs::remove_dir(parent).map_err(|e| E::Os(strerror_os(&e, parent)))?;
        }
        std::fs::remove_file(&marker).map_err(|e| E::Os(strerror_os(&e, &marker)))?;
        return Ok(());
    };
    if crate::core::paths::resolve(&worktree) != worktree
        || !outside(root, &worktree)
        || fields.iter().any(|f| f.starts_with("locked"))
    {
        return Err(E::cmd(4, "cannot establish ownership of the stale publish worktree"));
    }
    let head = fields
        .iter()
        .find_map(|f| f.strip_prefix("HEAD "))
        .unwrap_or("")
        .to_string();
    let receipt_path = format!("{MIGRATION_DIR}/{mid}.json");
    let expected = if head == tip {
        staged_data.clone()
    } else if !pending.is_empty()
        && head == pending
        && gitcmd::out(root, &["show", "-s", "--format=%P", pending], true)? == tip
    {
        let mut d = staged_data.clone();
        d.insert("published_revision".into(), json!(tip));
        d
    } else {
        return Err(E::cmd(
            4,
            "stale publish worktree does not match this migration's revisions",
        ));
    };
    match show_json(root, &format!("{head}:{receipt_path}"))? {
        None => return Err(E::cmd(4, "stale publish worktree has no migration receipt")),
        Some(Err(e)) => return Err(E::cmd(4, format!("stale publish worktree receipt is invalid: {e}"))),
        Some(Ok(v)) => {
            if !pyval::eq(&v, &Value::Object(expected)) {
                return Err(E::cmd(
                    4,
                    "stale publish worktree receipt does not match this migration",
                ));
            }
        }
    }
    gitcmd::git(root, &["worktree", "remove", "--force", &wt_s], true, None)?;
    std::fs::remove_file(&marker).map_err(|e| E::Os(strerror_os(&e, &marker)))?;
    if let Some(parent) = worktree.parent()
        && let Err(e) = std::fs::remove_dir(parent)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(E::Os(strerror_os(&e, parent)));
    }
    Ok(())
}

/// `_finish_published(...)`.
#[allow(clippy::too_many_arguments)]
fn finish_published(
    root: &Path,
    mid: &str,
    base: &str,
    tip: &str,
    pending: &str,
    digest: &str,
    staged_data: &Obj,
    flag: Option<&str>,
    now: Option<&str>,
) -> Result<(), E> {
    if pending.is_empty()
        || migration_refs::remote_oid(root, migration_refs::ATLAS)?.as_deref() != Some(pending)
        || migration_refs::remote_oid(root, migration_refs::LOCK)?.is_some()
        || gitcmd::head_commit(root).as_deref() != Some(pending)
        || gitcmd::out(root, &["symbolic-ref", "-q", "HEAD"], false)? != migration_refs::ATLAS
    {
        return Err(E::cmd(4, "completed publication state is not verified"));
    }
    if gitcmd::out(root, &["show", "-s", "--format=%P", pending], true)? != tip {
        return Err(E::cmd(4, "published commit does not extend this migration"));
    }
    let mut final_data = staged_data.clone();
    final_data.insert("published_revision".into(), json!(tip));
    let receipt_path = format!("{MIGRATION_DIR}/{mid}.json");
    match show_json(root, &format!("{pending}:{receipt_path}"))? {
        None => return Err(E::cmd(4, "published migration receipt is missing")),
        Some(Err(e)) => return Err(E::cmd(4, format!("published migration receipt is invalid: {e}"))),
        Some(Ok(v)) => {
            if !pyval::eq(&v, &Value::Object(final_data.clone())) {
                return Err(E::cmd(4, "published migration receipt does not match this migration"));
            }
        }
    }
    if migration_refs::remote_oid(root, &format!("refs/tags/atlas-migration/pre-jdex-{mid}"))?.as_deref() != Some(base)
        || migration_refs::remote_oid(root, migration_refs::LOCK)?.is_some()
    {
        return Err(E::cmd(4, "remote migration baseline or lock state changed"));
    }
    let verification = verify_migration(
        root,
        mid,
        &Value::Object(final_data),
        VerifyOpts {
            mesh_root: Some(root),
            fleet_policy: flag,
            now,
            skip_lineage: false,
        },
    )?;
    if !truthy(verification.get("ok")) {
        let problems: Vec<String> = match verification.get("problems") {
            Some(Value::Array(a)) => a.iter().map(pyval::str_).collect(),
            _ => Vec::new(),
        };
        return Err(E::cmd(
            4,
            format!("publication verification failed: {}", problems.join("; ")),
        ));
    }
    let local_lock_ref = format!("refs/atlas-client-lock/{mid}");
    let local_lock = verify_ref(root, &local_lock_ref)?;
    if !local_lock.is_empty() {
        match migration_refs::check_blob(root, &local_lock, mid, digest) {
            Ok(_) => {}
            Err(migration_refs::RefsError::Git(_)) => {
                return Err(E::cmd(4, "local migration lock is not owned by this migration"));
            }
            Err(e) => return Err(e.into()),
        }
        gitcmd::git(root, &["update-ref", "-d", &local_lock_ref, &local_lock], true, None)?;
    }
    if migration_refs::remote_oid(root, migration_refs::LOCK)?.is_some() {
        return Err(E::cmd(4, "another checkout acquired the migration lock"));
    }
    gitcmd::git(
        root,
        &[
            "update-ref",
            "-d",
            &format!("refs/atlas-client-publication/{mid}"),
            pending,
        ],
        true,
        None,
    )?;
    Ok(())
}

/// `migrate_publish(...)`.
pub(crate) fn publish(
    receipt: &str,
    root: Option<&str>,
    local_only: bool,
    as_json: bool,
    flag: Option<&str>,
    now: Option<&str>,
) -> i32 {
    let title = "migrate --publish";
    let r = store_root(root);
    let mut payload = obj(vec![("ok", json!(false))]);
    let mut lock = None;
    let mut pending = String::new();
    let res = publish_inner(
        &r,
        receipt,
        local_only,
        flag,
        now,
        &mut lock,
        &mut pending,
        &mut payload,
    );
    if let Some(l) = &lock {
        release_store_lock(l);
    }
    let suffix = if pending.is_empty() {
        ""
    } else {
        "; publication unverified, retry --publish"
    };
    match res {
        Ok(()) => {
            emit(&payload, as_json, title);
            0
        }
        Err(E::Cmd { code, msg, finding }) => {
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(format!("{msg}{suffix}")));
            payload.insert("code".into(), opt_value(finding));
            emit(&payload, as_json, title);
            code
        }
        Err(
            e @ (E::Os(_)
            | E::Unicode(_)
            | E::Json(_)
            | E::Git(_)
            | E::Policy(_)
            | E::Jdex(_)
            | E::Value(_)
            | E::Reused(_)),
        ) => {
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(format!("{}{suffix}", e.msg())));
            emit(&payload, as_json, title);
            4
        }
        Err(e) => crash(&e),
    }
}

#[allow(clippy::too_many_arguments)]
fn publish_inner(
    r: &Path,
    receipt: &str,
    local_only: bool,
    flag: Option<&str>,
    now: Option<&str>,
    lock: &mut Option<StoreLock>,
    pending: &mut String,
    payload: &mut Obj,
) -> Result<(), E> {
    static DIGEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^sha256:[0-9a-f]{64}$").unwrap());
    static REVISION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[0-9a-f]{40}|[0-9a-f]{64})$").unwrap());
    if local_only {
        return Err(E::cmd(
            6,
            "--publish is refused under --local-only; publish through the store's normal workflow",
        ));
    }
    let mid = receipt_id(receipt)?;
    let branch = format!("atlas-migration/{mid}");
    if !branch_exists(r, &branch)? {
        return Err(E::cmd(2, format!("no local migration branch {branch}")));
    }
    let tip = gitcmd::out(r, &["rev-parse", &format!("refs/heads/{branch}^{{commit}}")], true)?;
    let rp_rel = format!("{MIGRATION_DIR}/{mid}.json");
    let data = loads(&gitcmd::out(r, &["show", &format!("{tip}:{rp_rel}")], true)?)?;
    let current_schema = load_schema(r).unwrap_or_default();
    let store_key = atlas_id(&current_schema);
    let binding = receipt_binding_problems(&data, &mid, &store_key);
    if !binding.is_empty() {
        return Err(E::cmd(
            4,
            format!("migration receipt is not bound to this store: {}", binding.join("; ")),
        ));
    }
    let mut data = data.as_object().cloned().unwrap_or_default();
    let staged_data = data.clone();
    if truthy(data.get("local_only"))
        || str_eq(
            current_schema.get("confidentiality_boundary"),
            "confidential_local_only",
        )
    {
        return Err(E::cmd(
            6,
            "confidential_local_only stores are never published by the tool",
        ));
    }
    let digest = match data.get("plan_digest") {
        Some(Value::String(d)) if DIGEST.is_match(d) => d.clone(),
        _ => String::new(),
    };
    if digest.is_empty()
        || !str_eq(data.get("baseline_tag"), &format!("atlas-migration/pre-jdex-{mid}"))
        || !str_eq(data.get("branch"), &branch)
        || !matches!(data.get("published_revision"), None | Some(Value::Null))
    {
        return Err(E::cmd(
            4,
            "staged receipt does not identify the expected plan, baseline and branch",
        ));
    }
    *lock = Some(acquire_lock(r, &format!("resume:jdex-publish {mid} {digest}"))?);
    check_publish_boundary(r, flag, now)?;
    let head = gitcmd::head_commit(r);
    let base = match data.get("base_revision") {
        Some(Value::String(b)) if REVISION.is_match(b) => Some(b.clone()),
        _ => None,
    };
    let publication_ref = format!("refs/atlas-client-publication/{mid}");
    *pending = verify_ref(r, &publication_ref)?;
    if !dirty(r)?.is_empty() {
        return Err(E::cmd(5, "working tree is not clean"));
    }
    if gitcmd::out(r, &["symbolic-ref", "-q", "HEAD"], false)? != migration_refs::ATLAS {
        return Err(E::cmd(4, "publication requires the local atlas branch"));
    }
    let head_ok = |b: &str| head.as_deref() == Some(b) || (head.is_some() && head.as_deref() == Some(pending.as_str()));
    let Some(base) = base.filter(|b| head_ok(b)) else {
        return Err(E::cmd(
            4,
            "migration revision is not a fast-forward of the current store",
        ));
    };
    if !is_ancestor(r, &base, &tip)? {
        return Err(E::cmd(
            4,
            "migration revision is not a fast-forward of the current store",
        ));
    }
    let head = head.unwrap_or_default();
    if gitcmd::git(r, &["remote", "get-url", "origin"], false, None)?.code != 0 {
        return Err(E::cmd(4, "publication requires origin"));
    }
    let remote = migration_refs::remote_oid(r, migration_refs::ATLAS)?;
    cleanup_publish_worktree(r, &mid, &tip, pending, &staged_data)?;
    if !pending.is_empty()
        && remote.as_deref() == Some(pending.as_str())
        && migration_refs::remote_oid(r, migration_refs::LOCK)?.is_none()
    {
        finish_published(r, &mid, &base, &tip, pending, &digest, &staged_data, flag, now)?;
        for (k, v) in [
            ("ok", json!(true)),
            ("migration_id", json!(mid)),
            ("published_revision", json!(tip)),
            ("commit", json!(pending.clone())),
            ("pushed", json!(true)),
            ("compliance_state", json!("validated")),
            ("recovered", json!(true)),
        ] {
            payload.insert(k.into(), v);
        }
        return Ok(());
    }
    let published: Option<String> =
        (!pending.is_empty() && remote.as_deref() == Some(pending.as_str())).then(|| pending.clone());
    migration_refs::check_cutover(r, &mid, &base, &digest, published.as_deref())?;
    let wt = publish_worktree_path(r, &mid)?;
    let marker = publish_worktree_marker(r, &mid)?;
    if !outside(r, &wt) {
        return Err(E::cmd(4, "publish worktree must be outside the store"));
    }
    if wt.exists() || wt.is_symlink() || marker.exists() || marker.is_symlink() {
        return Err(E::cmd(4, "publish worktree path is occupied"));
    }
    private_publish_parent(wt.parent().unwrap_or(Path::new("/")))?;
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
            .map_err(|e| E::Os(strerror_os(&e, &marker)))?;
        let record = json!({
            "store": crate::core::paths::s(&crate::core::paths::resolve(r)),
            "migration_id": mid,
            "worktree": crate::core::paths::s(&wt),
        });
        f.write_all(pyjson::dumps_with(&record, &Opts::default()).as_bytes())
            .map_err(|e| E::Os(strerror_os(&e, &marker)))?;
    }
    let wt_s = crate::core::paths::s(&wt);
    let mut candidate = Obj::new();
    let mut publication = String::new();
    let staged = (|| -> Result<(), E> {
        gitcmd::git(r, &["worktree", "add", "-q", "--detach", &wt_s, &tip], true, None)?;
        let inner = (|| -> Result<(), E> {
            if symlinked(&wt, &rp_rel) {
                return Err(E::cmd(4, "migration receipt crosses a symlink"));
            }
            candidate = load_schema(&wt).unwrap_or_default();
            if atlas_id(&candidate) != store_key {
                // Fleet policy is checked against the current identity; a candidate may not change it.
                return Err(E::cmd(4, "migration changes the store atlas_id; publication refused"));
            }
            if str_eq(candidate.get("confidentiality_boundary"), "confidential_local_only") {
                return Err(E::cmd(
                    6,
                    "confidential_local_only stores are never published by the tool",
                ));
            }
            data.insert("published_revision".into(), json!(tip));
            write_text(
                &wt.join(&rp_rel),
                &format!("{}\n", pyjson::dumps2(&Value::Object(data.clone()))),
            )?;
            gitcmd::git(&wt, &["add", "--", &rp_rel], true, None)?;
            require_verified(&wt, r, &mid, &data, flag, now)?;
            if gitcmd::out(&wt, &["show", "-s", "--format=%P", &tip], true)? != base {
                return Err(E::cmd(4, "expected a single migration commit on the planned baseline"));
            }
            check_publish_boundary(r, flag, now)?;
            migration_refs::check_cutover(r, &mid, &base, &digest, published.as_deref())?;
            if gitcmd::head_commit(r).as_deref() != Some(head.as_str())
                || gitcmd::out(r, &["symbolic-ref", "HEAD"], true)? != migration_refs::ATLAS
                || gitcmd::out(r, &["rev-parse", &format!("refs/heads/{branch}")], true)? != tip
            {
                return Err(E::cmd(4, "store HEAD changed during publication verification"));
            }
            let expected_tree = gitcmd::out(&wt, &["write-tree"], true)?;
            if pending.is_empty() {
                gitcmd::git(
                    &wt,
                    &["commit", "-q", "-m", &format!("atlas jdex migrate: publish {mid}")],
                    true,
                    None,
                )?;
                *pending = gitcmd::out(&wt, &["rev-parse", "HEAD"], true)?;
                // Keep the exact receipt commit across a crash or an ambiguous push response.
                gitcmd::git(r, &["update-ref", &publication_ref, pending, ""], true, None)?;
            }
            publication = pending.clone();
            if gitcmd::out(r, &["show", "-s", "--format=%P", &publication], true)? != tip
                || gitcmd::out(r, &["rev-parse", &format!("{publication}^{{tree}}")], true)? != expected_tree
            {
                return Err(E::cmd(
                    4,
                    "pending publication differs from the staged migration and receipt",
                ));
            }
            if head == base {
                gitcmd::git(r, &["merge", "-q", "--ff-only", &publication], true, None)?;
            }
            Ok(())
        })();
        let cleaned = cleanup_publish_worktree(r, &mid, &tip, pending, &staged_data);
        inner?;
        cleaned
    })();
    if let Err(e) = staged {
        if marker.exists() {
            cleanup_publish_worktree(r, &mid, &tip, pending, &staged_data)?;
        }
        return Err(e);
    }
    if published.is_none()
        && let Err(e) = gitcmd::git(
            r,
            &[
                "push",
                "-q",
                "origin",
                &format!("{publication}:{}", migration_refs::ATLAS),
            ],
            true,
            None,
        )
    {
        if head == base
            && migration_refs::remote_oid(r, migration_refs::ATLAS)?.as_deref() == Some(base.as_str())
            && gitcmd::head_commit(r).as_deref() == Some(publication.as_str())
            && gitcmd::out(r, &["symbolic-ref", "HEAD"], true)? == migration_refs::ATLAS
        {
            gitcmd::git(r, &["reset", "-q", "--keep", &base], true, None)?;
        }
        return Err(E::cmd(4, format!("push failed: {}", e.0)));
    }
    gitcmd::git(
        r,
        &["fetch", "-q", "--no-tags", "origin", migration_refs::ATLAS],
        true,
        None,
    )?;
    if gitcmd::out(r, &["rev-parse", "FETCH_HEAD"], true)? != publication
        || gitcmd::head_commit(r).as_deref() != Some(publication.as_str())
    {
        return Err(E::cmd(
            4,
            "fetched atlas tip or local HEAD differs from publication commit",
        ));
    }
    let mut problems = consumer_problems(r, &data);
    let links = crate::core::compile_v015::link_findings(r, &candidate, true, None);
    if !problems.is_empty() || !links.is_empty() {
        let link_values: Vec<Value> = links.iter().cloned().map(Value::Object).collect();
        let is_unresolved = !problems.is_empty() || unresolved(&link_values);
        problems.extend(
            links
                .iter()
                .map(|f| format!("{}: {}", pstr(f.get("code")), pstr(f.get("msg")))),
        );
        let finding = if is_unresolved {
            Some("JDEX-LINK-UNRESOLVED".to_string())
        } else {
            Some(pstr(links[0].get("code")))
        };
        return Err(E::Cmd {
            code: if is_unresolved { 3 } else { 4 },
            msg: problems.join("; "),
            finding,
        });
    }
    migration_refs::check_cutover(r, &mid, &base, &digest, Some(&publication))?;
    migration_refs::release(r, &mid, &digest)?;
    gitcmd::git(r, &["update-ref", "-d", &publication_ref, &publication], true, None)?;
    pending.clear();
    for (k, v) in [
        ("ok", json!(true)),
        ("migration_id", json!(mid)),
        ("published_revision", json!(tip)),
        ("commit", json!(publication)),
        ("pushed", json!(true)),
        ("compliance_state", json!("validated")),
    ] {
        payload.insert(k.into(), v);
    }
    Ok(())
}

/// `_reverse_plan(root, mid, data, parent, day)`.
fn reverse_plan(
    root: &Path,
    mid: &str,
    data: &Obj,
    parent: &str,
    day: &str,
) -> Result<(mvcmd::Plan, redirects::Redirects), E> {
    let mapping = migration_history::reverse_files(root, data, parent)?;
    let files_list = gitcmd::tracked_files(root)?;
    let files: HashSet<String> = files_list.iter().cloned().collect();
    let (red, err) = redirects::load(root);
    if let Some(err) = err {
        return Err(E::cmd(3, err));
    }
    let mut red = red.unwrap_or_default();
    let mut omap = mvcmd::OrderedMap::default();
    for (k, v) in mapping.iter() {
        omap.insert(k.clone(), v.clone());
    }
    let mut plan = mvcmd::Plan {
        base_revision: Some(parent.to_string()),
        moves: Vec::new(),
        rewrites: mvcmd::OrderedMap::default(),
        rewrite_counts: Vec::new(),
        redirects_flattened: 0,
        unresolved: Vec::new(),
        mapping: omap,
    };
    for (src, dst) in mapping.iter() {
        mvcmd::check_path(root, src, "migrated file")?;
        mvcmd::check_path(root, dst, "original file")?;
        if !files.contains(src) || !root.join(src).is_file() || root.join(dst).exists() {
            return Err(E::cmd(
                3,
                format!("missing {src} or occupied {dst}; steward resolution required"),
            ));
        }
        plan.moves.push(obj(vec![
            ("from", json!(src)),
            ("to", json!(dst)),
            ("raw", json!(raw::is_raw_path(src))),
            ("blob_oid", opt_value(gitcmd::blob_oid_head(root, src)?)),
        ]));
    }
    let mut links: Vec<(String, String)> = Vec::new();
    let set_link = |links: &mut Vec<(String, String)>, k: &str, v: &str| match links.iter_mut().find(|(a, _)| a == k) {
        Some(slot) => slot.1 = v.to_string(),
        None => links.push((k.to_string(), v.to_string())),
    };
    let moves = match data.get("moves") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    for m in &moves {
        let (src, dst) = (pstr(m.get("to")), pstr(m.get("from")));
        let lineage: Vec<usize> = red
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let e = e.as_object()?;
                (!truthy(e.get("restored_at"))
                    && str_eq(e.get("from"), &dst)
                    && str_eq(e.get("to"), &src)
                    && str_eq(e.get("migration_id"), mid)
                    && str_eq(e.get("reason"), "jdex-migration"))
                .then_some(i)
            })
            .collect();
        if lineage.len() != 1 || root.join(&dst).exists() {
            return Err(E::cmd(
                3,
                format!("conflicting lineage for {dst}; steward resolution required"),
            ));
        }
        if let Some(Value::Object(e)) = red.entries.get_mut(lineage[0]) {
            e.insert("restored_at".into(), json!(day));
        }
        let prefix = format!("{src}/");
        let later: Vec<&String> = files
            .iter()
            .filter(|p| !mapping.contains_key(p) && p.starts_with(&prefix))
            .collect();
        if later.is_empty() {
            set_link(&mut links, &src, &dst);
            continue;
        }
        for (new, old) in mapping.iter() {
            if !new.starts_with(&prefix) {
                continue;
            }
            let folder = dirname(new);
            let mut remaining: Vec<&String> = later
                .iter()
                .copied()
                .filter(|p| dirname(p) == folder && p.ends_with(".md") && !raw::is_raw_path(p))
                .collect();
            remaining.sort();
            if basename(new) == "index.md" && !remaining.is_empty() {
                // Keep this navigation address live; the edited index itself travels back.
                let mut text = format!(
                    "# Index\n\n- [Restored index](<{}>)\n",
                    mvcmd::relpath(old, if folder.is_empty() { "." } else { folder })
                );
                for p in remaining {
                    let name = basename(p);
                    let stem = match name.rfind('.') {
                        Some(i) if i > 0 => &name[..i],
                        _ => name,
                    };
                    text.push_str(&format!("- [{stem}](<{name}>)\n"));
                }
                plan.rewrites.insert(new.clone(), text);
            } else {
                set_link(&mut links, new, old);
            }
        }
    }
    for (src, dst) in &links {
        red = redirects::append(
            Some(red),
            src,
            dst,
            day,
            "migration-rollback",
            &[("migration_id", json!(mid))],
        )
        .0;
    }
    let link_map = redirects::Mapping {
        order: links.iter().map(|(k, _)| k.clone()).collect(),
        to: links.iter().cloned().collect(),
    };
    let remap = |path: &str| -> String {
        if let Some(v) = mapping.get(path).filter(|v| !v.is_empty()) {
            return v.clone();
        }
        match redirects::step(&link_map, path) {
            Some(v) if !v.is_empty() => v,
            _ => path.to_string(),
        }
    };
    for path in &files_list {
        if !path.ends_with(".md") || raw::is_raw_path(path) || symlinked(root, path) {
            continue;
        }
        let target = mapping.get(path).cloned().unwrap_or_else(|| path.clone());
        let text = read_text(&root.join(path))?;
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let (new_text, count) = mvcmd::rewrite_text(&text, path, &target, &remap, &files, "2.0");
        if count != 0 {
            plan.rewrites.insert(target, new_text);
        }
    }
    Ok((plan, red))
}

/// `migrate_rollback(...)`.
pub(crate) fn rollback(
    receipt: &str,
    root: Option<&str>,
    dry_run: bool,
    local_only: bool,
    now: Option<&str>,
    as_json: bool,
    flag: Option<&str>,
) -> i32 {
    let title = "migrate --rollback";
    let r = store_root(root);
    let mut payload = obj(vec![("ok", json!(false)), ("dry_run", json!(dry_run))]);
    let mut lock = None;
    let mut wt: Option<PathBuf> = None;
    let mut temporary: Option<PathBuf> = None;
    let res = rollback_inner(
        &r,
        receipt,
        dry_run,
        local_only,
        now,
        flag,
        &mut lock,
        &mut wt,
        &mut temporary,
        &mut payload,
    );
    if let Some(l) = &lock {
        release_store_lock(l);
    }
    let mut res = res;
    if let Some(w) = &wt
        && let Err(e) = gitcmd::git(
            &r,
            &["worktree", "remove", "--force", &crate::core::paths::s(w)],
            true,
            None,
        )
        && res.is_ok()
    {
        res = Err(E::Other(e.0));
    }
    if let Some(t) = &temporary {
        let _ = std::fs::remove_dir_all(t);
    }
    match res {
        Ok(()) => {
            emit(&payload, as_json, title);
            0
        }
        Err(e) => {
            let code = match &e {
                E::Cmd { code, .. } => *code,
                E::Mv(_) | E::Reused(_) => 3,
                E::Os(_) | E::Unicode(_) | E::Json(_) | E::Git(_) | E::Policy(_) | E::Jdex(_) | E::Value(_) => 4,
                _ => return crash(&e),
            };
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(e.msg()));
            emit(&payload, as_json, title);
            code
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rollback_inner(
    r: &Path,
    receipt: &str,
    dry_run: bool,
    local_only: bool,
    now: Option<&str>,
    flag: Option<&str>,
    lock: &mut Option<StoreLock>,
    wt_slot: &mut Option<PathBuf>,
    temporary: &mut Option<PathBuf>,
    payload: &mut Obj,
) -> Result<(), E> {
    *lock = Some(
        match crate::core::schema_upgrade::acquire_store_lock(r, "jdex-rollback") {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(E::cmd(3, "store writer lock is busy"));
            }
            Err(e) => {
                return Err(E::Os(crate::core::jsonutil::oserror(
                    &e,
                    &r.join(crate::core::schema_upgrade::LOCK_NAME),
                )));
            }
        },
    );
    let base = gitcmd::head_commit(r);
    let mid = receipt_id(receipt)?;
    let when = fleet_policy::parse_now(now)?;
    let branch = format!("atlas-migration/{mid}");
    let Some(base) = base.filter(|_| {
        gitcmd::out(r, &["symbolic-ref", "-q", "HEAD"], false).ok().as_deref() == Some(migration_refs::ATLAS)
    }) else {
        return Err(E::cmd(3, "rollback requires the local atlas branch"));
    };
    let rp_rel = format!("{MIGRATION_DIR}/{mid}.json");
    if symlinked(r, &rp_rel) {
        return Err(E::cmd(4, "migration receipt crosses a symlink"));
    }
    let published = r.join(&rp_rel).is_file();
    if !published && !branch_exists(r, &branch)? {
        return Err(E::cmd(2, format!("migration {mid} is neither published nor staged")));
    }
    let rollback_rel = format!("{MIGRATION_DIR}/{mid}.rollback.json");
    if symlinked(r, &rollback_rel) {
        return Err(E::cmd(4, "rollback receipt crosses a symlink"));
    }
    if r.join(&rollback_rel).exists() {
        return Err(E::cmd(3, format!("migration {mid} is already rolled back")));
    }
    if !dirty(r)?.is_empty() {
        return Err(E::cmd(3, "working tree is not clean"));
    }
    let text = if published {
        read_text(&r.join(&rp_rel))?
    } else {
        gitcmd::out(r, &["show", &format!("{branch}:{rp_rel}")], true)?
    };
    let data = loads(&text)?;
    let current_schema = super::schema_or(r, 4)?;
    let binding = receipt_binding_problems(&data, &mid, &atlas_id(&current_schema));
    if !binding.is_empty() {
        return Err(E::cmd(
            4,
            format!("migration receipt is not bound to this store: {}", binding.join("; ")),
        ));
    }
    let data = data.as_object().cloned().unwrap_or_default();
    if truthy(data.get("local_only")) && !local_only {
        return Err(E::cmd(6, "this migration requires --local-only"));
    }
    if !local_only {
        check_publish_boundary(r, flag, now)?;
    }
    let publication_ref = format!("refs/atlas-client-publication/{mid}");
    let pending = verify_ref(r, &publication_ref)?;
    if published && !pending.is_empty() {
        return Err(E::cmd(3, "publication unverified; retry --publish before rollback"));
    }
    if !published {
        if local_only != truthy(data.get("local_only")) {
            return Err(E::cmd(
                6,
                "cannot release the coordinated migration lock under --local-only",
            ));
        }
        for (k, v) in [
            ("ok", json!(true)),
            ("migration_id", json!(mid)),
            ("published", json!(false)),
            ("deleted_branch", json!(branch)),
        ] {
            payload.insert(k.into(), v);
        }
        if !dry_run {
            if !local_only {
                let remote = migration_refs::remote_oid(r, migration_refs::ATLAS)?;
                if !pyval::eq(&opt_value(remote), data.get("base_revision").unwrap_or(&Value::Null)) {
                    return Err(E::cmd(
                        3,
                        "remote atlas differs from baseline; reconcile publication before rollback",
                    ));
                }
                let digest = match data.get("plan_digest") {
                    Some(v) => pyval::str_(v),
                    None => "None".into(),
                };
                migration_refs::release(r, &mid, &digest)?;
                if !pending.is_empty() {
                    gitcmd::git(r, &["update-ref", "-d", &publication_ref, &pending], true, None)?;
                }
            }
            gitcmd::git(r, &["branch", "-D", &branch], true, None)?;
        }
        return Ok(());
    }
    if !str_eq(data.get("baseline_tag"), &format!("atlas-migration/pre-jdex-{mid}")) {
        return Err(E::cmd(4, "migration receipt baseline_tag is missing or invalid"));
    }
    let baseline = format!("refs/tags/{}", pstr(data.get("baseline_tag")));
    if !str_eq(
        data.get("base_revision"),
        &gitcmd::out(r, &["rev-parse", &baseline], true)?,
    ) {
        return Err(E::cmd(4, "baseline tag does not match the receipt revision"));
    }
    let listing = gitcmd::out(
        r,
        &["ls-tree", "--name-only", &baseline, "--", CONTRACT_NAME, SCHEMA_NAME],
        true,
    )?;
    let baseline_files = crate::util::splitlines(&listing);
    if baseline_files.len() != 1 {
        return Err(E::cmd(4, "pre-migration tag must contain exactly one store contract"));
    }
    let baseline_contract = loads(&gitcmd::out(
        r,
        &["show", &format!("{baseline}:{}", baseline_files[0])],
        true,
    )?)?;
    let baseline_caps = match baseline_contract.get("capabilities") {
        Some(v) if pyval::truthy(v) => v.as_object().cloned().unwrap_or_default(),
        _ => Obj::new(),
    };
    let day = today(&when);
    let (plan, red) = reverse_plan(r, &mid, &data, &base, &day)?;
    payload.insert("migration_id".into(), json!(mid));
    payload.insert("published".into(), json!(true));
    payload.insert(
        "moves".into(),
        Value::Array(
            plan.mapping
                .items
                .iter()
                .map(|(k, v)| json!({"from": k, "to": v}))
                .collect(),
        ),
    );
    if dry_run {
        payload.insert("ok".into(), json!(true));
        return Ok(());
    }
    let tmp = crate::util::mkdtemp("atlas-jdex-rollback-").map_err(|e| E::Os(e.to_string()))?;
    *temporary = Some(tmp.clone());
    let stage = tmp.join("store");
    if !outside(r, &stage) {
        return Err(E::cmd(4, "rollback worktree must be outside the store"));
    }
    let stage_s = crate::core::paths::s(&stage);
    gitcmd::git(r, &["worktree", "add", "-q", "--detach", &stage_s, &base], true, None)?;
    *wt_slot = Some(stage.clone());
    let wt = stage;
    mesh_context(&wt, r, || -> Result<(), E> {
        let _guard = migration_history::staging_rollback(&wt);
        let (contract_path, mut contract) = load_contract(&wt)?;
        let mut caps = match contract.get("capabilities") {
            Some(Value::Object(c)) => c.clone(),
            None => Obj::new(),
            Some(_) => return Err(E::Other("capabilities is not an object".into())),
        };
        match baseline_caps.get("jdex") {
            Some(j) => {
                caps.insert("jdex".into(), j.clone());
            }
            None => {
                caps.shift_remove("jdex");
            }
        }
        contract.insert("capabilities".into(), Value::Object(caps));
        write_contract(&contract_path, &contract)?;
        let name = contract_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        gitcmd::git(&wt, &["add", "--", &name], true, None)?;
        if !plan.moves.is_empty() {
            let eo = ExecOpts {
                no_commit: true,
                message: "",
                validate: false,
                fleet_policy: None,
                now: None,
            };
            mvcmd::execute(&wt, &current_schema, &plan, &red, &eo)?;
        }
        let rb = obj(vec![
            ("receipt_version", json!(1)),
            ("rollback_of", json!(mid)),
            ("store_key", data.get("store_key").cloned().unwrap_or(Value::Null)),
            ("rolled_back_at", json!(utc_stamp(&when))),
            ("tool_version", json!(tool_version())),
            ("base_revision", json!(base)),
            ("moves_reverted", json!(plan.moves.len())),
            ("published_rollback", json!(true)),
        ]);
        write_text(
            &wt.join(&rollback_rel),
            &format!("{}\n", pyjson::dumps2(&Value::Object(rb))),
        )?;
        gitcmd::git(&wt, &["add", "--", &rollback_rel], true, None)?;
        let problems = consumer_problems(r, &data);
        if !problems.is_empty() {
            return Err(E::cmd(4, problems.join("; ")));
        }
        if staged_raw_oids(&wt)? != raw_oids(r, &base)?
            || !migration_history::validated_rollbacks(&wt, &pstr(data.get("store_key"))).contains(&mid)
        {
            return Err(E::cmd(4, "rollback does not prove a complete reversal"));
        }
        let (code, critical) = mvcmd::compile_exit(&wt, flag, now);
        if code != 0 {
            let detail: Vec<String> = critical.iter().take(3).map(|c| critical_line(c, false)).collect();
            return Err(E::cmd(
                4,
                format!("compile --migration-check failed: {}", detail.join("; ")),
            ));
        }
        if gitcmd::head_commit(r).as_deref() != Some(base.as_str())
            || gitcmd::out(r, &["symbolic-ref", "HEAD"], true)? != migration_refs::ATLAS
        {
            return Err(E::cmd(3, "atlas changed during rollback"));
        }
        gitcmd::git(
            &wt,
            &["commit", "-q", "-m", &format!("atlas jdex migrate: rollback {mid}")],
            true,
            None,
        )?;
        let head = gitcmd::out(&wt, &["rev-parse", "HEAD"], true)?;
        gitcmd::git(r, &["merge", "-q", "--ff-only", &head], true, None)?;
        Ok(())
    })?;
    payload.insert("ok".into(), json!(true));
    payload.insert("commit".into(), opt_value(gitcmd::head_commit(r)));
    payload.insert(
        "rollback_receipt".into(),
        json!(format!("{MIGRATION_DIR}/{mid}.rollback.json")),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ulid_shape_and_time_prefix() {
        let t = fleet_policy::parse_now(Some("2026-01-02T03:04:05Z")).unwrap();
        let a = ulid(&t);
        assert_eq!(a.len(), 26);
        assert!(a.bytes().all(|b| CROCKFORD.contains(&b)));
        assert_eq!(&a[..10], &ulid(&t)[..10]);
        assert!(super::super::receipt_id(&a).is_ok());
    }

    #[test]
    fn digest_ignores_digest_key() {
        let mut p = obj(vec![("b", json!(1)), ("a", json!("é"))]);
        let d = plan_digest(&p);
        assert_eq!(d, format!("sha256:{}", sha256_hex("{\"a\":\"é\",\"b\":1}".as_bytes())));
        p.insert("digest".into(), json!(d.clone()));
        assert_eq!(plan_digest(&p), d);
    }
}

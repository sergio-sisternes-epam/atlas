//! `atlas jdex migrate` (plan / apply / publish / rollback) — part of the
//! `jdex_cmd.py` port.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::{
    E, MIGRATION_DIR, Obj, acquire_lock, atlas_id, boundary, consumer_problems, crash, critical_line, dirty, emit,
    emit_error, find_pos, load_contract, loads, mesh_context, mkdirs, obj, opt_value, outside, project, pstr, raw_oids,
    read_text, receipt_binding_problems, receipt_id, symlinked, today, tool_version, truthy, update_registry_entry,
    utc_stamp, verify_migration, write_contract, write_text,
};
use crate::commands::mv::{self as mvcmd, ExecOpts, MvError, PlanOpts};
use crate::core::capabilities::effective;
use crate::core::fleet_policy::{self, Instant};
use crate::core::jdex::{self, Registry};
use crate::core::paths::{CONTRACT_NAME, SCHEMA_NAME, store_root};
use crate::core::schema::{CAPABILITY_RELEASE, load_schema};
use crate::core::schema_upgrade::{StoreLock, release_store_lock};
use crate::core::{gitcmd, pyval, raw, redirects, xref};
use crate::pyjson::{self, Opts};
use crate::util::sha256_hex;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const RESERVED_SRC: [&str; 5] = ["CONTRACT.json", "SCHEMA.json", "index.md", "log.md", "atlas-mesh.json"];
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
    {
        let tmp = crate::util::mkdtemp("atlas-jdex-plan-").map_err(|e| E::Os(e.to_string()))?;
        let p = tmp.join("jdex.md");
        let res = write_text(&p, &reg_text)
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
    }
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
    for row in read_mapping(mapping_path)? {
        let src = mvcmd::norm(row.get("src").and_then(Value::as_str).unwrap_or_default());
        let top = src.split('/').next().unwrap_or("");
        if RESERVED_TOP.contains(&top) || RESERVED_SRC.contains(&src.as_str()) {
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
            if truthy(row.get("inbox")) {
                let ac = inbox_ac(&row);
                if let Ok(cf) = cat_folder(root, &reg, &ac, &row)
                    && root.join(format!("{cf}/{ac}.01 Inbox/{}", basename(&src))).is_file()
                {
                    continue;
                }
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
    let expected = moves
        .iter()
        .filter(|m| !redirects::is_inbox_path(&pstr(m.get("to"))))
        .count();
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
                "inbound": consumers.iter().map(|(k, v)| json!({"consumer": k, "references": v})).collect::<Vec<_>>(),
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
    let mut plan_path = Value::Null;
    if let Some(o) = out_dir {
        let d = crate::core::paths::pure(Path::new(o));
        let p = d.join(format!("{}.plan.json", pstr(plan.get("migration_id"))));
        let text = pyjson::dumps_with(&Value::Object(plan.clone()), &Opts::indent(2).unicode());
        if let Err(e) = mkdirs(&d).and_then(|_| write_text(&p, &format!("{text}\n"))) {
            return crash(&e);
        }
        plan_path = json!(crate::core::paths::s(&p));
    }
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
    let out = gitcmd::out(root, &["ls-files", "-s"], true)?;
    let mut oids = Vec::new();
    for line in crate::util::splitlines(&out) {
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

struct ApplyState {
    lock: Option<StoreLock>,
    tmp_parent: Option<PathBuf>,
}

/// `migrate_apply(...)`.
pub(crate) fn apply(
    plan_file: &str,
    root: Option<&str>,
    approved_by: Option<&str>,
    staging: Option<&str>,
    local_only: bool,
    now: Option<&str>,
    as_json: bool,
) -> i32 {
    let title = "migrate --apply";
    let r = store_root(root);
    let mut st = ApplyState {
        lock: None,
        tmp_parent: None,
    };
    let mut payload = obj(vec![("ok", json!(false))]);
    let res = apply_inner(
        &r,
        plan_file,
        approved_by,
        staging,
        local_only,
        now,
        &mut st,
        &mut payload,
    );
    if let Some(l) = &st.lock {
        release_store_lock(l);
    }
    if let Some(t) = &st.tmp_parent {
        let _ = std::fs::remove_dir_all(t);
    }
    let _ = gitcmd::git(&r, &["worktree", "prune"], false, None);
    match res {
        Ok(()) => {
            emit(&payload, as_json, title);
            0
        }
        Err(E::Cmd { code, msg, finding }) => {
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(msg));
            payload.insert("code".into(), opt_value(finding));
            emit(&payload, as_json, title);
            code
        }
        Err(e @ (E::Os(_) | E::Unicode(_) | E::Json(_) | E::Git(_) | E::Policy(_))) => {
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(e.msg()));
            emit(&payload, as_json, title);
            if matches!(e, E::Git(_)) { 4 } else { 2 }
        }
        Err(e) => crash(&e),
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_inner(
    r: &Path,
    plan_file: &str,
    approved_by: Option<&str>,
    staging: Option<&str>,
    local_only: bool,
    now: Option<&str>,
    st: &mut ApplyState,
    payload: &mut Obj,
) -> Result<(), E> {
    static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]*\n?\z").unwrap());
    let approved_by = match approved_by {
        Some(a) if !a.is_empty() && SLUG.is_match(a) => a,
        _ => return Err(E::cmd(2, "--approved-by <steward-slug> is required")),
    };
    let when = fleet_policy::parse_now(now)?;
    let plan = loads(&read_text(Path::new(plan_file))?)?;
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
    if str_eq(plan.get("confidentiality_boundary"), "confidential_local_only") && !local_only {
        return Err(E::cmd(6, "confidential_local_only stores require --local-only"));
    }
    let preflight = |r: &Path| -> Result<(), E> {
        let schema = super::schema_or(r, 2)?;
        if !str_eq(plan.get("store_key"), &atlas_id(&schema)) {
            return Err(E::cmdf(3, "plan store_key does not match this store", "PLAN-STALE"));
        }
        if !head_matches(r, plan.get("base_revision")) {
            return Err(E::cmdf(3, "HEAD is not the plan base_revision", "PLAN-STALE"));
        }
        Ok(())
    };
    preflight(r)?;
    if truthy(plan.get("blockers")) || truthy(plan.get("triage")) {
        return Err(E::cmd(3, "plan has blockers or triage items"));
    }
    if !dirty(r)?.is_empty() {
        return Err(E::cmd(5, "working tree is not clean"));
    }
    st.lock = Some(acquire_lock(r, "jdex-migrate")?);
    preflight(r)?;
    if !dirty(r)?.is_empty() {
        return Err(E::cmd(5, "working tree is not clean"));
    }
    let mid = pstr(plan.get("migration_id"));
    let branch = format!("atlas-migration/{mid}");
    let tag = format!("atlas-migration/pre-jdex-{mid}");
    let worktree = match staging.filter(|s| !s.is_empty()) {
        Some(s) => {
            if !outside(r, Path::new(s)) {
                return Err(E::cmd(2, "--staging must be outside the store"));
            }
            mkdirs(Path::new(s))?;
            crate::core::paths::resolve(Path::new(s)).join(&mid)
        }
        None => {
            let t = crate::util::mkdtemp("atlas-jdex-staging-").map_err(|e| E::Os(e.to_string()))?;
            st.tmp_parent = Some(t.clone());
            t.join(&mid)
        }
    };
    let base = pstr(plan.get("base_revision"));
    let raw_before = raw_oids(r, &base)?;
    gitcmd::git(r, &["tag", &tag, &base], true, None)?;
    payload.insert("baseline_tag".into(), json!(tag));
    let wt_s = crate::core::paths::s(&worktree);
    if let Err(e) = gitcmd::git(r, &["worktree", "add", "-q", "-b", &branch, &wt_s, &base], true, None) {
        let _ = gitcmd::git(r, &["tag", "-d", &tag], false, None);
        return Err(E::cmd(4, format!("cannot create staging worktree: {}", e.0)));
    }
    let staged = stage_migration(
        &worktree,
        &plan,
        approved_by,
        &when,
        &raw_before,
        &tag,
        &branch,
        local_only,
        Some(r),
    );
    let commit = match staged {
        Ok(c) => c,
        Err(e) => {
            let _ = gitcmd::git(r, &["worktree", "remove", "--force", &wt_s], false, None);
            let _ = gitcmd::git(r, &["branch", "-D", &branch], false, None);
            let _ = gitcmd::git(r, &["tag", "-d", &tag], false, None);
            return Err(e);
        }
    };
    let _ = gitcmd::git(r, &["worktree", "remove", "--force", &wt_s], false, None);
    let n_moves = match plan.get("moves") {
        Some(Value::Array(a)) => a.len(),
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
    if draft.is_some() {
        let want: String = pstr(plan.get("jdex_registry_digest")).chars().skip(7).collect();
        if sha256_hex(reg_text.as_bytes()) != want {
            return Err(E::cmd(4, "registry text does not match jdex_registry_digest"));
        }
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
    for m in plan_moves(plan) {
        let (from, to) = (pstr(m.get("from")), pstr(m.get("to")));
        let mut o = PlanOpts::new(false, "jdex-migration", &day);
        o.extra = vec![("migration_id", json!(mid))];
        o.check_placement = false;
        let (mplan, red) = mvcmd::plan_move(wt, &schema, &from, &to, &o).map_err(|e| match e {
            MvError::Mv { msg, .. } => E::cmd(4, format!("move {from} -> {to}: {msg}")),
            e => E::from(e),
        })?;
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
    let moves = plan_moves(plan);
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
        (
            "moves",
            Value::Array(
                moves
                    .iter()
                    .map(|m| {
                        json!({
                            "from": m.get("from").cloned().unwrap_or(Value::Null),
                            "to": m.get("to").cloned().unwrap_or(Value::Null),
                            "kind": m.get("kind").cloned().unwrap_or(Value::Null),
                            "raw": m.get("raw").cloned().unwrap_or(Value::Null),
                        })
                    })
                    .collect(),
            ),
        ),
        ("redirects_appended", json!(moves.len())),
        ("raw_blob_oids", json!(raw_before.len())),
        ("link_impact", plan.get("link_impact").cloned().unwrap_or(Value::Null)),
        ("published_revision", Value::Null),
    ]);
    let rp = wt.join(&receipt_rel);
    if let Some(parent) = rp.parent() {
        mkdirs(parent)?;
    }
    write_text(&rp, &format!("{}\n", pyjson::dumps2(&Value::Object(receipt.clone()))))?;
    add(&receipt_rel)?;
    if staged_raw_oids(wt)? != raw_before {
        return Err(E::cmd(4, "raw blob oids changed during staging"));
    }
    let mesh = mesh_root.unwrap_or(wt);
    let problems = consumer_problems(mesh, &receipt);
    if !problems.is_empty() {
        return Err(E::cmdf(4, problems.join("; "), "JDEX-LINK-UNRESOLVED"));
    }
    let (code, critical) = mesh_context(wt, mesh, || mvcmd::compile_exit(wt, None, None));
    if code == 2 {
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
    let res = publish_inner(&r, receipt, local_only, flag, now, &mut lock, &mut payload);
    if let Some(l) = &lock {
        release_store_lock(l);
    }
    match res {
        Ok(()) => {
            emit(&payload, as_json, title);
            0
        }
        Err(e) => {
            let code = match &e {
                E::Cmd { code, .. } => *code,
                E::Os(_) | E::Json(_) | E::Git(_) | E::Policy(_) => 4,
                _ => return crash(&e),
            };
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(e.msg()));
            emit(&payload, as_json, title);
            code
        }
    }
}

fn publish_inner(
    r: &Path,
    receipt: &str,
    local_only: bool,
    flag: Option<&str>,
    now: Option<&str>,
    lock: &mut Option<StoreLock>,
    payload: &mut Obj,
) -> Result<(), E> {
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
    *lock = Some(acquire_lock(r, "jdex-publish")?);
    check_publish_boundary(r, flag, now)?;
    let base = gitcmd::head_commit(r);
    if !dirty(r)?.is_empty() {
        return Err(E::cmd(5, "working tree is not clean"));
    }
    let fast_forward = match &base {
        Some(b) => is_ancestor(r, b, &tip)?,
        None => false,
    };
    if !fast_forward {
        return Err(E::cmd(
            4,
            "migration revision is not a fast-forward of the current store",
        ));
    }
    let base = base.unwrap_or_default();
    let remote = gitcmd::git(r, &["remote", "get-url", "origin"], false, None)?;
    let destination = if remote.code == 0 {
        Some(gitcmd::out(r, &["symbolic-ref", "HEAD"], true)?)
    } else {
        None
    };
    let tmp = crate::util::mkdtemp("atlas-jdex-publish-").map_err(|e| E::Os(e.to_string()))?;
    let wt = tmp.join("store");
    let wt_s = crate::core::paths::s(&wt);
    let publication = (|| -> Result<String, E> {
        gitcmd::git(r, &["worktree", "add", "-q", "--detach", &wt_s, &tip], true, None)?;
        let inner = (|| -> Result<String, E> {
            if symlinked(&wt, &rp_rel) {
                return Err(E::cmd(4, "migration receipt crosses a symlink"));
            }
            let candidate = load_schema(&wt).unwrap_or_default();
            if atlas_id(&candidate) != store_key {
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
            gitcmd::git(
                &wt,
                &["commit", "-q", "-m", &format!("atlas jdex migrate: publish {mid}")],
                true,
                None,
            )?;
            let publication = gitcmd::out(&wt, &["rev-parse", "HEAD"], true)?;
            let verification = verify_migration(&wt, &mid, &Value::Object(data.clone()), Some(r))?;
            if truthy(verification.get("rolled_back")) {
                return Err(E::cmd(4, "cannot publish a rolled-back migration"));
            }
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
            if gitcmd::head_commit(r).as_deref() != Some(base.as_str()) {
                return Err(E::cmd(4, "store HEAD changed during publication verification"));
            }
            check_publish_boundary(r, flag, now)?;
            gitcmd::git(r, &["merge", "-q", "--ff-only", &publication], true, None)?;
            Ok(publication)
        })();
        let removed = gitcmd::git(r, &["worktree", "remove", "--force", &wt_s], true, None);
        removed?;
        inner
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    let publication = publication?;
    let mut pushed = false;
    if let Some(dest) = destination {
        if let Err(e) = gitcmd::git(
            r,
            &["push", "-q", "origin", &format!("{publication}:{dest}")],
            true,
            None,
        ) {
            let restored = gitcmd::git(r, &["reset", "-q", "--keep", &base], false, None)?.code == 0;
            let state = if restored {
                format!("local store restored to {base}")
            } else {
                format!("local store left at {publication}; reset it to {base} before retrying")
            };
            return Err(E::cmd(4, format!("push failed ({state}): {}", e.0)));
        }
        gitcmd::git(r, &["fetch", "-q", "origin"], true, None)?;
        pushed = true;
    }
    for (k, v) in [
        ("ok", json!(true)),
        ("migration_id", json!(mid)),
        (
            "published_revision",
            data.get("published_revision").cloned().unwrap_or(Value::Null),
        ),
        ("commit", opt_value(gitcmd::head_commit(r))),
        ("pushed", json!(pushed)),
        ("compliance_state", json!(if pushed { "validated" } else { "migrated" })),
    ] {
        payload.insert(k.into(), v);
    }
    Ok(())
}

/// `_rollback_inputs(r, data)`.
fn rollback_inputs(r: &Path, data: &Obj) -> Result<(String, Vec<(String, String)>), E> {
    let bad_tag = || E::cmd(4, "migration receipt baseline_tag is missing or invalid");
    let tag = match data.get("baseline_tag") {
        Some(Value::String(t)) if !t.is_empty() && !t.starts_with('-') => t.clone(),
        _ => return Err(bad_tag()),
    };
    if gitcmd::git(r, &["check-ref-format", &format!("refs/tags/{tag}")], false, None)?.code != 0 {
        return Err(bad_tag());
    }
    let moves = match data.get("moves") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(_) => return Err(E::cmd(4, "migration receipt moves must be a list")),
    };
    let mut out = Vec::new();
    for m in moves {
        let get = |k: &str| match m.get(k) {
            Some(Value::String(s)) if !s.is_empty() && redirects::path_problem(&json!(s)).is_none() => Some(s.clone()),
            _ => None,
        };
        match (m.is_object().then(|| get("from")).flatten(), get("to")) {
            (Some(f), Some(t)) => out.push((f, t)),
            _ => {
                return Err(E::cmd(
                    4,
                    "migration receipt moves must name store-relative from/to paths",
                ));
            }
        }
    }
    Ok((tag, out))
}

/// `migrate_rollback(...)`.
pub(crate) fn rollback(receipt: &str, root: Option<&str>, dry_run: bool, now: Option<&str>, as_json: bool) -> i32 {
    let title = "migrate --rollback";
    let r = store_root(root);
    let mut payload = obj(vec![("ok", json!(false)), ("dry_run", json!(dry_run))]);
    let mut lock = None;
    let res = rollback_inner(&r, receipt, dry_run, now, &mut lock, &mut payload);
    if let Some(l) = &lock {
        release_store_lock(l);
    }
    match res {
        Ok(()) => {
            emit(&payload, as_json, title);
            0
        }
        Err(e) => {
            let code = match &e {
                E::Cmd { code, .. } => *code,
                E::Mv(_) => 3,
                E::Os(_) | E::Json(_) | E::Git(_) | E::Policy(_) => 4,
                _ => return crash(&e),
            };
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(e.msg()));
            emit(&payload, as_json, title);
            code
        }
    }
}

fn rollback_inner(
    r: &Path,
    receipt: &str,
    dry_run: bool,
    now: Option<&str>,
    lock: &mut Option<StoreLock>,
    payload: &mut Obj,
) -> Result<(), E> {
    *lock = Some(acquire_lock(r, "jdex-rollback")?);
    let base = gitcmd::head_commit(r);
    let mid = receipt_id(receipt)?;
    let when = fleet_policy::parse_now(now)?;
    let branch = format!("atlas-migration/{mid}");
    let rp_rel = format!("{MIGRATION_DIR}/{mid}.json");
    if symlinked(r, &rp_rel) {
        return Err(E::cmd(4, "migration receipt crosses a symlink"));
    }
    if !r.join(&rp_rel).is_file() {
        if !branch_exists(r, &branch)? {
            return Err(E::cmd(2, format!("migration {mid} is neither published nor staged")));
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
            let _ = gitcmd::git(r, &["worktree", "prune"], false, None);
            gitcmd::git(r, &["branch", "-D", &branch], true, None)?;
        }
        return Ok(());
    }
    let rollback_rel = format!("{MIGRATION_DIR}/{mid}.rollback.json");
    if symlinked(r, &rollback_rel) {
        return Err(E::cmd(4, "rollback receipt crosses a symlink"));
    }
    if r.join(&rollback_rel).exists() {
        return Err(E::cmd(3, format!("migration {mid} is already rolled back")));
    }
    if !dirty(r)?.is_empty() {
        return Err(E::cmd(5, "working tree is not clean"));
    }
    let data = match read_text(&r.join(&rp_rel)) {
        Err(E::Unicode(m)) => return Err(E::Other(m)),
        t => loads(&t?)?,
    };
    let current_schema = super::schema_or(r, 4)?;
    let binding = receipt_binding_problems(&data, &mid, &atlas_id(&current_schema));
    if !binding.is_empty() {
        return Err(E::cmd(
            4,
            format!("migration receipt is not bound to this store: {}", binding.join("; ")),
        ));
    }
    let data = data.as_object().cloned().unwrap_or_default();
    let (baseline_tag, receipt_moves) = rollback_inputs(r, &data)?;
    let baseline = format!("refs/tags/{baseline_tag}");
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
    let moves: Vec<(String, String)> = receipt_moves.into_iter().rev().collect();
    for (from, to) in &moves {
        if !r.join(to).exists() {
            return Err(E::cmd(3, format!("{to} no longer exists; steward resolution required")));
        }
        if r.join(from).exists() {
            return Err(E::cmd(3, format!("{from} is occupied; steward resolution required")));
        }
    }
    payload.insert("migration_id".into(), json!(mid));
    payload.insert("published".into(), json!(true));
    payload.insert(
        "moves".into(),
        Value::Array(moves.iter().map(|(f, t)| json!({"from": t, "to": f})).collect()),
    );
    if dry_run {
        payload.insert("ok".into(), json!(true));
        return Ok(());
    }
    if symlinked(r, &rollback_rel) {
        return Err(E::cmd(4, "rollback receipt crosses a symlink"));
    }
    let rb_path = r.join(MIGRATION_DIR).join(format!("{mid}.rollback.json"));
    let res = (|| -> Result<(), E> {
        let (contract_path, mut contract) = load_contract(r)?;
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
        gitcmd::git(r, &["add", "--", &name], true, None)?;
        let schema = load_schema(r).map_err(E::Other)?;
        let day = today(&when);
        for (from, to) in &moves {
            let mut o = PlanOpts::new(!redirects::is_inbox_path(to), "migration-rollback", &day);
            o.restore_reason = "migration-rollback";
            o.extra = vec![("migration_id", json!(mid))];
            o.check_placement = false;
            let (mut mplan, red) = mvcmd::plan_move(r, &schema, to, from, &o)?;
            mplan.base_revision = base.clone();
            let eo = ExecOpts {
                no_commit: true,
                message: "",
                validate: false,
                fleet_policy: None,
                now: None,
            };
            mvcmd::execute(r, &schema, &mplan, &red, &eo)?;
        }
        let rb = obj(vec![
            ("receipt_version", json!(1)),
            ("rollback_of", json!(mid)),
            ("rolled_back_at", json!(utc_stamp(&when))),
            ("tool_version", json!(tool_version())),
            ("base_revision", opt_value(base.clone())),
            ("moves_reverted", json!(moves.len())),
            ("published_rollback", json!(true)),
        ]);
        write_text(&rb_path, &format!("{}\n", pyjson::dumps2(&Value::Object(rb))))?;
        gitcmd::git(r, &["add", "--", &rollback_rel], true, None)?;
        let (code, critical) = mvcmd::compile_exit(r, None, None);
        if code == 2 {
            let detail: Vec<String> = critical.iter().take(3).map(|c| critical_line(c, false)).collect();
            return Err(E::cmd(
                4,
                format!("compile --migration-check failed: {}", detail.join("; ")),
            ));
        }
        gitcmd::git(
            r,
            &["commit", "-q", "-m", &format!("atlas jdex migrate: rollback {mid}")],
            true,
            None,
        )?;
        Ok(())
    })();
    if let Err(e) = res {
        let target = base.clone().unwrap_or_else(|| "HEAD".into());
        let _ = gitcmd::git(r, &["reset", "-q", "--hard", &target], false, None);
        let _ = std::fs::remove_file(&rb_path);
        return Err(e);
    }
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

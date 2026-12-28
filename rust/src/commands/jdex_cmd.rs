//! Port of `scripts/atlas_cli/commands/jdex_cmd.py`: JDex migration,
//! compliance, archival and checks (cli-contracts section 5).
//!
//! Planning, execution, publication, rollback and compliance are separate
//! operations. Nothing here pushes unless `--publish` is used on a store that
//! is not `--local-only`; nothing deletes evidence or rewrites history.

#[path = "jdex_migrate.rs"]
mod jdex_migrate;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::commands::mv::{self as mvcmd, MvError};
use crate::core::capabilities::{WAVE3_ENFORCEMENT_AT, effective};
use crate::core::fleet_policy::{self, Instant, PolicyState};
use crate::core::jdex::{self, JdexId, Registry};
use crate::core::paths::{has_symlink_component, store_root};
use crate::core::schema::{find_contract_path, load_schema};
use crate::core::{gitcmd, index_location, jsonutil, migration_history, migration_refs, pyval, redirects, xref};
use crate::out;
use crate::pyjson::{self, Opts};

type Obj = Map<String, Value>;

pub(crate) const MIGRATION_DIR: &str = migration_history::MIGRATION_DIR;
const BOUNDARIES: [&str; 4] = ["standard", "internal", "epam", "confidential_local_only"];

pub(crate) fn tool_version() -> String {
    format!("atlas {} / jdex {}", crate::cli::VERSION, jdex::JDEX_PROFILE)
}

/// The exceptions the Python command distinguishes (`JdexCmdError` and the
/// library errors each handler catches); anything else is "uncaught".
#[derive(Debug)]
pub(crate) enum E {
    Cmd {
        code: i32,
        msg: String,
        finding: Option<String>,
    },
    Policy(String),
    Os(String),
    Unicode(String),
    Json(String),
    Git(String),
    Jdex(String),
    /// Any other `ValueError` (migration refs and history checks).
    Value(String),
    /// `migration_history.ReusedPath`.
    Reused(String),
    Mv(MvError),
    Other(String),
}

impl E {
    pub(crate) fn cmd(code: i32, msg: impl Into<String>) -> E {
        E::Cmd {
            code,
            msg: msg.into(),
            finding: None,
        }
    }
    pub(crate) fn cmdf(code: i32, msg: impl Into<String>, finding: &str) -> E {
        E::Cmd {
            code,
            msg: msg.into(),
            finding: Some(finding.into()),
        }
    }
    pub(crate) fn msg(&self) -> String {
        match self {
            E::Cmd { msg, .. } => msg.clone(),
            E::Policy(m)
            | E::Os(m)
            | E::Unicode(m)
            | E::Json(m)
            | E::Git(m)
            | E::Jdex(m)
            | E::Value(m)
            | E::Reused(m)
            | E::Other(m) => m.clone(),
            E::Mv(e) => e.to_string(),
        }
    }
}

impl From<gitcmd::GitError> for E {
    fn from(e: gitcmd::GitError) -> E {
        E::Git(e.0)
    }
}

impl From<fleet_policy::PolicyError> for E {
    fn from(e: fleet_policy::PolicyError) -> E {
        E::Policy(e.to_string())
    }
}

impl From<jdex::JdexError> for E {
    fn from(e: jdex::JdexError) -> E {
        E::Jdex(e.0)
    }
}

impl From<migration_refs::RefsError> for E {
    fn from(e: migration_refs::RefsError) -> E {
        match e {
            migration_refs::RefsError::Git(g) => E::Git(g.0),
            migration_refs::RefsError::Value(m) => E::Value(m),
        }
    }
}

impl From<migration_history::HistoryError> for E {
    fn from(e: migration_history::HistoryError) -> E {
        match e {
            migration_history::HistoryError::Git(g) => E::Git(g.0),
            migration_history::HistoryError::Value(m) => E::Value(m),
            migration_history::HistoryError::Reused(m) => E::Reused(m),
            migration_history::HistoryError::Os(m) => E::Os(m),
        }
    }
}

impl From<MvError> for E {
    fn from(e: MvError) -> E {
        match e {
            MvError::Git(m) => E::Git(m),
            MvError::Os(m) => E::Os(m),
            MvError::Policy(m) => E::Policy(m),
            MvError::Other(m) => E::Other(m),
            e => E::Mv(e),
        }
    }
}

/// An exception the Python handler does not catch.
pub(crate) fn crash(e: &E) -> i32 {
    out::eprintln(&format!("Error: {}", e.msg()));
    1
}

pub(crate) fn read_text(path: &Path) -> Result<String, E> {
    let b = std::fs::read(path).map_err(|e| E::Os(jsonutil::oserror(&e, path)))?;
    match pyval::utf8_decode_error(&b) {
        Some(m) => Err(E::Unicode(m)),
        None => Ok(String::from_utf8(b).unwrap_or_default()),
    }
}

pub(crate) fn write_text(path: &Path, text: &str) -> Result<(), E> {
    std::fs::write(path, text).map_err(|e| E::Os(jsonutil::oserror(&e, path)))
}

pub(crate) fn mkdirs(path: &Path) -> Result<(), E> {
    std::fs::create_dir_all(path).map_err(|e| E::Os(jsonutil::oserror(&e, path)))
}

pub(crate) fn loads(text: &str) -> Result<Value, E> {
    jsonutil::loads(text).map_err(|e| E::Json(e.0))
}

/// `str(x)` of an optional JSON value (`None` when missing).
pub(crate) fn pstr(v: Option<&Value>) -> String {
    pyval::str_(v.unwrap_or(&Value::Null))
}

pub(crate) fn truthy(v: Option<&Value>) -> bool {
    pyval::truthy_opt(v)
}

pub(crate) fn opt_value(v: Option<String>) -> Value {
    v.map(Value::String).unwrap_or(Value::Null)
}

pub(crate) fn utc_stamp(t: &Instant) -> String {
    t.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// `_today(now)`.
pub(crate) fn today(t: &Instant) -> String {
    t.with_timezone(&chrono::Utc)
        .date_naive()
        .format("%Y-%m-%d")
        .to_string()
}

pub(crate) fn symlinked(root: &Path, rel: &str) -> bool {
    has_symlink_component(root, &[rel])
}

/// Dirty paths outside the ignored Atlas scratch locations.
pub(crate) fn dirty(root: &Path) -> Result<Vec<String>, E> {
    Ok(mvcmd::dirty(root)?)
}

/// Validate the detached checkout `root` against the live mesh at `mesh_root`.
pub(crate) use crate::core::compile_v015::mesh_context;

/// `_emit(payload, as_json, title)`.
pub(crate) fn emit(payload: &Obj, as_json: bool, title: &str) {
    if as_json {
        out::println(&pyjson::dumps_with(
            &Value::Object(payload.clone()),
            &Opts::indent(2).unicode(),
        ));
        return;
    }
    let ok = if truthy(payload.get("ok")) { "ok" } else { "FAIL" };
    let err = if truthy(payload.get("error")) {
        format!(": {}", pstr(payload.get("error")))
    } else {
        String::new()
    };
    out::println(&format!("atlas jdex {title} — {ok}{err}"));
    for key in [
        "migration_id",
        "branch",
        "commit",
        "baseline_tag",
        "receipt",
        "plan_path",
        "store_key",
        "compliance_state",
    ] {
        if truthy(payload.get(key)) {
            out::println(&format!("  {key}: {}", pstr(payload.get(key))));
        }
    }
    for key in ["moves", "inbox", "triage", "blockers"] {
        if let Some(Value::Array(items)) = payload.get(key)
            && !items.is_empty()
        {
            out::println(&format!("  {key}: {}", items.len()));
            for item in items.iter().take(20) {
                out::println(&format!("    {}", pyjson::dumps_with(item, &Opts::default().unicode())));
            }
        }
    }
    if truthy(payload.get("findings")) {
        let items: Vec<Value> = match payload.get("findings") {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::Object(o)) => o.keys().map(|k| json!(k)).collect(),
            Some(Value::String(s)) => s.chars().map(|c| json!(c.to_string())).collect(),
            _ => Vec::new(),
        };
        for f in items {
            match f.as_object() {
                Some(d) => {
                    let path = d.get("path").map(pyval::str_).unwrap_or_default();
                    let msg = d.get("msg").map(pyval::str_).unwrap_or_default();
                    out::println(&format!("  [{}] {path}: {msg}", pstr(d.get("code"))));
                }
                None => out::println(&format!("  [{}]", pyval::str_(&f))),
            }
        }
    }
}

pub(crate) fn obj(pairs: Vec<(&str, Value)>) -> Obj {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

pub(crate) fn emit_error(msg: &str, as_json: bool, title: &str) {
    emit(&obj(vec![("ok", json!(false)), ("error", json!(msg))]), as_json, title);
}

/// `_outside(root, p)`.
pub(crate) fn outside(root: &Path, p: &Path) -> bool {
    let p = crate::core::paths::resolve(p);
    let root = crate::core::paths::resolve(root);
    !p.starts_with(&root)
}

/// `_load_contract(root)`.
pub(crate) fn load_contract(root: &Path) -> Result<(PathBuf, Obj), E> {
    let path =
        find_contract_path(root).map_err(|e| E::cmd(2, if e.is_empty() { "missing contract".into() } else { e }))?;
    let data = loads(&read_text(&path)?)?;
    match data {
        Value::Object(o) => Ok((path, o)),
        _ => Err(E::Other("'list' object has no attribute 'setdefault'".into())),
    }
}

/// `_write_contract(path, data)`.
pub(crate) fn write_contract(path: &Path, data: &Obj) -> Result<(), E> {
    let text = pyjson::dumps_with(&Value::Object(data.clone()), &Opts::indent(2).unicode());
    write_text(path, &format!("{text}\n"))
}

/// `load_schema(root)` as Python's `(schema, err)` with `err or "missing contract"`.
pub(crate) fn schema_or(root: &Path, code: i32) -> Result<Obj, E> {
    load_schema(root).map_err(|e| E::cmd(code, if e.is_empty() { "missing contract".into() } else { e }))
}

pub(crate) fn atlas_id(schema: &Obj) -> String {
    match schema.get("atlas_id") {
        Some(v) if pyval::truthy(v) => pyval::str_(v),
        _ => String::new(),
    }
}

/// `_boundary(schema, state)`.
pub(crate) fn boundary(schema: &Obj, state: Option<&PolicyState>) -> String {
    let mut value: Option<Value> = None;
    if let Some(st) = state
        && let Some(entry) = st.entry.as_ref().filter(|e| !e.is_empty())
    {
        value = entry.get("confidentiality_boundary").cloned();
    }
    if !truthy(value.as_ref()) {
        value = schema.get("confidentiality_boundary").cloned();
    }
    match value {
        Some(Value::String(s)) if BOUNDARIES.contains(&s.as_str()) => s,
        _ => "standard".into(),
    }
}

/// `_project(root)`.
pub(crate) fn project(root: &Path) -> PathBuf {
    index_location::resolve(root)
        .map(|l| l.project_root)
        .unwrap_or_else(|_| root.to_path_buf())
}

fn lock_error(e: std::io::Error, root: &Path) -> E {
    if e.kind() == std::io::ErrorKind::AlreadyExists {
        E::cmd(5, "store writer lock is busy")
    } else {
        E::Os(jsonutil::oserror(
            &e,
            &root.join(crate::core::schema_upgrade::LOCK_NAME),
        ))
    }
}

pub(crate) fn acquire_lock(root: &Path, tag: &str) -> Result<crate::core::schema_upgrade::StoreLock, E> {
    crate::core::schema_upgrade::acquire_store_lock(root, tag).map_err(|e| lock_error(e, root))
}

/// `_raw_oids(root, ref)`.
pub(crate) fn raw_oids(root: &Path, rev: &str) -> Result<Vec<String>, E> {
    let mut oids: Vec<String> = migration_history::tree(root, rev)?
        .iter()
        .filter(|(path, _)| crate::core::raw::is_raw_path(path))
        .map(|(_, oid)| oid.clone())
        .collect();
    oids.sort();
    Ok(oids)
}

/// `_receipt_id(value)`.
pub(crate) fn receipt_id(value: &str) -> Result<String, E> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9A-HJKMNP-TV-Z]{26})(?:\.json)?\n?\z").unwrap());
    let trimmed = value.trim_end_matches('/');
    let name = trimmed.rsplit('/').next().unwrap_or("");
    let name = if name == "." { "" } else { name };
    match RE.captures(name) {
        Some(c) => Ok(c[1].to_string()),
        None => Err(E::cmd(2, "pass a migration receipt path or migration id")),
    }
}

/// `_receipt_binding_problems(data, mid, store_key)`.
pub(crate) fn receipt_binding_problems(data: &Value, mid: &str, store_key: &str) -> Vec<String> {
    let Some(d) = data.as_object() else {
        return vec!["migration receipt must be an object".into()];
    };
    let mut problems = Vec::new();
    let version_ok = matches!(d.get("receipt_version"), Some(Value::Number(n)) if n.as_i64() == Some(1) && !n.is_f64());
    if !version_ok {
        problems.push("migration receipt_version is missing or unsupported".into());
    }
    if d.get("migration_id").and_then(Value::as_str) != Some(mid) {
        problems.push("migration migration_id does not match the receipt filename".into());
    }
    if store_key.is_empty() || d.get("store_key").and_then(Value::as_str) != Some(store_key) {
        problems.push("migration store_key does not match this store".into());
    }
    if !migration_history::valid_moves(d.get("moves")) {
        problems.push("migration receipt moves must name store-relative from/to paths".into());
    }
    problems
}

/// `_consumer_problems(mesh_root, data)`.
pub(crate) fn consumer_problems(mesh_root: &Path, data: &Obj) -> Vec<String> {
    let invalid = || vec!["JDEX-LINK-UNRESOLVED: invalid recorded inbound consumers".to_string()];
    let store_key = match data.get("store_key") {
        Some(v) => pyval::str_(v),
        None => String::new(),
    };
    let Ok((mounted, inbound)) = xref::scan_inbound(mesh_root, &store_key, true) else {
        return vec!["JDEX-LINK-UNRESOLVED: consumer unavailable: incomplete link scan".to_string()];
    };
    let impact = match data.get("link_impact") {
        None | Some(Value::Null) => return Vec::new(),
        Some(v) => v,
    };
    let Some(consumers) = impact
        .as_object()
        .and_then(|o| o.get("inbound"))
        .and_then(Value::as_array)
    else {
        return invalid();
    };
    if truthy(data.get("local_only"))
        && consumers.len() == 1
        && consumers[0].as_object().is_some_and(|o| !o.contains_key("consumer"))
    {
        let targets: Vec<String> = match data.get("moves") {
            Some(Value::Array(ms)) => ms.iter().map(|m| pstr(m.get("from"))).collect(),
            _ => Vec::new(),
        };
        let count = inbound
            .iter()
            .filter(|r| {
                targets
                    .iter()
                    .any(|p| r.target_path == *p || r.target_path.starts_with(&format!("{p}/")))
            })
            .count();
        let recorded = consumers[0].get("references");
        let same = match recorded {
            Some(Value::Number(n)) => n.as_f64() == Some(count as f64),
            Some(Value::Bool(b)) => (*b as usize) == count,
            _ => false,
        };
        return if same {
            Vec::new()
        } else {
            vec!["JDEX-LINK-UNRESOLVED: local inbound count changed".to_string()]
        };
    }
    let mut wanted = std::collections::BTreeSet::new();
    for row in consumers {
        match row.as_object().and_then(|r| r.get("consumer")).and_then(Value::as_str) {
            Some(c) if !c.is_empty() => {
                wanted.insert(c.to_string());
            }
            _ => return invalid(),
        }
    }
    let mounted: std::collections::HashSet<String> = mounted.into_iter().map(|(id, _)| id).collect();
    wanted
        .into_iter()
        .filter(|c| !mounted.contains(c))
        .map(|c| format!("JDEX-LINK-UNRESOLVED: recorded consumer {c} is unavailable"))
        .collect()
}

/// `_unresolved(findings)`.
pub(crate) fn unresolved(findings: &[Value]) -> bool {
    findings.iter().any(|f| {
        let v = f.get("code").or_else(|| f.get("id"));
        v.and_then(Value::as_str) == Some("JDEX-LINK-UNRESOLVED")
    })
}

/// `"{id or code} {path}: {msg}"` for compile findings.
pub(crate) fn critical_line(c: &Value, id_or_code: bool) -> String {
    let id = c.get("id");
    let head = if id_or_code && !truthy(id) {
        pstr(c.get("code"))
    } else {
        pstr(id)
    };
    format!("{head} {}: {}", pstr(c.get("path")), pstr(c.get("msg")))
}

/// Keyword options of `_verify_migration`.
#[derive(Default, Clone, Copy)]
pub(crate) struct VerifyOpts<'a> {
    pub mesh_root: Option<&'a Path>,
    pub fleet_policy: Option<&'a str>,
    pub now: Option<&'a str>,
    /// `require_published_lineage` is `not skip_lineage` (default `True`).
    pub skip_lineage: bool,
}

fn git_json(r: &Path, spec: &str) -> Result<Option<Result<Value, ()>>, E> {
    let proc = gitcmd::git(r, &["show", spec], false, None)?;
    if proc.code != 0 {
        return Ok(None);
    }
    Ok(Some(
        std::str::from_utf8(&proc.stdout)
            .ok()
            .and_then(|t| jsonutil::loads(t).ok())
            .ok_or(()),
    ))
}

/// `_verify_migration(r, mid, data, mesh_root=..., ...)`.
pub(crate) fn verify_migration(r: &Path, mid: &str, data: &Value, o: VerifyOpts) -> Result<Obj, E> {
    static REVISION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[0-9a-f]{40}|[0-9a-f]{64})$").unwrap());
    let schema = load_schema(r).ok();
    let store_key = schema.as_ref().map(atlas_id).unwrap_or_default();
    let mut problems = receipt_binding_problems(data, mid, &store_key);
    if !problems.is_empty() {
        return Ok(obj(vec![
            ("ok", json!(false)),
            ("migration_id", json!(mid)),
            ("rolled_back", json!(false)),
            ("problems", json!(problems)),
        ]));
    }
    let data = data.as_object().cloned().unwrap_or_default();
    let eff = effective(schema.as_ref()).jdex;
    let migration_dir_linked = symlinked(r, MIGRATION_DIR);
    if migration_dir_linked {
        problems.push("migration directory crosses a symlink".into());
    }
    let rollback_rel = format!("{MIGRATION_DIR}/{mid}.rollback.json");
    let rollback_linked = symlinked(r, &rollback_rel);
    if rollback_linked {
        problems.push("rollback receipt crosses a symlink".into());
    }
    let rolled_back = migration_history::validated_rollbacks(r, &store_key).contains(mid);
    if !migration_dir_linked && !rollback_linked && r.join(&rollback_rel).is_file() && !rolled_back {
        problems.push("rollback receipt does not prove a completed reversal".into());
    }
    let consumers = consumer_problems(o.mesh_root.unwrap_or(r), &data);
    problems.extend(consumers.iter().cloned());
    if !rolled_back {
        if !truthy(eff.get("enabled")) {
            problems.push("capabilities.jdex is not enabled".into());
        }
        if eff.get("migration_receipt").and_then(Value::as_str) != Some(format!("{MIGRATION_DIR}/{mid}.json").as_str())
        {
            problems.push("capabilities.jdex.migration_receipt does not name this receipt".into());
        }
    }
    let (red, err) = redirects::load(r);
    if let Some(e) = err {
        problems.push(e);
    }
    let moves = match data.get("moves") {
        Some(v) if pyval::truthy(v) => v.as_array().cloned().unwrap_or_default(),
        _ => Vec::new(),
    };
    for m in &moves {
        let source = pstr(m.get("from"));
        let destination = pstr(m.get("to"));
        if rolled_back {
            if !r.join(&source).exists() {
                problems.push(format!("{source} is missing"));
            }
            continue;
        }
        let Some(red) = red.as_ref() else {
            problems.push(format!(
                "former address {source} cannot resolve without {}",
                redirects::REDIRECTS_FILE
            ));
            continue;
        };
        let resolved = redirects::resolve(red, r, &destination, redirects::MAX_HOPS, true).and_then(|(target, _)| {
            redirects::resolve(red, r, &source, redirects::MAX_HOPS, false).map(|(got, _)| (target, got))
        });
        let (target, got) = match resolved {
            Ok(v) => v,
            Err(e) => {
                problems.push(e.0);
                continue;
            }
        };
        match target {
            None => problems.push(format!("{destination} does not resolve to a live artifact")),
            Some(t) if got.as_deref() != Some(t.as_str()) => {
                problems.push(format!("former address {source} does not resolve to {t}"));
            }
            _ => {}
        }
    }
    let rev_ok = |v: Option<&Value>| -> Option<String> {
        match v {
            Some(Value::String(s)) if REVISION.is_match(s) => Some(s.clone()),
            _ => None,
        }
    };
    let base = rev_ok(data.get("base_revision"));
    let tip = rev_ok(data.get("published_revision"));
    let expected_tag = format!("atlas-migration/pre-jdex-{mid}");
    if data.get("baseline_tag").and_then(Value::as_str) != Some(expected_tag.as_str()) {
        problems.push("baseline_tag does not identify this migration".into());
    }
    if base.is_none() {
        problems.push("base_revision is missing or invalid".into());
    }
    if tip.is_none() && !o.skip_lineage {
        problems.push("published_revision is missing or invalid".into());
    }
    if let Some(base) = &base {
        let tagged = gitcmd::git(
            r,
            &[
                "rev-parse",
                "-q",
                "--verify",
                &format!("refs/tags/{expected_tag}^{{commit}}"),
            ],
            false,
            None,
        )?;
        if tagged.code != 0 || String::from_utf8_lossy(&tagged.stdout).trim() != base {
            problems.push("baseline tag is missing or does not point to base_revision".into());
        }
    }
    if let (Some(base), Some(tip)) = (&base, &tip) {
        let present = gitcmd::git(
            r,
            &["rev-parse", "-q", "--verify", &format!("{tip}^{{commit}}")],
            false,
            None,
        )?;
        if present.code != 0 {
            problems.push("published_revision is not present in Git".into());
        } else {
            if gitcmd::out(r, &["show", "-s", "--format=%P", tip], true)? != *base {
                problems.push("published_revision is not a direct child of base_revision".into());
            }
            let receipt_path = format!("{MIGRATION_DIR}/{mid}.json");
            match git_json(r, &format!("{tip}:{receipt_path}"))? {
                None => problems.push("original migration receipt is missing from published_revision".into()),
                Some(Err(())) => problems.push("original migration receipt is invalid JSON".into()),
                Some(Ok(original)) => {
                    let mut expected = data.clone();
                    expected.insert("published_revision".into(), Value::Null);
                    if !pyval::eq(&original, &Value::Object(expected)) {
                        problems.push("migration receipt differs from its original committed receipt".into());
                    }
                }
            }
            if !o.skip_lineage {
                if gitcmd::git(r, &["merge-base", "--is-ancestor", tip, "HEAD"], false, None)?.code != 0 {
                    problems.push("published_revision is not an ancestor of HEAD".into());
                }
                match git_json(r, &format!("HEAD:{receipt_path}"))? {
                    None => problems.push("migration receipt is not present in HEAD".into()),
                    Some(Err(())) => problems.push("HEAD migration receipt is invalid JSON".into()),
                    Some(Ok(committed)) => {
                        if !pyval::eq(&committed, &Value::Object(data.clone())) {
                            problems.push("working migration receipt differs from the committed receipt".into());
                        }
                    }
                }
                let listing = gitcmd::out(
                    r,
                    &[
                        "log",
                        "--format=%H",
                        "--reverse",
                        "--ancestry-path",
                        &format!("{tip}..HEAD"),
                        "--",
                        &receipt_path,
                    ],
                    true,
                )?;
                let receipt_commits = crate::util::splitlines(&listing);
                match receipt_commits.first() {
                    None => problems.push("published receipt commit is missing from the base-to-HEAD lineage".into()),
                    Some(publication_commit) => {
                        if gitcmd::out(r, &["show", "-s", "--format=%P", publication_commit], true)? != *tip
                            || gitcmd::out(r, &["show", &format!("{publication_commit}:{receipt_path}")], true)?
                                != gitcmd::out(r, &["show", &format!("HEAD:{receipt_path}")], true)?
                        {
                            problems.push("published receipt commit does not extend published_revision".into());
                        }
                    }
                }
            }
        }
        if problems.is_empty() {
            let mut counts: BTreeMap<String, i64> = BTreeMap::new();
            for oid in raw_oids(r, &expected_tag)? {
                *counts.entry(oid).or_default() += 1;
            }
            for oid in raw_oids(r, "HEAD")? {
                *counts.entry(oid).or_default() -= 1;
            }
            if counts.values().any(|n| *n > 0) {
                problems.push("raw blobs present at the baseline are missing at HEAD".into());
            }
        }
    }
    let (code, critical) = mesh_context(r, o.mesh_root.unwrap_or(r), || {
        mvcmd::compile_exit(r, o.fleet_policy, o.now)
    });
    if code != 0 {
        let lines: Vec<String> = critical.iter().take(5).map(|c| critical_line(c, true)).collect();
        if lines.is_empty() {
            problems.push(format!("compile --migration-check exited {code}"));
        } else {
            problems.extend(lines);
        }
    }
    let unresolved_flag = !consumers.is_empty() || unresolved(&critical);
    Ok(obj(vec![
        ("ok", json!(problems.is_empty())),
        ("migration_id", json!(mid)),
        ("rolled_back", json!(rolled_back)),
        ("compile_exit", json!(code)),
        ("unresolved", json!(unresolved_flag)),
        ("problems", json!(problems)),
    ]))
}

// ---------------------------------------------------------------- registry edits

/// `str.splitlines(keepends=True)`.
fn splitlines_keepends(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let brk = matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if brk {
            let mut end = i + c.len_utf8();
            if c == '\r' && matches!(it.peek(), Some((_, '\n'))) {
                it.next();
                end += 1;
            }
            out.push(&s[start..end]);
            start = end;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// `_set_registry_fields(text, ident, fields)`: every candidate rewrite of a
/// `- id: <ident>` entry with `fields` set (one per matching line).
pub(crate) fn set_registry_fields(text: &str, ident: &str, fields: &[(&str, &str)]) -> Vec<String> {
    let lines = splitlines_keepends(text);
    let pat = Regex::new(&format!(
        r#"^(\s*)-\s*id:\s*['"]?{}['"]?\s*\n?\z"#,
        regex::escape(ident)
    ))
    .unwrap();
    let mut out_texts = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(m) = pat.captures(line.trim_end_matches('\n')) else {
            continue;
        };
        let indent = format!("{}  ", &m[1]);
        let mut j = i + 1;
        let mut out: Vec<String> = lines[..=i].iter().map(|s| s.to_string()).collect();
        let mut seen: Vec<&str> = Vec::new();
        while j < lines.len() && lines[j].starts_with(&indent) && !pyval::lstrip(lines[j]).starts_with("- ") {
            let key = pyval::strip(lines[j]).split(':').next().unwrap_or("");
            match fields.iter().find(|(k, _)| *k == key) {
                Some((k, v)) => {
                    out.push(format!("{indent}{k}: {v}\n"));
                    seen.push(k);
                }
                None => out.push(lines[j].to_string()),
            }
            j += 1;
        }
        for (k, v) in fields {
            if !seen.contains(k) {
                out.push(format!("{indent}{k}: {v}\n"));
            }
        }
        out.extend(lines[j..].iter().map(|s| s.to_string()));
        out_texts.push(out.concat());
    }
    out_texts
}

/// `_update_registry_entry(text, reg, target, fields, expect)`: rewrite exactly
/// the registry entry at flat position `pos` (a bare `- id:` line can repeat
/// across systems, so each candidate is re-parsed and accepted only when that
/// entry alone changed as `expect` says).
pub(crate) fn update_registry_entry(
    text: &str,
    reg: &Registry,
    pos: usize,
    fields: &[(&str, &str)],
    expect: impl Fn(&mut JdexId),
) -> Result<String, E> {
    let before: Vec<JdexId> = reg.ids().into_iter().cloned().collect();
    let Some(target) = before.get(pos) else {
        return Err(E::cmd(3, "ID is not registered"));
    };
    let mut want = before.clone();
    expect(&mut want[pos]);
    for cand in set_registry_fields(text, &target.id, fields) {
        let Ok(parsed) = jdex::parse_registry_text(&cand) else {
            continue;
        };
        let after: Vec<JdexId> = parsed.ids().into_iter().cloned().collect();
        if after.len() == before.len() && after == want {
            return Ok(cand);
        }
    }
    Err(E::cmd(
        3,
        format!("ID {} not found as a '- id:' entry in the registry", target.id),
    ))
}

/// Flat position of `reg.find(r)` in `reg.ids()`.
pub(crate) fn find_pos(reg: &Registry, r: &str) -> Option<usize> {
    reg.ids()
        .iter()
        .position(|i| i.id == r || i.sys.as_ref().is_some_and(|s| format!("{s}.{}", i.id) == r))
}

// ---------------------------------------------------------------- migrate

pub fn migrate(m: &Matches) -> i32 {
    let dry_run = m.flag("dry_run");
    let apply_plan = m.str("apply_plan").filter(|s| !s.is_empty());
    let publish = m.str("publish").filter(|s| !s.is_empty());
    let rollback = m.str("rollback").filter(|s| !s.is_empty());
    let modes = [
        apply_plan.is_some(),
        publish.is_some(),
        rollback.is_some(),
        dry_run && rollback.is_none(),
    ];
    if modes.iter().filter(|b| **b).count() != 1 {
        out::eprintln("atlas jdex migrate: choose exactly one of --dry-run, --apply, --publish, --rollback");
        return 2;
    }
    let root = m.str("root");
    let now = m.str("now");
    let as_json = m.flag("as_json");
    let local_only = m.flag("local_only");
    if let Some(rb) = rollback {
        return jdex_migrate::rollback(
            &rb,
            root.as_deref(),
            dry_run,
            local_only,
            now.as_deref(),
            as_json,
            m.str("fleet_policy").as_deref(),
        );
    }
    if let Some(plan) = apply_plan {
        return jdex_migrate::apply(&jdex_migrate::ApplyArgs {
            plan_file: &plan,
            root: root.as_deref(),
            approved_by: m.str("approved_by").as_deref(),
            staging: m.str("staging").as_deref(),
            local_only,
            now: now.as_deref(),
            as_json,
            fleet_policy: m.str("fleet_policy").as_deref(),
        });
    }
    if let Some(rc) = publish {
        return jdex_migrate::publish(
            &rc,
            root.as_deref(),
            local_only,
            as_json,
            m.str("fleet_policy").as_deref(),
            now.as_deref(),
        );
    }
    jdex_migrate::dry_run(&jdex_migrate::DryRunArgs {
        root: root.as_deref(),
        draft: m.str("draft").as_deref(),
        mapping: m.str("mapping").as_deref(),
        out: m.str("out").as_deref(),
        now: now.as_deref(),
        local_only,
        fleet_policy: m.str("fleet_policy").as_deref(),
        as_json,
    })
}

// ---------------------------------------------------------------- compliance

/// `store_report(...)` -> (report, findings) (Python's `_findings` key).
#[allow(clippy::too_many_arguments)]
fn store_report(
    root: &Path,
    schema: &Obj,
    flag: Option<&str>,
    now: &Instant,
    fleet_compliance: bool,
    store_key: Option<&str>,
    require_header: bool,
    inventory_entry: Option<&Obj>,
) -> (Obj, Vec<Obj>) {
    let _ = fleet_compliance;
    let key = match store_key {
        Some(k) if !k.is_empty() => k.to_string(),
        _ => atlas_id(schema),
    };
    let mut state = fleet_policy::load_state(&key, flag, &project(root), now, require_header, false);
    if let Some(entry) = inventory_entry {
        state.reconcile_inventory(entry);
    }
    let decision = fleet_policy::decide(root, Some(schema), &mut state, now, Some(&key), true);
    let mut findings: Vec<Obj> = decision.into_iter().collect();
    let eff = effective(Some(schema)).jdex;
    let mut inbox_stale = 0i64;
    if truthy(eff.get("enabled")) {
        let (rules, info) = jdex::run_rules(root, schema, now, Some(&key));
        findings.extend(
            rules
                .into_iter()
                .filter(|f| f.get("severity").and_then(Value::as_str) == Some("critical")),
        );
        inbox_stale = match info.get("inbox_stale") {
            Some(v) if pyval::truthy(v) => pyval::int_(v).unwrap_or(0),
            _ => 0,
        };
    }
    let block = state.block().unwrap_or_default();
    let classification = match state.classification() {
        Some(c) if !c.is_empty() => c,
        _ if state.unknown_reason.as_deref().is_some_and(|r| !r.is_empty()) => "unknown".into(),
        _ => "unmanaged".into(),
    };
    let compliance_state = state
        .entry
        .as_ref()
        .and_then(|e| e.get("compliance_state").cloned())
        .unwrap_or(Value::Null);
    let enforcement_at = match block.get("enforcement_at") {
        Some(v) if pyval::truthy(v) => v.clone(),
        _ => json!(WAVE3_ENFORCEMENT_AT),
    };
    let report = obj(vec![
        ("store_key", json!(key)),
        ("management_classification", json!(classification)),
        ("compliance_state", compliance_state),
        ("policy_digest", opt_value(state.digest.clone())),
        ("enforcement_at", enforcement_at),
        (
            "findings",
            Value::Array(
                findings
                    .iter()
                    .map(|f| f.get("code").cloned().unwrap_or(Value::Null))
                    .collect(),
            ),
        ),
        (
            "jdex",
            json!({
                "enabled": eff.get("enabled").cloned().unwrap_or(Value::Null),
                "migrated_at": eff.get("migrated_at").cloned().unwrap_or(Value::Null),
                "inbox_stale": inbox_stale,
            }),
        ),
        ("revision", opt_value(gitcmd::head_commit(root))),
    ]);
    (report, findings)
}

/// `_exit_for(codes)`.
pub(crate) fn exit_for(codes: &[Value]) -> i32 {
    let has = |c: &str| codes.iter().any(|v| v.as_str() == Some(c));
    if ["JDEX-REQUIRED", "JDEX-REGRESSION", "JDEX-POLICY-UNKNOWN", "JDEX-RULE"]
        .iter()
        .any(|c| has(c))
    {
        return 2;
    }
    if has("JDEX-MIGRATION-PENDING") {
        return 1;
    }
    0
}

/// `_attest(report, root, now)`.
fn attest(report: &Obj, root: Option<&Path>, now: &Instant) -> Obj {
    let mut plan = Value::Null;
    if let Some(root) = root {
        let dir = root.join(MIGRATION_DIR);
        if !symlinked(root, MIGRATION_DIR) && dir.is_dir() {
            let mut names: Vec<String> = std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            for name in names {
                if !name.ends_with(".json") || !fleet_policy::MIGRATION_RECEIPT_RE.is_match(&name) {
                    continue;
                }
                let p = dir.join(&name);
                if symlinked(root, &format!("{MIGRATION_DIR}/{name}")) || !p.is_file() {
                    continue;
                }
                static DIGEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^sha256:[0-9a-f]{64}$").unwrap());
                let stem = name.strip_suffix(".json").unwrap_or(&name);
                if let Ok(text) = read_text(&p)
                    && let Ok(Value::Object(d)) = loads(&text)
                    && pyval::eq(
                        d.get("store_key").unwrap_or(&Value::Null),
                        report.get("store_key").unwrap_or(&Value::Null),
                    )
                    && d.get("migration_id").and_then(Value::as_str) == Some(stem)
                    && let Some(Value::String(digest)) = d.get("plan_digest")
                    && DIGEST.is_match(digest)
                {
                    plan = json!(digest);
                }
            }
        }
    }
    let mut counts = Obj::new();
    if let Some(Value::Array(codes)) = report.get("findings") {
        for c in codes {
            let k = pyval::str_(c);
            let n = counts.get(&k).and_then(Value::as_i64).unwrap_or(0);
            counts.insert(k, json!(n + 1));
        }
    }
    let mut codes: Vec<String> = counts.keys().cloned().collect();
    codes.sort();
    obj(vec![
        ("attestation_version", json!(1)),
        ("store_key", report.get("store_key").cloned().unwrap_or(Value::Null)),
        ("state", report.get("compliance_state").cloned().unwrap_or(Value::Null)),
        (
            "classification",
            report.get("management_classification").cloned().unwrap_or(Value::Null),
        ),
        ("codes", json!(codes)),
        ("counts", Value::Object(counts)),
        ("plan_digest", plan),
        ("revision", report.get("revision").cloned().unwrap_or(Value::Null)),
        ("tool_version", json!(tool_version())),
        ("time", json!(utc_stamp(now))),
    ])
}

/// `_find_checkouts(base, depth=3)`.
fn find_checkouts(base: &Path, depth: usize) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let mut stack = vec![(base.to_path_buf(), 0usize)];
    while let Some((d, n)) = stack.pop() {
        for name in ["CONTRACT.json", "SCHEMA.json"] {
            let p = d.join(name);
            if p.is_file() {
                let aid = read_text(&p)
                    .ok()
                    .and_then(|t| loads(&t).ok())
                    .and_then(|v| v.as_object().and_then(|o| o.get("atlas_id").cloned()));
                if let Some(aid) = aid.filter(pyval::truthy) {
                    let key = pyval::str_(&aid);
                    if !found.iter().any(|(k, _)| *k == key) {
                        found.push((key, d.clone()));
                    }
                }
            }
        }
        if n < depth {
            let mut children: Vec<PathBuf> = std::fs::read_dir(&d)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.path())
                        .filter(|c| {
                            c.is_dir()
                                && !c.is_symlink()
                                && !c.file_name().is_some_and(|f| f.to_string_lossy().starts_with('.'))
                        })
                        .collect()
                })
                .unwrap_or_default();
            children.sort();
            stack.extend(children.into_iter().map(|c| (c, n + 1)));
        }
    }
    found
}

/// `_inventory_row_problem(s)`.
fn inventory_row_problem(s: &Value) -> Option<String> {
    let Some(d) = s.as_object() else {
        return Some("must be an object".into());
    };
    match d.get("store_key") {
        Some(Value::String(k)) if !pyval::strip(k).is_empty() => {}
        _ => return Some("has no store_key".into()),
    }
    let miss: Vec<&str> = fleet_policy::STORE_REQUIRED
        .iter()
        .copied()
        .filter(|k| matches!(d.get(*k), None | Some(Value::Null)))
        .collect();
    if !miss.is_empty() {
        return Some(format!("missing {}", miss.join(", ")));
    }
    let one_of =
        |k: &str, allowed: &[&str]| matches!(d.get(k), Some(Value::String(c)) if allowed.contains(&c.as_str()));
    if !one_of("management_classification", &fleet_policy::CLASSIFICATIONS) {
        return Some("management_classification is invalid".into());
    }
    if !one_of("confidentiality_boundary", &fleet_policy::CONFIDENTIALITY_BOUNDARIES) {
        return Some("confidentiality_boundary is invalid".into());
    }
    if !one_of("compliance_state", &fleet_policy::COMPLIANCE_STATES) {
        return Some("compliance_state is invalid".into());
    }
    None
}

fn codes_of(rep: &Obj) -> Vec<Value> {
    match rep.get("findings").or_else(|| rep.get("codes")) {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    }
}

fn join_codes(codes: &[Value]) -> String {
    let s = codes.iter().map(pyval::str_).collect::<Vec<_>>().join(", ");
    if s.is_empty() { "ok".into() } else { s }
}

pub fn compliance(m: &Matches) -> i32 {
    let root = m.str("root").filter(|s| !s.is_empty());
    let fleet = m.str("fleet").filter(|s| !s.is_empty());
    let checkouts = m.str("checkouts").filter(|s| !s.is_empty());
    let fleet_policy_src = m.str("fleet_policy");
    let attest_flag = m.flag("attest");
    let as_json = m.flag("as_json");
    let title = "compliance";
    let when = match fleet_policy::parse_now(m.str("now").as_deref()) {
        Ok(w) => w,
        Err(e) => {
            emit_error(&e.to_string(), as_json, title);
            return 3;
        }
    };
    if fleet.is_some() && root.is_some() {
        emit_error("use --root or --fleet, not both", as_json, title);
        return 3;
    }
    if let Some(fleet) = fleet {
        let Some(checkouts) = checkouts else {
            emit_error("--fleet requires --checkouts", as_json, title);
            return 3;
        };
        let text = match read_text(Path::new(&fleet)) {
            Ok(t) => t,
            Err(E::Os(e) | E::Unicode(e)) => {
                emit_error(&format!("inventory unreadable: {e}"), as_json, title);
                return 3;
            }
            Err(e) => return crash(&e),
        };
        let inv = match fleet_policy::policy_yaml(&text) {
            Ok(v) => v,
            Err(e) => {
                emit_error(&format!("inventory unreadable: {e}"), as_json, title);
                return 3;
            }
        };
        let Some(stores) = inv.as_object().and_then(|o| o.get("stores")).and_then(Value::as_array) else {
            emit_error("inventory must be a mapping with a 'stores' list", as_json, title);
            return 3;
        };
        if let Some(inventory_error) = fleet_policy::validate_document(inv.as_object().unwrap(), false) {
            let row_problems: Vec<(usize, String)> = stores
                .iter()
                .enumerate()
                .filter_map(|(i, s)| inventory_row_problem(s).map(|p| (i, p)))
                .collect();
            if let Some((i, why)) = row_problems.first() {
                let rows: Vec<usize> = row_problems.iter().map(|(n, _)| *n).collect();
                emit(
                    &obj(vec![
                        ("ok", json!(false)),
                        ("error", json!(format!("inventory stores[{i}] {why}"))),
                        ("invalid_rows", json!(rows)),
                    ]),
                    as_json,
                    title,
                );
                return 3;
            }
            emit_error(&format!("inventory invalid: {inventory_error}"), as_json, title);
            return 3;
        }
        let problems: Vec<(usize, String)> = stores
            .iter()
            .enumerate()
            .filter_map(|(i, s)| inventory_row_problem(s).map(|p| (i, p)))
            .collect();
        if let Some((i, why)) = problems.first() {
            let rows: Vec<usize> = problems.iter().map(|(n, _)| *n).collect();
            emit(
                &obj(vec![
                    ("ok", json!(false)),
                    ("error", json!(format!("inventory stores[{i}] {why}"))),
                    ("invalid_rows", json!(rows)),
                ]),
                as_json,
                title,
            );
            return 3;
        }
        let found = find_checkouts(&crate::core::paths::pure(Path::new(&checkouts)), 3);
        let policy_src = match fleet_policy_src.as_deref() {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => crate::core::paths::s(&crate::core::paths::resolve(Path::new(&fleet))),
        };
        let enforcement = inv
            .get("enforcement")
            .filter(|v| pyval::truthy(v))
            .and_then(|v| v.get("enforcement_at"))
            .filter(|v| pyval::truthy(v))
            .cloned()
            .unwrap_or_else(|| json!(WAVE3_ENFORCEMENT_AT));
        let mut reports: Vec<Obj> = Vec::new();
        for entry in stores {
            let key = pstr(entry.get("store_key"));
            let croot = found.iter().find(|(k, _)| *k == key).map(|(_, p)| p.clone());
            let rep = match &croot {
                None => {
                    let managed = entry.get("management_classification").and_then(Value::as_str) == Some("managed");
                    let findings: Vec<&str> = if managed { vec!["JDEX-POLICY-UNKNOWN"] } else { vec![] };
                    obj(vec![
                        ("store_key", json!(key)),
                        (
                            "management_classification",
                            entry.get("management_classification").cloned().unwrap_or(Value::Null),
                        ),
                        (
                            "compliance_state",
                            entry.get("compliance_state").cloned().unwrap_or(Value::Null),
                        ),
                        ("policy_digest", Value::Null),
                        ("enforcement_at", enforcement.clone()),
                        ("findings", json!(findings)),
                        (
                            "jdex",
                            json!({"enabled": null, "migrated_at": null, "inbox_stale": null}),
                        ),
                        ("revision", Value::Null),
                        ("note", json!("checkout not found under --checkouts")),
                    ])
                }
                Some(c) => {
                    let schema = load_schema(c).unwrap_or_default();
                    let require_header = fleet_policy_src.as_deref().is_some_and(|s| !s.is_empty());
                    store_report(
                        c,
                        &schema,
                        Some(&policy_src),
                        &when,
                        true,
                        Some(&key),
                        require_header,
                        entry.as_object(),
                    )
                    .0
                }
            };
            reports.push(if attest_flag {
                attest(&rep, croot.as_deref(), &when)
            } else {
                rep
            });
        }
        let codes: Vec<Value> = reports.iter().flat_map(codes_of).collect();
        let code = exit_for(&codes);
        if as_json {
            out::json2(&json!({"ok": code == 0, "stores": reports, "count": reports.len()}));
        } else {
            out::println(&format!("atlas jdex compliance — {} store(s)", reports.len()));
            for rep in &reports {
                out::println(&format!(
                    "  {}: {}",
                    pstr(rep.get("store_key")),
                    join_codes(&codes_of(rep))
                ));
            }
        }
        return code;
    }
    let r = store_root(root.as_deref());
    let schema = match load_schema(&r) {
        Ok(s) => s,
        Err(e) => {
            emit_error(if e.is_empty() { "missing contract" } else { &e }, as_json, title);
            return 3;
        }
    };
    let (rep, findings) = store_report(
        &r,
        &schema,
        fleet_policy_src.as_deref(),
        &when,
        m.flag("fleet_compliance"),
        None,
        true,
        None,
    );
    let codes = codes_of(&rep);
    let code = exit_for(&codes);
    let out_obj = if attest_flag {
        attest(&rep, Some(&r), &when)
    } else {
        let mut o = rep.clone();
        o.insert("ok".into(), json!(code == 0));
        o
    };
    if as_json {
        out::json2(&Value::Object(out_obj));
    } else {
        out::println(&format!(
            "atlas jdex compliance — {} ({}): {}",
            pstr(rep.get("store_key")),
            pstr(rep.get("management_classification")),
            join_codes(&codes)
        ));
        if !attest_flag {
            for f in &findings {
                out::println(&format!("  [{}] {}", pstr(f.get("code")), pstr(f.get("msg"))));
            }
        }
    }
    code
}

// ---------------------------------------------------------------- check / verify

pub fn check(m: &Matches) -> i32 {
    let as_json = m.flag("as_json");
    let r = store_root(m.str("root").as_deref());
    let schema = match load_schema(&r) {
        Ok(s) => s,
        Err(e) => {
            emit_error(if e.is_empty() { "missing contract" } else { &e }, as_json, "check");
            return 2;
        }
    };
    let when = match fleet_policy::parse_now(m.str("now").as_deref()) {
        Ok(w) => w,
        Err(e) => return crash(&E::from(e)),
    };
    if !truthy(effective(Some(&schema)).jdex.get("enabled")) {
        emit(
            &obj(vec![
                ("ok", json!(true)),
                ("enabled", json!(false)),
                ("findings", json!([])),
            ]),
            as_json,
            "check",
        );
        return 0;
    }
    let (findings, info) = jdex::run_rules(&r, &schema, &when, Some(&atlas_id(&schema)));
    let crit = findings
        .iter()
        .any(|f| f.get("severity").and_then(Value::as_str) == Some("critical"));
    let mut payload = obj(vec![("ok", json!(!crit)), ("enabled", json!(true))]);
    for (k, v) in info {
        payload.insert(k, v);
    }
    payload.insert(
        "findings".into(),
        Value::Array(findings.iter().cloned().map(Value::Object).collect()),
    );
    emit(&payload, as_json, "check");
    if crit {
        2
    } else if findings.is_empty() {
        0
    } else {
        1
    }
}

pub fn verify(m: &Matches) -> i32 {
    let as_json = m.flag("as_json");
    let r = store_root(m.str("root").as_deref());
    let mid = match receipt_id(&m.str("receipt").unwrap_or_default()) {
        Ok(mid) => mid,
        Err(e) => {
            emit_error(&e.msg(), as_json, "verify");
            return 2;
        }
    };
    let rp_rel = format!("{MIGRATION_DIR}/{mid}.json");
    let rp = r.join(&rp_rel);
    if symlinked(&r, &rp_rel) {
        let payload = json!({"ok": false, "migration_id": mid, "problems": ["migration receipt crosses a symlink"]});
        if as_json {
            out::json2(&payload);
        } else {
            out::println(&format!("atlas jdex verify — {mid}: FAIL"));
            out::println("  migration receipt crosses a symlink");
        }
        return 4;
    }
    if !rp.is_file() {
        emit_error(&format!("receipt {rp_rel} not found"), as_json, "verify");
        return 2;
    }
    let data = match read_text(&rp).and_then(|t| loads(&t)) {
        Ok(d) => d,
        Err(e @ (E::Os(_) | E::Unicode(_) | E::Json(_))) => {
            let problem = format!("migration receipt unreadable: {}", e.msg());
            let payload = json!({"ok": false, "migration_id": mid, "rolled_back": false, "problems": [problem]});
            if as_json {
                out::json2(&payload);
            } else {
                out::println(&format!("atlas jdex verify — {mid}: FAIL"));
                out::println(&format!("  {problem}"));
            }
            return 4;
        }
        Err(e) => return crash(&e),
    };
    let payload = match verify_migration(&r, &mid, &data, VerifyOpts::default()) {
        Ok(p) => p,
        Err(e) => return crash(&e),
    };
    let ok = truthy(payload.get("ok"));
    if as_json {
        out::json2(&Value::Object(payload));
    } else {
        out::println(&format!(
            "atlas jdex verify — {mid}: {}",
            if ok { "ok" } else { "FAIL" }
        ));
        if let Some(Value::Array(ps)) = payload.get("problems") {
            for p in ps {
                out::println(&format!("  {}", pyval::str_(p)));
            }
        }
    }
    if ok { 0 } else { 4 }
}

// ---------------------------------------------------------------- archive

struct ArchiveArgs {
    target: Option<String>,
    close_id: Option<String>,
    year: Option<String>,
    now: Option<String>,
    no_commit: bool,
    dry_run: bool,
    as_json: bool,
}

enum ArchiveNext {
    Done,
    Move { src: String, dst: String },
}

/// Two archival scopes: whole-ID closure (registry only) or partial archival
/// into `XX.09 Archive/YYYY/`.
pub fn archive(m: &Matches) -> i32 {
    let a = ArchiveArgs {
        target: m.str("target"),
        close_id: m.str("close_id"),
        year: m.str("year"),
        now: m.str("now"),
        no_commit: m.flag("no_commit"),
        dry_run: m.flag("dry_run"),
        as_json: m.flag("as_json"),
    };
    let r = store_root(m.str("root").as_deref());
    let mut lock = None;
    let res = archive_inner(&r, &a, &mut lock);
    if let Some(l) = &lock {
        crate::core::schema_upgrade::release_store_lock(l);
    }
    match res {
        Ok(ArchiveNext::Done) => 0,
        Ok(ArchiveNext::Move { src, dst }) => mvcmd::run_args(
            &mvcmd::Args {
                src,
                dst,
                dry_run: a.dry_run,
                reason: "archived".into(),
                restore: false,
                no_commit: a.no_commit,
                fleet_policy: None,
                now: a.now.clone(),
            },
            Some(&crate::core::paths::s(&r)),
            a.as_json,
        ),
        Err(E::Cmd { code, msg, .. }) => {
            emit_error(&msg, a.as_json, "archive");
            code
        }
        Err(e @ (E::Policy(_) | E::Jdex(_) | E::Git(_) | E::Os(_))) => {
            emit_error(&e.msg(), a.as_json, "archive");
            3
        }
        Err(e) => crash(&e),
    }
}

/// `_close_registry(...)`: write, gate and (optionally) commit a closed
/// registry; restore registry and index on any failure.
fn close_registry(
    r: &Path,
    reg_rel: &str,
    new_text: &str,
    ident: &str,
    no_commit: bool,
    now: Option<&str>,
) -> Result<Option<String>, E> {
    let path = r.join(reg_rel);
    let original = std::fs::read(&path).map_err(|e| E::Os(jsonutil::oserror(&e, &path)))?;
    let index_tree = gitcmd::out(r, &["write-tree"], true)?;
    let head = gitcmd::head_commit(r);
    let res = (|| -> Result<Option<String>, E> {
        write_text(&path, new_text)?;
        gitcmd::git(r, &["add", "--", reg_rel], true, None)?;
        let (code, critical) = mvcmd::compile_exit(r, None, now);
        if code != 0 {
            if unresolved(&critical) {
                return Err(E::cmd(3, "unresolved migration reference"));
            }
            let mut detail = critical
                .iter()
                .take(3)
                .map(|c| critical_line(c, false))
                .collect::<Vec<_>>()
                .join("; ");
            if detail.is_empty() {
                detail = format!("compile exit {code}");
            }
            return Err(E::cmd(
                4,
                format!("compile --migration-check failed on the staged result: {detail}"),
            ));
        }
        if no_commit {
            return Ok(None);
        }
        gitcmd::git(
            r,
            &["commit", "-q", "-m", &format!("atlas jdex archive: close {ident}")],
            true,
            None,
        )?;
        Ok(gitcmd::head_commit(r))
    })();
    if res.is_err() && gitcmd::head_commit(r) == head {
        std::fs::write(&path, &original).map_err(|e| E::Os(jsonutil::oserror(&e, &path)))?;
        gitcmd::git(
            r,
            &["restore", "--staged", &format!("--source={index_tree}"), "--", reg_rel],
            true,
            None,
        )?;
    }
    res
}

fn archive_inner(
    r: &Path,
    a: &ArchiveArgs,
    lock: &mut Option<crate::core::schema_upgrade::StoreLock>,
) -> Result<ArchiveNext, E> {
    let when = fleet_policy::parse_now(a.now.as_deref())?;
    let close_id = a.close_id.clone().filter(|s| !s.is_empty());
    if close_id.is_some() && a.target.is_none() && !a.dry_run {
        *lock = Some(acquire_lock(r, "jdex-archive")?);
    }
    let schema = schema_or(r, 2)?;
    if !truthy(effective(Some(&schema)).jdex.get("enabled")) {
        return Err(E::cmd(3, "JDex is not enabled for this store"));
    }
    let (reg, rerr) = jdex::load_registry(r, Some(&schema));
    let Some(reg) = reg else {
        return Err(E::cmd(
            3,
            format!("JDex registry unreadable: {}", rerr.unwrap_or_else(|| "None".into())),
        ));
    };
    let target = a.target.clone().filter(|s| !s.is_empty());
    if close_id.is_some() == target.is_some() {
        return Err(E::cmd(
            2,
            "pass either --close <AC.ID> (whole-ID closure) or <path> (partial archival)",
        ));
    }
    if let Some(close_id) = close_id {
        let Some(pos) = find_pos(&reg, &close_id) else {
            return Err(E::cmd(3, format!("ID {close_id} is not registered")));
        };
        if reg.ids().iter().filter(|i| i.id == close_id).count() > 1 {
            return Err(E::cmd(
                3,
                format!("ID {close_id} is registered in more than one system; pass <SYS>.{close_id}"),
            ));
        }
        let ident = reg.ids()[pos].clone();
        if ident.status == "closed" {
            return Err(E::cmd(3, format!("ID {close_id} is already closed")));
        }
        let reg_rel = jdex::registry_rel(Some(&schema));
        let reg_path = r.join(&reg_rel);
        let text = match read_text(&reg_path) {
            Err(E::Unicode(m)) => return Err(E::Other(m)),
            t => t?,
        };
        let day = today(&when);
        let closed_field = format!("\"{day}\"");
        let new_text = update_registry_entry(
            &text,
            &reg,
            pos,
            &[("status", "closed"), ("closed", &closed_field)],
            |i| {
                i.status = "closed".into();
                i.closed = Some(day.clone());
            },
        )?;
        jdex::parse_registry_text(&new_text)?;
        let mut payload = obj(vec![
            ("ok", json!(true)),
            ("scope", json!("whole_id_closure")),
            ("id", json!(ident.id)),
            ("closed", json!(day)),
            ("path_churn", json!(0)),
            ("dry_run", json!(a.dry_run)),
            ("commit", Value::Null),
        ]);
        if !a.dry_run {
            if !dirty(r)?.is_empty() {
                return Err(E::cmd(5, "working tree is not clean"));
            }
            let commit = close_registry(r, &reg_rel, &new_text, &ident.id, a.no_commit, a.now.as_deref())?;
            payload.insert("commit".into(), opt_value(commit));
        }
        emit(&payload, a.as_json, "archive");
        return Ok(ArchiveNext::Done);
    }
    let src = mvcmd::norm(&target.unwrap_or_default());
    let ident = reg
        .ids()
        .into_iter()
        .find(|i| {
            jdex::id_folder(r, &reg, i)
                .filter(|f| !f.is_empty())
                .is_some_and(|f| src == f || src.starts_with(&format!("{f}/")))
        })
        .cloned();
    let Some(ident) = ident else {
        return Err(E::cmd(3, format!("{src} is not inside a registered JDex ID")));
    };
    let cfolder = jdex::path_category(&reg, &ident.ac, ident.sys.as_deref())
        .and_then(|cat| jdex::category_folder(r, &reg, cat))
        .filter(|f| !f.is_empty());
    let Some(cfolder) = cfolder else {
        return Err(E::cmd(3, format!("category folder for {} not found", ident.ac)));
    };
    let yy = match a.year.as_deref() {
        Some(y) if !y.is_empty() => y.to_string(),
        _ => chrono::Datelike::year(&when).to_string(),
    };
    static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{4}\n?\z").unwrap());
    if !YEAR.is_match(&yy) {
        return Err(E::cmd(2, "--year must be YYYY"));
    }
    let base = src.rsplit('/').next().unwrap_or(&src).to_string();
    let prefixed = if base.ends_with(".raw.md") || base.starts_with(&format!("{} ", ident.id)) {
        base
    } else {
        format!("{} {base}", ident.id)
    };
    let dst = format!("{cfolder}/{}.09 Archive/{yy}/{prefixed}", ident.ac);
    Ok(ArchiveNext::Move { src, dst })
}

#[cfg(test)]
mod tests {
    use super::*;

    const REG: &str = "# JDex\n\n## Index\n\n```yaml\njdex: 1\nstore: s\nsystems:\n  - name: Store\n    categories:\n      - ac: \"11\"\n        name: Things\n        ids:\n          - id: \"11.10\"\n            name: Alpha\n          - id: \"11.11\"\n            name: Beta\n            status: open\n```\n";

    #[test]
    fn set_fields_replaces_and_appends() {
        let out = set_registry_fields(REG, "11.11", &[("status", "closed"), ("closed", "\"2026-01-02\"")]);
        assert_eq!(out.len(), 1);
        assert!(out[0].contains(
            "          - id: \"11.11\"\n            name: Beta\n            status: closed\n            closed: \"2026-01-02\"\n```"
        ));
        assert!(set_registry_fields(REG, "11.12", &[("legacy", "true")]).is_empty());
    }

    #[test]
    fn update_entry_checks_parse() {
        let reg = jdex::parse_registry_text(REG).unwrap();
        let pos = find_pos(&reg, "11.10").unwrap();
        let out = update_registry_entry(REG, &reg, pos, &[("legacy", "true")], |i| i.legacy = true).unwrap();
        assert!(out.contains("name: Alpha\n            legacy: true\n"));
        let err = update_registry_entry(REG, &reg, pos, &[("legacy", "true")], |i| i.legacy = false);
        assert!(matches!(err, Err(E::Cmd { code: 3, .. })));
    }

    #[test]
    fn receipt_ids_and_exit_codes() {
        let id = "01JABCDEFGHJKMNPQRSTVWXYZ0";
        assert_eq!(receipt_id(&format!(".atlas/jdex-migration/{id}.json")).unwrap(), id);
        assert_eq!(receipt_id(id).unwrap(), id);
        assert!(receipt_id("01JABCDEFGHJKMNPQRSTVWXYZI").is_err());
        assert_eq!(exit_for(&[json!("JDEX-MIGRATION-PENDING")]), 1);
        assert_eq!(exit_for(&[json!("JDEX-MIGRATION-PENDING"), json!("JDEX-RULE")]), 2);
        assert_eq!(exit_for(&[json!("OTHER")]), 0);
    }

    #[test]
    fn keepends_split() {
        assert_eq!(
            splitlines_keepends("a\r\nb\rc\n\nd"),
            vec!["a\r\n", "b\r", "c\n", "\n", "d"]
        );
    }
}

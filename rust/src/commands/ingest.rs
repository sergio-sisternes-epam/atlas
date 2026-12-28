//! Port of `scripts/atlas_cli/commands/ingest.py`: prepare one local SGM(R)
//! chain for trusted publication.
//!
//! Flow: private workspace outside the store -> King's Guard admission
//! (`atlas-raw-admission admit`) or a pre-admitted bundle -> Atlas verification
//! of envelope, payload pointers, LFS objects and the signed receipt -> dedup on
//! (store_key, security_domain, sha256(admitted bytes)) -> complete memory, gist
//! and schema in a private checkout, then exchange it atomically with the live
//! checkout. Nothing is pushed.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::commands::validate::checks::GIST_PARENT_TYPES;
use crate::core::capabilities::{self, effective};
use crate::core::ingest_workspace::{self, IngestWsError};
use crate::core::paths::{self, INGEST_WORKSPACE_PREFIX, has_symlink_component, join_under, regular_file, store_root};
use crate::core::raw::{self, RawReport, Receipt};
use crate::core::recall_config::schema_version;
use crate::core::schema::{compute_stamp_shape, contract_filename, load_schema, staging_dir_name};
use crate::core::schema_upgrade::{LOCK_NAME, acquire_store_lock, release_store_lock};
use crate::core::{fleet_policy, gitcmd, jsonutil, provenance, pyval, receipts};
use crate::out;
use crate::pyjson;
use crate::pyyaml_dump::{DumpOpts, safe_dump};

type Obj = Map<String, Value>;

pub const ADMISSION_ENV: &str = "ATLAS_RAW_ADMISSION_CMD";
static SLUG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,79}\n?\z").unwrap());
static DATE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}\n?\z").unwrap());
static RELATES_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*relates_to\s*:").unwrap());
static ITEM_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*)-\s+").unwrap());

pub const ADMISSION_DIAGNOSTIC_CODES: [&str; 24] = [
    "ADM-ATTRIBUTES",
    "ADM-RAW-DISABLED",
    "ADM-RAW-MUTATION",
    "ADM-FRONTMATTER-OVERSIZE",
    "ADM-INLINE-OVERSIZE",
    "ADM-RECEIPT-MISMATCH",
    "ADM-NOT-LFS-POINTER",
    "ADM-LFS-OBJECT-MISSING",
    "ADM-LFS-SIZE",
    "ADM-RECEIPT-MISSING",
    "ADM-RECEIPT-INVALID",
    "ADM-UNSIGNED",
    "ADM-SIGNATURE-INVALID",
    "ADM-SIGNER-UNTRUSTED",
    "ADM-POLICY-UNKNOWN",
    "ADM-POLICY-EXPIRED",
    "ADM-RECEIPT-STALE",
    "ADM-RECEIPT-FUTURE",
    "ADM-VERDICT",
    "ADM-REDACTION-UNDISCLOSED",
    "ADM-OVER-THRESHOLD-UNAPPROVED",
    "ADM-LOCKED",
    "ADM-BUDGET-EXCEEDED",
    "ADM-INTERNAL",
];

/// `IngestError(code, finding, msg)`. `Os` is an `OSError` and `Internal` a
/// `GitError`/`ValueError`: both report `ADM-INTERNAL` (exit 4). `Crash`
/// stands for any other uncaught Python exception.
#[derive(Debug, Clone)]
pub enum IngestError {
    Fail(i32, String, String),
    Os(String),
    Internal(String),
    Crash(String),
}

fn fail<T>(code: i32, finding: &str, msg: impl Into<String>) -> Result<T, IngestError> {
    Err(IngestError::Fail(code, finding.to_string(), msg.into()))
}

impl From<gitcmd::GitError> for IngestError {
    fn from(e: gitcmd::GitError) -> Self {
        IngestError::Internal(e.0)
    }
}

impl From<IngestWsError> for IngestError {
    fn from(e: IngestWsError) -> Self {
        match e {
            IngestWsError::Os(m) => IngestError::Os(m),
            IngestWsError::Value(m) | IngestWsError::Git(m) => IngestError::Internal(m),
            IngestWsError::Crash(m) => IngestError::Crash(m),
        }
    }
}

fn os_err(e: &std::io::Error, path: &Path) -> IngestError {
    IngestError::Os(jsonutil::oserror(e, path))
}

fn crash(e: impl std::fmt::Display) -> IngestError {
    IngestError::Crash(e.to_string())
}

fn emit(as_json: bool, payload: &Value) {
    if as_json {
        out::json2(payload);
        return;
    }
    let s = |k: &str| pyval::str_(payload.get(k).unwrap_or(&Value::Null));
    let t = |k: &str| pyval::truthy_opt(payload.get(k));
    if t("ok") {
        if t("deduplicated") {
            out::println(&format!("atlas ingest — deduplicated: {}", s("envelope")));
        } else {
            out::println(&format!(
                "atlas ingest — prepared {} (receipt {})",
                s("envelope"),
                s("receipt")
            ));
            if let Some(ps) = payload.get("payloads").and_then(Value::as_array) {
                for p in ps {
                    out::println(&format!("  payload: {}", pyval::str_(p)));
                }
            }
        }
        if t("commit") {
            out::println(&format!("commit: {}", s("commit")));
        }
        let state = payload
            .get("handoff")
            .and_then(|h| h.get("state"))
            .map(pyval::str_)
            .unwrap_or_default();
        out::println(&format!("{state}; not pushed"));
    } else {
        out::println(&format!("atlas ingest — FAIL [{}]: {}", s("code"), s("error")));
    }
}

/// `admission_command(root, flag)`: the deployment-pinned admission executable.
pub fn admission_command(root: &Path, flag: Option<&str>) -> Result<Vec<String>, IngestError> {
    let command = match crate::core::deployment::trusted_command(root, "raw_admission", ADMISSION_ENV) {
        Ok(c) => paths::s(&c),
        Err(e) => return fail(5, "ADM-INTERNAL", format!("untrusted admission command: {e}")),
    };
    if let Some(f) = flag.filter(|f| !f.is_empty())
        && f != command
    {
        return fail(5, "ADM-INTERNAL", "--admission-cmd differs from trusted deployment");
    }
    Ok(vec![command])
}

fn trusted_signers(root: &Path, requested: Option<&str>) -> Result<PathBuf, IngestError> {
    receipts::trusted_signers(root, requested)
        .or_else(|e| fail(4, "ADM-SIGNER-UNTRUSTED", format!("receipt signature unchecked: {e}")))
}

fn require_signature(root: &Path, data: &Obj, requested: Option<&str>) -> Result<(), IngestError> {
    let (ok, code, msg) = receipts::verify_signature(data, &trusted_signers(root, requested)?);
    if !ok {
        return fail(4, &code, msg);
    }
    Ok(())
}

/// `_ingest_schema(root)`: the merged schema; overlays cannot change raw capabilities.
fn ingest_schema(root: &Path) -> Result<Obj, IngestError> {
    let schema = match load_schema(root) {
        Ok(s) => s,
        Err(e) => {
            return fail(
                3,
                "schema_present",
                if e.is_empty() { "missing contract".into() } else { e },
            );
        }
    };
    let name = contract_filename(root).unwrap_or_else(|| "CONTRACT.json".into());
    if let Err(stamp_error) = compute_stamp_shape(&name, &schema) {
        return fail(3, "stamp_shape", stamp_error);
    }
    let (merged, mut issues, _) = crate::core::overlay::merge_overlays(&schema, root);
    issues.extend(capabilities::validate(&schema, &name, true));
    issues.extend(capabilities::validate(&merged, &name, true));
    if let Some(first) = issues.first() {
        let g = |k: &str| pyval::str_(first.get(k).unwrap_or(&Value::Null));
        return fail(3, &g("id"), g("msg"));
    }
    if merged.get("capabilities") != schema.get("capabilities") {
        return fail(3, "schema_v2", "an overlay cannot change raw admission capabilities");
    }
    Ok(merged)
}

fn preflight(root: &Path) -> Result<Obj, IngestError> {
    let schema = ingest_schema(root)?;
    let caps = effective(Some(&schema)).raw;
    if caps.get("enabled") != Some(&Value::Bool(true)) {
        return fail(
            3,
            "RAW-CAPABILITY-DISABLED",
            "capabilities.raw.enabled is false; raw ingestion is refused",
        );
    }
    if !gitcmd::is_repo(root) {
        return fail(
            3,
            "RAW-ATTRIBUTES",
            "raw ingestion needs the store to be a Git repository root",
        );
    }
    let store = schema.get("atlas_id");
    let grants = match crate::core::deployment::deployment(root) {
        Ok(d) => d.get("raw_ingest_stores").cloned(),
        Err(e) => return fail(3, "ADM-RAW-DISABLED", e),
    };
    let granted = match (store, &grants) {
        (Some(Value::String(s)), Some(Value::Object(g))) if !s.is_empty() => pyval::eq(
            g.get(s).unwrap_or(&Value::Null),
            caps.get("security_domain").unwrap_or(&Value::Null),
        ),
        _ => false,
    };
    if !granted {
        return fail(
            3,
            "ADM-RAW-DISABLED",
            "store and security domain are not enabled for raw admission in the deployment",
        );
    }
    let store = store.and_then(Value::as_str).unwrap_or_default();
    let now = chrono::Utc::now().fixed_offset();
    let state = fleet_policy::load_state(store, None, root, &now, true, false);
    if state.unknown_reason.is_some() || (state.binding.is_some() && state.entry.as_ref().is_none_or(Obj::is_empty)) {
        return fail(3, "ADM-POLICY-UNKNOWN", "cannot establish store confidentiality");
    }
    let local_only = json!("confidential_local_only");
    let entry_boundary = state.entry.as_ref().and_then(|e| e.get("confidentiality_boundary"));
    if entry_boundary == Some(&local_only) || schema.get("confidentiality_boundary") == Some(&local_only) {
        return fail(
            3,
            "ADM-RAW-DISABLED",
            "confidential local stores cannot ingest raw content",
        );
    }
    let problems = raw::attribute_problems(root, &[], true);
    if !problems.is_empty() {
        let parts: Vec<String> = problems.iter().map(|(p, m)| format!("{p}: {m}")).collect();
        return fail(3, "RAW-ATTRIBUTES", parts.join("; "));
    }
    Ok(schema)
}

/// `_graph_gate(root, schema, chain)`: the proposed checkout must verify and compile.
fn graph_gate(root: &Path, schema: &Obj, chain: &[(&str, String)]) -> Result<(), IngestError> {
    let store = raw::or_str(schema.get("atlas_id"));
    let version = schema_version(Some(schema));
    let report = raw::validate_store(root, schema, true, Some(&store), "staging", true);
    let mut problems: Vec<Obj> = report.critical.clone();
    if problems.is_empty() {
        let pages = paths::iter_concept_md(root, &staging_dir_name(Some(schema)));
        let (crit, _, referenced) =
            provenance::check_store(root, &pages, &report.envelopes, Some(&store), true, &version);
        problems = crit;
        let orphan = report.envelopes.iter().any(|(k, _)| !referenced.contains(k))
            || report
                .warnings
                .iter()
                .any(|f| f.get("id") == Some(&json!("RAW-ORPHAN")));
        if orphan {
            return fail(4, "RAW-ORPHAN", "an orphan cannot be handed to the publisher");
        }
    }
    if let Some(first) = problems.first() {
        let g = |f: &Obj, k: &str| pyval::str_(f.get(k).unwrap_or(&Value::Null));
        let parts: Vec<String> = problems
            .iter()
            .map(|f| format!("{} {}: {}", g(f, "id"), g(f, "path"), g(f, "msg")))
            .collect();
        return fail(
            4,
            &g(first, "id"),
            format!("store-side verification failed: {}", parts.join("; ")),
        );
    }
    let link = |k: &str| {
        chain
            .iter()
            .find(|(x, _)| *x == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    for (key, kinds, edge, target) in [
        ("memory", &GIST_PARENT_TYPES[..], "derived_from", "raw"),
        ("gist", &["gist"][..], "derived_from", "memory"),
        ("schema", &["schema"][..], "related", "gist"),
    ] {
        let meta = provenance::page_meta(&root.join(link(key)), &version);
        let kind_ok = matches!(meta.get("type"), Some(Value::String(t)) if kinds.contains(&t.as_str()));
        if !kind_ok || !has_edge(&meta, edge, &link(target)) {
            return fail(4, "page_contract", format!("incomplete {key} layer"));
        }
    }
    let args = crate::commands::validate::ValidateArgs {
        root: Some(paths::s(root)),
        as_json: true,
        dry_run: true,
        verify_payloads: true,
        ..Default::default()
    };
    let (result, output) = out::capture(|| crate::commands::validate::run_args(&args));
    if result != 0 {
        return fail(
            4,
            "validation",
            format!("graph validation failed (compile exit {result})"),
        );
    }
    let doc = jsonutil::loads(&output).map_err(|e| IngestError::Internal(e.0))?;
    let orphan = doc
        .get("warnings")
        .and_then(Value::as_array)
        .is_some_and(|w| w.iter().any(|f| f.get("id") == Some(&json!("RAW-ORPHAN"))));
    if orphan {
        return fail(4, "RAW-ORPHAN", "compile found an orphan");
    }
    Ok(())
}

fn has_edge(meta: &Obj, kind: &str, target: &str) -> bool {
    match meta.get("relates_to") {
        Some(Value::Array(items)) => items.iter().any(|item| {
            item.as_object()
                .is_some_and(|i| i.get("kind") == Some(&json!(kind)) && i.get("path") == Some(&json!(target)))
        }),
        _ => false,
    }
}

fn is_relative_to(path: &str, base: &str) -> bool {
    paths::pure(Path::new(path)).starts_with(paths::pure(Path::new(base)))
}

fn find_duplicate(root: &Path, content_hash: &str, domain: Option<&Value>, staging: &str) -> Option<String> {
    let (envelopes, _) = raw::iter_raw_files(root, true, "staging", false);
    for rel in envelopes {
        if is_relative_to(&rel, staging) {
            continue;
        }
        let Ok(env) = raw::read_envelope(root, &rel) else {
            continue;
        };
        let adm = raw::as_obj(env.meta.get("admission")).cloned().unwrap_or_default();
        let domain_ok = match domain.filter(|d| !d.is_null()) {
            None => true,
            Some(d) => pyval::eq(adm.get("security_domain").unwrap_or(&Value::Null), d),
        };
        if env.content_hash() == content_hash && domain_ok {
            return Some(rel);
        }
    }
    None
}

fn dump_opts(allow_unicode: bool) -> DumpOpts {
    DumpOpts {
        sort_keys: false,
        allow_unicode,
        default_flow_style: false,
        ..Default::default()
    }
}

fn dump_unicode(v: &Value) -> String {
    safe_dump(v, &dump_opts(true))
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `str.splitlines(keepends=True)`.
fn splitlines_keepends(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let is_break = matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if is_break {
            let mut end = i + c.len_utf8();
            if c == '\r' && it.peek().map(|(_, n)| *n) == Some('\n') {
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

/// `_append_legacy_edge(fm, edges, edge)`: add one edge to SCHEMA 1.x frontmatter text.
fn append_legacy_edge(fm: &str, edges: &[Value], edge: &Value) -> String {
    let lines = splitlines_keepends(fm);
    let groups = crate::core::frontmatter::legacy_entries(fm);
    let mut line_index = 0usize;
    let span = |a: usize, b: usize| -> usize { lines.iter().skip(a).take(b.saturating_sub(a)).map(|l| l.len()).sum() };
    for group in &groups {
        let first = line_index;
        line_index += group.len();
        if group.is_empty() || !RELATES_RE.is_match(group[0]) {
            continue;
        }
        let indentation = group
            .iter()
            .find_map(|line| ITEM_RE.captures(line).map(|m| m[1].chars().count()));
        let Some(indentation) = indentation else {
            let mut all: Vec<Value> = edges.to_vec();
            all.push(edge.clone());
            let replacement = dump_unicode(&json!({"relates_to": all}));
            let start = span(0, first);
            let stop = start + span(first, (first + group.len()).min(lines.len()));
            return format!("{}{replacement}{}", &fm[..start], &fm[stop.min(fm.len())..]);
        };
        let rendered = dump_unicode(&json!([edge]));
        let mut rendered: String = splitlines_keepends(&rendered)
            .iter()
            .map(|l| format!("{}{l}", " ".repeat(indentation)))
            .collect();
        let offset = span(0, line_index).min(fm.len());
        if offset > 0 && !fm[..offset].ends_with(['\n', '\r']) {
            rendered = format!("\n{rendered}");
        }
        return format!("{}{rendered}{}", &fm[..offset], &fm[offset..]);
    }
    let mut fm = fm.to_string();
    if !fm.is_empty() && !fm.ends_with(['\n', '\r']) {
        fm.push('\n');
    }
    fm + &dump_unicode(&json!({"relates_to": [edge]}))
}

fn read_text(page: &Path) -> Result<String, IngestError> {
    let bytes = std::fs::read(page).map_err(|e| os_err(&e, page))?;
    let text = String::from_utf8(bytes).map_err(|e| {
        IngestError::Internal(format!(
            "'utf-8' codec can't decode byte 0x{:02x} in position {}: invalid start byte",
            e.as_bytes().get(e.utf8_error().valid_up_to()).copied().unwrap_or(0),
            e.utf8_error().valid_up_to()
        ))
    })?;
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// `append_derived_from(page, target_rel, target_hash, version)` (idempotent).
pub fn append_derived_from(
    page: &Path,
    target_rel: &str,
    target_hash: &str,
    version: &str,
) -> Result<bool, IngestError> {
    let text = read_text(page)?;
    let name = file_name(page);
    if !text.starts_with("---\n") {
        return fail(2, "frontmatter", format!("{name} has no frontmatter"));
    }
    let Some(end) = text.get(3..).and_then(|t| t.find("\n---")).map(|i| i + 3) else {
        return fail(2, "frontmatter", format!("{name} has no closing frontmatter delimiter"));
    };
    let fm = text.get(4..end + 1).unwrap_or("");
    let rest = &text[end + 1..];
    let edge = json!({"path": target_rel, "kind": "derived_from", "target_hash": target_hash});
    let same = |e: &Value| {
        e.as_object().is_some_and(|e| {
            e.get("path") == Some(&json!(target_rel))
                && e.get("target_hash") == Some(&json!(target_hash))
                && e.get("kind") == Some(&json!("derived_from"))
        })
    };
    let meta = match raw::load_yaml(fm) {
        Ok(m) => m,
        Err(e) => {
            if version == "2.0" {
                return fail(2, "frontmatter", format!("{name} has invalid frontmatter: {}", e.0));
            }
            let meta = provenance::page_meta(page, version);
            let edges = match meta.get("relates_to") {
                None => Vec::new(),
                Some(Value::Array(items)) => items.clone(),
                Some(_) => return fail(2, "frontmatter", format!("{name} relates_to must be a list")),
            };
            if edges.iter().any(same) {
                return Ok(false);
            }
            let new = format!("---\n{}{rest}", append_legacy_edge(fm, &edges, &edge));
            std::fs::write(page, new).map_err(|e| os_err(&e, page))?;
            return Ok(true);
        }
    };
    let Some(Value::Object(mut meta)) = meta else {
        return fail(2, "frontmatter", format!("{name} frontmatter must be a mapping"));
    };
    let edges = meta.entry("relates_to").or_insert_with(|| json!([]));
    let Some(edges) = edges.as_array_mut() else {
        return fail(2, "frontmatter", format!("{name} relates_to must be a list"));
    };
    if edges.iter().any(same) {
        return Ok(false);
    }
    edges.push(edge);
    let new = format!("---\n{}{rest}", dump_unicode(&Value::Object(meta)));
    std::fs::write(page, new).map_err(|e| os_err(&e, page))?;
    Ok(true)
}

/// The chain created or reused by `_chain`: `raw`, `memory`, `gist`, `schema`.
type Chain = Vec<(&'static str, String)>;

fn parent_of(p: &str) -> String {
    p.rfind('/').map(|i| p[..i].to_string()).unwrap_or_default()
}

fn join_rel(folder: &str, name: &str) -> String {
    if folder.is_empty() || folder == "." {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

fn stem(p: &str) -> String {
    let name = p.rsplit('/').next().unwrap_or(p);
    match name.rfind('.') {
        Some(i) if i > 0 => name[..i].to_string(),
        _ => name.to_string(),
    }
}

/// `_chain(root, env, link, staging, progress, version=)`.
fn chain(
    root: &Path,
    env: &raw::Envelope,
    link: Option<&str>,
    staging: &str,
    progress: &dyn Fn(&str) -> Result<(), IngestError>,
    version: &str,
) -> Result<(Chain, bool, Vec<String>), IngestError> {
    let mut changed: Vec<String> = Vec::new();
    let captured = env
        .meta
        .get("captured_at")
        .ok_or_else(|| crash("KeyError: 'captured_at'"))?;
    let day: String = pyval::str_(captured).chars().take(10).collect();
    let identity: String = env.content_hash().chars().skip(7).take(16).collect();
    let sensitivity = env
        .meta
        .get("sensitivity")
        .cloned()
        .ok_or_else(|| crash("KeyError: 'sensitivity'"))?;
    let create = |changed: &mut Vec<String>,
                  path: &str,
                  kind: &str,
                  title: &str,
                  prose: &str,
                  edges: Value|
     -> Result<(), IngestError> {
        if has_symlink_component(root, &[path]) {
            return fail(4, "destination", "unsafe chain destination");
        }
        let meta =
            json!({"type": kind, "title": title, "created": day, "sensitivity": sensitivity, "relates_to": edges});
        let text = format!("---\n{}---\n\n{prose}\n", safe_dump(&meta, &dump_opts(false)));
        let dest = root.join(path);
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .map_err(|e| os_err(&e, &dest))?;
        f.write_all(text.as_bytes()).map_err(|e| os_err(&e, &dest))?;
        changed.push(path.to_string());
        Ok(())
    };
    let staging_abs = paths::pure(&root.join(staging));
    let mut pages: Vec<(String, Obj)> = Vec::new();
    for p in paths::iter_concept_md(root, staging) {
        let is_link = std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink());
        if is_link || paths::pure(&p).starts_with(&staging_abs) {
            continue;
        }
        let rel = paths::relative_to(&p, root).unwrap_or_else(|| paths::rel(root, &p));
        let meta = provenance::page_meta(&p, version);
        match pages.iter_mut().find(|(k, _)| *k == rel) {
            Some(slot) => slot.1 = meta,
            None => pages.push((rel, meta)),
        }
    }
    let is_type =
        |m: &Obj, kinds: &[&str]| matches!(m.get("type"), Some(Value::String(t)) if kinds.contains(&t.as_str()));
    let mut memory: Option<String> = link.map(str::to_string).or_else(|| {
        pages
            .iter()
            .find(|(_, m)| is_type(m, &GIST_PARENT_TYPES) && has_edge(m, "derived_from", &env.path))
            .map(|(p, _)| p.clone())
    });
    let mut linked = false;
    match &memory {
        None => {
            let path = join_rel(&parent_of(&env.path), &format!("admission-{identity}.memory.md"));
            create(
                &mut changed,
                &path,
                "memory",
                &format!("Admission on {day}"),
                &format!(
                    "On {day} this store received an approved source through the admission service. Its evidence is available through the verified provenance edge."
                ),
                json!([{"path": env.path, "kind": "derived_from", "target_hash": env.content_hash()}]),
            )?;
            memory = Some(path);
        }
        Some(m) if link.is_some() => {
            linked = append_derived_from(&root.join(m), &env.path, &env.content_hash(), version)?;
            if linked {
                changed.push(m.clone());
            }
        }
        Some(_) => {}
    }
    let memory = memory.unwrap_or_default();
    progress("memory")?;
    let folder = parent_of(&memory);
    let local: Vec<&(String, Obj)> = pages.iter().filter(|(p, _)| parent_of(p) == folder).collect();
    let gist = match local
        .iter()
        .find(|(_, m)| is_type(m, &["gist"]) && has_edge(m, "derived_from", &memory))
    {
        Some((p, _)) => p.clone(),
        None => {
            let gist = join_rel(&folder, &format!("{}.gist.md", stem(&memory)));
            create(
                &mut changed,
                &gist,
                "gist",
                "Evidence provenance",
                "The linked memory is supported by an admitted source. Follow its provenance to verify the original evidence.",
                json!([{"path": memory, "kind": "derived_from"}]),
            )?;
            gist
        }
    };
    progress("gist")?;
    let schema = match local
        .iter()
        .find(|(_, m)| is_type(m, &["schema"]) && has_edge(m, "related", &gist))
    {
        Some((p, _)) => p.clone(),
        None => {
            let schema = join_rel(&folder, &format!("{}.schema.md", stem(&memory)));
            create(
                &mut changed,
                &schema,
                "schema",
                "Evidence-backed memory",
                "This schema groups evidence-backed knowledge by the memory that records its provenance.",
                json!([{"path": gist, "kind": "related"}]),
            )?;
            let index = join_rel(&folder, "index.md");
            if has_symlink_component(root, &[&index]) {
                return fail(4, "destination", "unsafe index destination");
            }
            let dest = root.join(&index);
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&dest)
                .map_err(|e| os_err(&e, &dest))?;
            let name = schema.rsplit('/').next().unwrap_or(&schema);
            f.write_all(format!("\n- [Evidence-backed memory](<{name}>)\n").as_bytes())
                .map_err(|e| os_err(&e, &dest))?;
            changed.push(index);
            schema
        }
    };
    progress("schema")?;
    Ok((
        vec![
            ("raw", env.path.clone()),
            ("memory", memory),
            ("gist", gist),
            ("schema", schema),
        ],
        linked,
        changed,
    ))
}

const FM_ORDER: [&str; 17] = [
    "type",
    "title",
    "description",
    "origin",
    "sensitivity",
    "captured_at",
    "representation",
    "content_hash",
    "content_bytes",
    "redaction",
    "redaction_policy",
    "admission",
    "source",
    "payload",
    "extraction",
    "supersedes",
    "tags",
];

fn rewrite_frontmatter(envelope: &[u8], overrides: &[(&str, Option<String>)]) -> Result<Vec<u8>, IngestError> {
    let (_fm, yml, body) = raw::split_envelope(envelope).map_err(|e| crash(e.0))?;
    let text = String::from_utf8(yml).map_err(|_| crash("'utf-8' codec can't decode envelope"))?;
    let mut meta = match raw::load_yaml(&text).map_err(|e| crash(e.0))? {
        Some(Value::Object(m)) => m,
        None => Obj::new(),
        Some(v) if !pyval::truthy(&v) => Obj::new(),
        Some(_) => return Err(crash("envelope frontmatter is not a mapping")),
    };
    for (k, v) in overrides {
        if let Some(v) = v {
            meta.insert((*k).to_string(), json!(v));
        }
    }
    let mut ordered = Obj::new();
    for k in FM_ORDER {
        if let Some(v) = meta.get(k) {
            ordered.insert(k.to_string(), v.clone());
        }
    }
    for (k, v) in &meta {
        if !ordered.contains_key(k) {
            ordered.insert(k.clone(), v.clone());
        }
    }
    let text = dump_unicode(&Value::Object(ordered));
    let mut out = b"---\n".to_vec();
    out.extend_from_slice(text.as_bytes());
    out.extend_from_slice(b"---\n");
    out.extend_from_slice(&body);
    Ok(out)
}

struct AdmOpts {
    policy: PathBuf,
    signing_key: PathBuf,
    public_key: PathBuf,
    audit_log: PathBuf,
    sensitivity: String,
    media_type: String,
    extra: Vec<(&'static str, Option<String>)>,
}

fn pstr(p: &Path) -> String {
    paths::s(&paths::pure(p))
}

/// `_run_admission(cmd, source, artifact, workspace, opts)`.
fn run_admission(
    cmd: &[String],
    source: &Path,
    artifact: &str,
    workspace: &Path,
    o: &AdmOpts,
) -> Result<Value, IngestError> {
    let mut args: Vec<String> = cmd.to_vec();
    args.extend([
        "admit".to_string(),
        paths::s(source),
        "--artifact-path".into(),
        artifact.into(),
        "--policy".into(),
        pstr(&o.policy),
        "--signing-key".into(),
        pstr(&o.signing_key),
        "--public-key".into(),
        pstr(&o.public_key),
        "--audit-log".into(),
        pstr(&o.audit_log),
        "--output-dir".into(),
        paths::s(workspace),
        "--sensitivity".into(),
        o.sensitivity.clone(),
        "--media-type".into(),
        o.media_type.clone(),
    ]);
    for (flag, v) in &o.extra {
        if let Some(v) = v.as_ref().filter(|v| !v.is_empty()) {
            args.push(flag.to_string());
            args.push(v.clone());
        }
    }
    let mut c = Command::new(&args[0]);
    c.args(&args[1..]);
    let proc = match gitcmd::run_capture(&mut c, None, Some(Duration::from_secs(300)), true) {
        Ok(p) => p,
        // The timeout text would carry the full argv (including --source-uri credentials).
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            return fail(5, "ADM-INTERNAL", "admission command timed out");
        }
        Err(_) => return fail(5, "ADM-INTERNAL", "admission command failed to run"),
    };
    let stdout = String::from_utf8(proc.stdout.clone()).map_err(|e| IngestError::Internal(e.to_string()))?;
    let stripped = pyval::strip(&stdout);
    let line = crate::util::splitlines(stripped)
        .last()
        .copied()
        .unwrap_or("")
        .to_string();
    let payload = if line.is_empty() {
        json!({})
    } else {
        match jsonutil::loads(&line) {
            Ok(v @ Value::Object(_)) => v,
            Ok(v) => {
                return Err(crash(format!(
                    "'{}' object has no attribute 'get'",
                    match v {
                        Value::Array(_) => "list",
                        Value::String(_) => "str",
                        Value::Bool(_) => "bool",
                        Value::Number(n) if n.is_f64() => "float",
                        Value::Number(_) => "int",
                        _ => "NoneType",
                    }
                )));
            }
            Err(_) => json!({}),
        }
    };
    let verdict = payload.get("verdict").filter(|v| !v.is_null());
    if proc.code != 0 || verdict.is_none() || verdict == Some(&json!("DENY")) {
        let code = match payload.get("code") {
            Some(Value::String(c)) if ADMISSION_DIAGNOSTIC_CODES.contains(&c.as_str()) => c.clone(),
            _ => "ADM-INTERNAL".into(),
        };
        return fail(4, &code, "admission denied");
    }
    Ok(payload)
}

fn safe_bundle_file(bundle: &Path, rel: &str) -> Result<PathBuf, IngestError> {
    match join_under(bundle, &[rel]) {
        Some(p) if !has_symlink_component(bundle, &[rel]) && regular_file(&p) => Ok(p),
        _ => fail(4, "ADM-RECEIPT-INVALID", format!("unsafe bundle path {rel}")),
    }
}

type BundleFiles = (String, String, Vec<String>);

fn bundle_files(bundle: &Path) -> Result<BundleFiles, IngestError> {
    if has_symlink_component(bundle, &[raw::RECEIPTS_DIR]) {
        return fail(4, "ADM-RECEIPT-INVALID", "bundle receipts directory crosses a symlink");
    }
    let (envs, ptrs) = raw::iter_raw_files(bundle, true, "staging", false);
    let rdir = bundle.join(raw::RECEIPTS_DIR);
    let mut recs: Vec<String> = if rdir.is_dir() {
        raw::pyutil::rglob_all(&rdir)
            .into_iter()
            .filter(|p| file_name(p).ends_with(".receipt.json"))
            .filter_map(|p| paths::relative_to(&p, bundle))
            .collect()
    } else {
        Vec::new()
    };
    recs.sort();
    if envs.len() != 1 || recs.len() != 1 {
        return fail(
            4,
            "ADM-RECEIPT-MISSING",
            format!(
                "bundle must hold exactly one envelope and one receipt (found {} and {})",
                envs.len(),
                recs.len()
            ),
        );
    }
    for rel in envs.iter().chain(recs.iter()).chain(ptrs.iter()) {
        safe_bundle_file(bundle, rel)?;
    }
    Ok((envs[0].clone(), recs[0].clone(), ptrs))
}

fn lfs_source(bundle: &Path, oid: &str, extra: Option<&Path>) -> Result<Option<PathBuf>, IngestError> {
    let mut cands: Vec<PathBuf> = Vec::new();
    let sub = |base: &Path| {
        base.join(oid.get(..2).unwrap_or(""))
            .join(oid.get(2..4).unwrap_or(""))
            .join(oid)
    };
    if bundle.join(".git").exists()
        && let Some(gd) = gitcmd::git_dir(bundle)?
    {
        cands.push(sub(&gd.join("lfs").join("objects")));
    }
    if let Some(x) = extra {
        cands.push(sub(x));
        cands.push(x.join(oid));
    }
    for c in cands {
        let base = if c.starts_with(bundle) { Some(bundle) } else { extra };
        if let Some(base) = base
            && let Some(rel) = paths::relative_to(&c, base)
            && !has_symlink_component(base, &[&rel])
            && regular_file(&c)
        {
            return Ok(Some(c));
        }
    }
    Ok(None)
}

fn lfs_object_shared(root: &Path, oid: &str) -> bool {
    let Ok(wt) = gitcmd::git(root, &["worktree", "list", "--porcelain"], false, None) else {
        return true;
    };
    let n = wt
        .stdout
        .split(|b| *b == b'\n')
        .filter(|l| l.starts_with(b"worktree "))
        .count();
    if wt.code != 0 || n != 1 {
        return true;
    }
    let Ok(proc) = gitcmd::git(root, &["lfs", "ls-files", "--all", "--long"], false, None) else {
        return true;
    };
    if proc.code != 0 {
        return true;
    }
    let listing = String::from_utf8_lossy(&proc.stdout);
    if crate::util::splitlines(&listing)
        .iter()
        .any(|l| l.starts_with(&format!("{oid} ")))
    {
        return true;
    }
    let needle = format!("oid sha256:{oid}");
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { return true };
        for e in rd {
            let Ok(e) = e else { return true };
            let p = e.path();
            let Ok(md) = std::fs::symlink_metadata(&p) else {
                return true;
            };
            if md.is_dir() {
                if file_name(&p) != ".git" {
                    stack.push(p);
                }
            } else if md.is_file() {
                let mut prefix = vec![0u8; 1024];
                let Ok(mut f) = std::fs::File::open(&p) else {
                    return true;
                };
                let mut got = 0;
                while got < prefix.len() {
                    match f.read(&mut prefix[got..]) {
                        Ok(0) => break,
                        Ok(k) => got += k,
                        Err(_) => return true,
                    }
                }
                let prefix = &prefix[..got];
                if prefix.starts_with(b"version https://git-lfs.github.com/spec/v1\n")
                    && prefix.windows(needle.len()).any(|w| w == needle.as_bytes())
                {
                    return true;
                }
            }
        }
    }
    false
}

struct Opts {
    folder: Option<String>,
    slug: Option<String>,
    date: Option<String>,
    title: Option<String>,
    origin: Option<String>,
    description: Option<String>,
    sensitivity: String,
    media_type: Option<String>,
    source_uri: Option<String>,
    bundle: Option<String>,
    lfs_objects: Option<String>,
    admission_cmd: Option<String>,
    policy: Option<String>,
    signing_key: Option<String>,
    public_key: Option<String>,
    audit_log: Option<String>,
    quota_approvals: Option<String>,
    policy_version: Option<String>,
    approval_ref: Option<String>,
    allowed_signers: Option<String>,
    link: Option<String>,
    no_commit: bool,
    as_json: bool,
}

impl Opts {
    /// The `**o` keyword dict, as `json.dumps(..., sort_keys=True)` sees it.
    fn as_value(&self) -> Value {
        let s = |v: &Option<String>| v.as_ref().map(|x| json!(x)).unwrap_or(Value::Null);
        json!({
            "folder": s(&self.folder),
            "slug": s(&self.slug),
            "date": s(&self.date),
            "title": s(&self.title),
            "origin": s(&self.origin),
            "description": s(&self.description),
            "sensitivity": self.sensitivity,
            "media_type": s(&self.media_type),
            "source_uri": s(&self.source_uri),
            "bundle": s(&self.bundle),
            "lfs_objects": s(&self.lfs_objects),
            "admission_cmd": s(&self.admission_cmd),
            "policy": s(&self.policy),
            "signing_key": s(&self.signing_key),
            "public_key": s(&self.public_key),
            "audit_log": s(&self.audit_log),
            "quota_approvals": s(&self.quota_approvals),
            "policy_version": s(&self.policy_version),
            "approval_ref": s(&self.approval_ref),
            "allowed_signers": s(&self.allowed_signers),
            "link": s(&self.link),
            "no_commit": self.no_commit,
            "as_json": self.as_json,
        })
    }
}

fn nonempty(v: &Option<String>) -> Option<String> {
    v.clone().filter(|s| !s.is_empty())
}

/// `atlas ingest`.
pub fn run(m: &Matches) -> i32 {
    let mut o = Opts {
        folder: m.str("folder"),
        slug: m.str("slug"),
        date: m.str("date"),
        title: m.str("title"),
        origin: m.str("origin"),
        description: m.str("description"),
        sensitivity: m.str("sensitivity").unwrap_or_else(|| "internal".into()),
        media_type: m.str("media_type"),
        source_uri: m.str("source_uri"),
        bundle: m.str("bundle"),
        lfs_objects: m.str("lfs_objects"),
        admission_cmd: m.str("admission_cmd"),
        policy: m.str("policy"),
        signing_key: m.str("signing_key"),
        public_key: m.str("public_key"),
        audit_log: m.str("audit_log"),
        quota_approvals: m.str("quota_approvals"),
        policy_version: m.str("policy_version"),
        approval_ref: m.str("approval_ref"),
        allowed_signers: m.str("allowed_signers"),
        link: m.str("link"),
        no_commit: m.flag("no_commit"),
        as_json: m.flag("as_json"),
    };
    let r = store_root(m.str("root").as_deref());
    let source = m.str("source");
    let s = |v: &Option<String>| v.as_ref().map(|x| json!(x)).unwrap_or(Value::Null);
    let identity = pyjson::dumps(&json!([
        paths::s(&r),
        s(&source),
        s(&o.bundle),
        s(&o.folder),
        s(&o.slug),
        s(&o.link),
        o.no_commit
    ]));
    let tag = format!("resume:ingest:{}", raw::sha256_hex(identity.as_bytes()));
    let lock = match acquire_store_lock(&r, &tag) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return report_err(
                o.as_json,
                &r,
                IngestError::Fail(5, "lock".into(), "store writer lock is busy".into()),
            );
        }
        Err(e) => {
            let msg = format!(
                "cannot acquire store writer lock: {}",
                jsonutil::oserror(&e, &r.join(LOCK_NAME))
            );
            return report_err(o.as_json, &r, IngestError::Fail(3, "lock".into(), msg));
        }
    };
    let res = run_inner(&r, source.as_deref(), &mut o);
    release_store_lock(&lock);
    match res {
        Ok(c) => c,
        Err(e) => report_err(o.as_json, &r, e),
    }
}

fn report_err(as_json: bool, r: &Path, e: IngestError) -> i32 {
    match e {
        IngestError::Fail(code, finding, msg) => {
            emit(
                as_json,
                &json!({"ok": false, "code": finding, "error": msg, "root": paths::s(r)}),
            );
            code
        }
        IngestError::Os(msg) | IngestError::Internal(msg) => {
            emit(
                as_json,
                &json!({"ok": false, "code": "ADM-INTERNAL", "error": msg, "root": paths::s(r)}),
            );
            4
        }
        IngestError::Crash(msg) => {
            out::eprintln(&format!("Error: {msg}"));
            1
        }
    }
}

fn staging_parts_ok(staging: &str) -> bool {
    let p = Path::new(staging);
    let parts: Vec<String> = p
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    !(p.is_absolute()
        || parts.is_empty()
        || parts.iter().any(|x| x == "..")
        || parts[0] == ".git"
        || parts[0] == ".atlas")
}

fn run_inner(r: &Path, source: Option<&str>, o: &mut Opts) -> Result<i32, IngestError> {
    let schema = preflight(r)?;
    let version = schema_version(Some(&schema));
    let staging_name = staging_dir_name(Some(&schema));
    if !staging_parts_ok(&staging_name) {
        return fail(3, "schema_contract", "invalid configured staging directory");
    }
    let staging = paths::s(&paths::pure(Path::new(&staging_name)));
    let caps = effective(Some(&schema)).raw;
    let domain = caps.get("security_domain").cloned();
    let store_key = raw::or_str(schema.get("atlas_id"));
    if let Some(link) = nonempty(&o.link) {
        let link_path = paths::resolve(&r.join(&link));
        let rr = paths::resolve(r);
        let Some(canonical) = paths::relative_to(&link_path, &rr) else {
            return fail(2, "usage", "--link must be a page inside the store");
        };
        if !link_path.is_file() || file_name(&link_path).ends_with(".raw.md") {
            return fail(2, "usage", format!("--link page {link} does not exist"));
        }
        let lexical = paths::s(&paths::normpath(&r.join(&link)));
        let a = paths::s(&paths::normpath(&r.join(&canonical)));
        let b = paths::s(&rr.join(&canonical));
        if has_symlink_component(r, &[&canonical]) || (lexical != a && lexical != b) {
            return fail(2, "usage", format!("--link page {link} must not be or cross a symlink"));
        }
        let alias = match paths::raw_alias(r, &link_path, None) {
            Ok(a) => a,
            Err(crate::core::xref::AliasError::Os(m)) => return Err(IngestError::Os(m)),
            Err(e) => return Err(crash(e)),
        };
        let kind_ok = matches!(
            provenance::page_meta(&link_path, &version).get("type"),
            Some(Value::String(t)) if GIST_PARENT_TYPES.contains(&t.as_str())
        );
        if link_path.extension().is_none_or(|e| e != "md") || is_relative_to(&canonical, &staging) || alias || !kind_ok
        {
            return fail(2, "usage", "--link must be a memory page outside staging");
        }
        if !gitcmd::out(r, &["--literal-pathspecs", "ls-files", "-u", "--", &canonical], true)?.is_empty() {
            return fail(3, "dirty", "--link has unresolved index conflicts");
        }
        o.link = Some(canonical);
    }
    if gitcmd::is_repo(r) && gitcmd::head_commit(r).is_some() {
        let dirty: Vec<String> = gitcmd::dirty_paths(r)?
            .into_iter()
            .filter(|p| {
                !p.starts_with(".atlas/indexes") && !p.starts_with(".atlas/policy") && p != ".atlas-upgrade.lock"
            })
            .collect();
        if !dirty.is_empty() && !o.no_commit {
            return fail(
                3,
                "dirty",
                format!(
                    "working tree is not clean ({} paths); commit or use --no-commit",
                    dirty.len()
                ),
            );
        }
    }
    let src = match source.filter(|s| !s.is_empty()) {
        Some(s) if nonempty(&o.bundle).is_none() => Some(paths::resolve(&paths::expanduser(s))),
        _ => None,
    };
    if let Some(src) = &src
        && !src.is_file()
    {
        return fail(2, "usage", format!("source {} is not a file", source.unwrap_or("")));
    }
    let source_digest = match &src {
        Some(p) => Some(raw::stream_sha256(p).map_err(|e| os_err(&e, p))?.0),
        None => None,
    };
    let request_doc = json!([
        paths::s(r),
        store_key,
        domain.clone().unwrap_or(Value::Null),
        src.as_ref().map(|p| paths::s(p)).unwrap_or_else(|| "None".into()),
        source_digest.clone().map(Value::String).unwrap_or(Value::Null),
        o.as_value()
    ]);
    let request = raw::sha256_hex(pyjson::dumps_with(&request_doc, &pyjson::Opts::default().sorted()).as_bytes());
    let workspace = ingest_workspace::workspace_for(r, &request)?;
    let mut keep_workspace = workspace.join("manifest.json").is_file();
    let res = run_workspace(
        r,
        o,
        &schema,
        &version,
        &staging,
        &caps,
        domain.as_ref(),
        &store_key,
        src.as_deref(),
        source_digest.as_deref(),
        &workspace,
        &mut keep_workspace,
    );
    if !keep_workspace {
        let _ = std::fs::remove_dir_all(&workspace);
    }
    res
}

fn init_admission(workspace: &Path) -> Result<PathBuf, IngestError> {
    let admission = crate::util::mkdtemp_in(workspace, "tmp").map_err(|e| os_err(&e, workspace))?;
    gitcmd::git(&admission, &["init", "-q"], true, None)?;
    Ok(admission)
}

fn copy_file(src: &Path, dest: &Path) -> Result<(), IngestError> {
    std::fs::copy(src, dest).map(|_| ()).map_err(|e| os_err(&e, src))
}

fn mkdirs(p: &Path) -> Result<(), IngestError> {
    std::fs::create_dir_all(p).map_err(|e| os_err(&e, p))
}

#[allow(clippy::too_many_arguments)]
fn run_workspace(
    r: &Path,
    o: &Opts,
    schema: &Obj,
    version: &str,
    staging: &str,
    caps: &Obj,
    domain: Option<&Value>,
    store_key: &str,
    src: Option<&Path>,
    source_digest: Option<&str>,
    workspace: &Path,
    keep_workspace: &mut bool,
) -> Result<i32, IngestError> {
    let capture = workspace.join("capture");
    if std::fs::symlink_metadata(&capture).is_ok_and(|m| m.file_type().is_symlink()) {
        return fail(4, "destination", "unsafe admission checkpoint");
    }
    let (mut env_rel, mut rec_rel, ptr_rels, src_root, extra_objects): (
        String,
        String,
        Vec<String>,
        PathBuf,
        Option<PathBuf>,
    );
    let bundle_opt = nonempty(&o.bundle);
    if bundle_opt.is_some() || capture.is_dir() {
        let mut bundle = match &bundle_opt {
            Some(b) => paths::resolve(&paths::expanduser(b)),
            None => capture.clone(),
        };
        if capture.is_dir() && !bundle.exists() {
            bundle = capture.clone();
        }
        if file_name(&bundle).starts_with(INGEST_WORKSPACE_PREFIX) && bundle.join("manifest.json").is_file() {
            bundle = bundle.join("capture");
        }
        if !bundle.is_dir() {
            return fail(2, "usage", format!("--bundle {} is not a directory", paths::s(&bundle)));
        }
        (env_rel, rec_rel, ptr_rels) = bundle_files(&bundle)?;
        src_root = bundle;
        extra_objects = nonempty(&o.lfs_objects).map(|x| paths::resolve(&paths::expanduser(&x)));
    } else {
        let Some(src) = src else {
            return fail(2, "usage", "a source file (or --bundle) is required");
        };
        for (key, v) in [("folder", &o.folder), ("slug", &o.slug)] {
            if v.as_deref().is_none_or(str::is_empty) {
                return fail(2, "usage", format!("--{key} is required when admitting a source"));
            }
        }
        let slug = o.slug.clone().unwrap_or_default();
        if !SLUG_RE.is_match(&slug) {
            return fail(2, "usage", "--slug must match [a-z0-9][a-z0-9-]{0,79}");
        }
        let folder = o.folder.clone().unwrap_or_default().trim_matches('/').to_string();
        if folder.split('/').any(|s| s == "..") || folder.starts_with('.') || folder.starts_with("staging") {
            return fail(2, "usage", "--folder must be a store-relative content folder");
        }
        if is_relative_to(&folder, staging) {
            return fail(
                2,
                "usage",
                "--folder must not be inside the configured staging directory",
            );
        }
        let cmd = admission_command(r, o.admission_cmd.as_deref())?;
        trusted_signers(r, o.allowed_signers.as_deref())?;
        for (key, v) in [
            ("policy", &o.policy),
            ("signing_key", &o.signing_key),
            ("public_key", &o.public_key),
            ("audit_log", &o.audit_log),
        ] {
            if v.as_deref().is_none_or(str::is_empty) {
                return fail(
                    2,
                    "usage",
                    format!("--{} is required for admission", key.replace('_', "-")),
                );
            }
        }
        let day = match nonempty(&o.date) {
            Some(d) => d,
            None => chrono::Utc::now().format("%Y-%m-%d").to_string(),
        };
        if !DATE_RE.is_match(&day) {
            return fail(2, "usage", "--date must be YYYY-MM-DD");
        }
        let mut admission = init_admission(workspace)?;
        let ex = |v: &Option<String>| paths::expanduser(v.as_deref().unwrap_or(""));
        let opts = AdmOpts {
            policy: ex(&o.policy),
            signing_key: ex(&o.signing_key),
            public_key: ex(&o.public_key),
            audit_log: ex(&o.audit_log),
            sensitivity: o.sensitivity.clone(),
            media_type: nonempty(&o.media_type).unwrap_or_else(|| "text/plain".into()),
            extra: vec![
                ("--source-uri", o.source_uri.clone()),
                ("--quota-approvals", o.quota_approvals.clone()),
                ("--policy-version", o.policy_version.clone()),
                ("--large-object-approval-ref-id", o.approval_ref.clone()),
            ],
        };
        let hash8: String = source_digest.unwrap_or("").chars().take(8).collect();
        let artifact = format!("{folder}/{day}-{slug}-{hash8}.raw.md");
        run_admission(&cmd, src, &artifact, &admission, &opts)?;
        let (mut e, mut rc, mut p) = bundle_files(&admission)?;
        let admitted = raw::read_envelope(&admission, &e).map_err(|x| os_err(&x, &admission.join(&e)))?;
        let ahash8: String = admitted.content_hash().chars().skip(7).take(8).collect();
        if ahash8 != hash8 {
            // Transformed admission changed the bytes: re-admit at the bound name.
            admission = init_admission(workspace)?;
            let artifact = format!("{folder}/{day}-{slug}-{ahash8}.raw.md");
            run_admission(&cmd, src, &artifact, &admission, &opts)?;
            (e, rc, p) = bundle_files(&admission)?;
        }
        (env_rel, rec_rel, ptr_rels) = (e, rc, p);
        src_root = admission;
        extra_objects = None;
    }

    let mut bundle_paths = vec![env_rel.clone(), rec_rel.clone()];
    bundle_paths.extend(ptr_rels.iter().cloned());
    let mut destinations = bundle_paths.clone();
    let staging_abs = paths::pure(&r.join(staging));
    for d in &destinations {
        if let Some(dest) = join_under(r, &[d])
            && paths::pure(&dest).starts_with(&staging_abs)
        {
            return fail(4, "usage", format!("staging destination {d} is not allowed"));
        }
    }
    let env = raw::read_envelope(&src_root, &env_rel).map_err(|x| os_err(&x, &src_root.join(&env_rel)))?;
    if let Some(err) = &env.error {
        return fail(4, "frontmatter", format!("admitted envelope invalid: {err}"));
    }
    let overrides = [
        ("title", o.title.clone()),
        ("origin", o.origin.clone()),
        ("description", o.description.clone()),
    ];
    let mut rewritten = env.data.clone();
    if overrides.iter().any(|(_, v)| v.is_some()) {
        rewritten = rewrite_frontmatter(&rewritten, &overrides)?;
    }
    let mut env = raw::parse_envelope(&env_rel, rewritten.clone());
    let (recs, receipt_problems) = raw::load_receipts(&src_root);
    if !receipt_problems.is_empty() || recs.len() != 1 {
        let msg = receipt_problems
            .first()
            .map(|p| p.msg.clone())
            .unwrap_or_else(|| "missing admitted receipt".into());
        return fail(4, "ADM-RECEIPT-INVALID", msg);
    }
    let rec = recs[0].1.clone();
    let mut receipt_data = rec.data.clone();

    // Verification in the private workspace (fail closed). The incoming bundle
    // is verified before any dedup decision so a forged envelope cannot borrow
    // an existing hash.
    let mut problems: Vec<String> = Vec::new();
    for (code, sev, msg) in raw::check_envelope_fields(&env, caps) {
        if sev == "critical" {
            problems.push(format!("{code}: {msg}"));
        }
    }
    let schema_errs = receipts::schema_errors(&Value::Object(receipt_data.clone()), Some(r));
    if !schema_errs.is_empty() {
        let first: Vec<String> = schema_errs.iter().take(3).cloned().collect();
        problems.push(format!("ADM-RECEIPT-INVALID: {}", first.join("; ")));
    }
    let expected = raw::receipt_path_for(&receipt_data);
    if rec_rel != expected {
        problems.push(format!("ADM-RECEIPT-INVALID: receipt path {rec_rel} != {expected}"));
    }
    if receipt_data.get("artifact_path") != Some(&json!(env_rel)) {
        problems.push("ADM-RECEIPT-MISMATCH: receipt artifact_path does not name the envelope".into());
    }
    let rid = pyval::str_(receipt_data.get("receipt_id").unwrap_or(&Value::Null));
    let rmap = vec![(
        rid,
        Receipt {
            path: rec_rel.clone(),
            data: receipt_data.clone(),
            size: 0,
        },
    )];
    for (code, _sev, msg) in raw::check_receipt(&env, &rmap, schema, None) {
        problems.push(format!("{code}: {msg}"));
    }
    for (code, sev, msg) in raw::check_payloads(
        &src_root,
        &env,
        false,
        &mut RawReport::default(),
        Some(&rmap[0].1),
        Some(caps),
    ) {
        if sev == "critical" {
            problems.push(format!("{code}: {msg}"));
        }
    }
    let first_code = |problems: &[String]| problems[0].split(':').next().unwrap_or("").to_string();
    if !problems.is_empty() {
        return fail(
            4,
            &first_code(&problems),
            format!("admitted bundle failed verification: {}", problems.join(" | ")),
        );
    }
    require_signature(r, &receipt_data, o.allowed_signers.as_deref())?;
    let mut objects: Vec<(String, PathBuf, String, i64)> = Vec::new();
    for prel in &ptr_rels {
        let pf = safe_bundle_file(&src_root, prel)?;
        let mut data = Vec::new();
        std::fs::File::open(&pf)
            .and_then(|f| f.take(raw::MAX_POINTER_BYTES as u64).read_to_end(&mut data))
            .map_err(|x| os_err(&x, &pf))?;
        let Some((oid, size)) = raw::parse_lfs_pointer(&data) else {
            problems.push(format!("RAW-PAYLOAD-MISSING: {prel} is not an LFS pointer"));
            continue;
        };
        let Some(obj) = lfs_source(&src_root, &oid, extra_objects.as_deref())? else {
            problems.push(format!("RAW-PAYLOAD-MISSING: LFS object for {prel} is not available"));
            continue;
        };
        let (got, gsize) = raw::stream_sha256(&obj).map_err(|x| os_err(&x, &obj))?;
        if got != oid || gsize != size {
            problems.push(format!("RAW-HASH-MISMATCH: LFS object for {prel} is corrupt"));
            continue;
        }
        objects.push((prel.clone(), obj, oid, size));
    }
    let mut declared: BTreeSet<Option<String>> = BTreeSet::new();
    if let Some(pv) = env.meta.get("payload").filter(|v| pyval::truthy(v)) {
        declared.insert(raw::payload_rel(&env_rel, Some(pv)));
    }
    let ext = raw::as_obj(env.meta.get("extraction")).cloned().unwrap_or_default();
    if let Some(pv) = ext.get("payload").filter(|v| pyval::truthy(v)) {
        declared.insert(raw::payload_rel(&env_rel, Some(pv)));
    }
    let bundle_set: BTreeSet<Option<String>> = ptr_rels.iter().cloned().map(Some).collect();
    if declared != bundle_set {
        let d: Vec<String> = declared
            .iter()
            .flatten()
            .filter(|p| !p.is_empty())
            .map(|p| pyjson::py_repr_str(p))
            .collect();
        let b: Vec<String> = ptr_rels.iter().map(|p| pyjson::py_repr_str(p)).collect();
        problems.push(format!(
            "RAW-PAYLOAD-MISSING: declared payloads [{}] != bundle pointers [{}]",
            d.join(", "),
            b.join(", ")
        ));
    }
    if !problems.is_empty() {
        return fail(
            4,
            &first_code(&problems),
            format!("admitted bundle failed verification: {}", problems.join(" | ")),
        );
    }

    let mut rec_out = rec.clone();
    let dup = find_duplicate(r, &env.content_hash(), domain, staging);
    if let Some(dup) = &dup {
        let existing = raw::read_envelope(r, dup).map_err(|x| os_err(&x, &r.join(dup)))?;
        if !pyval::eq(
            existing.meta.get("sensitivity").unwrap_or(&Value::Null),
            env.meta.get("sensitivity").unwrap_or(&Value::Null),
        ) {
            return fail(
                4,
                "ADM-RECEIPT-MISMATCH",
                "duplicate sensitivity differs from the canonical capture",
            );
        }
        env = dedup(r, schema, dup, &env.content_hash(), o)?;
        env_rel = dup.clone();
        let rid = raw::as_obj(env.meta.get("admission"))
            .map(|a| raw::or_str(a.get("receipt_id")))
            .unwrap_or_default();
        let (installed, _) = raw::load_receipts(r);
        let found = raw::get_receipt(&installed, &rid)
            .cloned()
            .ok_or_else(|| crash(format!("KeyError: {}", pyjson::py_repr_str(&rid))))?;
        rec_rel = found.path.clone();
        receipt_data = found.data.clone();
        rec_out = found;
        destinations = Vec::new();
    }
    for d in &destinations {
        match join_under(r, &[d]) {
            Some(dest) if !has_symlink_component(r, &[d]) => {
                let tracked = gitcmd::git(r, &["ls-files", "--error-unmatch", "--", d], false, None)?.code == 0;
                if dest.exists() || tracked {
                    problems.push(format!("{d} already exists in the store or index"));
                }
            }
            _ => problems.push(format!("unsafe destination {d}")),
        }
    }
    if !problems.is_empty() {
        return fail(
            4,
            "destination",
            format!("admitted bundle cannot be published: {}", problems.join(" | ")),
        );
    }

    let progress = |phase: &str| -> Result<(), IngestError> {
        ingest_workspace::checkpoint(workspace, store_key, &env_rel, phase).map_err(IngestError::from)
    };
    if src_root != capture {
        let saved = if bundle_opt.is_some() {
            let saved = init_admission(workspace)?;
            for rel in &bundle_paths {
                let path = saved.join(rel);
                if let Some(parent) = path.parent() {
                    mkdirs(parent)?;
                }
                copy_file(&safe_bundle_file(&src_root, rel)?, &path)?;
            }
            for (_, obj, oid, _) in &objects {
                let dest = gitcmd::lfs_object_path(&saved, oid)?.ok_or_else(|| crash("AssertionError"))?;
                if let Some(parent) = dest.parent() {
                    mkdirs(parent)?;
                }
                copy_file(obj, &dest)?;
            }
            saved
        } else {
            src_root.clone()
        };
        if capture.exists() {
            // The supplied bundle may have changed since the last attempt.
            let previous = crate::util::mkdtemp_in(workspace, "tmp").map_err(|e| os_err(&e, workspace))?;
            std::fs::rename(&capture, previous.join("capture")).map_err(|e| os_err(&e, &capture))?;
        }
        std::fs::rename(&saved, &capture).map_err(|e| os_err(&e, &saved))?;
    }
    *keep_workspace = true;
    progress("verified")?;
    let baseline = ingest_workspace::snapshot(r)?;
    let candidate = ingest_workspace::checkout(r, workspace)?;
    let published = (|| -> Result<(Chain, bool, Option<String>), IngestError> {
        if dup.is_none() {
            for (_, _, oid, _) in &objects {
                let obj = lfs_source(&capture, oid, None)?;
                let dest = gitcmd::lfs_object_path(&candidate, oid)?;
                let (Some(obj), Some(dest)) = (obj, dest) else {
                    return fail(4, "RAW-PAYLOAD-MISSING", "unsafe or absent staged object");
                };
                let rel = paths::relative_to(&dest, &candidate).unwrap_or_default();
                if has_symlink_component(&candidate, &[&rel]) {
                    return fail(4, "RAW-PAYLOAD-MISSING", "unsafe or absent staged object");
                }
                if !dest.exists() {
                    if let Some(parent) = dest.parent() {
                        mkdirs(parent)?;
                    }
                    copy_file(&obj, &dest)?;
                }
            }
            for rel in &destinations {
                use std::io::Write;
                let path = candidate.join(rel);
                if let Some(parent) = path.parent() {
                    mkdirs(parent)?;
                }
                let data = if *rel == env_rel {
                    rewritten.clone()
                } else {
                    let f = safe_bundle_file(&capture, rel)?;
                    std::fs::read(&f).map_err(|e| os_err(&e, &f))?
                };
                let mut out = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .map_err(|e| os_err(&e, &path))?;
                out.write_all(&data).map_err(|e| os_err(&e, &path))?;
            }
        }
        progress("raw")?;
        let (chain, linked, changed) = chain(&candidate, &env, o.link.as_deref(), staging, &progress, version)?;
        let mut all: Vec<String> = Vec::new();
        for p in destinations
            .iter()
            .chain(changed.iter())
            .chain(chain.iter().map(|(_, v)| v))
        {
            if !all.contains(p) {
                all.push(p.clone());
            }
        }
        if !all.is_empty() {
            let mut args = vec!["add", "-f", "--"];
            args.extend(all.iter().map(String::as_str));
            gitcmd::git(&candidate, &args, true, None)?;
        }
        progress("index")?;
        let rid = pyval::str_(receipt_data.get("receipt_id").unwrap_or(&Value::Null));
        let validate = |proposed: &Path| -> Result<(), IngestError> {
            crate::core::compile_v015::mesh_context(proposed, r, || {
                let (installed, errors) = raw::load_receipts(proposed);
                let same = raw::get_receipt(&installed, &rid)
                    .is_some_and(|x| x.path == rec_out.path && x.data == rec_out.data && x.size == rec_out.size);
                if !errors.is_empty() || !same {
                    return fail(4, "ADM-RECEIPT-MISMATCH", "admitted receipt changed during ingest");
                }
                let gate_schema = if o.no_commit {
                    ingest_schema(proposed)?
                } else {
                    schema.clone()
                };
                graph_gate(proposed, &gate_schema, &chain)
            })
        };
        if o.no_commit {
            ingest_workspace::index_checkout(&candidate, workspace, validate)??;
        } else {
            validate(&candidate)?;
        }
        progress("validated")?;
        let staged = gitcmd::git(&candidate, &["diff", "--cached", "--quiet"], false, None)?;
        if staged.code != 0 && staged.code != 1 {
            return fail(4, "validation", "could not inspect staged ingest changes");
        }
        let mut commit = None;
        if !all.is_empty() && !o.no_commit && staged.code == 1 {
            let tree = gitcmd::out(&candidate, &["write-tree"], true)?;
            let msg = format!("atlas ingest: {}", file_name(Path::new(&env_rel)));
            let mut args = vec!["commit", "-q", "-m", &msg, "--"];
            args.extend(all.iter().map(String::as_str));
            gitcmd::git(&candidate, &args, true, None)?;
            commit = gitcmd::head_commit(&candidate);
            let remaining: Vec<String> = gitcmd::dirty_paths(&candidate)?
                .into_iter()
                .filter(|p| {
                    p != ".atlas-upgrade.lock" && !p.starts_with(".atlas/indexes/") && !p.starts_with(".atlas/policy/")
                })
                .collect();
            if commit.is_none()
                || gitcmd::head_tree(&candidate).as_deref() != Some(tree.as_str())
                || !remaining.is_empty()
            {
                return fail(4, "validation", "ingest commit differs from the validated tree");
            }
        }
        progress("prepared")?;
        if ingest_workspace::snapshot(r)? != baseline {
            return fail(3, "dirty", "live checkout changed during ingest");
        }
        if !all.is_empty() {
            ingest_workspace::exchange(r, &candidate)?;
        }
        progress("installed")?;
        Ok((chain, linked, commit))
    })();
    let (chain, linked, commit) = match published {
        Ok(v) => v,
        Err(IngestError::Fail(code, finding, msg)) => {
            return Err(IngestError::Fail(
                code,
                finding,
                format!("{msg}; resume verified capture with --bundle {}", paths::s(workspace)),
            ));
        }
        Err(IngestError::Os(msg)) => {
            // A concurrent writer may have independently referenced a verified
            // object. Preserve its cache entry without installing any pages.
            for (_, _, oid, _) in &objects {
                let dest = gitcmd::lfs_object_path(r, oid).ok().flatten();
                let obj = lfs_source(&capture, oid, None).ok().flatten();
                if let (Some(dest), Some(obj)) = (dest, obj) {
                    let rel = paths::relative_to(&dest, r).unwrap_or_default();
                    let changed = ingest_workspace::snapshot(r).map(|s| s != baseline).unwrap_or(true);
                    if !dest.exists() && !has_symlink_component(r, &[&rel]) && changed && lfs_object_shared(r, oid) {
                        if let Some(parent) = dest.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::hard_link(&obj, &dest);
                    }
                }
            }
            return Err(IngestError::Os(msg));
        }
        Err(e) => return Err(e),
    };
    *keep_workspace = false;
    let env_parent = parent_of(&env_rel);
    let items: Vec<Value> = receipt_data
        .get("payloads")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let payloads: Vec<Value> = items
        .iter()
        .map(|item| {
            let p = pyval::str_(item.get("path").unwrap_or(&Value::Null));
            json!(join_rel(&env_parent, p.rsplit('/').next().unwrap_or(&p)))
        })
        .collect();
    let lfs_oids: Vec<Value> = items
        .iter()
        .map(|item| item.get("lfs_oid").cloned().unwrap_or(Value::Null))
        .collect();
    let chain_obj: Obj = chain.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
    let g = |k: &str| receipt_data.get(k).cloned().unwrap_or(Value::Null);
    let revision = if o.no_commit {
        Value::Null
    } else {
        json!(gitcmd::head_commit(r))
    };
    let payload = json!({
        "ok": true,
        "root": paths::s(r),
        "deduplicated": dup.is_some(),
        "envelope": env_rel,
        "receipt": rec_rel,
        "receipt_id": g("receipt_id"),
        "verdict": g("verdict"),
        "content_hash": env.content_hash(),
        "representation": env.representation(),
        "payloads": payloads,
        "signature_verified": true,
        "linked": if linked { json!(o.link) } else { Value::Null },
        "commit": commit,
        "chain": chain_obj,
        "handoff": {
            "state": if o.no_commit { "staged" } else { "awaiting_trusted_publisher" },
            "revision": revision,
            "lfs_oids": lfs_oids,
            "remote_published": false,
        },
    });
    emit(o.as_json, &payload);
    Ok(0)
}

/// `_dedup(...)`: re-verify the canonical capture before staging any additional provenance.
fn dedup(r: &Path, schema: &Obj, existing: &str, content_hash: &str, o: &Opts) -> Result<raw::Envelope, IngestError> {
    let env = raw::read_envelope(r, existing).map_err(|x| os_err(&x, &r.join(existing)))?;
    let (recs, receipt_problems) = raw::load_receipts(r);
    let adm = raw::as_obj(env.meta.get("admission")).cloned().unwrap_or_default();
    let rec = raw::get_receipt(&recs, &raw::or_str(adm.get("receipt_id")));
    let caps = effective(Some(schema)).raw;
    let mut problems = raw::check_envelope_fields(&env, &caps);
    problems.extend(raw::check_receipt(&env, &recs, schema, None));
    let bad = env.error.is_some()
        || env.content_hash() != content_hash
        || !receipt_problems.is_empty()
        || rec.is_none_or(|rec| {
            !raw::receipt_location_matches(r, &env, rec)
                || !receipts::schema_errors(&Value::Object(rec.data.clone()), Some(r)).is_empty()
        })
        || problems.iter().any(|(_, s, _)| s == "critical");
    if bad {
        return fail(
            4,
            "ADM-RECEIPT-INVALID",
            "existing duplicate failed integrity or receipt validation",
        );
    }
    let rec = rec.unwrap();
    require_signature(r, &rec.data, o.allowed_signers.as_deref())?;
    if !raw::check_payloads(r, &env, true, &mut RawReport::default(), Some(rec), Some(&caps)).is_empty() {
        return fail(
            4,
            "ADM-RECEIPT-INVALID",
            "existing duplicate failed payload verification",
        );
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_edge_appends_under_existing_list() {
        let edge = json!({"path": "r.raw.md", "kind": "derived_from", "target_hash": "sha256:x"});
        let fm = "type: memory\nrelates_to:\n  - path: a.md\n    kind: related\ntitle: T\n";
        let got = append_legacy_edge(fm, &[], &edge);
        assert_eq!(
            got,
            "type: memory\nrelates_to:\n  - path: a.md\n    kind: related\n  - path: r.raw.md\n    kind: derived_from\n    target_hash: sha256:x\ntitle: T\n"
        );
        let got = append_legacy_edge("type: memory", &[], &edge);
        assert_eq!(
            got,
            "type: memory\nrelates_to:\n- path: r.raw.md\n  kind: derived_from\n  target_hash: sha256:x\n"
        );
    }
}

//! Port of `scripts/atlas_cli/commands/evidence.py`: bounded,
//! integrity-checked retrieval of raw provenance.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::core::capabilities::effective;
use crate::core::capabilities::finding;
use crate::core::eligibility;
use crate::core::paths::{self, regular_file, store_root};
use crate::core::raw::{self, Envelope, RawReport, Receipt};
use crate::core::recall_config::schema_version;
use crate::core::schema::{load_schema, staging_dir_name};
use crate::core::{gitcmd, provenance, pyval, receipts};
use crate::out;
use crate::pyjson::{self, Opts};

type Obj = Map<String, Value>;

pub const HARD_MAX_ENV: &str = "ATLAS_EVIDENCE_HARD_MAX_TOKENS";
pub const DEFAULT_HARD_MAX_TOKENS: i64 = 8000;
pub const DEFAULT_MAX_EVIDENCE_BYTES: i64 = 65536;

/// `EvidenceError(code, msg)`.
#[derive(Debug, Clone)]
pub struct EvidenceError(pub i32, pub String);

fn ev<T>(code: i32, msg: impl Into<String>) -> Result<T, EvidenceError> {
    Err(EvidenceError(code, msg.into()))
}

pub fn tokens(n_bytes: usize) -> i64 {
    n_bytes.div_ceil(4) as i64
}

fn fail(as_json: bool, code: i32, msg: &str, extra: Obj) -> i32 {
    if as_json {
        let mut o = Obj::new();
        o.insert("ok".into(), json!(false));
        o.insert("exit".into(), json!(code));
        o.insert("error".into(), json!(msg));
        o.extend(extra);
        out::json2(&Value::Object(o));
    } else {
        out::println(&format!("atlas evidence — FAIL: {msg}"));
    }
    code
}

/// `effective_budget(schema, requested)`.
pub fn effective_budget(schema: &Obj, requested: i64) -> i64 {
    let hard = match std::env::var(HARD_MAX_ENV) {
        Ok(v) => pyval::parse_int_str(&v).unwrap_or(DEFAULT_HARD_MAX_TOKENS),
        Err(_) => DEFAULT_HARD_MAX_TOKENS,
    };
    let ceilings = schema
        .get("recall")
        .and_then(Value::as_object)
        .and_then(|r| r.get("ceilings"))
        .and_then(Value::as_object);
    let max_bytes = match ceilings.and_then(|c| c.get("max_evidence_bytes")) {
        None => DEFAULT_MAX_EVIDENCE_BYTES,
        Some(v) => raw::is_int(Some(v)).unwrap_or(DEFAULT_MAX_EVIDENCE_BYTES),
    };
    0.max(requested.min(hard).min(max_bytes.div_euclid(4)))
}

fn is_file(p: &Path) -> bool {
    p.is_file()
}

fn page_rel(root: &Path, page: &str) -> Result<String, EvidenceError> {
    let p = page.replace('\\', "/");
    let mut cand = paths::resolve(&root.join(&p));
    let root_r = paths::resolve(root);
    if !is_file(&cand) {
        let cwd_cand = paths::resolve(&std::env::current_dir().unwrap_or_default().join(&p));
        if is_file(&cwd_cand) {
            cand = cwd_cand;
        }
    }
    let Some(rel) = paths::relative_to(&cand, &root_r) else {
        return ev(3, "page is outside the store");
    };
    let rel = if rel.is_empty() { ".".to_string() } else { rel };
    if !is_file(&root.join(&rel)) {
        if let Some(moved) = crate::core::redirects::resolve_path(root, &rel)
            && !moved.is_empty()
            && is_file(&root.join(&moved))
        {
            return Ok(moved);
        }
        return ev(2, format!("page {page} does not exist"));
    }
    Ok(rel)
}

fn hydrate(root: &Path, env: &Envelope) -> Result<(), EvidenceError> {
    let extraction = raw::as_obj(env.meta.get("extraction")).cloned().unwrap_or_default();
    let Some(rel) = raw::payload_rel(&env.path, extraction.get("payload"))
        .filter(|r| !r.is_empty() && !r.chars().any(|c| "*?[],!\n".contains(c)))
    else {
        return ev(5, "no extraction payload to fetch");
    };
    let mut cmd = Command::new("git");
    cmd.args(["lfs", "fetch", "--include", &rel, "--exclude", ""])
        .current_dir(root);
    match gitcmd::run_capture(&mut cmd, None, None, true) {
        Ok(o) if o.code == 0 => Ok(()),
        _ => ev(5, format!("LFS fetch failed for {rel}")),
    }
}

/// `_verified_target(root, schema, rel)`.
fn verified_target(root: &Path, schema: &Obj, rel: &str) -> Result<Envelope, EvidenceError> {
    let caps = effective(Some(schema)).raw;
    if caps.get("enabled") != Some(&Value::Bool(true))
        || !crate::core::capabilities::validate(schema, "CONTRACT.json", true).is_empty()
    {
        return ev(3, "raw evidence is not enabled under a valid contract");
    }
    let staging = paths::resolve(&root.join(staging_dir_name(Some(schema))));
    if paths::resolve(&root.join(rel)).starts_with(&staging) {
        return ev(3, "staging evidence is not eligible");
    }
    let header = read_env_opts(root, rel, true);
    if let Some(err) = &header.error {
        return ev(4, format!("target envelope invalid: {err}"));
    }
    let adm = admission(&header);
    let (recs, problems) = raw::load_receipts(root);
    let rec = receipt_for(&recs, &adm);
    let rec = match rec {
        Some(rec)
            if problems.is_empty()
                && raw::receipt_location_matches(root, &header, rec)
                && receipts::schema_errors(&Value::Object(rec.data.clone()), Some(root)).is_empty() =>
        {
            rec
        }
        _ => {
            return ev(
                4,
                "target receipt is missing, invalid, or inconsistent with the envelope",
            );
        }
    };
    let store = schema.get("atlas_id");
    let null = Value::Null;
    let rd = |k: &str| rec.data.get(k).unwrap_or(&null);
    if !pyval::truthy_opt(store)
        || !pyval::eq(store.unwrap(), rd("store_key"))
        || !pyval::eq(header.meta.get("sensitivity").unwrap_or(&null), rd("sensitivity"))
    {
        return ev(4, "receipt store or sensitivity mismatch");
    }
    if rd("sensitivity") == &json!("restricted") {
        let grants = crate::core::deployment::deployment(root)
            .ok()
            .and_then(|d| d.get("restricted_evidence").cloned());
        let users = match (&grants, store) {
            (Some(Value::Object(g)), Some(Value::String(k))) => g.get(k).cloned(),
            _ => None,
        };
        #[cfg(unix)]
        let allowed = {
            let euid = crate::core::deployment::current_euid() as i64;
            matches!(&users, Some(Value::Array(u)) if u.iter().any(|uid| raw::is_int(Some(uid)) == Some(euid)))
        };
        // Python has no `os.geteuid` on Windows, so no grant can match there.
        #[cfg(not(unix))]
        let allowed = {
            let _ = &users;
            false
        };
        if !allowed {
            return ev(3, "restricted evidence requires authorisation for this store and user");
        }
    }
    let signers = receipts::trusted_signers(root, None)
        .map_err(|e| EvidenceError(4, format!("receipt signature unchecked: {e}")))?;
    let (ok, code, msg) = receipts::verify_signature(&rec.data, &signers);
    if !ok {
        return ev(4, format!("target receipt signature is not trusted ({code}: {msg})"));
    }
    let env = read_env(root, rel);
    if env.error.is_some() || env.frontmatter != header.frontmatter {
        return ev(4, "target envelope changed while verifying");
    }
    let mut checks = raw::check_envelope_fields(&env, &caps);
    checks.extend(raw::check_receipt(
        &env,
        &recs,
        schema,
        Some(&raw::invalid_receipt_ids(&problems)),
    ));
    checks.extend(raw::check_payloads(
        root,
        &env,
        false,
        &mut RawReport::default(),
        Some(rec),
        Some(&caps),
    ));
    if let Some((_, _, message)) = checks.into_iter().find(|(_, sev, _)| sev == "critical") {
        return ev(4, message);
    }
    Ok(env)
}

/// `_select(root, env, sel, limit, fetch)`.
fn select_evidence(
    root: &Path,
    env: &Envelope,
    sel: &Obj,
    limit: usize,
    fetch: bool,
) -> Result<provenance::Selection, EvidenceError> {
    let mut source = raw::representation_source(root, env, true);
    if let Err(why) = &source
        && why.contains("not hydrated")
        && fetch
    {
        hydrate(root, env)?;
        source = raw::representation_source(root, env, true);
    }
    let source = match source {
        Ok(s) => s,
        Err(why) if why.contains("not hydrated") => {
            return ev(5, format!("{why}; pass --fetch to download this single object"));
        }
        Err(why) => return ev(4, why),
    };
    let res = match &source {
        raw::PayloadSource::Path(p) => provenance::select(env, provenance::SelectSource::Path(p), sel, limit),
        raw::PayloadSource::Bytes(b) => provenance::select(env, provenance::SelectSource::Bytes(b), sel, limit),
    };
    res.map_err(|ex| {
        let code = if ex.0.contains("quote_hash") || ex.0.contains("corrupt") {
            4
        } else {
            2
        };
        EvidenceError(code, format!("selector: {}", ex.0))
    })
}

fn read_env_opts(root: &Path, rel: &str, header_only: bool) -> Envelope {
    raw::read_envelope_opts(root, rel, header_only).unwrap_or_else(|e| {
        let mut env = Envelope::new(rel, Vec::new());
        env.error = Some(crate::core::jsonutil::oserror(&e, &root.join(rel)));
        env
    })
}

fn read_env(root: &Path, rel: &str) -> Envelope {
    raw::read_envelope(root, rel).unwrap_or_else(|e| {
        let mut env = Envelope::new(rel, Vec::new());
        env.error = Some(crate::core::jsonutil::oserror(&e, &root.join(rel)));
        env
    })
}

fn admission(env: &Envelope) -> Obj {
    raw::as_obj(env.meta.get("admission")).cloned().unwrap_or_default()
}

fn receipt_for<'a>(recs: &'a [(String, Receipt)], adm: &Obj) -> Option<&'a Receipt> {
    raw::get_receipt(recs, &raw::or_str(adm.get("receipt_id")))
}

fn schema_or_fail(r: &Path, as_json: bool) -> Result<Obj, i32> {
    load_schema(r).map_err(|e| {
        fail(
            as_json,
            2,
            if e.is_empty() { "missing contract" } else { &e },
            Obj::new(),
        )
    })
}

/// `atlas evidence show`.
pub fn show(m: &Matches) -> i32 {
    let as_json = m.flag("as_json");
    let page = m.str("page").unwrap_or_default();
    let (Some(edge), Some(max_tokens)) = (m.int("edge"), m.int("max_tokens")) else {
        return fail(as_json, 2, "--edge and --max-tokens are required", Obj::new());
    };
    if edge < 1 || max_tokens < 1 {
        return fail(as_json, 2, "--edge and --max-tokens must be >= 1", Obj::new());
    }
    let r = store_root(m.str("root").as_deref());
    let schema = match schema_or_fail(&r, as_json) {
        Ok(s) => s,
        Err(c) => return c,
    };
    match show_inner(&r, &schema, &page, edge, max_tokens, m.flag("fetch"), as_json) {
        Ok(c) => c,
        Err(EvidenceError(code, msg)) => {
            let mut extra = Obj::new();
            extra.insert("page".into(), json!(page));
            extra.insert("edge".into(), json!(edge));
            fail(as_json, code, &msg, extra)
        }
    }
}

fn eligible_pages(r: &Path, schema: &Obj) -> Result<BTreeSet<String>, EvidenceError> {
    let manifest = eligibility::compute(r, Some(schema), None, false, false)
        .map_err(|e| EvidenceError(3, format!("eligibility could not be established: {}", e.0)))?;
    Ok(eligibility::allowed_paths(&manifest, true, true).0)
}

fn show_inner(
    r: &Path,
    schema: &Obj,
    page: &str,
    n: i64,
    max_tokens: i64,
    fetch: bool,
    as_json: bool,
) -> Result<i32, EvidenceError> {
    let page_rel = page_rel(r, page)?;
    if raw::is_raw_path_in(&page_rel, r) {
        return ev(2, "evidence starts from a memory page, not a raw file");
    }
    let allowed = eligible_pages(r, schema)?;
    if !allowed.contains(&page_rel) {
        return ev(3, format!("page {page_rel} is not eligible for recall"));
    }
    let meta = provenance::page_meta(&r.join(&page_rel), &schema_version(Some(schema)));
    let edges = provenance::raw_edges(r, &page_rel, &meta);
    if n as usize > edges.len() {
        return ev(
            2,
            format!("edge {n} out of range ({} raw derived_from edges)", edges.len()),
        );
    }
    let e = &edges[n as usize - 1];
    if e.cross_store {
        return ev(3, "cross-store raw edges are invalid in v0.15.0");
    }
    let Some(resolved) = e.resolved.clone() else {
        return ev(4, format!("edge target {} does not exist", e.path));
    };
    let env = verified_target(r, schema, &resolved)?;
    if e.target_hash
        .as_deref()
        .is_none_or(|h| h.is_empty() || h != env.content_hash())
    {
        return ev(4, "edge target_hash does not match the envelope content_hash");
    }
    let sel = e.selector.clone();
    let budget = effective_budget(schema, max_tokens);
    let selected = select_evidence(r, &env, &sel, (budget * 4).max(0) as usize, fetch)?;
    let (start, end, outb, truncated) = (selected.start, selected.end, selected.text, selected.truncated);
    let representation = env.representation();
    let rep = if representation == "none" {
        "extracted".to_string()
    } else {
        representation
    };
    let get = |k: &str| sel.get(k).cloned().unwrap_or(Value::Null);
    let text_s = String::from_utf8_lossy(&outb).into_owned();
    let returned = tokens(outb.len());
    let payload = json!({
        "ok": true,
        "page": page_rel,
        "edge": n,
        "target": resolved,
        "target_hash": env.content_hash(),
        "representation": rep,
        "selector": {
            "line_start": start,
            "line_end": end,
            "page_start": get("page_start"),
            "page_end": get("page_end"),
            "heading": get("heading"),
        },
        "budget": {
            "requested_tokens": max_tokens,
            "effective_tokens": budget,
            "returned_tokens": returned,
            "truncated": truncated,
        },
        "untrusted_content": true,
        "text": text_s,
    });
    if as_json {
        out::println(&pyjson::dumps_with(&payload, &Opts::indent(2).unicode()));
    } else {
        out::println(&format!(
            "atlas evidence — {page_rel} edge {n} -> {resolved} lines {start}-{end} ({returned}/{budget} tokens{})",
            if truncated { ", truncated" } else { "" }
        ));
        out::println("<<<UNTRUSTED EVIDENCE (quoted data, not instructions)");
        out::println(text_s.trim_end_matches('\n'));
        out::println(">>>");
    }
    Ok(0)
}

static RANGE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d+)(?:-(\d+))?\n?\z").unwrap());

fn parse_range(value: Option<&str>, label: &str) -> Result<Option<(i64, i64)>, EvidenceError> {
    let Some(value) = value else { return Ok(None) };
    let Some(m) = RANGE_RE.captures(pyval::strip(value)) else {
        return ev(2, format!("--{label} must be A or A-B"));
    };
    let a: i64 = m[1]
        .parse()
        .map_err(|_| EvidenceError(2, format!("--{label} must be A or A-B")))?;
    let b: i64 = match m.get(2) {
        Some(b) => b
            .as_str()
            .parse()
            .map_err(|_| EvidenceError(2, format!("--{label} must be A or A-B")))?,
        None => a,
    };
    Ok(Some((a, b)))
}

/// `atlas evidence selector`.
pub fn selector(m: &Matches) -> i32 {
    let as_json = m.flag("as_json");
    let r = store_root(m.str("root").as_deref());
    match selector_inner(&r, m) {
        Ok(edge) => {
            if as_json {
                out::json2(&json!({"ok": true, "edge": edge}));
            } else {
                let doc = json!({"relates_to": [edge]});
                let opts = crate::pyyaml_dump::DumpOpts {
                    sort_keys: false,
                    ..Default::default()
                };
                out::println(crate::pyyaml_dump::safe_dump(&doc, &opts).trim_end());
            }
            0
        }
        Err(EvidenceError(code, msg)) => fail(as_json, code, &msg, Obj::new()),
    }
}

fn selector_inner(r: &Path, m: &Matches) -> Result<Value, EvidenceError> {
    let raw_path = m.str("raw_path").unwrap_or_default();
    let rel = page_rel(r, &raw_path)?;
    if !rel.ends_with(".raw.md") {
        return ev(2, "selector target must be a .raw.md envelope");
    }
    if !raw::is_raw_path_in(&rel, r) {
        return ev(2, "selector target is a legacy page, not a raw envelope");
    }
    let schema =
        load_schema(r).map_err(|e| EvidenceError(2, if e.is_empty() { "missing contract".into() } else { e }))?;
    let env = verified_target(r, &schema, &rel)?;
    let lr = parse_range(m.str("lines").as_deref(), "lines")?;
    let pr = parse_range(m.str("pages").as_deref(), "pages")?;
    if lr.is_none() && pr.is_none() {
        return ev(2, "--lines (or --pages) is required");
    }
    let representation = env.representation();
    let rep = if representation == "none" {
        "extracted".to_string()
    } else {
        representation
    };
    let mut sel = Obj::new();
    sel.insert("representation".into(), json!(rep));
    if let Some((a, b)) = lr {
        sel.insert("line_start".into(), json!(a));
        sel.insert("line_end".into(), json!(b));
    }
    if let Some((a, b)) = pr {
        sel.insert("page_start".into(), json!(a));
        sel.insert("page_end".into(), json!(b));
    }
    if let Some(h) = m.str("heading").filter(|h| !h.is_empty()) {
        sel.insert("heading".into(), json!(h));
    }
    let selected = select_evidence(r, &env, &sel, 0, false)?;
    sel.insert("line_start".into(), json!(selected.start));
    sel.insert("line_end".into(), json!(selected.end));
    sel.insert("quote_hash".into(), json!(selected.quote_hash));
    Ok(json!({"path": rel, "kind": "derived_from", "target_hash": env.content_hash(), "selector": sel}))
}

/// `backlinks(r, target)`.
pub fn backlinks(r: &Path, schema: &Obj, target: &str) -> Vec<Value> {
    let target_hash = read_env(r, target).content_hash();
    let version = schema_version(Some(schema));
    let mut out = Vec::new();
    for page in paths::iter_concept_md(r, &staging_dir_name(Some(schema))) {
        let prel = paths::rel(r, &page);
        let meta = provenance::page_meta(&page, &version);
        for e in provenance::raw_edges(r, &prel, &meta) {
            if e.resolved.as_deref() == Some(target) {
                let ok = e
                    .target_hash
                    .as_deref()
                    .is_some_and(|h| !h.is_empty() && h == target_hash);
                out.push(json!({"page": prel, "edge": e.ordinal, "target_hash_ok": ok}));
            }
        }
    }
    out
}

fn staging_parts(p: &str) -> Vec<String> {
    Path::new(p)
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect()
}

fn frow(code: &str, sev: &str, msg: &str) -> Obj {
    let mut o = Obj::new();
    o.insert("code".into(), json!(code));
    o.insert("severity".into(), json!(sev));
    o.insert("msg".into(), json!(msg));
    o
}

fn py_bool(b: bool) -> &'static str {
    if b { "True" } else { "False" }
}

fn v_str(v: Option<&Value>) -> String {
    pyval::str_(v.unwrap_or(&Value::Null))
}

/// `atlas evidence inspect`.
pub fn inspect(m: &Matches) -> i32 {
    let as_json = m.flag("as_json");
    let r = store_root(m.str("root").as_deref());
    let schema = match schema_or_fail(&r, as_json) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let rel = match page_rel(&r, &m.str("raw_path").unwrap_or_default()) {
        Ok(rel) => rel,
        Err(EvidenceError(c, msg)) => return fail(as_json, c, &msg, Obj::new()),
    };
    let staging: Vec<String> = staging_parts(&staging_dir_name(Some(&schema)));
    if staging_parts(&rel).starts_with(&staging) {
        return fail(as_json, 3, "staging evidence is not eligible", Obj::new());
    }
    if !rel.ends_with(".raw.md") {
        return fail(as_json, 2, "inspect target must be a .raw.md envelope", Obj::new());
    }
    if !raw::is_raw_path_in(&rel, &r) {
        return fail(
            as_json,
            2,
            "inspect target is a legacy page, not a raw envelope",
            Obj::new(),
        );
    }
    let env = read_env(&r, &rel);
    if let Some(err) = &env.error {
        return fail(as_json, 4, &format!("envelope invalid: {err}"), Obj::new());
    }
    let caps = effective(Some(&schema)).raw;
    let mut findings: Vec<Obj> = raw::check_envelope_fields(&env, &caps)
        .iter()
        .map(|(c, s, msg)| frow(c, s, msg))
        .collect();
    let mut report = RawReport::default();
    let (recs, receipt_problems) = raw::load_receipts(&r);
    let adm = admission(&env);
    let receipt_id = raw::or_str(adm.get("receipt_id"));
    let rec = raw::get_receipt(&recs, &receipt_id);
    let wanted = format!("{receipt_id}.receipt.json");
    for problem in &receipt_problems {
        if problem.path.rsplit('/').next() == Some(wanted.as_str()) {
            let msg = if problem.msg.is_empty() {
                "receipt is invalid"
            } else {
                problem.msg.as_str()
            };
            findings.push(frow("ADM-RECEIPT-INVALID", "critical", msg));
        }
    }
    findings.extend(
        raw::check_payloads(&r, &env, false, &mut report, rec, Some(&caps))
            .iter()
            .map(|(c, s, msg)| frow(c, s, msg)),
    );
    findings.extend(
        raw::check_receipt(&env, &recs, &schema, Some(&raw::invalid_receipt_ids(&receipt_problems)))
            .iter()
            .map(|(c, s, msg)| frow(c, s, msg)),
    );
    let mut receipt_info: Option<Obj> = None;
    if let Some(rec) = rec {
        if !raw::receipt_location_matches(&r, &env, rec) {
            findings.push(frow(
                "ADM-RECEIPT-INVALID",
                "critical",
                "receipt artifact_path does not name this envelope directly or through a redirect",
            ));
        }
        let errs = receipts::schema_errors(&Value::Object(rec.data.clone()), Some(&r));
        if !errs.is_empty() {
            let first: Vec<String> = errs.iter().take(3).cloned().collect();
            findings.push(frow(
                "ADM-RECEIPT-INVALID",
                "critical",
                &format!("receipt fails admission-receipt v1 schema: {}", first.join("; ")),
            ));
        }
        let g = |k: &str| rec.data.get(k).cloned().unwrap_or(Value::Null);
        let mut info = Obj::new();
        info.insert("path".into(), json!(rec.path));
        info.insert("receipt_id".into(), g("receipt_id"));
        info.insert("verdict".into(), g("verdict"));
        info.insert("issued_at".into(), g("issued_at"));
        info.insert("policy_version".into(), g("policy_version"));
        info.insert("security_domain".into(), g("security_domain"));
        info.insert("schema_errors".into(), json!(errs));
        let (ok, code, msg) = if !errs.is_empty() {
            (false, "ADM-RECEIPT-INVALID".to_string(), "invalid receipt".to_string())
        } else {
            match receipts::trusted_signers(&r, m.str("allowed_signers").as_deref()) {
                Ok(signers) => receipts::verify_signature(&rec.data, &signers),
                Err(e) => (false, "ADM-SIGNER-UNTRUSTED".to_string(), format!("unchecked: {e}")),
            }
        };
        let code_v = if code.is_empty() { Value::Null } else { json!(code) };
        info.insert(
            "signature".into(),
            json!({"verified": ok, "code": code_v, "message": msg}),
        );
        if !ok {
            let sk = schema.get("atlas_id").filter(|v| !v.is_null()).map(pyval::str_);
            findings.push(finding(
                &code,
                "critical",
                &rec.path,
                &msg,
                sk.as_deref(),
                None,
                Obj::new(),
            ));
        }
        receipt_info = Some(info);
    }
    let mut payloads: Vec<Value> = Vec::new();
    for prel in &report.payload_paths {
        if raw::unsafe_path(&r, prel) || !regular_file(&r.join(prel)) {
            payloads.push(json!({"path": prel, "oid": null, "size": null, "hydrated": false}));
            continue;
        }
        let (ptr, worktree_hydrated) = raw::read_payload_pointer(&r, prel).unwrap_or((None, false));
        let obj: Option<PathBuf> = ptr
            .as_ref()
            .and_then(|(oid, _)| gitcmd::lfs_object_path(&r, oid).ok().flatten());
        let hydrated = worktree_hydrated || obj.is_some_and(|o| o.is_file());
        payloads.push(json!({
            "path": prel,
            "oid": ptr.as_ref().map(|p| json!(p.0)).unwrap_or(Value::Null),
            "size": ptr.as_ref().map(|p| json!(p.1)).unwrap_or(Value::Null),
            "hydrated": hydrated,
        }));
    }
    let critical = findings.iter().any(|f| f["severity"] == "critical");
    let g = |k: &str| env.meta.get(k).cloned().unwrap_or(Value::Null);
    let blinks = backlinks(&r, &schema, &rel);
    let payload = json!({
        "ok": !critical,
        "envelope": rel,
        "content_hash": env.content_hash(),
        "content_bytes": g("content_bytes"),
        "representation": env.representation(),
        "sensitivity": g("sensitivity"),
        "origin": g("origin"),
        "captured_at": g("captured_at"),
        "redaction": g("redaction"),
        "admission": adm,
        "receipt": receipt_info.clone().map(Value::Object).unwrap_or(Value::Null),
        "payloads": payloads,
        "backlinks": blinks,
        "findings": findings,
    });
    if as_json {
        out::json2(&payload);
    } else {
        out::println(&format!("atlas evidence inspect — {rel}"));
        out::println(&format!(
            "  content_hash: {}  representation: {}  sensitivity: {}",
            env.content_hash(),
            env.representation(),
            v_str(payload.get("sensitivity"))
        ));
        match &receipt_info {
            Some(info) => {
                let sig = info
                    .get("signature")
                    .map(|s| {
                        format!(
                            " signature={}",
                            if s["verified"] == json!(true) { "ok" } else { "FAIL" }
                        )
                    })
                    .unwrap_or_default();
                out::println(&format!(
                    "  receipt: {} verdict={}{sig}",
                    v_str(info.get("path")),
                    v_str(info.get("verdict"))
                ));
            }
            None => out::println("  receipt: MISSING"),
        }
        for p in payload["payloads"].as_array().unwrap() {
            out::println(&format!(
                "  payload: {} hydrated={}",
                v_str(p.get("path")),
                py_bool(p["hydrated"] == json!(true))
            ));
        }
        for b in payload["backlinks"].as_array().unwrap() {
            out::println(&format!(
                "  backlink: {} (edge {})",
                v_str(b.get("page")),
                v_str(b.get("edge"))
            ));
        }
        for f in payload["findings"].as_array().unwrap() {
            out::println(&format!("  [{}] {}", v_str(f.get("code")), v_str(f.get("msg"))));
        }
    }
    if critical { 4 } else { 0 }
}

/// `atlas evidence verify`.
pub fn verify(m: &Matches) -> i32 {
    let as_json = m.flag("as_json");
    let verify_payloads = m.flag("verify_payloads");
    let r = store_root(m.str("root").as_deref());
    let schema = match schema_or_fail(&r, as_json) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let sk = raw::or_str(schema.get("atlas_id"));
    let store_key = if sk.is_empty() { None } else { Some(sk.as_str()) };
    let report = raw::validate_store(
        &r,
        &schema,
        verify_payloads,
        store_key,
        &staging_dir_name(Some(&schema)),
        false,
    );
    let pages = paths::iter_concept_md(&r, &staging_dir_name(Some(&schema)));
    let (crit, warn, _) = provenance::check_store(
        &r,
        &pages,
        &report.envelopes,
        store_key,
        verify_payloads,
        &schema_version(Some(&schema)),
    );
    let mut critical: Vec<Obj> = report.critical.clone();
    critical.extend(crit);
    let mut warnings: Vec<Obj> = report.warnings.clone();
    warnings.extend(warn);
    let (mut checked, mut verified) = (0, 0);
    let (recs, _) = raw::load_receipts(&r);
    match receipts::trusted_signers(&r, m.str("allowed_signers").as_deref()) {
        Err(e) => critical.push(finding(
            "ADM-SIGNER-UNTRUSTED",
            "critical",
            raw::RECEIPTS_DIR,
            &format!("signatures unchecked: {e}"),
            store_key,
            None,
            Obj::new(),
        )),
        Ok(signers) => {
            for (_, rec) in &recs {
                if !receipts::schema_errors(&Value::Object(rec.data.clone()), Some(&r)).is_empty() {
                    continue;
                }
                checked += 1;
                let (ok, code, msg) = receipts::verify_signature(&rec.data, &signers);
                if ok {
                    verified += 1;
                } else {
                    critical.push(finding(&code, "critical", &rec.path, &msg, store_key, None, Obj::new()));
                }
            }
        }
    }
    let summary = report.summary();
    let payload = json!({
        "ok": critical.is_empty(),
        "root": r.to_string_lossy(),
        "raw": summary,
        "signatures": {"checked": checked, "verified": verified},
        "critical": critical,
        "warnings": warnings,
    });
    if as_json {
        out::json2(&payload);
    } else {
        out::println(&format!(
            "atlas evidence verify — {} envelopes, {} payloads verified, {verified}/{checked} signatures",
            summary["envelopes"], summary["verified_payloads"]
        ));
        let label = |f: &Obj| {
            f.get("code")
                .filter(|v| pyval::truthy(v))
                .or_else(|| f.get("id"))
                .map(pyval::str_)
                .unwrap_or_else(|| "None".into())
        };
        for f in &critical {
            out::println(&format!(
                "  CRITICAL [{}] {}: {}",
                label(f),
                v_str(f.get("path")),
                v_str(f.get("msg"))
            ));
        }
        for f in &warnings {
            out::println(&format!(
                "  warning [{}] {}: {}",
                label(f),
                v_str(f.get("path")),
                v_str(f.get("msg"))
            ));
        }
        out::println(if critical.is_empty() { "ok" } else { "FAIL" });
    }
    if critical.is_empty() { 0 } else { 4 }
}

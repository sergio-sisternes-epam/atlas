//! Port of `scripts/atlas_cli/commands/ingest.py`: admit one source as an
//! SGM(R) raw capture and publish it locally (one local commit, fail-closed).

use std::collections::BTreeSet;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::core::capabilities::effective;
use crate::core::paths::{self, has_symlink_component, join_under, regular_file, store_root};
use crate::core::raw::{self, RawReport, Receipt};
use crate::core::schema::{load_schema, staging_dir_name};
use crate::core::schema_upgrade::{LOCK_NAME, acquire_store_lock, release_store_lock};
use crate::core::{gitcmd, jsonutil, pyval, receipts};
use crate::out;
use crate::pyjson;
use crate::pyyaml::{self, YVal};
use crate::pyyaml_dump::{DumpOpts, safe_dump};

type Obj = Map<String, Value>;

pub const ADMISSION_ENV: &str = "ATLAS_RAW_ADMISSION_CMD";
pub const SIGNERS_ENV: &str = "ATLAS_ADMISSION_ALLOWED_SIGNERS";
static SLUG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,79}\n?\z").unwrap());
static DATE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}\n?\z").unwrap());

/// `IngestError(code, finding, msg)`; `Crash` stands for an uncaught Python exception.
#[derive(Debug, Clone)]
pub enum IngestError {
    Fail(i32, String, String),
    Crash(String),
}

fn fail<T>(code: i32, finding: &str, msg: impl Into<String>) -> Result<T, IngestError> {
    Err(IngestError::Fail(code, finding.to_string(), msg.into()))
}

impl From<gitcmd::GitError> for IngestError {
    fn from(e: gitcmd::GitError) -> Self {
        IngestError::Crash(e.0)
    }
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
                "atlas ingest — published {} (receipt {})",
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
    } else {
        out::println(&format!("atlas ingest — FAIL [{}]: {}", s("code"), s("error")));
    }
}

/// `shlex.split(s)` (POSIX mode, no comments).
pub fn shlex_split(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut have = false;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            ' ' | '\t' | '\n' | '\r' => {
                if have {
                    out.push(std::mem::take(&mut cur));
                    have = false;
                }
            }
            '\'' => {
                have = true;
                loop {
                    match it.next() {
                        Some('\'') => break,
                        Some(x) => cur.push(x),
                        None => return Err("No closing quotation".into()),
                    }
                }
            }
            '"' => {
                have = true;
                loop {
                    match it.next() {
                        Some('"') => break,
                        Some('\\') => match it.next() {
                            Some(x) if x == '"' || x == '\\' => cur.push(x),
                            Some(x) => {
                                cur.push('\\');
                                cur.push(x);
                            }
                            None => return Err("No closing quotation".into()),
                        },
                        Some(x) => cur.push(x),
                        None => return Err("No closing quotation".into()),
                    }
                }
            }
            '\\' => {
                have = true;
                match it.next() {
                    Some(x) => cur.push(x),
                    None => return Err("No escaped character".into()),
                }
            }
            x => {
                have = true;
                cur.push(x);
            }
        }
    }
    if have {
        out.push(cur);
    }
    Ok(out)
}

/// `admission_command(flag)`.
pub fn admission_command(flag: Option<&str>) -> Result<Option<Vec<String>>, String> {
    let raw_cmd = match flag.filter(|f| !f.is_empty()) {
        Some(f) => f.to_string(),
        None => pyval::strip(&std::env::var(ADMISSION_ENV).unwrap_or_default()).to_string(),
    };
    if !raw_cmd.is_empty() {
        return shlex_split(&raw_cmd).map(Some);
    }
    Ok(crate::util::which("atlas-raw-admission").map(|p| vec![paths::s(&p)]))
}

fn preflight(root: &Path) -> Result<Obj, IngestError> {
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
    let caps = effective(Some(&schema)).raw;
    if !pyval::truthy_opt(caps.get("enabled")) {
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
    let problems = raw::attribute_problems(root, &[], true);
    if !problems.is_empty() {
        let parts: Vec<String> = problems.iter().map(|(p, m)| format!("{p}: {m}")).collect();
        return fail(3, "RAW-ATTRIBUTES", parts.join("; "));
    }
    Ok(schema)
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
        let domain_ok = match domain {
            None => true,
            Some(d) => pyval::eq(adm.get("security_domain").unwrap_or(&Value::Null), d),
        };
        if env.content_hash() == content_hash && domain_ok {
            return Some(rel);
        }
    }
    None
}

const TS_MARK: char = '\u{E000}';

/// YAML value -> JSON for `safe_dump`, keeping timestamps dumpable as plain scalars.
fn yval_dumpable(v: &YVal) -> Value {
    match v {
        YVal::Timestamp(s) => Value::String(format!("{TS_MARK}{s}")),
        YVal::Seq(items) => Value::Array(items.iter().map(yval_dumpable).collect()),
        YVal::Map(items) => {
            let mut m = Obj::new();
            for (k, val) in items {
                let key = match pyyaml::to_json(k) {
                    Value::String(s) => s,
                    other => pyval::str_(&other),
                };
                m.insert(key, yval_dumpable(val));
            }
            Value::Object(m)
        }
        other => pyyaml::to_json(other),
    }
}

fn dump_unicode(v: &Value) -> String {
    let opts = DumpOpts {
        sort_keys: false,
        allow_unicode: true,
        default_flow_style: false,
        ..Default::default()
    };
    safe_dump(v, &opts).replace(TS_MARK, "")
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `append_derived_from(page, target_rel, target_hash)` (idempotent).
pub fn append_derived_from(page: &Path, target_rel: &str, target_hash: &str) -> Result<bool, IngestError> {
    let bytes = std::fs::read(page).map_err(|e| crash(jsonutil::oserror(&e, page)))?;
    let text = String::from_utf8(bytes).map_err(|_| crash(format!("'utf-8' codec can't decode {}", page.display())))?;
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let name = file_name(page);
    if !text.starts_with("---\n") {
        return fail(2, "frontmatter", format!("{name} has no frontmatter"));
    }
    let Some(end) = text.get(3..).and_then(|t| t.find("\n---")).map(|i| i + 3) else {
        return fail(2, "frontmatter", format!("{name} has no closing frontmatter delimiter"));
    };
    let fm = text.get(4..end + 1).unwrap_or("");
    let rest = &text[end + 1..];
    let meta = match pyyaml::safe_load(fm) {
        Ok(m) => m,
        Err(e) => return fail(2, "frontmatter", format!("{name} has invalid frontmatter: {e}")),
    };
    let Some(Value::Object(mut meta)) = meta.as_ref().map(yval_dumpable) else {
        return fail(2, "frontmatter", format!("{name} frontmatter must be a mapping"));
    };
    let edges = meta.entry("relates_to").or_insert_with(|| json!([]));
    let Some(edges) = edges.as_array_mut() else {
        return fail(2, "frontmatter", format!("{name} relates_to must be a list"));
    };
    let exists = edges.iter().any(|e| {
        e.as_object().is_some_and(|e| {
            e.get("path") == Some(&json!(target_rel))
                && e.get("target_hash") == Some(&json!(target_hash))
                && e.get("kind") == Some(&json!("derived_from"))
        })
    });
    if exists {
        return Ok(false);
    }
    edges.push(json!({"path": target_rel, "kind": "derived_from", "target_hash": target_hash}));
    let new = format!("---\n{}{rest}", dump_unicode(&Value::Object(meta)));
    std::fs::write(page, new).map_err(|e| crash(jsonutil::oserror(&e, page)))?;
    Ok(true)
}

type LinkSnapshot = (Vec<u8>, String);

fn snapshot_link(root: &Path, link: &str) -> Result<LinkSnapshot, IngestError> {
    let content = std::fs::read(root.join(link)).map_err(|e| crash(jsonutil::oserror(&e, &root.join(link))))?;
    let index = gitcmd::out(
        root,
        &["ls-files", "--format=%(objectmode) %(objectname) %(stage)", "--", link],
        true,
    )?;
    if !index.is_empty() {
        let lines = crate::util::splitlines(&index).len();
        let stage = index.split_whitespace().nth(2).unwrap_or("");
        if lines != 1 || stage != "0" {
            return fail(3, "dirty", "--link has unresolved index conflicts");
        }
    }
    Ok((content, index))
}

fn restore_link(root: &Path, link: &str, snap: &LinkSnapshot) -> Result<(), IngestError> {
    let (content, index) = snap;
    std::fs::write(root.join(link), content).map_err(|e| crash(jsonutil::oserror(&e, &root.join(link))))?;
    if !index.is_empty() {
        let parts: Vec<&str> = index.split_whitespace().collect();
        gitcmd::git(
            root,
            &["update-index", "--add", "--cacheinfo", parts[0], parts[1], link],
            true,
            None,
        )?;
    } else {
        gitcmd::git(root, &["update-index", "--force-remove", "--", link], true, None)?;
    }
    Ok(())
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
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            return fail(
                5,
                "ADM-INTERNAL",
                format!(
                    "admission command failed to run: {}",
                    gitcmd::timeout_message(&args, 300)
                ),
            );
        }
        Err(e) => {
            return fail(
                5,
                "ADM-INTERNAL",
                format!("admission command failed to run: {}", gitcmd::spawn_error(&e, &args[0])),
            );
        }
    };
    let stdout = gitcmd::text(&proc.stdout);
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
            Ok(_) => return Err(crash("'list' object has no attribute 'get'")),
            Err(_) => json!({}),
        }
    };
    let verdict = payload.get("verdict").filter(|v| !v.is_null());
    if proc.code != 0 || verdict.is_none() || verdict == Some(&json!("DENY")) {
        let code = payload
            .get("code")
            .filter(|v| pyval::truthy(v))
            .map(pyval::str_)
            .unwrap_or_else(|| "ADM-INTERNAL".into());
        let stderr = gitcmd::text(&proc.stderr);
        let msg = match payload.get("message").filter(|v| pyval::truthy(v)) {
            Some(m) => pyval::str_(m),
            None if !stderr.is_empty() => pyval::strip(&stderr).chars().take(300).collect(),
            None => format!("admission exited {}", proc.code),
        };
        return fail(4, &code, format!("admission denied: {msg}"));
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

fn nonempty(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.is_empty())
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
    let lock = match acquire_store_lock(&r, "ingest") {
        Ok(l) => Some(l),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return report_err(
                &o,
                &r,
                IngestError::Fail(5, "lock".into(), "store writer lock is busy".into()),
            );
        }
        Err(e) => {
            let msg = format!(
                "cannot acquire store writer lock: {}",
                jsonutil::oserror(&e, &r.join(LOCK_NAME))
            );
            return report_err(&o, &r, IngestError::Fail(3, "lock".into(), msg));
        }
    };
    let res = run_inner(&r, source.as_deref(), &mut o);
    if let Some(l) = &lock {
        release_store_lock(l);
    }
    match res {
        Ok(c) => c,
        Err(e) => report_err(&o, &r, e),
    }
}

fn report_err(o: &Opts, r: &Path, e: IngestError) -> i32 {
    match e {
        IngestError::Fail(code, finding, msg) => {
            emit(
                o.as_json,
                &json!({"ok": false, "code": finding, "error": msg, "root": paths::s(r)}),
            );
            code
        }
        IngestError::Crash(msg) => {
            out::eprintln(&format!("Error: {msg}"));
            1
        }
    }
}

fn run_inner(r: &Path, source: Option<&str>, o: &mut Opts) -> Result<i32, IngestError> {
    let schema = preflight(r)?;
    let staging = paths::s(&paths::pure(Path::new(&staging_dir_name(Some(&schema)))));
    let caps = effective(Some(&schema)).raw;
    let domain = caps.get("security_domain").cloned();
    let store_key = raw::or_str(schema.get("atlas_id"));
    if let Some(link) = nonempty(o.link.clone()) {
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
        o.link = Some(canonical);
    } else {
        o.link = None;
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
    let workspace = crate::util::mkdtemp("atlas-ingest-").map_err(crash)?;
    let res = run_workspace(
        r,
        source,
        o,
        &schema,
        &staging,
        &caps,
        domain.as_ref(),
        &store_key,
        &workspace,
    );
    let _ = std::fs::remove_dir_all(&workspace);
    res
}

#[allow(clippy::too_many_arguments)]
fn run_workspace(
    r: &Path,
    source: Option<&str>,
    o: &Opts,
    schema: &Obj,
    staging: &str,
    caps: &Obj,
    domain: Option<&Value>,
    store_key: &str,
    workspace: &Path,
) -> Result<i32, IngestError> {
    let (env_rel, rec_rel, ptr_rels, src_root, extra_objects): (String, String, Vec<String>, PathBuf, Option<PathBuf>);
    if let Some(bundle_s) = nonempty(o.bundle.clone()) {
        let bundle = paths::resolve(&paths::expanduser(&bundle_s));
        if !bundle.is_dir() {
            return fail(2, "usage", format!("--bundle {} is not a directory", paths::s(&bundle)));
        }
        (env_rel, rec_rel, ptr_rels) = bundle_files(&bundle)?;
        src_root = bundle;
        extra_objects = nonempty(o.lfs_objects.clone()).map(|x| paths::resolve(&paths::expanduser(&x)));
    } else {
        let Some(source) = source.filter(|s| !s.is_empty()) else {
            return fail(2, "usage", "a source file (or --bundle) is required");
        };
        let src = paths::resolve(&paths::expanduser(source));
        if !src.is_file() {
            return fail(2, "usage", format!("source {source} is not a file"));
        }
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
        let cmd = match admission_command(o.admission_cmd.as_deref()) {
            Ok(Some(c)) => c,
            Ok(None) => {
                return fail(
                    5,
                    "ADM-INTERNAL",
                    format!(
                        "no admission available: pass --admission-cmd, set {ADMISSION_ENV}, or install atlas-raw-admission (or use --bundle)"
                    ),
                );
            }
            Err(e) => return Err(crash(e)),
        };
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
        let (digest, _) = raw::stream_sha256(&src).map_err(|e| crash(jsonutil::oserror(&e, &src)))?;
        let source_hash = format!("sha256:{digest}");
        if let Some(dup) = find_duplicate(r, &source_hash, domain, staging) {
            return dedup(r, schema, &dup, &source_hash, o);
        }
        let day = match nonempty(o.date.clone()) {
            Some(d) => d,
            None => chrono::Utc::now().format("%Y-%m-%d").to_string(),
        };
        if !DATE_RE.is_match(&day) {
            return fail(2, "usage", "--date must be YYYY-MM-DD");
        }
        gitcmd::git(workspace, &["init", "-q"], true, None)?;
        let ex = |v: &Option<String>| paths::expanduser(v.as_deref().unwrap_or(""));
        let opts = AdmOpts {
            policy: ex(&o.policy),
            signing_key: ex(&o.signing_key),
            public_key: ex(&o.public_key),
            audit_log: ex(&o.audit_log),
            sensitivity: o.sensitivity.clone(),
            media_type: nonempty(o.media_type.clone()).unwrap_or_else(|| "text/plain".into()),
            extra: vec![
                ("--source-uri", o.source_uri.clone()),
                ("--quota-approvals", o.quota_approvals.clone()),
                ("--policy-version", o.policy_version.clone()),
                ("--large-object-approval-ref-id", o.approval_ref.clone()),
            ],
        };
        let hash8: String = source_hash.chars().skip(7).take(8).collect();
        let artifact = format!("{folder}/{day}-{slug}-{hash8}.raw.md");
        run_admission(&cmd, &src, &artifact, workspace, &opts)?;
        let (mut e, mut rc, mut p) = bundle_files(workspace)?;
        let admitted =
            raw::read_envelope(workspace, &e).map_err(|x| crash(jsonutil::oserror(&x, &workspace.join(&e))))?;
        let ahash8: String = admitted.content_hash().chars().skip(7).take(8).collect();
        if ahash8 != hash8 {
            let _ = std::fs::remove_dir_all(workspace);
            std::fs::create_dir(workspace).map_err(|x| crash(jsonutil::oserror(&x, workspace)))?;
            gitcmd::git(workspace, &["init", "-q"], true, None)?;
            let artifact = format!("{folder}/{day}-{slug}-{ahash8}.raw.md");
            run_admission(&cmd, &src, &artifact, workspace, &opts)?;
            (e, rc, p) = bundle_files(workspace)?;
        }
        (env_rel, rec_rel, ptr_rels) = (e, rc, p);
        src_root = workspace.to_path_buf();
        extra_objects = None;
    }

    let mut destinations = vec![env_rel.clone(), rec_rel.clone()];
    destinations.extend(ptr_rels.iter().cloned());
    let staging_abs = r.join(staging);
    for d in &destinations {
        if let Some(dest) = join_under(r, &[d])
            && paths::pure(&dest).starts_with(paths::pure(&staging_abs))
        {
            return fail(4, "usage", format!("staging destination {d} is not allowed"));
        }
    }
    let env =
        raw::read_envelope(&src_root, &env_rel).map_err(|x| crash(jsonutil::oserror(&x, &src_root.join(&env_rel))))?;
    if let Some(err) = &env.error {
        return fail(4, "frontmatter", format!("admitted envelope invalid: {err}"));
    }
    let overrides = [
        ("title", o.title.clone()),
        ("origin", o.origin.clone()),
        ("description", o.description.clone()),
    ];
    let env_file = safe_bundle_file(&src_root, &env_rel)?;
    let mut rewritten = std::fs::read(&env_file).map_err(|x| crash(jsonutil::oserror(&x, &env_file)))?;
    if overrides.iter().any(|(_, v)| v.is_some()) {
        rewritten = rewrite_frontmatter(&rewritten, &overrides)?;
    }
    let env = raw::parse_envelope(&env_rel, rewritten.clone());
    let rec_file = safe_bundle_file(&src_root, &rec_rel)?;
    let rec_text = std::fs::read_to_string(&rec_file).map_err(|x| crash(jsonutil::oserror(&x, &rec_file)))?;
    let receipt_value = jsonutil::loads(&rec_text).map_err(|e| crash(format!("{e:?}")))?;
    let schema_errs = receipts::schema_errors(&receipt_value, Some(r));
    let Value::Object(receipt_data) = receipt_value else {
        return Err(crash("receipt is not a JSON object"));
    };

    let mut problems: Vec<String> = Vec::new();
    for (code, sev, msg) in raw::check_envelope_fields(&env, caps) {
        if sev == "critical" {
            problems.push(format!("{code}: {msg}"));
        }
    }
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
    let signers = nonempty(o.allowed_signers.clone()).or_else(|| nonempty(std::env::var(SIGNERS_ENV).ok()));
    let mut signature_verified = false;
    if let Some(signers) = signers {
        let (ok, code, msg) = receipts::verify_signature(&receipt_data, &paths::expanduser(&signers));
        if !ok {
            problems.push(format!("{code}: {msg}"));
        }
        signature_verified = ok;
    }
    let mut objects: Vec<(String, PathBuf, String, i64)> = Vec::new();
    for prel in &ptr_rels {
        let pf = safe_bundle_file(&src_root, prel)?;
        let data = std::fs::read(&pf).map_err(|x| crash(jsonutil::oserror(&x, &pf)))?;
        let Some((oid, size)) = raw::parse_lfs_pointer(&data) else {
            problems.push(format!("RAW-PAYLOAD-MISSING: {prel} is not an LFS pointer"));
            continue;
        };
        let Some(obj) = lfs_source(&src_root, &oid, extra_objects.as_deref())? else {
            problems.push(format!("RAW-PAYLOAD-MISSING: LFS object for {prel} is not available"));
            continue;
        };
        let (got, gsize) = raw::stream_sha256(&obj).map_err(|x| crash(jsonutil::oserror(&x, &obj)))?;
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
        let code = problems[0].split(':').next().unwrap_or("").to_string();
        return fail(
            4,
            &code,
            format!("admitted bundle failed verification: {}", problems.join(" | ")),
        );
    }
    if let Some(dup) = find_duplicate(r, &env.content_hash(), domain, staging) {
        return dedup(r, schema, &dup, &env.content_hash(), o);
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

    let mut written: Vec<PathBuf> = Vec::new();
    let mut created: Vec<(String, PathBuf, u64)> = Vec::new();
    let link_snapshot = match &o.link {
        Some(l) => Some(snapshot_link(r, l)?),
        None => None,
    };
    let publish = (|| -> Result<(bool, Option<String>), IngestError> {
        for (prel, obj, oid, _size) in &objects {
            let dest = gitcmd::lfs_object_path(r, oid)?.ok_or_else(|| crash("AssertionError"))?;
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|x| crash(jsonutil::oserror(&x, parent)))?;
            }
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&dest) {
                Ok(mut target) => {
                    let ino = target.metadata().map(|m| m.ino()).unwrap_or(0);
                    created.push((oid.clone(), dest.clone(), ino));
                    let mut src = std::fs::File::open(obj).map_err(|x| crash(jsonutil::oserror(&x, obj)))?;
                    std::io::copy(&mut src, &mut target).map_err(crash)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(crash(jsonutil::oserror(&e, &dest))),
            }
            let pf = safe_bundle_file(&src_root, prel)?;
            copy_new(&r.join(prel), &std::fs::read(&pf).map_err(crash)?, &mut written)?;
        }
        copy_new(&r.join(&env_rel), &rewritten, &mut written)?;
        let rf = safe_bundle_file(&src_root, &rec_rel)?;
        copy_new(&r.join(&rec_rel), &std::fs::read(&rf).map_err(crash)?, &mut written)?;
        let mut linked = false;
        if let Some(l) = &o.link {
            linked = append_derived_from(&r.join(l), &env_rel, &env.content_hash())?;
        }
        let report = raw::validate_store(r, schema, true, Some(store_key), "staging", true);
        let mut mine_paths: BTreeSet<String> = destinations.iter().cloned().collect();
        mine_paths.extend(["sample.raw.md", "sample.raw.blob", ".gitattributes"].map(String::from));
        let mine: Vec<&Obj> = report
            .critical
            .iter()
            .filter(|f| {
                f.get("path")
                    .and_then(Value::as_str)
                    .is_some_and(|p| mine_paths.contains(p))
            })
            .collect();
        if let Some(first) = mine.first() {
            let g = |f: &Obj, k: &str| pyval::str_(f.get(k).unwrap_or(&Value::Null));
            let parts: Vec<String> = mine
                .iter()
                .map(|f| format!("{} {}: {}", g(f, "id"), g(f, "path"), g(f, "msg")))
                .collect();
            return fail(
                4,
                &g(first, "id"),
                format!("store-side verification failed: {}", parts.join("; ")),
            );
        }
        let mut commit_paths: Vec<String> = destinations.clone();
        if let Some(l) = &o.link {
            commit_paths.push(l.clone());
        }
        let mut args = vec!["add", "--"];
        args.extend(commit_paths.iter().map(String::as_str));
        gitcmd::git(r, &args, true, None)?;
        let mut commit = None;
        if !o.no_commit {
            let msg = format!("atlas ingest: {}", file_name(Path::new(&env_rel)));
            let mut args = vec!["commit", "-q", "-m", &msg, "--"];
            args.extend(commit_paths.iter().map(String::as_str));
            gitcmd::git(r, &args, true, None)?;
            commit = gitcmd::head_commit(r);
        }
        Ok((linked, commit))
    })();
    let (linked, commit) = match publish {
        Ok(v) => v,
        Err(e) => {
            for p in &written {
                let _ = std::fs::remove_file(p);
            }
            if let (Some(l), Some(snap)) = (&o.link, &link_snapshot) {
                restore_link(r, l, snap)?;
            }
            if !written.is_empty() && gitcmd::is_repo(r) {
                let rels: Vec<String> = written.iter().filter_map(|p| paths::relative_to(p, r)).collect();
                let mut args = vec!["reset", "-q", "--"];
                args.extend(rels.iter().map(String::as_str));
                let _ = gitcmd::git(r, &args, false, None);
            }
            for (oid, obj, ino) in &created {
                if obj.exists()
                    && std::fs::metadata(obj).map(|m| m.ino()).ok() == Some(*ino)
                    && !lfs_object_shared(r, oid)
                {
                    let _ = std::fs::remove_file(obj);
                }
            }
            return Err(e);
        }
    };
    let payloads: Vec<Value> = objects.iter().map(|(p, ..)| json!(p)).collect();
    let g = |k: &str| receipt_data.get(k).cloned().unwrap_or(Value::Null);
    let payload = json!({
        "ok": true,
        "root": paths::s(r),
        "deduplicated": false,
        "envelope": env_rel,
        "receipt": rec_rel,
        "receipt_id": g("receipt_id"),
        "verdict": g("verdict"),
        "content_hash": env.content_hash(),
        "representation": env.representation(),
        "payloads": payloads,
        "signature_verified": signature_verified,
        "linked": if linked { json!(o.link) } else { Value::Null },
        "commit": commit,
    });
    emit(o.as_json, &payload);
    Ok(0)
}

fn copy_new(dest: &Path, data: &[u8], written: &mut Vec<PathBuf>) -> Result<(), IngestError> {
    use std::io::Write;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|x| crash(jsonutil::oserror(&x, parent)))?;
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(|x| crash(jsonutil::oserror(&x, dest)))?;
    written.push(dest.to_path_buf());
    f.write_all(data).map_err(crash)
}

fn dedup(r: &Path, schema: &Obj, existing: &str, content_hash: &str, o: &Opts) -> Result<i32, IngestError> {
    let env = raw::read_envelope(r, existing).map_err(|x| crash(jsonutil::oserror(&x, &r.join(existing))))?;
    let (recs, _) = raw::load_receipts(r);
    let adm = raw::as_obj(env.meta.get("admission")).cloned().unwrap_or_default();
    let rec = raw::get_receipt(&recs, &raw::or_str(adm.get("receipt_id")));
    let caps = effective(Some(schema)).raw;
    let mut problems = raw::check_envelope_fields(&env, &caps);
    problems.extend(raw::check_receipt(&env, &recs, schema, None));
    problems.extend(raw::check_payloads(
        r,
        &env,
        true,
        &mut RawReport::default(),
        rec,
        Some(&caps),
    ));
    let bad = env.error.is_some()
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
    let signers = nonempty(o.allowed_signers.clone()).or_else(|| nonempty(std::env::var(SIGNERS_ENV).ok()));
    if let Some(signers) = signers {
        let (ok, code, msg) = receipts::verify_signature(&rec.data, &paths::expanduser(&signers));
        if !ok {
            return fail(4, &code, msg);
        }
    }
    let mut linked = false;
    let mut commit = None;
    if let Some(l) = &o.link {
        let snap = snapshot_link(r, l)?;
        let res = (|| -> Result<(bool, Option<String>), IngestError> {
            let linked = append_derived_from(&r.join(l), existing, content_hash)?;
            let mut commit = None;
            if linked {
                gitcmd::git(r, &["add", "--", l], true, None)?;
                if !o.no_commit {
                    let msg = format!("atlas ingest: link {}", file_name(Path::new(existing)));
                    gitcmd::git(r, &["commit", "-q", "-m", &msg, "--", l], true, None)?;
                    commit = gitcmd::head_commit(r);
                }
            }
            Ok((linked, commit))
        })();
        match res {
            Ok((a, b)) => (linked, commit) = (a, b),
            Err(e) => {
                restore_link(r, l, &snap)?;
                return Err(e);
            }
        }
    }
    emit(
        o.as_json,
        &json!({"ok": true, "root": paths::s(r), "deduplicated": true, "envelope": existing, "content_hash": content_hash, "linked": if linked { json!(o.link) } else { Value::Null }, "commit": commit}),
    );
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shlex_split_matches_posix_mode() {
        assert_eq!(
            shlex_split(r#"a 'b c' "d \"e\" \x" f\ g"#).unwrap(),
            vec!["a", "b c", r#"d "e" \x"#, "f g"]
        );
        assert_eq!(shlex_split("''").unwrap(), vec![""]);
        assert!(shlex_split("'x").is_err());
    }
}

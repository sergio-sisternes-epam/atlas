//! Port of `scripts/atlas_cli/core/fleet_policy.py`.
//!
//! Managed-store fleet policy: binding, cache and the JDEX-* decision table.
//! Instants are `DateTime<FixedOffset>` (Python aware datetimes).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chrono::{DateTime, FixedOffset, NaiveTime};
use regex::Regex;
use serde_json::{Map, Value, json};

#[path = "pydt.rs"]
pub mod pydt;

use crate::core::capabilities::{B18_NEW_STORE_EFFECTIVE_FROM, WAVE3_ENFORCEMENT_AT, effective, finding};
use crate::core::jsonutil;
use crate::core::paths::{self, has_symlink_component, join_under};
use crate::core::pyval;
use crate::pyjson::{self, py_repr_str};
use pydt::PyDateTime;

type Obj = Map<String, Value>;
pub type Instant = DateTime<FixedOffset>;

pub const ENV_VAR: &str = "ATLAS_FLEET_POLICY";
pub const BINDING_NAME: &str = "fleet-policy.binding.json";
pub const CACHE_MAX_AGE_DAYS: i64 = 14;
pub const REQUIRED_FIELDS: [&str; 7] = [
    "policy_version",
    "issued_at",
    "issuer",
    "namespaces",
    "enforcement",
    "new_store_rule",
    "stores",
];
pub const STORE_REQUIRED: [&str; 6] = [
    "store_key",
    "steward",
    "management_classification",
    "confidentiality_boundary",
    "migration_wave",
    "compliance_state",
];
pub const CLASSIFICATIONS: [&str; 4] = ["managed", "unmanaged", "retired", "archived"];
pub const CONFIDENTIALITY_BOUNDARIES: [&str; 4] = ["standard", "internal", "epam", "confidential_local_only"];
pub const COMPLIANCE_STATES: [&str; 7] = [
    "inventoried",
    "planned",
    "backed-up",
    "migrated",
    "validated",
    "steward-approved",
    "enforced",
];
pub static MIGRATION_RECEIPT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9A-HJKMNP-TV-Z]{26}\.json\n?\z").unwrap());
pub const CACHE_DIR: [&str; 2] = [".atlas", "policy"];
pub const CACHE_FILE: &str = "fleet-policy.json";

/// `PolicyError` (its `str()`).
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyError(pub String);

impl std::fmt::Display for PolicyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

static DATE_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}\n?\z").unwrap());

/// `parse_instant(value)`; `Err` is the `ValueError` text.
pub fn parse_instant(value: &str) -> Result<Instant, String> {
    let text = pyval::strip(value);
    if DATE_ONLY.is_match(text) && text.is_ascii() {
        return match pydt::fromisoformat(&format!("{text}T00:00:00+00:00"))? {
            PyDateTime::Aware(t) => Ok(t),
            PyDateTime::Naive(n) => Ok(n.and_utc().fixed_offset()),
        };
    }
    match pydt::fromisoformat(&text.replace('Z', "+00:00"))? {
        PyDateTime::Aware(t) => Ok(t),
        PyDateTime::Naive(_) => Err(format!("timestamp {} needs a UTC offset", py_repr_str(value))),
    }
}

/// `parse_now(value)`.
pub fn parse_now(value: Option<&str>) -> Result<Instant, PolicyError> {
    let Some(v) = value.filter(|v| !pyval::strip(v).is_empty()) else {
        return Ok(pydt::now_utc());
    };
    parse_instant(v).map_err(|e| PolicyError(format!("bad --now value {}: {e}", py_repr_str(v))))
}

/// `datetime.isoformat()` of an instant.
pub fn isoformat(t: &Instant) -> String {
    pydt::isoformat(t)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    /// flag | env | host
    pub kind: String,
    pub source: String,
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PolicyState {
    pub binding: Option<Binding>,
    pub policy: Option<Obj>,
    pub digest: Option<String>,
    /// live | cache
    pub source: Option<String>,
    pub unknown_reason: Option<String>,
    pub entry: Option<Obj>,
    pub complete_namespace: bool,
    pub notes: Vec<String>,
}

fn opt_str(v: &Option<String>) -> Value {
    v.as_ref().map(|s| json!(s)).unwrap_or(Value::Null)
}

impl PolicyState {
    pub fn new(binding: Option<Binding>) -> Self {
        PolicyState {
            binding,
            ..Default::default()
        }
    }

    /// `PolicyState.classification`.
    pub fn classification(&self) -> Option<String> {
        self.entry
            .as_ref()
            .filter(|e| !e.is_empty())
            .map(|e| pyval::str_(e.get("management_classification").unwrap_or(&Value::Null)))
    }

    /// `PolicyState.block()`.
    pub fn block(&self) -> Option<Obj> {
        if self.binding.is_none() && self.policy.is_none() && !self.complete_namespace {
            return None;
        }
        let enforcement = self
            .policy
            .as_ref()
            .and_then(|p| p.get("enforcement"))
            .filter(|v| pyval::truthy(v))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let has_entry = self.entry.as_ref().is_some_and(|e| !e.is_empty());
        let classification = if has_entry {
            opt_str(&self.classification())
        } else if self.unknown_reason.is_some() {
            json!("unknown")
        } else {
            Value::Null
        };
        let mut b = Obj::new();
        b.insert(
            "binding".into(),
            self.binding.as_ref().map(|b| json!(b.kind)).unwrap_or(Value::Null),
        );
        b.insert("source".into(), opt_str(&self.source));
        b.insert("digest".into(), opt_str(&self.digest));
        b.insert("classification".into(), classification);
        b.insert(
            "compliance_state".into(),
            self.entry
                .as_ref()
                .and_then(|e| e.get("compliance_state"))
                .cloned()
                .unwrap_or(Value::Null),
        );
        b.insert(
            "enforcement_at".into(),
            enforcement
                .get("enforcement_at")
                .filter(|v| pyval::truthy(v))
                .cloned()
                .unwrap_or_else(|| json!(WAVE3_ENFORCEMENT_AT)),
        );
        b.insert(
            "enforcement_status".into(),
            enforcement.get("status").cloned().unwrap_or(Value::Null),
        );
        b.insert("unknown_reason".into(), opt_str(&self.unknown_reason));
        Some(b)
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

/// `resolve_binding(flag)`.
pub fn resolve_binding(flag: Option<&str>) -> Option<Binding> {
    if let Some(f) = flag.filter(|f| !f.is_empty()) {
        return Some(Binding {
            kind: "flag".into(),
            source: f.into(),
            digest: None,
        });
    }
    let env = std::env::var(ENV_VAR).unwrap_or_default();
    let env = pyval::strip(&env);
    if !env.is_empty() {
        return Some(Binding {
            kind: "env".into(),
            source: env.into(),
            digest: None,
        });
    }
    let xdg = env_nonempty("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"));
    let host = xdg.join("atlas").join(BINDING_NAME);
    if host.is_file() {
        let unreadable = || Binding {
            kind: "host".into(),
            source: host.to_string_lossy().into_owned(),
            digest: Some("unreadable-binding".into()),
        };
        let Ok(text) = fs::read(&host) else {
            return Some(unreadable());
        };
        let Ok(text) = String::from_utf8(text) else {
            return Some(unreadable());
        };
        let Ok(data) = jsonutil::loads(&text) else {
            return Some(unreadable());
        };
        if let Some(src) = data.get("source").and_then(Value::as_str) {
            // `data.get("digest")` is used as-is; a non-string digest compares unequal.
            let digest = match data.get("digest") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(other) => Some(format!("\0{}", pyval::repr(other))),
            };
            return Some(Binding {
                kind: "host".into(),
                source: src.into(),
                digest,
            });
        }
        return Some(unreadable());
    }
    None
}

fn parse_yaml_doc(text: &str) -> Result<Value, String> {
    match crate::pyyaml::safe_load(text) {
        Ok(Some(v)) => Ok(crate::pyyaml::to_json(&v)),
        Ok(None) => Ok(Value::Null),
        Err(e) => Err(e.to_string()),
    }
}

/// `_parse_document(data, fmt)`.
pub fn parse_document(data: &[u8], fmt: &str) -> Result<Obj, PolicyError> {
    let text = match std::str::from_utf8(data) {
        Ok(t) => t,
        Err(_) => {
            return Err(PolicyError(format!(
                "policy source unparseable: {}",
                pyval::utf8_decode_error(data).unwrap_or_default()
            )));
        }
    };
    let doc = if fmt == "yaml" {
        parse_yaml_doc(text)
    } else {
        jsonutil::loads(text).map_err(|e| e.to_string())
    }
    .map_err(|e| PolicyError(format!("policy source unparseable: {e}")))?;
    match doc {
        Value::Object(o) => Ok(o),
        _ => Err(PolicyError("policy document must be an object".into())),
    }
}

fn document_format(path: &Path) -> &'static str {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let suffix = match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => &name[i..],
        _ => "",
    };
    if suffix == ".yaml" || suffix == ".yml" {
        "yaml"
    } else {
        "json"
    }
}

/// `_load_source(source, project)` -> `(data, doc, fmt)`.
pub fn load_source(source: &str, project: Option<&Path>) -> Result<(Vec<u8>, Obj, String), PolicyError> {
    let path: PathBuf = if source.starts_with("atlas://") {
        use crate::core::mesh_scope::{STATUS_OK, decode_path, discover, members};
        let ptr = crate::core::identity::parse_pointer(source)
            .map_err(|e| PolicyError(format!("cannot resolve {source}: {e}")))?;
        let start = project
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        let mesh = discover(&crate::core::graph::GraphMeshDeps, &start.to_string_lossy())
            .map_err(|e| PolicyError(format!("cannot resolve {source}: {e}")))?;
        let in_store = decode_path(&ptr.in_store);
        let mut target = None;
        for member in members(&mesh) {
            if member.atlas_id == ptr.atlas_id && member.status == STATUS_OK {
                target = join_under(&member.root, &[&in_store]);
                if in_store.is_empty() || has_symlink_component(&member.root, &[&in_store]) {
                    target = None;
                }
                break;
            }
        }
        target.ok_or_else(|| PolicyError(format!("{source}: store {} is not mounted", ptr.atlas_id)))?
    } else {
        paths::expanduser(source)
    };
    let data = fs::read(&path)
        .map_err(|e| PolicyError(format!("policy source unreadable: {}", jsonutil::oserror(&e, &path))))?;
    let fmt = document_format(&path);
    let doc = parse_document(&data, fmt)?;
    Ok((data, doc, fmt.to_string()))
}

/// `_load_document(source, project)`.
pub fn load_document(source: &str, project: Option<&Path>) -> Result<(Vec<u8>, Obj), PolicyError> {
    load_source(source, project).map(|(d, o, _)| (d, o))
}

/// `_digest(data)`.
pub fn digest(data: &[u8]) -> String {
    format!("sha256:{}", crate::util::sha256_hex(data))
}

fn is_dict(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Object(_)))
}

/// `validate_document(doc, require_header)`.
pub fn validate_document(doc: &Obj, require_header: bool) -> Option<String> {
    let fields: &[&str] = if require_header {
        &REQUIRED_FIELDS
    } else {
        &["namespaces", "enforcement", "new_store_rule", "stores"]
    };
    let missing: Vec<&str> = fields.iter().copied().filter(|k| !doc.contains_key(*k)).collect();
    if !missing.is_empty() {
        return Some(format!("policy document missing {}", missing.join(", ")));
    }
    let Some(Value::Array(namespaces)) = doc.get("namespaces") else {
        return Some("policy namespaces must be a list".into());
    };
    for (i, ns) in namespaces.iter().enumerate() {
        let ok = ns.as_object().is_some_and(|o| {
            o.get("prefix").is_some_and(Value::is_string) && o.get("complete").is_none_or(Value::is_boolean)
        });
        if !ok {
            return Some(format!(
                "namespaces[{i}] must be an object with a string prefix and a boolean complete"
            ));
        }
    }
    let Some(Value::Object(rule)) = doc.get("new_store_rule") else {
        return Some("policy new_store_rule must be an object".into());
    };
    if let Some(ef) = rule.get("effective_from").filter(|v| !v.is_null())
        && parse_instant(&pyval::str_(ef)).is_err()
    {
        return Some("policy new_store_rule.effective_from is not a date".into());
    }
    let Some(Value::Array(stores)) = doc.get("stores") else {
        return Some("policy stores must be a list".into());
    };
    for (i, s) in stores.iter().enumerate() {
        let Some(s) = s.as_object() else {
            return Some(format!("stores[{i}] must be an object"));
        };
        let miss: Vec<&str> = STORE_REQUIRED.iter().copied().filter(|k| !s.contains_key(*k)).collect();
        if !miss.is_empty() {
            return Some(format!("stores[{i}] missing {}", miss.join(", ")));
        }
        let in_list = |k: &str, list: &[&str]| s.get(k).and_then(Value::as_str).is_some_and(|v| list.contains(&v));
        if !in_list("management_classification", &CLASSIFICATIONS) {
            return Some(format!("stores[{i}] management_classification is invalid"));
        }
        if !in_list("confidentiality_boundary", &CONFIDENTIALITY_BOUNDARIES) {
            return Some(format!("stores[{i}] confidentiality_boundary is invalid"));
        }
    }
    let enforcement = doc.get("enforcement").and_then(Value::as_object);
    let Some(at) = enforcement.and_then(|e| e.get("enforcement_at")) else {
        return Some("policy enforcement.enforcement_at is required".into());
    };
    if parse_instant(&pyval::str_(at)).is_err() {
        return Some("policy enforcement.enforcement_at is not RFC 3339".into());
    }
    None
}

static UNSAFE_ISSUER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9._-]").unwrap());

fn cache_path(project: &Path, issuer: &str) -> PathBuf {
    let issuer = if issuer.is_empty() { "unknown" } else { issuer };
    let mut safe = UNSAFE_ISSUER.replace_all(issuer, "_").into_owned();
    if safe == "." || safe == ".." {
        safe = safe.replace('.', "_");
    }
    project
        .join(CACHE_DIR[0])
        .join(CACHE_DIR[1])
        .join(safe)
        .join(CACHE_FILE)
}

fn cache_unsafe(project: &Path, parts: &[&str]) -> bool {
    let mut all: Vec<&str> = CACHE_DIR.to_vec();
    all.extend_from_slice(parts);
    let Some(path) = join_under(project, &all) else {
        return true;
    };
    if has_symlink_component(project, &all) {
        return true;
    }
    paths::relative_to(&paths::resolve(&path), &paths::resolve(project)).is_none()
}

/// `_cache_source(source)`.
pub fn cache_source(source: &str) -> String {
    if source.starts_with("atlas://") {
        source.to_string()
    } else {
        paths::resolve(&paths::expanduser(source))
            .to_string_lossy()
            .into_owned()
    }
}

fn exclude_cache(project: &Path) {
    use crate::core::gitcmd;
    if !gitcmd::is_repo(project) {
        return;
    }
    let Ok(rel) = gitcmd::out(project, &["rev-parse", "--git-path", "info/exclude"], true) else {
        return;
    };
    let rp = PathBuf::from(&rel);
    let exclude = if rp.is_absolute() { rp } else { project.join(&rel) };
    let text = if exclude.is_file() {
        match fs::read(&exclude).ok().and_then(|b| String::from_utf8(b).ok()) {
            Some(t) => t,
            None => return,
        }
    } else {
        String::new()
    };
    if !crate::util::splitlines(&text).contains(&"/.atlas/policy/") {
        if let Some(parent) = exclude.parent()
            && fs::create_dir_all(parent).is_err()
        {
            return;
        }
        let sep = if text.is_empty() || text.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        let _ = fs::write(&exclude, format!("{text}{sep}/.atlas/policy/\n"));
    }
}

fn freshness_path(project: &Path, source: &str, digest: &str) -> Result<PathBuf, PolicyError> {
    let state_home = env_nonempty("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local").join("state"));
    if !state_home.is_absolute() {
        return Err(PolicyError("XDG_STATE_HOME must be absolute".into()));
    }
    let key_src = pyjson::dumps(&json!([paths::resolve(project).to_string_lossy(), source, digest]));
    let key = crate::util::sha256_hex(key_src.as_bytes());
    let path = state_home
        .join("atlas")
        .join("fleet-policy-freshness")
        .join(format!("{key}.json"));
    if paths::relative_to(&paths::resolve(&path), &paths::resolve(project)).is_none() {
        return Ok(path);
    }
    Err(PolicyError(
        "policy freshness state must be outside the checkout".into(),
    ))
}

fn write_freshness(project: &Path, source: &str, digest: &str, now: &Instant) -> Result<(), String> {
    let path = freshness_path(project, source, digest).map_err(|e| e.0)?;
    let parent = path.parent().unwrap_or(Path::new("/")).to_path_buf();
    fs::create_dir_all(&parent).map_err(|e| jsonutil::oserror(&e, &parent))?;
    let (mut f, tmp) =
        crate::core::meshfile::mkstemp(&parent, "tmp", "").map_err(|e| jsonutil::oserror(&e, &parent))?;
    let body = pyjson::dumps(&json!({"cached_at": pydt::utc_isoformat(now)}));
    let res = f
        .write_all(body.as_bytes())
        .and_then(|_| f.flush())
        .and_then(|_| fs::rename(&tmp, &path))
        .map_err(|e| jsonutil::oserror(&e, &path));
    let _ = fs::remove_file(&tmp);
    res
}

fn read_freshness(project: &Path, source: &str, digest: &str) -> Option<Instant> {
    let path = freshness_path(project, source, digest).ok()?;
    let text = String::from_utf8(fs::read(path).ok()?).ok()?;
    let data = jsonutil::loads(&text).ok()?;
    parse_instant(data.get("cached_at")?.as_str()?).ok()
}

fn write_cache(
    project: &Path,
    doc: &Obj,
    data: &[u8],
    fmt: &str,
    now: &Instant,
    source: &str,
    pinned: bool,
) -> Option<String> {
    let issuer = doc
        .get("issuer")
        .filter(|v| pyval::truthy(v))
        .map(pyval::str_)
        .unwrap_or_else(|| "unknown".into());
    let path = cache_path(project, &issuer);
    let dir_name = path
        .parent()
        .and_then(Path::file_name)
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if cache_unsafe(project, &[&dir_name, CACHE_FILE]) {
        return Some("policy cache path is unsafe".into());
    }
    exclude_cache(project);
    let mut record = Obj::new();
    record.insert("cached_at".into(), json!(pydt::utc_isoformat(now)));
    record.insert("digest".into(), json!(digest(data)));
    record.insert("source".into(), json!(source));
    record.insert("format".into(), json!(fmt));
    record.insert("document".into(), json!(pydt::b64encode(data)));
    record.insert("policy".into(), Value::Object(doc.clone()));
    let res: Result<(), String> = (|| {
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent).map_err(|e| jsonutil::oserror(&e, parent))?;
        fs::write(&path, pyjson::dumps2(&Value::Object(record.clone())) + "\n")
            .map_err(|e| jsonutil::oserror(&e, &path))?;
        if pinned {
            write_freshness(project, source, &digest(data), now)?;
        }
        Ok(())
    })();
    res.err().map(|e| format!("policy cache could not be saved: {e}"))
}

fn tracked_caches(project: &Path) -> Option<std::collections::BTreeSet<String>> {
    use crate::core::gitcmd;
    let cache_rel = CACHE_DIR.join("/");
    let proc = gitcmd::git(
        project,
        &["ls-files", "-z", "--full-name", "--", &cache_rel],
        false,
        None,
    )
    .ok()?;
    let top = gitcmd::git(project, &["rev-parse", "--show-toplevel"], false, None).ok()?;
    let mut out = std::collections::BTreeSet::new();
    if proc.code != 0 || top.code != 0 {
        return Some(out);
    }
    let base = PathBuf::from(pyval::strip(&String::from_utf8_lossy(&top.stdout)));
    for rel in String::from_utf8_lossy(&proc.stdout).split('\0') {
        if !rel.is_empty() {
            out.insert(paths::resolve(&base.join(rel)).to_string_lossy().into_owned());
        }
    }
    Some(out)
}

fn verified_cache(cache: &Obj, pinned: Option<&str>, require_header: bool) -> Option<Obj> {
    let pinned = pinned.filter(|p| !p.is_empty())?;
    let encoded = cache.get("document")?.as_str()?;
    let stored = cache.get("digest")?.as_str()?;
    let fmt = cache.get("format")?.as_str().filter(|f| *f == "json" || *f == "yaml")?;
    if !encoded.is_ascii() {
        return None;
    }
    let data = pydt::b64decode_strict(encoded)?;
    let recomputed = digest(&data);
    if recomputed != stored || recomputed != pinned {
        return None;
    }
    let doc = parse_document(&data, fmt).ok()?;
    if validate_document(&doc, require_header).is_some() {
        return None;
    }
    Some(doc)
}

fn read_caches(project: &Path) -> Vec<Obj> {
    let base = project.join(CACHE_DIR[0]).join(CACHE_DIR[1]);
    let mut out = Vec::new();
    if cache_unsafe(project, &[]) || !base.is_dir() {
        return out;
    }
    let Some(tracked) = tracked_caches(project) else {
        return out;
    };
    let mut names: Vec<String> = match fs::read_dir(&base) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => return out,
    };
    names.sort();
    for name in names {
        let p = base.join(&name).join(CACHE_FILE);
        if fs::metadata(&p).is_err() {
            continue;
        }
        if cache_unsafe(project, &[&name, CACHE_FILE]) || tracked.contains(&*paths::resolve(&p).to_string_lossy()) {
            continue;
        }
        let Some(text) = fs::read(&p).ok().and_then(|b| String::from_utf8(b).ok()) else {
            continue;
        };
        let Ok(Value::Object(data)) = jsonutil::loads(&text) else {
            continue;
        };
        if is_dict(data.get("policy")) {
            out.push(data);
        }
    }
    out
}

fn namespace_complete(doc: &Obj, store_key: &str) -> bool {
    let Some(Value::Array(namespaces)) = doc.get("namespaces") else {
        return false;
    };
    namespaces.iter().filter_map(Value::as_object).any(|ns| {
        let prefix = ns
            .get("prefix")
            .filter(|v| pyval::truthy(v))
            .map(pyval::str_)
            .unwrap_or_else(|| "\0".into());
        ns.get("complete") == Some(&Value::Bool(true)) && store_key.starts_with(&prefix)
    })
}

fn entry(doc: &Obj, store_key: &str) -> (Option<Obj>, Option<String>) {
    let rows: Vec<&Obj> = match doc.get("stores") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_object)
            .filter(|s| s.get("store_key").is_some_and(|k| pyval::eq(k, &json!(store_key))))
            .collect(),
        _ => Vec::new(),
    };
    if rows.is_empty() {
        return (None, None);
    }
    if rows[1..]
        .iter()
        .any(|r| !pyval::eq(&Value::Object((*r).clone()), &Value::Object(rows[0].clone())))
    {
        return (None, Some("contradictory entries for this store".into()));
    }
    (Some(rows[0].clone()), None)
}

/// `load_state(store_key, flag, project, now, require_header=)`.
pub fn load_state(
    store_key: &str,
    flag: Option<&str>,
    project: &Path,
    now: &Instant,
    require_header: bool,
) -> PolicyState {
    let binding = resolve_binding(flag);
    let mut state = PolicyState::new(binding.clone());
    let Some(binding) = binding else {
        for cache in read_caches(project) {
            if namespace_complete(cache["policy"].as_object().unwrap(), store_key) {
                state.complete_namespace = true;
                state.unknown_reason =
                    Some("no policy binding, but the atlas_id lies under a complete namespace".into());
                return state;
            }
        }
        return state;
    };
    if binding.digest.as_deref() == Some("unreadable-binding") {
        state.unknown_reason = Some("host policy binding file is unreadable".into());
    } else {
        let live: Result<(), PolicyError> = (|| {
            let (data, doc, fmt) = load_source(&binding.source, Some(project))?;
            let dg = digest(&data);
            if let Some(problem) = validate_document(&doc, require_header) {
                return Err(PolicyError(problem));
            }
            if let Some(bd) = binding.digest.as_deref().filter(|d| !d.is_empty())
                && bd != dg
            {
                return Err(PolicyError("policy digest does not match the binding".into()));
            }
            state.policy = Some(doc.clone());
            state.digest = Some(dg);
            state.source = Some("live".into());
            let pinned = binding.digest.as_deref().is_some_and(|d| !d.is_empty());
            if let Some(note) = write_cache(project, &doc, &data, &fmt, now, &cache_source(&binding.source), pinned) {
                state.notes.push(note);
            }
            Ok(())
        })();
        if let Err(e) = live {
            state.notes.push(e.0.clone());
            let mut found = false;
            let csrc = cache_source(&binding.source);
            for cache in read_caches(project) {
                if cache.get("source").and_then(Value::as_str) != Some(csrc.as_str()) {
                    continue;
                }
                let Some(bd) = binding.digest.as_deref().filter(|d| !d.is_empty()) else {
                    continue;
                };
                let cached_at = read_freshness(project, &csrc, bd);
                let cached_text = cache.get("cached_at").map(pyval::str_).unwrap_or_else(|| "None".into());
                let Ok(checkout_time) = parse_instant(&cached_text) else {
                    continue;
                };
                if let Some(ca) = cached_at
                    && ca == checkout_time
                {
                    let age = now.signed_duration_since(ca);
                    let secs = age.num_microseconds().map(|u| u as f64 / 1e6).unwrap_or(f64::MAX);
                    if (0.0..=(CACHE_MAX_AGE_DAYS * 86400) as f64).contains(&secs) {
                        let Some(verified) = verified_cache(&cache, Some(bd), require_header) else {
                            continue;
                        };
                        state.policy = Some(verified);
                        state.digest = cache.get("digest").and_then(Value::as_str).map(String::from);
                        state.source = Some("cache".into());
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                state.unknown_reason = Some(format!(
                    "policy unavailable ({}) and no last-known-good cache within {CACHE_MAX_AGE_DAYS} days",
                    e.0
                ));
                return state;
            }
        }
    }
    let Some(policy) = state.policy.clone() else {
        return state;
    };
    let (ent, contradiction) = entry(&policy, store_key);
    state.complete_namespace = namespace_complete(&policy, store_key);
    if let Some(c) = contradiction {
        state.unknown_reason = Some(c);
        return state;
    }
    match ent {
        None => {
            if state.complete_namespace {
                state.unknown_reason = Some("store is missing from a complete namespace".into());
            }
        }
        Some(e) => state.entry = Some(e),
    }
    state
}

fn read_json_file(p: &Path) -> Option<Value> {
    let text = String::from_utf8(fs::read(p).ok()?).ok()?;
    jsonutil::loads(&text).ok()
}

/// `migration_evidence(root, schema, state)`.
pub fn migration_evidence(root: &Path, schema: Option<&Obj>, state: Option<&PolicyState>) -> Vec<String> {
    let mut reasons = Vec::new();
    if let Some(entry) = state.and_then(|s| s.entry.as_ref()).filter(|e| !e.is_empty())
        && let Some(cs) = entry.get("compliance_state").and_then(Value::as_str)
        && let Some(i) = COMPLIANCE_STATES.iter().position(|s| *s == cs)
        && i >= 3
    {
        reasons.push(format!("policy compliance_state {cs}"));
    }
    let jdex_block = schema
        .and_then(|s| s.get("capabilities"))
        .and_then(Value::as_object)
        .and_then(|c| c.get("jdex"))
        .and_then(Value::as_object);
    if jdex_block.is_some_and(|j| pyval::truthy_opt(j.get("migrated_at"))) {
        reasons.push("capabilities.jdex.migrated_at".into());
    }
    let mig = root.join(".atlas").join("jdex-migration");
    let mut rolled_back = std::collections::BTreeSet::new();
    if !has_symlink_component(root, &[".atlas/jdex-migration"]) && mig.is_dir() {
        let mut entries: Vec<String> = fs::read_dir(&mig)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        entries.sort();
        for name in entries.iter().filter(|n| n.ends_with(".rollback.json")) {
            let rel = format!(".atlas/jdex-migration/{name}");
            let p = mig.join(name);
            if has_symlink_component(root, &[&rel]) || !p.is_file() {
                continue;
            }
            if let Some(Value::Object(data)) = read_json_file(&p)
                && pyval::truthy_opt(data.get("rollback_of"))
                && data.get("published_rollback").is_none_or(pyval::truthy)
            {
                rolled_back.insert(pyval::str_(&data["rollback_of"]));
            }
        }
        for name in &entries {
            let rel = format!(".atlas/jdex-migration/{name}");
            if MIGRATION_RECEIPT_RE.is_match(name)
                && !has_symlink_component(root, &[&rel])
                && mig.join(name).is_file()
                && !rolled_back.contains(&name[..name.len() - 5])
            {
                reasons.push(format!("migration receipt {name}"));
            }
        }
    }
    let (red, _err) = crate::core::redirects::load(root);
    if let Some(red) = red {
        for e in red.entries.iter().filter_map(Value::as_object) {
            if e.get("reason").and_then(Value::as_str) == Some("jdex-migration")
                && !pyval::truthy_opt(e.get("restored_at"))
                && !rolled_back.contains(&e.get("migration_id").map(pyval::str_).unwrap_or_else(|| "None".into()))
            {
                reasons.push("redirects with reason jdex-migration".into());
                break;
            }
        }
    }
    reasons
}

fn py_prefix(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `is_new_store(entry, policy)`.
pub fn is_new_store(entry: Option<&Obj>, policy: Option<&Obj>) -> bool {
    let Some(entry) = entry.filter(|e| !e.is_empty()) else {
        return false;
    };
    let Some(provisioned) = entry
        .get("provisioned_at")
        .filter(|v| pyval::truthy(v))
        .or_else(|| entry.get("provisioned_on"))
        .filter(|v| pyval::truthy(v))
    else {
        return false;
    };
    let effective_from = new_store_effective_from(policy);
    py_prefix(&pyval::str_(provisioned), 10) >= py_prefix(&effective_from, 10)
}

fn new_store_rule(policy: Option<&Obj>) -> Obj {
    policy
        .and_then(|p| p.get("new_store_rule"))
        .filter(|v| pyval::truthy(v))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn new_store_effective_from(policy: Option<&Obj>) -> String {
    new_store_rule(policy)
        .get("effective_from")
        .filter(|v| pyval::truthy(v))
        .map(pyval::str_)
        .unwrap_or_else(|| B18_NEW_STORE_EFFECTIVE_FROM.into())
}

/// `enforcement_instant(policy)`; `Err` is the `ValueError` text.
pub fn enforcement_instant(policy: Option<&Obj>) -> Result<Instant, String> {
    let at = policy
        .and_then(|p| p.get("enforcement"))
        .filter(|v| pyval::truthy(v))
        .and_then(Value::as_object)
        .and_then(|e| e.get("enforcement_at"))
        .filter(|v| pyval::truthy(v))
        .map(pyval::str_)
        .unwrap_or_else(|| WAVE3_ENFORCEMENT_AT.into());
    parse_instant(&at)
}

/// `decide(root, schema, state, now, store_key=, fleet_compliance=)`.
pub fn decide(
    root: &Path,
    schema: Option<&Obj>,
    state: &PolicyState,
    now: &Instant,
    store_key: Option<&str>,
    fleet_compliance: bool,
) -> Option<Obj> {
    let path = "CONTRACT.json";
    let jdex_on = pyval::truthy_opt(effective(schema).jdex.get("enabled"));
    let has_entry = state.entry.as_ref().is_some_and(|e| !e.is_empty());
    let unknown = state.unknown_reason.is_some() && state.entry.is_none();
    let evidence = if jdex_on {
        Vec::new()
    } else {
        migration_evidence(root, schema, Some(state))
    };
    let f = |code: &str, sev: &str, msg: String, blocking: Option<bool>| {
        finding(code, sev, path, &msg, store_key, blocking, Obj::new())
    };
    if !evidence.is_empty() {
        return Some(f(
            "JDEX-REGRESSION",
            "critical",
            format!("JDex disabled despite migration evidence ({})", evidence.join("; ")),
            None,
        ));
    }
    if state.binding.is_none() && !state.complete_namespace {
        return None;
    }
    if jdex_on && !unknown {
        return None;
    }
    if unknown {
        let reason = state.unknown_reason.clone().unwrap_or_default();
        let msg = format!("managed status cannot be established: {reason}");
        if fleet_compliance {
            return Some(f("JDEX-POLICY-UNKNOWN", "critical", msg, None));
        }
        return Some(f("JDEX-POLICY-UNKNOWN", "warning", msg, Some(false)));
    }
    if !has_entry || state.classification().as_deref() != Some("managed") {
        return None;
    }
    let enforcement_at = enforcement_instant(state.policy.as_ref())
        .unwrap_or_else(|_| parse_instant(WAVE3_ENFORCEMENT_AT).expect("WAVE3 constant parses"));
    if *now >= enforcement_at {
        return Some(f(
            "JDEX-REQUIRED",
            "critical",
            format!(
                "managed store lacks JDex after enforcement ({})",
                isoformat(&enforcement_at)
            ),
            None,
        ));
    }
    if is_new_store(state.entry.as_ref(), state.policy.as_ref()) {
        return Some(f(
            "JDEX-REQUIRED",
            "critical",
            format!(
                "managed store provisioned on or after {} requires JDex immediately (B18)",
                new_store_effective_from(state.policy.as_ref())
            ),
            None,
        ));
    }
    Some(f(
        "JDEX-MIGRATION-PENDING",
        "warning",
        format!(
            "managed store has not migrated to JDex; enforcement at {}",
            isoformat(&enforcement_at)
        ),
        Some(false),
    ))
}

/// Midnight UTC of a date (used by callers formatting date-only instants).
pub fn utc_midnight(d: chrono::NaiveDate) -> Instant {
    d.and_time(NaiveTime::MIN).and_utc().fixed_offset()
}

/// `dt.datetime.now(dt.timezone.utc)`.
pub fn now_utc() -> Instant {
    pydt::now_utc()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Obj {
        json!({
            "policy_version": "1", "issued_at": "2027-01-01", "issuer": "fleet",
            "namespaces": [{"prefix": "epam/", "complete": true}],
            "enforcement": {"enforcement_at": "2027-06-01T00:00:00+02:00", "status": "scheduled"},
            "new_store_rule": {"effective_from": "2027-02-12"},
            "stores": [{"store_key": "epam/a", "steward": "x", "management_classification": "managed",
                        "confidentiality_boundary": "internal", "migration_wave": 1, "compliance_state": "planned"}]
        })
        .as_object()
        .unwrap()
        .clone()
    }

    #[test]
    fn parse_now_messages() {
        assert_eq!(
            isoformat(&parse_now(Some("2027-01-02")).unwrap()),
            "2027-01-02T00:00:00+00:00"
        );
        assert_eq!(
            parse_now(Some("2027-01-02T03:04:05")).unwrap_err().0,
            "bad --now value '2027-01-02T03:04:05': timestamp '2027-01-02T03:04:05' needs a UTC offset"
        );
        assert_eq!(
            parse_now(Some("nope")).unwrap_err().0,
            "bad --now value 'nope': Invalid isoformat string: 'nope'"
        );
    }

    #[test]
    fn validate_document_rules() {
        let mut p = policy();
        assert_eq!(validate_document(&p, true), None);
        p.remove("issuer");
        assert_eq!(validate_document(&p, true).unwrap(), "policy document missing issuer");
        assert_eq!(validate_document(&p, false), None);
        p.insert("stores".into(), json!([{"store_key": "k"}]));
        assert_eq!(
            validate_document(&p, false).unwrap(),
            "stores[0] missing steward, management_classification, confidentiality_boundary, migration_wave, compliance_state"
        );
        let mut p = policy();
        p.insert("enforcement".into(), json!({"enforcement_at": "soon"}));
        assert_eq!(
            validate_document(&p, true).unwrap(),
            "policy enforcement.enforcement_at is not RFC 3339"
        );
    }

    #[test]
    fn decide_table() {
        let dir = pyval::test_dir("fleet-decide");
        let p = policy();
        let state = PolicyState {
            binding: Some(Binding {
                kind: "flag".into(),
                source: "x".into(),
                digest: None,
            }),
            entry: entry(&p, "epam/a").0,
            policy: Some(p),
            ..Default::default()
        };
        let before = parse_instant("2027-03-01").unwrap();
        let f = decide(&dir, None, &state, &before, Some("epam/a"), false).unwrap();
        assert_eq!(f["code"], "JDEX-MIGRATION-PENDING");
        assert_eq!(
            f["msg"],
            "managed store has not migrated to JDex; enforcement at 2027-06-01T00:00:00+02:00"
        );
        let after = parse_instant("2027-06-01T00:00:00+02:00").unwrap();
        assert_eq!(
            decide(&dir, None, &state, &after, Some("epam/a"), false).unwrap()["code"],
            "JDEX-REQUIRED"
        );
        assert!(namespace_complete(state.policy.as_ref().unwrap(), "epam/b"));
        let blk = state.block().unwrap();
        assert_eq!(blk["classification"], "managed");
        assert_eq!(blk["enforcement_status"], "scheduled");
    }
}

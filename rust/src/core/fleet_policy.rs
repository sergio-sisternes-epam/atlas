//! Port of `scripts/atlas_cli/core/fleet_policy.py`.
//!
//! Managed-store fleet policy: binding, cache and the JDEX-* decision table.
//! Contract 0.14.0 `managed_store_policy` and cli-contracts sections 0.5 and
//! 1.4. A store is managed only when the authoritative inventory says so;
//! local store configuration can make a store stricter, never exempt it.
//! Instants are `DateTime<FixedOffset>` (Python aware datetimes).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveTime};
use regex::Regex;
use serde_json::{Map, Value, json};

#[path = "pydt.rs"]
pub mod pydt;

#[path = "madrid.rs"]
mod madrid;

use crate::core::capabilities::{B18_NEW_STORE_EFFECTIVE_FROM, WAVE3_ENFORCEMENT_AT, effective, finding};
use crate::core::deployment::trusted_file;
use crate::core::gitcmd::{self, GitError};
use crate::core::jsonutil;
use crate::core::migration_history::validated_rollbacks;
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
static RFC3339: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:[Zz]|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])$",
    )
    .unwrap()
});
static DATE_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$").unwrap());
static ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|/)(?:[A-Z][0-9]{2}\.)?[0-9]{2}\.[0-9]{2}(?:\s|/|$)").unwrap());
static DIGEST_PIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^sha256:[0-9a-f]{64}$").unwrap());
pub const CACHE_DIR: [&str; 2] = [".atlas", "policy"];
pub const CACHE_FILE: &str = "fleet-policy.json";
const MIGRATED: [&str; 4] = ["migrated", "validated", "steward-approved", "enforced"];

/// `PolicyError` (its `str()`).
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyError(pub String);

impl std::fmt::Display for PolicyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A `_load_source` failure: `PolicyUnavailable` (only an unavailable source
/// permits last-known-good cache use) or any other `PolicyError`.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceError {
    Unavailable(String),
    Invalid(String),
}

impl SourceError {
    pub fn message(&self) -> &str {
        match self {
            SourceError::Unavailable(m) | SourceError::Invalid(m) => m,
        }
    }
}

impl From<PolicyError> for SourceError {
    fn from(e: PolicyError) -> Self {
        SourceError::Invalid(e.0)
    }
}

const NOT_RFC3339: &str = "expected an RFC 3339 timestamp with a UTC offset";

/// `parse_instant(value)`; `Err` is the `ValueError` text.
pub fn parse_instant(value: &str) -> Result<Instant, String> {
    if !RFC3339.is_match(value) {
        return Err(NOT_RFC3339.into());
    }
    match pydt::fromisoformat(&value.to_uppercase().replace('Z', "+00:00"))? {
        PyDateTime::Aware(t) => Ok(t),
        PyDateTime::Naive(n) => Ok(n.and_utc().fixed_offset()),
    }
}

/// `parse_instant(value)` for any JSON value (a non-string fails).
pub fn parse_instant_value(value: &Value) -> Result<Instant, String> {
    match value {
        Value::String(s) => parse_instant(s),
        _ => Err(NOT_RFC3339.into()),
    }
}

/// `parse_now(value)`.
pub fn parse_now(value: Option<&str>) -> Result<Instant, PolicyError> {
    let Some(v) = value else {
        return Ok(pydt::now_utc());
    };
    parse_instant(v).map_err(|e| PolicyError(format!("bad --now value {}: {e}", py_repr_str(v))))
}

/// `datetime.isoformat()` of an instant.
pub fn isoformat(t: &Instant) -> String {
    pydt::isoformat(t)
}

fn wave3() -> Instant {
    parse_instant(WAVE3_ENFORCEMENT_AT).expect("WAVE3 constant parses")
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
    pub inventory_entry: Option<Obj>,
}

fn opt_str(v: &Option<String>) -> Value {
    v.as_ref().map(|s| json!(s)).unwrap_or(Value::Null)
}

fn truthy_obj(o: &Option<Obj>) -> Option<&Obj> {
    o.as_ref().filter(|e| !e.is_empty())
}

fn get<'a>(o: &'a Obj, key: &str) -> &'a Value {
    o.get(key).unwrap_or(&Value::Null)
}

impl PolicyState {
    pub fn new(binding: Option<Binding>) -> Self {
        PolicyState {
            binding,
            ..Default::default()
        }
    }

    /// `PolicyState.reconcile_inventory(inventory)`: keep fleet enrolment
    /// authoritative without rewriting the published policy.
    pub fn reconcile_inventory(&mut self, inventory: &Obj) {
        match &self.entry {
            None => {
                if get(inventory, "management_classification") == "managed"
                    && self.unknown_reason.as_deref().is_none_or(str::is_empty)
                {
                    self.unknown_reason = Some("enrolled managed store is missing from the fleet policy".into());
                }
                self.entry = Some(inventory.clone());
            }
            Some(entry) if !pyval::map_eq(entry, inventory) => {
                let contradicts = STORE_REQUIRED
                    .iter()
                    .any(|k| !pyval::eq(get(entry, k), get(inventory, k)));
                self.inventory_entry = Some(inventory.clone());
                if contradicts {
                    self.unknown_reason = Some("fleet policy contradicts the authoritative inventory".into());
                }
            }
            Some(_) => {}
        }
    }

    /// `PolicyState.classification`.
    pub fn classification(&self) -> Option<String> {
        truthy_obj(&self.inventory_entry)
            .or_else(|| truthy_obj(&self.entry))
            .map(|e| pyval::str_(get(e, "management_classification")))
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
        let classification = if truthy_obj(&self.entry).is_some() {
            opt_str(&self.classification())
        } else if self.unknown_reason.as_deref().is_some_and(|r| !r.is_empty()) {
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
    paths::expanduser("~")
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

/// `resolve_binding(flag, project)`.
pub fn resolve_binding(flag: Option<&str>, project: &Path) -> Option<Binding> {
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
    let unreadable = Binding {
        kind: "host".into(),
        source: paths::s(&host),
        digest: Some("unreadable-binding".into()),
    };
    match fs::symlink_metadata(&host) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(unreadable),
    }
    let data = trusted_file(&host, project)
        .ok()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|t| jsonutil::loads(&t).ok());
    let Some(Value::Object(data)) = data else {
        return Some(unreadable);
    };
    let source_ok = matches!(data.get("source"), Some(Value::String(s)) if !pyval::strip(s).is_empty());
    let digest_ok = match data.get("digest") {
        None => true,
        Some(Value::String(d)) => DIGEST_PIN.is_match(d),
        Some(_) => false,
    };
    if source_ok && digest_ok {
        return Some(Binding {
            kind: "host".into(),
            source: pyval::str_(get(&data, "source")),
            digest: data.get("digest").and_then(Value::as_str).map(String::from),
        });
    }
    Some(unreadable)
}

/// `_document_format(path)`.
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

/// `yaml.load(text, Loader=PolicyLoader)`: the safe loader without the
/// timestamp resolver, so timestamps keep their original spelling.
pub fn policy_yaml(text: &str) -> Result<Value, String> {
    let opts = crate::pyyaml::LoadOpts {
        timestamps: false,
        ..Default::default()
    };
    match crate::pyyaml::load(text, &opts) {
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
        policy_yaml(text)
    } else {
        jsonutil::loads(text).map_err(|e| e.to_string())
    }
    .map_err(|e| PolicyError(format!("policy source unparseable: {e}")))?;
    match doc {
        Value::Object(o) => Ok(o),
        _ => Err(PolicyError("policy document must be an object".into())),
    }
}

/// `str(e)` of an `OSError` raised while reading a policy source.
fn unavailable_kind(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::*;
    matches!(
        e.kind(),
        NotFound | TimedOut | ConnectionRefused | ConnectionReset | ConnectionAborted | BrokenPipe
    )
}

fn lower_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// `_load_source(source, project)` -> `(data, doc, fmt)`.
pub fn load_source(source: &str, project: Option<&Path>) -> Result<(Vec<u8>, Obj, String), SourceError> {
    let path: PathBuf = if source.starts_with("atlas://") {
        use crate::core::mesh_scope::{STATUS_OK, STATUS_UNMOUNTED, decode_path, discover, members};
        let resolve_err = |e: String| SourceError::Invalid(format!("cannot resolve {source}: {e}"));
        let ptr = crate::core::identity::parse_pointer(source).map_err(|e| resolve_err(e.to_string()))?;
        let in_store = decode_path(&ptr.in_store);
        let start = project
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        let mesh =
            discover(&crate::core::graph::GraphMeshDeps, &paths::s(&start)).map_err(|e| resolve_err(e.to_string()))?;
        let mut target = None;
        for member in members(&mesh) {
            if member.atlas_id != ptr.atlas_id {
                continue;
            }
            if member.status == STATUS_UNMOUNTED {
                return Err(SourceError::Unavailable(format!(
                    "{source}: store {} is not mounted",
                    ptr.atlas_id
                )));
            }
            if member.status != STATUS_OK {
                return Err(SourceError::Invalid("invalid or excluded fleet policy source".into()));
            }
            target = join_under(&member.root, &[&in_store]);
            if target.is_none() || in_store.is_empty() || has_symlink_component(&member.root, &[&in_store]) {
                return Err(SourceError::Invalid("unsafe fleet policy pointer".into()));
            }
            break;
        }
        target.ok_or_else(|| SourceError::Invalid(format!("{source}: store is not a mesh member")))?
    } else {
        paths::expanduser(source)
    };
    // Recall resolves the policy before filtering pages. A policy path must
    // never turn that metadata lookup into a read of evidence or its aliases.
    if [path.clone(), paths::resolve(&path)]
        .iter()
        .any(|p| lower_name(p).ends_with(".md") || lower_name(p).ends_with(".raw.blob"))
    {
        return Err(SourceError::Invalid(
            "fleet policy cannot be a store page or raw payload".into(),
        ));
    }
    let io_err = |e: std::io::Error| {
        let msg = jsonutil::oserror(&e, &path);
        if unavailable_kind(&e) {
            SourceError::Unavailable(format!("policy source unreadable: {msg}"))
        } else {
            SourceError::Invalid(format!("invalid policy source: {msg}"))
        }
    };
    // `os.stat`'s link count, which CPython also reads on Windows.
    let info = crate::fsx::stat(&path).map_err(io_err)?;
    if !info.file_type().is_file() || crate::fsx::MetadataExt::nlink(&info) != 1 {
        return Err(SourceError::Invalid(
            "fleet policy must be a regular file without hard links".into(),
        ));
    }
    let data = fs::read(&path).map_err(io_err)?;
    let fmt = document_format(&path);
    let doc = parse_document(&data, fmt)?;
    Ok((data, doc, fmt.to_string()))
}

/// `_load_document(source, project)`.
pub fn load_document(source: &str, project: Option<&Path>) -> Result<(Vec<u8>, Obj), SourceError> {
    load_source(source, project).map(|(d, o, _)| (d, o))
}

/// `_digest(data)`.
pub fn digest(data: &[u8]) -> String {
    format!("sha256:{}", crate::util::sha256_hex(data))
}

fn non_blank_str(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::String(s)) if !pyval::strip(s).is_empty())
}

fn str_in(v: Option<&Value>, list: &[&str]) -> bool {
    v.and_then(Value::as_str).is_some_and(|s| list.contains(&s))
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
    if let Some(issued) = doc.get("issued_at")
        && parse_instant_value(issued).is_err()
    {
        return Some("policy issued_at is not RFC 3339".into());
    }
    if doc.contains_key("issuer") && !non_blank_str(doc.get("issuer")) {
        return Some("policy issuer must be a non-empty string".into());
    }
    let Some(Value::Array(namespaces)) = doc.get("namespaces") else {
        return Some("policy namespaces must be a list".into());
    };
    for (i, ns) in namespaces.iter().enumerate() {
        let ok = ns.as_object().is_some_and(|o| {
            matches!(o.get("prefix"), Some(Value::String(p)) if !p.is_empty())
                && matches!(o.get("complete"), Some(Value::Bool(_)))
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
    if !matches!(rule.get("effective_from"), Some(Value::String(s)) if s == B18_NEW_STORE_EFFECTIVE_FROM) {
        return Some("policy new_store_rule.effective_from differs from the approved B18 date".into());
    }
    let Some(Value::Array(stores)) = doc.get("stores") else {
        return Some("policy stores must be a list".into());
    };
    for (i, s) in stores.iter().enumerate() {
        let Some(s) = s.as_object() else {
            return Some(format!("stores[{i}] must be an object"));
        };
        let miss: Vec<&str> = STORE_REQUIRED.iter().copied().filter(|k| get(s, k).is_null()).collect();
        if !miss.is_empty() {
            return Some(format!("stores[{i}] missing {}", miss.join(", ")));
        }
        if !str_in(s.get("management_classification"), &CLASSIFICATIONS) {
            return Some(format!("stores[{i}] management_classification is invalid"));
        }
        if !str_in(s.get("confidentiality_boundary"), &CONFIDENTIALITY_BOUNDARIES) {
            return Some(format!("stores[{i}] confidentiality_boundary is invalid"));
        }
        if !str_in(s.get("compliance_state"), &COMPLIANCE_STATES) {
            return Some(format!("stores[{i}] compliance_state is invalid"));
        }
        if !non_blank_str(s.get("store_key")) {
            return Some(format!("stores[{i}] store_key is invalid"));
        }
    }
    let Some(Value::Object(enforcement)) = doc.get("enforcement") else {
        return Some("policy enforcement.enforcement_at is required".into());
    };
    let Some(at) = enforcement.get("enforcement_at") else {
        return Some("policy enforcement.enforcement_at is required".into());
    };
    let Ok(instant) = parse_instant_value(at) else {
        return Some("policy enforcement.enforcement_at is not RFC 3339".into());
    };
    if instant != wave3() {
        return Some("policy enforcement.enforcement_at differs from the approved Wave 3 instant".into());
    }
    for (name, block) in [("enforcement", enforcement), ("new_store_rule", rule)] {
        if let Some(status) = block.get("status")
            && !str_in(Some(status), &["proposed", "published"])
        {
            return Some(format!("policy {name}.status must be proposed or published"));
        }
    }
    None
}

/// `_cache_project(project)`: the checkout that owns the cache, never a store.
fn cache_project(project: &Path) -> Result<PathBuf, PolicyError> {
    use crate::core::index_location::{external_project_root, is_store};
    let base = if is_store(project) {
        external_project_root(project).map_err(|e| PolicyError(e.to_string()))?
    } else {
        project.to_path_buf()
    };
    let mut cur = Some(base.as_path());
    while let Some(p) = cur {
        let probe = if p.as_os_str().is_empty() { Path::new(".") } else { p };
        if is_store(probe) {
            return Err(PolicyError("policy cache must be outside the store".into()));
        }
        cur = p.parent();
    }
    Ok(base)
}

static UNSAFE_ISSUER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9._-]").unwrap());

/// `_cache_issuer(issuer)`.
fn cache_issuer(issuer: &Value) -> String {
    let issuer = if pyval::truthy(issuer) {
        pyval::str_(issuer)
    } else {
        "unknown".into()
    };
    let safe = UNSAFE_ISSUER.replace_all(&issuer, "_").into_owned();
    if safe == "." || safe == ".." {
        safe.replace('.', "_")
    } else {
        safe
    }
}

/// `_cache_unsafe(project, *parts)`: the cache path crosses a symlink or leaves the project.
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
        paths::s(&paths::resolve(&paths::expanduser(source)))
    }
}

/// `_exclude_cache(project)`: keep the cache out of commits (local `info/exclude` only).
fn exclude_cache(project: &Path) {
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

/// `_freshness_path(project, source, digest)`: host-owned freshness state.
fn freshness_path(project: &Path, source: &str, digest: &str) -> Result<PathBuf, PolicyError> {
    let state_home = env_nonempty("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local").join("state"));
    if !state_home.is_absolute() {
        return Err(PolicyError("XDG_STATE_HOME must be absolute".into()));
    }
    let key_src = pyjson::dumps(&json!([paths::s(&paths::resolve(project)), source, digest]));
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

/// `_write_record(path, data)`: an atomic `json.dump` beside the target.
fn write_record(path: &Path, data: &Value) -> Result<(), String> {
    let parent = path.parent().unwrap_or(Path::new("/")).to_path_buf();
    fs::create_dir_all(&parent).map_err(|e| jsonutil::oserror(&e, &parent))?;
    let (mut f, tmp) =
        crate::core::meshfile::mkstemp(&parent, "tmp", "").map_err(|e| jsonutil::oserror(&e, &parent))?;
    let res = f
        .write_all(pyjson::dumps(data).as_bytes())
        .and_then(|_| f.flush())
        .map_err(|e| jsonutil::oserror(&e, &tmp))
        .and_then(|_| {
            drop(f);
            fs::rename(&tmp, path).map_err(|e| jsonutil::oserror(&e, &tmp))
        });
    let _ = fs::remove_file(&tmp);
    res
}

/// `_read_freshness(project, source, digest)`.
fn read_freshness(project: &Path, source: &str, digest: &str) -> Option<Instant> {
    let path = trusted_file(&freshness_path(project, source, digest).ok()?, project).ok()?;
    let text = String::from_utf8(fs::read(path).ok()?).ok()?;
    let data = jsonutil::loads(&text).ok()?;
    parse_instant(data.as_object()?.get("cached_at")?.as_str()?).ok()
}

/// `_write_cache(...)`: `None`, or a note when the cache could not be saved.
fn write_cache(
    project: &Path,
    doc: &Obj,
    data: &[u8],
    fmt: &str,
    now: &Instant,
    source: &str,
    pinned: bool,
) -> Option<String> {
    let base = match cache_project(project) {
        Ok(b) => b,
        Err(e) => return Some(format!("policy cache could not be saved: {e}")),
    };
    let issuer = cache_issuer(get(doc, "issuer"));
    let path = base
        .join(CACHE_DIR[0])
        .join(CACHE_DIR[1])
        .join(&issuer)
        .join(CACHE_FILE);
    if cache_unsafe(&base, &[&issuer, CACHE_FILE]) {
        return Some("policy cache path is unsafe".into());
    }
    match tracked_caches(&base) {
        Some(tracked) if !tracked.contains(&paths::s(&paths::resolve(&path))) => {}
        _ => return Some("policy cache must be untracked".into()),
    }
    exclude_cache(&base);
    let cached_at = pydt::utc_isoformat(now);
    let mut record = Obj::new();
    record.insert("cached_at".into(), json!(cached_at));
    record.insert("digest".into(), json!(digest(data)));
    record.insert("source".into(), json!(source));
    record.insert("format".into(), json!(fmt));
    record.insert("document".into(), json!(pydt::b64encode(data)));
    record.insert("policy".into(), Value::Object(doc.clone()));
    let res: Result<(), String> = (|| {
        write_record(&path, &Value::Object(record.clone()))?;
        if pinned {
            let fresh = freshness_path(project, source, &digest(data)).map_err(|e| e.0)?;
            write_record(&fresh, &json!({"cached_at": cached_at}))?;
        }
        Ok(())
    })();
    res.err().map(|e| format!("policy cache could not be saved: {e}"))
}

/// `_tracked_caches(project)`: cache files committed to the checkout (never
/// trusted), or `None` when that cannot be established.
fn tracked_caches(project: &Path) -> Option<std::collections::BTreeSet<String>> {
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
        // Not a git checkout: nothing can be committed.
        return Some(out);
    }
    let base = PathBuf::from(pyval::strip(&String::from_utf8_lossy(&top.stdout)));
    for rel in String::from_utf8_lossy(&proc.stdout).split('\0') {
        if !rel.is_empty() {
            out.insert(paths::s(&paths::resolve(&base.join(rel))));
        }
    }
    Some(out)
}

/// `_verified_cache(cache, pinned, require_header)`: the cached policy
/// re-derived from its stored bytes, or `None` when it cannot be authenticated.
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

/// `_read_caches(project)`.
fn read_caches(project: &Path) -> Vec<Obj> {
    let mut out = Vec::new();
    let Ok(project) = cache_project(project) else {
        return out;
    };
    let base = project.join(CACHE_DIR[0]).join(CACHE_DIR[1]);
    if cache_unsafe(&project, &[]) || !base.is_dir() {
        return out;
    }
    let Some(tracked) = tracked_caches(&project) else {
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
        if fs::symlink_metadata(&p).is_err() {
            continue;
        }
        if cache_unsafe(&project, &[&name, CACHE_FILE]) || tracked.contains(&paths::s(&paths::resolve(&p))) {
            continue;
        }
        let Some(text) = fs::read(&p).ok().and_then(|b| String::from_utf8(b).ok()) else {
            continue;
        };
        let Ok(Value::Object(data)) = jsonutil::loads(&text) else {
            continue;
        };
        if matches!(data.get("policy"), Some(Value::Object(_))) {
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
    if rows[1..].iter().any(|r| !pyval::map_eq(r, rows[0])) {
        return (None, Some("contradictory entries for this store".into()));
    }
    (Some(rows[0].clone()), None)
}

/// `_last_known_good(project, source, digest, now, require_header)`.
fn last_known_good(
    project: &Path,
    source: &str,
    digest: Option<&str>,
    now: &Instant,
    require_header: bool,
) -> Option<Obj> {
    let digest = digest.filter(|d| !d.is_empty())?;
    let cached_at = read_freshness(project, source, digest)?;
    let age = now.signed_duration_since(cached_at);
    if !(Duration::zero() <= age && age <= Duration::days(CACHE_MAX_AGE_DAYS)) {
        return None;
    }
    for cache in read_caches(project) {
        if !matches!(cache.get("source"), Some(Value::String(s)) if s == source) {
            continue;
        }
        match parse_instant_value(get(&cache, "cached_at")) {
            Ok(t) if t == cached_at => {}
            _ => continue,
        }
        if let Some(verified) = verified_cache(&cache, Some(digest), require_header) {
            return Some(verified);
        }
    }
    None
}

/// `load_state(store_key, flag, project, now, require_header=, write_cache=)`:
/// dry runs, recall and injected CLI clocks pass `write_cache=false`.
pub fn load_state(
    store_key: &str,
    flag: Option<&str>,
    project: &Path,
    now: &Instant,
    require_header: bool,
    write_cache_enabled: bool,
) -> PolicyState {
    let binding = resolve_binding(flag, project);
    let mut state = PolicyState::new(binding.clone());
    let Some(binding) = binding else {
        // Product default unless a cached policy declares a complete namespace for this id.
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
        return state;
    }
    let source = cache_source(&binding.source);
    let pinned = binding.digest.as_deref().filter(|d| !d.is_empty());
    let live: Result<(Vec<u8>, Obj, String), SourceError> = (|| {
        let (data, doc, fmt) = load_source(&binding.source, Some(project))?;
        let dg = digest(&data);
        if let Some(problem) = validate_document(&doc, require_header) {
            return Err(SourceError::Invalid(problem));
        }
        if let Some(bd) = pinned
            && bd != dg
        {
            return Err(SourceError::Invalid("policy digest does not match the binding".into()));
        }
        Ok((data, doc, fmt))
    })();
    let mut fresh: Option<(Vec<u8>, String)> = None;
    match live {
        Ok((data, doc, fmt)) => {
            state.digest = Some(digest(&data));
            state.policy = Some(doc);
            state.source = Some("live".into());
            fresh = Some((data, fmt));
        }
        Err(SourceError::Unavailable(e)) => {
            state.notes.push(e.clone());
            let Some(cached) = last_known_good(project, &source, pinned, now, require_header) else {
                state.unknown_reason = Some(format!(
                    "policy unavailable ({e}) and no last-known-good cache within {CACHE_MAX_AGE_DAYS} days"
                ));
                return state;
            };
            state.policy = Some(cached);
            state.digest = binding.digest.clone();
            state.source = Some("cache".into());
        }
        Err(SourceError::Invalid(e)) => {
            state.unknown_reason = Some(format!("policy unavailable ({e})"));
            return state;
        }
    }
    let policy = state.policy.clone().unwrap_or_default();
    let (ent, contradiction) = entry(&policy, store_key);
    state.complete_namespace = namespace_complete(&policy, store_key);
    if let Some(c) = contradiction {
        state.unknown_reason = Some(c);
        return state;
    }
    if let Some((data, fmt)) = fresh
        && write_cache_enabled
        && let Some(note) = write_cache(project, &policy, &data, &fmt, now, &source, pinned.is_some())
    {
        state.notes.push(note);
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

/// `_last_enabled_jdex(root)`: the pre-disable settings, even after the
/// downgrade has been committed.
fn last_enabled_jdex(root: &Path) -> Result<Option<Obj>, GitError> {
    if gitcmd::head_commit(root).is_none() {
        return Ok(None);
    }
    let contracts = ["CONTRACT.json", "SCHEMA.json"];
    let revisions = gitcmd::out(
        root,
        &[
            "log",
            "--first-parent",
            "--format=%H",
            "-G",
            "\"(jdex|enabled)\"",
            "--",
            contracts[0],
            contracts[1],
        ],
        true,
    )?;
    for revision in revisions.lines() {
        for name in contracts {
            let content = gitcmd::out(root, &["show", &format!("{revision}:{name}")], false)?;
            if content.is_empty() {
                continue;
            }
            let Ok(doc) = jsonutil::loads(&content) else {
                continue;
            };
            let previous = effective(doc.as_object()).jdex;
            if previous.get("enabled") == Some(&Value::Bool(true)) {
                return Ok(Some(previous));
            }
        }
    }
    Ok(None)
}

/// `Path(text).stem`.
fn path_stem(text: &str) -> String {
    let name = Path::new(text)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => name[..i].to_string(),
        _ => name,
    }
}

fn str_or_none(v: Option<&Value>) -> String {
    pyval::str_(v.unwrap_or(&Value::Null))
}

/// `migration_evidence(root, schema, state)`: reasons the store counts as
/// previously migrated (rolled-back migrations excluded).
pub fn migration_evidence(root: &Path, schema: Option<&Obj>, state: Option<&mut PolicyState>) -> Vec<String> {
    let mut reasons = Vec::new();
    let entry: Obj = state
        .as_deref()
        .and_then(|s| truthy_obj(&s.entry).cloned())
        .unwrap_or_default();
    let key = schema
        .and_then(|s| s.get("atlas_id"))
        .filter(|v| pyval::truthy(v))
        .or_else(|| entry.get("store_key").filter(|v| pyval::truthy(v)))
        .map(pyval::str_)
        .unwrap_or_default();
    let rolled_back = validated_rollbacks(root, &key);
    if pyval::truthy_opt(effective(schema).jdex.get("migrated_at")) {
        reasons.push("capabilities.jdex.migrated_at".into());
    }
    let mig = root.join(".atlas").join("jdex-migration");
    let mig_rel = ".atlas/jdex-migration";
    if !has_symlink_component(root, &[mig_rel]) && mig.is_dir() {
        let mut names: Vec<String> = fs::read_dir(&mig)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        for name in &names {
            let rel = format!("{mig_rel}/{name}");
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
    if let Some(red) = &red {
        for e in red.entries.iter().filter_map(Value::as_object) {
            if e.get("reason").and_then(Value::as_str) == Some("jdex-migration")
                && !rolled_back.contains(&str_or_none(e.get("migration_id")))
            {
                reasons.push("redirects with reason jdex-migration".into());
                break;
            }
        }
    }
    let previous = match last_enabled_jdex(root) {
        Ok(p) => p,
        Err(_) => {
            reasons.push("could not verify JDex downgrade history".into());
            None
        }
    };
    if let Some(previous) = previous.filter(|p| !p.is_empty()) {
        let receipt = previous
            .get("migration_receipt")
            .filter(|v| pyval::truthy(v))
            .map(pyval::str_)
            .unwrap_or_default();
        if !rolled_back.contains(&path_stem(&receipt)) {
            let registry = str_or_none(previous.get("registry"));
            if let Some(path) = join_under(root, &[&registry])
                && (has_symlink_component(root, &[&registry]) || path.is_file())
            {
                reasons.push("retained JDex registry after disablement".into());
            }
            if let Some(red) = &red
                && red.active().iter().any(|e| {
                    !rolled_back.contains(&str_or_none(e.get("migration_id")))
                        && ["from", "to"].iter().any(|f| ADDRESS.is_match(&str_or_none(e.get(*f))))
                })
            {
                reasons.push("retained JDex address redirects after disablement".into());
            }
        }
    }
    let inventory = state.as_deref().and_then(|s| s.inventory_entry.clone());
    for row in [Some(&entry), inventory.as_ref()].into_iter().flatten() {
        if row.is_empty() || !str_in(row.get("compliance_state"), &MIGRATED) {
            continue;
        }
        if !matches!(row.get("migration_id"), Some(Value::String(m)) if rolled_back.contains(m)) {
            reasons.push(format!(
                "policy compliance_state {}",
                pyval::str_(get(row, "compliance_state"))
            ));
        }
    }
    if let Some(state) = state
        && reasons.is_empty()
        && str_in(entry.get("compliance_state"), &MIGRATED)
    {
        // Only explicitly bound assertions can be superseded by a compensating commit.
        let mut superseded = entry.clone();
        superseded.insert("compliance_state".into(), json!("backed-up"));
        state.entry = Some(superseded);
    }
    reasons
}

/// `date.fromisoformat` of a strict `YYYY-MM-DD` string.
fn iso_date(value: &str) -> Option<NaiveDate> {
    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
    (1..=9999).contains(&date.year()).then_some(date)
}

/// `parse_instant(value).astimezone(ZoneInfo("Europe/Madrid")).date()`.
fn madrid_date(value: &Value) -> Option<NaiveDate> {
    let instant = parse_instant_value(value).ok()?;
    let utc = instant.naive_utc();
    if !(1..=9999).contains(&utc.year()) {
        return None;
    }
    let offset = madrid::utc_offset(utc.and_utc().timestamp(), utc.year())?;
    let local = utc.checked_add_signed(Duration::seconds(offset))?;
    (1..=9999).contains(&local.year()).then(|| local.date())
}

/// `is_new_store(entry, policy, inventory=)`: B18 is a calendar day; Wave 3's
/// Madrid calendar applies to instants.
pub fn is_new_store(entry: Option<&Obj>, _policy: Option<&Obj>, inventory: Option<&Obj>) -> Result<bool, PolicyError> {
    let mut dates = std::collections::BTreeSet::new();
    for row in [entry, inventory].into_iter().flatten() {
        if row.is_empty() {
            continue;
        }
        for name in ["provisioned_at", "provisioned_on"] {
            let Some(value) = row.get(name) else {
                continue;
            };
            let date = match value {
                Value::String(s) if DATE_ONLY.is_match(s) => iso_date(s),
                _ => madrid_date(value),
            };
            match date {
                Some(d) => {
                    dates.insert(d);
                }
                None => {
                    return Err(PolicyError(
                        "invalid managed-store provisioning date or calendar".into(),
                    ));
                }
            }
        }
    }
    if dates.len() != 1 {
        return Err(PolicyError(
            "missing or contradictory managed-store provisioning date".into(),
        ));
    }
    let b18 = NaiveDate::parse_from_str(B18_NEW_STORE_EFFECTIVE_FROM, "%Y-%m-%d").expect("B18 constant parses");
    Ok(dates.into_iter().next().is_some_and(|d| d >= b18))
}

/// `enforcement_instant(policy)`: always the approved Wave 3 instant.
pub fn enforcement_instant(_policy: Option<&Obj>) -> Instant {
    wave3()
}

/// `decide(root, schema, state, now, store_key=, fleet_compliance=)`: at most
/// one JDEX-* policy finding, evaluated REGRESSION -> REQUIRED ->
/// POLICY-UNKNOWN -> PENDING.
pub fn decide(
    root: &Path,
    schema: Option<&Obj>,
    state: &mut PolicyState,
    now: &Instant,
    store_key: Option<&str>,
    fleet_compliance: bool,
) -> Option<Obj> {
    let path = "CONTRACT.json";
    let jdex_on = effective(schema).jdex.get("enabled") == Some(&Value::Bool(true));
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
    let enforcement_at = enforcement_instant(state.policy.as_ref());
    if !jdex_on && state.classification().as_deref() == Some("managed") {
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
        match is_new_store(
            state.entry.as_ref(),
            state.policy.as_ref(),
            state.inventory_entry.as_ref(),
        ) {
            Ok(true) => {
                return Some(f(
                    "JDEX-REQUIRED",
                    "critical",
                    format!(
                        "managed store provisioned on or after {B18_NEW_STORE_EFFECTIVE_FROM} requires JDex immediately (B18)"
                    ),
                    None,
                ));
            }
            Ok(false) => {}
            Err(e) => state.unknown_reason = Some(e.0),
        }
    }
    if let Some(reason) = state.unknown_reason.as_deref().filter(|r| !r.is_empty()) {
        let msg = format!("managed status cannot be established: {reason}");
        if fleet_compliance {
            return Some(f("JDEX-POLICY-UNKNOWN", "critical", msg, None));
        }
        return Some(f("JDEX-POLICY-UNKNOWN", "warning", msg, Some(false)));
    }
    if jdex_on || state.classification().as_deref() != Some("managed") {
        return None;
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
pub fn utc_midnight(d: NaiveDate) -> Instant {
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
            "policy_version": "1", "issued_at": "2027-01-01T00:00:00Z", "issuer": "fleet",
            "namespaces": [{"prefix": "epam/", "complete": true}],
            "enforcement": {"enforcement_at": "2027-06-01T00:00:00+02:00", "status": "published"},
            "new_store_rule": {"effective_from": "2027-02-12"},
            "stores": [{"store_key": "epam/a", "steward": "x", "management_classification": "managed",
                        "confidentiality_boundary": "internal", "migration_wave": 1, "compliance_state": "planned"}]
        })
        .as_object()
        .unwrap()
        .clone()
    }

    // Expected strings are Python `fleet_policy` outputs for the same inputs.
    #[test]
    fn parse_now_messages() {
        assert_eq!(
            isoformat(&parse_now(Some("2027-01-02t03:04:05.5z")).unwrap()),
            "2027-01-02T03:04:05.500000+00:00"
        );
        let rfc = "expected an RFC 3339 timestamp with a UTC offset";
        assert_eq!(
            parse_now(Some("2027-01-02")).unwrap_err().0,
            format!("bad --now value '2027-01-02': {rfc}")
        );
        assert_eq!(
            parse_now(Some("2027-01-02T03:04:05")).unwrap_err().0,
            format!("bad --now value '2027-01-02T03:04:05': {rfc}")
        );
        assert_eq!(parse_now(Some("")).unwrap_err().0, format!("bad --now value '': {rfc}"));
        assert_eq!(
            parse_now(Some("2027-02-30T00:00:00Z")).unwrap_err().0,
            "bad --now value '2027-02-30T00:00:00Z': day is out of range for month"
        );
        assert_eq!(parse_instant(" 2027-01-02T00:00:00Z").unwrap_err(), rfc);
    }

    #[test]
    fn validate_document_rules() {
        let mut p = policy();
        assert_eq!(validate_document(&p, true), None);
        p.remove("issuer");
        assert_eq!(validate_document(&p, true).unwrap(), "policy document missing issuer");
        assert_eq!(validate_document(&p, false), None);
        p.insert("stores".into(), json!([{"store_key": "k", "steward": null}]));
        assert_eq!(
            validate_document(&p, false).unwrap(),
            "stores[0] missing steward, management_classification, confidentiality_boundary, migration_wave, compliance_state"
        );
        let cases: [(&str, Value, &str); 9] = [
            ("issued_at", json!("2027-01-01"), "policy issued_at is not RFC 3339"),
            ("issuer", json!("  "), "policy issuer must be a non-empty string"),
            (
                "namespaces",
                json!([{"prefix": "a/"}]),
                "namespaces[0] must be an object with a string prefix and a boolean complete",
            ),
            (
                "new_store_rule",
                json!({"effective_from": "2027-02-13"}),
                "policy new_store_rule.effective_from differs from the approved B18 date",
            ),
            (
                "enforcement",
                json!({"enforcement_at": "soon"}),
                "policy enforcement.enforcement_at is not RFC 3339",
            ),
            (
                "enforcement",
                json!({"enforcement_at": "2027-05-31T22:00:00Z", "status": "scheduled"}),
                "policy enforcement.status must be proposed or published",
            ),
            (
                "enforcement",
                json!({"enforcement_at": "2027-06-01T00:00:00Z"}),
                "policy enforcement.enforcement_at differs from the approved Wave 3 instant",
            ),
            (
                "enforcement",
                json!([]),
                "policy enforcement.enforcement_at is required",
            ),
            (
                "new_store_rule",
                json!({"effective_from": "2027-02-12", "status": 1}),
                "policy new_store_rule.status must be proposed or published",
            ),
        ];
        for (key, value, expected) in cases {
            let mut p = policy();
            p.insert(key.into(), value);
            assert_eq!(validate_document(&p, true).as_deref(), Some(expected), "{key}");
        }
        let mut p = policy();
        p["stores"][0]["compliance_state"] = json!("done");
        assert_eq!(
            validate_document(&p, true).unwrap(),
            "stores[0] compliance_state is invalid"
        );
        p["stores"][0]["compliance_state"] = json!("planned");
        p["stores"][0]["store_key"] = json!(" ");
        assert_eq!(validate_document(&p, true).unwrap(), "stores[0] store_key is invalid");
    }

    #[test]
    fn new_store_dates_use_the_madrid_calendar() {
        let row = |v: Value| json!({"provisioned_at": v}).as_object().unwrap().clone();
        // 2027-02-11T23:30Z is already 2027-02-12 in Madrid (CET, +01:00).
        assert_eq!(
            is_new_store(Some(&row(json!("2027-02-11T23:30:00Z"))), None, None),
            Ok(true)
        );
        assert_eq!(
            is_new_store(Some(&row(json!("2027-02-11T22:30:00Z"))), None, None),
            Ok(false)
        );
        assert_eq!(is_new_store(Some(&row(json!("2027-02-12"))), None, None), Ok(true));
        // Summer time (CEST, +02:00) and the footer rule after the last transition.
        assert_eq!(
            madrid_date(&json!("2027-07-01T22:30:00Z")),
            NaiveDate::from_ymd_opt(2027, 7, 2)
        );
        assert_eq!(
            madrid_date(&json!("2090-07-01T22:30:00Z")),
            NaiveDate::from_ymd_opt(2090, 7, 2)
        );
        assert_eq!(
            madrid_date(&json!("2090-12-01T22:30:00Z")),
            NaiveDate::from_ymd_opt(2090, 12, 1)
        );
        let calendar = Err(PolicyError(
            "invalid managed-store provisioning date or calendar".into(),
        ));
        assert_eq!(is_new_store(Some(&row(json!("2027-02-30"))), None, None), calendar);
        assert_eq!(is_new_store(Some(&row(json!(20270212))), None, None), calendar);
        assert_eq!(is_new_store(Some(&row(json!("0000-01-01"))), None, None), calendar);
        assert_eq!(
            is_new_store(Some(&row(json!("9999-12-31T23:30:00Z"))), None, None),
            calendar
        );
        let missing = Err(PolicyError(
            "missing or contradictory managed-store provisioning date".into(),
        ));
        assert_eq!(is_new_store(None, None, None), missing);
        let inv = json!({"provisioned_on": "2027-02-13"}).as_object().unwrap().clone();
        assert_eq!(is_new_store(Some(&row(json!("2027-02-12"))), None, Some(&inv)), missing);
    }

    #[test]
    fn reconcile_inventory_keeps_enrolment_authoritative() {
        let p = policy();
        let inv = entry(&p, "epam/a").0.unwrap();
        let mut state = PolicyState::default();
        state.reconcile_inventory(&inv);
        assert_eq!(
            state.unknown_reason.as_deref(),
            Some("enrolled managed store is missing from the fleet policy")
        );
        let mut state = PolicyState {
            entry: Some(inv.clone()),
            ..Default::default()
        };
        let mut changed = inv.clone();
        changed.insert("note".into(), json!("x"));
        state.reconcile_inventory(&changed);
        assert_eq!(state.unknown_reason, None);
        assert_eq!(state.inventory_entry.as_ref(), Some(&changed));
        changed.insert("management_classification".into(), json!("unmanaged"));
        state.reconcile_inventory(&changed);
        assert_eq!(state.classification().as_deref(), Some("unmanaged"));
        assert_eq!(
            state.unknown_reason.as_deref(),
            Some("fleet policy contradicts the authoritative inventory")
        );
    }

    #[test]
    fn decide_table() {
        let dir = pyval::test_dir("fleet-decide");
        let p = policy();
        let mut state = PolicyState {
            binding: Some(Binding {
                kind: "flag".into(),
                source: "x".into(),
                digest: None,
            }),
            entry: entry(&p, "epam/a").0,
            policy: Some(p),
            ..Default::default()
        };
        let before = parse_instant("2027-03-01T00:00:00Z").unwrap();
        let f = decide(&dir, None, &mut state.clone(), &before, Some("epam/a"), false).unwrap();
        assert_eq!(f["code"], "JDEX-POLICY-UNKNOWN");
        assert_eq!(
            f["msg"],
            "managed status cannot be established: missing or contradictory managed-store provisioning date"
        );
        state
            .entry
            .as_mut()
            .unwrap()
            .insert("provisioned_on".into(), json!("2027-01-01"));
        let f = decide(&dir, None, &mut state.clone(), &before, Some("epam/a"), false).unwrap();
        assert_eq!(f["code"], "JDEX-MIGRATION-PENDING");
        assert_eq!(
            f["msg"],
            "managed store has not migrated to JDex; enforcement at 2027-06-01T00:00:00+02:00"
        );
        let after = parse_instant("2027-05-31T22:00:00Z").unwrap();
        assert_eq!(
            decide(&dir, None, &mut state.clone(), &after, Some("epam/a"), false).unwrap()["code"],
            "JDEX-REQUIRED"
        );
        state
            .entry
            .as_mut()
            .unwrap()
            .insert("provisioned_on".into(), json!("2027-02-12"));
        assert_eq!(
            decide(&dir, None, &mut state.clone(), &before, Some("epam/a"), false).unwrap()["msg"],
            "managed store provisioned on or after 2027-02-12 requires JDex immediately (B18)"
        );
        state
            .entry
            .as_mut()
            .unwrap()
            .insert("compliance_state".into(), json!("migrated"));
        assert_eq!(
            decide(&dir, None, &mut state.clone(), &before, Some("epam/a"), false).unwrap()["msg"],
            "JDex disabled despite migration evidence (policy compliance_state migrated)"
        );
        assert!(namespace_complete(state.policy.as_ref().unwrap(), "epam/b"));
        let blk = state.block().unwrap();
        assert_eq!(blk["classification"], "managed");
        assert_eq!(blk["enforcement_status"], "published");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn policy_hard_linked_to_a_raw_payload_is_refused() {
        // `policy.json` passes the name check: only the link count, on every platform, refuses it.
        let dir = pyval::test_dir("fleet-raw-alias");
        let blob = dir.join("evidence.raw.blob");
        fs::write(&blob, "{}").unwrap();
        let alias = dir.join("policy.json");
        fs::hard_link(&blob, &alias).unwrap();
        assert_eq!(
            load_source(&paths::s(&alias), Some(&dir)).unwrap_err(),
            SourceError::Invalid("fleet policy must be a regular file without hard links".into())
        );
    }

    #[test]
    fn binding_and_load_errors() {
        let dir = pyval::test_dir("fleet-binding");
        let page = dir.join("policy.md");
        fs::write(&page, "{}").unwrap();
        assert_eq!(
            load_source(&paths::s(&page), Some(&dir)).unwrap_err(),
            SourceError::Invalid("fleet policy cannot be a store page or raw payload".into())
        );
        let missing = dir.join("missing.json");
        assert_eq!(
            load_source(&paths::s(&missing), Some(&dir)).unwrap_err(),
            SourceError::Unavailable(format!(
                "policy source unreadable: [Errno 2] No such file or directory: {}",
                py_repr_str(&paths::s(&missing))
            ))
        );
        let doc = dir.join("p.json");
        fs::write(&doc, "{}").unwrap();
        fs::hard_link(&doc, dir.join("q.json")).unwrap();
        assert_eq!(
            load_source(&paths::s(&doc), Some(&dir)).unwrap_err(),
            SourceError::Invalid("fleet policy must be a regular file without hard links".into())
        );
        let yaml = dir.join("p.yaml");
        fs::write(&yaml, "issued_at: 2027-01-01T00:00:00Z\nlist: [1]\n").unwrap();
        let (_, parsed, fmt) = load_source(&paths::s(&yaml), Some(&dir)).unwrap();
        assert_eq!(fmt, "yaml");
        assert_eq!(parsed["issued_at"], "2027-01-01T00:00:00Z");
        assert_eq!(cache_issuer(&json!("..")), "__");
        assert_eq!(cache_issuer(&json!("a b/c")), "a_b_c");
        assert_eq!(cache_issuer(&Value::Null), "unknown");
        assert_eq!(path_stem("a/01ABC.json"), "01ABC");
        assert_eq!(path_stem(""), "");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

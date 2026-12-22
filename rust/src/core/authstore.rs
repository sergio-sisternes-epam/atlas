//! Port of `scripts/atlas_cli/core/authstore.py`.
//! User-level auth catalogue. Host/backend only — never persist tokens.

use serde_json::{Map, Value, json};
use std::path::PathBuf;

use super::meshfile::{py_eq, truthy};

pub const AUTH_NAME: &str = "auth.json";

/// `ValueError` (bad document) or `OSError` (unreadable / unwritable file).
#[derive(Debug, Clone, PartialEq)]
pub struct AuthStoreError {
    pub msg: String,
    /// True for Python `ValueError` (incl. JSON decode errors), false for `OSError`.
    pub value_error: bool,
}

impl std::fmt::Display for AuthStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

fn value_error(msg: impl Into<String>) -> AuthStoreError {
    AuthStoreError {
        msg: msg.into(),
        value_error: true,
    }
}

pub fn auth_path() -> PathBuf {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty());
    let base = match xdg {
        Some(x) => PathBuf::from(x),
        None => super::paths::expanduser("~").join(".config"),
    };
    base.join("atlas").join(AUTH_NAME)
}

pub fn load() -> Result<Value, AuthStoreError> {
    let fp = auth_path();
    if !fp.is_file() {
        return Ok(json!({"version": 1, "hosts": []}));
    }
    let text = std::fs::read_to_string(&fp).map_err(|e| AuthStoreError {
        msg: super::jsonutil::oserror(&e, &fp),
        value_error: e.kind() == std::io::ErrorKind::InvalidData,
    })?;
    let data = super::jsonutil::loads(&text).map_err(|e| value_error(e.0))?;
    let ok_version = data
        .as_object()
        .map(|m| py_eq(m.get("version"), &json!(1)))
        .unwrap_or(false);
    if !ok_version {
        return Err(value_error("auth.json version must be 1"));
    }
    let Some(hosts) = data.get("hosts").and_then(Value::as_array) else {
        return Err(value_error("auth.json hosts must be a list"));
    };
    for row in hosts {
        if let Some(r) = row.as_object()
            && ["token", "pat", "password", "secret"]
                .iter()
                .any(|k| r.contains_key(*k))
        {
            return Err(value_error("auth.json must not contain token fields"));
        }
    }
    Ok(data)
}

pub fn save(doc: &Value) -> std::io::Result<PathBuf> {
    let fp = auth_path();
    if let Some(parent) = fp.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&fp, crate::pyjson::dumps2(doc) + "\n")?;
    Ok(fp)
}

fn get<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    row.as_object().and_then(|m| m.get(key))
}

fn eq_opt_str(v: Option<&Value>, s: Option<&str>) -> bool {
    match (v, s) {
        (None | Some(Value::Null), None) => true,
        (Some(Value::String(a)), Some(b)) => a == b,
        _ => false,
    }
}

fn io_err(e: std::io::Error) -> AuthStoreError {
    AuthStoreError {
        msg: e.to_string(),
        value_error: false,
    }
}

pub fn upsert_host(host: &str, backend: &str, ssh: bool, org: Option<&str>) -> Result<PathBuf, AuthStoreError> {
    let mut doc = load()?;
    let hosts: Vec<Value> = doc["hosts"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|h| !(eq_opt_str(get(h, "host"), Some(host)) && eq_opt_str(get(h, "org"), org)))
        .collect();
    let mut row = Map::new();
    row.insert("host".into(), json!(host));
    row.insert("backend".into(), json!(backend));
    row.insert("ssh".into(), json!(ssh));
    if let Some(o) = org.filter(|o| !o.is_empty()) {
        row.insert("org".into(), json!(o));
    }
    let mut hosts = hosts;
    hosts.push(Value::Object(row));
    doc["hosts"] = Value::Array(hosts);
    save(&doc).map_err(io_err)
}

/// Org-specific row wins over host-only row.
pub fn lookup(host: &str, org: Option<&str>) -> Option<Value> {
    let doc = match load() {
        Ok(d) => d,
        Err(e) if e.value_error => return None,
        Err(_) => return None,
    };
    let mut host_hit = None;
    let mut org_hit = None;
    let rows = doc.get("hosts").and_then(Value::as_array).cloned().unwrap_or_default();
    for row in rows {
        if !eq_opt_str(get(&row, "host"), Some(host)) {
            continue;
        }
        let org_given = org.is_some_and(|o| !o.is_empty());
        if org_given && eq_opt_str(get(&row, "org"), org) {
            org_hit = Some(row);
        } else if !get(&row, "org").is_some_and(truthy) {
            host_hit = Some(row);
        }
    }
    org_hit.or(host_hit)
}

pub fn remove_host(host: &str, org: Option<&str>) -> Result<bool, AuthStoreError> {
    let mut doc = load()?;
    let hosts = doc["hosts"].as_array().cloned().unwrap_or_default();
    let before = hosts.len();
    let kept: Vec<Value> = hosts
        .into_iter()
        .filter(|h| !(eq_opt_str(get(h, "host"), Some(host)) && (org.is_none() || eq_opt_str(get(h, "org"), org))))
        .collect();
    let after = kept.len();
    doc["hosts"] = Value::Array(kept);
    save(&doc).map_err(io_err)?;
    Ok(after < before)
}

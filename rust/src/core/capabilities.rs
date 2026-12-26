//! Port of `scripts/atlas_cli/core/capabilities.py`: contract 0.14.0
//! capabilities (raw, jdex) and the shipped locked contract.

use crate::core::pyval;
use crate::core::recall_config::validate_against;
use crate::core::schema::{CAPABILITY_RELEASE, skill_root};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub type Obj = Map<String, Value>;

pub const CONTRACT_VERSION: &str = "0.14.0";
pub const CONTRACT_REVISION: &str = "ws1-r2";
pub const RULES_VERSION: &str = CONTRACT_VERSION;
pub const ACCEPTED_RELEASES: [&str; 2] = ["0.13.0", CAPABILITY_RELEASE];

pub const WAVE3_ENFORCEMENT_AT: &str = "2027-06-01T00:00:00+02:00";
pub const B18_NEW_STORE_EFFECTIVE_FROM: &str = "2027-02-12";

pub const RAW_ENVELOPE_SUFFIX: &str = ".raw.md";
pub const RAW_PAYLOAD_SUFFIX: &str = ".raw.blob";
pub const RAW_GITATTRIBUTES: [&str; 2] = [
    "*.raw.md   -filter -text",
    "*.raw.blob filter=lfs diff=lfs merge=lfs -text",
];

/// New compile warnings that never change the exit code.
pub const NON_BLOCKING_CODES: [&str; 6] = [
    "JDEX-MIGRATION-PENDING",
    "JDEX-POLICY-UNKNOWN",
    "RAW-ORPHAN",
    "SELECTOR-OVERLAP",
    "REDIRECT-CHAIN",
    "JDEX-RULE",
];

pub fn raw_defaults() -> Obj {
    json!({
        "enabled": false,
        "inline_max_bytes": 262144,
        "frontmatter_max_bytes": 16384,
        "approval_threshold_bytes": 104857600,
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

pub fn jdex_defaults() -> Obj {
    json!({
        "enabled": false,
        "profile": "0.1.1",
        "registry": "00 System/00.00 JDex/jdex.md",
        "inbox_stale_days": 7,
        "redirects": ".atlas/redirects.yaml",
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

/// The shipped contract file; `None` for an installed binary, which uses the bundled copy.
pub fn contract_path() -> Option<PathBuf> {
    skill_root().map(|root| {
        root.join("references")
            .join("contracts")
            .join(CONTRACT_VERSION)
            .join("CONTRACT.json")
    })
}

/// The shipped contract 0.14.0 document (empty when missing). Cached.
pub fn locked_contract() -> &'static Obj {
    static CACHE: OnceLock<Obj> = OnceLock::new();
    CACHE.get_or_init(|| {
        let text = match contract_path() {
            Some(path) => match std::fs::read_to_string(path) {
                Ok(text) => text,
                Err(_) => return Obj::new(),
            },
            None => crate::core::bundled::LOCKED_CONTRACT.to_string(),
        };
        match crate::core::jsonutil::loads(&text) {
            Ok(Value::Object(m)) => m,
            _ => Obj::new(),
        }
    })
}

/// Every RAW-*, SELECTOR-*, REDIRECT-*, LINK-*, JDEX-* code in the locked contract.
pub fn contract_codes() -> BTreeSet<String> {
    let mut codes = BTreeSet::new();
    let Some(diags) = locked_contract().get("diagnostics").and_then(Value::as_object) else {
        return codes;
    };
    for key in ["jdex_policy", "raw", "redirects"] {
        for row in diags.get(key).and_then(Value::as_array).into_iter().flatten() {
            if let Some(code) = row.as_object().and_then(|r| r.get("code"))
                && pyval::truthy(code)
            {
                codes.insert(pyval::str_(code));
            }
        }
    }
    if let Some(code) = diags
        .get("jdex_rules")
        .and_then(Value::as_object)
        .and_then(|r| r.get("code"))
        && pyval::truthy(code)
    {
        codes.insert(pyval::str_(code));
    }
    codes
}

/// CONTRACT finding shape: `id` duplicates `code` for 0.14.1 consumers.
pub fn finding(
    code: &str,
    severity: &str,
    path: &str,
    msg: &str,
    store_key: Option<&str>,
    blocking: Option<bool>,
    extra: Obj,
) -> Obj {
    let blocking = blocking.unwrap_or(severity == "critical");
    let mut out = Obj::new();
    out.insert("id".into(), json!(code));
    out.insert("code".into(), json!(code));
    out.insert("severity".into(), json!(severity));
    out.insert("blocking".into(), json!(blocking));
    out.insert("path".into(), json!(path));
    out.insert("msg".into(), json!(msg));
    if let Some(sk) = store_key {
        out.insert("store_key".into(), json!(sk));
    }
    for (k, v) in extra {
        out.insert(k, v);
    }
    out
}

pub fn has_capabilities(schema: Option<&Obj>) -> bool {
    schema.is_some_and(|s| s.contains_key("capabilities"))
}

/// Effective raw/jdex values: absent block or key means disabled with defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct Effective {
    pub raw: Obj,
    pub jdex: Obj,
}

impl Effective {
    pub fn to_value(&self) -> Value {
        json!({"raw": self.raw, "jdex": self.jdex})
    }
}

pub fn effective(schema: Option<&Obj>) -> Effective {
    let empty = Obj::new();
    let caps = schema
        .and_then(|s| s.get("capabilities"))
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut raw = raw_defaults();
    let mut jdex = jdex_defaults();
    if let Some(Value::Object(r)) = caps.get("raw") {
        for (k, v) in r {
            raw.insert(k.clone(), v.clone());
        }
    }
    if let Some(Value::Object(j)) = caps.get("jdex") {
        for (k, v) in j {
            jdex.insert(k.clone(), v.clone());
        }
    }
    let raw_on = raw.get("enabled") == Some(&Value::Bool(true));
    raw.insert("enabled".into(), json!(raw_on));
    let jdex_on = jdex.get("enabled") == Some(&Value::Bool(true));
    jdex.insert("enabled".into(), json!(jdex_on));
    Effective { raw, jdex }
}

pub fn raw_enabled(schema: Option<&Obj>) -> bool {
    effective(schema).raw.get("enabled") == Some(&Value::Bool(true))
}

pub fn jdex_enabled(schema: Option<&Obj>) -> bool {
    effective(schema).jdex.get("enabled") == Some(&Value::Bool(true))
}

/// Contract 0.14.0 shape: stamp vs capabilities and the capabilities schema.
pub fn validate(schema: &Obj, contract_name: &str, run_json_schema: bool) -> Vec<Value> {
    let mut findings = Vec::new();
    if !has_capabilities(Some(schema)) {
        return findings;
    }
    let release = schema.get("atlas_release");
    if release.and_then(Value::as_str) != Some(CAPABILITY_RELEASE) {
        findings.push(json!({
            "id": "stamp_shape",
            "path": contract_name,
            "msg": format!(
                "a capabilities block requires atlas_release {} (found {}); restamp required",
                crate::pyjson::py_repr_str(CAPABILITY_RELEASE),
                pyval::repr_opt(release.filter(|v| !v.is_null()))
            ),
        }));
    }
    if run_json_schema {
        let caps = schema.get("capabilities").cloned().unwrap_or(Value::Null);
        for msg in validate_against("capabilities-v1.schema.json", &caps) {
            let tail = match msg.strip_prefix('$') {
                Some(rest) => rest.to_string(),
                None => format!(": {msg}"),
            };
            findings.push(json!({"id": "schema_v2", "path": contract_name, "msg": format!("capabilities{tail}")}));
        }
    }
    findings
}

pub fn file_digest(path: &Path) -> Option<String> {
    std::fs::read(path)
        .ok()
        .map(|b| format!("sha256:{}", crate::util::sha256_hex(&b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_and_validate() {
        let s = json!({"atlas_release": "0.13.0", "capabilities": {"raw": {"enabled": 1, "x": 2}, "jdex": {"enabled": true}}});
        let s = s.as_object().unwrap();
        let e = effective(Some(s));
        assert_eq!(e.raw["enabled"], json!(false));
        assert_eq!(e.raw.keys().next_back().unwrap(), "x");
        assert!(jdex_enabled(Some(s)));
        let f = validate(s, "CONTRACT.json", true);
        assert_eq!(
            f[0]["msg"],
            json!("a capabilities block requires atlas_release '0.14.0' (found '0.13.0'); restamp required")
        );
        assert_eq!(
            f[1]["msg"],
            json!("capabilities.raw: Additional properties are not allowed ('x' was unexpected)")
        );
        assert_eq!(
            f[2]["msg"],
            json!("capabilities.raw.enabled: 1 is not of type 'boolean'")
        );
    }
}

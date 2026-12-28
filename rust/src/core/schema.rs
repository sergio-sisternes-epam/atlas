//! Port of `scripts/atlas_cli/core/schema.py`.

use crate::core::bundled;
use crate::core::paths::{
    CONTRACT_NAME, SCHEMA_NAME, is_symlink_entry, note_skipped_symlink, regular_file, skipping_symlinks,
};
use crate::core::pyval::{self, repr_opt, strip};
use regex::Regex;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub type Schema = Map<String, Value>;

pub const SHIPPED_BETA_LAYERS: [&str; 3] = ["frame", "gist", "page"];
pub const IN_BETA_LAYERS: [&str; 3] = ["frame", "gist", "memory"];
pub const BETA3_LAYERS: [&str; 3] = ["schema", "gist", "memory"];
pub const BETA3_RELEASE: &str = "0.13.0-beta.3";
pub const CURRENT_RELEASE: &str = "0.13.0";
pub const OLDER_CURRENT_STAMPS: [&str; 3] = [BETA3_RELEASE, "0.13.0-beta.4", "0.13.0-beta.7"];
pub const CAPABILITY_RELEASE: &str = "0.14.0";
pub const CURRENT_STAMPS: [&str; 5] = [
    BETA3_RELEASE,
    "0.13.0-beta.4",
    "0.13.0-beta.7",
    CURRENT_RELEASE,
    CAPABILITY_RELEASE,
];
pub const IN_BETA_RELEASES: [&str; 1] = ["0.13.0-beta.2"];

fn strs_repr(items: &[&str]) -> String {
    let parts: Vec<String> = items.iter().map(|s| crate::pyjson::py_repr_str(s)).collect();
    format!("[{}]", parts.join(", "))
}

fn tuple_repr(items: &[&str]) -> String {
    let parts: Vec<String> = items.iter().map(|s| crate::pyjson::py_repr_str(s)).collect();
    format!("({})", parts.join(", "))
}

/// `value in (<str>, ...)` for an optional JSON value.
fn str_in(v: Option<&Value>, items: &[&str]) -> bool {
    matches!(v, Some(Value::String(s)) if items.contains(&s.as_str()))
}

/// `value == [<str>, ...]`.
fn layers_eq(v: Option<&Value>, items: &[&str]) -> bool {
    match v {
        Some(Value::Array(a)) => a.len() == items.len() && a.iter().zip(items).all(|(x, y)| x.as_str() == Some(y)),
        _ => false,
    }
}

/// `schema.get(key)` treating JSON `null` like an absent key (`dict.get` -> None).
fn get<'a>(m: &'a Schema, key: &str) -> Option<&'a Value> {
    m.get(key).filter(|v| !v.is_null())
}

/// `(d.get(key) or {})` when the result is used as a dict.
pub fn sub_obj<'a>(m: &'a Schema, key: &str) -> Option<&'a Schema> {
    m.get(key).and_then(Value::as_object)
}

/// Locate the store's single contract file: `Ok(path)` or `Err(message)`.
pub fn find_contract_path(root: &Path) -> Result<PathBuf, String> {
    let schema_path = root.join(SCHEMA_NAME);
    let contract_path = root.join(CONTRACT_NAME);
    let (has_schema, has_contract);
    if skipping_symlinks() {
        if is_symlink_entry(&schema_path) {
            return Err(format!(
                "{SCHEMA_NAME} is a symlink; refusing to use it as the contract file"
            ));
        }
        if is_symlink_entry(&contract_path) {
            note_skipped_symlink(&contract_path, CONTRACT_NAME);
            if regular_file(&schema_path) {
                return Ok(schema_path);
            }
            return Err(format!("missing {SCHEMA_NAME} or {CONTRACT_NAME}"));
        }
        has_schema = regular_file(&schema_path);
        has_contract = regular_file(&contract_path);
    } else {
        if schema_path.is_symlink() {
            return Err(format!(
                "{SCHEMA_NAME} is a symlink; refusing to use it as the contract file"
            ));
        }
        if contract_path.is_symlink() {
            return Err(format!(
                "{CONTRACT_NAME} is a symlink; refusing to use it as the contract file"
            ));
        }
        has_schema = schema_path.is_file();
        has_contract = contract_path.is_file();
    }
    if has_schema && has_contract {
        return Err(format!(
            "both {SCHEMA_NAME} and {CONTRACT_NAME} present; a store must have exactly one contract file"
        ));
    }
    if !has_schema && !has_contract {
        return Err(format!("missing {SCHEMA_NAME} or {CONTRACT_NAME}"));
    }
    Ok(if has_schema { schema_path } else { contract_path })
}

pub fn contract_filename(root: &Path) -> Option<String> {
    find_contract_path(root)
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
}

/// `load_schema(root)`: `Ok(schema)` or `Err(error_message)`.
pub fn load_schema(root: &Path) -> Result<Schema, String> {
    let path = find_contract_path(root)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if skipping_symlinks() && is_symlink_entry(&path) {
        note_skipped_symlink(&path, &name);
        return Err(format!("{name} is a symlink; refusing to use it as the contract file"));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| crate::core::jsonutil::oserror(&e, &path))?;
    match crate::core::jsonutil::loads(&text) {
        Err(e) => Err(format!("invalid JSON in {name}: {}", e.0)),
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(format!("{name} must be a JSON object")),
    }
}

fn is_full_beta2_init(schema: &Schema) -> bool {
    let recommended = sub_obj(schema, "types").and_then(|t| t.get("recommended"));
    schema.contains_key("templates")
        && matches!(recommended, Some(Value::Array(a)) if a.iter().any(|x| x.as_str() == Some("frame")))
}

pub fn is_unstamped_full_beta2_init(contract_name: &str, schema: &Schema) -> bool {
    if contract_name != SCHEMA_NAME {
        return false;
    }
    if schema.contains_key("atlas_release") || schema.contains_key("memory") {
        return false;
    }
    is_full_beta2_init(schema)
}

fn layers_of(schema: &Schema) -> Option<&Value> {
    sub_obj(schema, "memory").and_then(|m| get(m, "layers"))
}

/// `compute_stamp_shape`: `Ok("shipped_beta" | "in_beta" | "current")` or `Err(message)`.
pub fn compute_stamp_shape(contract_name: &str, schema: &Schema) -> Result<&'static str, String> {
    let layers = layers_of(schema);
    let atlas_release = get(schema, "atlas_release");
    let rel = repr_opt(atlas_release);

    if contract_name == SCHEMA_NAME {
        if str_in(atlas_release, &CURRENT_STAMPS) {
            return Err(format!(
                "SCHEMA.json cannot carry atlas_release={rel}; the current contract shape is written to {CONTRACT_NAME}"
            ));
        }
        if str_in(atlas_release, &IN_BETA_RELEASES) {
            return Ok("in_beta");
        }
        if !(atlas_release.is_none() || str_in(atlas_release, &["0.13.0-beta"])) {
            return Err(format!(
                "SCHEMA.json atlas_release={rel} is not a known stamp (absent, \"0.13.0-beta\", or \"0.13.0-beta.2\")"
            ));
        }
        if layers_eq(layers, &SHIPPED_BETA_LAYERS) {
            return Ok("shipped_beta");
        }
        if layers_eq(layers, &IN_BETA_LAYERS) {
            return Ok("in_beta");
        }
        if layers.is_none() {
            if atlas_release.is_none() && is_full_beta2_init(schema) {
                return Ok("in_beta");
            }
            return Ok("shipped_beta");
        }
        return Err(format!(
            "SCHEMA.json atlas_release={rel} memory.layers={} does not match the shipped beta shape {} (stamp absent or \"0.13.0-beta\") or the 0.13.0-beta.2 shape {}",
            repr_opt(layers),
            strs_repr(&SHIPPED_BETA_LAYERS),
            strs_repr(&IN_BETA_LAYERS)
        ));
    }

    if contract_name == CONTRACT_NAME {
        if str_in(atlas_release, &CURRENT_STAMPS) && layers_eq(layers, &BETA3_LAYERS) {
            return Ok("current");
        }
        return Err(format!(
            "CONTRACT.json atlas_release={rel} layers={} does not match the current contract shape ({}, layers={})",
            repr_opt(layers),
            tuple_repr(&CURRENT_STAMPS),
            strs_repr(&BETA3_LAYERS)
        ));
    }

    Err(format!(
        "unknown contract filename {}",
        crate::pyjson::py_repr_str(contract_name)
    ))
}

/// Python `list(x)` / iteration over a JSON value as strings-ish items.
fn py_iter(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::Object(m) => m.keys().map(|k| Value::String(k.clone())).collect(),
        Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
        _ => Vec::new(),
    }
}

pub fn required_root_fields(schema: &Schema) -> Vec<String> {
    match schema.get("required_root_fields") {
        Some(v) if pyval::truthy(v) => py_iter(v).iter().map(pyval::str_).collect(),
        _ => ["schema_version", "atlas_id", "structure", "compile"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

/// Atlas skill root (the package directory holding `references/` and
/// `scripts/`): the first ancestor of the running executable that holds the
/// Atlas package files, else the checkout this binary was built from while
/// it still does. `None` for an installed binary, which uses the resources
/// in [`crate::core::bundled`].
pub fn skill_root() -> Option<PathBuf> {
    #[cfg(test)]
    if AS_INSTALLED.get() {
        return None;
    }
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).parent();
    find_skill_root(std::env::current_exe().ok().as_deref(), checkout)
}

#[cfg(test)]
thread_local! {
    /// Tests set this to run as an installed binary with no skill checkout.
    pub static AS_INSTALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether `d` holds the Atlas package: the resources Python reads from its
/// own package (contracts and templates) and the Python package itself. A
/// directory that merely has `references/` and `scripts/` (a consumer
/// repository the binary is installed beneath) is not one, so its absent
/// resources never stand in for the bundled ones.
fn holds_atlas_package(d: &Path) -> bool {
    let refs = d.join("references");
    let templates = refs.join("templates");
    refs.join("SCHEMA.contract.json").is_file()
        && refs
            .join("contracts")
            .join(crate::core::capabilities::CONTRACT_VERSION)
            .join("CONTRACT.json")
            .is_file()
        && d.join("scripts").join("atlas_cli").join("__init__.py").is_file()
        && bundled::TEMPLATES.iter().all(|(name, _)| {
            templates
                .join(name)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() > 0)
        })
}

fn find_skill_root(exe: Option<&Path>, build_checkout: Option<&Path>) -> Option<PathBuf> {
    exe.into_iter()
        .flat_map(|exe| exe.ancestors().skip(1))
        .chain(build_checkout)
        .find(|d| holds_atlas_package(d))
        .map(Path::to_path_buf)
}

pub fn load_contract() -> Schema {
    let path = skill_root().map(|root| root.join("references").join("SCHEMA.contract.json"));
    bundled::package_contract(path.as_deref(), bundled::CONTRACT, |c| {
        c.get("required_root_fields")
            .and_then(Value::as_array)
            .is_some_and(|fields| !fields.is_empty() && fields.iter().all(Value::is_string))
    })
}

pub fn recommended_types(schema: &Schema) -> Vec<String> {
    match sub_obj(schema, "types").and_then(|t| t.get("recommended")) {
        Some(Value::Array(a)) => a.iter().map(pyval::str_).collect(),
        _ => Vec::new(),
    }
}

pub fn unconstrained_types(schema: &Schema) -> std::collections::BTreeSet<String> {
    match sub_obj(schema, "types").and_then(|t| t.get("unconstrained")) {
        Some(Value::Array(a)) => a.iter().map(pyval::str_).collect(),
        _ => Default::default(),
    }
}

pub fn by_type_map(schema: &Schema) -> Schema {
    sub_obj(schema, "templates")
        .and_then(|t| sub_obj(t, "by_type"))
        .cloned()
        .unwrap_or_default()
}

pub fn page_contract(schema: &Schema) -> Schema {
    sub_obj(schema, "compile")
        .and_then(|c| sub_obj(c, "page_contract"))
        .cloned()
        .unwrap_or_default()
}

/// Layer 1: live SCHEMA must carry the contract's required root fields.
pub fn validate_against_contract(schema: &Schema, contract: &Schema) -> Vec<String> {
    required_root_fields(contract)
        .into_iter()
        .filter(|k| !schema.contains_key(k))
        .map(|k| format!("SCHEMA missing contract field: {k}"))
        .collect()
}

/// Recommended types that have no by_type block and are not marked unconstrained.
pub fn recommended_without_contract(schema: &Schema) -> Vec<String> {
    let by_type = by_type_map(schema);
    let free = unconstrained_types(schema);
    let mut missing = Vec::new();
    for tname in recommended_types(schema) {
        if free.contains(&tname) {
            continue;
        }
        let ok = match by_type.get(&tname) {
            Some(Value::Object(block)) => {
                sub_obj(block, "frontmatter").is_some_and(|fm| pyval::truthy_opt(fm.get("required")))
            }
            _ => false,
        };
        if !ok {
            missing.push(tname);
        }
    }
    missing
}

/// Python `len(x)` for JSON values that support it.
pub fn py_len(v: &Value) -> Option<usize> {
    match v {
        Value::Array(a) => Some(a.len()),
        Value::Object(m) => Some(m.len()),
        Value::String(s) => Some(s.chars().count()),
        _ => None,
    }
}

/// Structural checks on SCHEMA.json itself.
pub fn validate_schema_shape(schema: &Schema) -> Vec<String> {
    let mut errs = Vec::new();
    for key in required_root_fields(schema) {
        if key == "required_root_fields" {
            continue;
        }
        if !schema.contains_key(&key) {
            errs.push(format!("SCHEMA missing required field: {key}"));
        }
    }
    if schema.contains_key("atlas_id") && strip(&pyval::str_or_empty(schema.get("atlas_id"))).is_empty() {
        errs.push("SCHEMA atlas_id is empty".into());
    }
    match get(schema, "templates") {
        Some(Value::Object(t)) => {
            if let Some(by) = get(t, "by_type")
                && !by.is_object()
            {
                errs.push("SCHEMA.templates.by_type must be an object".into());
            }
        }
        Some(_) => errs.push("SCHEMA.templates must be an object".into()),
        None => {}
    }
    if let Some(st) = schema.get("structure")
        && pyval::truthy(st)
        && !st.is_object()
    {
        errs.push("SCHEMA.structure must be an object".into());
    }
    let compile_cfg = schema.get("compile").filter(|v| pyval::truthy(v));
    if let Some(c) = compile_cfg
        && !c.is_object()
    {
        errs.push("SCHEMA.compile must be an object".into());
    }
    let budget = compile_cfg
        .and_then(Value::as_object)
        .and_then(|c| c.get("simplicity_budget"))
        .and_then(Value::as_object)
        .filter(|b| !b.is_empty());
    if let Some(budget) = budget {
        let max_keys = get(budget, "max_required_frontmatter_keys_per_type");
        let max_secs = get(budget, "max_required_sections_per_type");
        let templates = sub_obj(schema, "templates").and_then(|t| sub_obj(t, "by_type"));
        if let Some(templates) = templates {
            for (tname, tdef) in templates {
                let Some(tdef) = tdef.as_object() else {
                    continue;
                };
                let req = sub_obj(tdef, "frontmatter")
                    .and_then(|fm| fm.get("required"))
                    .filter(|v| pyval::truthy(v))
                    .and_then(py_len)
                    .unwrap_or(0);
                if let Some(mk) = max_keys
                    && let Some(n) = pyval::int_(mk)
                    && req as i64 > n
                {
                    errs.push(format!(
                        "simplicity_budget exceeded for type {tname}: {req} required frontmatter keys > {}",
                        pyval::str_(mk)
                    ));
                }
                let secs = sub_obj(tdef, "sections")
                    .and_then(|s| s.get("required"))
                    .filter(|v| pyval::truthy(v))
                    .and_then(py_len)
                    .unwrap_or(0);
                if let Some(ms) = max_secs
                    && let Some(n) = pyval::int_(ms)
                    && secs as i64 > n
                {
                    errs.push(format!(
                        "simplicity_budget exceeded for type {tname}: {secs} required sections > {}",
                        pyval::str_(ms)
                    ));
                }
            }
        }
    }
    errs
}

static FULL_SEMVER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$")
        .unwrap()
});

fn release_older_than_beta_line(atlas_release: Option<&Value>) -> bool {
    let Some(v) = atlas_release else {
        return true;
    };
    let Some(s) = v.as_str() else {
        return false;
    };
    // Python `$` also matches before a trailing newline.
    let s = s.strip_suffix('\n').unwrap_or(s);
    let Some(m) = FULL_SEMVER_RE.captures(s) else {
        return false;
    };
    let num = |i: usize| -> u128 { m[i].parse().unwrap_or(u128::MAX) };
    (num(1), num(2), num(3)) < (0, 13, 0)
}

/// Classify a store for `memory-migrate`: "current" | "in-beta" | "pre-beta".
pub fn classify_lineage(contract_name: &str, schema: &Schema) -> &'static str {
    let atlas_release = get(schema, "atlas_release");
    let has_memory_key = schema.contains_key("memory");
    let layers = layers_of(schema);

    if contract_name == CONTRACT_NAME && str_in(atlas_release, &CURRENT_STAMPS) && layers_eq(layers, &BETA3_LAYERS) {
        return "current";
    }
    if str_in(atlas_release, &["0.13.0-beta", IN_BETA_RELEASES[0]]) {
        return "in-beta";
    }
    if contract_name == SCHEMA_NAME && layers_eq(layers, &SHIPPED_BETA_LAYERS) {
        return "in-beta";
    }
    if contract_name == SCHEMA_NAME && is_full_beta2_init(schema) {
        return "in-beta";
    }
    if contract_name == SCHEMA_NAME && !has_memory_key && release_older_than_beta_line(atlas_release) {
        return "pre-beta";
    }
    "in-beta"
}

pub fn staging_dir_name(schema: Option<&Schema>) -> String {
    let Some(schema) = schema.filter(|s| !s.is_empty()) else {
        return "staging".into();
    };
    match sub_obj(schema, "structure").and_then(|s| s.get("staging_dir")) {
        Some(v) if pyval::truthy(v) => pyval::str_(v),
        _ => "staging".into(),
    }
}

pub fn min_body_chars(schema: Option<&Schema>) -> i64 {
    let Some(schema) = schema.filter(|s| !s.is_empty()) else {
        return 40;
    };
    match sub_obj(schema, "compile").and_then(|c| c.get("min_body_chars")) {
        Some(v) if pyval::truthy(v) => pyval::int_(v).unwrap_or(40),
        _ => 40,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Schema {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn skill_root_prefers_exe_ancestor_then_build_checkout_else_bundled() {
        // Outside the checkout: its root really holds the Atlas package files.
        let base = crate::util::mkdtemp("atlas-rs-skill-root-").unwrap();
        let skill = base.join("skill");
        let checkout = base.join("checkout");
        let package = |d: &Path| {
            let contracts = d
                .join("references")
                .join("contracts")
                .join(crate::core::capabilities::CONTRACT_VERSION);
            std::fs::create_dir_all(&contracts).unwrap();
            let templates = d.join("references").join("templates");
            std::fs::create_dir_all(&templates).unwrap();
            for (name, data) in bundled::TEMPLATES {
                std::fs::write(templates.join(name), data).unwrap();
            }
            std::fs::create_dir_all(d.join("scripts").join("atlas_cli")).unwrap();
            std::fs::write(contracts.join("CONTRACT.json"), "{}").unwrap();
            std::fs::write(d.join("references").join("SCHEMA.contract.json"), "{}").unwrap();
            std::fs::write(d.join("scripts").join("atlas_cli").join("__init__.py"), "").unwrap();
        };
        package(&skill);
        package(&checkout);
        let in_skill = skill.join("bin").join("atlas-rs");
        let installed = base.join("usr").join("bin").join("atlas-rs");
        assert_eq!(find_skill_root(Some(&in_skill), Some(&checkout)), Some(skill.clone()));
        assert_eq!(
            find_skill_root(Some(&installed), Some(&checkout)),
            Some(checkout.clone())
        );
        assert_eq!(find_skill_root(None, Some(&checkout)), Some(checkout.clone()));
        let gone = base.join("moved-away");
        assert_eq!(find_skill_root(Some(&installed), Some(&gone)), None);
        // A consumer repository the binary is installed beneath has its own
        // `references/` and `scripts/`, but not the Atlas package files.
        let consumer = base.join("consumer");
        std::fs::create_dir_all(consumer.join("references")).unwrap();
        std::fs::create_dir_all(consumer.join("scripts")).unwrap();
        std::fs::write(consumer.join("references").join("README.md"), "docs\n").unwrap();
        let vendored = consumer.join("tools").join("bin").join("atlas-rs");
        assert_eq!(find_skill_root(Some(&vendored), Some(&gone)), None);
        assert_eq!(
            find_skill_root(Some(&vendored), Some(&checkout)),
            Some(checkout.clone())
        );
        for part in [
            Path::new("references/SCHEMA.contract.json"),
            Path::new("scripts/atlas_cli/__init__.py"),
            Path::new("references/templates/decision.md"),
        ] {
            package(&consumer);
            assert_eq!(find_skill_root(Some(&vendored), Some(&gone)), Some(consumer.clone()));
            std::fs::remove_file(consumer.join(part)).unwrap();
            assert_eq!(
                find_skill_root(Some(&vendored), Some(&gone)),
                None,
                "without {}",
                part.display()
            );
        }
        let templates = checkout.join("references").join("templates");
        std::fs::remove_dir_all(&templates).unwrap();
        assert_eq!(find_skill_root(Some(&installed), Some(&checkout)), None);
        std::fs::create_dir(&templates).unwrap();
        assert_eq!(find_skill_root(Some(&installed), Some(&checkout)), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn installed_binary_loads_the_bundled_contract() {
        let disk = load_contract();
        AS_INSTALLED.set(true);
        assert_eq!(load_contract(), disk);
        assert!(
            validate_against_contract(&Schema::new(), &load_contract())
                .contains(&"SCHEMA missing contract field: atlas_id".to_string())
        );
    }

    #[test]
    fn stamp_shape_and_lineage() {
        let cur = obj(json!({"atlas_release": "0.13.0", "memory": {"layers": ["schema", "gist", "memory"]}}));
        assert_eq!(compute_stamp_shape(CONTRACT_NAME, &cur), Ok("current"));
        assert_eq!(classify_lineage(CONTRACT_NAME, &cur), "current");
        let bad = obj(json!({"atlas_release": "0.13.0-beta.5"}));
        assert_eq!(
            compute_stamp_shape(SCHEMA_NAME, &bad).unwrap_err(),
            "SCHEMA.json atlas_release='0.13.0-beta.5' is not a known stamp (absent, \"0.13.0-beta\", or \"0.13.0-beta.2\")"
        );
        assert_eq!(
            compute_stamp_shape(CONTRACT_NAME, &bad).unwrap_err(),
            "CONTRACT.json atlas_release='0.13.0-beta.5' layers=None does not match the current contract shape (('0.13.0-beta.3', '0.13.0-beta.4', '0.13.0-beta.7', '0.13.0', '0.14.0'), layers=['schema', 'gist', 'memory'])"
        );
        assert_eq!(compute_stamp_shape(SCHEMA_NAME, &obj(json!({}))), Ok("shipped_beta"));
        assert_eq!(
            classify_lineage(SCHEMA_NAME, &obj(json!({"atlas_release": "0.12.0"}))),
            "pre-beta"
        );
        assert_eq!(
            classify_lineage(SCHEMA_NAME, &obj(json!({"atlas_release": "0.12.0oops"}))),
            "in-beta"
        );
    }

    #[test]
    fn shape_checks() {
        let s = obj(
            json!({"atlas_id": " ", "structure": [1], "compile": {"simplicity_budget": {"max_required_sections_per_type": 1}},
            "templates": {"by_type": {"t": {"sections": {"required": ["a", "b"]}}}}}),
        );
        assert_eq!(
            validate_schema_shape(&s),
            vec![
                "SCHEMA missing required field: schema_version",
                "SCHEMA atlas_id is empty",
                "SCHEMA.structure must be an object",
                "simplicity_budget exceeded for type t: 2 required sections > 1",
            ]
        );
    }
}

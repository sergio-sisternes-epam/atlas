//! Port of `scripts/atlas_cli/core/compile_v015.py`: contract 0.14.0 compile
//! checks (cli-contracts 1.3 steps 2-8), run after the 0.14.1 checks.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset};
use serde_json::{Map, Value, json};

use crate::core::capabilities as caps_core;
use crate::core::eligibility;
use crate::core::paths::{self, iter_concept_md};
use crate::core::pyval;
use crate::core::recall_config::schema_version;
use crate::core::redirects;
use crate::core::schema::staging_dir_name;
use crate::core::{fleet_policy, jdex, provenance, raw, xref};

type Obj = Map<String, Value>;

#[derive(Clone, Debug, Default)]
pub struct V015Result {
    pub critical: Vec<Obj>,
    pub warnings: Vec<Obj>,
    pub info: Vec<Obj>,
    pub extras: Obj,
}

impl V015Result {
    pub fn add(&mut self, f: Obj) {
        match f.get("severity").and_then(Value::as_str) {
            Some("critical") => self.critical.push(f),
            Some("warning") => self.warnings.push(f),
            _ => self.info.push(f),
        }
    }
}

thread_local! {
    static MESH_ROOTS: RefCell<HashMap<PathBuf, PathBuf>> = RefCell::new(HashMap::new());
}

/// `mesh_context(root, mesh_root)`: validate the detached checkout `root`
/// against the live mesh at `mesh_root` while `f` runs.
pub fn mesh_context<T>(root: &Path, mesh_root: &Path, f: impl FnOnce() -> T) -> T {
    let key = paths::resolve(root);
    let prev = MESH_ROOTS.with(|m| m.borrow_mut().insert(key.clone(), mesh_root.to_path_buf()));
    let out = f();
    MESH_ROOTS.with(|m| {
        let mut m = m.borrow_mut();
        match prev {
            None => m.remove(&key),
            Some(p) => m.insert(key, p),
        }
    });
    out
}

fn moved(path: &str, targets: &BTreeSet<String>) -> bool {
    targets.iter().any(|t| path == t || path.starts_with(&format!("{t}/")))
}

fn finding(code: &str, path: &str, msg: String, store_key: &str) -> Obj {
    caps_core::finding(code, "critical", path, &msg, Some(store_key), None, Obj::new())
}

/// LINK-INTO-INBOX (always) and JDEX-LINK-UNRESOLVED (`--migration-check` only).
pub fn link_findings(root: &Path, schema: &Obj, migration_check: bool, mesh_root: Option<&Path>) -> Vec<Obj> {
    let store_key = pyval::str_or_empty(schema.get("atlas_id").filter(|v| pyval::truthy(v)));
    let mut out = Vec::new();
    let mesh_root: PathBuf = match mesh_root {
        Some(m) => m.to_path_buf(),
        None => MESH_ROOTS
            .with(|m| m.borrow().get(&paths::resolve(root)).cloned())
            .unwrap_or_else(|| root.to_path_buf()),
    };
    let mut moved_to: BTreeSet<String> = BTreeSet::new();
    if migration_check {
        let (red, _) = redirects::load(root);
        moved_to = red
            .map(|r| r.entries)
            .unwrap_or_default()
            .iter()
            .filter_map(Value::as_object)
            .filter(|e| pyval::truthy_opt(e.get("to")))
            .map(|e| pyval::str_or_empty(e.get("to")))
            .collect();
    }
    let scan = xref::scan_inbound(&mesh_root, &store_key, migration_check).and_then(|(mounted, inbound)| {
        let mut roots = vec![root.to_path_buf()];
        roots.extend(mounted.iter().map(|(_, m)| m.clone()));
        let captures = xref::RawCaptures::of(roots);
        let opts = xref::RefsIn {
            raw_captures: Some(&captures),
            strict: migration_check,
            mesh_root: Some(&mesh_root),
            ..Default::default()
        };
        let outbound = xref::refs_in(root, &store_key, opts)?;
        Ok((mounted, inbound, outbound))
    });
    let Ok((mounted, inbound, outbound)) = scan else {
        if migration_check {
            out.push(finding(
                "JDEX-LINK-UNRESOLVED",
                "",
                "consumer unavailable: incomplete link scan".into(),
                &store_key,
            ));
        }
        return out;
    };
    for r in inbound {
        let target = &r.target_path;
        let live = redirects::resolve_path(root, target);
        if jdex::is_inbox_path(target) || live.as_deref().is_some_and(|l| !l.is_empty() && jdex::is_inbox_path(l)) {
            out.push(finding(
                "LINK-INTO-INBOX",
                target,
                format!("atlas:// reference from {} targets a .01 Inbox path", r.source()),
                &store_key,
            ));
        }
        if migration_check && live.is_none() {
            out.push(finding(
                "JDEX-LINK-UNRESOLVED",
                target,
                format!(
                    "inbound reference from {} cannot be verified after the moves",
                    r.source()
                ),
                &store_key,
            ));
        }
    }
    for r in outbound {
        if r.target_id == store_key {
            continue;
        }
        if jdex::is_inbox_path(&r.target_path) {
            out.push(finding(
                "LINK-INTO-INBOX",
                &r.page,
                format!(
                    "atlas:// reference to {}/{} targets a .01 Inbox path",
                    r.target_id, r.target_path
                ),
                &store_key,
            ));
        }
        if migration_check {
            let mroot = mounted
                .iter()
                .find(|(id, _)| *id == r.target_id)
                .map(|(_, m)| m.clone());
            match mroot {
                None if moved(&r.page, &moved_to) => out.push(finding(
                    "JDEX-LINK-UNRESOLVED",
                    &r.page,
                    format!(
                        "outbound reference to {}/{} cannot be verified: store {} is unavailable",
                        r.target_id, r.target_path, r.target_id
                    ),
                    &store_key,
                )),
                Some(m) if redirects::resolve_path(&m, &r.target_path).is_none() => out.push(finding(
                    "JDEX-LINK-UNRESOLVED",
                    &r.page,
                    format!(
                        "outbound reference to {}/{} does not resolve",
                        r.target_id, r.target_path
                    ),
                    &store_key,
                )),
                _ => {}
            }
        }
    }
    out
}

/// Keyword arguments of `run`.
#[derive(Clone, Debug, Default)]
pub struct RunOpts<'a> {
    pub verify_payloads: bool,
    pub fleet_policy_src: Option<&'a str>,
    pub fleet_compliance: bool,
    pub migration_check: bool,
    pub now: Option<DateTime<FixedOffset>>,
    pub schema_v2_validated: bool,
    pub write_cache: bool,
}

pub fn run(root: &Path, schema: Option<&Obj>, contract: Option<&Obj>, contract_name: &str, o: &RunOpts) -> V015Result {
    let mut res = V015Result::default();
    let now = o.now.unwrap_or_else(|| chrono::Utc::now().fixed_offset());
    let mut invalid_capabilities = false;
    if let Some(contract) = contract {
        for f in caps_core::validate(contract, contract_name, true) {
            let Value::Object(mut f) = f else { continue };
            if f.get("id").and_then(Value::as_str) == Some("schema_v2") {
                invalid_capabilities = true;
                if o.schema_v2_validated {
                    continue;
                }
            }
            if !f.contains_key("severity") {
                f.insert("severity".into(), json!("critical"));
            }
            res.critical.push(f);
        }
    }
    if let (Some(schema), Some(contract)) = (schema, contract)
        && !pyval::eq(
            schema.get("capabilities").unwrap_or(&Value::Null),
            contract.get("capabilities").unwrap_or(&Value::Null),
        )
    {
        let seen: Vec<(Value, Value)> = res
            .critical
            .iter()
            .map(|f| {
                (
                    f.get("id").cloned().unwrap_or(Value::Null),
                    f.get("msg").cloned().unwrap_or(Value::Null),
                )
            })
            .collect();
        for f in caps_core::validate(schema, contract_name, true) {
            let Value::Object(mut f) = f else { continue };
            if f.get("id").and_then(Value::as_str) != Some("schema_v2") {
                continue;
            }
            invalid_capabilities = true;
            let key = (
                f.get("id").cloned().unwrap_or(Value::Null),
                f.get("msg").cloned().unwrap_or(Value::Null),
            );
            if (o.schema_v2_validated && schema_version(Some(schema)) == "2.0") || seen.contains(&key) {
                continue;
            }
            f.insert("severity".into(), json!("critical"));
            res.critical.push(f);
        }
    }
    let Some(schema) = schema else {
        return res;
    };
    if invalid_capabilities {
        return res;
    }
    let sk = pyval::str_or_empty(schema.get("atlas_id").filter(|v| pyval::truthy(v)));
    let store_key = Some(sk.as_str()).filter(|s| !s.is_empty());
    let eff = caps_core::effective(Some(schema));
    res.extras.insert("capabilities".into(), eff.to_value());
    let staging = staging_dir_name(Some(schema));

    // Raw (step 3)
    let report = raw::validate_store(root, schema, o.verify_payloads, store_key, &staging, true);
    for f in report
        .critical
        .iter()
        .chain(&report.warnings)
        .chain(&report.info)
        .cloned()
    {
        res.add(f);
    }
    res.extras.insert("raw".into(), report.summary());

    // Provenance selectors (step 4) + orphans
    {
        let pages = iter_concept_md(root, &staging);
        let (crit, warn, referenced) = provenance::check_store(
            root,
            &pages,
            &report.envelopes,
            store_key,
            o.verify_payloads,
            &schema_version(Some(schema)),
        );
        res.critical.extend(crit);
        res.warnings.extend(warn);
        let mut envs: Vec<String> = report.envelopes.iter().map(|(k, _)| k.clone()).collect();
        envs.sort();
        for rel in envs {
            if !referenced.contains(&rel) {
                res.warnings.push(caps_core::finding(
                    "RAW-ORPHAN",
                    "warning",
                    &rel,
                    "no memory derives from this capture",
                    store_key,
                    Some(false),
                    Obj::new(),
                ));
            }
        }
    }

    // Redirects (step 5)
    let (crit, warn) = redirects::validate(root, store_key);
    res.critical.extend(crit);
    res.warnings.extend(warn);
    for f in link_findings(root, schema, o.migration_check, None) {
        res.add(f);
    }

    // JDex rules (step 6)
    if pyval::truthy_opt(eff.jdex.get("enabled")) {
        let (findings, info) = jdex::run_rules(root, schema, &now, store_key);
        for f in findings {
            res.add(f);
        }
        res.extras.insert("jdex".into(), Value::Object(info));
    } else {
        res.extras.insert(
            "jdex".into(),
            json!({
                "enabled": false,
                "registry": eff.jdex.get("registry").cloned().unwrap_or(Value::Null),
                "ids": 0,
                "closed_ids": 0,
                "inbox_stale": 0,
            }),
        );
    }

    // Fleet policy (step 7)
    let project = crate::core::index_location::resolve(root)
        .map(|l| l.project_root)
        .unwrap_or_else(|_| root.to_path_buf());
    let mut state = fleet_policy::load_state(
        store_key.unwrap_or(""),
        o.fleet_policy_src,
        &project,
        &now,
        true,
        o.write_cache,
    );
    if let Some(decision) = fleet_policy::decide(root, Some(schema), &mut state, &now, store_key, o.fleet_compliance) {
        res.add(decision);
    }
    res.extras.insert("policy".into(), json!(state.block()));
    res.extras.insert("_policy_digest".into(), json!(state.digest));
    res
}

/// `write_eligibility(root, schema, policy_digest)`; `Err` is `str(e)`.
pub fn write_eligibility(root: &Path, schema: Option<&Obj>, policy_digest: Option<&str>) -> Result<Value, String> {
    let manifest = eligibility::compute(root, schema, policy_digest, true, true).map_err(|e| e.0)?;
    let path = eligibility::write(root, &manifest)?;
    let len = |k: &str| manifest.get(k).and_then(Value::as_array).map_or(0, Vec::len);
    Ok(json!({
        "path": paths::s(&path),
        "digest": manifest.get("digest").cloned().unwrap_or(Value::Null),
        "default_count": len("default"),
        "historical_extra_count": len("historical_extra"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moved_matches_prefix_only_on_segments() {
        let t: BTreeSet<String> = ["a/b".to_string()].into();
        assert!(moved("a/b", &t));
        assert!(moved("a/b/c.md", &t));
        assert!(!moved("a/bc.md", &t));
    }

    #[test]
    fn mesh_context_restores_previous_root() {
        let root = Path::new("/nonexistent-root-x");
        mesh_context(root, Path::new("/m1"), || {
            mesh_context(root, Path::new("/m2"), || {
                let got = MESH_ROOTS.with(|m| m.borrow().get(&paths::resolve(root)).cloned());
                assert_eq!(got, Some(PathBuf::from("/m2")));
            });
            let got = MESH_ROOTS.with(|m| m.borrow().get(&paths::resolve(root)).cloned());
            assert_eq!(got, Some(PathBuf::from("/m1")));
        });
        assert!(MESH_ROOTS.with(|m| m.borrow().is_empty()));
    }
}

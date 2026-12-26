//! Port of `scripts/atlas_cli/commands/validate.py`.

#[path = "validate_checks.rs"]
pub(crate) mod checks;

pub(crate) use checks::{MD_LINK, WIKILINK};

use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::core::compile_v015;
use crate::core::frontmatter::{PageError, is_just_links, read_page};
use crate::core::paths::{self, iter_concept_md, rel, staging_files, store_root};
use crate::core::pyval;
use crate::core::recall_config::{recall_enabled, schema_version, validate_store_v2};
use crate::core::schema::{
    compute_stamp_shape, contract_filename, load_contract, load_schema, min_body_chars, recommended_without_contract,
    staging_dir_name, validate_against_contract, validate_schema_shape,
};
use crate::out;
use checks::*;

/// `NON_BLOCKING_WARNING_IDS`.
pub fn non_blocking_warning(id: &str) -> bool {
    [
        "atlas_uri_unmounted",
        "preferred_engine_invalid",
        "preferred_index_failed",
        "atlas_indexes_ignore_failed",
        "atlas_index_ignore_failed",
    ]
    .contains(&id)
        || crate::core::capabilities::NON_BLOCKING_CODES.contains(&id)
}

/// Parameters of `cmd_validate.run(...)` (Python keyword names).
#[derive(Clone, Debug, Default)]
pub struct ValidateArgs {
    pub root: Option<String>,
    pub as_json: bool,
    pub type_name: Option<String>,
    pub path_prefix: Option<String>,
    pub dry_run: bool,
    pub verify_payloads: bool,
    pub fleet_policy: Option<String>,
    pub fleet_compliance: bool,
    pub migration_check: bool,
    pub now: Option<String>,
}

/// `validate` / `compile` entry point.
pub fn run(m: &Matches) -> i32 {
    run_args(&ValidateArgs {
        root: m.str("root"),
        as_json: m.json(),
        type_name: m.str("type_name"),
        path_prefix: m.str("path_prefix"),
        dry_run: m.flag("dry_run"),
        verify_payloads: m.flag("verify_payloads"),
        fleet_policy: m.str("fleet_policy"),
        fleet_compliance: m.flag("fleet_compliance"),
        migration_check: m.flag("migration_check"),
        now: m.str("now"),
    })
}

fn crit(id: &str, path: &str, msg: impl Into<String>) -> Value {
    json!({"id": id, "path": path, "msg": msg.into()})
}

fn with_severity(mut f: Value, sev: &str) -> Value {
    if let Some(o) = f.as_object_mut() {
        o.insert("severity".into(), json!(sev));
    }
    f
}

fn id_of(f: &Value) -> String {
    f.get("id").and_then(Value::as_str).unwrap_or("").to_string()
}

fn is_warning_level(item: &Value) -> bool {
    item.get("level").and_then(Value::as_str) == Some("warning")
}

fn line(i: &Value) -> String {
    let g = |k: &str| i.get(k).map(pyval::str_).unwrap_or_else(|| "None".into());
    format!("  [{}] {}: {}", g("id"), g("path"), g("msg"))
}

/// `cmd_validate.run(root, as_json, type_name, path_prefix, dry_run, ...)`.
/// Callers that need the JSON report (mv, jdex) wrap this in
/// `crate::out::capture`, like Python's `redirect_stdout`.
pub fn run_args(a: &ValidateArgs) -> i32 {
    let r = store_root(a.root.as_deref());
    let now_dt = match crate::core::fleet_policy::parse_now(a.now.as_deref()).map_err(|e| e.0) {
        Ok(t) => t,
        Err(e) => {
            if a.as_json {
                out::json2(&json!({"root": paths::s(&r), "ok": false, "error": e}));
            } else {
                out::println(&format!("atlas validate — FAIL: {e}"));
            }
            return 2;
        }
    };
    let mut critical: Vec<Value> = Vec::new();
    let mut warnings: Vec<Value> = Vec::new();
    let mut info: Vec<Value> = Vec::new();
    let mut focused_pages: Vec<Value> = Vec::new();
    let want_type: Option<String> = a
        .type_name
        .as_deref()
        .filter(|t| !t.is_empty())
        .map(|t| pyval::strip(t).to_string());
    let want_path: Option<String> = a
        .path_prefix
        .as_deref()
        .filter(|t| !t.is_empty())
        .map(|t| pyval::strip(t).to_string());
    let want_type_s = want_type.as_deref().filter(|t| !t.is_empty());
    let want_path_s = want_path.as_deref().filter(|t| !t.is_empty());
    let focused = want_type_s.is_some() || want_path_s.is_some();
    let mut focus_path: Option<PathBuf> = None;

    let loaded = load_schema(&r);
    let contract_name = contract_filename(&r).unwrap_or_else(|| "SCHEMA.json".into());
    let mut stamp_shape: Option<&str> = None;
    let mut raw_contract: Option<Map<String, Value>> = None;
    let mut schema: Option<Map<String, Value>> = None;
    match loaded {
        Err(schema_err) => {
            critical.push(crit("schema_present", &contract_name, schema_err));
        }
        Ok(s) => {
            raw_contract = Some(s.clone());
            match compute_stamp_shape(&contract_name, &s) {
                Ok(shape) => stamp_shape = Some(shape),
                Err(e) => critical.push(crit("stamp_shape", &contract_name, e)),
            }
            match s.get("templates") {
                None | Some(Value::Null) => {}
                Some(Value::Object(t)) => {
                    if let Some(by) = t.get("by_type")
                        && !by.is_null()
                        && !by.is_object()
                    {
                        critical.push(crit(
                            "schema_shape",
                            &contract_name,
                            "SCHEMA.templates.by_type must be an object",
                        ));
                    }
                }
                Some(_) => critical.push(crit(
                    "schema_shape",
                    &contract_name,
                    "SCHEMA.templates must be an object",
                )),
            }
            let (merged, ov_crit, ov_warn) = crate::core::overlay::merge_overlays(&s, &r);
            critical.extend(ov_crit);
            warnings.extend(ov_warn);
            critical.extend(crate::core::overlay::receipt_issues(&r));
            let shape_msgs = validate_schema_shape(&merged);
            for msg in &shape_msgs {
                critical.push(crit("schema_shape", &contract_name, msg.clone()));
            }
            if shape_msgs.is_empty() {
                for msg in validate_against_contract(&merged, load_contract().as_ref()) {
                    critical.push(crit("schema_contract", &contract_name, msg));
                }
                if schema_version(Some(&merged)) == "2.0" {
                    for msg in validate_store_v2(&Value::Object(merged.clone())) {
                        critical.push(crit("schema_v2", &contract_name, msg));
                    }
                }
                schema = Some(merged);
            }
        }
    }
    let sch = schema.as_ref();
    let staging_name = staging_dir_name(sch);
    let min_body = min_body_chars(sch);
    let sv = schema_version(sch);

    let mut skip_pages = false;
    if let Some(wp) = want_path_s {
        match resolve_focus_path(&r, wp) {
            Ok(p) => focus_path = Some(p),
            Err(path_err) => {
                critical.push(crit("focus_path", wp, path_err));
                skip_pages = true;
            }
        }
    }
    let fp = focus_path.as_deref();

    let (memory_rung_v, memory_shape_issues) = memory_rung(sch, &contract_name);
    critical.extend(memory_shape_issues);
    if sch.is_some() && schema_version(sch) != "2.0" {
        critical.extend(memory_contract(sch, &contract_name, stamp_shape));
    }
    if !skip_pages && stamp_shape == Some("current") {
        for f in schema_folder_findings(&r, sch, &staging_name) {
            if finding_in_focus(&r, f.as_object().unwrap(), focused, want_type_s, fp, &sv, &staging_name) {
                critical.push(f);
            }
        }
    }
    let mut allow_inline_ignores = true;
    if let Some(cc) = sch.and_then(|s| s.get("compile")).and_then(Value::as_object)
        && let Some(v) = cc.get("allow_inline_ignores")
    {
        allow_inline_ignores = pyval::truthy(v);
    }
    let (structure_mode_v, structure_shape_issues) = structure_mode(sch, &contract_name);
    critical.extend(structure_shape_issues);
    if !skip_pages && structure_mode_v != "off" {
        for f in schema_cue_findings(&r, sch, &staging_name) {
            let fpath = r.join(pyval::str_or_empty(f.get("path")));
            if allow_inline_ignores
                && ignores_in(&crate::util::read_text_lossy(&fpath).unwrap_or_default()).contains(&id_of(&f))
            {
                continue;
            }
            if !finding_in_focus(&r, f.as_object().unwrap(), focused, want_type_s, fp, &sv, &staging_name) {
                continue;
            }
            if structure_mode_v == "error" {
                critical.push(with_severity(f, "critical"));
            } else {
                warnings.push(with_severity(f, "warning"));
            }
        }
    }
    if !skip_pages {
        for f in memory_findings(&r, sch, &staging_name, stamp_shape != Some("current")) {
            let fpath = paths::resolve(&r.join(pyval::str_or_empty(f.get("path"))));
            let directory_scoped = fpath.is_dir();
            if allow_inline_ignores && !directory_scoped {
                let ign_text = crate::util::read_text_lossy(&fpath).unwrap_or_default();
                if ignores_in(&ign_text).contains(&id_of(&f)) {
                    continue;
                }
            }
            if !finding_in_focus(&r, f.as_object().unwrap(), focused, want_type_s, fp, &sv, &staging_name) {
                continue;
            }
            match memory_rung_v.as_str() {
                "error" => critical.push(with_severity(f, "critical")),
                "warn" => warnings.push(with_severity(f, "warning")),
                _ => info.push(with_severity(f, "info")),
            }
        }
    }

    // mesh consolidate (when fragments present)
    let mesh_result = crate::core::mesh::consolidate(&r, !a.dry_run).unwrap_or_else(|_| json!({}));
    let arr = |k: &str| {
        mesh_result
            .get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    critical.extend(arr("critical"));
    warnings.extend(arr("warnings"));
    warnings.extend(unknown_atlas_uri_warnings(&r));

    // staging must be empty
    let staged = staging_files(&r, &staging_name);
    for p in &staged {
        critical.push(crit(
            "no_answerable_in_staging",
            &rel(&r, p),
            "staging is not empty — compile-in-place required before green",
        ));
    }

    // concept pages
    for path in iter_concept_md(&r, &staging_name) {
        if skip_pages {
            break;
        }
        let text = crate::util::read_text_lossy(&path).unwrap_or_default();
        let ignores = ignores_in(&text);
        let (meta, body) = match read_page(&path, &sv) {
            Ok(v) => v,
            Err(PageError::Frontmatter(e)) => {
                critical.push(crit("frontmatter", &rel(&r, &path), e.0));
                continue;
            }
            Err(PageError::Os(_)) => continue,
        };
        if is_reserved(&path) {
            continue;
        }
        if focused {
            if !meta.is_empty() {
                if !in_focus(&path, &meta, want_type_s, fp) {
                    continue;
                }
            } else {
                if want_type_s.is_some() {
                    continue;
                }
                if let Some(fp) = fp
                    && !paths::resolve(&path).starts_with(fp)
                {
                    continue;
                }
            }
            focused_pages.push(json!({
                "path": rel(&r, &path),
                "title": ostr(meta.get("title")),
                "type": ostr(meta.get("type")),
            }));
        }
        if meta.is_empty() {
            if !ignores.contains("frontmatter") {
                critical.push(crit("frontmatter", &rel(&r, &path), "missing frontmatter"));
            }
            continue;
        }
        if sget(&meta, "type").is_empty() && !ignores.contains("frontmatter") && !ignores.contains("okf_compliance") {
            critical.push(crit("okf_compliance", &rel(&r, &path), "missing type"));
        }
        if is_just_links(&body, min_body.max(0) as usize) && !ignores.contains("not_just_links") {
            critical.push(crit(
                "not_just_links",
                &rel(&r, &path),
                format!("body has < {min_body} non-link prose chars (thin / link-list page)"),
            ));
        }
        for issue in check_internal_links(&r, &path, &body) {
            if !ignores.contains("internal_links") {
                critical.push(issue);
            }
        }
        if !ignores.contains("relates_to") {
            critical.extend(check_relates_to(&r, &path, &meta));
        }
        if let Some(s) = sch.filter(|s| !s.is_empty()) {
            for issue in page_contract_issues(&r, &path, &meta, s) {
                if !ignores.contains(&ostr(issue.get("id"))) {
                    warnings.push(issue);
                }
            }
        }
    }

    if let Some(s) = sch.filter(|s| !s.is_empty()) {
        for tname in recommended_without_contract(s) {
            warnings.push(crit(
                "schema_type_contract",
                &contract_name,
                format!(
                    "recommended type '{tname}' has no templates.by_type frontmatter.required and is not types.unconstrained"
                ),
            ));
        }
    }

    // progressive disclosure
    let mut require_index = true;
    if let Some(s) = sch.filter(|s| !s.is_empty()) {
        let structure = s.get("structure").and_then(Value::as_object);
        require_index = structure
            .and_then(|st| st.get("require_index_in_folders"))
            .map(pyval::truthy)
            .unwrap_or(true);
    }
    if require_index {
        for d in folders_needing_index(&r, &staging_name) {
            warnings.push(crit(
                "index_md_present",
                &rel(&r, &d),
                "folder has concept pages but no index.md",
            ));
        }
    }
    if !r.join("index.md").is_file() {
        warnings.push(crit("index_md_present", "index.md", "root index.md missing"));
    }

    // Contract 0.14.0 checks: capabilities, raw, selectors, redirects, JDex, fleet policy.
    let v015 = compile_v015::run(
        &r,
        sch,
        raw_contract.as_ref(),
        &contract_name,
        &compile_v015::RunOpts {
            verify_payloads: a.verify_payloads,
            fleet_policy_src: a.fleet_policy.as_deref(),
            fleet_compliance: a.fleet_compliance,
            migration_check: a.migration_check,
            now: Some(now_dt),
            schema_v2_validated: raw_contract.as_ref().is_some_and(|c| schema_version(Some(c)) == "2.0"),
            write_cache: !a.dry_run && a.now.is_none(),
        },
    );
    critical.extend(v015.critical.iter().cloned().map(Value::Object));
    warnings.extend(v015.warnings.iter().cloned().map(Value::Object));
    info.extend(v015.info.iter().cloned().map(Value::Object));

    let mut index_info = Value::Null;
    if !focused && critical.is_empty() && recall_enabled(sch) {
        if a.dry_run {
            index_info = json!({"published": false, "reason": "dry_run"});
        } else {
            match crate::core::recall_index::publish_generation(&r, sch, false, None, false).map_err(|e| e.to_string())
            {
                Ok(v) => index_info = v,
                Err(e) => {
                    let index_path = crate::core::index_location::describe(&r, "fts5")
                        .ok()
                        .and_then(|d| d.get("index_dir").cloned())
                        .filter(pyval::truthy)
                        .map(|v| pyval::str_(&v))
                        .unwrap_or_else(|| ".atlas/indexes/fts5".into());
                    critical.push(crit(
                        "recall_index",
                        &index_path,
                        format!("failed to publish recall generation: {e}"),
                    ));
                }
            }
        }
    }

    let mut eligibility_info = Value::Null;
    let mut v015_active = false;
    if sch.is_some() {
        v015_active = a.fleet_policy.as_deref().is_some_and(|f| !f.is_empty())
            || crate::core::eligibility::is_active(&r, sch, None);
    }
    if v015_active && !a.dry_run && !focused && critical.is_empty() {
        let digest = v015.extras.get("_policy_digest").and_then(Value::as_str);
        match compile_v015::write_eligibility(&r, sch, digest) {
            Ok(v) => eligibility_info = v,
            Err(e) => info.push(json!({
                "id": "eligibility_manifest",
                "path": ".atlas/indexes/eligibility",
                "msg": format!("eligibility manifest not written: {e}"),
                "severity": "info",
            })),
        }
    }

    if !a.dry_run && !focused && critical.is_empty() {
        for item in crate::core::engine_preference::refresh_preferred(&r, sch) {
            if is_warning_level(&item) {
                warnings.push(item);
            } else {
                info.push(item);
            }
        }
    }

    if !a.dry_run {
        let guards = [
            crate::core::ignore_guard::ensure_indexes_ignored(&r),
            crate::core::ignore_guard::ensure_index_ignored(&r),
        ];
        for ignored in guards.into_iter().flatten().filter(pyval::truthy) {
            if is_warning_level(&ignored) {
                warnings.push(ignored);
            } else {
                info.push(ignored);
            }
        }
    }

    let mesh_get = |k: &str| mesh_result.get(k).cloned().unwrap_or(Value::Null);
    let mut result = Map::new();
    result.insert("root".into(), json!(paths::s(&r)));
    result.insert("ok".into(), json!(critical.is_empty()));
    result.insert("critical".into(), json!(critical));
    result.insert("warnings".into(), json!(warnings));
    result.insert("info".into(), json!(info));
    result.insert("staging_dir".into(), json!(staging_name));
    result.insert("staging_count".into(), json!(staged.len()));
    result.insert("type".into(), json!(want_type));
    result.insert("path".into(), json!(want_path));
    result.insert(
        "page_count".into(),
        if focused {
            json!(focused_pages.len())
        } else {
            Value::Null
        },
    );
    result.insert("pages".into(), if focused { json!(focused_pages) } else { Value::Null });
    result.insert(
        "mesh".into(),
        json!({
            "fragment_count": mesh_result.get("fragment_count").cloned().unwrap_or(json!(0)),
            "written": mesh_get("written"),
            "atlas_count": mesh_get("atlas_count"),
            "note": mesh_get("note"),
        }),
    );
    result.insert("recall_index".into(), index_info);
    result.insert("dry_run".into(), json!(a.dry_run));
    result.insert("memory_rung".into(), json!(memory_rung_v));
    if v015_active {
        let ex = |k: &str| v015.extras.get(k).cloned().unwrap_or(Value::Null);
        result.insert("capabilities".into(), ex("capabilities"));
        result.insert("policy".into(), ex("policy"));
        result.insert("jdex".into(), ex("jdex"));
        result.insert("raw".into(), ex("raw"));
        result.insert("eligibility".into(), eligibility_info);
    }

    if a.as_json {
        out::json2(&Value::Object(result));
    } else {
        out::println(&format!("atlas validate — root={}", paths::s(&r)));
        if !critical.is_empty() {
            out::println(&format!("CRITICAL ({}):", critical.len()));
            for i in &critical {
                out::println(&line(i));
            }
        }
        if !warnings.is_empty() {
            out::println(&format!("WARNINGS ({}):", warnings.len()));
            for i in &warnings {
                out::println(&line(i));
            }
        }
        if !info.is_empty() {
            out::println(&format!("INFO ({}):", info.len()));
            for i in &info {
                out::println(&line(i));
            }
        }
        let mesh_note = mesh_result
            .get("written")
            .filter(|v| pyval::truthy(v))
            .or_else(|| mesh_result.get("note"))
            .filter(|v| pyval::truthy(v));
        if let Some(n) = mesh_note {
            out::println(&format!("mesh: {}", pyval::str_(n)));
        }
        let blocking = warnings.iter().any(|i| !non_blocking_warning(&id_of(i)));
        if critical.is_empty() && warnings.is_empty() && info.is_empty() {
            out::println("ok — no issues");
        } else if critical.is_empty() && warnings.is_empty() {
            out::println("ok — informational findings only");
        } else if critical.is_empty() && !blocking {
            out::println("ok — non-blocking external dependency warnings only");
        } else if critical.is_empty() {
            out::println("ok — warnings only");
        } else {
            out::println("FAIL — critical issues present");
        }
        if focused {
            let mut bits = Vec::new();
            if let Some(t) = want_type_s {
                bits.push(format!("type={t}"));
            }
            if let Some(p) = want_path_s {
                bits.push(format!("path={p}"));
            }
            bits.push(format!("pages={}", focused_pages.len()));
            out::println(&format!("scope: {}", bits.join(" ")));
            for h in &focused_pages {
                let title = ostr(h.get("title"));
                let title = if title.is_empty() {
                    String::new()
                } else {
                    format!("  {title}")
                };
                out::println(&format!("  {}{title}", ostr(h.get("path"))));
            }
        }
    }

    if !critical.is_empty() {
        return 2;
    }
    if warnings.iter().any(|i| !non_blocking_warning(&id_of(i))) {
        return 1;
    }
    0
}

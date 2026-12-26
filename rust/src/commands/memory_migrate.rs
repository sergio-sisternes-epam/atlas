//! Port of `scripts/atlas_cli/commands/memory_migrate.py`.
//!
//! `atlas memory-migrate` — the pre-beta -> current contract-file migration
//! path (SCHEMA.json -> CONTRACT.json, missing folder schema pages and their
//! index cues), the empty unstamped beta.2 init alignment, and the opt-in
//! byte-preserving `--batch restamp`.

use crate::cli::Matches;
use crate::commands::init::FM_ONLY;
use crate::commands::validate::{MD_LINK, WIKILINK};
use crate::core::frontmatter::{Meta, PageError, read_page, split_fm, split_fm_v2};
use crate::core::jsonutil;
use crate::core::paths::{self, CONTRACT_NAME, RESERVED, SCHEMA_NAME, SKIP_DIRS, iter_concept_md, store_root};
use crate::core::pyval::{self, strip};
use crate::core::recall_config::schema_version;
use crate::core::schema::{
    BETA3_LAYERS, CAPABILITY_RELEASE, CURRENT_RELEASE, OLDER_CURRENT_STAMPS, classify_lineage, find_contract_path,
    is_unstamped_full_beta2_init, skill_root, staging_dir_name,
};
use crate::core::schema_upgrade::{
    LOCK_NAME, MEMORY_MIGRATE_LOCK_TAG, acquire_store_lock, lock_held_message, release_store_lock,
};
use crate::out;
use crate::pyjson::{self, py_repr_str};
use crate::pyyaml_dump::{DumpOpts, safe_dump};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

type Obj = Map<String, Value>;

const REFUSE_BATCH_TOKENS: [&str; 2] = ["", "migrate everything"];
const LEGACY_BATCH: &str = "contract-file";
const RESTAMP_BATCH: &str = "restamp";
const SUPPORTED_BATCHES: [&str; 2] = [LEGACY_BATCH, RESTAMP_BATCH];
const MEMORY_PAGE_TYPES: [&str; 3] = ["memory", "gist", "frame"];
const BETA2_CONTENT_TYPES: [&str; 4] = ["frame", "gist", "page", "memory"];
const RETIRED_BETA2_TYPES: [&str; 2] = ["frame", "page"];
const CURRENT_LAYER_TYPES: [&str; 2] = ["schema", "memory"];
const SCHEMA_PAGE_BODY: &str =
    "This schema page groups the gists in this folder for consistent navigation and interpretation.";
const FRAME_DESCRIPTION_NEXT_STEP: &str = "make the description a plain scalar the reader round-trips, then re-run \
     `atlas memory-migrate --operation apply --batch contract-file`";

pub fn run(m: &Matches) -> i32 {
    run_args(
        m.str("root").as_deref(),
        &m.str("operation").unwrap_or_default(),
        m.str("batch").as_deref(),
        m.json(),
    )
}

/// `os.path.realpath` (non-strict): like `paths::resolve`, but a symlink whose
/// target is missing is still followed, as Python does.
fn realpath(p: &Path) -> PathBuf {
    fn walk(p: &Path, depth: usize) -> PathBuf {
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            paths::cwd().join(p)
        };
        let mut out = PathBuf::from("/");
        for comp in abs.components() {
            match comp {
                std::path::Component::RootDir | std::path::Component::Prefix(_) | std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    out.pop();
                }
                std::path::Component::Normal(n) => {
                    out.push(n);
                    if depth < 40
                        && let Ok(target) = std::fs::read_link(&out)
                    {
                        let base = out.parent().map(Path::to_path_buf).unwrap_or_default();
                        out = walk(&base.join(target), depth + 1);
                    }
                }
            }
        }
        out
    }
    walk(p, 0)
}

/// `rel(root, path)` resolved the way Python's `Path.resolve()` does.
fn rel(root: &Path, path: &Path) -> String {
    paths::relative_to(&realpath(path), &realpath(root)).unwrap_or_else(|| paths::s(path))
}

fn sget<'a>(m: &'a Obj, k: &str) -> Option<&'a Value> {
    m.get(k)
}

/// `str(meta.get(key) or "").strip()`
fn type_of(meta: &Meta) -> String {
    strip(&pyval::str_or_empty(meta.get("type"))).to_string()
}

fn obj(v: Value) -> Obj {
    match v {
        Value::Object(m) => m,
        _ => Obj::new(),
    }
}

fn finding(id: &str, path: &str, msg: &str) -> Value {
    json!({"id": id, "path": path, "msg": msg})
}

/// `init._by_type_block(name)`.
fn by_type_block(tname: &str) -> Value {
    let required: &[&str] = FM_ONLY
        .iter()
        .find(|(n, _)| *n == tname)
        .map(|(_, r)| *r)
        .unwrap_or(&["type", "title", "created"]);
    json!({
        "file": format!("templates/{tname}.md"),
        "frontmatter": {"required": required, "recommended": []},
        "sections": {"required": [], "recommended": []},
    })
}

fn read_concept_pages(root: &Path, schema: &Obj) -> Vec<(PathBuf, Meta)> {
    let mut pages = Vec::new();
    let version = schema_version(Some(schema));
    for path in iter_concept_md(root, &staging_dir_name(Some(schema))) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if RESERVED.contains(&name.as_str()) {
            continue;
        }
        // Python lets an OSError escape here; the port skips the page.
        let Ok((meta, _)) = read_page(&path, &version) else {
            continue;
        };
        if !meta.is_empty() {
            pages.push((path, meta));
        }
    }
    pages
}

fn folder_of(root: &Path, path: &Path) -> String {
    let parent = path.parent().unwrap_or(Path::new(""));
    paths::relative_to(&paths::resolve(parent), &paths::resolve(root)).unwrap_or_else(|| paths::s(parent))
}

type SchemaAdditions = Vec<(PathBuf, Vec<String>)>;

fn schema_pages_to_create(root: &Path, pages: &[(PathBuf, Meta)]) -> Result<SchemaAdditions, Value> {
    let mut gists_by_folder: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut schemas_by_folder: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (path, meta) in pages {
        let folder = folder_of(root, path);
        let ptype = type_of(meta);
        if ptype == "gist" {
            gists_by_folder.entry(folder).or_default().push(rel(root, path));
        } else if ptype == "schema" {
            schemas_by_folder.entry(folder).or_default().push(rel(root, path));
        }
    }
    let folders: BTreeSet<&String> = gists_by_folder.keys().chain(schemas_by_folder.keys()).collect();
    let mut additions = Vec::new();
    for folder in folders {
        let has_schemas = schemas_by_folder.get(folder).is_some_and(|v| !v.is_empty());
        let mut gist_paths = gists_by_folder.get(folder).cloned().unwrap_or_default();
        gist_paths.sort();
        if gist_paths.is_empty() || has_schemas {
            continue;
        }
        let parts: Vec<&str> = if folder == "." {
            vec![]
        } else {
            folder.split('/').collect()
        };
        let mut directory = root.to_path_buf();
        for p in &parts {
            directory.push(p);
        }
        let target = directory.join("schema.schema.md");
        let mut current = root.to_path_buf();
        let mut has_symlink_component = current.is_symlink();
        for part in &parts {
            current.push(part);
            has_symlink_component = has_symlink_component || current.is_symlink();
        }
        let shown = rel(root, &target);
        if has_symlink_component || target.is_symlink() {
            return Err(finding(
                "schema_symlink",
                &shown,
                &format!("{shown} would be written through a symlink; refusing"),
            ));
        }
        if target.exists() {
            return Err(finding(
                "schema_path_exists",
                &shown,
                &format!("{shown} already exists; refusing to overwrite it"),
            ));
        }
        let index_path = directory.join("index.md");
        if index_path.is_symlink() {
            let shown = rel(root, &index_path);
            return Err(finding(
                "schema_symlink",
                &shown,
                &format!("{shown} is a symlink; refusing to write through it"),
            ));
        }
        additions.push((target, gist_paths));
    }
    Ok(additions)
}

fn write_schema_page(path: &Path, gist_paths: &[String]) -> std::io::Result<()> {
    let relates: String = gist_paths
        .iter()
        .map(|g| {
            format!(
                "  - path: {}\n    kind: related\n",
                pyjson::dumps_with(&Value::String(g.clone()), &pyjson::Opts::default().unicode())
            )
        })
        .collect();
    std::fs::write(
        path,
        format!(
            "---\ntype: schema\ntitle: Gist schema\ncreated: 2026-10-04\nrelates_to:\n{relates}---\n\n{SCHEMA_PAGE_BODY}\n"
        ),
    )
}

fn schema_cue_exists(index_path: &Path, schema_path: &Path, index_text: &str) -> bool {
    let mut targets: Vec<String> = Vec::new();
    for c in MD_LINK.captures_iter(index_text) {
        // Python raises IndexError on a whitespace-only destination; skip it.
        if let Some(first) = strip(&c[2]).split_whitespace().next() {
            targets.push(first.trim_matches(|ch| ch == '"' || ch == '\'').to_string());
        }
    }
    for c in WIKILINK.captures_iter(index_text) {
        targets.push(strip(&c[1]).to_string());
    }
    let dir = index_path.parent().unwrap_or(Path::new(""));
    let want = paths::resolve(schema_path);
    for target in targets {
        if ["http://", "https://", "atlas://", "#"]
            .iter()
            .any(|p| target.starts_with(p))
        {
            continue;
        }
        let local = target.split('#').next().unwrap_or("").split('?').next().unwrap_or("");
        if local.is_empty() {
            continue;
        }
        if paths::resolve(&dir.join(local)) == want {
            return true;
        }
    }
    false
}

fn converted_frame_text(meta: &Meta, body: &str, gist_paths: &[String], version: &str) -> Result<String, String> {
    let mut converted = meta.clone();
    converted.insert("type".into(), Value::String("schema".into()));
    let relates = converted.get("relates_to").cloned().unwrap_or(Value::Array(vec![]));
    let Value::Array(mut relates) = relates else {
        return Err("relates_to is not a list".into());
    };
    for gist_path in gist_paths {
        let present = relates.iter().any(|item| {
            item.as_object().is_some_and(|o| {
                o.get("path").and_then(Value::as_str) == Some(gist_path.as_str()) && {
                    let k = o.get("kind").filter(|v| pyval::truthy(v)).or_else(|| o.get("role"));
                    strip(&pyval::str_or_empty(k)).to_lowercase() == "related"
                }
            })
        });
        if !present {
            relates.push(json!({"path": gist_path, "kind": "related"}));
        }
    }
    converted.insert("relates_to".into(), Value::Array(relates));
    let fm = safe_dump(
        &Value::Object(converted.clone()),
        &DumpOpts {
            sort_keys: false,
            allow_unicode: true,
            default_flow_style: false,
            width: 1_000_000_000,
        },
    );
    let text = format!("---\n{fm}---{body}");
    let round_trip = if version == "2.0" {
        split_fm_v2(&text).map_err(|e| e.0)?.0
    } else {
        split_fm(&text).0
    };
    if !pyval::map_eq(&round_trip, &converted) {
        return Err("frontmatter cannot be serialized without losing values".into());
    }
    Ok(text)
}

fn write_frame_operator_steps(root: &Path, frame: &Path, description: &str) -> Result<(), String> {
    let staging = root.join("staging");
    let steps = staging.join("memory-migrate-operator-steps.md");
    if staging.is_symlink() || steps.is_symlink() {
        return Err("refusing to write operator steps through a symlink".into());
    }
    std::fs::create_dir_all(&staging).map_err(|e| jsonutil::oserror(&e, &staging))?;
    std::fs::write(
        &steps,
        format!(
            "# Memory migration operator steps\n\nFrame: {}\n\nOriginal description (verbatim):\n\n{description}\n\nNext step: {FRAME_DESCRIPTION_NEXT_STEP}.\n",
            rel(root, frame)
        ),
    )
    .map_err(|e| jsonutil::oserror(&e, &steps))
}

/// Resolve a store-relative path that contains no symlink component.
fn store_path(root: &Path, raw: &str) -> Result<PathBuf, String> {
    let text = strip(raw).replace('\\', "/");
    let bad = || format!("template path {} is not inside the store", py_repr_str(raw));
    if text.is_empty() || text.starts_with('/') {
        return Err(bad());
    }
    let parts: Vec<&str> = text.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.iter().any(|p| *p == "." || *p == "..") {
        return Err(bad());
    }
    let mut current = root.to_path_buf();
    if current.is_symlink() {
        return Err("store root is a symlink".into());
    }
    for part in parts {
        current.push(part);
        if current.is_symlink() {
            return Err(format!("template path {} contains a symlink", py_repr_str(raw)));
        }
    }
    let resolved = paths::resolve(&current);
    let root_resolved = paths::resolve(root);
    if resolved != root_resolved && !resolved.starts_with(&root_resolved) {
        return Err(format!("template path {} escapes the store", py_repr_str(raw)));
    }
    Ok(current)
}

fn templates_directory(root: &Path, templates: &Obj) -> Result<PathBuf, String> {
    let raw = match templates.get("directory") {
        Some(Value::String(s)) if !strip(s).is_empty() => s,
        _ => return Err("templates.directory is missing".into()),
    };
    let directory = store_path(root, strip(raw).trim_matches('/'))?;
    if directory == root {
        return Err("templates.directory must be a directory inside the store".into());
    }
    if directory.exists() && !directory.is_dir() {
        return Err("templates.directory is not a directory".into());
    }
    Ok(directory)
}

/// Drop frame/page and ensure schema/memory, preserving other types in order.
fn rewrite_recommended(recommended: &[String]) -> Vec<String> {
    let replacement = |s: &str| match s {
        "frame" => Some("schema"),
        "page" => Some("memory"),
        _ => None,
    };
    let mut rewritten: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in recommended {
        if let Some(repl) = replacement(item) {
            if recommended.iter().any(|r| r == repl) || seen.contains(repl) {
                continue;
            }
            rewritten.push(repl.to_string());
            seen.insert(repl.to_string());
            continue;
        }
        if !seen.contains(item) {
            rewritten.push(item.clone());
            seen.insert(item.clone());
        }
    }
    for name in CURRENT_LAYER_TYPES {
        if !seen.contains(name) {
            rewritten.push(name.to_string());
            seen.insert(name.to_string());
        }
    }
    rewritten
}

/// Align templates and types.recommended with the blocks `atlas init` writes.
fn normalize_beta2_contract(schema: &mut Obj) -> Result<(), String> {
    let Some(Value::Object(types)) = schema.get_mut("types") else {
        return Err("types is not an object".into());
    };
    let recommended: Vec<String> = match types.get("recommended") {
        Some(Value::Array(a)) if a.iter().all(Value::is_string) => {
            a.iter().map(|v| v.as_str().unwrap_or_default().to_string()).collect()
        }
        _ => return Err("types.recommended is not a list of strings".into()),
    };
    types.insert("recommended".into(), json!(rewrite_recommended(&recommended)));
    if types.contains_key("unconstrained") {
        let Some(Value::Array(unconstrained)) = types.get("unconstrained") else {
            return Err("types.unconstrained is not a list".into());
        };
        let kept: Vec<Value> = unconstrained
            .iter()
            .filter(|v| !v.as_str().is_some_and(|s| RETIRED_BETA2_TYPES.contains(&s)))
            .cloned()
            .collect();
        types.insert("unconstrained".into(), Value::Array(kept));
    }
    let Some(Value::Object(templates)) = schema.get_mut("templates") else {
        return Err("templates is not an object".into());
    };
    let Some(Value::Object(by_type)) = templates.get_mut("by_type") else {
        return Err("templates.by_type is not an object".into());
    };
    for name in RETIRED_BETA2_TYPES {
        by_type.shift_remove(name);
    }
    for name in CURRENT_LAYER_TYPES {
        if !by_type.contains_key(name) {
            by_type.insert(name.into(), by_type_block(name));
        }
    }
    Ok(())
}

fn ambiguous(shown: &str, msg: String) -> Value {
    finding("beta2_content_ambiguous", shown, &msg)
}

/// Return the blocking concept paths, or a finding when the store cannot be
/// proved free of frame/gist/page/memory content pages.
fn beta2_content_pages(root: &Path, schema: &Obj) -> Result<Vec<String>, Value> {
    let staging = staging_dir_name(Some(schema));
    let version = schema_version(Some(schema));
    let mut skip_roots: HashSet<&str> = SKIP_DIRS.iter().copied().collect();
    skip_roots.insert(&staging);
    let mut blockers = Vec::new();
    let root_resolved = paths::resolve(root);
    let mut all = super::validate::checks::py_rglob(root, &|n: &str| n.ends_with(".md"));
    all.sort();
    for path in all {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if RESERVED.contains(&name.as_str()) || name.ends_with(".raw.md") {
            continue;
        }
        let Ok(relp) = path.strip_prefix(root) else {
            return Err(ambiguous(
                &name,
                format!("{name} cannot be classified as a concept page; refusing"),
            ));
        };
        if let Some(first) = relp.components().next()
            && skip_roots.contains(first.as_os_str().to_string_lossy().as_ref())
        {
            continue;
        }
        let shown = rel(root, &path);
        let resolved_ok = std::fs::canonicalize(&path)
            .map(|r| r.starts_with(&root_resolved))
            .unwrap_or_else(|_| paths::resolve(&path).starts_with(&root_resolved));
        if !resolved_ok {
            return Err(ambiguous(
                &shown,
                format!("{shown} is a symlink that cannot be classified; refusing"),
            ));
        }
        if path.is_symlink() && !path.is_file() {
            return Err(ambiguous(
                &shown,
                format!(
                    "{shown} is a symlink that is not a readable concept page; refusing to classify beta.2 content pages"
                ),
            ));
        }
        if !path.is_file() {
            continue;
        }
        let meta = match read_page(&path, &version) {
            Ok((meta, _)) => meta,
            Err(e) => {
                let e = match e {
                    PageError::Frontmatter(f) => f.0,
                    PageError::Os(s) => s,
                };
                return Err(ambiguous(&shown, format!("cannot classify {shown}: {e}")));
            }
        };
        if meta.is_empty() {
            continue;
        }
        let raw_type = match meta.get("type") {
            None | Some(Value::Null) => continue,
            Some(Value::String(s)) if s.is_empty() => continue,
            Some(Value::String(s)) => s.clone(),
            Some(_) => {
                return Err(ambiguous(
                    &shown,
                    format!(
                        "{shown} has a non-string type; refusing to treat the store as free of frame, gist, page, and memory content"
                    ),
                ));
            }
        };
        if BETA2_CONTENT_TYPES.contains(&strip(&raw_type).to_lowercase().as_str()) {
            blockers.push(shown);
        }
    }
    Ok(blockers)
}

fn by_type_files(root: &Path, by_type: &Obj, names: Option<&[String]>) -> Result<Vec<PathBuf>, String> {
    let mut files: Vec<PathBuf> = Vec::new();
    let items: Vec<(String, Option<&Value>)> = match names {
        None => by_type.iter().map(|(k, v)| (k.clone(), Some(v))).collect(),
        Some(ns) => ns.iter().map(|n| (n.clone(), by_type.get(n))).collect(),
    };
    for (type_name, block) in items {
        let Some(Value::Object(block)) = block else {
            continue;
        };
        let file_field = match block.get("file") {
            None | Some(Value::Null) => continue,
            Some(Value::String(s)) if !strip(s).is_empty() => s,
            Some(_) => return Err(format!("templates.by_type.{type_name}.file is not a path")),
        };
        let p = store_path(root, file_field)?;
        if !files.contains(&p) {
            files.push(p);
        }
    }
    Ok(files)
}

type TemplatePlan = (Vec<PathBuf>, Vec<(PathBuf, Vec<u8>)>);

/// Plan template-file deletes and package copies. Reads bytes; writes nothing.
fn plan_beta2_template_files(root: &Path, original: &Obj, normalized: &Obj) -> Result<TemplatePlan, String> {
    let Some(Value::Object(templates)) = original.get("templates") else {
        return Err("templates is not an object".into());
    };
    let templates_dir = templates_directory(root, templates)?;
    let Some(Value::Object(by_type)) = templates.get("by_type") else {
        return Err("templates.by_type is not an object".into());
    };
    let Some(Value::Object(normalized_templates)) = normalized.get("templates") else {
        return Err("templates is not an object".into());
    };
    let Some(Value::Object(normalized_by_type)) = normalized_templates.get("by_type") else {
        return Err("templates.by_type is not an object".into());
    };
    let under = |p: &Path| p != templates_dir && p.starts_with(&templates_dir);

    let mut deletes: Vec<PathBuf> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut add_delete = |path: PathBuf, deletes: &mut Vec<PathBuf>| -> Result<(), String> {
        if seen.contains(&path) {
            return Ok(());
        }
        if !under(&path) {
            return Err(format!("{} is outside templates.directory", rel(root, &path)));
        }
        if path.is_symlink() {
            return Err(format!("{} is a symlink; refusing to delete it", rel(root, &path)));
        }
        if path.exists() && !path.is_file() {
            return Err(format!("{} is not a file", rel(root, &path)));
        }
        seen.push(path.clone());
        if path.is_file() {
            deletes.push(path);
        }
        Ok(())
    };
    for name in ["frame.md", "page.md"] {
        let candidate = templates_dir.join(name);
        if candidate.exists() || candidate.is_symlink() {
            add_delete(candidate, &mut deletes)?;
        }
    }
    let retired: Vec<String> = RETIRED_BETA2_TYPES.iter().map(|s| s.to_string()).collect();
    for path in by_type_files(root, by_type, Some(&retired))? {
        add_delete(path, &mut deletes)?;
    }
    let seen: Vec<PathBuf> = {
        let mut s: Vec<PathBuf> = Vec::new();
        for name in ["frame.md", "page.md"] {
            let c = templates_dir.join(name);
            if c.exists() || c.is_symlink() {
                s.push(c);
            }
        }
        s.extend(by_type_files(root, by_type, Some(&retired))?);
        s
    };

    let kept_names: Vec<String> = by_type
        .keys()
        .filter(|n| !RETIRED_BETA2_TYPES.contains(&n.as_str()))
        .cloned()
        .collect();
    let mut kept_files = by_type_files(root, by_type, Some(&kept_names))?;
    let norm_names: Vec<String> = normalized_by_type.keys().cloned().collect();
    kept_files.extend(by_type_files(root, normalized_by_type, Some(&norm_names))?);
    let overlap: Vec<&PathBuf> = deletes.iter().filter(|p| kept_files.contains(p)).collect();
    if !overlap.is_empty() {
        return Err(format!(
            "a kept template file is also a frame or page template: {}",
            overlap.iter().map(|p| rel(root, p)).collect::<Vec<_>>().join(", ")
        ));
    }

    let mut copies = Vec::new();
    let package_dir = skill_root().map(|s| s.join("references").join("templates"));
    for type_name in CURRENT_LAYER_TYPES {
        let Some(Value::Object(block)) = normalized_by_type.get(type_name) else {
            return Err(format!("templates.by_type.{type_name} is missing after normalisation"));
        };
        let file_field = match block.get("file") {
            Some(Value::String(s)) if !strip(s).is_empty() => s,
            _ => return Err(format!("templates.by_type.{type_name}.file is not a path")),
        };
        let dest = store_path(root, file_field)?;
        if !under(&dest) {
            return Err(format!("{file_field} is outside templates.directory"));
        }
        if seen.contains(&dest) {
            return Err(format!("{file_field} is also scheduled for deletion"));
        }
        if dest.is_symlink() {
            return Err(format!("{} is a symlink; refusing to replace it", rel(root, &dest)));
        }
        if dest.exists() {
            if !dest.is_file() {
                return Err(format!("{} is not a file", rel(root, &dest)));
            }
            continue;
        }
        let missing = || format!("package template {type_name}.md is missing");
        let data = match &package_dir {
            Some(dir) => {
                let source = dir.join(format!("{type_name}.md"));
                if !source.is_file() || source.is_symlink() {
                    return Err(missing());
                }
                std::fs::read(&source).map_err(|e| jsonutil::oserror(&e, &source))?
            }
            None => crate::core::bundled::template(&format!("{type_name}.md"))
                .ok_or_else(missing)?
                .to_vec(),
        };
        copies.push((dest, data));
    }
    Ok((deletes, copies))
}

#[derive(Default)]
struct Beta2Status {
    matched: bool,
    eligible: bool,
    blockers: Vec<String>,
    finding: Option<Value>,
    deletes: Vec<PathBuf>,
    copies: Vec<(PathBuf, Vec<u8>)>,
}

/// Read-only eligibility for an unstamped full beta.2 init.
fn empty_beta2_migration_status(root: &Path, contract_name: &str, schema: &Obj) -> Beta2Status {
    let mut status = Beta2Status::default();
    if !is_unstamped_full_beta2_init(contract_name, schema) {
        return status;
    }
    status.matched = true;
    match beta2_content_pages(root, schema) {
        Err(f) => {
            status.finding = Some(f);
            return status;
        }
        Ok(b) => status.blockers = b,
    }
    if !status.blockers.is_empty() {
        return status;
    }
    let mut trial = schema.clone();
    let plan = normalize_beta2_contract(&mut trial).and_then(|_| plan_beta2_template_files(root, schema, &trial));
    match plan {
        Err(error) => {
            status.finding = Some(finding(
                "beta2_contract_ambiguous",
                contract_name,
                &format!("refusing to migrate this beta.2 init: {error}"),
            ));
        }
        Ok((deletes, copies)) => {
            status.deletes = deletes;
            status.copies = copies;
            status.eligible = true;
        }
    }
    status
}

/// Classify a store for `--batch restamp` without writing anything.
fn restamp_status(contract_name: &str, schema: &Obj, contract_lineage: &str) -> &'static str {
    if contract_name != CONTRACT_NAME || contract_lineage != "current" {
        return "refused";
    }
    let layers = sget(schema, "memory")
        .and_then(Value::as_object)
        .and_then(|m| m.get("layers"));
    if layers != Some(&json!(BETA3_LAYERS)) {
        return "refused";
    }
    match sget(schema, "atlas_release").and_then(Value::as_str) {
        Some(s) if s == CURRENT_RELEASE || s == CAPABILITY_RELEASE => "already",
        Some(s) if OLDER_CURRENT_STAMPS.contains(&s) => "eligible",
        _ => "refused",
    }
}

fn py_list_repr(items: &[&str]) -> String {
    format!(
        "[{}]",
        items.iter().map(|s| py_repr_str(s)).collect::<Vec<_>>().join(", ")
    )
}

fn restamp_refusal_msg(contract_name: &str, lineage: &str, atlas_release: Option<&Value>) -> String {
    let mut msg = format!(
        "--batch {RESTAMP_BATCH} only rewrites atlas_release on a current {CONTRACT_NAME} (layers {}) stamped {}; \
         this store is {contract_name} lineage {lineage} with atlas_release={} and was not rewritten",
        py_list_repr(&BETA3_LAYERS),
        OLDER_CURRENT_STAMPS.join(", "),
        pyval::repr_opt(atlas_release)
    );
    if lineage == "pre-beta" {
        msg += &format!("; pre-beta stores use --batch {LEGACY_BATCH}, which writes {CURRENT_RELEASE}");
    }
    msg
}

fn print(as_json: bool, payload: &Obj) {
    if as_json {
        out::json2(&Value::Object(payload.clone()));
        return;
    }
    let ok = pyval::truthy_opt(payload.get("ok"));
    out::println(&format!("atlas memory-migrate — {}", if ok { "ok" } else { "FAIL" }));
    if let Some(e) = payload.get("error").filter(|v| pyval::truthy(v)) {
        out::println(&pyval::str_(e));
    }
    if let Some(l) = payload.get("lineage").filter(|v| pyval::truthy(v)) {
        out::println(&format!("lineage: {}", pyval::str_(l)));
    }
    if let Some(v) = payload.get("contract_file_eligible") {
        out::println(&format!("contract_file_eligible: {}", pyval::truthy(v)));
    }
    if let Some(v) = payload.get("atlas_release") {
        out::println(&format!("atlas_release: {}", pyval::str_(v)));
    }
    if let Some(v) = payload.get("restamp_eligible") {
        out::println(&format!("restamp_eligible: {}", pyval::truthy(v)));
    }
    if let Some(Value::Array(notes)) = payload.get("notes") {
        for note in notes {
            out::println(&format!("note: {}", pyval::str_(note)));
        }
    }
}

fn emit(as_json: bool, payload: Value, code: i32) -> i32 {
    print(as_json, &obj(payload));
    code
}

fn unsupported_batch(r: &Path, contract_name: &str, lineage: &str, batch_value: &str, as_json: bool) -> i32 {
    emit(
        as_json,
        json!({
            "ok": false,
            "root": paths::s(r),
            "operation": "apply",
            "contract_file": contract_name,
            "lineage": lineage,
            "error": format!(
                "unsupported --batch {}; supported batches are {} (pre-beta or empty beta.2 init -> {CURRENT_RELEASE}) \
                 and {} (current store stamp -> {CURRENT_RELEASE})",
                py_repr_str(batch_value),
                py_repr_str(LEGACY_BATCH),
                py_repr_str(RESTAMP_BATCH)
            ),
        }),
        2,
    )
}

/// `run(root, operation, batch, as_json)`.
pub fn run_args(root: Option<&str>, operation: &str, batch: Option<&str>, as_json: bool) -> i32 {
    let r = store_root(root);
    if operation != "apply" || !r.is_dir() {
        return run_inner(&r, operation, batch, as_json);
    }
    let lock = match acquire_store_lock(&r, MEMORY_MIGRATE_LOCK_TAG) {
        Ok(l) => l,
        Err(e) => {
            let msg = if e.kind() == std::io::ErrorKind::AlreadyExists {
                lock_held_message(&r)
            } else {
                format!("cannot lock store: {}", jsonutil::oserror(&e, &r.join(LOCK_NAME)))
            };
            return emit(
                as_json,
                json!({"ok": false, "root": paths::s(&r), "operation": operation, "error": msg}),
                2,
            );
        }
    };
    let code = run_inner(&r, operation, batch, as_json);
    release_store_lock(&lock);
    code
}

fn fail_payload(r: &Path, contract_name: &str, lineage: &str, f: Value) -> Value {
    json!({
        "ok": false,
        "root": paths::s(r),
        "operation": "apply",
        "contract_file": contract_name,
        "lineage": lineage,
        "error": f["msg"].clone(),
        "findings": [f],
    })
}

fn run_inner(r: &Path, operation: &str, batch: Option<&str>, as_json: bool) -> i32 {
    let contract_path = match find_contract_path(r) {
        Ok(p) => p,
        Err(find_err) => {
            return emit(
                as_json,
                json!({
                    "ok": false,
                    "root": paths::s(r),
                    "operation": operation,
                    "error": find_err,
                    "findings": [finding("schema_present", &format!("{SCHEMA_NAME}|{CONTRACT_NAME}"), &find_err)],
                }),
                2,
            );
        }
    };
    let contract_name = contract_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Python lets a read error / UnicodeDecodeError escape here.
    let text = crate::util::read_text_lossy(&contract_path).unwrap_or_default();
    let mut schema = match jsonutil::loads(&text) {
        Err(e) => {
            return emit(
                as_json,
                json!({"ok": false, "root": paths::s(r), "operation": operation,
                       "error": format!("invalid JSON in {contract_name}: {}", e.0)}),
                2,
            );
        }
        Ok(Value::Object(m)) => m,
        Ok(_) => {
            return emit(
                as_json,
                json!({"ok": false, "root": paths::s(r), "operation": operation,
                       "error": format!("{contract_name} must be a JSON object")}),
                2,
            );
        }
    };

    let contract_lineage = classify_lineage(&contract_name, &schema);
    let mut lineage = contract_lineage;
    if lineage == "pre-beta"
        && read_concept_pages(r, &schema)
            .iter()
            .any(|(_, meta)| MEMORY_PAGE_TYPES.contains(&type_of(meta).as_str()))
    {
        lineage = "in-beta";
    }
    let beta2 = empty_beta2_migration_status(r, &contract_name, &schema);
    if beta2.eligible {
        lineage = "empty-beta2-init";
    }
    let restamp = restamp_status(&contract_name, &schema, contract_lineage);

    if operation == "assess" || operation == "inventory" {
        let mut notes: Vec<String> = vec!["write nothing".into()];
        if beta2.eligible {
            notes.push(
                "unstamped full beta.2 init with no frame, gist, page, or memory content pages; eligible for apply --batch contract-file"
                    .into(),
            );
        } else if beta2.matched && beta2.finding.is_some() {
            notes.push(pyval::str_(&beta2.finding.as_ref().unwrap()["msg"]));
        } else if beta2.matched && !beta2.blockers.is_empty() {
            notes.push(
                "unstamped full beta.2 init has frame, gist, page, or memory content pages; not eligible for apply"
                    .into(),
            );
        }
        if restamp == "eligible" {
            notes.push(format!(
                "current store with an older accepted stamp; eligible for apply --batch {RESTAMP_BATCH} (atlas_release -> {CURRENT_RELEASE})"
            ));
        } else if restamp == "already" {
            notes.push("already at current stamp".into());
        }
        let mut payload = obj(json!({
            "ok": true,
            "root": paths::s(r),
            "operation": operation,
            "contract_file": contract_name,
            "lineage": lineage,
            "contract_file_eligible": contract_lineage == "pre-beta" || beta2.eligible,
            "atlas_release": schema.get("atlas_release").cloned().unwrap_or(Value::Null),
            "restamp_eligible": restamp == "eligible",
            "notes": notes,
        }));
        if beta2.matched && beta2.finding.is_none() {
            payload.insert("beta_content_pages".into(), json!(beta2.blockers));
        }
        print(as_json, &payload);
        return 0;
    }

    if operation != "apply" {
        return emit(
            as_json,
            json!({"ok": false, "root": paths::s(r), "error": format!("unsupported --operation {operation}")}),
            2,
        );
    }

    // --- apply ---
    let batch_value = strip(batch.unwrap_or("")).to_string();
    if batch_value == RESTAMP_BATCH {
        return apply_restamp(r, &contract_path, &schema, lineage, restamp, as_json);
    }
    let lowered = batch_value.to_lowercase();
    if !REFUSE_BATCH_TOKENS.contains(&lowered.as_str()) && !SUPPORTED_BATCHES.contains(&batch_value.as_str()) {
        return unsupported_batch(r, &contract_name, lineage, &batch_value, as_json);
    }

    if contract_lineage == "current" {
        return emit(
            as_json,
            json!({
                "ok": true,
                "root": paths::s(r),
                "operation": "apply",
                "contract_file": contract_name,
                "lineage": lineage,
                "notes": ["already current; no-op write"],
            }),
            0,
        );
    }

    if contract_lineage == "in-beta" && !beta2.eligible {
        let (error, f) = match &beta2.finding {
            Some(f) => (f["msg"].clone(), f.clone()),
            None => (
                json!("in-beta stores are not eligible for the pre-beta -> current contract-file migration"),
                finding(
                    "in_beta_not_legacy",
                    &contract_name,
                    "apply is only for pre-beta stores, or an unstamped full beta.2 init with no frame, gist, page, or \
                     memory content pages; this store is already in-beta (atlas_release 0.13.0-beta/0.13.0-beta.2, \
                     memory.layers frame/gist/page or frame/gist/memory, or a full beta.2 init that already has those \
                     content pages) and was not rewritten",
                ),
            ),
        };
        return emit(
            as_json,
            json!({
                "ok": false,
                "root": paths::s(r),
                "operation": "apply",
                "contract_file": contract_name,
                "lineage": lineage,
                "contract_file_eligible": false,
                "error": error,
                "findings": [f],
            }),
            2,
        );
    }

    // contract_lineage == "pre-beta"
    if REFUSE_BATCH_TOKENS.contains(&lowered.as_str()) {
        return emit(
            as_json,
            json!({
                "ok": false,
                "root": paths::s(r),
                "operation": "apply",
                "contract_file": contract_name,
                "lineage": lineage,
                "error": "refusing an unscoped or unattested 'migrate everything' request; pass an explicit --batch",
                "findings": [finding(
                    "batch_required",
                    &contract_name,
                    "apply needs an explicit --batch; no batch or 'migrate everything' writes nothing",
                )],
            }),
            2,
        );
    }

    if batch_value != LEGACY_BATCH {
        return unsupported_batch(r, &contract_name, lineage, &batch_value, as_json);
    }

    let new_path = r.join(CONTRACT_NAME);
    if new_path.is_symlink() {
        let msg = format!("{CONTRACT_NAME} is a symlink; refusing to write through it");
        return emit(
            as_json,
            fail_payload(
                r,
                &contract_name,
                lineage,
                finding("contract_symlink", CONTRACT_NAME, &msg),
            ),
            2,
        );
    }

    let concept_pages = read_concept_pages(r, &schema);
    let schema_pages = match schema_pages_to_create(r, &concept_pages) {
        Ok(p) => p,
        Err(f) => return emit(as_json, fail_payload(r, &contract_name, lineage, f), 2),
    };

    let version = schema_version(Some(&schema));
    let mut index_updates: Vec<(PathBuf, String)> = Vec::new();
    let mut replaced_frames: Vec<PathBuf> = Vec::new();
    let mut converted_frames: Vec<(PathBuf, String)> = Vec::new();
    let created_schema_paths: Vec<&PathBuf> = schema_pages.iter().map(|(p, _)| p).collect();
    let mut schema_cue_pages: Vec<(PathBuf, Meta)> = concept_pages
        .iter()
        .filter(|(_, meta)| type_of(meta) == "schema")
        .cloned()
        .collect();
    for (p, _) in &schema_pages {
        schema_cue_pages.push((p.clone(), obj(json!({"title": "Gist schema"}))));
    }
    for (schema_path, schema_meta) in &schema_cue_pages {
        if created_schema_paths.contains(&schema_path) {
            let legacy_frame = schema_path.parent().unwrap_or(Path::new("")).join("frame.md");
            if legacy_frame.is_symlink() {
                let shown = rel(r, &legacy_frame);
                let msg = format!("{shown} is a symlink; refusing to replace it");
                return emit(
                    as_json,
                    fail_payload(r, &contract_name, lineage, finding("schema_symlink", &shown, &msg)),
                    2,
                );
            }
            if legacy_frame.is_file() {
                let (legacy_meta, legacy_body, frame_error) = match read_page(&legacy_frame, &version) {
                    Ok((m, b)) => (m, b, "frontmatter is missing or unreadable".to_string()),
                    Err(e) => (Meta::new(), String::new(), e.to_string()),
                };
                let shown = rel(r, &legacy_frame);
                if legacy_meta.is_empty() {
                    let msg = format!("manual migration is required for {shown}: {frame_error}");
                    return emit(
                        as_json,
                        fail_payload(
                            r,
                            &contract_name,
                            lineage,
                            finding("schema_manual_migration", &shown, &msg),
                        ),
                        2,
                    );
                }
                if type_of(&legacy_meta) == "frame" {
                    let gists = &schema_pages.iter().find(|(p, _)| p == schema_path).unwrap().1;
                    match converted_frame_text(&legacy_meta, &legacy_body, gists, &version) {
                        Ok(t) => converted_frames.push((schema_path.clone(), t)),
                        Err(error) => {
                            let mut msg = format!(
                                "manual migration is required for {shown}: frontmatter cannot be preserved ({error})"
                            );
                            let description = legacy_meta.get("description").map(pyval::str_).unwrap_or_default();
                            if let Err(steps_error) = write_frame_operator_steps(r, &legacy_frame, &description) {
                                msg += &format!("; cannot write operator steps: {steps_error}");
                            }
                            return emit(
                                as_json,
                                fail_payload(
                                    r,
                                    &contract_name,
                                    lineage,
                                    finding("frame_description_not_round_trippable", &shown, &msg),
                                ),
                                2,
                            );
                        }
                    }
                    replaced_frames.push(legacy_frame);
                }
            }
        }
        let index_path = schema_path.parent().unwrap_or(Path::new("")).join("index.md");
        if index_path.is_symlink() {
            let shown = rel(r, &index_path);
            let msg = format!("{shown} is a symlink; refusing to write through it");
            return emit(
                as_json,
                fail_payload(r, &contract_name, lineage, finding("schema_symlink", &shown, &msg)),
                2,
            );
        }
        let pos = index_updates.iter().position(|(p, _)| *p == index_path);
        let mut index_text = match pos {
            Some(i) => index_updates[i].1.clone(),
            None if index_path.exists() => match std::fs::read(&index_path) {
                // Python's strict decode would raise UnicodeDecodeError; the port decodes lossily.
                Ok(b) => String::from_utf8_lossy(&b).into_owned(),
                Err(e) => {
                    return emit(
                        as_json,
                        json!({
                            "ok": false,
                            "root": paths::s(r),
                            "operation": "apply",
                            "contract_file": contract_name,
                            "lineage": lineage,
                            "error": format!("cannot read {}: {}", rel(r, &index_path), jsonutil::oserror(&e, &index_path)),
                        }),
                        2,
                    );
                }
            },
            None => String::new(),
        };
        if !schema_cue_exists(&index_path, schema_path, &index_text) {
            let title = match schema_meta.get("title") {
                Some(Value::String(t)) if !strip(t).is_empty() => t.clone(),
                _ => "Gist schema".to_string(),
            };
            let name = schema_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let cue = format!("- [{title}](./{name})");
            let sep = if strip(&index_text).is_empty() { "" } else { "\n\n" };
            index_text = format!("{}{sep}{cue}\n", pyval::rstrip(&index_text));
        }
        match pos {
            Some(i) => index_updates[i].1 = index_text,
            None => index_updates.push((index_path, index_text)),
        }
    }

    schema.insert("atlas_release".into(), json!(CURRENT_RELEASE));
    let mut memory = match schema.get("memory") {
        Some(Value::Object(m)) => m.clone(),
        _ => Obj::new(),
    };
    memory.insert("layers".into(), json!(BETA3_LAYERS));
    schema.insert("memory".into(), Value::Object(memory));
    if beta2.eligible
        && let Err(error) = normalize_beta2_contract(&mut schema)
    {
        let msg = format!("refusing to migrate this beta.2 init: {error}");
        return emit(
            as_json,
            json!({
                "ok": false,
                "root": paths::s(r),
                "operation": "apply",
                "contract_file": contract_name,
                "lineage": lineage,
                "contract_file_eligible": false,
                "error": msg,
                "findings": [finding("beta2_contract_ambiguous", &contract_name, &msg)],
            }),
            2,
        );
    }
    let mut created_templates: Vec<&PathBuf> = Vec::new();
    let write_result = (|| -> Result<(), String> {
        for (dest, data) in &beta2.copies {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| jsonutil::oserror(&e, parent))?;
            }
            if dest.exists() || dest.is_symlink() {
                return Err(format!("{} changed before it could be written", rel(r, dest)));
            }
            std::fs::write(dest, data).map_err(|e| jsonutil::oserror(&e, dest))?;
            created_templates.push(dest);
        }
        std::fs::write(&new_path, pyjson::dumps2(&Value::Object(schema.clone())) + "\n")
            .map_err(|e| jsonutil::oserror(&e, &new_path))
    })();
    if let Err(error) = write_result {
        for created in created_templates.iter().rev() {
            if created.is_file() && !created.is_symlink() {
                let _ = std::fs::remove_file(created);
            }
        }
        if contract_path != new_path && new_path.is_file() && !new_path.is_symlink() {
            let _ = std::fs::remove_file(&new_path);
        }
        let id = if beta2.eligible {
            "beta2_contract_ambiguous"
        } else {
            "contract_write"
        };
        let msg = format!("refusing to leave a partial migration: {error}");
        return emit(
            as_json,
            json!({
                "ok": false,
                "root": paths::s(r),
                "operation": "apply",
                "contract_file": contract_name,
                "lineage": lineage,
                "contract_file_eligible": false,
                "error": msg,
                "findings": [finding(id, &contract_name, &msg)],
            }),
            2,
        );
    }
    // Python lets OSErrors from the remaining writes escape; the port ignores them.
    if contract_path != new_path {
        let _ = std::fs::remove_file(&contract_path);
    }
    for retired in &beta2.deletes {
        if retired.is_file() && !retired.is_symlink() {
            let _ = std::fs::remove_file(retired);
        }
    }
    for (schema_path, gist_paths) in &schema_pages {
        if let Some((_, text)) = converted_frames.iter().find(|(p, _)| p == schema_path) {
            let _ = std::fs::write(schema_path, text);
        } else {
            let _ = write_schema_page(schema_path, gist_paths);
        }
    }
    for (index_path, index_text) in &index_updates {
        let _ = std::fs::write(index_path, index_text);
    }
    for legacy_frame in &replaced_frames {
        let _ = std::fs::remove_file(legacy_frame);
    }
    let mut notes: Vec<String> = vec![format!(
        "renamed {SCHEMA_NAME} -> {CONTRACT_NAME}; set atlas_release={CURRENT_RELEASE}"
    )];
    if beta2.eligible {
        notes.push(
            "aligned templates and types.recommended with current init (removed frame and page; added schema and memory)"
                .into(),
        );
    }
    notes.extend(
        schema_pages
            .iter()
            .map(|(p, _)| format!("created schema page {}", rel(r, p))),
    );
    notes.extend(
        index_updates
            .iter()
            .map(|(p, _)| format!("cued schema page in {}", rel(r, p))),
    );
    notes.extend(
        replaced_frames
            .iter()
            .map(|p| format!("removed replaced frame page {}", rel(r, p))),
    );
    emit(
        as_json,
        json!({
            "ok": true,
            "root": paths::s(r),
            "operation": "apply",
            "batch": batch_value,
            "contract_file": CONTRACT_NAME,
            "lineage": "current",
            "notes": notes,
        }),
        0,
    )
}

/// Equality of parsed JSON that also checks object key order (`_ordered`).
fn ordered_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|((ka, va), (kb, vb))| ka == kb && ordered_eq(va, vb))
        }
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| ordered_eq(p, q)),
        _ => pyval::eq(a, b),
    }
}

fn strict_parse(bytes: &[u8]) -> Result<Value, String> {
    if let Some(e) = pyval::utf8_decode_error(bytes) {
        return Err(e);
    }
    let text = std::str::from_utf8(bytes).unwrap_or_default();
    jsonutil::loads_strict(text).map_err(|e| e.0)
}

/// Return `original` with only the top-level stamp value replaced.
fn restamp_bytes(original: &[u8], old_stamp: &str) -> Result<Vec<u8>, String> {
    let before = match strict_parse(original) {
        Ok(v) => v,
        Err(e) => {
            if let Some(key) = e.strip_prefix("duplicate key ") {
                return Err(format!("duplicate JSON key {key}"));
            }
            return Err(format!("cannot re-read the contract as UTF-8 JSON ({e})"));
        }
    };
    let Value::Object(before) = before else {
        return Err("the contract changed while it was being read".into());
    };
    if before.get("atlas_release").and_then(Value::as_str) != Some(old_stamp) {
        return Err("the contract changed while it was being read".into());
    }
    let pattern = regex::bytes::Regex::new(&format!(r#""atlas_release"(\s*:\s*)"{}""#, regex::escape(old_stamp)))
        .expect("restamp regex");
    let matches: Vec<regex::bytes::Captures> = pattern.captures_iter(original).collect();
    if matches.len() != 1 {
        return Err(format!(
            "expected exactly one \"atlas_release\": \"{old_stamp}\" member in the raw file, found {}",
            matches.len()
        ));
    }
    let m = &matches[0];
    let whole = m.get(0).unwrap();
    let mut new_bytes = original[..whole.start()].to_vec();
    new_bytes.extend_from_slice(b"\"atlas_release\"");
    new_bytes.extend_from_slice(&m[1]);
    new_bytes.extend_from_slice(format!("\"{CURRENT_RELEASE}\"").as_bytes());
    new_bytes.extend_from_slice(&original[whole.end()..]);
    let mut expected = before.clone();
    expected.insert("atlas_release".into(), json!(CURRENT_RELEASE));
    let after = match strict_parse(&new_bytes) {
        Ok(v) => v,
        Err(e) => {
            let e = match e.strip_prefix("duplicate key ") {
                Some(k) => k.to_string(),
                None => e,
            };
            return Err(format!("the restamped contract does not re-parse ({e})"));
        }
    };
    if !ordered_eq(&after, &Value::Object(expected)) {
        return Err("replacing the matched member would change more than the top-level atlas_release value".into());
    }
    Ok(new_bytes)
}

fn read_regular_file(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc_o_nofollow());
    }
    let mut f = opts.open(path)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(buf)
}

#[cfg(target_os = "linux")]
fn libc_o_nofollow() -> i32 {
    0o400000
}

#[cfg(all(unix, not(target_os = "linux")))]
fn libc_o_nofollow() -> i32 {
    0x0100
}

/// Atomically replace `contract_path` with `data`, keeping `mode`.
fn replace_contract(contract_path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    let dir = contract_path.parent().unwrap_or(Path::new("."));
    let (mut f, tmp) = crate::core::eligibility::mkstemp(dir, ".CONTRACT.json.", ".tmp")?;
    let res = (|| -> std::io::Result<()> {
        f.write_all(data)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        std::fs::rename(&tmp, contract_path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// `apply --batch restamp`: move a current store's stamp to CURRENT_RELEASE.
fn apply_restamp(r: &Path, contract_path: &Path, schema: &Obj, lineage: &str, restamp: &str, as_json: bool) -> i32 {
    let contract_name = contract_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let atlas_release = schema.get("atlas_release");
    let base = obj(json!({
        "root": paths::s(r),
        "operation": "apply",
        "batch": RESTAMP_BATCH,
        "contract_file": contract_name,
        "lineage": lineage,
        "atlas_release": atlas_release.cloned().unwrap_or(Value::Null),
    }));
    let with = |ok: bool, extra: Value| -> Value {
        let mut m = Obj::new();
        m.insert("ok".into(), json!(ok));
        for (k, v) in &base {
            m.insert(k.clone(), v.clone());
        }
        for (k, v) in obj(extra) {
            m.insert(k, v);
        }
        Value::Object(m)
    };
    let refuse = |id: &str, msg: String| -> i32 {
        emit(
            as_json,
            with(
                false,
                json!({"error": msg, "findings": [finding(id, &contract_name, &msg)]}),
            ),
            2,
        )
    };
    if restamp == "already" {
        return emit(
            as_json,
            with(true, json!({"notes": ["already at current stamp; no-op write"]})),
            0,
        );
    }
    if restamp != "eligible" {
        return refuse(
            "restamp_not_eligible",
            restamp_refusal_msg(&contract_name, lineage, atlas_release),
        );
    }
    let original_stat = std::fs::symlink_metadata(contract_path);
    let mode = match &original_stat {
        Ok(md) if md.file_type().is_file() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                md.permissions().mode() & 0o7777
            }
            #[cfg(not(unix))]
            {
                0o644
            }
        }
        _ => {
            let lstat_error = match &original_stat {
                Err(e) => format!(" ({})", jsonutil::oserror(e, contract_path)),
                Ok(_) => String::new(),
            };
            return refuse(
                "restamp_not_eligible",
                format!("{contract_name} is not a regular file{lstat_error}; refusing to restamp, no file was written"),
            );
        }
    };
    let original = match read_regular_file(contract_path) {
        Ok(b) => b,
        Err(e) => {
            return refuse(
                "contract_read",
                format!("cannot read {contract_name}: {}", jsonutil::oserror(&e, contract_path)),
            );
        }
    };
    let old = atlas_release.map(pyval::str_).unwrap_or_else(|| "None".into());
    let new_bytes = match restamp_bytes(&original, &old) {
        Ok(b) => b,
        Err(reason) => {
            return refuse(
                "restamp_not_byte_safe",
                format!(
                    "--batch {RESTAMP_BATCH} refused to rewrite {contract_name}: {reason}; no file was written. \
                     Set \"atlas_release\": \"{CURRENT_RELEASE}\" by hand if this store should carry the current stamp"
                ),
            );
        }
    };
    if let Err(e) = replace_contract(contract_path, &new_bytes, mode) {
        return refuse(
            "contract_write",
            format!("cannot write {contract_name}: {}", jsonutil::oserror(&e, contract_path)),
        );
    }
    emit(
        as_json,
        with(
            true,
            json!({
                "atlas_release": CURRENT_RELEASE,
                "previous_atlas_release": atlas_release.cloned().unwrap_or(Value::Null),
                "notes": [
                    format!("set atlas_release {old} -> {CURRENT_RELEASE}; no other key or file changed"),
                    format!(
                        "compile this store with an Atlas {CURRENT_RELEASE} package; beta.13 and earlier packages fail closed on this stamp"
                    ),
                ],
            }),
        ),
        0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_recommended_replaces_retired_types() {
        let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            rewrite_recommended(&v(&["experience", "frame", "gist", "page"])),
            v(&["experience", "schema", "gist", "memory"])
        );
        assert_eq!(rewrite_recommended(&v(&["frame", "schema"])), v(&["schema", "memory"]));
    }

    #[test]
    fn restamp_bytes_replaces_only_the_stamp() {
        let src = b"{\n  \"atlas_release\" :  \"0.13.0-beta.4\",\n  \"x\": 1\n}\n";
        let out = restamp_bytes(src, "0.13.0-beta.4").unwrap();
        assert_eq!(out, b"{\n  \"atlas_release\" :  \"0.13.0\",\n  \"x\": 1\n}\n".to_vec());
        let dup = b"{\"atlas_release\": \"0.13.0-beta.4\", \"x\": 1, \"x\": 2}";
        assert_eq!(
            restamp_bytes(dup, "0.13.0-beta.4").unwrap_err(),
            "duplicate JSON key 'x'"
        );
        let nested = b"{\"atlas_release\": \"0.13.0-beta.4\", \"n\": {\"atlas_release\": \"0.13.0-beta.4\"}}";
        assert_eq!(
            restamp_bytes(nested, "0.13.0-beta.4").unwrap_err(),
            "expected exactly one \"atlas_release\": \"0.13.0-beta.4\" member in the raw file, found 2"
        );
    }
}

//! Port of `scripts/atlas_cli/core/projection.py`: current-tree page
//! projection for SMR, corpus digests and cheap fingerprints.

use crate::core::frontmatter::{CLASSIFYING_KEYS, PageError, is_raw_type, read_header, split_fm, split_fm_v2};
use crate::core::overlay::overlay_files;
use crate::core::paths::{
    CONTRACT_NAME, SCHEMA_NAME, is_symlink_entry, note_skipped_symlink, raw_alias, rel, resolve, skipping_symlinks,
    store_raw_captures, store_root,
};
use crate::core::pyval::{self, strip};
use crate::core::recall_config::schema_version;
use crate::core::schema::staging_dir_name;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

pub type Obj = Map<String, Value>;

pub const SKIP_TOP: [&str; 6] = ["templates", ".atlas-index", ".atlas", "mesh", "schema.d", ".git"];
pub const OVERLAY_DIR: &str = "schema.d";
pub const PROJECTION_VERSION: u32 = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectionError(pub String);

impl std::fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ProjectedPage {
    pub page_id: String,
    pub path: String,
    pub role: String,
    pub digest: String,
    pub meta: Obj,
    pub body: String,
    pub title: String,
    pub description: String,
    /// Edge dicts (`{"target", "kind", "direction"}` when projected here).
    pub edges: Vec<Value>,
    pub error: Option<String>,
}

/// `project_store` result (the Python dict).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Projection {
    pub root: String,
    pub schema_version: String,
    pub corpus_digest: String,
    pub cheap_fingerprint: String,
    pub complete: bool,
    /// `{"path", "reason"}` rows.
    pub omitted: Vec<Value>,
    pub pages: Vec<ProjectedPage>,
}

fn sha256_bytes(data: &[u8]) -> String {
    crate::util::sha256_hex(data)
}

fn contained(root: &Path, path: &Path) -> bool {
    resolve(path).starts_with(resolve(root))
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Python `PurePath.stem`.
fn stem(p: &Path) -> String {
    crate::core::overlay::py_stem(&file_name(p))
}

/// `visit(dirpath, &mut dirnames, &filenames)` for [`os_walk`].
pub type WalkVisitor<'a> = dyn FnMut(&Path, &mut Vec<String>, &[String]) + 'a;

/// `os.walk(root, followlinks=False)` (top-down) with in-place pruning of
/// `dirnames`: `visit(dirpath, &mut dirnames, &filenames)`. Errors are ignored.
pub fn os_walk(root: &Path, visit: &mut WalkVisitor<'_>) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(top) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&top) else {
            continue;
        };
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // `os.DirEntry.is_dir()` follows symlinks.
            if std::fs::metadata(entry.path()).map(|m| m.is_dir()).unwrap_or(false) {
                dirs.push(name);
            } else {
                files.push(name);
            }
        }
        visit(&top, &mut dirs, &files);
        for d in dirs.iter().rev() {
            let p = top.join(d);
            if !p.is_symlink() {
                stack.push(p);
            }
        }
    }
}

pub fn eligible_paths(root: &Path, schema: Option<&Obj>) -> Vec<PathBuf> {
    eligible_paths_preview(root, schema, None)
}

/// `eligible_paths(root, schema, preview_paths=...)`: with `preview_paths`,
/// also remember excluded directory and alias spellings for one query.
pub fn eligible_paths_preview(
    root: &Path,
    schema: Option<&Obj>,
    mut preview_paths: Option<&mut BTreeSet<String>>,
) -> Vec<PathBuf> {
    use std::os::unix::fs::MetadataExt as _;
    if skipping_symlinks() && is_symlink_entry(root) {
        return Vec::new();
    }
    let staging = staging_dir_name(schema);
    let skip = |s: &str| SKIP_TOP.contains(&s) || s == "staging" || s == staging;
    let mut out = Vec::new();
    let root_r = resolve(root);
    let staging_r = resolve(&root.join(&staging));
    let mesh = skipping_symlinks();
    let captures = store_raw_captures(root, true);
    let lexical = |p: &Path| -> String {
        p.strip_prefix(root)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default()
    };
    os_walk(root, &mut |here, dirnames, filenames| {
        let here_r = resolve(here);
        let Ok(parts) = here_r.strip_prefix(&root_r) else {
            dirnames.clear();
            return;
        };
        if let Some(first) = parts.components().next()
            && skip(&first.as_os_str().to_string_lossy())
        {
            dirnames.clear();
            return;
        }
        if let Some(preview) = preview_paths.as_deref_mut() {
            for d in dirnames.iter() {
                if skip(d) || is_symlink_entry(&here.join(d)) {
                    preview.insert(format!("{}/", lexical(&here.join(d))));
                }
            }
        }
        dirnames.retain(|d| !skip(d));
        if mesh {
            dirnames.retain(|d| !is_symlink_entry(&here.join(d)));
        }
        for name in filenames {
            if let Some(preview) = preview_paths.as_deref_mut() {
                let entry = here.join(name);
                let remember = if name.ends_with(".md") || name.ends_with(".raw.blob") {
                    true
                } else {
                    match std::fs::symlink_metadata(&entry) {
                        Ok(info) => info.file_type().is_symlink() || info.nlink() > 1,
                        Err(_) => false,
                    }
                };
                if remember {
                    preview.insert(lexical(&entry));
                }
            }
            if !name.ends_with(".md") || name.ends_with(".raw.md") {
                continue;
            }
            let path = here.join(name);
            if mesh && is_symlink_entry(&path) {
                continue;
            }
            let target = resolve(&path);
            if target.starts_with(&staging_r) {
                continue;
            }
            if let Ok(tparts) = target.strip_prefix(&root_r) {
                let comps: Vec<String> = tparts
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                if comps.len() > 1 && comps[..comps.len() - 1].iter().any(|p| skip(p)) {
                    continue;
                }
            }
            if path.is_file()
                && (!target.starts_with(&root_r) || matches!(raw_alias(root, &path, Some(&captures)), Ok(false)))
            {
                out.push(path);
            }
        }
    });
    out.sort();
    out
}

/// Store files besides pages that decide how pages are projected.
pub fn projection_inputs(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for name in [CONTRACT_NAME, SCHEMA_NAME] {
        let path = root.join(name);
        if skipping_symlinks() && is_symlink_entry(&path) {
            note_skipped_symlink(&path, name);
            continue;
        }
        if std::fs::symlink_metadata(&path).is_ok() {
            out.push(path);
        }
    }
    out.extend(overlay_files(root));
    out
}

fn input_key(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(r) => {
            let s = r.to_string_lossy().replace('\\', "/");
            if s.is_empty() { ".".into() } else { s }
        }
        Err(_) => rel(root, path),
    }
}

fn input_digest(path: &Path) -> String {
    if skipping_symlinks() && is_symlink_entry(path) {
        note_skipped_symlink(path, "projection input");
        return "skipped-symlink".into();
    }
    if let Ok(b) = std::fs::read(path) {
        return sha256_bytes(&b);
    }
    match std::fs::read_link(path) {
        Ok(t) => {
            #[cfg(unix)]
            let bytes = {
                use std::os::unix::ffi::OsStrExt;
                t.as_os_str().as_bytes().to_vec()
            };
            #[cfg(not(unix))]
            let bytes = t.to_string_lossy().into_owned().into_bytes();
            format!("unreadable-link:{}", sha256_bytes(&bytes))
        }
        Err(_) => "unreadable".into(),
    }
}

fn input_entries(root: &Path) -> Vec<(String, String)> {
    let mut entries = vec![("\0projection-version".to_string(), PROJECTION_VERSION.to_string())];
    for path in projection_inputs(root) {
        entries.push((format!("\0input:{}", input_key(root, &path)), input_digest(&path)));
    }
    entries
}

/// sha256 over the projection inputs and `PROJECTION_VERSION` alone.
pub fn inputs_digest(root: &Path) -> String {
    corpus_digest(input_entries(root))
}

#[cfg(unix)]
fn size_mtime(m: &std::fs::Metadata) -> (u64, i128) {
    use std::os::unix::fs::MetadataExt;
    (m.size(), m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128)
}

#[cfg(not(unix))]
fn size_mtime(m: &std::fs::Metadata) -> (u64, i128) {
    let ns = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0);
    (m.len(), ns)
}

/// Path + size + mtime_ns over eligible files and the projection inputs.
pub fn cheap_fingerprint(root: &Path, schema: Option<&Obj>, paths: Option<&[PathBuf]>) -> String {
    let mut h = Sha256::new();
    h.update(format!("projection-version {PROJECTION_VERSION}\n").as_bytes());
    let mut items: Vec<(String, PathBuf)> = projection_inputs(root)
        .into_iter()
        .map(|p| (input_key(root, &p), p))
        .collect();
    let page_paths: Vec<PathBuf> = match paths {
        Some(p) => p.to_vec(),
        None => eligible_paths(root, schema),
    };
    items.extend(page_paths.into_iter().map(|p| (rel(root, &p), p)));
    for (key, path) in items {
        if skipping_symlinks() && is_symlink_entry(&path) {
            note_skipped_symlink(&path, "projection input");
            continue;
        }
        let st = match std::fs::metadata(&path).or_else(|_| std::fs::symlink_metadata(&path)) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let (size, mtime_ns) = size_mtime(&st);
        h.update(key.as_bytes());
        h.update(b"\0");
        h.update(size.to_string().as_bytes());
        h.update(b"\0");
        h.update(mtime_ns.to_string().as_bytes());
        h.update(b"\n");
    }
    crate::util::hex(&h.finalize())
}

/// `_corpus_digest`: sha256 over sorted `relative path NUL sha256` lines.
pub fn corpus_digest(mut entries: Vec<(String, String)>) -> String {
    entries.sort();
    let mut h = Sha256::new();
    for (path, digest) in entries {
        h.update(path.as_bytes());
        h.update(b"\0");
        h.update(digest.as_bytes());
        h.update(b"\n");
    }
    crate::util::hex(&h.finalize())
}

/// Corpus digest from raw bytes without parsing; `None` when incomplete.
pub fn content_digest(root: &Path, schema: Option<&Obj>, paths: Option<&[PathBuf]>) -> Option<String> {
    let mut entries = input_entries(root);
    let page_paths: Vec<PathBuf> = match paths {
        Some(p) => p.to_vec(),
        None => eligible_paths(root, schema),
    };
    let version = schema_version(schema);
    let mut seen_page_ids: HashSet<String> = HashSet::new();
    for path in page_paths {
        if skipping_symlinks() && is_symlink_entry(&path) {
            note_skipped_symlink(&path, "page");
            continue;
        }
        if !contained(root, &path) {
            return None;
        }
        let name = file_name(&path);
        if name.ends_with(".raw.md") || name.ends_with(".raw.blob") {
            continue;
        }
        if is_raw_type(&read_header(&path, &version).ok()?) {
            continue;
        }
        let raw = std::fs::read(&path).ok()?;
        let page_id = rel(root, &path);
        if !seen_page_ids.insert(page_id.clone()) {
            continue;
        }
        entries.push((page_id, sha256_bytes(&raw)));
    }
    Some(corpus_digest(entries))
}

/// Store-relative relates_to target with any leading `./` removed.
pub fn normalise_target(target: &str) -> String {
    let mut text = strip(target).replace('\\', "/");
    while let Some(rest) = text.strip_prefix("./") {
        text = rest.to_string();
    }
    text
}

/// `normalise_target(value)` for an arbitrary JSON value (`str(v or "")`).
pub fn normalise_target_value(v: Option<&Value>) -> String {
    normalise_target(&pyval::str_or_empty(v))
}

/// `_edges_from_meta`.
pub fn edges_from_meta(meta: &Obj) -> Vec<Value> {
    let mut edges = Vec::new();
    let Some(Value::Array(raw)) = meta.get("relates_to") else {
        return edges;
    };
    for item in raw {
        let Some(item) = item.as_object() else {
            continue;
        };
        let target = strip(&pyval::str_or_empty(item.get("path"))).to_string();
        if target.is_empty() {
            continue;
        }
        let kind_v = match item.get("kind") {
            Some(k) if pyval::truthy(k) => Some(k),
            _ => item.get("role"),
        };
        let kind_s = match kind_v {
            Some(k) if pyval::truthy(k) => pyval::str_(k),
            _ => "related".into(),
        };
        let kind = match strip(&kind_s) {
            "" => "related",
            k => k,
        };
        edges.push(json!({"target": target, "kind": kind, "direction": "outgoing"}));
    }
    edges
}

pub fn project_store(root: &Path, schema: Option<&Obj>, allow_partial: bool) -> Result<Projection, ProjectionError> {
    project_store_gated(root, schema, allow_partial, None, None)
}

/// Page-id admission gate for [`project_store_gated`].
pub type Gate<'a> = &'a dyn Fn(&str) -> bool;
/// Header-based withholding predicate for [`project_store_gated`].
pub type Withhold<'a> = &'a dyn Fn(&Obj) -> bool;

/// `project_store(root, schema, allow_partial, gate=, withhold=)`.
pub fn project_store_gated(
    root: &Path,
    schema: Option<&Obj>,
    allow_partial: bool,
    gate: Option<Gate<'_>>,
    withhold: Option<Withhold<'_>>,
) -> Result<Projection, ProjectionError> {
    let version = schema_version(schema);
    let mut pages = Vec::new();
    let mut omitted: Vec<Value> = Vec::new();
    let mut entries = input_entries(root);
    let paths = eligible_paths(root, schema);
    let mut seen_page_ids: HashSet<String> = HashSet::new();
    let omit = |omitted: &mut Vec<Value>, path: &Path, reason: String| {
        omitted.push(json!({"path": rel(root, path), "reason": reason}));
    };
    for path in &paths {
        if skipping_symlinks() && is_symlink_entry(path) {
            note_skipped_symlink(path, "page");
            continue;
        }
        if !contained(root, path) {
            omit(&mut omitted, path, "root_escape".into());
            continue;
        }
        if let Some(gate) = gate
            && !gate(&rel(root, path))
        {
            continue;
        }
        let header = match read_header(path, &version) {
            Ok(h) => h,
            Err(PageError::Frontmatter(e)) => {
                omit(&mut omitted, path, format!("parse:{}", e.0));
                continue;
            }
            Err(PageError::Os(e)) => {
                omit(&mut omitted, path, format!("unreadable:{e}"));
                continue;
            }
        };
        if is_raw_type(&header) || withhold.is_some_and(|w| w(&header)) {
            continue;
        }
        let raw = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                omit(
                    &mut omitted,
                    path,
                    format!("unreadable:{}", crate::core::jsonutil::oserror(&e, path)),
                );
                continue;
            }
        };
        let text = String::from_utf8_lossy(&raw).replace("\r\n", "\n").replace('\r', "\n");
        let parsed = if version == "2.0" {
            split_fm_v2(&text)
        } else {
            Ok(split_fm(&text))
        };
        let (mut meta, body) = match parsed {
            Ok(x) => x,
            Err(e) => {
                omit(&mut omitted, path, format!("parse:{}", e.0));
                continue;
            }
        };
        if is_raw_type(&meta) {
            continue;
        }
        for k in CLASSIFYING_KEYS {
            if let Some(v) = header.get(k) {
                meta.insert(k.to_string(), v.clone());
            }
        }
        let page_id = rel(root, path);
        if !seen_page_ids.insert(page_id.clone()) {
            continue;
        }
        let digest = sha256_bytes(&raw);
        entries.push((page_id.clone(), digest.clone()));
        let name = file_name(path);
        let role = if name == "log.md" {
            "log"
        } else if name == "index.md" {
            "navigation"
        } else {
            "concept"
        };
        let title = match meta.get("title") {
            Some(t) if pyval::truthy(t) => pyval::str_(t),
            _ => stem(path),
        };
        let description = match meta.get("description") {
            Some(d) if pyval::truthy(d) => pyval::str_(d),
            _ => String::new(),
        };
        let edges = edges_from_meta(&meta);
        pages.push(ProjectedPage {
            page_id: page_id.clone(),
            path: page_id,
            role: role.into(),
            digest,
            meta,
            body,
            title,
            description,
            edges,
            error: None,
        });
    }
    if !omitted.is_empty() && !allow_partial {
        let reasons: Vec<String> = omitted
            .iter()
            .take(8)
            .map(|row| format!("{} ({})", pyval::str_(&row["path"]), pyval::str_(&row["reason"])))
            .collect();
        return Err(ProjectionError(format!("incomplete corpus: {}", reasons.join(", "))));
    }
    let digest = corpus_digest(entries);
    Ok(Projection {
        root: crate::core::paths::s(root),
        schema_version: version,
        corpus_digest: digest,
        cheap_fingerprint: cheap_fingerprint(root, schema, Some(&paths)),
        complete: omitted.is_empty(),
        omitted,
        pages,
    })
}

/// `pointer_value(meta, pointer)`; `Value::Null` stands for Python `None`.
pub fn pointer_value(meta: &Obj, pointer: &str) -> Value {
    if pointer.is_empty() || pointer == "/" {
        return Value::Object(meta.clone());
    }
    let root = Value::Object(meta.clone());
    let mut cur = &root;
    for part in pointer.split('/').filter(|p| !p.is_empty()) {
        match cur {
            Value::Object(m) => cur = m.get(part).unwrap_or(&Value::Null),
            _ => return Value::Null,
        }
    }
    cur.clone()
}

pub fn store_root_resolved(root: Option<&str>) -> PathBuf {
    store_root(root)
}

pub fn pages_by_id(projection: &Projection) -> BTreeMap<String, &ProjectedPage> {
    projection.pages.iter().map(|p| (p.page_id.clone(), p)).collect()
}

pub fn dump_projection_meta(projection: &Projection) -> Value {
    json!({
        "corpus_digest": projection.corpus_digest,
        "complete": projection.complete,
        "count": projection.pages.len(),
        "omitted": projection.omitted,
        "schema_version": projection.schema_version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_store_and_digests() {
        let root = crate::core::pyval::test_dir("projection");
        std::fs::write(root.join("SCHEMA.json"), r#"{"schema_version": "1.0"}"#).unwrap();
        for d in ["a", "staging", "templates", "b"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(
            root.join("a/page.md"),
            "---\ntitle: P\nrelates_to:\n  - path: ./b/x.md\n    role: parent\n  - path: \"\"\n---\nbody\n",
        )
        .unwrap();
        std::fs::write(root.join("b/x.raw.md"), "raw").unwrap();
        std::fs::write(root.join("b/x.md"), "no fm").unwrap();
        std::fs::write(root.join("index.md"), "# idx").unwrap();
        std::fs::write(root.join("staging/s.md"), "s").unwrap();
        std::fs::write(root.join("templates/t.md"), "t").unwrap();
        let p = project_store(&root, None, false).unwrap();
        let ids: Vec<&str> = p.pages.iter().map(|p| p.page_id.as_str()).collect();
        assert_eq!(ids, vec!["a/page.md", "b/x.md", "index.md"]);
        assert_eq!(
            p.pages[0].edges,
            vec![json!({"target": "./b/x.md", "kind": "parent", "direction": "outgoing"})]
        );
        assert_eq!(p.pages[1].title, "x");
        assert_eq!(p.pages[2].role, "navigation");
        assert_eq!(content_digest(&root, None, None), Some(p.corpus_digest.clone()));
        assert_eq!(normalise_target(" ././a\\b "), "a/b");
        let meta = json!({"a": {"b": 1}}).as_object().unwrap().clone();
        assert_eq!(pointer_value(&meta, "/a/b"), json!(1));
        assert_eq!(pointer_value(&meta, "/x/y"), Value::Null);
        let _ = std::fs::remove_dir_all(&root);
    }
}

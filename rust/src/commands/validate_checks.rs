//! Page, link, memory-layer and schema-folder checks of
//! `commands/validate.py` (the private `_helpers`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::core::claimtext::{evidence_text, normalised_contains};
use crate::core::frontmatter::{PageError, read_page};
use crate::core::paths::{self, RESERVED, iter_concept_md, rel};
use crate::core::pyval;
use crate::core::recall_config::schema_version;
use crate::core::schema::{BETA3_LAYERS, IN_BETA_LAYERS, SHIPPED_BETA_LAYERS, by_type_map, page_contract};

pub type Obj = Map<String, Value>;

pub static IGNORE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<!--[\s\x1c-\x1f]*atlas-ignore:[\s\x1c-\x1f]*([a-z0-9_\-]+)[\s\x1c-\x1f]*-->").unwrap()
});
pub static MD_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]*)\]\(([^)]+)\)").unwrap());
pub static WIKILINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\[([^\]|#]+)(?:[|#][^\]]*)?\]\]").unwrap());
static FENCE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\s\x1c-\x1f]*(?:(?:>[\s\x1c-\x1f]*)|(?:(?:[-*+]|\d+[.)])[\s\x1c-\x1f]+))*(`{3,}|~{3,})(.*)$")
        .unwrap()
});
static LIST_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ *(?:[-*+]|\d+[.)]) +").unwrap());
static HEADING_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}#{1,6}(?:[\s\x1c-\x1f]|$)").unwrap());
static BULLET_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[-*+]|\d+\.)[\s\x1c-\x1f]+").unwrap());
static ATLAS_URI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"atlas://[^\s\x1c-\x1f)\]"']+"#).unwrap());

pub const GIST_PARENT_TYPES: [&str; 8] = [
    "experience",
    "decision",
    "lesson",
    "recipe",
    "document",
    "memory",
    "page",
    "protostar",
];

pub fn is_missing_gist_type(t: &str) -> bool {
    t != "protostar" && GIST_PARENT_TYPES.contains(&t)
}

// ------------------------------------------------------------------ small Python helpers

/// `str(v or "")` for an optional dict value.
pub fn ostr(v: Option<&Value>) -> String {
    pyval::str_or_empty(v)
}

/// `str(m.get(key) or "").strip()`.
pub fn sget(m: &Obj, key: &str) -> String {
    pyval::strip(&ostr(m.get(key))).to_string()
}

/// `str(item.get("kind") or item.get("role") or "").strip()`.
pub fn kind_of(item: &Obj) -> String {
    let v = item
        .get("kind")
        .filter(|v| pyval::truthy(v))
        .or_else(|| item.get("role").filter(|v| pyval::truthy(v)));
    pyval::strip(&ostr(v)).to_string()
}

/// `str.expandtabs(4)`.
pub fn expandtabs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut col = 0usize;
    for c in s.chars() {
        match c {
            '\t' => {
                let n = 4 - col % 4;
                out.extend(std::iter::repeat_n(' ', n));
                col += n;
            }
            '\n' | '\r' => {
                out.push(c);
                col = 0;
            }
            _ => {
                out.push(c);
                col += 1;
            }
        }
    }
    out
}

fn indent_of(expanded: &str) -> usize {
    expanded.chars().count() - pyval::lstrip(expanded).chars().count()
}

fn is_blank(s: &str) -> bool {
    pyval::strip(s).is_empty()
}

/// `str.split()[0]` (`None` where Python raises `IndexError`).
pub fn first_word(s: &str) -> Option<&str> {
    s.split(pyval::isspace).find(|w| !w.is_empty())
}

/// `str.strip("\"'")`.
pub fn strip_quotes(s: &str) -> &str {
    s.trim_matches(['"', '\''])
}

pub fn starts_with_any(s: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| s.starts_with(p))
}

/// `Path.suffix`.
pub fn py_suffix(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => &name[i..],
        _ => "",
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn is_reserved(p: &Path) -> bool {
    RESERVED.contains(&file_name(p).as_str())
}

/// `read_page` with only `FrontmatterError` caught (an `OSError` is skipped too).
fn page_meta(path: &Path, sv: &str) -> Option<(Obj, String)> {
    match read_page(path, sv) {
        Ok(v) => Some(v),
        Err(PageError::Frontmatter(_)) | Err(PageError::Os(_)) => None,
    }
}

fn sv_of(schema: Option<&Obj>) -> String {
    match schema {
        Some(s) if !s.is_empty() => schema_version(Some(s)),
        _ => "1.0".to_string(),
    }
}

fn issue(id: &str, path: &str, msg: String) -> Value {
    json!({"id": id, "path": path, "msg": msg})
}

// ------------------------------------------------------------------ cue scanning

fn fence_marker(line: &str) -> Option<(char, usize, String)> {
    let c = FENCE_RE.captures(line)?;
    let fence = c.get(1)?.as_str();
    Some((
        fence.chars().next()?,
        fence.chars().count(),
        c.get(2).map_or("", |m| m.as_str()).to_string(),
    ))
}

/// `_visible_cue_lines(text)`.
pub fn visible_cue_lines(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut fence_char: Option<char> = None;
    let mut fence_length = 0usize;
    let mut fence_indent: Option<usize> = None;
    let mut list_indents: Vec<usize> = Vec::new();
    let mut in_comment = false;
    for (i, line) in crate::util::splitlines(text).into_iter().enumerate() {
        let number = i + 1;
        if let Some(fc) = fence_char {
            let indent = indent_of(&expandtabs(line));
            if fence_indent.is_some_and(|fi| !is_blank(line) && indent < fi) {
                fence_char = None;
                fence_length = 0;
                fence_indent = None;
            } else {
                if let Some((c, n, rest)) = fence_marker(line)
                    && c == fc
                    && n >= fence_length
                    && is_blank(&rest)
                {
                    fence_char = None;
                    fence_length = 0;
                    fence_indent = None;
                }
                out.push((number, String::new()));
                continue;
            }
        }
        let mut visible = String::new();
        let mut line = line;
        while !line.is_empty() {
            if in_comment {
                match line.find("-->") {
                    None => break,
                    Some(end) => {
                        line = &line[end + 3..];
                        in_comment = false;
                    }
                }
            } else {
                match line.find("<!--") {
                    None => {
                        visible.push_str(line);
                        break;
                    }
                    Some(start) => {
                        visible.push_str(&line[..start]);
                        visible.push(' ');
                        line = &line[start + 4..];
                        in_comment = true;
                    }
                }
            }
        }
        let expanded = expandtabs(&visible);
        let indent = indent_of(&expanded);
        let list_match = LIST_RE.find(&expanded);
        if !is_blank(&visible) {
            while list_indents.last().is_some_and(|l| indent < *l) {
                list_indents.pop();
            }
            if let Some(m) = list_match {
                list_indents.push(m.as_str().chars().count());
            }
        }
        if let Some((c, n, _)) = fence_marker(&visible) {
            fence_char = Some(c);
            fence_length = n;
            fence_indent = list_indents.last().copied();
            visible = String::new();
        }
        out.push((number, visible));
    }
    out
}

/// `_visible_cue_items(text)`.
pub fn visible_cue_items(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut item: Vec<String> = Vec::new();
    let mut number = 0usize;
    let mut content_indent = 0usize;
    let mut list_indents: Vec<usize> = Vec::new();
    let mut after_blank = true;
    let mut in_code = false;
    for (line_number, line) in visible_cue_lines(text) {
        let expanded = expandtabs(&line);
        let indent = indent_of(&expanded);
        let blank = is_blank(&line);
        if !blank {
            while list_indents.last().is_some_and(|l| indent < *l) {
                list_indents.pop();
            }
        }
        if in_code && !blank && indent < 4 {
            in_code = false;
        }
        if !blank && after_blank && indent >= 4 && list_indents.is_empty() {
            in_code = true;
        }
        if in_code {
            after_blank = blank;
            continue;
        }
        if let Some(m) = LIST_RE.find(&expanded) {
            if !item.is_empty() {
                out.push((number, item.join(" ")));
            }
            number = line_number;
            content_indent = m.as_str().chars().count();
            list_indents.push(content_indent);
            item = vec![pyval::strip(&line).to_string()];
        } else if !item.is_empty()
            && !blank
            && (indent >= content_indent || (!after_blank && !HEADING_RE.is_match(&expanded)))
        {
            item.push(pyval::strip(&line).to_string());
        } else {
            if !item.is_empty() {
                out.push((number, item.join(" ")));
            }
            item = Vec::new();
        }
        after_blank = blank;
    }
    if !item.is_empty() {
        out.push((number, item.join(" ")));
    }
    out
}

// ------------------------------------------------------------------ links

/// `_canonical_local_target(root, target)`.
pub fn canonical_local_target(root: &Path, target: &str) -> Option<String> {
    if target.is_empty() || starts_with_any(target, &["http://", "https://", "atlas://"]) {
        return None;
    }
    let resolved_root = paths::resolve(root);
    let cand = paths::resolve(&root.join(target));
    paths::relative_to(&cand, &resolved_root)
}

/// A page known by its store-relative path: `(path, meta)` (body optional).
pub struct PageEntry {
    pub path: PathBuf,
    pub meta: Obj,
    pub body: String,
}

/// An insertion-ordered `dict[str, tuple]` (later duplicates replace the value in place).
#[derive(Default)]
pub struct ByRel {
    order: Vec<String>,
    map: HashMap<String, PageEntry>,
}

impl ByRel {
    fn insert(&mut self, k: String, v: PageEntry) {
        if !self.map.contains_key(&k) {
            self.order.push(k.clone());
        }
        self.map.insert(k, v);
    }
    pub fn get(&self, k: &str) -> Option<&PageEntry> {
        self.map.get(k)
    }
    fn iter(&self) -> impl Iterator<Item = (&String, &PageEntry)> {
        self.order.iter().map(move |k| (k, &self.map[k]))
    }
}

/// `_resolve_related_gist(item, root, by_rel_path, kind)`.
fn resolve_related_gist(item: &Value, root: &Path, by_rel: &ByRel, kind: &str) -> Option<String> {
    let item = item.as_object()?;
    if kind_of(item).to_lowercase() != kind {
        return None;
    }
    let target = sget(item, "path");
    if target.is_empty() {
        return None;
    }
    let lookup_key = canonical_local_target(root, &target).unwrap_or(target);
    let found = by_rel.get(&lookup_key)?;
    if sget(&found.meta, "type") != "gist" {
        return None;
    }
    Some(lookup_key)
}

/// `_ignores_in(text)`.
pub fn ignores_in(text: &str) -> BTreeSet<String> {
    IGNORE_RE.captures_iter(text).map(|c| c[1].to_lowercase()).collect()
}

/// `_inline_destinations(text)`: decoded inline link destinations.
pub fn inline_link_destinations(text: &str) -> Vec<String> {
    use crate::core::markdown_links as ml;
    ml::inline_destinations(text)
        .into_iter()
        .map(|(_, _, d)| ml::decode_reference_destination(&d))
        .collect()
}

/// `_check_internal_links(root, path, body)`.
pub fn check_internal_links(root: &Path, path: &Path, body: &str) -> Vec<Value> {
    use crate::core::markdown_links as ml;
    let mut issues = Vec::new();
    let parent = path.parent().unwrap_or(Path::new(""));
    let mut targets = inline_link_destinations(body);
    targets.extend(
        ml::reference_destinations(body)
            .into_iter()
            .map(|(_, _, d)| ml::decode_reference_destination(&d)),
    );
    for destination in targets {
        if starts_with_any(&destination, &["http://", "https://", "mailto:", "atlas://"]) {
            continue;
        }
        let (target, _) = ml::split_local_destination(&destination);
        if target.is_empty() {
            continue;
        }
        let invalid = target.contains('\0');
        if !invalid
            && (paths::resolve(&parent.join(&target)).exists()
                || paths::resolve(&root.join(target.trim_start_matches('/'))).exists())
        {
            continue;
        }
        issues.push(issue(
            "internal_links",
            &rel(root, path),
            format!("broken link: {}", if invalid { &destination } else { &target }),
        ));
    }
    issues
}

/// Python 3.13 `Path.rglob(pattern)` order: each directory's matching entries
/// in `os.scandir` order, sub-directories walked depth-first from a stack;
/// symlinked directories are not followed.
pub fn py_rglob(root: &Path, matches: &dyn Fn(&str) -> bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let list = |d: &Path| -> Vec<(PathBuf, String, bool)> {
        match std::fs::read_dir(d) {
            Ok(rd) => rd
                .flatten()
                .map(|e| {
                    let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                    (e.path(), e.file_name().to_string_lossy().into_owned(), is_dir)
                })
                .collect(),
            Err(_) => Vec::new(),
        }
    };
    for (p, n, _) in list(root) {
        if matches(&n) {
            out.push(p);
        }
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for (p, _, is_dir) in list(&d) {
            if !is_dir {
                continue;
            }
            for (q, n, _) in list(&p) {
                if matches(&n) {
                    out.push(q);
                }
            }
            stack.push(p);
        }
    }
    out
}

/// `_folders_needing_index(root, staging_dir)`.
pub fn folders_needing_index(root: &Path, staging_dir: &str) -> Vec<PathBuf> {
    let mut need = Vec::new();
    let legacy = crate::core::legacy_raw::legacy_pages(root);
    let skip_top = [staging_dir, "templates", "mesh", ".atlas-index", ".atlas", "schema.d"];
    let mut all = py_rglob(root, &|_| true);
    all.sort();
    let root_res = paths::resolve(root);
    for d in all {
        if !d.is_dir() {
            continue;
        }
        let Ok(rp) = paths::resolve(&d).strip_prefix(&root_res).map(Path::to_path_buf) else {
            continue;
        };
        if let Some(first) = rp.components().next()
            && skip_top.contains(&first.as_os_str().to_string_lossy().as_ref())
        {
            continue;
        }
        if d == root {
            continue;
        }
        let has_leaf = std::fs::read_dir(&d).into_iter().flatten().flatten().any(|e| {
            let f = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            f.is_file()
                && py_suffix(&name) == ".md"
                && !RESERVED.contains(&name.as_str())
                && (!name.ends_with(".raw.md")
                    || f.strip_prefix(root)
                        .map(|r| legacy.contains(&r.to_string_lossy().replace('\\', "/")))
                        .unwrap_or(false))
        });
        if has_leaf && !d.join("index.md").is_file() {
            need.push(d);
        }
    }
    need
}

/// `_check_relates_to(root, path, meta)`.
pub fn check_relates_to(root: &Path, path: &Path, meta: &Obj) -> Vec<Value> {
    let mut issues = Vec::new();
    let Some(rels) = meta.get("relates_to").filter(|v| pyval::truthy(v)) else {
        return issues;
    };
    let Some(rels) = rels.as_array() else {
        issues.push(issue(
            "relates_to",
            &rel(root, path),
            "relates_to must be a list of {path, role} objects".into(),
        ));
        return issues;
    };
    for (i, item) in rels.iter().enumerate() {
        let Some(item) = item.as_object() else { continue };
        let target = sget(item, "path");
        if target.is_empty() {
            issues.push(issue(
                "relates_to",
                &rel(root, path),
                format!("relates_to[{i}] missing path"),
            ));
            continue;
        }
        if starts_with_any(&target, &["http://", "https://", "atlas://"]) {
            continue;
        }
        if kind_of(item) == "derived_from" && target.ends_with(".raw.md") {
            let mut m = Obj::new();
            m.insert("relates_to".into(), json!([item]));
            let edges = crate::core::provenance::raw_edges(root, &rel(root, path), &m);
            if edges.first().is_some_and(|e| e.resolved.is_some()) {
                continue;
            }
        }
        if !paths::resolve(&root.join(&target)).exists() {
            issues.push(issue(
                "relates_to",
                &rel(root, path),
                format!("relates_to broken path: {target}"),
            ));
        }
    }
    issues
}

fn has_kind(meta: &Obj, kind: &str) -> bool {
    let Some(rels) = meta.get("relates_to").and_then(Value::as_array) else {
        return false;
    };
    let want = pyval::strip(kind).to_lowercase();
    rels.iter()
        .filter_map(Value::as_object)
        .any(|item| kind_of(item).to_lowercase() == want && !sget(item, "path").is_empty())
}

/// Python `x in container` for a list, str or dict container.
fn py_in(x: &str, container: &Value) -> bool {
    match container {
        Value::Array(a) => a.iter().any(|v| v.as_str() == Some(x)),
        Value::String(s) => s.contains(x),
        Value::Object(m) => m.contains_key(x),
        _ => false,
    }
}

fn obj_or_empty(v: Option<&Value>) -> Obj {
    v.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// `_page_contract_issues(root, path, meta, schema)`.
pub fn page_contract_issues(root: &Path, path: &Path, meta: &Obj, schema: &Obj) -> Vec<Value> {
    let mut issues = Vec::new();
    let rp = rel(root, path);
    let ptype = sget(meta, "type");
    let by_type = by_type_map(schema);
    let block = if ptype.is_empty() { None } else { by_type.get(&ptype) };
    if let Some(block) = block.and_then(Value::as_object) {
        let fm = obj_or_empty(block.get("frontmatter").filter(|v| pyval::truthy(v)));
        let required: Vec<String> = match fm.get("required").filter(|v| pyval::truthy(v)) {
            Some(Value::Array(a)) => a.iter().map(pyval::str_).collect(),
            Some(Value::String(s)) => s.chars().map(|c| c.to_string()).collect(),
            Some(Value::Object(m)) => m.keys().cloned().collect(),
            _ => Vec::new(),
        };
        for key in required {
            if sget(meta, &key).is_empty() {
                issues.push(issue(
                    "page_contract",
                    &rp,
                    format!("type {ptype} missing required frontmatter '{key}'"),
                ));
            }
        }
    }

    let pc = page_contract(schema);
    let work_id = sget(meta, "work_id");
    let when_work = pc.get("when_work_id").filter(|v| pyval::truthy(v));
    if !work_id.is_empty()
        && let Some(when_work) = when_work.map_or(Some(&Obj::new()).cloned(), |v| v.as_object().cloned())
        && ptype != "work"
    {
        let need = pyval::strip(&pyval::str_(
            when_work
                .get("require_kind")
                .filter(|v| pyval::truthy(v))
                .unwrap_or(&json!("implements")),
        ))
        .to_string();
        if !need.is_empty() && !has_kind(meta, &need) {
            issues.push(issue(
                "page_contract",
                &rp,
                format!("work_id set but no relates_to kind={need}"),
            ));
        }
    }

    let when_type = pc.get("when_type").filter(|v| pyval::truthy(v));
    let when_type = when_type.map_or(Some(Obj::new()), |v| v.as_object().cloned());
    if !ptype.is_empty()
        && let Some(when_type) = when_type
    {
        let rule = when_type.get(&ptype).filter(|v| pyval::truthy(v));
        let rule = rule.map_or(Some(Obj::new()), |v| v.as_object().cloned());
        if let Some(rule) = rule {
            let need = sget(&rule, "require_kind");
            if !need.is_empty() && !has_kind(meta, &need) {
                issues.push(issue(
                    "page_contract",
                    &rp,
                    format!("type {ptype} missing relates_to kind={need}"),
                ));
            }
        }
    }

    let forming_type = sget(&pc, "forming_requires_type");
    let kva = sget(meta, "kva");
    let from_types = match pc.get("forming_from_types") {
        None | Some(Value::Null) => json!(["document"]),
        Some(v) => v.clone(),
    };
    if !forming_type.is_empty()
        && kva == "forming"
        && !ptype.is_empty()
        && ptype != forming_type
        && (!pyval::truthy(&from_types) || py_in(&ptype, &from_types))
    {
        issues.push(issue(
            "page_contract",
            &rp,
            format!("kva=forming requires type={forming_type} (got {ptype})"),
        ));
    }
    issues
}

// ------------------------------------------------------------------ focus

/// `_resolve_focus_path(root, path_prefix)`.
pub fn resolve_focus_path(root: &Path, path_prefix: &str) -> Result<PathBuf, String> {
    let raw = pyval::strip(path_prefix);
    if raw.is_empty() {
        return Err("--path is empty".into());
    }
    let p = Path::new(raw);
    let cand = if p.is_absolute() {
        paths::resolve(p)
    } else {
        paths::resolve(&root.join(raw))
    };
    if !cand.starts_with(paths::resolve(root)) {
        return Err(format!("--path escapes atlas root: {path_prefix}"));
    }
    if !cand.exists() {
        return Err(format!("--path not found: {path_prefix}"));
    }
    Ok(cand)
}

/// `_in_focus(path, meta, type_name, focus_path)`.
pub fn in_focus(path: &Path, meta: &Obj, type_name: Option<&str>, focus_path: Option<&Path>) -> bool {
    if let Some(t) = type_name.filter(|t| !t.is_empty())
        && sget(meta, "type") != pyval::strip(t)
    {
        return false;
    }
    if let Some(fp) = focus_path
        && !paths::resolve(path).starts_with(fp)
    {
        return false;
    }
    true
}

fn folder_in_scope(folder: &Path, focus_path: &Path) -> bool {
    folder.starts_with(focus_path) || focus_path.parent() == Some(folder)
}

/// `_finding_in_focus(root, finding, focused, want_type, focus_path, sv, staging_name)`.
pub fn finding_in_focus(
    root: &Path,
    finding: &Obj,
    focused: bool,
    want_type: Option<&str>,
    focus_path: Option<&Path>,
    sv: &str,
    staging_name: &str,
) -> bool {
    if !focused {
        return true;
    }
    let want_type = want_type.filter(|t| !t.is_empty());
    let fpath = paths::resolve(&root.join(ostr(finding.get("path"))));
    let id = finding.get("id").and_then(Value::as_str).unwrap_or("");
    if id == "schema_cue_claim" {
        if want_type.is_some_and(|t| t != "schema") {
            return false;
        }
        let Some(fp) = focus_path else { return true };
        let target = paths::resolve(&root.join(ostr(finding.get("schema_path"))));
        return [&fpath, &target].iter().any(|p| p.starts_with(fp));
    }
    let directory_scoped = fpath.is_dir();
    if id == "schema_folder" {
        let folder = if directory_scoped {
            fpath.clone()
        } else {
            fpath.parent().map(Path::to_path_buf).unwrap_or_default()
        };
        if let Some(fp) = focus_path
            && !folder_in_scope(&folder, fp)
        {
            return false;
        }
        if let Some(t) = want_type {
            let relevant: Vec<&str> = if t == "schema" || t == "gist" {
                vec!["schema", "gist"]
            } else {
                vec![t]
            };
            for page in paths::iter_concept_md_in(&folder, root, staging_name) {
                if page.parent().map(paths::resolve) != Some(folder.clone()) || is_reserved(&page) {
                    continue;
                }
                let Some((meta, _)) = page_meta(&page, sv) else {
                    continue;
                };
                if relevant.contains(&sget(&meta, "type").as_str()) {
                    return true;
                }
            }
            return false;
        }
        return true;
    }
    if directory_scoped {
        if !in_focus(&fpath, &Obj::new(), None, focus_path) {
            return false;
        }
        if want_type.is_some() {
            for page in paths::iter_concept_md_in(&fpath, root, staging_name) {
                if page.parent().map(paths::resolve) != Some(fpath.clone()) || is_reserved(&page) {
                    continue;
                }
                let Some((meta, _)) = page_meta(&page, sv) else {
                    continue;
                };
                if in_focus(&page, &meta, want_type, None) {
                    return true;
                }
            }
            return false;
        }
        return true;
    }
    let meta = page_meta(&fpath, sv).map(|(m, _)| m);
    if let Some(meta) = meta.filter(|m| !m.is_empty()) {
        return in_focus(&fpath, &meta, want_type, focus_path);
    }
    if want_type.is_some() {
        return false;
    }
    if let Some(fp) = focus_path
        && !fpath.starts_with(fp)
    {
        return false;
    }
    true
}

// ------------------------------------------------------------------ atlas:// ids

/// `_raw_evidence_page(root, path, version, captures)`: raw evidence or an
/// alias of it; anything that cannot be classified counts as evidence.
pub fn raw_evidence_page(root: &Path, path: &Path, version: &str, captures: &crate::core::xref::RawCaptures) -> bool {
    if !path.is_file() {
        return true;
    }
    match paths::raw_alias(root, path, Some(captures)) {
        Ok(false) => {}
        _ => return true,
    }
    match crate::core::frontmatter::read_header(path, version) {
        Ok(meta) => crate::core::frontmatter::is_raw_type(&meta),
        Err(_) => true,
    }
}

/// `_unknown_atlas_uri_warnings(root)`.
pub fn unknown_atlas_uri_warnings(root: &Path) -> Vec<Value> {
    let mut issues = Vec::new();
    let ids =
        crate::core::meshfile::known_ids(&crate::core::meshfile::find_project_root(Some(root))).unwrap_or_default();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let version = match crate::core::schema::load_schema(root) {
        Ok(s) if !s.is_empty() => crate::core::recall_config::schema_version(Some(&s)),
        _ => "1.0".to_string(),
    };
    let captures = paths::store_raw_captures(root, true);
    let legacy = crate::core::legacy_raw::legacy_pages(root);
    for path in py_rglob(root, &|n| n.ends_with(".md")) {
        let legacy_page = path
            .strip_prefix(root)
            .map(|r| legacy.contains(&r.to_string_lossy().replace('\\', "/")))
            .unwrap_or(false);
        if (file_name(&path).ends_with(".raw.md") && !legacy_page)
            || raw_evidence_page(root, &path, &version, &captures)
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else { continue };
        // Python's strict UTF-8 decode raises (uncaught) on invalid bytes; skip such files.
        let Ok(text) = String::from_utf8(bytes) else { continue };
        for m in ATLAS_URI_RE.find_iter(&text) {
            let raw = m.as_str().trim_end_matches(['.', ',', ';', '`', '\'', '"']);
            let Ok(p) = crate::core::identity::parse_pointer(raw) else {
                continue;
            };
            let aid = p.atlas_id;
            if ids.contains(&aid) || seen.contains(&aid) {
                continue;
            }
            seen.insert(aid.clone());
            issues.push(json!({
                "id": "atlas_uri_unmounted",
                "path": rel(root, &path),
                "msg": format!("atlas:// id not in atlas-mesh.json: {aid}"),
                "severity": "warning",
            }));
        }
    }
    issues
}

// ------------------------------------------------------------------ memory contract

fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `_memory_rung(schema, contract_name)`.
pub fn memory_rung(schema: Option<&Obj>, contract_name: &str) -> (String, Vec<Value>) {
    let info = || ("info".to_string(), Vec::new());
    let Some(schema) = schema.filter(|s| !s.is_empty()) else {
        return info();
    };
    let memory = match schema.get("memory") {
        None | Some(Value::Null) => return info(),
        Some(m) => m,
    };
    let Some(memory) = memory.as_object() else {
        return (
            "info".into(),
            vec![issue(
                "memory_rung",
                contract_name,
                "SCHEMA.memory must be an object; treating memory rung as info".into(),
            )],
        );
    };
    let raw = match memory.get("rung") {
        None | Some(Value::Null) => return info(),
        Some(r) => r,
    };
    let Some(raw_s) = raw.as_str() else {
        return (
            "info".into(),
            vec![issue(
                "memory_rung",
                contract_name,
                format!(
                    "SCHEMA.memory.rung must be a string (info, warn, or error); got {} {}; treating memory rung as info",
                    py_type_name(raw),
                    pyval::repr(raw)
                ),
            )],
        );
    };
    let rung = pyval::strip(raw_s).to_lowercase();
    if rung.is_empty() {
        return info();
    }
    if !["info", "warn", "error"].contains(&rung.as_str()) {
        return (
            "info".into(),
            vec![issue(
                "memory_rung",
                contract_name,
                format!(
                    "SCHEMA.memory.rung must be info, warn, or error (got {}); treating memory rung as info",
                    crate::pyjson::py_repr_str(&rung)
                ),
            )],
        );
    }
    (rung, Vec::new())
}

/// `_structure_mode(schema, contract_name)`.
pub fn structure_mode(schema: Option<&Obj>, contract_name: &str) -> (String, Vec<Value>) {
    let compile_cfg = schema.filter(|s| !s.is_empty()).and_then(|s| s.get("compile"));
    let Some(compile_cfg) = compile_cfg.and_then(Value::as_object) else {
        return ("off".into(), Vec::new());
    };
    let Some(structure) = compile_cfg.get("structure") else {
        return ("off".into(), Vec::new());
    };
    if let Some(s) = structure.as_object()
        && !s.contains_key("mode")
    {
        return ("off".into(), Vec::new());
    }
    let mode = structure
        .as_object()
        .and_then(|s| s.get("mode"))
        .and_then(Value::as_str);
    if let Some(m) = mode {
        let m = pyval::strip(m).to_lowercase();
        if ["off", "warn", "error"].contains(&m.as_str()) {
            return (m, Vec::new());
        }
    }
    (
        "off".into(),
        vec![issue(
            "structure_mode",
            contract_name,
            "compile.structure must be an object; mode, if present, must be off, warn, or error".into(),
        )],
    )
}

fn str_list_repr(items: &[&str]) -> String {
    pyval::repr(&json!(items))
}

/// `_memory_contract(schema, contract_name, shape)`.
pub fn memory_contract(schema: Option<&Obj>, contract_name: &str, shape: Option<&str>) -> Vec<Value> {
    let Some(schema) = schema.filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let Some(memory) = schema.get("memory").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    let allowed = ["rung", "layers", "legacy_types"];
    let extra: BTreeSet<&String> = memory.keys().filter(|k| !allowed.contains(&k.as_str())).collect();
    for key in extra {
        findings.push(issue(
            "memory_contract",
            contract_name,
            format!(
                "SCHEMA.memory has an unexpected key: {}",
                crate::pyjson::py_repr_str(key)
            ),
        ));
    }
    let _ = IN_BETA_LAYERS;
    let expected: Option<[&str; 3]> = if shape == Some("in_beta") {
        None
    } else if contract_name == "CONTRACT.json" {
        Some(BETA3_LAYERS)
    } else {
        Some(SHIPPED_BETA_LAYERS)
    };
    if let Some(exp) = expected
        && let Some(layers) = memory.get("layers")
        && !pyval::eq(layers, &json!(exp))
    {
        findings.push(issue(
            "memory_contract",
            contract_name,
            format!(
                "SCHEMA.memory.layers must be exactly {} (got {})",
                str_list_repr(&exp),
                pyval::repr(layers)
            ),
        ));
    }
    if let Some(lt) = memory.get("legacy_types")
        && !pyval::eq(lt, &json!(["document"]))
    {
        findings.push(issue(
            "memory_contract",
            contract_name,
            format!(
                "SCHEMA.memory.legacy_types must be exactly {} (got {})",
                str_list_repr(&["document"]),
                pyval::repr(lt)
            ),
        ));
    }
    findings
}

fn collect_pages(root: &Path, schema: Option<&Obj>, staging_name: &str) -> Vec<PageEntry> {
    let sv = sv_of(schema);
    let mut pages = Vec::new();
    for path in iter_concept_md(root, staging_name) {
        if is_reserved(&path) {
            continue;
        }
        let Some((meta, body)) = page_meta(&path, &sv) else {
            continue;
        };
        if meta.is_empty() {
            continue;
        }
        pages.push(PageEntry { path, meta, body });
    }
    pages
}

fn related<'a>(meta: &'a Obj, kind: &str) -> Vec<&'a Obj> {
    let Some(rels) = meta.get("relates_to").and_then(Value::as_array) else {
        return Vec::new();
    };
    rels.iter()
        .filter_map(Value::as_object)
        .filter(|i| kind_of(i).to_lowercase() == kind)
        .collect()
}

/// `_memory_findings(root, schema, staging_name, run_frame_rules)`.
pub fn memory_findings(root: &Path, schema: Option<&Obj>, staging_name: &str, run_frame_rules: bool) -> Vec<Value> {
    let pages = collect_pages(root, schema, staging_name);
    let mut by_rel = ByRel::default();
    for p in &pages {
        by_rel.insert(
            rel(root, &p.path),
            PageEntry {
                path: p.path.clone(),
                meta: p.meta.clone(),
                body: String::new(),
            },
        );
    }
    let page_folder = |path: &Path| -> String {
        let folder = rel(root, path.parent().unwrap_or(Path::new("")));
        if folder.is_empty() || folder == "." {
            ".".into()
        } else {
            folder
        }
    };
    let valid_gist_parents = |m: &Obj| -> Option<Vec<String>> {
        let parents = related(m, "derived_from");
        if parents.is_empty() {
            return None;
        }
        let mut canons: Vec<String> = Vec::new();
        let mut folders: BTreeSet<String> = BTreeSet::new();
        for item in parents {
            let target = sget(item, "path");
            if target.is_empty() {
                return None;
            }
            let key = canonical_local_target(root, &target).unwrap_or(target);
            let found = by_rel.get(&key)?;
            if !GIST_PARENT_TYPES.contains(&sget(&found.meta, "type").as_str()) {
                return None;
            }
            if canons.contains(&key) {
                return None;
            }
            canons.push(key);
            folders.insert(page_folder(&found.path));
        }
        if folders.len() != 1 {
            return None;
        }
        Some(canons)
    };

    let mut gists_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    for p in &pages {
        if sget(&p.meta, "type") != "gist" {
            continue;
        }
        let gp = rel(root, &p.path);
        if let Some(canons) = valid_gist_parents(&p.meta) {
            for c in canons {
                gists_by_parent.entry(c).or_default().push(gp.clone());
            }
        }
    }

    let mut findings = Vec::new();
    for p in &pages {
        let ptype = sget(&p.meta, "type");
        let rp = rel(root, &p.path);
        if ptype == "document" {
            findings.push(issue(
                "legacy_document",
                &rp,
                "type document is a legacy durable object; consider migrating toward memory/gist via path \
                 memory-migrate. The file is not rewritten automatically."
                    .into(),
            ));
        }
        if is_missing_gist_type(&ptype) && gists_by_parent.get(&rp).is_none_or(Vec::is_empty) {
            findings.push(issue(
                "missing_gist",
                &rp,
                "no gist is derived_from this memory page.".into(),
            ));
        }
        if ptype == "gist" && valid_gist_parents(&p.meta).is_none() {
            findings.push(issue(
                "gist_parent",
                &rp,
                "a gist has one or more same-folder parents, and no parent is a gist (each parent must be \
                 experience, decision, lesson, recipe, document, memory, page, or protostar)."
                    .into(),
            ));
        }
    }

    let mut gists_by_folder: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut frames_by_folder: HashMap<String, Vec<(String, &Obj)>> = HashMap::new();
    if run_frame_rules {
        for p in &pages {
            let folder = rel(root, p.path.parent().unwrap_or(Path::new("")));
            let page_path = rel(root, &p.path);
            match sget(&p.meta, "type").as_str() {
                "gist" => {
                    gists_by_folder.entry(folder).or_default().insert(page_path);
                }
                "frame" => frames_by_folder.entry(folder).or_default().push((page_path, &p.meta)),
                _ => {}
            }
        }
    }
    let folders: BTreeSet<&String> = gists_by_folder.keys().chain(frames_by_folder.keys()).collect();
    let empty_set = BTreeSet::new();
    let empty_frames = Vec::new();
    for folder in folders {
        let expected = gists_by_folder.get(folder).unwrap_or(&empty_set);
        let frames = frames_by_folder.get(folder).unwrap_or(&empty_frames);
        if !expected.is_empty() && frames.len() != 1 {
            findings.push(issue(
                "frame_members",
                if folder.is_empty() { "." } else { folder },
                "a folder with gists must have exactly one frame grouping exactly those gists.".into(),
            ));
        }
        for (frame_path, frame_meta) in frames {
            let rel_v = frame_meta.get("relates_to");
            let mut invalid = rel_v.and_then(Value::as_array).is_none();
            let empty = Vec::new();
            let items = rel_v.and_then(Value::as_array).unwrap_or(&empty);
            let mut listed: Vec<String> = Vec::new();
            for item in items {
                match resolve_related_gist(item, root, &by_rel, "related") {
                    None => invalid = true,
                    Some(r) => listed.push(r),
                }
            }
            let listed_set: BTreeSet<String> = listed.iter().cloned().collect();
            if expected.is_empty()
                || invalid
                || listed.len() != listed_set.len()
                || &listed_set != expected
                || listed.len() != expected.len()
            {
                findings.push(issue(
                    "frame_members",
                    frame_path,
                    "a frame must list each gist in its folder exactly once and no other targets.".into(),
                ));
            }
        }
    }
    findings
}

/// The local link targets of `text` (inline destinations then wikilinks).
fn link_targets(text: &str) -> Vec<String> {
    let mut targets = inline_link_destinations(text);
    targets.extend(WIKILINK.captures_iter(text).map(|c| pyval::strip(&c[1]).to_string()));
    targets
}

fn local_part(target: &str) -> &str {
    let t = target.split('#').next().unwrap_or("");
    t.split('?').next().unwrap_or("")
}

/// `_schema_folder_findings(root, schema, staging_name)`.
pub fn schema_folder_findings(root: &Path, schema: Option<&Obj>, staging_name: &str) -> Vec<Value> {
    let pages = collect_pages(root, schema, staging_name);
    let mut by_rel = ByRel::default();
    let root_res = paths::resolve(root);
    let mut gists_by_folder: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for p in pages {
        let folder = paths::relative_to(&paths::resolve(p.path.parent().unwrap_or(Path::new(""))), &root_res)
            .unwrap_or_else(|| ".".into());
        if sget(&p.meta, "type") == "gist" {
            gists_by_folder.entry(folder).or_default().insert(rel(root, &p.path));
        }
        by_rel.insert(rel(root, &p.path), p);
    }

    let mut findings = Vec::new();
    let mut covered: BTreeSet<String> = BTreeSet::new();
    for (schema_path, entry) in by_rel.iter() {
        if sget(&entry.meta, "type") != "schema" {
            continue;
        }
        let schema_folder = paths::resolve(entry.path.parent().unwrap_or(Path::new("")));
        if let Some(items) = entry.meta.get("relates_to").and_then(Value::as_array) {
            for item in items {
                let Some(resolved) = resolve_related_gist(item, root, &by_rel, "related") else {
                    continue;
                };
                let gist_file = &by_rel.get(&resolved).unwrap().path;
                if gist_file.parent().map(paths::resolve) == Some(schema_folder.clone()) {
                    covered.insert(resolved);
                }
            }
        }
        let index_path = schema_folder.join("index.md");
        // Python's strict decode raises (uncaught) on invalid UTF-8; treat it as unreadable.
        let index_body = std::fs::read(&index_path)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default();
        let schema_res = paths::resolve(&entry.path);
        let mut cues_schema = false;
        for target in link_targets(&index_body) {
            if starts_with_any(&target, &["http://", "https://", "atlas://", "#"]) {
                continue;
            }
            let local = local_part(&target);
            if local.is_empty() {
                continue;
            }
            if paths::resolve(&schema_folder.join(local)) == schema_res {
                cues_schema = true;
                break;
            }
        }
        if !cues_schema {
            findings.push(issue(
                "schema_missing_from_index",
                schema_path,
                format!(
                    "type=schema page {schema_path} is not cued by {}",
                    rel(root, &index_path)
                ),
            ));
        }
    }

    for gist_paths in gists_by_folder.values() {
        for gist_path in gist_paths.difference(&covered) {
            findings.push(issue(
                "schema_folder",
                gist_path,
                format!(
                    "gist {gist_path} is not listed by any same-folder type=schema page via relates_to kind=related"
                ),
            ));
        }
    }

    for (gist_path, entry) in by_rel.iter() {
        if sget(&entry.meta, "type") != "gist" {
            continue;
        }
        let Some(description) = entry
            .meta
            .get("description")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty())
        else {
            continue;
        };
        let Some(relates) = entry.meta.get("relates_to").and_then(Value::as_array) else {
            continue;
        };
        let mut parents: Vec<&PageEntry> = Vec::new();
        for item in relates.iter().filter_map(Value::as_object) {
            if kind_of(item).to_lowercase() != "derived_from" {
                continue;
            }
            let target = sget(item, "path");
            let key = canonical_local_target(root, &target).unwrap_or(target);
            if let Some(found) = by_rel.get(&key)
                && sget(&found.meta, "type") == "memory"
            {
                parents.push(found);
            }
        }
        if parents.is_empty() {
            continue;
        }
        let holds = |found: &PageEntry| -> bool {
            let md = found.meta.get("description").and_then(Value::as_str);
            normalised_contains(description, &evidence_text(&found.body))
                || found.body.contains(description)
                || md.is_some_and(|md| normalised_contains(description, md) || md.contains(description))
        };
        if parents.iter().any(|f| holds(f)) {
            continue;
        }
        let msg = if parents.len() == 1 {
            format!(
                "gist description is not present in its memory parent {}",
                rel(root, &parents[0].path)
            )
        } else {
            "gist description is not present in any derived_from memory parent".to_string()
        };
        findings.push(issue("stale_upper_page", gist_path, msg));
    }
    findings
}

/// `_schema_cue_findings(root, schema, staging_name)`.
pub fn schema_cue_findings(root: &Path, schema: Option<&Obj>, staging_name: &str) -> Vec<Value> {
    let mut schemas: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut claims: HashMap<PathBuf, BTreeSet<String>> = HashMap::new();
    let mut indexes: Vec<PathBuf> = Vec::new();
    let sv = sv_of(schema);
    for path in iter_concept_md(root, staging_name) {
        if file_name(&path) == "index.md" {
            indexes.push(path);
            continue;
        }
        if is_reserved(&path) {
            continue;
        }
        let Some((meta, body)) = page_meta(&path, &sv) else {
            continue;
        };
        let ptype = sget(&meta, "type");
        let folder = paths::resolve(path.parent().unwrap_or(Path::new("")));
        if ptype == "schema" {
            schemas.insert(paths::resolve(&path), folder);
        } else if is_missing_gist_type(&ptype) {
            let mut candidates: Vec<String> = visible_cue_lines(&body).into_iter().map(|(_, l)| l).collect();
            if let Some(d) = meta.get("description").and_then(Value::as_str) {
                candidates.extend(visible_cue_lines(d).into_iter().map(|(_, l)| l));
            }
            for line in candidates {
                let line = pyval::strip(&line);
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let line = BULLET_PREFIX_RE.replace(line, "").into_owned();
                if line.chars().count() >= 40 {
                    claims.entry(folder.clone()).or_default().insert(line);
                }
            }
        }
    }

    let mut findings = Vec::new();
    let empty = BTreeSet::new();
    for index in indexes {
        let text = crate::util::read_text_lossy(&index).unwrap_or_default();
        let parent = index.parent().unwrap_or(Path::new(""));
        for (number, line) in visible_cue_items(&text) {
            let mut targets: Vec<String> = inline_link_destinations(&line)
                .into_iter()
                .filter(|t| !pyval::strip(t).is_empty())
                .collect();
            targets.extend(WIKILINK.captures_iter(&line).map(|c| pyval::strip(&c[1]).to_string()));
            for target in targets {
                if starts_with_any(&target, &["http://", "https://", "mailto:", "atlas://", "#"]) {
                    continue;
                }
                let t = local_part(&target);
                if t.is_empty() {
                    continue;
                }
                let schema_path = paths::resolve(&parent.join(t));
                if let Some(folder) = schemas.get(&schema_path)
                    && claims
                        .get(folder)
                        .unwrap_or(&empty)
                        .iter()
                        .any(|c| line.contains(c.as_str()))
                {
                    findings.push(json!({
                        "id": "schema_cue_claim",
                        "path": rel(root, &index),
                        "schema_path": rel(root, &schema_path),
                        "msg": format!("schema cue on line {number} copies memory-page prose"),
                    }));
                    break;
                }
            }
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expandtabs_matches_python() {
        assert_eq!(expandtabs("\tx"), "    x");
        assert_eq!(expandtabs("ab\tc"), "ab  c");
        assert_eq!(expandtabs("abcd\te"), "abcd    e");
    }

    #[test]
    fn suffix_like_pathlib() {
        assert_eq!(py_suffix("a.md"), ".md");
        assert_eq!(py_suffix(".md"), "");
        assert_eq!(py_suffix("a."), "");
        assert_eq!(py_suffix("a.b.md"), ".md");
    }

    #[test]
    fn cue_items_join_continuations_and_skip_fences() {
        let text = "- [S](schema.md) first\n  continued\n\n```\n- not an item\n```\n<!-- - hidden -->\n1. two\n";
        let items = visible_cue_items(text);
        assert_eq!(
            items,
            vec![
                (1, "- [S](schema.md) first continued".to_string()),
                (8, "1. two".to_string())
            ]
        );
    }

    #[test]
    fn memory_rung_shapes() {
        let s = json!({"memory": {"rung": 3}});
        let (r, issues) = memory_rung(s.as_object(), "SCHEMA.json");
        assert_eq!(r, "info");
        assert!(issues[0]["msg"].as_str().unwrap().contains("got int 3;"));
        let s = json!({"memory": {"rung": " Warn "}});
        assert_eq!(memory_rung(s.as_object(), "SCHEMA.json").0, "warn");
    }

    #[test]
    fn ignores_are_lowercased() {
        let got = ignores_in("<!-- atlas-ignore: Not_Just_Links -->");
        assert!(got.contains("not_just_links"));
    }
}

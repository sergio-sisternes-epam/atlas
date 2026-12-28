//! Port of `scripts/atlas_cli/core/jdex.py`: JDex v0.1.1 overlay — registry
//! reader, Atlas listing adapter and checker bridge.
//!
//! When an external JDex checker (`jdex.py` from an installed `jdex` skill or
//! `ATLAS_JDEX_CHECKER`) is present it is run as `python3 <checker> ...`
//! (Python runs it with `sys.executable`); otherwise the built-in subset runs.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, Utc};
use regex::Regex;
use serde_json::{Map, Value, json};
use yaml_rust2::parser::{Event, Parser};

use crate::core::capabilities::{effective, finding};
use crate::core::fleet_policy::pydt::{self, PyDateTime};
use crate::core::gitcmd;
use crate::core::paths::{has_symlink_component, join_under};
use crate::core::pyval;
use crate::pyjson;

type Obj = Map<String, Value>;

pub const JDEX_PROFILE: &str = "0.1.1";
pub const RESERVED_TOP: [&str; 6] = [
    "CONTRACT.json",
    "atlas-mesh.json",
    "index.md",
    "log.md",
    ".gitattributes",
    ".gitignore",
];
pub const RESERVED_DIRS: [&str; 5] = ["staging", "schema.d", "tasks", "templates", ".atlas"];

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

pub static CAT_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9]{2})(?:\s+((?s:.*?)))?\n?\z"));
pub static ID_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9]{2})\.([0-9]{2})(?:\s+((?s:.*?)))?\n?\z"));
pub static SYS_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^([A-Z][0-9]{2})(?:\s+((?s:.*?)))?\n?\z"));
pub static DATED_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^([0-9]{4})(?:-([0-9]{2}))?(?:-([0-9]{2}))?(?:\s(?s:.*?))?\n?\z"));
pub const ZEROS: [&str; 7] = [".00", ".01", ".02", ".03", ".04", ".05", ".09"];
pub const ZERO_NAMES: [(&str, &str); 7] = [
    (".00", "Management"),
    (".01", "Inbox"),
    (".02", "Tasks"),
    (".03", "Templates"),
    (".04", "Links"),
    (".05", "AI"),
    (".09", "Archive"),
];
pub static ARCHIVE_SEGMENT: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:[A-Z][0-9]{2}\.)?[0-9]{2}\.09(?:\s|\n?\z)"));
pub static INBOX_SEGMENT: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:[A-Z][0-9]{2}\.)?[0-9]{2}\.01(?:\s|\n?\z)"));
static SYS_CODE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Z][0-9]{2}\z"));

/// `JdexError` (its `str()`).
#[derive(Debug, Clone, PartialEq)]
pub struct JdexError(pub String);

impl std::fmt::Display for JdexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn err<T>(m: impl Into<String>) -> Result<T, JdexError> {
    Err(JdexError(m.into()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct JdexId {
    pub sys: Option<String>,
    pub ac: String,
    pub id: String,
    pub name: String,
    pub status: String,
    pub closed: Option<String>,
    pub legacy: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    pub sys: Option<String>,
    pub ac: String,
    pub name: String,
    pub zeros: Vec<String>,
    pub ids: Vec<JdexId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Registry {
    pub store: String,
    pub inbox_stale_days: i64,
    pub systems: Vec<Value>,
    pub categories: Vec<Category>,
    pub raw: Obj,
}

impl Registry {
    pub fn ids(&self) -> Vec<&JdexId> {
        self.categories.iter().flat_map(|c| c.ids.iter()).collect()
    }

    pub fn find(&self, r: &str) -> Option<&JdexId> {
        self.ids()
            .into_iter()
            .find(|i| i.id == r || i.sys.as_ref().is_some_and(|s| format!("{s}.{}", i.id) == r))
    }

    pub fn category(&self, ac: &str, sys_code: Option<&str>) -> Option<&Category> {
        self.categories
            .iter()
            .find(|c| c.ac == ac && (sys_code.is_none() || c.sys.as_deref() == sys_code))
    }
}

static H2_INDEX: LazyLock<Regex> = LazyLock::new(|| re(r"^##\s+Index\s*\z"));
static H2: LazyLock<Regex> = LazyLock::new(|| re(r"^##\s"));
static FENCE_YAML: LazyLock<Regex> = LazyLock::new(|| re(r"^```yaml\s*\z"));

/// `extract_index_block(text)` -> (yaml text, first line number).
pub fn extract_index_block(text: &str) -> Result<(String, usize), JdexError> {
    let lines = crate::util::splitlines(text);
    let mut in_index = false;
    for (i, line) in lines.iter().enumerate() {
        if H2_INDEX.is_match(line) {
            in_index = true;
            continue;
        }
        if in_index && H2.is_match(line) {
            break;
        }
        if in_index && FENCE_YAML.is_match(pyval::strip(line)) {
            let mut body: Vec<&str> = Vec::new();
            for l in &lines[i + 1..] {
                if pyval::strip(l).starts_with("```") {
                    return Ok((body.join("\n") + "\n", i + 2));
                }
                body.push(l);
            }
            return err("unterminated yaml block under ## Index");
        }
    }
    err("no ```yaml block under a '## Index' heading")
}

fn py_bool(v: &Value) -> bool {
    pyval::strip(&pyval::str_(v)).to_lowercase() == "true"
}

/// `yaml.load(text, Loader=yaml.BaseLoader)`: every scalar is a string.
pub fn base_load(text: &str) -> Result<Option<Value>, String> {
    enum Frame {
        Seq(usize, Vec<Value>),
        Map(usize, Obj, Option<String>),
    }
    let mut parser = Parser::new_from_str(text);
    let mut stack: Vec<Frame> = Vec::new();
    let mut anchors: HashMap<usize, Value> = HashMap::new();
    let mut doc: Option<Value> = None;
    let mut docs = 0;
    loop {
        let (ev, _mark) = parser.next_token().map_err(|e| e.to_string())?;
        let value = match ev {
            Event::StreamEnd => break,
            Event::StreamStart | Event::Nothing | Event::DocumentEnd => None,
            Event::DocumentStart => {
                docs += 1;
                if docs > 1 {
                    return Err("expected a single document in the stream".into());
                }
                None
            }
            Event::Alias(id) => Some((anchors.get(&id).cloned().ok_or("found undefined alias")?, 0)),
            Event::Scalar(s, _style, anchor, _tag) => Some((Value::String(s), anchor)),
            Event::SequenceStart(anchor, _) => {
                stack.push(Frame::Seq(anchor, Vec::new()));
                None
            }
            Event::MappingStart(anchor, _) => {
                stack.push(Frame::Map(anchor, Obj::new(), None));
                None
            }
            Event::SequenceEnd => match stack.pop() {
                Some(Frame::Seq(a, items)) => Some((Value::Array(items), a)),
                _ => return Err("unbalanced sequence".into()),
            },
            Event::MappingEnd => match stack.pop() {
                Some(Frame::Map(a, items, _)) => Some((Value::Object(items), a)),
                _ => return Err("unbalanced mapping".into()),
            },
        };
        if let Some((v, anchor)) = value {
            if anchor > 0 {
                anchors.insert(anchor, v.clone());
            }
            match stack.last_mut() {
                None => doc = Some(v),
                Some(Frame::Seq(_, items)) => items.push(v),
                Some(Frame::Map(_, items, pending)) => match pending.take() {
                    None => match v {
                        Value::String(k) => *pending = Some(k),
                        _ => return Err("while constructing a mapping found unhashable key".into()),
                    },
                    Some(k) => {
                        items.insert(k, v);
                    }
                },
            }
        }
    }
    Ok(doc)
}

/// `o.get(k, [])` that must be a list.
fn list_or_empty<'a>(o: &'a Obj, k: &str) -> Option<&'a [Value]> {
    match o.get(k) {
        None => Some(&[]),
        Some(Value::Array(a)) => Some(a),
        Some(_) => None,
    }
}

fn str_or<'a>(o: &'a Obj, k: &str) -> Option<&'a Value> {
    o.get(k).filter(|v| pyval::truthy(v))
}

/// `parse_registry_text(text)`.
pub fn parse_registry_text(text: &str) -> Result<Registry, JdexError> {
    let (block, _) = extract_index_block(text)?;
    let indents: String = crate::util::splitlines(&block)
        .iter()
        .map(|l| &l[..l.len() - l.trim_start().len()])
        .collect();
    if indents.contains('\t') {
        return err("tabs in indentation are not allowed");
    }
    let data = base_load(&block).map_err(|e| {
        JdexError(format!(
            "registry YAML parse error: {}",
            crate::util::splitlines(&e).first().copied().unwrap_or("")
        ))
    })?;
    let Some(Value::Object(data)) = data else {
        return err("registry index must be a mapping");
    };
    if data.get("jdex").map(pyval::str_).unwrap_or_else(|| "None".into()) != "1" {
        return err("'jdex' must be 1");
    }
    let systems = match data.get("systems") {
        Some(Value::Array(a)) if !a.is_empty() => a.clone(),
        _ => return err("'systems' is required and must be a non-empty list"),
    };
    let days = match data.get("inbox_stale_days") {
        None => 7,
        Some(Value::String(s)) => {
            pyval::parse_int_str(s).ok_or_else(|| JdexError("'inbox_stale_days' must be an integer".into()))?
        }
        Some(_) => return err("'inbox_stale_days' must be an integer"),
    };
    let mut cats = Vec::new();
    for s in &systems {
        let Some(s) = s.as_object() else {
            return err("a system must be a mapping");
        };
        let code = match s.get("sys") {
            None => None,
            Some(Value::String(c)) if SYS_CODE.is_match(c) => Some(c.clone()),
            Some(_) => return err("system 'sys' must be an uppercase letter followed by two digits"),
        };
        let Some(categories) = list_or_empty(s, "categories") else {
            return err("system categories must be a list");
        };
        for c in categories {
            let Some(c) = c.as_object().filter(|c| c.contains_key("ac")) else {
                return err("a category must be a mapping with 'ac'");
            };
            let Some(zeros) = list_or_empty(c, "zeros") else {
                return err("category zeros must be a list");
            };
            let Some(ids) = list_or_empty(c, "ids") else {
                return err("category ids must be a list");
            };
            let mut cat = Category {
                sys: code.clone(),
                ac: pyval::str_(&c["ac"]),
                name: str_or(c, "name").map(pyval::str_).unwrap_or_default(),
                zeros: zeros.iter().map(pyval::str_).collect(),
                ids: Vec::new(),
            };
            for e in ids {
                let Some(e) = e.as_object().filter(|e| e.contains_key("id")) else {
                    return err("an id entry must be a mapping with 'id'");
                };
                cat.ids.push(JdexId {
                    sys: code.clone(),
                    ac: cat.ac.clone(),
                    id: pyval::str_(&e["id"]),
                    name: str_or(e, "name").map(pyval::str_).unwrap_or_default(),
                    status: str_or(e, "status").map(pyval::str_).unwrap_or_else(|| "open".into()),
                    closed: str_or(e, "closed").map(pyval::str_),
                    legacy: py_bool(e.get("legacy").unwrap_or(&json!("false"))),
                });
            }
            cats.push(cat);
        }
    }
    Ok(Registry {
        store: str_or(&data, "store").map(pyval::str_).unwrap_or_default(),
        inbox_stale_days: days,
        systems,
        categories: cats,
        raw: data,
    })
}

/// `registry_rel(schema)`.
pub fn registry_rel(schema: Option<&Obj>) -> String {
    pyval::str_(effective(schema).jdex.get("registry").unwrap_or(&Value::Null))
}

/// `registry_path(root, rel)`.
pub fn registry_path(root: &Path, rel: &str) -> Result<PathBuf, JdexError> {
    match join_under(root, &[rel]) {
        Some(p) if p != root && !has_symlink_component(root, &[rel]) => Ok(p),
        _ => err(format!(
            "JDex registry {rel} must be a non-symlink path inside the store"
        )),
    }
}

/// `load_registry(root, schema)` -> `(registry, error)`.
pub fn load_registry(root: &Path, schema: Option<&Obj>) -> (Option<Registry>, Option<String>) {
    let rel = registry_rel(schema);
    let path = match registry_path(root, &rel) {
        Ok(p) => p,
        Err(e) => return (None, Some(e.0)),
    };
    if !path.is_file() {
        return (None, Some(format!("JDex registry {rel} is missing")));
    }
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) => return (None, Some(crate::core::jsonutil::oserror(&e, &path))),
    };
    let Ok(text) = String::from_utf8(bytes.clone()) else {
        return (None, pyval::utf8_decode_error(&bytes));
    };
    match parse_registry_text(&text) {
        Ok(r) => (Some(r), None),
        Err(e) => (None, Some(e.0)),
    }
}

fn listdir_sorted(p: &Path) -> Option<Vec<String>> {
    let mut v: Vec<String> = fs::read_dir(p)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    Some(v)
}

fn top_dirs(root: &Path) -> Vec<String> {
    listdir_sorted(root)
        .unwrap_or_default()
        .into_iter()
        .filter(|d| !RESERVED_DIRS.contains(&d.as_str()) && !has_symlink_component(root, &[d]) && root.join(d).is_dir())
        .collect()
}

/// `system_root(root, reg, sys_code)`.
pub fn system_root(root: &Path, _reg: &Registry, sys_code: Option<&str>) -> Option<String> {
    let Some(code) = sys_code else {
        return Some(String::new());
    };
    if !SYS_CODE.is_match(code) {
        return None;
    }
    for d in top_dirs(root) {
        if SYS_RE.captures(&d).is_some_and(|m| &m[1] == code) {
            return Some(d);
        }
    }
    if has_symlink_component(root, &[code]) {
        None
    } else {
        Some(code.to_string())
    }
}

/// `category_folder(root, reg, cat)`.
pub fn category_folder(root: &Path, reg: &Registry, cat: &Category) -> Option<String> {
    let base = system_root(root, reg, cat.sys.as_deref())?;
    let wher = if base.is_empty() {
        root.to_path_buf()
    } else {
        root.join(&base)
    };
    for d in listdir_sorted(&wher)? {
        let rel = if base.is_empty() {
            d.clone()
        } else {
            format!("{base}/{d}")
        };
        if CAT_RE.captures(&d).is_some_and(|m| m[1] == cat.ac)
            && !has_symlink_component(root, &[&rel])
            && wher.join(&d).is_dir()
        {
            return Some(rel);
        }
    }
    None
}

/// `id_folder(root, reg, ident)`.
pub fn id_folder(root: &Path, reg: &Registry, ident: &JdexId) -> Option<String> {
    id_folders(root, reg, ident).into_iter().next()
}

/// `id_folders(root, reg, ident)`: registries can contain legacy duplicates.
pub fn id_folders(root: &Path, reg: &Registry, ident: &JdexId) -> Vec<String> {
    let Some(cat) = path_category(reg, &ident.ac, ident.sys.as_deref()) else {
        return Vec::new();
    };
    let Some(cfolder) = category_folder(root, reg, cat) else {
        return Vec::new();
    };
    let Some(names) = listdir_sorted(&root.join(&cfolder)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for d in names {
        let rel = format!("{cfolder}/{d}");
        if ID_RE
            .captures(&d)
            .is_some_and(|m| format!("{}.{}", &m[1], &m[2]) == ident.id)
            && !has_symlink_component(root, &[&rel])
            && root.join(&rel).is_dir()
        {
            out.push(rel);
        }
    }
    out
}

/// `expected_id_folder(reg, ident, root)`.
pub fn expected_id_folder(reg: &Registry, ident: &JdexId, root: Option<&Path>) -> String {
    if let Some(root) = root
        && let Some(found) = id_folder(root, reg, ident)
    {
        return found;
    }
    let cat = path_category(reg, &ident.ac, ident.sys.as_deref());
    let cname = match cat {
        Some(c) => format!("{} {}", c.ac, c.name),
        None => ident.ac.clone(),
    };
    if let (Some(root), Some(cat)) = (root, cat)
        && let Some(cfolder) = category_folder(root, reg, cat)
    {
        return format!("{cfolder}/{} {}", ident.id, ident.name);
    }
    let mut base = ident.sys.clone().unwrap_or_default();
    if !base.is_empty()
        && let Some(root) = root
    {
        base = system_root(root, reg, ident.sys.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or(base);
    }
    let leaf = format!("{} {}", ident.id, ident.name);
    [base, cname, leaf]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// `closed_folders(root, reg)`.
pub fn closed_folders(root: &Path, reg: &Registry) -> Vec<String> {
    reg.ids()
        .into_iter()
        .filter(|i| i.status == "closed")
        .flat_map(|i| id_folders(root, reg, i))
        .collect()
}

/// `is_archive_path(path)`.
pub fn is_archive_path(path: &str) -> bool {
    let segs: Vec<&str> = path.split('/').collect();
    let dirs: &[&str] = if segs.len() > 1 {
        &segs[..segs.len() - 1]
    } else {
        &[path]
    };
    dirs.iter().any(|s| ARCHIVE_SEGMENT.is_match(s))
}

/// `is_inbox_path(path)`.
pub fn is_inbox_path(path: &str) -> bool {
    path.split('/').any(|s| INBOX_SEGMENT.is_match(s))
}

/// `path_system(reg, path)`.
pub fn path_system(_reg: &Registry, path: &str) -> Option<String> {
    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    SYS_RE.captures(first).map(|m| m[1].to_string())
}

/// `path_category(reg, ac, sys_code)`.
pub fn path_category<'r>(reg: &'r Registry, ac: &str, sys_code: Option<&str>) -> Option<&'r Category> {
    reg.categories
        .iter()
        .find(|c| c.ac == ac && c.sys.as_deref() == sys_code)
}

/// `path_id(reg, ref, sys_code)`.
pub fn path_id<'r>(reg: &'r Registry, r: &str, sys_code: Option<&str>) -> Option<&'r JdexId> {
    reg.ids()
        .into_iter()
        .find(|i| i.id == r && i.sys.as_deref() == sys_code)
}

/// `placement_problem(root, reg, dst, is_dir)`: R1-R11 placement for an `atlas mv` destination.
pub fn placement_problem(_root: &Path, reg: &Registry, dst: &str, is_dir: bool) -> Option<String> {
    let parts: Vec<&str> = dst.split('/').collect();
    let folders: &[&str] = if is_dir { &parts } else { &parts[..parts.len() - 1] };
    let sys_code = path_system(reg, dst);
    let sys = sys_code.as_deref();
    for (i, seg) in folders.iter().enumerate() {
        let Some(m) = ID_RE.captures(seg) else { continue };
        let nn = &m[2];
        let r = format!("{}.{nn}", &m[1]);
        if matches!(nn, "06" | "07" | "08") {
            return Some(format!("{seg}: .06-.08 are never used (R4)"));
        }
        let zero = format!(".{nn}");
        if ZEROS.contains(&zero.as_str()) && r != "00.00" {
            let cat = path_category(reg, &m[1], sys);
            if cat.is_none_or(|c| !c.zeros.contains(&zero)) {
                return Some(format!("{seg}: zero {r} is not declared in the JDex (R4)"));
            }
        } else if path_id(reg, &r, sys).is_none() {
            return Some(format!("{seg}: ID {r} is not registered in the JDex"));
        }
        let ident = path_id(reg, &r, sys);
        let inner = &folders[i + 1..];
        if ident.is_some_and(|i| i.legacy) {
            return None;
        }
        if zero == ".09" {
            if inner.len() > 1 {
                return Some(format!("{dst}: archive allows one YYYY level (R5)"));
            }
            if inner.first().is_some_and(|s| !is_yyyy(s)) {
                return Some(format!("{dst}: archive subfolder must be YYYY"));
            }
            return None;
        }
        if inner.len() > 1 {
            return Some(format!("{dst}: more than one dated level inside {seg} (R5)"));
        }
        if !inner.is_empty() && !DATED_RE.is_match(inner[0]) {
            return Some(format!("{dst}: subfolder inside an ID must be date-prefixed (R5)"));
        }
        return None;
    }
    Some(format!("{dst}: destination is not inside a registered JDex ID folder"))
}

/// `re.match(r"^[0-9]{4}$", s)`.
fn is_yyyy(s: &str) -> bool {
    let t = s.strip_suffix('\n').unwrap_or(s);
    t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit())
}

// ---------------------------------------------------------------- listing adapter

fn fmt_z(t: &DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn modified(root: &Path, rel: &str) -> std::io::Result<String> {
    if is_inbox_path(rel)
        && let Ok(iso) = gitcmd::out(root, &["log", "-1", "--format=%cI", "--", rel], true)
        && !iso.is_empty()
        && let Ok(PyDateTime::Aware(t)) = pydt::fromisoformat(&iso.replace('Z', "+00:00"))
    {
        return Ok(fmt_z(&t.with_timezone(&Utc)));
    }
    let mtime = fs::metadata(root.join(rel))?.modified()?;
    Ok(fmt_z(&DateTime::<Utc>::from(mtime)))
}

fn row(path: &str, kind: &str, name: &str) -> Obj {
    let mut r = Obj::new();
    r.insert("path".into(), json!(format!("/{path}")));
    r.insert("kind".into(), json!(kind));
    r.insert("name".into(), json!(name));
    r
}

/// `listing(root, registry=)`: JDex files and their parent folders, built
/// exclusively from the Git index. `Err` is `str(e)` of the raised
/// `JdexError`, `GitError` or `OSError`.
pub fn listing(root: &Path, registry: Option<&str>) -> Result<Vec<Obj>, String> {
    let tracked: BTreeSet<String> = gitcmd::tracked_files(root)
        .map_err(|e| e.to_string())?
        .into_iter()
        .collect();
    if tracked.is_empty() || registry.is_some_and(|r| !r.is_empty() && !tracked.contains(r)) {
        return Err("JDex requires a Git-tracked store and registry".into());
    }
    let mut rows: Vec<Obj> = Vec::new();
    let mut folders: BTreeSet<String> = BTreeSet::new();
    for rel in &tracked {
        let first = rel.split('/').next().unwrap_or("");
        if RESERVED_TOP.contains(&rel.as_str()) || RESERVED_DIRS.contains(&first) {
            continue;
        }
        if has_symlink_component(root, &[rel.as_str()]) || !root.join(rel).is_file() {
            return Err(format!("tracked JDex input is missing or not a regular file: {rel}"));
        }
        let mut cur = rel.as_str();
        while let Some(i) = cur.rfind('/') {
            cur = &cur[..i];
            folders.insert(cur.to_string());
        }
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let mut r = row(rel, "file", name);
        let when = modified(root, rel).map_err(|e| crate::core::jsonutil::oserror(&e, &root.join(rel)))?;
        r.insert("modified".into(), json!(when));
        rows.push(r);
    }
    for folder in &folders {
        rows.push(row(folder, "folder", folder.rsplit('/').next().unwrap_or(folder)));
    }
    rows.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(rows)
}

// ---------------------------------------------------------------- checker bridge

/// `find_checker(root)`: the deployment-pinned JDex checker.
pub fn find_checker(root: &Path) -> Result<PathBuf, JdexError> {
    crate::core::deployment::trusted_command(root, "jdex_checker", "ATLAS_JDEX_CHECKER")
        .map_err(|e| JdexError(format!("JDex v{JDEX_PROFILE} checker unavailable: {e}")))
}

pub fn run_checker(checker: &Path, args: &[String]) -> (i32, Obj) {
    let command = &args[0];
    let fail = |m: String| (2, json!({"error": m}).as_object().unwrap().clone());
    let mut cmd = Command::new("python3");
    cmd.arg("-I").arg(checker).args(args);
    let proc = match gitcmd::run_capture(&mut cmd, None, Some(Duration::from_secs(120)), true) {
        Ok(p) => p,
        Err(_) => return fail(format!("{command} checker could not run or returned invalid JSON")),
    };
    let (Ok(stdout), Ok(_)) = (
        String::from_utf8(proc.stdout.clone()),
        std::str::from_utf8(&proc.stderr),
    ) else {
        return fail(format!("{command} checker could not run or returned invalid JSON"));
    };
    let stdout = gitcmd::text(stdout.as_bytes());
    let lines = crate::util::splitlines(pyval::strip(&stdout));
    let payload = match lines.last() {
        Some(l) => match crate::core::jsonutil::loads(l) {
            Ok(v) => v,
            Err(_) => return fail(format!("{command} checker could not run or returned invalid JSON")),
        },
        None => Value::Null,
    };
    let key = if command == "inbox-age" { "stale" } else { "findings" };
    let rows = payload.as_object().and_then(|p| p.get(key)).and_then(Value::as_array);
    let code = proc.code;
    let Some(rows) = rows.filter(|r| (code == 0 || code == 1) && !(code == 1 && r.is_empty())) else {
        return fail(format!(
            "{command} checker returned exit {code} without a valid {key} result"
        ));
    };
    for row in rows {
        let Some(row) = row.as_object() else {
            return fail(format!("{command} checker returned a malformed {key} row"));
        };
        let valid = if key == "stale" {
            row.get("path").and_then(Value::as_str).is_some_and(|p| !p.is_empty())
        } else {
            row.get("code").and_then(Value::as_str).is_some_and(|c| !c.is_empty())
                && row
                    .get("severity")
                    .and_then(Value::as_str)
                    .is_some_and(|s| matches!(s, "error" | "warning" | "warn" | "info"))
                && row.get("message").is_some_and(Value::is_string)
                && row.get("path").is_none_or(|p| p.is_null() || p.is_string())
        };
        if !valid {
            return fail(format!("{command} checker returned a malformed {key} row"));
        }
    }
    let payload = payload.as_object().cloned().unwrap_or_default();
    if key == "findings" && rows.iter().any(|r| r["severity"] == "error") {
        return (1, payload);
    }
    (code, payload)
}

fn jd_finding(sev: &str, path: &str, msg: &str, store_key: Option<&str>, blocking: Option<bool>, code: &str) -> Obj {
    let mut extra = Obj::new();
    extra.insert("jd_code".into(), json!(code));
    finding("JDEX-RULE", sev, path, msg, store_key, blocking, extra)
}

fn map_jd(rows: &[Value], store_key: Option<&str>, default_path: &str) -> Vec<Obj> {
    rows.iter()
        .filter_map(Value::as_object)
        .map(|r| {
            let code = str_or(r, "code").map(pyval::str_).unwrap_or_else(|| "JD000".into());
            let sev = if r.get("severity").and_then(Value::as_str) == Some("error") {
                "critical"
            } else {
                "warning"
            };
            let p = str_or(r, "path")
                .map(pyval::str_)
                .unwrap_or_else(|| default_path.into());
            let p = p.trim_start_matches('/');
            let path = if p.is_empty() { default_path } else { p };
            let message = str_or(r, "message").map(pyval::str_).unwrap_or_default();
            let msg = format!("{code}: {message}");
            jd_finding(sev, path, pyval::strip(&msg), store_key, Some(sev == "critical"), &code)
        })
        .collect()
}

fn rows_of(payload: &Obj, key: &str) -> Vec<Value> {
    str_or(payload, key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// The checker's input: `rows` as JSON lines in `listing.jsonl`, in a fresh
/// private directory under `temp` (`tempfile.TemporaryDirectory`).
fn stage_listing(temp: &Path, rows: &[Obj]) -> Result<(PathBuf, PathBuf), String> {
    let failed = |e: std::io::Error| {
        format!(
            "cannot stage the checker listing: {}",
            crate::core::owned_lock::strerror(&e)
        )
    };
    let tmp = crate::util::mkdtemp_in(temp, "atlas-jdex-").map_err(failed)?;
    let lst = tmp.join("listing.jsonl");
    let body: String = rows
        .iter()
        .map(|r| pyjson::dumps(&Value::Object(r.clone())) + "\n")
        .collect();
    if let Err(e) = fs::write(&lst, body) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(failed(e));
    }
    Ok((tmp, lst))
}

/// `run_rules(root, schema, now=, store_key=)` -> `(findings, info)`.
pub fn run_rules(root: &Path, schema: &Obj, now: &DateTime<FixedOffset>, store_key: Option<&str>) -> (Vec<Obj>, Obj) {
    let caps = effective(Some(schema)).jdex;
    let reg_rel = pyval::str_(caps.get("registry").unwrap_or(&Value::Null));
    let days = caps
        .get("inbox_stale_days")
        .filter(|v| pyval::truthy(v))
        .and_then(|v| match v {
            Value::String(s) => pyval::parse_int_str(s),
            other => pyval::int_(other),
        })
        .unwrap_or(7);
    let mut info =
        json!({"enabled": true, "registry": reg_rel, "checker": null, "ids": 0, "closed_ids": 0, "inbox_stale": 0})
            .as_object()
            .unwrap()
            .clone();
    let (reg, reg_err) = load_registry(root, Some(schema));
    let Some(reg) = reg else {
        info.insert("checker".into(), json!("none"));
        let msg = format!("JD018: {}", reg_err.unwrap_or_default());
        return (
            vec![jd_finding("critical", &reg_rel, &msg, store_key, None, "JD018")],
            info,
        );
    };
    let reg_path = root.join(&reg_rel);
    let now_s = fmt_z(&now.with_timezone(&Utc));
    info.insert("ids".into(), json!(reg.ids().len()));
    info.insert(
        "closed_ids".into(),
        json!(reg.ids().iter().filter(|i| i.status == "closed").count()),
    );
    let jd018 = |e: &str| jd_finding("critical", &reg_rel, &format!("JD018: {e}"), store_key, None, "JD018");
    let found = find_checker(root)
        .map_err(|e| e.0)
        .and_then(|checker| listing(root, Some(&reg_rel)).map(|rows| (checker, rows)));
    let (checker, rows) = match found {
        Ok(v) => v,
        Err(e) => {
            info.insert("checker".into(), json!("none"));
            return (vec![jd018(&e)], info);
        }
    };
    let mut findings: Vec<Obj> = Vec::new();
    info.insert(
        "checker".into(),
        json!(
            checker
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        ),
    );
    let (tmp, lst) = match stage_listing(&std::env::temp_dir(), &rows) {
        Ok(staged) => staged,
        // Nothing can be checked without the listing: fail closed.
        Err(e) => return (vec![jd018(&e)], info),
    };
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let (lst_s, reg_s) = (s(&lst), s(&reg_path));
    let runs: [Vec<String>; 3] = [
        vec!["check-index".into(), reg_s.clone()],
        vec![
            "check-tree".into(),
            lst_s.clone(),
            "--jdex".into(),
            reg_s.clone(),
            "--mode".into(),
            "live".into(),
            "--now".into(),
            now_s.clone(),
        ],
        vec![
            "inbox-age".into(),
            lst_s,
            "--jdex".into(),
            reg_s,
            "--days".into(),
            days.to_string(),
            "--now".into(),
            now_s,
        ],
    ];
    for args in runs {
        let (code, payload) = run_checker(&checker, &args);
        if code == 2 {
            let e = payload.get("error").map(pyval::str_).unwrap_or_else(|| "None".into());
            findings.push(jd018(&e));
            break;
        }
        if args[0] != "inbox-age" {
            let rows = payload
                .get("findings")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            findings.extend(map_jd(&rows, store_key, &reg_rel));
            if args[0] == "check-index" && findings.iter().any(|f| f.get("blocking") == Some(&Value::Bool(true))) {
                break;
            }
            continue;
        }
        let stale = payload
            .get("stale")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        info.insert("inbox_stale".into(), json!(stale.len()));
        // check-tree can also report JD013; emit it once per path.
        let mut seen: BTreeSet<String> = findings
            .iter()
            .filter(|f| f.get("jd_code").and_then(Value::as_str) == Some("JD013"))
            .map(|f| pyval::str_(&f["path"]))
            .collect();
        for item in stale {
            let path = item["path"].as_str().unwrap_or("").trim_start_matches('/').to_string();
            if !seen.contains(&path) {
                findings.push(jd_finding(
                    "warning",
                    &path,
                    &format!("JD013: inbox item older than {days} days"),
                    store_key,
                    Some(false),
                    "JD013",
                ));
                seen.insert(path);
            }
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    (findings, info)
}

// Synthetic checker fixture helpers only. Never use them to certify a store.
/// `inbox_age(rows, days, now)`.
pub fn inbox_age(rows: &[Obj], days: i64, now: &DateTime<FixedOffset>) -> Vec<String> {
    let mut stale = Vec::new();
    for r in rows {
        let path = r.get("path").and_then(Value::as_str).unwrap_or("");
        let segs: Vec<&str> = path.split('/').collect();
        let mid: &[&str] = if segs.len() >= 2 { &segs[1..segs.len() - 1] } else { &[] };
        if r.get("kind").and_then(Value::as_str) != Some("file") || !mid.iter().any(|p| INBOX_SEGMENT.is_match(p)) {
            continue;
        }
        let Some(m) = r.get("modified").and_then(Value::as_str) else {
            continue;
        };
        let Ok(PyDateTime::Aware(t)) = pydt::fromisoformat(&m.replace('Z', "+00:00")) else {
            continue;
        };
        let secs = now.signed_duration_since(t).num_microseconds().unwrap_or(i64::MAX) as f64 / 1e6;
        if secs / 86400.0 > days as f64 {
            stale.push(path.trim_start_matches('/').to_string());
        }
    }
    stale
}

static AC2: LazyLock<Regex> = LazyLock::new(|| re(r"^[0-9]{2}\n?\z"));
static ID2: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9]{2})\.([0-9]{2})\n?\z"));
static DATE: LazyLock<Regex> = LazyLock::new(|| re(r"^\d{4}-\d{2}-\d{2}\n?\z"));

/// `builtin_check(root, reg, rows, reg_rel, store_key)`.
pub fn builtin_check(root: &Path, reg: &Registry, rows: &[Obj], reg_rel: &str, store_key: Option<&str>) -> Vec<Obj> {
    let mut out: Vec<Obj> = Vec::new();
    let mut add = |code: &str, sev: &str, path: &str, msg: String| {
        let s = if sev == "error" { "critical" } else { "warning" };
        out.push(jd_finding(
            s,
            path,
            &format!("{code}: {msg}"),
            store_key,
            Some(sev == "error"),
            code,
        ));
    };
    let mut seen_ids: BTreeSet<(Option<String>, String)> = BTreeSet::new();
    for cat in &reg.categories {
        if !AC2.is_match(&cat.ac) {
            add(
                "JD002",
                "error",
                reg_rel,
                format!("category '{}' must be 00 or 01..99", cat.ac),
            );
        }
        for z in &cat.zeros {
            if !ZEROS.contains(&z.as_str()) {
                add("JD006", "error", reg_rel, format!("zero '{z}' is not allowed"));
            }
        }
        for ident in &cat.ids {
            match ID2.captures(&ident.id) {
                Some(m) if m[1] == cat.ac => {
                    if ident.id != "00.00" && m[2].parse::<u32>().unwrap_or(0) < 10 {
                        add("JD004", "error", reg_rel, format!("id '{}' is a zero slot", ident.id));
                    }
                }
                _ => add(
                    "JD004",
                    "error",
                    reg_rel,
                    format!("id '{}' does not belong to category {}", ident.id, cat.ac),
                ),
            }
            let key = (ident.sys.clone(), ident.id.clone());
            if seen_ids.contains(&key) {
                add("JD004", "error", reg_rel, format!("id '{}' is listed twice", ident.id));
            }
            seen_ids.insert(key);
            if ident.status != "open" && ident.status != "closed" {
                add(
                    "JD018",
                    "error",
                    reg_rel,
                    format!("id '{}' status must be open or closed", ident.id),
                );
            }
            if ident.status == "closed" && !ident.closed.as_deref().is_some_and(|c| DATE.is_match(c)) {
                add(
                    "JD012",
                    "error",
                    reg_rel,
                    format!("closed id '{}' needs a valid closed date", ident.id),
                );
            }
        }
    }
    if reg.find("00.00").is_none() {
        add("JD016", "error", reg_rel, "no category 00 with id 00.00".into());
    }
    drop(add);
    if out.iter().any(|f| f["severity"] == "critical") {
        return out;
    }
    let mut add = |code: &str, path: &str, msg: String| {
        out.push(jd_finding(
            "critical",
            path,
            &format!("{code}: {msg}"),
            store_key,
            Some(true),
            code,
        ));
    };
    for ident in reg.ids() {
        if id_folder(root, reg, ident).is_none() {
            add(
                "JD009A",
                &expected_id_folder(reg, ident, None),
                format!("id {} has no folder", ident.id),
            );
        }
    }
    let folders: Vec<String> = rows
        .iter()
        .filter(|r| r.get("kind").and_then(Value::as_str) == Some("folder"))
        .map(|r| r["path"].as_str().unwrap_or("").trim_start_matches('/').to_string())
        .collect();
    for f in &folders {
        let parts: Vec<&str> = f.split('/').collect();
        let sys_code = path_system(reg, f);
        let sys = sys_code.as_deref();
        let leaf = parts[parts.len() - 1];
        if let Some(m) = ID_RE.captures(leaf) {
            let nn = &m[2];
            let r = format!("{}.{nn}", &m[1]);
            let zero = format!(".{nn}");
            if matches!(nn, "06" | "07" | "08") {
                add("JD006", f, format!("a .{nn} folder exists (.06-.08 are never used)"));
            } else if ZEROS.contains(&zero.as_str()) && r != "00.00" {
                let cat = path_category(reg, &m[1], sys);
                if cat.is_none_or(|c| !c.zeros.contains(&zero)) {
                    add("JD009E", f, format!("zero folder {r} is not declared in the JDex"));
                }
            } else if path_id(reg, &r, sys).is_none() {
                add("JD009B", f, format!("id folder {r} has no JDex entry"));
            }
        }
        for (i, seg) in parts.iter().enumerate() {
            let Some(mm) = ID_RE.captures(seg) else { continue };
            let r = format!("{}.{}", &mm[1], &mm[2]);
            let ident = path_id(reg, &r, sys);
            let zero = format!(".{}", &mm[2]);
            if ident.is_none_or(|i| i.legacy) || ZEROS.contains(&zero.as_str()) {
                break;
            }
            let inner = &parts[i + 1..];
            if !inner.is_empty() && !DATED_RE.is_match(inner[0]) {
                add(
                    "JD008",
                    f,
                    "subfolder inside an id must start with YYYY, YYYY-MM or YYYY-MM-DD".into(),
                );
            } else if inner.len() >= 2 {
                add("JD008", f, "folder sits two or more levels below the id folder".into());
            }
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const REG: &str = "# JDex\n\n## Index\n\n```yaml\njdex: 1\nstore: s\ninbox_stale_days: 3\nsystems:\n  - categories:\n      - ac: \"00\"\n        name: System\n        ids:\n          - {id: \"00.00\", name: Index}\n      - ac: 11\n        name: Notes\n        zeros: [.01, .09]\n        ids:\n          - id: 11.11\n            name: Alpha\n          - {id: 11.12, name: Old, status: closed, closed: 2026-01-01, legacy: True}\n```\n";

    #[test]
    fn parses_registry_with_string_scalars() {
        let reg = parse_registry_text(REG).unwrap();
        assert_eq!(reg.inbox_stale_days, 3);
        assert_eq!(reg.categories[1].ac, "11");
        assert_eq!(reg.categories[1].zeros, vec![".01", ".09"]);
        let old = reg.find("11.12").unwrap();
        assert!(old.legacy);
        assert_eq!(old.closed.as_deref(), Some("2026-01-01"));
        assert_eq!(
            parse_registry_text("## Index\n```yaml\njdex: 2\n```\n").unwrap_err().0,
            "'jdex' must be 1"
        );
        assert_eq!(
            parse_registry_text("x").unwrap_err().0,
            "no ```yaml block under a '## Index' heading"
        );
    }

    #[test]
    fn placement_rules() {
        let reg = parse_registry_text(REG).unwrap();
        let root = Path::new("/nonexistent");
        assert_eq!(
            placement_problem(root, &reg, "10-19/11 Notes/11.11 Alpha/x.md", false),
            None
        );
        assert_eq!(
            placement_problem(root, &reg, "11 Notes/11.11 Alpha/2026-01 Trip/x.md", false),
            None
        );
        assert_eq!(
            placement_problem(root, &reg, "11 Notes/11.11 Alpha/Misc/x.md", false).unwrap(),
            "11 Notes/11.11 Alpha/Misc/x.md: subfolder inside an ID must be date-prefixed (R5)"
        );
        assert_eq!(
            placement_problem(root, &reg, "11 Notes/11.07 X/x.md", false).unwrap(),
            "11.07 X: .06-.08 are never used (R4)"
        );
        assert_eq!(
            placement_problem(root, &reg, "11 Notes/11.02 Tasks/x.md", false).unwrap(),
            "11.02 Tasks: zero 11.02 is not declared in the JDex (R4)"
        );
        assert_eq!(
            placement_problem(root, &reg, "11 Notes/11.09 Archive/26/x.md", false).unwrap(),
            "11 Notes/11.09 Archive/26/x.md: archive subfolder must be YYYY"
        );
        assert!(is_inbox_path("11 Notes/11.01 Inbox/x.md"));
        assert!(is_archive_path("11.09 Archive/x.md"));
        assert!(is_archive_path("11.09 Archive"));
        // 00.00 is an ordinary registered ID, not an undeclared zero.
        assert_eq!(placement_problem(root, &reg, "00 System/00.00 Index/x.md", false), None);
    }

    #[test]
    fn registry_lists_must_be_lists() {
        let doc = |body: &str| format!("## Index\n```yaml\njdex: 1\nsystems:\n{body}```\n");
        let cases = [
            ("  - categories: x\n", "system categories must be a list"),
            ("  - categories:\n", "system categories must be a list"),
            (
                "  - categories:\n      - {ac: 10, zeros: .01}\n",
                "category zeros must be a list",
            ),
            (
                "  - categories:\n      - {ac: 10, ids: {id: 10.11}}\n",
                "category ids must be a list",
            ),
        ];
        for (body, expected) in cases {
            assert_eq!(parse_registry_text(&doc(body)).unwrap_err().0, expected, "{body}");
        }
        assert!(
            parse_registry_text(&doc("  - sys: A10\n"))
                .unwrap()
                .categories
                .is_empty()
        );
    }

    #[test]
    fn staging_the_listing_fails_closed() {
        let base = crate::core::pyval::test_dir("jdex-stage");
        let rows = vec![json!({"path": "/a.md", "kind": "file"}).as_object().unwrap().clone()];
        let (tmp, lst) = stage_listing(&base, &rows).unwrap();
        assert_eq!(tmp.parent(), Some(base.as_path()));
        assert_eq!(
            fs::read_to_string(&lst).unwrap(),
            "{\"path\": \"/a.md\", \"kind\": \"file\"}\n"
        );
        assert_eq!(
            stage_listing(&base.join("missing"), &rows).unwrap_err(),
            "cannot stage the checker listing: No such file or directory"
        );
        let _ = fs::remove_dir_all(&base);
    }

    // Expected rows are Python `jdex.listing` output for the same fixture.
    #[test]
    fn listing_uses_the_git_index() {
        let root = crate::core::pyval::test_dir("jdex-listing");
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&root)
                .env("GIT_COMMITTER_DATE", "2026-01-02T03:04:05+01:00")
                .env("GIT_AUTHOR_DATE", "2026-01-02T03:04:05+01:00")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "-q"]);
        assert_eq!(
            listing(&root, Some("jdex.md")).unwrap_err(),
            "JDex requires a Git-tracked store and registry"
        );
        let mtime = std::time::UNIX_EPOCH + Duration::from_secs(1_767_225_600);
        for rel in [
            "CONTRACT.json",
            "SCHEMA.json",
            "index.md",
            "jdex.md",
            "staging/s.md",
            "mesh/m.md",
            "11 Notes/11.11 Alpha/a.md",
            "11 Notes/11.11 Alpha B/b.md",
            "11 Notes/11.01 Inbox/i.md",
            "11 Notes/u.md",
        ] {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "x").unwrap();
            fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(mtime)
                .unwrap();
        }
        git(&["add", "-A", "--", ".", ":!11 Notes/u.md"]);
        git(&[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@e",
            "commit",
            "-q",
            "-m",
            "init",
        ]);
        assert_eq!(
            listing(&root, Some("other.md")).unwrap_err(),
            "JDex requires a Git-tracked store and registry"
        );
        let rows: Vec<String> = listing(&root, Some("jdex.md"))
            .unwrap()
            .iter()
            .map(|r| pyjson::dumps(&Value::Object(r.clone())))
            .collect();
        let file = |p: &str, n: &str, m: &str| {
            format!(r#"{{"path": "/{p}", "kind": "file", "name": "{n}", "modified": "{m}"}}"#)
        };
        let folder = |p: &str, n: &str| format!(r#"{{"path": "/{p}", "kind": "folder", "name": "{n}"}}"#);
        let m = "2026-01-01T00:00:00Z";
        assert_eq!(
            rows,
            vec![
                folder("11 Notes", "11 Notes"),
                folder("11 Notes/11.01 Inbox", "11.01 Inbox"),
                file("11 Notes/11.01 Inbox/i.md", "i.md", "2026-01-02T02:04:05Z"),
                folder("11 Notes/11.11 Alpha", "11.11 Alpha"),
                folder("11 Notes/11.11 Alpha B", "11.11 Alpha B"),
                file("11 Notes/11.11 Alpha B/b.md", "b.md", m),
                file("11 Notes/11.11 Alpha/a.md", "a.md", m),
                file("SCHEMA.json", "SCHEMA.json", m),
                file("jdex.md", "jdex.md", m),
                folder("mesh", "mesh"),
                file("mesh/m.md", "m.md", m),
            ]
        );
        let reg = parse_registry_text(REG).unwrap();
        let closed = JdexId {
            status: "closed".into(),
            ..reg.find("11.11").unwrap().clone()
        };
        assert_eq!(
            id_folders(&root, &reg, &closed),
            vec!["11 Notes/11.11 Alpha", "11 Notes/11.11 Alpha B"]
        );
        assert_eq!(id_folder(&root, &reg, &closed).as_deref(), Some("11 Notes/11.11 Alpha"));
        fs::remove_file(root.join("11 Notes/11.11 Alpha/a.md")).unwrap();
        assert_eq!(
            listing(&root, Some("jdex.md")).unwrap_err(),
            "tracked JDex input is missing or not a regular file: 11 Notes/11.11 Alpha/a.md"
        );
        let _ = fs::remove_dir_all(&root);
    }
}

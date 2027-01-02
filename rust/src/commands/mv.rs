//! Port of `scripts/atlas_cli/commands/mv.py`: transactional,
//! redirect-preserving moves (cli-contracts section 4).
//!
//! Exit codes: 0 moved / clean plan; 2 usage; 3 refused; 4 aborted after
//! staging (compile failed); 5 lock busy or dirty working tree.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::commands::validate::{self, ValidateArgs};
use crate::core::capabilities::effective;
use crate::core::paths::{self, has_symlink_component, store_root};
use crate::core::recall_config::schema_version;
use crate::core::redirects::{self, Redirects};
use crate::core::schema::{load_schema, staging_dir_name};
use crate::core::schema_upgrade::{acquire_store_lock, release_store_lock};
use crate::core::{fleet_policy, gitcmd, jdex, markdown_links, provenance, pyval, raw, xref};
use crate::out;
use crate::pyjson;

#[path = "mv_yaml.rs"]
mod mv_yaml;

type Obj = Map<String, Value>;

pub const RESERVED: [&str; 7] = [
    "CONTRACT.json",
    "SCHEMA.json",
    "index.md",
    "log.md",
    "atlas-mesh.json",
    ".gitattributes",
    ".gitignore",
];
pub const RESERVED_DIRS: [&str; 8] = [
    ".git",
    ".atlas",
    "staging",
    "schema.d",
    "tasks",
    "templates",
    ".atlas-index",
    "mesh",
];
pub const IGNORED_DIRTY: [&str; 4] = [
    ".atlas/indexes/",
    ".atlas/policy/",
    ".atlas-upgrade.lock",
    ".atlas-index/",
];

static FENCE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}(`{3,}|~{3,})").unwrap());
static SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z][a-zA-Z0-9+.-]*:").unwrap());

/// `MvError` plus the exceptions `run` distinguishes (`GitError` -> exit 4,
/// anything else uncaught -> `Error:` / exit 1).
#[derive(Debug, Clone)]
pub enum MvError {
    Mv {
        code: i32,
        msg: String,
        finding: Option<String>,
    },
    Git(String),
    /// `OSError`: reported like `GitError` (exit 4).
    Os(String),
    /// `fleet_policy.PolicyError`: `{"ok": false, "error"}`, exit 2.
    Policy(String),
    Other(String),
}

impl MvError {
    pub fn new(code: i32, msg: impl Into<String>, finding: Option<&str>) -> Self {
        MvError::Mv {
            code,
            msg: msg.into(),
            finding: finding.map(str::to_string),
        }
    }

    pub fn finding(&self) -> Option<&str> {
        match self {
            MvError::Mv { finding, .. } => finding.as_deref(),
            _ => None,
        }
    }
}

impl std::fmt::Display for MvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MvError::Mv { msg, .. }
            | MvError::Git(msg)
            | MvError::Os(msg)
            | MvError::Policy(msg)
            | MvError::Other(msg) => f.write_str(msg),
        }
    }
}

impl From<gitcmd::GitError> for MvError {
    fn from(e: gitcmd::GitError) -> Self {
        MvError::Git(e.to_string())
    }
}

fn ignored_dirty(p: &str) -> bool {
    IGNORED_DIRTY.iter().any(|x| p.starts_with(x))
}

/// Dirty paths outside the ignored Atlas state prefixes.
pub fn dirty(root: &Path) -> Result<Vec<String>, gitcmd::GitError> {
    Ok(gitcmd::dirty_paths(root)?
        .into_iter()
        .filter(|p| !ignored_dirty(p))
        .collect())
}

/// Insertion-ordered `dict[str, str]`.
#[derive(Debug, Clone, Default)]
pub struct OrderedMap {
    pub items: Vec<(String, String)>,
    index: HashMap<String, usize>,
}

impl OrderedMap {
    pub fn get(&self, k: &str) -> Option<&String> {
        self.index.get(k).map(|&i| &self.items[i].1)
    }
    pub fn insert(&mut self, k: String, v: String) {
        match self.index.get(&k) {
            Some(&i) => self.items[i].1 = v,
            None => {
                self.index.insert(k.clone(), self.items.len());
                self.items.push((k, v));
            }
        }
    }
    pub fn contains(&self, k: &str) -> bool {
        self.index.contains_key(k)
    }
    pub fn values(&self) -> impl Iterator<Item = &String> {
        self.items.iter().map(|(_, v)| v)
    }
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub base_revision: Option<String>,
    /// `{"from", "to", "raw", "blob_oid"}` objects.
    pub moves: Vec<Obj>,
    /// new page path -> new text
    pub rewrites: OrderedMap,
    pub rewrite_counts: Vec<(String, i64)>,
    pub redirects_flattened: usize,
    pub unresolved: Vec<Value>,
    pub mapping: OrderedMap,
}

/// `_norm`.
pub fn norm(p: &str) -> String {
    let mut v = pyval::strip(p).replace('\\', "/");
    while let Some(rest) = v.strip_prefix("./") {
        v = rest.to_string();
    }
    v.trim_end_matches('/').to_string()
}

fn today(now: Option<&str>) -> Result<String, MvError> {
    if let Some(n) = now
        && !n.is_empty()
    {
        let t = fleet_policy::parse_now(Some(n)).map_err(|e| MvError::Policy(e.to_string()))?;
        return Ok(t.date_naive().format("%Y-%m-%d").to_string());
    }
    Ok(chrono::Utc::now().date_naive().format("%Y-%m-%d").to_string())
}

/// `_check_path`.
pub fn check_path(root: &Path, p: &str, label: &str) -> Result<(), MvError> {
    check_path_in(root, p, label, "staging")
}

/// `_check_path(root, p, label, staging_dir)`.
pub fn check_path_in(root: &Path, p: &str, label: &str, staging_dir: &str) -> Result<(), MvError> {
    if let Some(prob) = redirects::path_problem(&json!(p)) {
        return Err(MvError::new(
            3,
            format!("{label} {} {prob}", pyjson::py_repr_str(p)),
            Some("REDIRECT-ESCAPE"),
        ));
    }
    let top = p.split('/').next().unwrap_or("");
    let staging_prefix = format!("{}/", staging_dir.trim_end_matches('/'));
    if RESERVED.contains(&p) || RESERVED_DIRS.contains(&top) || p == staging_dir || p.starts_with(&staging_prefix) {
        return Err(MvError::new(3, format!("{label} {p} is a reserved Atlas path"), None));
    }
    let mut cur = root.to_path_buf();
    for seg in p.split('/') {
        cur.push(seg);
        if cur.is_symlink() {
            return Err(MvError::new(
                3,
                format!("{label} {p} crosses a symlink"),
                Some("REDIRECT-ESCAPE"),
            ));
        }
    }
    if paths::relative_to(&paths::resolve(&root.join(p)), &paths::resolve(root)).is_none() {
        return Err(MvError::new(
            3,
            format!("{label} {p} escapes the store"),
            Some("REDIRECT-ESCAPE"),
        ));
    }
    Ok(())
}

fn store_files(root: &Path) -> Result<Vec<String>, MvError> {
    let mut files: Vec<String> = gitcmd::tracked_files(root)?
        .into_iter()
        .filter(|f| has_symlink_component(root, &[f]) || root.join(f).is_file())
        .collect();
    files.sort();
    Ok(files)
}

fn payload_values(env: &raw::Envelope) -> [Option<&Value>; 2] {
    let extraction = match env.meta.get("extraction") {
        Some(Value::Object(x)) => x.get("payload"),
        _ => None,
    };
    [env.meta.get("payload"), extraction]
}

fn payload_owners(root: &Path, files: &[String]) -> HashMap<String, Vec<String>> {
    let mut owners: HashMap<String, Vec<String>> = HashMap::new();
    for f in files {
        if !f.ends_with(".raw.md") {
            continue;
        }
        let Ok(env) = raw::read_envelope(root, f) else {
            continue;
        };
        for value in payload_values(&env) {
            if let Some(rel) = raw::payload_rel(f, value) {
                owners.entry(rel).or_default().push(f.clone());
            }
        }
    }
    owners
}

struct Mapper<'a> {
    mapping: &'a OrderedMap,
    src: &'a str,
    dst: &'a str,
}

impl Mapper<'_> {
    fn map(&self, path: &str) -> String {
        if let Some(v) = self.mapping.get(path) {
            return v.clone();
        }
        if path == self.src || path.starts_with(&format!("{}/", self.src)) {
            return format!("{}{}", self.dst, &path[self.src.len()..]);
        }
        path.to_string()
    }
}

// --- posixpath helpers -------------------------------------------------------

fn dirname(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => {
            let head = &p[..=i];
            let trimmed = head.trim_end_matches('/');
            if trimmed.is_empty() { head } else { trimmed }
        }
        None => "",
    }
}

fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

fn splitext(name: &str) -> &str {
    let lead = name.len() - name.trim_start_matches('.').len();
    match name[lead..].rfind('.') {
        Some(i) => &name[..lead + i],
        None => name,
    }
}

fn join(a: &str, b: &str) -> String {
    if b.starts_with('/') || a.is_empty() {
        b.to_string()
    } else if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

fn normpath(p: &str) -> String {
    raw::pyutil::normpath_str(p)
}

/// `posixpath.relpath` for store-relative (cwd-relative) paths.
pub fn relpath(path: &str, start: &str) -> String {
    let split = |p: &str| -> Vec<String> {
        let n = normpath(p);
        if n == "." {
            Vec::new()
        } else {
            n.split('/').map(str::to_string).collect()
        }
    };
    let a = split(path);
    let b = split(start);
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    let mut parts: Vec<String> = vec!["..".to_string(); b.len() - i];
    parts.extend(a[i..].iter().cloned());
    if parts.is_empty() { ".".into() } else { parts.join("/") }
}

fn partition<'a>(s: &'a str, sep: &'a str) -> (&'a str, &'a str, &'a str) {
    match s.find(sep) {
        Some(i) => (&s[..i], sep, &s[i + sep.len()..]),
        None => (s, "", ""),
    }
}

// --- page rewriting ----------------------------------------------------------

struct Rewriter<'a> {
    old_dir: String,
    new_dir: String,
    mapf: &'a dyn Fn(&str) -> String,
    files: &'a HashSet<String>,
}

impl Rewriter<'_> {
    fn resolve_rel(target: &str, base_dir: &str) -> String {
        if base_dir.is_empty() {
            normpath(target)
        } else {
            normpath(&join(base_dir, target))
        }
    }

    fn exists(&self, p: &str) -> bool {
        if self.files.contains(p) {
            return true;
        }
        let prefix = format!("{}/", p.trim_end_matches('/'));
        self.files.iter().any(|f| f.starts_with(&prefix))
    }

    fn new_dir_or_dot(&self) -> &str {
        if self.new_dir.is_empty() { "." } else { &self.new_dir }
    }

    fn relink(&self, target: &str) -> Option<String> {
        if SCHEME_RE.is_match(target) || target.starts_with('#') || target.starts_with("//") {
            return None;
        }
        let (path, fragment) = markdown_links::split_local_destination(target);
        if path.is_empty() || path.contains('\0') {
            return None;
        }
        let trailing = if path.ends_with('/') { "/" } else { "" };
        if path.starts_with('/') {
            let old_target = normpath(path.trim_start_matches('/'));
            if old_target == ".." || old_target.starts_with("../") {
                return None;
            }
            let new_target = (self.mapf)(&old_target);
            if new_target == old_target {
                return None;
            }
            return Some(markdown_links::encode_local_path(&format!("/{new_target}{trailing}")) + &fragment);
        }
        let mut old_target = Self::resolve_rel(&path, &self.old_dir);
        let root_target = normpath(&path);
        if !self.exists(&old_target) && self.exists(&root_target) {
            old_target = root_target;
        }
        if old_target.starts_with("..") {
            return None;
        }
        let new_target = (self.mapf)(&old_target);
        if new_target == old_target && self.old_dir == self.new_dir {
            return None;
        }
        let out =
            markdown_links::encode_local_path(&format!("{}{trailing}", relpath(&new_target, self.new_dir_or_dot())))
                + &fragment;
        if out != target { Some(out) } else { None }
    }

    fn rewrite_rel(&self, value: &str) -> Option<String> {
        let (path, hashmark, frag) = partition(value, "#");
        let n = norm(pyval::strip(path));
        if n.is_empty() {
            return None;
        }
        let mut replacement = None;
        if self.files.contains(&n) || (self.mapf)(&n) != n {
            replacement = Some((self.mapf)(&n));
        } else {
            let pr = Self::resolve_rel(&n, &self.old_dir);
            if (self.mapf)(&pr) != pr || (self.old_dir != self.new_dir && self.files.contains(&pr)) {
                replacement = Some(relpath(&(self.mapf)(&pr), self.new_dir_or_dot()));
            }
        }
        let replacement = format!("{}{hashmark}{frag}", replacement?);
        if replacement != value { Some(replacement) } else { None }
    }
}

fn byte_to_char(s: &str, bi: usize) -> usize {
    s[..bi].chars().count()
}

/// `_path_scalars(frontmatter, version)` with SCHEMA 1.x per-entry fallback.
fn path_scalars(fm: &str, version: &str) -> Vec<mv_yaml::PathNode> {
    if let Some(found) = mv_yaml::try_path_scalars(fm) {
        return found;
    }
    if version == "2.0" {
        return Vec::new();
    }
    let source_lines = markdown_links::splitlines_keepends(fm);
    let groups = crate::core::frontmatter::legacy_entries(fm);
    let mut found = Vec::new();
    let mut line_index = 0usize;
    let mut source_offset = 0usize;
    for group in &groups {
        let lo = line_index.min(source_lines.len());
        let hi = (line_index + group.len()).min(source_lines.len());
        let lines = &source_lines[lo..hi];
        line_index += group.len();
        let chunk: String = lines.concat();
        let width = chunk.chars().count();
        if let Some(nodes) = mv_yaml::try_path_scalars(&chunk) {
            for mut n in nodes {
                n.start += source_offset;
                n.end += source_offset;
                found.push(n);
            }
        }
        source_offset += width;
    }
    found
}

/// `_mask_code_spans(text)`: same-length Markdown with fenced and inline code hidden.
pub fn mask_code_spans(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut masked = chars.clone();
    let blank = |m: &mut Vec<char>, i: usize| {
        if m[i] != '\r' && m[i] != '\n' {
            m[i] = ' ';
        }
    };
    if text.starts_with("---")
        && let Some(end) = text[3..].find("\n---").map(|i| byte_to_char(text, i + 3))
    {
        for i in 0..(end + 4).min(masked.len()) {
            blank(&mut masked, i);
        }
    }
    let mut fence: Option<String> = None;
    let mut offset = 0usize;
    for line in markdown_links::splitlines_keepends(text) {
        let n = line.chars().count();
        let marker = FENCE_RE.captures(line);
        if fence.is_some() || marker.is_some() {
            for i in offset..offset + n {
                blank(&mut masked, i);
            }
            if let Some(m) = marker {
                let run = m.get(1).unwrap().as_str().to_string();
                let tail = &line[m.get(0).unwrap().end()..];
                match &fence {
                    None => fence = Some(run),
                    Some(f) => {
                        if run.chars().next() == f.chars().next()
                            && run.len() >= f.len()
                            && pyval::strip(tail).is_empty()
                        {
                            fence = None;
                        }
                    }
                }
            }
        }
        offset += n;
    }
    let len = masked.len();
    let mut i = 0usize;
    while i < len {
        if masked[i] != '`' || (i > 0 && chars[i - 1] == '\\') {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < len && masked[end] == '`' {
            end += 1;
        }
        let run = end - i;
        let mut search = end;
        let mut close = None;
        while search < len {
            let Some(found) = (search..len).find(|&k| chars[k] == '`') else {
                break;
            };
            let mut stop = found + 1;
            while stop < len && chars[stop] == '`' {
                stop += 1;
            }
            if stop - found == run {
                close = Some(stop);
                break;
            }
            search = stop;
        }
        let Some(close) = close else {
            i = end;
            continue;
        };
        for j in i..close {
            blank(&mut masked, j);
        }
        i = close;
    }
    masked.into_iter().collect()
}

fn splice_chars(text: &str, edits: &mut [(usize, usize, String)]) -> String {
    edits.sort_by(|a, b| b.cmp(a));
    let mut chars: Vec<char> = text.chars().collect();
    for (start, end, value) in edits.iter() {
        let (s, e) = ((*start).min(chars.len()), (*end).min(chars.len()));
        chars.splice(s..e, value.chars());
    }
    chars.into_iter().collect()
}

/// `_rewrite_text(text, old_page, new_page, mapf, files, version)`.
pub fn rewrite_text(
    text: &str,
    old_page: &str,
    new_page: &str,
    mapf: &dyn Fn(&str) -> String,
    files: &HashSet<String>,
    version: &str,
) -> (String, i64) {
    let mut count = 0i64;
    let rw = Rewriter {
        old_dir: dirname(old_page).to_string(),
        new_dir: dirname(new_page).to_string(),
        mapf,
        files,
    };
    let mut text = text.to_string();
    if text.starts_with("---\n")
        && let Some(end) = text.get(3..).and_then(|t| t.find("\n---")).map(|i| i + 3)
        && end > 0
    {
        let fm_str = text[4..end + 1].to_string();
        let fm_chars: Vec<char> = fm_str.chars().collect();
        let mut edits: Vec<(usize, usize, String)> = Vec::new();
        for node in path_scalars(&fm_str, version) {
            if let Some(replacement) = rw.rewrite_rel(&node.value) {
                let (s, e) = (node.start.min(fm_chars.len()), node.end.min(fm_chars.len()));
                let span: String = fm_chars[s..e].iter().collect();
                edits.push((
                    node.start,
                    node.end,
                    mv_yaml::yaml_scalar(&replacement, node.style, &span),
                ));
            }
        }
        count += edits.len() as i64;
        let fm = splice_chars(&fm_str, &mut edits);
        text = format!("---\n{fm}{}", &text[end + 1..]);
    }
    let visible = mask_code_spans(&text);
    let text_chars: Vec<char> = text.chars().collect();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (start, end, dest) in markdown_links::inline_destinations(&visible) {
        if let Some(new) = rw.relink(&markdown_links::decode_reference_destination(&dest)) {
            count += 1;
            edits.push((
                start,
                end,
                markdown_links::encode_reference_destination(&new, dest.starts_with('<')),
            ));
        }
    }
    for (start, end, dest) in markdown_links::reference_destinations(&visible) {
        if let Some(new) = rw.relink(&markdown_links::decode_reference_destination(&dest)) {
            edits.push((
                start,
                end,
                markdown_links::encode_reference_destination(&new, dest.starts_with('<')),
            ));
            count += 1;
        }
    }
    for caps in validate::checks::WIKILINK.captures_iter(&visible) {
        let g = caps.get(1).unwrap();
        let (start, end) = (byte_to_char(&visible, g.start()), byte_to_char(&visible, g.end()));
        let dest = g.as_str();
        let original: String = text_chars[start.min(text_chars.len())..end.min(text_chars.len())]
            .iter()
            .collect();
        if dest != original {
            continue;
        }
        if let Some(new) = rw.relink(pyval::strip(dest)).filter(|n| !n.is_empty()) {
            let leading = dest.chars().count() - pyval::lstrip(dest).chars().count();
            edits.push((start + leading, start + pyval::rstrip(dest).chars().count(), new));
            count += 1;
        }
    }
    (splice_chars(&text, &mut edits), count)
}

// --- planning ----------------------------------------------------------------

/// Keyword options of Python's `plan_move`.
pub struct PlanOpts<'a> {
    pub restore: bool,
    pub reason: &'a str,
    pub moved_at: &'a str,
    pub restore_reason: &'a str,
    pub extra: Vec<(&'a str, Value)>,
    pub check_placement: bool,
    /// A detached migration checkout still uses its live store's mesh.
    pub mesh_root: Option<&'a Path>,
}

impl<'a> PlanOpts<'a> {
    pub fn new(restore: bool, reason: &'a str, moved_at: &'a str) -> Self {
        PlanOpts {
            restore,
            reason,
            moved_at,
            restore_reason: "restored",
            extra: Vec::new(),
            check_placement: true,
            mesh_root: None,
        }
    }
}

pub fn plan_move(root: &Path, schema: &Obj, src: &str, dst: &str, o: &PlanOpts) -> Result<(Plan, Redirects), MvError> {
    let base = gitcmd::head_commit(root);
    let mut plan = Plan {
        base_revision: base,
        moves: Vec::new(),
        rewrites: OrderedMap::default(),
        rewrite_counts: Vec::new(),
        redirects_flattened: 0,
        unresolved: Vec::new(),
        mapping: OrderedMap::default(),
    };
    let staging_dir = staging_dir_name(Some(schema));
    check_path_in(root, src, "<src>", &staging_dir)?;
    check_path_in(root, dst, "<dst>", &staging_dir)?;
    if src == dst || dst.starts_with(&format!("{src}/")) {
        return Err(MvError::new(
            3,
            "<dst> must differ from <src> and must not be inside it",
            None,
        ));
    }
    if !root.join(src).exists() {
        return Err(MvError::new(3, format!("<src> {src} does not exist"), None));
    }
    if root.join(dst).exists() {
        return Err(MvError::new(3, format!("<dst> {dst} already exists"), None));
    }
    let (red, err) = redirects::load(root);
    if let Some(err) = err {
        return Err(MvError::new(3, err, Some("REDIRECT-MALFORMED")));
    }
    let mut red = red.unwrap_or_default();
    {
        let active = red.active();
        let from_of = |e: &Obj| pyval::str_(e.get("from").unwrap_or(&Value::Null));
        let lineage: Vec<&&Obj> = active.iter().filter(|e| from_of(e) == dst).collect();
        let covering: Vec<&&Obj> = active
            .iter()
            .filter(|e| dst.starts_with(&format!("{}/", from_of(e))))
            .collect();
        if !lineage.is_empty() || !covering.is_empty() {
            let entry = if lineage.is_empty() { covering[0] } else { lineage[0] };
            let to = pyval::str_(entry.get("to").unwrap_or(&Value::Null));
            if !(o.restore && !lineage.is_empty() && to == src) {
                return Err(MvError::new(
                    3,
                    format!(
                        "<dst> {dst} is an unrestored redirect address (address reuse); use --restore to return it"
                    ),
                    Some("REDIRECT-ADDRESS-REUSE"),
                ));
            }
        } else if o.restore {
            return Err(MvError::new(
                3,
                format!("--restore needs an active redirect {dst} -> {src}"),
                None,
            ));
        }
    }
    let is_dir = root.join(src).is_dir();
    let caps = effective(Some(schema));
    if pyval::truthy_opt(caps.jdex.get("enabled")) && o.check_placement {
        let (reg, rerr) = jdex::load_registry(root, Some(schema));
        let Some(reg) = reg else {
            return Err(MvError::new(
                3,
                format!("JDex registry unreadable: {}", rerr.unwrap_or_else(|| "None".into())),
                Some("JDEX-RULE"),
            ));
        };
        if let Some(prob) = jdex::placement_problem(root, &reg, dst, is_dir) {
            return Err(MvError::new(3, format!("JDex placement: {prob}"), Some("JDEX-RULE")));
        }
    }
    let files = store_files(root)?;
    let moved: Vec<String> = if is_dir {
        let prefix = format!("{src}/");
        let moved: Vec<String> = files.iter().filter(|f| f.starts_with(&prefix)).cloned().collect();
        if moved.is_empty() {
            return Err(MvError::new(
                3,
                format!("<src> folder {src} has no tracked files"),
                None,
            ));
        }
        moved
    } else {
        if !files.iter().any(|f| f == src) {
            return Err(MvError::new(
                3,
                format!("<src> {src} is not tracked; commit it first"),
                None,
            ));
        }
        vec![src.to_string()]
    };
    let mut mapping = OrderedMap::default();
    for f in &moved {
        mapping.insert(f.clone(), format!("{dst}{}", &f[src.len()..]));
    }
    for f in &moved {
        check_path_in(root, f, "<src>", &staging_dir)?;
    }
    let safe_files: Vec<String> = files
        .iter()
        .filter(|f| !has_symlink_component(root, &[f]))
        .cloned()
        .collect();
    let captures = paths::store_raw_captures(root, true);
    let mut pages: Vec<String> = Vec::new();
    for f in &safe_files {
        if !f.ends_with(".md") || raw::is_raw_path_in(f, root) {
            continue;
        }
        let aliased = paths::raw_alias(root, &root.join(f), Some(&captures)).map_err(|e| match e {
            xref::AliasError::Os(m) => MvError::Os(m),
            other => MvError::Other(other.to_string()),
        })?;
        if !aliased {
            pages.push(f.clone());
        }
    }
    // Exclusive raw payloads travel with their envelope (same-folder rule).
    let owners = payload_owners(root, &safe_files);
    for f in &moved {
        let new_folder = dirname(mapping.get(f).unwrap()).to_string();
        if !f.ends_with(".raw.md") {
            continue;
        }
        let env =
            raw::read_envelope(root, f).map_err(|e| MvError::Os(crate::core::jsonutil::oserror(&e, &root.join(f))))?;
        if pyval::truthy_opt(env.meta.get("payload")) && basename(mapping.get(f).unwrap()) != basename(f) {
            return Err(MvError::new(
                3,
                "renaming this envelope would break its immutable payload stem",
                None,
            ));
        }
        if dirname(f) == new_folder {
            continue;
        }
        for value in payload_values(&env) {
            let Some(prel) = raw::payload_rel(f, value) else {
                continue;
            };
            if mapping.contains(&prel) {
                continue;
            }
            let others: Vec<&String> = owners
                .get(&prel)
                .map(|v| v.iter().filter(|o| !mapping.contains(o)).collect())
                .unwrap_or_default();
            if let Some(first) = others.first() {
                return Err(MvError::new(
                    3,
                    format!("payload {prel} is shared with {first}; shared raw stays at its canonical home"),
                    None,
                ));
            }
            let target = if new_folder.is_empty() {
                basename(&prel).to_string()
            } else {
                join(&new_folder, basename(&prel))
            };
            mapping.insert(prel, target);
        }
    }
    if !is_dir
        && src.ends_with(".raw.blob")
        && let Some(own) = owners.get(src).filter(|o| !o.is_empty())
    {
        return Err(MvError::new(
            3,
            format!("payload {src} moves only with its envelope {}", own[0]),
            None,
        ));
    }
    let version = schema_version(Some(schema));
    let envelopes: HashSet<&String> = moved.iter().filter(|f| f.ends_with(".raw.md")).collect();
    if !envelopes.is_empty() && o.reason != "jdex-migration" {
        let mut consumers: Vec<(String, HashSet<String>)> = Vec::new();
        for page in &pages {
            let meta = provenance::page_meta(&root.join(page), &version);
            for edge in provenance::raw_edges(root, page, &meta) {
                let Some(resolved) = edge.resolved.filter(|r| envelopes.contains(r)) else {
                    continue;
                };
                match consumers.iter_mut().find(|(c, _)| *c == resolved) {
                    Some((_, refs)) => {
                        refs.insert(page.clone());
                    }
                    None => consumers.push((resolved, HashSet::from([page.clone()]))),
                }
            }
        }
        for (capture, references) in &consumers {
            if references.len() > 1 && references.iter().any(|r| !mapping.contains(r)) {
                return Err(MvError::new(
                    3,
                    format!("shared raw {capture} must stay at its canonical home"),
                    None,
                ));
            }
        }
    }
    for (old, new) in &mapping.items {
        check_path(root, old, "<src>")?;
        check_path(root, new, "<dst>")?;
        if root.join(new).exists() {
            return Err(MvError::new(3, format!("destination {new} already exists"), None));
        }
        let oid = gitcmd::blob_oid_head(root, old)?;
        let mut m = Obj::new();
        m.insert("from".into(), json!(old));
        m.insert("to".into(), json!(new));
        m.insert("raw".into(), json!(raw::is_raw_path_in(old, root)));
        m.insert("blob_oid".into(), json!(oid));
        plan.moves.push(m);
    }
    plan.mapping = mapping.clone();
    // Inbox publication guard.
    let atlas_id = match schema.get("atlas_id") {
        Some(v) if pyval::truthy(v) => pyval::str_(v),
        _ => String::new(),
    };
    let src_prefix = format!("{src}/");
    let inbound: Vec<xref::Ref> = if atlas_id.is_empty() {
        Vec::new()
    } else {
        xref::inbound(o.mesh_root.unwrap_or(root), &atlas_id)
            .map_err(|_| {
                MvError::new(
                    3,
                    "consumer unavailable: incomplete link scan",
                    Some("JDEX-LINK-UNRESOLVED"),
                )
            })?
            .into_iter()
            .filter(|r| r.target_path == src || r.target_path.starts_with(&src_prefix))
            .collect()
    };
    if !inbound.is_empty() && redirects::is_inbox_path(dst) {
        return Err(MvError::new(
            3,
            format!(
                "{src} has {} inbound cross-store reference(s); it may not move into a .01 inbox",
                inbound.len()
            ),
            Some("LINK-INTO-INBOX"),
        ));
    }
    // Rewrites over every mutable, non-raw Markdown page.
    let file_set: HashSet<String> = files.iter().cloned().collect();
    let mapf = Mapper {
        mapping: &mapping,
        src,
        dst,
    };
    let mut counts: HashMap<String, i64> = HashMap::new();
    for f in &pages {
        let new_page = mapping.get(f).cloned().unwrap_or_else(|| f.clone());
        let Ok(bytes) = std::fs::read(root.join(f)) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let (new_text, n) = rewrite_text(&text, f, &new_page, &|p: &str| mapf.map(p), &file_set, &version);
        if n != 0 && new_text != text {
            plan.rewrites.insert(new_page.clone(), new_text);
            counts.insert(new_page, n);
        }
    }
    // Destination folders that gain concept pages get an index.md (index_md_present).
    let mut new_indexes: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    let new_paths: HashSet<&String> = mapping.values().collect();
    for new_path in mapping.values() {
        if !new_path.ends_with(".md") || new_path.ends_with(".raw.md") || basename(new_path) == "index.md" {
            continue;
        }
        let folder = dirname(new_path);
        let idx = if folder.is_empty() {
            "index.md".to_string()
        } else {
            format!("{folder}/index.md")
        };
        if root.join(&idx).exists() || new_paths.contains(&idx) || plan.rewrites.contains(&idx) {
            continue;
        }
        new_indexes.entry(idx).or_default().push(basename(new_path).to_string());
    }
    for (idx, mut names) in new_indexes {
        if has_symlink_component(root, &[&idx]) {
            return Err(MvError::new(
                3,
                format!("index destination {idx} crosses a symlink"),
                Some("REDIRECT-ESCAPE"),
            ));
        }
        let title = match basename(dirname(&idx)) {
            "" => "Index",
            t => t,
        };
        names.sort();
        let lines: String = names
            .iter()
            .map(|n| {
                let path = markdown_links::encode_local_path(n).replace(' ', "%20");
                let destination = markdown_links::encode_reference_destination(&path, false);
                format!("- [{}]({destination})\n", splitext(n))
            })
            .collect();
        plan.rewrites.insert(idx.clone(), format!("# {title}\n\n{lines}"));
        counts.insert(idx, names.len() as i64);
    }
    let mut rc: Vec<(String, i64)> = counts.into_iter().collect();
    rc.sort();
    plan.rewrite_counts = rc;
    // Redirect append (+ flatten). Restore marks the lineage entry restored first.
    if o.restore {
        for e in red.entries.iter_mut() {
            let Value::Object(e) = e else { continue };
            if pyval::truthy_opt(e.get("restored_at")) {
                continue;
            }
            let from = pyval::str_(e.get("from").unwrap_or(&Value::Null));
            let to = pyval::str_(e.get("to").unwrap_or(&Value::Null));
            if from == dst && to == src {
                e.insert("restored_at".into(), json!(o.moved_at));
            }
        }
    }
    let reason = if o.restore { o.restore_reason } else { o.reason };
    let (r2, flattened) = redirects::append(Some(red), src, dst, o.moved_at, reason, &o.extra);
    red = r2;
    plan.redirects_flattened = flattened;
    // Inbound cross-store references must resolve to the new address via the redirect.
    let mapping_red = redirects::map_entries(&red.active());
    for r in &inbound {
        let target = r.target_path.trim_matches('/').to_string();
        let nxt = redirects::step(&mapping_red, &target);
        let resolved = nxt.as_ref().is_some_and(|nxt| {
            let pre = format!("{nxt}/");
            mapping.values().any(|v| v == nxt || v.starts_with(&pre))
        });
        if !resolved {
            let consumer = if r.withheld { Value::Null } else { json!(r.store) };
            plan.unresolved
                .push(json!({"consumer": consumer, "page": r.page, "target": target}));
        }
    }
    Ok((plan, red))
}

/// `_compile_exit`: run `validate --json --dry-run --migration-check` with
/// stdout captured; returns the exit code plus the `critical` findings and
/// any blocking warnings.
pub fn compile_exit(root: &Path, fleet_policy: Option<&str>, now: Option<&str>) -> (i32, Vec<Value>) {
    let (code, text) = out::capture(|| {
        validate::run_args(&ValidateArgs {
            root: Some(paths::s(root)),
            as_json: true,
            dry_run: true,
            migration_check: true,
            fleet_policy: fleet_policy.map(str::to_string),
            now: now.map(str::to_string),
            ..Default::default()
        })
    });
    let data: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
    let mut critical = match data.get("critical") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    if let Some(Value::Array(warnings)) = data.get("warnings") {
        critical.extend(
            warnings
                .iter()
                .filter(|f| !validate::non_blocking_warning(&f.get("id").map(pyval::str_).unwrap_or_default()))
                .cloned(),
        );
    }
    (code, critical)
}

fn prune_empty_dirs(root: &Path, dirs: impl IntoIterator<Item = String>) {
    let mut dirs: Vec<String> = dirs.into_iter().collect::<HashSet<_>>().into_iter().collect();
    dirs.sort();
    dirs.sort_by_key(|a| std::cmp::Reverse(a.chars().count()));
    for start in dirs {
        let mut rel = start;
        loop {
            let d = root.join(&rel);
            if rel.is_empty() || !d.is_dir() {
                break;
            }
            let empty = std::fs::read_dir(&d).map(|mut it| it.next().is_none()).unwrap_or(false);
            if !empty {
                break;
            }
            if std::fs::remove_dir(&d).is_err() {
                break;
            }
            rel = dirname(&rel).to_string();
        }
    }
}

fn os_err(e: &std::io::Error, p: &Path) -> MvError {
    MvError::Os(crate::core::jsonutil::oserror(e, p))
}

type Originals = Vec<(String, Option<Vec<u8>>)>;

/// `_restore_base`: undo a failed `execute` without touching concurrent work.
fn restore_base(root: &Path, plan: &Plan, originals: &Originals, index_tree: &str) -> Result<(), MvError> {
    if gitcmd::head_commit(root) != plan.base_revision {
        return Err(MvError::new(
            4,
            "HEAD changed during move; refusing to overwrite concurrent changes",
            None,
        ));
    }
    for m in plan.moves.iter().rev() {
        let (src, dst) = (root.join(pyval::str_(&m["from"])), root.join(pyval::str_(&m["to"])));
        if dst.exists() && !src.exists() {
            if let Some(parent) = src.parent() {
                std::fs::create_dir_all(parent).map_err(|e| os_err(&e, parent))?;
            }
            std::fs::rename(&dst, &src).map_err(|e| {
                MvError::Os(format!(
                    "[Errno {}] {}: '{}' -> '{}'",
                    e.raw_os_error().unwrap_or(0),
                    crate::core::owned_lock::strerror(&e),
                    dst.display(),
                    src.display()
                ))
            })?;
        }
    }
    for (rel, original) in originals {
        let p = root.join(rel);
        match original {
            None => match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(os_err(&e, &p)),
                _ => {}
            },
            Some(bytes) => std::fs::write(&p, bytes).map_err(|e| os_err(&e, &p))?,
        }
    }
    gitcmd::git(
        root,
        &["restore", "--staged", &format!("--source={index_tree}"), "--", "."],
        true,
        None,
    )?;
    let dirs = plan
        .mapping
        .values()
        .map(|v| dirname(v).to_string())
        .chain(originals.iter().map(|(rel, _)| dirname(rel).to_string()));
    prune_empty_dirs(root, dirs);
    Ok(())
}

/// Keyword options of Python's `execute`.
pub struct ExecOpts<'a> {
    pub no_commit: bool,
    pub message: &'a str,
    pub validate: bool,
    pub fleet_policy: Option<&'a str>,
    pub now: Option<&'a str>,
}

/// Apply a plan in the working tree; returns the commit or `None` (staged).
pub fn execute(
    root: &Path,
    _schema: &Obj,
    plan: &Plan,
    red: &Redirects,
    o: &ExecOpts,
) -> Result<Option<String>, MvError> {
    if has_symlink_component(root, &[redirects::REDIRECTS_FILE]) {
        return Err(MvError::new(
            3,
            format!("{} crosses a symlink", redirects::REDIRECTS_FILE),
            Some("REDIRECT-MALFORMED"),
        ));
    }
    let to_of = |m: &Obj| pyval::str_(&m["to"]);
    let from_of = |m: &Obj| pyval::str_(&m["from"]);
    // A migration can already have staged a registry or an earlier move.
    let index_tree = gitcmd::out(root, &["write-tree"], true)?;
    let reverse: HashMap<&String, &String> = plan.mapping.items.iter().map(|(s, d)| (d, s)).collect();
    let mut touched: Vec<String> = plan.rewrites.items.iter().map(|(p, _)| p.clone()).collect();
    touched.push(redirects::REDIRECTS_FILE.to_string());
    touched.sort();
    touched.dedup();
    let mut originals: Originals = Vec::new();
    for path in &touched {
        let rel = reverse.get(path).map(|s| s.to_string()).unwrap_or_else(|| path.clone());
        let p = root.join(&rel);
        let original = if p.exists() {
            Some(std::fs::read(&p).map_err(|e| os_err(&e, &p))?)
        } else {
            None
        };
        match originals.iter_mut().find(|(r, _)| *r == rel) {
            Some(slot) => slot.1 = original,
            None => originals.push((rel, original)),
        }
    }
    let res = (|| -> Result<Option<String>, MvError> {
        for m in &plan.moves {
            let (from, to) = (from_of(m), to_of(m));
            let dest = root.join(&to);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| os_err(&e, parent))?;
            }
            gitcmd::git(root, &["mv", "--", &from, &to], true, None)?;
            if !dest.exists() {
                return Err(MvError::new(4, format!("git mv failed for {from}"), None));
            }
        }
        prune_empty_dirs(root, plan.moves.iter().map(|m| dirname(&from_of(m)).to_string()));
        for (page, text) in &plan.rewrites.items {
            let p = root.join(page);
            std::fs::write(&p, text).map_err(|e| os_err(&e, &p))?;
        }
        redirects::save(root, red).map_err(|e| MvError::new(4, e.to_string(), Some("REDIRECT-MALFORMED")))?;
        let mut args: Vec<&str> = vec!["add", "--"];
        args.extend(touched.iter().map(String::as_str));
        gitcmd::git(root, &args, true, None)?;
        for m in &plan.moves {
            if m.get("raw") == Some(&Value::Bool(true))
                && let Some(Value::String(oid)) = m.get("blob_oid")
                && !oid.is_empty()
            {
                let got = gitcmd::out(root, &["rev-parse", &format!(":{}", to_of(m))], true)?;
                if &got != oid {
                    return Err(MvError::new(
                        4,
                        format!("raw file {} changed bytes during the move", from_of(m)),
                        None,
                    ));
                }
            }
        }
        if o.validate {
            let (code, critical) = compile_exit(root, o.fleet_policy, o.now);
            if code != 0 {
                let unresolved = critical.iter().any(|f| {
                    let v = f.get("code").or_else(|| f.get("id"));
                    v == Some(&json!("JDEX-LINK-UNRESOLVED"))
                });
                if unresolved {
                    return Err(MvError::new(
                        3,
                        "unresolved migration reference",
                        Some("JDEX-LINK-UNRESOLVED"),
                    ));
                }
                let mut detail = critical
                    .iter()
                    .take(3)
                    .map(|c| {
                        let g = |k: &str| match c.get(k) {
                            Some(v) => pyval::str_(v),
                            None => "None".into(),
                        };
                        format!("{} {}: {}", g("id"), g("path"), g("msg"))
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                if detail.is_empty() {
                    detail = format!("compile exit {code}");
                }
                return Err(MvError::new(
                    4,
                    format!("compile --migration-check failed on the staged result: {detail}"),
                    None,
                ));
            }
        }
        if o.no_commit {
            return Ok(None);
        }
        gitcmd::git(root, &["commit", "-q", "-m", o.message], true, None)?;
        Ok(gitcmd::head_commit(root))
    })();
    if res.is_err() {
        restore_base(root, plan, &originals, &index_tree)?;
    }
    res
}

/// Arguments of `run(src, dst, root, ...)`.
pub struct Args {
    pub src: String,
    pub dst: String,
    pub dry_run: bool,
    pub reason: String,
    pub restore: bool,
    pub no_commit: bool,
    pub fleet_policy: Option<String>,
    pub now: Option<String>,
}

pub fn run(m: &Matches) -> i32 {
    let a = Args {
        src: m.str("src").unwrap_or_default(),
        dst: m.str("dst").unwrap_or_default(),
        dry_run: m.flag("dry_run"),
        reason: m.str("reason").unwrap_or_else(|| "renamed".into()),
        restore: m.flag("restore"),
        no_commit: m.flag("no_commit"),
        fleet_policy: m.str("fleet_policy"),
        now: m.str("now"),
    };
    run_args(&a, m.str("root").as_deref(), m.flag("as_json"))
}

/// `run(src, dst, root, dry_run=..., ...)` with explicit arguments.
pub fn run_args(a: &Args, root: Option<&str>, as_json: bool) -> i32 {
    let r = store_root(root);
    let mut payload = Obj::new();
    payload.insert("ok".into(), json!(false));
    payload.insert("dry_run".into(), json!(a.dry_run));
    payload.insert("base_revision".into(), Value::Null);
    let mut lock = None;
    let res = run_inner(&r, a, &mut payload, &mut lock);
    if let Some(l) = &lock {
        release_store_lock(l);
    }
    match res {
        Ok(()) => {
            emit(&payload, as_json);
            0
        }
        Err(MvError::Mv { code, msg, finding }) => {
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(msg));
            payload.insert("code".into(), json!(finding));
            payload.insert("exit".into(), json!(code));
            emit(&payload, as_json);
            code
        }
        Err(MvError::Policy(msg)) => {
            let mut p = Obj::new();
            p.insert("ok".into(), json!(false));
            p.insert("error".into(), json!(msg));
            emit(&p, as_json);
            2
        }
        Err(MvError::Git(msg) | MvError::Os(msg)) => {
            payload.insert("ok".into(), json!(false));
            payload.insert("error".into(), json!(msg));
            payload.insert("exit".into(), json!(4));
            emit(&payload, as_json);
            4
        }
        Err(MvError::Other(msg)) => {
            out::eprintln(&format!("Error: {msg}"));
            1
        }
    }
}

fn run_inner(
    r: &Path,
    a: &Args,
    payload: &mut Obj,
    lock: &mut Option<crate::core::schema_upgrade::StoreLock>,
) -> Result<(), MvError> {
    if a.reason != "renamed" && a.reason != "archived" {
        return Err(MvError::new(2, "--reason must be renamed or archived", None));
    }
    let mut schema = load_schema(r).map_err(|e| MvError::new(2, e, None))?;
    if !gitcmd::is_repo(r) || gitcmd::head_commit(r).is_none() {
        return Err(MvError::new(
            2,
            "atlas mv needs the store root to be a Git repository with at least one commit",
            None,
        ));
    }
    let not_clean = |d: &[String]| {
        MvError::new(
            5,
            format!("working tree is not clean ({} path(s), e.g. {})", d.len(), d[0]),
            None,
        )
    };
    let d = dirty(r)?;
    if !d.is_empty() {
        return Err(not_clean(&d));
    }
    if !a.dry_run {
        match acquire_store_lock(r, "mv") {
            Ok(l) => *lock = Some(l),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(MvError::new(5, "store writer lock is busy", None));
            }
            Err(e) => {
                return Err(MvError::Os(crate::core::jsonutil::oserror(
                    &e,
                    &r.join(crate::core::schema_upgrade::LOCK_NAME),
                )));
            }
        }
        schema = load_schema(r).map_err(|e| MvError::new(2, e, None))?;
        let d = dirty(r)?;
        if !d.is_empty() {
            return Err(not_clean(&d));
        }
    }
    let (src_n, dst_n) = (norm(&a.src), norm(&a.dst));
    let day = today(a.now.as_deref())?;
    let (plan, red) = plan_move(r, &schema, &src_n, &dst_n, &PlanOpts::new(a.restore, &a.reason, &day))?;
    payload.insert("base_revision".into(), json!(plan.base_revision));
    payload.insert(
        "moves".into(),
        Value::Array(plan.moves.iter().cloned().map(Value::Object).collect()),
    );
    payload.insert(
        "rewrites".into(),
        Value::Array(
            plan.rewrite_counts
                .iter()
                .map(|(p, n)| json!({"page": p, "count": n}))
                .collect(),
        ),
    );
    payload.insert("redirects_appended".into(), json!(1));
    payload.insert("redirects_flattened".into(), json!(plan.redirects_flattened));
    payload.insert("unresolved".into(), Value::Array(plan.unresolved.clone()));
    payload.insert("commit".into(), Value::Null);
    if !plan.unresolved.is_empty() {
        return Err(MvError::new(
            3,
            format!("{} inbound reference(s) would not resolve", plan.unresolved.len()),
            Some("JDEX-LINK-UNRESOLVED"),
        ));
    }
    if a.dry_run {
        payload.insert("ok".into(), json!(true));
    } else {
        let message = format!("atlas mv: {src_n} -> {dst_n}");
        let commit = execute(
            r,
            &schema,
            &plan,
            &red,
            &ExecOpts {
                no_commit: a.no_commit,
                message: &message,
                validate: true,
                fleet_policy: a.fleet_policy.as_deref(),
                now: a.now.as_deref(),
            },
        )?;
        payload.insert("commit".into(), json!(commit));
        payload.insert("ok".into(), json!(true));
    }
    Ok(())
}

fn emit(payload: &Obj, as_json: bool) {
    if as_json {
        out::json2(&Value::Object(payload.clone()));
        return;
    }
    if !pyval::truthy_opt(payload.get("ok")) {
        let err = payload.get("error").map(pyval::str_).unwrap_or_else(|| "None".into());
        out::println(&format!("atlas mv — refused: {err}"));
        return;
    }
    let verb = if pyval::truthy_opt(payload.get("dry_run")) {
        "plan"
    } else {
        "moved"
    };
    let empty = Vec::new();
    let moves = payload.get("moves").and_then(Value::as_array).unwrap_or(&empty);
    let rewrites: i64 = payload
        .get("rewrites")
        .and_then(Value::as_array)
        .unwrap_or(&empty)
        .iter()
        .filter_map(|r| r.get("count").and_then(Value::as_i64))
        .sum();
    out::println(&format!(
        "atlas mv — {verb}: {} file(s), {rewrites} link rewrite(s)",
        moves.len()
    ));
    for m in moves {
        let tag = if m.get("raw") == Some(&Value::Bool(true)) {
            " (raw, identical blob)"
        } else {
            ""
        };
        out::println(&format!(
            "  {} -> {}{tag}",
            pyval::str_(&m["from"]),
            pyval::str_(&m["to"])
        ));
    }
    if let Some(c) = payload.get("commit")
        && pyval::truthy(c)
    {
        out::println(&format!("commit: {}", pyval::str_(c)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_and_posix_helpers() {
        assert_eq!(norm(" ./a/b/ "), "a/b");
        assert_eq!(norm(".\\x\\"), "x");
        assert_eq!(relpath("a/b/c.md", "a/d"), "../b/c.md");
        assert_eq!(relpath("c.md", "."), "c.md");
        assert_eq!(dirname("a/b.md"), "a");
        assert_eq!(dirname("b.md"), "");
        assert_eq!(splitext(".hidden"), ".hidden");
        assert_eq!(splitext("x.tar.md"), "x.tar");
    }

    #[test]
    fn rewrites_links_and_relates_to() {
        let mut mapping = OrderedMap::default();
        mapping.insert("a/x.md".into(), "b/x.md".into());
        let mapf = Mapper {
            mapping: &mapping,
            src: "a/x.md",
            dst: "b/x.md",
        };
        let files: HashSet<String> = ["a/x.md", "a/y.md"].iter().map(|s| s.to_string()).collect();
        let text = "---\nrelates_to:\n  - path: a/x.md\n    rel: r\n  - {path: 'a/x.md#h'}\n---\nSee [x](x.md) and [z](<x.md>).\n\n[ref]: x.md\n";
        let (out, n) = rewrite_text(text, "a/y.md", "a/y.md", &|p: &str| mapf.map(p), &files, "2.0");
        assert_eq!(
            out,
            "---\nrelates_to:\n  - path: b/x.md\n    rel: r\n  - {path: 'b/x.md#h'}\n---\nSee [x](../b/x.md) and [z](<../b/x.md>).\n\n[ref]: ../b/x.md\n"
        );
        assert_eq!(n, 5);
    }

    #[test]
    fn rewrites_skip_code_and_follow_absolute_and_wikilinks() {
        let mut mapping = OrderedMap::default();
        mapping.insert("a/x.md".into(), "b/x.md".into());
        let mapf = Mapper {
            mapping: &mapping,
            src: "a/x.md",
            dst: "b/x.md",
        };
        let files: HashSet<String> = ["a/x.md", "a/y.md"].iter().map(|s| s.to_string()).collect();
        let text = "See [x](/a/x.md#h) and `[c](x.md)` and [[x.md|X]] and [[ x.md ]].\n\n```\n[f](x.md)\n```\n[s](x%20y.md) [q](x.md)\n";
        let (out, n) = rewrite_text(text, "a/y.md", "a/y.md", &|p: &str| mapf.map(p), &files, "2.0");
        assert_eq!(
            out,
            "See [x](/b/x.md#h) and `[c](x.md)` and [[../b/x.md|X]] and [[ ../b/x.md ]].\n\n```\n[f](x.md)\n```\n[s](x%20y.md) [q](../b/x.md)\n"
        );
        assert_eq!(n, 4);
        let legacy = "---\ntitle: a: b\nrelates_to:\n  - path: a/x.md\n---\nbody\n";
        let (out, n) = rewrite_text(legacy, "a/y.md", "a/y.md", &|p: &str| mapf.map(p), &files, "1.0");
        assert_eq!(out, "---\ntitle: a: b\nrelates_to:\n  - path: b/x.md\n---\nbody\n");
        assert_eq!(n, 1);
        assert_eq!(
            rewrite_text(legacy, "a/y.md", "a/y.md", &|p: &str| mapf.map(p), &files, "2.0").1,
            0
        );
    }
}

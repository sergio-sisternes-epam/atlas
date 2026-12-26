//! Port of `RecallGate` from `scripts/atlas_cli/core/recall.py`: the
//! query-local path snapshot that admits recall pages and redacts every
//! spelling of raw evidence (envelopes, payloads and their aliases) from
//! hits, previews and relation edges. Spans are byte offsets internally;
//! `excerpt` takes and cuts by character offsets like Python.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::core::frontmatter::{is_raw_type, read_header};
use crate::core::mesh_scope::{self, DiscoverError, Member, STATUS_EXCLUDED, STATUS_OK};
use crate::core::paths::{self, INGEST_WORKSPACE_PREFIX, SKIP_DIRS, has_symlink_component, join_under, regular_file};
use crate::core::projection::ProjectedPage;
use crate::core::provenance::local_targets;
use crate::core::pycasefold::casefold;
use crate::core::pyval;
use crate::core::raw::pyutil::{normpath_str, unquote};
use crate::core::recall_config::schema_version;
use crate::core::schema::{load_schema, staging_dir_name};
use crate::core::xref::RawCaptures;

type Obj = Map<String, Value>;
type Seen = HashSet<(String, String)>;
type Listing = Option<HashMap<String, (String, Kind)>>;
type MeshRoot = (PathBuf, Option<Member>);

static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\](?:\(\s*|:\s+)(?:<([^>]+)>|([^\s)]+))").unwrap());
static ATLAS_URI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"atlas://[^\s<>'"`)\]]+"#).unwrap());
static TEXT_PATH: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fancy_regex::Regex::new(
        r"(?<![A-Za-z0-9])(?:\.{1,2}/|/)?(?:[A-Za-z0-9_~.@%+-]+/)*[A-Za-z0-9_~.@%+-]+(?:\.[A-Za-z0-9_-]+|%2[eE][A-Za-z0-9_-]+)",
    )
    .unwrap()
});
const RUN_WORD: &str = r"[\w~.@%+/&'(),;!=$-]+";
static TEXT_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("{RUN_WORD}(?: {RUN_WORD})*")).unwrap());
static URI_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r#"atlas://[^\s<>"`\]]+(?: {RUN_WORD})*"#)).unwrap());
static SPACED_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\]\(\s*([^\s()<>"'][^()<>"'\n]*?)(?:\s+(?:"[^"\n]*"|'[^'\n]*'))?\s*\)"#).unwrap());
static LINK_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\](?:\([ \t]*|:[ \t]+)<?").unwrap());
static PATH_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\.|%2[eE])[A-Za-z0-9_-]+\z").unwrap());
static NON_SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\s\x1c-\x1f]+").unwrap());

const TRAILING: &str = ".,;:!?";
const TEXT_TRAILING: &str = ".,;:!?')";
const RAW_SUFFIXES: [&str; 2] = [".raw.md", ".raw.blob"];
const NAME_MAX: usize = 255;
pub const SNIPPET_WIDTH: usize = 160;

const DEAD: i32 = 0;
const MISSING: i32 = 1;
const MAYBE: i32 = 2;
const EXISTS: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Link,
    Dir,
    File,
}

fn fold(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    casefold(&name.nfc().collect::<String>())
}

fn raw_suffix(s: &str) -> bool {
    let f = casefold(s);
    RAW_SUFFIXES.iter().any(|x| f.ends_with(x))
}

fn rstrip_chars<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_end_matches(|c| chars.contains(c))
}

fn bare(target: &str) -> &str {
    let t = target.split('#').next().unwrap_or("");
    t.split('?').next().unwrap_or("")
}

fn has_space(s: &str) -> bool {
    s.chars().any(pyval::isspace)
}

/// `posixpath.dirname`.
fn dirname(p: &str) -> String {
    let head = match p.rfind('/') {
        Some(i) => &p[..=i],
        None => "",
    };
    if !head.is_empty() && !head.chars().all(|c| c == '/') {
        head.trim_end_matches('/').to_string()
    } else {
        head.to_string()
    }
}

/// `posixpath.join(a, b)`.
fn join(a: &str, b: &str) -> String {
    if b.starts_with('/') || a.is_empty() {
        b.to_string()
    } else if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

fn parts_of(rel: &str) -> Vec<String> {
    Path::new(rel)
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect()
}

fn posix(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.is_empty() { ".".into() } else { s }
}

/// `Path(location).relative_to(root).as_posix()` on lexical absolute paths.
fn relative(location: &Path, root: &Path) -> String {
    posix(location.strip_prefix(root).unwrap_or(location))
}

fn unknown(e: &std::io::Error, strict: bool) -> bool {
    strict && !(e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(20))
}

/// Byte offset of each character, plus the end.
fn char_offsets(s: &str) -> Vec<usize> {
    let mut v: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    v.push(s.len());
    v
}

fn char_prefix(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// `_replace_spans`: replace byte spans with `[redacted]`, last first.
fn replace_spans(value: &str, spans: &[(usize, usize)]) -> String {
    let mut sorted = spans.to_vec();
    sorted.sort();
    let mut out = value.to_string();
    for (start, end) in sorted.into_iter().rev() {
        let end = end.min(out.len());
        if start > end || !out.is_char_boundary(start) || !out.is_char_boundary(end) {
            continue;
        }
        out.replace_range(start..end, "[redacted]");
    }
    out
}

/// `_markdown_destinations(text)`: non-overlapping decoded destinations as byte spans.
fn markdown_destinations(text: &str) -> Vec<(usize, usize, String)> {
    use crate::core::markdown_links as ml;
    let offsets = char_offsets(text);
    let mut spans = ml::inline_destinations(text);
    spans.extend(ml::reference_destinations(text));
    spans.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let mut out = Vec::new();
    let mut previous_end = 0;
    for (start, end, source) in spans {
        if start < previous_end {
            continue;
        }
        previous_end = end;
        let target = ml::decode_reference_destination(&source);
        let (s, e) = if source.starts_with('<') {
            (start + 1, end - 1)
        } else {
            (start, end)
        };
        let at = |i: usize| offsets.get(i).copied().unwrap_or(text.len());
        out.push((at(s), at(e), target));
    }
    out
}

/// Query-local path snapshot. Excluded names never enter the manifest.
pub struct RecallGate {
    pub root: PathBuf,
    pub allowed: BTreeSet<String>,
    pub known: BTreeSet<String>,
    unverified: Vec<String>,
    members: OnceCell<Option<Vec<Member>>>,
    captures: OnceCell<RawCaptures>,
    mesh_roots: OnceCell<Vec<MeshRoot>>,
    closed_roots: OnceCell<Option<HashSet<PathBuf>>>,
    verdicts: RefCell<HashMap<String, i32>>,
    listings: RefCell<HashMap<String, Listing>>,
}

impl RecallGate {
    pub fn new(root: &Path, allowed: BTreeSet<String>, known: BTreeSet<String>) -> Self {
        let unverified = known.iter().filter(|p| p.ends_with('/')).cloned().collect();
        RecallGate {
            root: root.to_path_buf(),
            allowed,
            known,
            unverified,
            members: OnceCell::new(),
            captures: OnceCell::new(),
            mesh_roots: OnceCell::new(),
            closed_roots: OnceCell::new(),
            verdicts: RefCell::new(HashMap::new()),
            listings: RefCell::new(HashMap::new()),
        }
    }

    /// `gate(path)`.
    pub fn allows(&self, path: &str) -> bool {
        self.allowed.contains(path)
    }

    fn raw_captures(&self) -> &RawCaptures {
        self.captures.get_or_init(|| match self.members() {
            None => RawCaptures::new(|| Ok(None), true),
            Some(_) if !paths::skipping_symlinks() => paths::store_raw_captures(&self.root, true),
            Some(members) => {
                let mut roots = vec![self.root.clone()];
                roots.extend(members.iter().filter(|m| m.status == STATUS_OK).map(|m| m.root.clone()));
                RawCaptures::of(roots)
            }
        })
    }

    /// `None` means the mesh boundary could not be verified, not an empty mesh.
    fn members(&self) -> Option<&Vec<Member>> {
        self.members.get_or_init(|| self.load_members()).as_ref()
    }

    fn load_members(&self) -> Option<Vec<Member>> {
        let deps = crate::core::graph::GraphMeshDeps;
        match mesh_scope::discover_opts(&deps, &paths::s(&self.root), true, true) {
            Ok(mesh) => Some(mesh_scope::members(&mesh)),
            Err(DiscoverError::NoMesh(_)) => Some(Vec::new()),
            Err(DiscoverError::Scope(e)) => {
                if e.0.starts_with("cannot establish lexical mesh membership for ")
                    && self.empty_ancestor_mesh() == Some(true)
                {
                    return Some(Vec::new());
                }
                None
            }
        }
    }

    fn empty_ancestor_mesh(&self) -> Option<bool> {
        let root = paths::abspath(&self.root);
        let mut found = false;
        for directory in root.ancestors() {
            if mesh_scope::strict_listing(&crate::core::meshfile::mesh_path(directory)).ok()? {
                let data = crate::core::meshfile::load_required(directory).ok()?;
                if pyval::truthy_opt(data.get("stores")) {
                    return Some(false);
                }
                found = true;
            }
        }
        Some(found)
    }

    /// Preserve a cross-store citation only after checking its exact destination.
    fn mesh_preview(&self, uri: &str) -> Option<String> {
        if paths::skipping_symlinks() {
            return None;
        }
        let members = self.members()?;
        let decoded = casefold(&unquote(uri));
        if decoded.contains(".raw.md")
            || decoded.contains(".raw.blob")
            || decoded.split('/').any(|p| p == "..")
            || decoded.contains('\\')
        {
            return None;
        }
        let hosts = mesh_scope::mesh_hosts(members.iter().map(|m| m.atlas_id.as_str()));
        let (matches, rel): (Vec<&Member>, String) = if mesh_scope::is_canonical_host(uri, Some(&hosts)) {
            let (key, rel) = mesh_scope::parse_node_id(uri, Some(&hosts)).ok()?;
            (members.iter().filter(|m| m.atlas_id == key).collect(), rel)
        } else {
            let rest = uri.strip_prefix("atlas://").unwrap_or(uri);
            let (name, path) = rest.split_once('/').unwrap_or((rest, ""));
            let name = name.to_lowercase();
            (
                members
                    .iter()
                    .filter(|m| mesh_scope::repo_name(&m.atlas_id).to_lowercase() == name)
                    .collect(),
                mesh_scope::decode_path(path),
            )
        };
        if matches.len() != 1 || matches[0].status != STATUS_OK {
            return None;
        }
        let root = &matches[0].root;
        let target = join_under(root, &[&rel])?;
        let skipped = parts_of(&rel)
            .iter()
            .any(|p| SKIP_DIRS.contains(&p.as_str()) || p.starts_with(INGEST_WORKSPACE_PREFIX));
        if !rel.ends_with(".md")
            || rel.ends_with(".raw.md")
            || self.closed_location(&target)
            || skipped
            || has_symlink_component(root, &[&rel])
        {
            return None;
        }
        let schema = load_schema(root).ok()?;
        let staging = staging_dir_name(Some(&schema));
        if Path::new(&rel).starts_with(&staging) || !regular_file(&target) {
            return None;
        }
        if std::fs::metadata(&target).ok()?.nlink() != 1 {
            return None;
        }
        let meta = read_header(&target, &schema_version(Some(&schema))).ok()?;
        if is_raw_type(&meta) || mesh_scope::is_restricted(Some(&meta)) {
            None
        } else {
            Some(uri.to_string())
        }
    }

    /// Resolve before checking eligibility: provenance is root-first,
    /// Markdown page-first. Never retry a rejected destination as another page.
    pub fn target(&self, page: &str, target: &str, markdown: bool) -> Option<String> {
        let b = bare(target);
        if b.starts_with("atlas://") {
            return self.mesh_preview(b);
        }
        let path = unquote(b);
        if path.contains(':') {
            return None;
        }
        for candidate in local_targets(page, &path, markdown) {
            let resolved = normpath_str(&candidate);
            if self.unverified.iter().any(|u| resolved.starts_with(u.as_str())) {
                return None;
            }
            if self.known.contains(&resolved) {
                if !self.allows(&resolved)
                    || (self.members().is_none()
                        && self.raw_file_reference(&self.root.clone(), &resolved, &mut Seen::new(), true, false))
                {
                    return None;
                }
                return Some(resolved);
            }
        }
        None
    }

    pub fn unsafe_value(&self, page: &str, value: &Value) -> bool {
        match value {
            Value::Object(m) => m
                .iter()
                .any(|(k, v)| self.unsafe_str(page, k) || self.unsafe_value(page, v)),
            Value::Array(a) => a.iter().any(|v| self.unsafe_value(page, v)),
            Value::String(s) => self.unsafe_str(page, s),
            _ => false,
        }
    }

    pub fn unsafe_str(&self, page: &str, value: &str) -> bool {
        let decoded = casefold(&unquote(value));
        if decoded.contains(".raw.md") || decoded.contains(".raw.blob") || decoded.contains("atlas://") {
            return true;
        }
        for c in LINK.captures_iter(value) {
            let target = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str()).unwrap_or("");
            if !target.starts_with('#') && self.target(page, target, true).is_none() {
                return true;
            }
        }
        if self.text_spellings(page, value).iter().any(|(_, _, raw)| *raw) {
            return true;
        }
        TEXT_PATH
            .find_iter(value)
            .flatten()
            .any(|m| self.raw_path_reference(page, m.as_str(), true, false))
    }

    fn remember(&self, key: String, decide: impl FnOnce() -> bool) -> bool {
        if let Some(v) = self.verdicts.borrow().get(&key) {
            return *v != 0;
        }
        let v = decide();
        self.verdicts.borrow_mut().insert(key, v as i32);
        v
    }

    /// `spelled`: `candidate` was cut from running text, so it is raw only
    /// when it names an existing entry (or one that cannot be inspected).
    fn raw_path_reference(&self, page: &str, candidate: &str, page_first: bool, spelled: bool) -> bool {
        self.remember(format!("path\0{page}\0{candidate}\0{page_first}\0{spelled}"), || {
            self.classify_path(page, candidate, page_first, spelled)
        })
    }

    fn classify_path(&self, page: &str, candidate: &str, page_first: bool, spelled: bool) -> bool {
        let unquoted = unquote(candidate).replace('\\', "/");
        let mut candidate = rstrip_chars(&unquoted, TRAILING).to_string();
        if candidate.starts_with("atlas://") {
            return self.raw_mesh_reference(&candidate, spelled);
        }
        if !spelled && raw_suffix(&candidate) {
            return true;
        }
        if candidate.starts_with('/') {
            let raw = self.raw_location(Path::new(&normpath_str(&candidate)), &mut Seen::new(), true, spelled);
            if raw || self.members().is_none() {
                return raw;
            }
            candidate = candidate.trim_start_matches('/').to_string();
        }
        let store_path = normpath_str(&candidate);
        let root = self.root.clone();
        if self.raw_file_reference(&root, &store_path, &mut Seen::new(), false, spelled) {
            return true;
        }
        if let Some(project) = self.mesh_project()
            && !store_path.starts_with("../")
            && store_path != ".."
            && self.raw_location(
                Path::new(&join(&paths::s(&project), &store_path)),
                &mut Seen::new(),
                false,
                spelled,
            )
        {
            return true;
        }
        if page_first
            && !self.known.contains(&store_path)
            && self.raw_file_reference(
                &root,
                &normpath_str(&join(&dirname(page), &candidate)),
                &mut Seen::new(),
                false,
                spelled,
            )
        {
            return true;
        }
        self.unverified_mesh_path(page, &candidate)
    }

    /// A project-relative spelling can be ambiguous with a local path.
    fn unverified_mesh_path(&self, page: &str, spelling: &str) -> bool {
        self.members().is_none()
            && spelling.contains('/')
            && !local_targets(page, spelling, false)
                .iter()
                .any(|p| self.known.contains(&normpath_str(p)))
    }

    /// Lexical store and member roots, most specific first. `None` is the searched store.
    fn mesh_roots(&self) -> &Vec<MeshRoot> {
        self.mesh_roots.get_or_init(|| {
            let root = paths::abspath(&self.root);
            let Some(members) = self.members() else {
                let mut chain: Vec<PathBuf> = root.ancestors().map(Path::to_path_buf).collect();
                chain.reverse();
                let all_dirs = chain
                    .iter()
                    .all(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_dir()));
                return if all_dirs { vec![(root, None)] } else { Vec::new() };
            };
            let mut own: Vec<PathBuf> = vec![root.clone()];
            let resolved = paths::resolve(&self.root);
            if !own.contains(&resolved) {
                own.push(resolved);
            }
            let mut roots: Vec<MeshRoot> = own.iter().map(|r| (r.clone(), None)).collect();
            for member in members {
                let r = paths::abspath(&member.root);
                if !own.contains(&r) {
                    roots.push((r, Some(member.clone())));
                }
            }
            roots.sort_by_key(|(r, _)| std::cmp::Reverse(r.components().count()));
            roots
        })
    }

    fn mesh_project(&self) -> Option<PathBuf> {
        self.members()?.iter().find_map(|m| m.project.clone())
    }

    fn mesh_root_at(&self, location: &Path) -> Option<MeshRoot> {
        let at = paths::abspath(location);
        self.mesh_roots().iter().find(|(r, _)| at.starts_with(r)).cloned()
    }

    fn closed_location(&self, location: &Path) -> bool {
        match self.mesh_root_at(location) {
            None => self.members().is_none(),
            Some((_, member)) => member.is_some_and(|m| m.status != STATUS_OK),
        }
    }

    /// Classify an absolute lexical path with the store or mesh member that holds it.
    fn raw_location(&self, location: &Path, seen: &mut Seen, escape: bool, spelled: bool) -> bool {
        let Some((root, member)) = self.mesh_root_at(location) else {
            return self.members().is_none();
        };
        if let Some(m) = &member
            && m.status != STATUS_OK
        {
            return escape || m.status == STATUS_EXCLUDED;
        }
        let rel = relative(&paths::abspath(location), &root);
        self.raw_file_reference(&root, &rel, seen, member.is_some(), spelled)
    }

    /// True when `rel` under `root` names raw evidence.
    fn raw_file_reference(&self, root: &Path, rel: &str, seen: &mut Seen, strict: bool, spelled: bool) -> bool {
        if rel.starts_with("../") || rel == ".." {
            if !seen.insert((paths::s(root), rel.to_string())) {
                return false;
            }
            return self.raw_location(&root.join(rel), seen, true, spelled);
        }
        if rel.is_empty() || rel == "." || rel.starts_with('/') {
            return false;
        }
        let location = paths::abspath(&root.join(rel));
        let matched = self.mesh_root_at(&location);
        let mut root = root.to_path_buf();
        let mut rel = rel.to_string();
        let mut strict = strict;
        if self.members().is_none() {
            let Some((mroot, _)) = matched else {
                return true;
            };
            rel = relative(&location, &mroot);
            root = mroot;
            strict = true;
        } else if let Some((mroot, Some(member))) = matched {
            if member.status != STATUS_OK {
                return true;
            }
            rel = relative(&location, &mroot);
            root = mroot;
            strict = true;
            if rel == "." {
                return false;
            }
        }
        if !spelled && raw_suffix(&rel) {
            return true;
        }
        let parts = parts_of(&rel);
        if parts.iter().any(|p| {
            [".git", ".atlas", "mesh", "schema.d", "CONTRACT.json", "SCHEMA.json"].contains(&p.as_str())
                || p.starts_with(INGEST_WORKSPACE_PREFIX)
        }) {
            return true;
        }
        if !seen.insert((paths::s(&root), rel.clone())) {
            return false;
        }
        let mut path = root.clone();
        for (index, part) in parts.iter().enumerate() {
            path = path.join(part);
            let is_link = match std::fs::symlink_metadata(&path) {
                Ok(m) => m.file_type().is_symlink(),
                Err(e) => return unknown(&e, strict),
            };
            if is_link {
                if self.members().is_none() || index != parts.len() - 1 {
                    return true;
                }
                let target = match std::fs::read_link(&path) {
                    Ok(t) => t,
                    Err(e) => return unknown(&e, strict),
                };
                if target.is_absolute() {
                    return match target.strip_prefix(&root) {
                        Ok(r) => self.raw_file_reference(&root, &posix(r), seen, strict, false),
                        Err(_) => self.raw_location(&target, seen, true, false),
                    };
                }
                let target_rel = normpath_str(&join(&dirname(&rel), &target.to_string_lossy()));
                return self.raw_file_reference(&root, &target_rel, seen, strict, false);
            }
        }
        if spelled && raw_suffix(&rel) {
            return true;
        }
        let info = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) => return unknown(&e, strict),
        };
        if !info.file_type().is_file() {
            return false;
        }
        if info.nlink() > 1 && self.raw_captures().aliased_by(&info).unwrap_or(true) {
            return true;
        }
        if path.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".md")) {
            let schema = load_schema(&root).ok();
            return match read_header(&path, &schema_version(schema.as_ref())) {
                Ok(meta) => is_raw_type(&meta),
                Err(_) => strict,
            };
        }
        false
    }

    fn raw_mesh_reference(&self, uri: &str, spelled: bool) -> bool {
        if self.members().is_none() {
            return true;
        }
        self.remember(format!("uri\0{uri}\0{spelled}"), || self.classify_uri(uri, spelled))
    }

    fn classify_uri(&self, uri: &str, spelled: bool) -> bool {
        let uri = rstrip_chars(bare(uri), TEXT_TRAILING);
        let rest = uri.strip_prefix("atlas://").unwrap_or(uri);
        let (name, raw_path) = rest.split_once('/').unwrap_or((rest, ""));
        let decoded = mesh_scope::decode_path(raw_path);
        if raw_suffix(&decoded) && (!spelled || !has_space(uri)) {
            return true;
        }
        let empty = Vec::new();
        let members = self.members().unwrap_or(&empty);
        let hosts = mesh_scope::mesh_hosts(members.iter().map(|m| m.atlas_id.as_str()));
        let (matches, rel): (Vec<&Member>, String) = if mesh_scope::is_canonical_host(uri, Some(&hosts)) {
            let Ok((key, rel)) = mesh_scope::parse_node_id(uri, Some(&hosts)) else {
                return false;
            };
            let schema = load_schema(&self.root).ok();
            let own = pyval::str_or_empty(
                schema
                    .as_ref()
                    .and_then(|s| s.get("atlas_id"))
                    .filter(|v| pyval::truthy(v)),
            );
            if key == own {
                let root = self.root.clone();
                return self.raw_file_reference(&root, &rel, &mut Seen::new(), false, spelled);
            }
            (members.iter().filter(|m| m.atlas_id == key).collect(), rel)
        } else {
            let name = casefold(name);
            (
                members
                    .iter()
                    .filter(|m| casefold(&mesh_scope::repo_name(&m.atlas_id)) == name)
                    .collect(),
                decoded,
            )
        };
        if matches.len() != 1 {
            return false;
        }
        if matches[0].status != STATUS_OK {
            return true;
        }
        let root = matches[0].root.clone();
        self.raw_file_reference(&root, &rel, &mut Seen::new(), true, spelled)
    }

    fn raw_relation_reference(&self, page: &str, candidate: &str) -> bool {
        let unquoted = unquote(candidate).replace('\\', "/");
        let candidate = rstrip_chars(&unquoted, ".,;:!?");
        if candidate.starts_with("atlas://") {
            return self.raw_mesh_reference(candidate, false);
        }
        if self.members().is_none() && candidate.starts_with('/') {
            return self.raw_path_reference(page, candidate, true, false);
        }
        if raw_suffix(candidate) {
            return true;
        }
        let root = self.root.clone();
        for target in local_targets(page, candidate, false) {
            let resolved = normpath_str(&target);
            if self.raw_file_reference(&root, &resolved, &mut Seen::new(), false, false) {
                return true;
            }
            if self.known.contains(&resolved) {
                return false;
            }
        }
        self.unverified_mesh_path(page, candidate)
    }

    fn raw_markdown_reference(&self, page: &str, candidate: &str, spelled: bool) -> bool {
        self.remember(format!("markdown\0{page}\0{candidate}\0{spelled}"), || {
            self.classify_markdown(page, candidate, spelled)
        })
    }

    fn classify_markdown(&self, page: &str, candidate: &str, spelled: bool) -> bool {
        let unquoted = unquote(candidate).replace('\\', "/");
        let candidate = rstrip_chars(&unquoted, TRAILING);
        if candidate.starts_with("atlas://") {
            return self.raw_mesh_reference(candidate, spelled);
        }
        if !spelled && raw_suffix(candidate) {
            return true;
        }
        let root = self.root.clone();
        if candidate.starts_with('/') {
            let raw = self.raw_location(Path::new(candidate), &mut Seen::new(), true, spelled);
            if raw || self.members().is_none() {
                return raw;
            }
            let stripped = normpath_str(candidate).trim_start_matches('/').to_string();
            return self.raw_file_reference(&root, &stripped, &mut Seen::new(), false, spelled);
        }
        for target in local_targets(page, candidate, true) {
            let resolved = normpath_str(&target);
            if self.raw_file_reference(&root, &resolved, &mut Seen::new(), false, spelled) {
                return true;
            }
            if self.known.contains(&resolved) {
                return self.unverified_mesh_path(page, candidate);
            }
        }
        false
    }

    /// Find whole spellings before interpreting punctuation as delimiters.
    fn spelled_spans(
        &self,
        value: &str,
        pattern: &Regex,
        classify: &dyn Fn(&str, usize) -> bool,
        probe: Option<&dyn Fn(&str) -> i32>,
        anchored: bool,
    ) -> Vec<(usize, usize, bool)> {
        let mut spans = Vec::new();
        for run in pattern.find_iter(value) {
            let words: Vec<(usize, usize)> = NON_SPACE
                .find_iter(run.as_str())
                .map(|m| (run.start() + m.start(), run.start() + m.end()))
                .collect();
            let mut ends: Vec<(usize, usize)> = Vec::new();
            for (index, &(start, end)) in words.iter().enumerate() {
                let stripped = rstrip_chars(&value[start..end], TEXT_TRAILING);
                if PATH_END.is_match(stripped) {
                    ends.push((index, start + stripped.len()));
                }
            }
            let mut first = 0;
            while first < words.len() {
                let (mut start, stop) = words[first];
                let mut chosen: Option<(usize, usize, bool)> = None;
                while start < stop {
                    let from = ends.partition_point(|&e| e < (first, start + 1));
                    for &(last, end) in &ends[from..] {
                        let candidate = &value[start..end];
                        let spelling = unquote(candidate).replace('\\', "/");
                        let parts: Vec<&str> = spelling.split('/').collect();
                        if parts.iter().any(|p| p.contains(' ') && p.len() > NAME_MAX) {
                            break;
                        }
                        let head = parts[0];
                        if head.contains(' ')
                            && !format!("{}/", normpath_str(&spelling)).starts_with(&format!("{head}/"))
                        {
                            continue;
                        }
                        let state = probe.map_or(MAYBE, |p| p(candidate));
                        if state == DEAD {
                            break;
                        }
                        if state == MISSING {
                            continue;
                        }
                        if let Some((c_last, _, _)) = chosen
                            && state != EXISTS
                        {
                            let (ws, we) = words[c_last + 1];
                            if !value[ws..we].contains('/') {
                                continue;
                            }
                        }
                        let raw = (state == EXISTS && raw_suffix(&spelling)) || classify(candidate, start);
                        if raw || state == EXISTS {
                            chosen = Some((last, end, raw));
                        }
                    }
                    let opener = value[start..].chars().next().is_some_and(|c| c == '(' || c == '\'');
                    if chosen.is_some() || anchored || !opener {
                        break;
                    }
                    start += 1;
                }
                if let Some((last, end, raw)) = chosen {
                    spans.push((start, end, raw));
                    first = last + 1;
                } else if anchored {
                    break;
                } else {
                    first += 1;
                }
            }
        }
        spans
    }

    fn text_spellings(&self, page: &str, value: &str) -> Vec<(usize, usize, bool)> {
        let markdown_starts: HashSet<usize> = LINK_START.find_iter(value).map(|m| m.end()).collect();
        let classify = |candidate: &str, start: usize| -> bool {
            (markdown_starts.contains(&start) && self.raw_markdown_reference(page, candidate, true))
                || self.raw_path_reference(page, candidate, true, true)
        };
        let probe = |candidate: &str| -> i32 { self.spelling_state(page, candidate) };
        self.spelled_spans(value, &TEXT_RUN, &classify, Some(&probe), false)
    }

    fn spelling_state(&self, page: &str, candidate: &str) -> i32 {
        let key = format!("state\0{page}\0{candidate}");
        if let Some(v) = self.verdicts.borrow().get(&key) {
            return *v;
        }
        let v = self.spelling_states(page, candidate);
        self.verdicts.borrow_mut().insert(key, v);
        v
    }

    fn spelling_states(&self, page: &str, candidate: &str) -> i32 {
        let unquoted = unquote(candidate).replace('\\', "/");
        let mut spelling = rstrip_chars(&unquoted, TRAILING).to_string();
        let root = paths::s(&paths::abspath(&self.root));
        let mut states = Vec::new();
        if spelling.starts_with('/') {
            let state = self.probe("/", &normpath_str(&spelling));
            if self.members().is_none() {
                return state;
            }
            states.push(state);
            spelling = spelling.trim_start_matches('/').to_string();
        }
        let store_path = normpath_str(&spelling);
        states.push(self.probe(&root, &store_path));
        if let Some(project) = self.mesh_project()
            && !store_path.starts_with("../")
            && store_path != ".."
        {
            states.push(self.probe(&paths::s(&paths::abspath(&project)), &store_path));
        }
        states.push(self.probe(&root, &normpath_str(&join(&dirname(page), &spelling))));
        if !spelling.starts_with('(') && !spelling.starts_with('\'') && self.unverified_mesh_path(page, &spelling) {
            states.push(MAYBE);
        }
        states.into_iter().max().unwrap_or(MAYBE)
    }

    /// Lexical pre-check of one spelling against cached directory listings.
    fn probe(&self, base: &str, rel: &str) -> i32 {
        let location = join(base, rel);
        if self.closed_location(Path::new(&location)) {
            return MAYBE;
        }
        let (base, rel) = if self.members().is_none() {
            let base = paths::abspath(&self.root);
            let rel = crate::core::gitops::relpath(Path::new(&location), &base);
            (paths::s(&base), rel)
        } else {
            (base.to_string(), rel.to_string())
        };
        let mut current = base;
        let mut exact = true;
        let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        for (index, part) in parts.iter().enumerate() {
            if *part == ".." {
                current = dirname(&current);
                continue;
            }
            let Some(listing) = self.listing(&current) else {
                return MAYBE;
            };
            let last = index == parts.len() - 1;
            let Some((name, kind)) = listing.get(&fold(part)).cloned() else {
                return if last { MISSING } else { DEAD };
            };
            if kind == Kind::Link {
                return MAYBE;
            }
            if !last && kind != Kind::Dir {
                return DEAD;
            }
            exact = exact && name == *part;
            current = join(&current, part);
        }
        if !parts.is_empty() && exact { EXISTS } else { MAYBE }
    }

    fn closed_roots(&self) -> Option<&HashSet<PathBuf>> {
        self.closed_roots
            .get_or_init(|| {
                self.members().map(|members| {
                    members
                        .iter()
                        .filter(|m| m.status != STATUS_OK)
                        .map(|m| paths::abspath(&m.root))
                        .collect()
                })
            })
            .as_ref()
    }

    /// Folded entry name -> actual name and kind; empty when `directory` is
    /// missing, `None` when it cannot (or must not) be listed.
    fn listing(&self, directory: &str) -> Listing {
        if let Some(l) = self.listings.borrow().get(directory) {
            return l.clone();
        }
        let blocked = match self.closed_roots() {
            None => self.closed_location(Path::new(directory)),
            Some(closed) => closed.contains(&paths::abspath(Path::new(directory))),
        };
        let listing: Listing = if blocked {
            None
        } else {
            match std::fs::read_dir(directory) {
                Ok(entries) => {
                    let mut map: HashMap<String, (String, Kind)> = HashMap::new();
                    let mut failed = false;
                    for entry in entries {
                        let Ok(entry) = entry else {
                            failed = true;
                            break;
                        };
                        let ft = entry.file_type();
                        let kind = match ft {
                            Ok(t) if t.is_symlink() => Kind::Link,
                            Ok(t) if t.is_dir() => Kind::Dir,
                            _ => Kind::File,
                        };
                        let actual = entry.file_name().to_string_lossy().into_owned();
                        let name = fold(&actual);
                        let existing = map.get(&name).map(|(_, k)| *k);
                        if !matches!(existing, Some(Kind::Link) | Some(Kind::Dir)) || kind == Kind::Link {
                            map.insert(name, (actual, kind));
                        }
                    }
                    if failed { None } else { Some(map) }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(20) => {
                    Some(HashMap::new())
                }
                Err(_) => None,
            }
        };
        self.listings
            .borrow_mut()
            .insert(directory.to_string(), listing.clone());
        listing
    }

    /// About `text[start:start + width]` (characters), redacted before it is cut.
    pub fn excerpt(&self, page: &str, text: &str, start: usize, width: usize) -> String {
        let whole = self.redact_str(page, text);
        let skip = if start > 0 {
            let prefix = self.redact_str(page, char_prefix(text, start));
            whole.chars().zip(prefix.chars()).take_while(|(a, b)| a == b).count()
        } else {
            0
        };
        whole.chars().skip(skip).take(width).collect()
    }

    fn redact_value(&self, page: &str, value: &Value, relation_context: bool) -> Value {
        match value {
            Value::Object(m) => {
                let mut out = Obj::new();
                for (key, item) in m {
                    let safe_key = self.redact_str(page, key);
                    if key == "path"
                        && let Value::String(s) = item
                    {
                        let raw = if relation_context {
                            self.raw_relation_reference(page, s)
                        } else {
                            self.raw_path_reference(page, s, true, false)
                        };
                        out.insert(
                            safe_key,
                            Value::String(if raw { "[redacted]".into() } else { s.clone() }),
                        );
                    } else {
                        let ctx = relation_context || key == "relates_to" || key == "derived_from";
                        out.insert(safe_key, self.redact_value(page, item, ctx));
                    }
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(|v| self.redact_value(page, v, relation_context)).collect()),
            Value::String(s) => Value::String(self.redact_str(page, s)),
            other => other.clone(),
        }
    }

    fn redact_str(&self, page: &str, value: &str) -> String {
        let spans: Vec<(usize, usize)> = markdown_destinations(value)
            .into_iter()
            .filter(|(_, _, target)| {
                let b = bare(target);
                !b.is_empty() && self.raw_markdown_reference(page, b, false)
            })
            .map(|(s, e, _)| (s, e))
            .collect();
        let value = replace_spans(value, &spans);
        let spans: Vec<(usize, usize)> = LINK
            .captures_iter(&value)
            .filter_map(|c| c.get(1))
            .filter(|m| !m.as_str().starts_with('#') && self.raw_markdown_reference(page, m.as_str(), false))
            .map(|m| (m.start(), m.end()))
            .collect();
        let value = replace_spans(&value, &spans);
        let classify = |uri: &str, _: usize| self.raw_mesh_reference(uri, true);
        let spans: Vec<(usize, usize)> = self
            .spelled_spans(&value, &URI_RUN, &classify, None, true)
            .into_iter()
            .map(|(s, e, _)| (s, e))
            .collect();
        let value = replace_spans(&value, &spans);
        let mut uris: Vec<(String, String)> = Vec::new();
        let value = ATLAS_URI
            .replace_all(&value, |c: &regex::Captures| {
                let uri = c.get(0).map(|m| m.as_str()).unwrap_or("");
                if self.raw_mesh_reference(uri, false) {
                    return "[redacted]".to_string();
                }
                let token = format!("\0ATLAS_URI_{}\0", uris.len());
                uris.push((token.clone(), uri.to_string()));
                token
            })
            .into_owned();
        let spellings = self.text_spellings(page, &value);
        let mut claimed: Vec<(usize, usize)> = spellings.iter().map(|(s, e, _)| (*s, *e)).collect();
        let mut spans: Vec<(usize, usize)> = spellings
            .iter()
            .filter(|(_, _, r)| *r)
            .map(|(s, e, _)| (*s, *e))
            .collect();
        let unclaimed = |claimed: &Vec<(usize, usize)>, start: usize, end: usize| {
            !claimed.iter().any(|&(left, right)| start < right && left < end)
        };
        for c in LINK.captures_iter(&value) {
            let Some(m) = c.get(2) else { continue };
            let target = m.as_str();
            let (start, end) = (m.start(), m.end());
            if !target.is_empty()
                && unclaimed(&claimed, start, end)
                && !target.starts_with('#')
                && !target.starts_with('\0')
                && self.raw_markdown_reference(page, target, false)
            {
                claimed.push((start, end));
                spans.push((start, end));
            }
        }
        for c in SPACED_LINK.captures_iter(&value) {
            let Some(m) = c.get(1) else { continue };
            let target = m.as_str();
            let (start, end) = (m.start(), m.end());
            if unclaimed(&claimed, start, end)
                && has_space(target)
                && !target.starts_with('#')
                && (self.raw_markdown_reference(page, target, false)
                    || self.raw_path_reference(page, target, true, false))
            {
                claimed.push((start, end));
                spans.push((start, end));
            }
        }
        for m in TEXT_PATH.find_iter(&value).flatten() {
            if unclaimed(&claimed, m.start(), m.end()) && self.raw_path_reference(page, m.as_str(), true, false) {
                spans.push((m.start(), m.end()));
            }
        }
        let mut value = replace_spans(&value, &spans);
        for (token, uri) in uris {
            value = value.replace(&token, &uri);
        }
        value
    }

    /// `redact(hit)`: false when the hit's page is not admitted.
    pub fn redact(&self, hit: &mut Obj) -> bool {
        let page = match hit.get("path") {
            Some(v) if pyval::truthy(v) => pyval::str_(v),
            _ => String::new(),
        };
        if !self.allows(&page) {
            return false;
        }
        let keys: Vec<String> = hit.keys().cloned().collect();
        for key in keys {
            if key == "path" {
                continue;
            }
            let ctx = key == "relates_to" || key == "derived_from";
            let redacted = self.redact_value(&page, &hit[&key], ctx);
            hit.insert(key, redacted);
        }
        true
    }

    /// `edges(page)`: edges whose target is admitted and whose kind is safe.
    pub fn edges(&self, page: &ProjectedPage) -> Vec<Value> {
        let mut out = Vec::new();
        for edge in &page.edges {
            let Some(e) = edge.as_object() else { continue };
            let target = pyval::str_or_empty(e.get("target"));
            let Some(target) = self.target(&page.path, &target, false) else {
                continue;
            };
            if self.unsafe_value(&page.path, e.get("kind").unwrap_or(&Value::Null)) {
                continue;
            }
            let mut e = e.clone();
            e.insert("target".into(), Value::String(target));
            out.push(Value::Object(e));
        }
        out
    }
}

/// `_cut_snippet(gate, page, snippet)`: re-cut a driver's snippet from its
/// source text after redaction.
pub fn cut_snippet(gate: &RecallGate, page: &ProjectedPage, snippet: &Value) -> Value {
    let Value::String(s) = snippet else {
        return snippet.clone();
    };
    if s.is_empty() {
        return snippet.clone();
    }
    let head: String = page
        .body
        .chars()
        .take(SNIPPET_WIDTH)
        .collect::<String>()
        .replace('\n', " ");
    if s == pyval::strip(&head) {
        let cut = gate
            .excerpt(&page.path, &page.body, 0, SNIPPET_WIDTH)
            .replace('\n', " ");
        return Value::String(pyval::strip(&cut).to_string());
    }
    let corpus = format!("{}\n{}\n{}", page.title, page.description, page.body);
    let Some(at) = corpus.find(s.as_str()) else {
        return snippet.clone();
    };
    let line = match corpus[at..].find('\n') {
        Some(i) => &corpus[..at + i],
        None => corpus.as_str(),
    };
    let at_chars = corpus[..at].chars().count();
    let cut = gate
        .excerpt(&page.path, line, at_chars, SNIPPET_WIDTH)
        .replace('\n', " ");
    Value::String(pyval::strip(&cut).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_helpers_match_python() {
        assert_eq!(dirname("a/b.md"), "a");
        assert_eq!(dirname("b.md"), "");
        assert_eq!(dirname("/x"), "/");
        assert_eq!(join("", "a"), "a");
        assert_eq!(join("a", "b"), "a/b");
        assert_eq!(join("a", "/b"), "/b");
    }

    #[test]
    fn replace_spans_rewrites_from_the_end() {
        assert_eq!(replace_spans("ab cd ef", &[(0, 2), (6, 8)]), "[redacted] cd [redacted]");
    }
}

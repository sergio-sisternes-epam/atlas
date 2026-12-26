//! Port of `scripts/atlas_cli/core/mesh_scope.py`: mesh membership, node ids
//! and the strict cross-store resolver.
//!
//! The Python module calls into `index_location`, `meshfile` and `graph`.
//! Their pure helpers (`safe_id_path`, `id_key`, `is_mesh_member`,
//! `normalise_text`, `_bool_or_none`) are ported privately here; the
//! filesystem-reading ones are supplied by the caller through [`MeshDeps`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use unicode_general_category::{GeneralCategory as Gc, get_general_category};

use crate::core::identity::{fold_host, normalise, parse_pointer};
use crate::core::paths::{
    self, CONTRACT_NAME, SCHEMA_NAME, SKIP_DIRS, contained_root, has_symlink_component, is_symlink_entry, join_under,
    note_skipped_symlink, regular_file,
};
use crate::core::projection::{ProjectedPage, SKIP_TOP, normalise_target, normalise_target_value};
use crate::core::pyval;
use crate::pyjson::py_repr_str;

pub type Obj = Map<String, Value>;

pub const ATLAS_SCHEME: &str = "atlas://";
pub const RESOLVER_VERSION: u32 = 1;

pub const STATUS_OK: &str = "ok";
pub const STATUS_UNMOUNTED: &str = "unmounted";
pub const STATUS_EXCLUDED: &str = "excluded";
pub const STATUS_INVALID: &str = "invalid";

pub const MEMBER_OUTSIDE_PROJECT: &str = "outside_project";
pub const MEMBER_INVALID_ID: &str = "invalid_atlas_id";
pub const MEMBER_OVERLAPPING: &str = "overlapping_root";
pub const MEMBER_SYMLINKED_ROOT: &str = "symlinked_root";

pub const RESOLUTION_LOCAL: &str = "local";
pub const RESOLUTION_ATLAS_URI: &str = "atlas_uri";
pub const RESOLUTION_MESH_PATH: &str = "mesh_path";

pub const REASON_UNMOUNTED: &str = "unmounted";
pub const REASON_EXCLUDED: &str = "excluded_member";
pub const REASON_MISSING: &str = "missing_page";
pub const REASON_WITHHELD: &str = "withheld";
pub const REASON_OUTSIDE: &str = "outside_mesh";
pub const REASON_NONCANONICAL: &str = "noncanonical_atlas_uri";
pub const REASONS: [&str; 6] = [
    REASON_UNMOUNTED,
    REASON_EXCLUDED,
    REASON_MISSING,
    REASON_WITHHELD,
    REASON_OUTSIDE,
    REASON_NONCANONICAL,
];

pub const NONCANONICAL_LINK: &str = "noncanonical_cross_store_link";
pub const RESTRICTED: &str = "restricted";
pub const NODE_SCALARS: [&str; 9] = [
    "kva",
    "status",
    "work_id",
    "sensitivity",
    "growth",
    "consolidation",
    "star_kind",
    "kva_role",
    "origin",
];
pub const PROJECT_MOUNT_PREFIX: &str = ".atlas/";

/// `meshfile.MESH_NAME`.
pub const MESH_NAME: &str = "atlas-mesh.json";
/// `meshfile.MESH_MEMBER_KEY`.
const MESH_MEMBER_KEY: &str = "mesh_member";

/// `WALK_SKIPPED = SKIP_DIRS & SKIP_TOP`.
pub fn walk_skipped() -> BTreeSet<&'static str> {
    SKIP_DIRS.iter().copied().filter(|d| SKIP_TOP.contains(d)).collect()
}

/// `DIRECT_READS`: `index_location.INDEXES_REL.parts` and the legacy
/// `(LEGACY_DIR, name)` pairs for `LEGACY_NAMES.values()`.
pub const DIRECT_READS: [&[&str]; 4] = [
    &[".atlas", "indexes"],
    &[".atlas-index", "recall"],
    &[".atlas-index", "nanograph"],
    &[".atlas-index", "tgrep"],
];

/// `MeshScopeError`: callers map it to exit 2.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshScopeError(pub String);

impl std::fmt::Display for MeshScopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `discover` failure: `NoMesh` (a `MeshScopeError` subclass: discovery
/// completed without a listing for this store) or any other `MeshScopeError`.
#[derive(Debug, Clone, PartialEq)]
pub enum DiscoverError {
    NoMesh(MeshScopeError),
    Scope(MeshScopeError),
}

impl DiscoverError {
    pub fn is_no_mesh(&self) -> bool {
        matches!(self, DiscoverError::NoMesh(_))
    }
}

impl From<MeshScopeError> for DiscoverError {
    fn from(e: MeshScopeError) -> Self {
        DiscoverError::Scope(e)
    }
}

impl From<DiscoverError> for MeshScopeError {
    fn from(e: DiscoverError) -> Self {
        match e {
            DiscoverError::NoMesh(e) | DiscoverError::Scope(e) => e,
        }
    }
}

impl std::fmt::Display for DiscoverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiscoverError::NoMesh(e) | DiscoverError::Scope(e) => f.write_str(&e.0),
        }
    }
}

/// `index_location.IndexLocation` as a member gives it (`id_source` and
/// `mode` are both `"mesh"`).
#[derive(Debug, Clone, PartialEq)]
pub struct MemberLocation {
    pub store: PathBuf,
    pub project_root: PathBuf,
    pub atlas_id: String,
    pub id_source: String,
    pub mode: String,
}

/// The filesystem-reading calls mesh scope makes into other core modules.
///
/// Errors carry `str(e)` of the Python exception.
pub trait MeshDeps {
    /// `meshfile.load(project)` (raises `MeshFileError` / `OSError`).
    fn meshfile_load(&self, project: &Path) -> Result<Obj, String>;
    /// `meshfile.load_for_location(project)` (raises `MeshFileError` / `OSError` / `ValueError`).
    fn meshfile_load_for_location(&self, project: &Path) -> Result<Obj, String>;
    /// `meshfile.load(project, required=True)` (raises `MeshFileError` / `OSError`).
    fn meshfile_load_required(&self, project: &Path) -> Result<Obj, String> {
        crate::core::meshfile::load_required(project)
            .map(|v| v.as_object().cloned().unwrap_or_default())
            .map_err(|e| e.msg)
    }
    /// `index_location.mesh_match(start)` -> the match's `directory` (raises `IndexLocationError`).
    fn mesh_match(&self, start: &Path) -> Result<Option<PathBuf>, String>;
    /// `graph.load_source(root, location=location)["pages"]` (raises `GraphError`).
    /// Called inside [`paths::mesh_walks`].
    fn load_source_pages(&self, root: &Path, location: Option<&MemberLocation>) -> Result<Vec<ProjectedPage>, String>;
}

// --- private ports of small helpers from other modules -----------------------

static SEGMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]*\n?\z").unwrap());
// A non-empty host name or bracketed IP literal, with an optional numeric port.
static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\[[^\[\]/]+\]|[^\[\]:/]+)(?::[0-9]+)?\n?\z").unwrap());

/// `index_location.safe_id_path` (validation only).
fn safe_id_path(text: &str) -> Result<(), String> {
    let r = py_repr_str(text);
    if text.is_empty() {
        return Err("atlas id for index path is empty".into());
    }
    if text.contains('\\') || text.contains('\0') {
        return Err(format!("atlas id {r} contains a backslash or NUL"));
    }
    if text.starts_with('/') {
        return Err(format!("atlas id {r} must not be an absolute path"));
    }
    for seg in text.split('/') {
        if matches!(seg, "" | "." | "..") {
            return Err(format!("atlas id {r} has an empty, '.' or '..' segment"));
        }
        if !SEGMENT.is_match(seg) {
            return Err(format!("atlas id {r} has an unsafe segment {}", py_repr_str(seg)));
        }
    }
    Ok(())
}

/// `meshfile.id_key`.
pub fn id_key(sid: &str) -> String {
    normalise(sid).unwrap_or_else(|_| sid.to_string()).to_lowercase()
}

/// `meshfile.is_mesh_member`.
pub fn is_mesh_member(row: &Obj) -> bool {
    row.get(MESH_MEMBER_KEY) != Some(&Value::Bool(false))
}

/// `graph.normalise_text`.
fn normalise_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Bool(b) => Some(if *b { "true" } else { "false" }.into()),
        n @ Value::Number(_) => Some(pyval::str_(n)),
        Value::String(s) => Some(pyval::strip(s).to_string()),
        _ => None,
    }
}

/// `graph._bool_or_none`.
fn bool_or_none(value: Option<&Value>) -> Option<bool> {
    let lowered = normalise_text(value)?.to_lowercase();
    match lowered.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// `os.path.normpath` on a `str`, POSIX flavour.
fn posix_normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let initial = if path.starts_with("//") && !path.starts_with("///") {
        2
    } else if path.starts_with('/') {
        1
    } else {
        0
    };
    let mut comps: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp != ".." || (initial == 0 && comps.is_empty()) || comps.last() == Some(&"..") {
            comps.push(comp);
        } else if !comps.is_empty() {
            comps.pop();
        }
    }
    let out = format!("{}{}", "/".repeat(initial), comps.join("/"));
    if out.is_empty() { ".".into() } else { out }
}

/// `PurePosixPath(text).as_posix()`.
fn pure_posix(text: &str) -> String {
    let root = if text.starts_with("//") && !text.starts_with("///") {
        "//"
    } else if text.starts_with('/') {
        "/"
    } else {
        ""
    };
    let parts: Vec<&str> = text.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    let out = format!("{root}{}", parts.join("/"));
    if out.is_empty() { ".".into() } else { out }
}

fn normal_parts(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

// --- node ids ----------------------------------------------------------------

fn isprintable(ch: char) -> bool {
    if ch == ' ' {
        return true;
    }
    !matches!(
        get_general_category(ch),
        Gc::Control
            | Gc::Format
            | Gc::Surrogate
            | Gc::PrivateUse
            | Gc::Unassigned
            | Gc::LineSeparator
            | Gc::ParagraphSeparator
            | Gc::SpaceSeparator
    )
}

fn needs_encoding(ch: char) -> bool {
    matches!(ch, '%' | '#' | '?') || pyval::isspace(ch) || ch.is_whitespace() || !isprintable(ch)
}

/// Percent-encode a store-relative path for a node id.
pub fn encode_path(path: &str) -> String {
    if !path.chars().any(needs_encoding) {
        return path.to_string();
    }
    let mut out = String::new();
    for ch in path.chars() {
        if needs_encoding(ch) {
            let mut buf = [0u8; 4];
            for b in ch.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// `urllib.parse.unquote` (UTF-8, errors="replace").
fn unquote(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let hexval = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hexval(bytes[i + 1]), hexval(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Inverse of [`encode_path`]; malformed `%` escapes are kept literally.
pub fn decode_path(path: &str) -> String {
    if path.contains('%') {
        unquote(path)
    } else {
        path.to_string()
    }
}

/// `atlas://<atlas-id>/<store-relative path>`, path encoded by [`encode_path`].
pub fn node_id(atlas_id: &str, path: &str) -> Result<String, MeshScopeError> {
    let target = normalise_target(path);
    let rel = target.trim_start_matches('/');
    if atlas_id.is_empty() || rel.is_empty() {
        return Err(MeshScopeError(format!(
            "node id needs an atlas id and a path, got {} and {}",
            py_repr_str(atlas_id),
            py_repr_str(path)
        )));
    }
    Ok(format!("{ATLAS_SCHEME}{atlas_id}/{}", encode_path(rel)))
}

/// Inverse of [`node_id`]: `(atlas_id, path)`; any `#fragment` is dropped.
pub fn parse_node_id(uri: &str, hosts: Option<&BTreeSet<String>>) -> Result<(String, String), MeshScopeError> {
    let text = pyval::strip(uri);
    let r = py_repr_str(uri);
    if !text.starts_with(ATLAS_SCHEME) {
        return Err(MeshScopeError(format!(
            "{r} is not a canonical atlas://<host>/<org>/<repo>/<path> node id"
        )));
    }
    if let Some(h) = hosts {
        if !is_canonical_host(text, Some(h)) {
            return Err(MeshScopeError(format!(
                "{r} is a short form, not a canonical atlas://<host>/<org>/<repo>/<path> node id"
            )));
        }
    }
    let parsed = parse_pointer(text).map_err(|e| MeshScopeError(format!("{r} is not a canonical node id: {e}")))?;
    let path = clean_in_store(&decode_path(&parsed.in_store));
    if path.is_empty() {
        return Err(MeshScopeError(format!("{r} has no store-relative path")));
    }
    Ok((parsed.atlas_id, path))
}

/// A host on its own: a dotted name, an IP literal, `host:port` or `localhost`.
pub fn is_host_shaped(segment: &str) -> bool {
    let host = fold_host(segment);
    host.contains('.') || host.contains(':') || host.starts_with('[') || host == "localhost"
}

/// Folded hosts (first segments) of the given atlas ids.
pub fn mesh_hosts<'a>(atlas_ids: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for sid in atlas_ids {
        let canon = parse_pointer(sid)
            .map(|p| p.atlas_id)
            .unwrap_or_else(|_| sid.to_string());
        out.insert(fold_host(first_segment(&canon)).to_lowercase());
    }
    out
}

/// True when the first segment after `atlas://` is a host, not a short-form name.
pub fn is_canonical_host(uri: &str, hosts: Option<&BTreeSet<String>>) -> bool {
    let first = first_segment(uri.strip_prefix(ATLAS_SCHEME).unwrap_or(uri));
    if first.is_empty() {
        return false;
    }
    is_host_shaped(first) || hosts.is_some_and(|h| h.contains(&fold_host(first).to_lowercase()))
}

fn first_segment(body: &str) -> &str {
    let a = body.split('/').next().unwrap_or("");
    a.split('#').next().unwrap_or("")
}

fn clean_in_store(path: &str) -> String {
    let target = normalise_target(path);
    let text = target.trim_start_matches('/');
    if text.is_empty() {
        return String::new();
    }
    posix_normpath(text)
}

/// A row id mesh scope accepts: canonical `<host>/<org>/<repo>` that is an index path.
pub fn is_member_id(atlas_id: Option<&Value>) -> bool {
    let Some(Value::String(atlas_id)) = atlas_id else {
        return false;
    };
    let atlas_id = atlas_id.as_str();
    if atlas_id.is_empty() || atlas_id != pyval::strip(atlas_id) {
        return false;
    }
    if safe_id_path(atlas_id).is_err() {
        return false;
    }
    let Ok(parsed) = parse_pointer(atlas_id) else {
        return false;
    };
    if parsed.atlas_id != atlas_id || !parsed.in_store.is_empty() || !parsed.fragment.is_empty() {
        return false;
    }
    let (host, rest) = atlas_id.split_once('/').unwrap_or((atlas_id, ""));
    let (org, repo) = rest.split_once('/').unwrap_or((rest, ""));
    if !HOST.is_match(host) || org.is_empty() || repo.is_empty() || repo.contains('/') {
        return false;
    }
    let Ok(probe) = node_id(atlas_id, "x.md") else {
        return false;
    };
    let hosts = mesh_hosts([atlas_id]);
    if normalise_target(&probe) != probe || !is_canonical_host(&probe, Some(&hosts)) {
        return false;
    }
    matches!(parse_node_id(&probe, Some(&hosts)), Ok((a, p)) if a == atlas_id && p == "x.md")
}

pub fn repo_name(atlas_id: &str) -> String {
    let t = atlas_id.trim_end_matches('/');
    t.rsplit('/').next().unwrap_or("").to_string()
}

// --- discovery -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    pub project: PathBuf,
    pub doc: Obj,
}

impl Mesh {
    pub fn mesh_file(&self) -> PathBuf {
        self.project.join(MESH_NAME)
    }
}

fn listing(directory: &Path) -> PathBuf {
    directory.join(MESH_NAME)
}

fn refuse_listing_symlink(path: &Path) -> Result<(), MeshScopeError> {
    if !is_symlink_entry(path) {
        return Ok(());
    }
    note_skipped_symlink(path, "atlas-mesh.json");
    Err(MeshScopeError(format!(
        "{} is a symlink; mesh scope does not follow it",
        paths::s(path)
    )))
}

/// `[start.parent, *start.parent.parents]`.
fn parent_chain(start: &Path) -> Vec<PathBuf> {
    let parent = start.parent().unwrap_or(start);
    parent.ancestors().map(Path::to_path_buf).collect()
}

/// Only a missing listing can be skipped during strict lexical discovery.
pub(crate) fn strict_listing(path: &Path) -> Result<bool, MeshScopeError> {
    let mode = match std::fs::symlink_metadata(path) {
        Ok(m) => m.file_type(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            return Err(MeshScopeError(format!(
                "{}: {}",
                paths::s(path),
                crate::core::jsonutil::oserror(&e, path)
            )));
        }
    };
    if mode.is_symlink() {
        note_skipped_symlink(path, "atlas-mesh.json");
        return Err(MeshScopeError(format!(
            "{} is a symlink; mesh scope does not follow it",
            paths::s(path)
        )));
    }
    if !mode.is_file() {
        return Err(MeshScopeError(format!(
            "{} is not a regular mesh listing",
            paths::s(path)
        )));
    }
    Ok(true)
}

/// `_discover_lexically(root)`: never resolves the root or candidate member rows.
fn discover_lexically(deps: &dyn MeshDeps, root: &Path) -> Result<Mesh, DiscoverError> {
    let start = paths::pure(&if root.is_absolute() {
        root.to_path_buf()
    } else {
        paths::cwd().join(root)
    });
    let has_parent_part = start.components().any(|c| c == Component::ParentDir);
    let mut components: Vec<&Path> = start.ancestors().collect();
    components.reverse();
    for component in components {
        match std::fs::symlink_metadata(component) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(MeshScopeError(format!(
                    "{} is a symlink; mesh scope does not follow it",
                    paths::s(component)
                ))
                .into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if has_parent_part {
                    return Err(
                        MeshScopeError(format!("cannot verify mesh discovery root: {}", paths::s(&start))).into(),
                    );
                }
                break;
            }
            Err(e) => {
                return Err(MeshScopeError(format!(
                    "cannot verify mesh discovery root: {}: {}",
                    paths::s(&start),
                    crate::core::jsonutil::oserror(&e, component)
                ))
                .into());
            }
        }
    }
    let start = paths::normpath(&start);
    let mut found_listing = false;
    for directory in start.ancestors() {
        let list = listing(directory);
        if !strict_listing(&list)? {
            continue;
        }
        let doc = deps
            .meshfile_load_required(directory)
            .map_err(|e| MeshScopeError(format!("{}: {e}", paths::s(&list))))?;
        let rows = stores(&doc);
        found_listing |= !rows.is_empty();
        if directory == start
            || rows.iter().enumerate().any(|(i, row)| {
                row.as_object()
                    .is_some_and(|row| lexically_at(&row_root(directory, row, i), &start))
            })
        {
            return Ok(Mesh {
                project: directory.to_path_buf(),
                doc,
            });
        }
    }
    if found_listing {
        return Err(MeshScopeError(format!(
            "cannot establish lexical mesh membership for {}",
            paths::s(&start)
        ))
        .into());
    }
    Err(DiscoverError::NoMesh(MeshScopeError(format!(
        "no atlas-mesh.json lists this store: {}",
        paths::s(&start)
    ))))
}

/// The mesh for `root`: a project directory with atlas-mesh.json, or a store one of its rows lists.
pub fn discover(deps: &dyn MeshDeps, root: &str) -> Result<Mesh, MeshScopeError> {
    discover_opts(deps, root, false, false).map_err(MeshScopeError::from)
}

/// `discover(root, strict=, lexical_only=)`.
///
/// A symlinked `atlas-mesh.json` is not followed (discovery fails closed).
/// `lexical_only` never resolves the root or candidate member rows and fails
/// closed if nonempty ancestor listings have no lexical match.
pub fn discover_opts(deps: &dyn MeshDeps, root: &str, strict: bool, lexical_only: bool) -> Result<Mesh, DiscoverError> {
    let root = paths::expanduser(root);
    if lexical_only {
        return discover_lexically(deps, &root);
    }
    let start = paths::resolve(&root);
    let list = listing(&start);
    refuse_listing_symlink(&list)?;
    if list.is_file() {
        return Ok(load_mesh(deps, &start)?);
    }
    if let Some(project) = member_root_match(deps, &start, strict)? {
        return Ok(load_mesh(deps, &project)?);
    }
    if let Some(blocked) = symlink_listing_before_file(&start) {
        refuse_listing_symlink(&blocked)?;
    }
    match deps.mesh_match(&start) {
        Err(e) => Err(MeshScopeError(e).into()),
        Ok(Some(dir)) => Ok(load_mesh(deps, &dir)?),
        Ok(None) => Err(DiscoverError::NoMesh(MeshScopeError(format!(
            "no atlas-mesh.json lists this store: {}",
            paths::s(&start)
        )))),
    }
}

fn symlink_listing_before_file(start: &Path) -> Option<PathBuf> {
    let mut dirs = vec![start.to_path_buf()];
    dirs.extend(parent_chain(start));
    for directory in dirs {
        let list = listing(&directory);
        if is_symlink_entry(&list) {
            return Some(list);
        }
        if list.is_file() {
            return None;
        }
    }
    None
}

fn load_mesh(deps: &dyn MeshDeps, project: &Path) -> Result<Mesh, MeshScopeError> {
    let list = listing(project);
    refuse_listing_symlink(&list)?;
    let doc = deps
        .meshfile_load(project)
        .map_err(|e| MeshScopeError(format!("{}: {e}", paths::s(&list))))?;
    Ok(Mesh {
        project: project.to_path_buf(),
        doc,
    })
}

fn lexically_at(candidate: &Path, start: &Path) -> bool {
    paths::normpath(candidate) == paths::normpath(start)
}

fn stores(doc: &Obj) -> Vec<Value> {
    match doc.get("stores") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    }
}

fn member_root_match(deps: &dyn MeshDeps, start: &Path, strict: bool) -> Result<Option<PathBuf>, MeshScopeError> {
    for directory in parent_chain(start) {
        let list = listing(&directory);
        if is_symlink_entry(&list) {
            note_skipped_symlink(&list, "atlas-mesh.json");
            continue;
        }
        if !list.is_file() {
            continue;
        }
        let doc = match deps.meshfile_load_for_location(&directory) {
            Ok(doc) => doc,
            Err(e) if strict => return Err(MeshScopeError(format!("{}: {e}", paths::s(&list)))),
            Err(_) => continue,
        };
        for (i, row) in stores(&doc).iter().enumerate() {
            let Some(row) = row.as_object() else {
                continue;
            };
            if lexically_at(&row_root(&directory, row, i), start) {
                return Ok(Some(directory));
            }
            if !is_member_id(row.get("id")) {
                continue;
            }
            let Some(candidate) = contained_row_root(&directory, row, i) else {
                continue;
            };
            if paths::resolve(&candidate) == start {
                return Ok(Some(directory));
            }
        }
    }
    Ok(None)
}

// --- members -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub index: usize,
    pub atlas_id: String,
    pub mount: String,
    pub subpath: String,
    pub root: PathBuf,
    pub status: &'static str,
    pub reason: Option<&'static str>,
    pub project: Option<PathBuf>,
}

impl Member {
    /// The member's mesh index location (project and row id), as a `mesh_match` would give.
    pub fn location(&self) -> Option<MemberLocation> {
        let project = self.project.as_ref()?;
        Some(MemberLocation {
            store: paths::resolve(&self.root),
            project_root: paths::resolve(project),
            atlas_id: self.atlas_id.clone(),
            id_source: "mesh".into(),
            mode: "mesh".into(),
        })
    }

    pub fn as_dict(&self) -> Value {
        let mut out = json!({
            "atlas_id": self.atlas_id,
            "path": self.mount,
            "subpath": self.subpath,
            "status": self.status,
        });
        if let Some(r) = self.reason {
            out["reason"] = json!(r);
        }
        out
    }
}

fn row_id(row: &Obj, index: usize) -> String {
    match row.get("id") {
        Some(v) if pyval::truthy(v) => pyval::str_(v),
        _ => format!("stores[{index}]"),
    }
}

/// `(path, subpath)` as authored; a row with no `path` uses `.atlas/<atlas-id>`.
fn row_parts(row: &Obj, index: usize) -> (String, String) {
    let sid = row_id(row, index);
    let mount = match row.get("path") {
        Some(Value::String(raw)) if !pyval::strip(raw).is_empty() => raw.clone(),
        _ => pure_posix(&format!(".atlas/{sid}")),
    };
    (mount, pyval::str_or_empty(row.get("subpath")))
}

fn join_parts(project: &Path, mount: &str, subpath: &str) -> PathBuf {
    let mut p = project.join(mount);
    if !subpath.is_empty() {
        p = p.join(subpath);
    }
    p
}

/// Lexical member root `project / path / subpath`; never touches the filesystem.
fn row_root(project: &Path, row: &Obj, index: usize) -> PathBuf {
    let (mount, subpath) = row_parts(row, index);
    paths::normpath(&join_parts(project, &mount, &subpath))
}

fn contained_row_root(project: &Path, row: &Obj, index: usize) -> Option<PathBuf> {
    let (mount, subpath) = row_parts(row, index);
    contained_root(project, &[&mount, &subpath])
}

fn mount_label(row: &Obj, sid: &str) -> String {
    match row.get("path") {
        Some(Value::String(raw)) if !pyval::strip(raw).is_empty() => pure_posix(&raw.replace('\\', "/")),
        _ => pure_posix(&format!(".atlas/{sid}")),
    }
}

/// Whether a store's own reads can reach a root at these parts below it.
fn reached(parts: &[String]) -> bool {
    if parts.is_empty() || !walk_skipped().contains(parts[0].as_str()) {
        return true;
    }
    DIRECT_READS.iter().any(|read| {
        let n = parts.len().min(read.len());
        parts[..n].iter().zip(read[..n].iter()).all(|(a, b)| a == b)
    })
}

fn contains_reached(outer: &Path, inner: &Path) -> bool {
    match inner.strip_prefix(outer) {
        Ok(rel) => reached(&normal_parts(rel)),
        Err(_) => false,
    }
}

fn overlapping_rows(project: &Path, rows: &[Value]) -> BTreeSet<usize> {
    let empty = Obj::new();
    let row_obj = |r: &'_ Value| -> Obj { r.as_object().cloned().unwrap_or_else(|| empty.clone()) };
    let lexical: Vec<PathBuf> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| row_root(project, &row_obj(r), i))
        .collect();
    let mut out = BTreeSet::new();
    for (i, row) in rows.iter().enumerate() {
        let (mount, subpath) = row_parts(&row_obj(row), i);
        if join_under(project, &[&mount, &subpath]).is_none() {
            continue;
        }
        if lexical
            .iter()
            .enumerate()
            .any(|(j, other)| j != i && contains_reached(&lexical[i], other))
        {
            out.insert(i);
        }
    }
    out
}

fn included_has_contract(root: &Path) -> bool {
    let contract = root.join(CONTRACT_NAME);
    if is_symlink_entry(&contract) {
        note_skipped_symlink(&contract, CONTRACT_NAME);
    }
    if regular_file(&root.join(SCHEMA_NAME)) {
        return true;
    }
    if is_symlink_entry(&contract) {
        return false;
    }
    regular_file(&contract)
}

/// Every row in file order with its status.
pub fn members(mesh: &Mesh) -> Vec<Member> {
    let mut out = Vec::new();
    let rows = stores(&mesh.doc);
    let overlapping = overlapping_rows(&mesh.project, &rows);
    for (i, row) in rows.iter().enumerate() {
        let row = row.as_object().cloned().unwrap_or_default();
        let sid = row.get("id").map(pyval::str_).unwrap_or_else(|| "None".into());
        let root = row_root(&mesh.project, &row, i);
        let (mount, subpath) = row_parts(&row, i);
        let mut reason = None;
        let status = if !is_member_id(row.get("id")) {
            reason = Some(MEMBER_INVALID_ID);
            STATUS_INVALID
        } else if has_symlink_component(&mesh.project, &[&mount, &subpath]) {
            reason = Some(MEMBER_SYMLINKED_ROOT);
            STATUS_INVALID
        } else if overlapping.contains(&i) {
            reason = Some(MEMBER_OVERLAPPING);
            STATUS_INVALID
        } else if !is_mesh_member(&row) {
            STATUS_EXCLUDED
        } else if contained_row_root(&mesh.project, &row, i).is_none() {
            reason = Some(MEMBER_OUTSIDE_PROJECT);
            STATUS_INVALID
        } else if is_symlink_entry(&root.join(SCHEMA_NAME)) {
            reason = Some(MEMBER_SYMLINKED_ROOT);
            STATUS_INVALID
        } else if root.is_dir() && included_has_contract(&root) {
            STATUS_OK
        } else {
            STATUS_UNMOUNTED
        };
        let label = mount_label(&row, &sid);
        out.push(Member {
            index: i,
            atlas_id: sid,
            mount: label,
            subpath: pyval::str_or_empty(row.get("subpath")),
            root,
            status,
            reason,
            project: Some(mesh.project.clone()),
        });
    }
    out
}

// --- member pages ----------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct MemberPages {
    pub member: Member,
    pub pages: BTreeMap<String, ProjectedPage>,
    pub withheld: BTreeSet<String>,
}

pub fn is_restricted(meta: Option<&Obj>) -> bool {
    match meta.and_then(|m| m.get("sensitivity")) {
        Some(Value::String(s)) => pyval::strip(s).to_lowercase() == RESTRICTED,
        _ => false,
    }
}

/// Pages of an included member via the shared graph source, restricted pages withheld.
pub fn load_member(deps: &dyn MeshDeps, member: &Member) -> Result<MemberPages, MeshScopeError> {
    if member.status != STATUS_OK {
        return Err(MeshScopeError(format!(
            "store {} is {}; its pages are not read",
            member.atlas_id, member.status
        )));
    }
    let location = member.location();
    let (source, _) = paths::mesh_walks(|| deps.load_source_pages(&member.root, location.as_ref()));
    let source = source.map_err(|e| MeshScopeError(format!("store {}: {e}", member.atlas_id)))?;
    let mut pages = BTreeMap::new();
    let mut withheld = BTreeSet::new();
    for page in source {
        if is_restricted(Some(&page.meta)) {
            withheld.insert(page.path.clone());
        } else {
            pages.insert(page.path.clone(), page);
        }
    }
    Ok(MemberPages {
        member: member.clone(),
        pages,
        withheld,
    })
}

/// Structure only (M6): id, atlas_id, path, type and lifecycle scalars; no text.
pub fn node_record(atlas_id: &str, page: &ProjectedPage) -> Result<Obj, MeshScopeError> {
    let meta = &page.meta;
    let mut record = Obj::new();
    record.insert("id".into(), json!(node_id(atlas_id, &page.path)?));
    record.insert("atlas_id".into(), json!(atlas_id));
    record.insert("path".into(), json!(page.path));
    record.insert(
        "type".into(),
        json!(
            normalise_text(meta.get("type"))
                .filter(|t| !t.is_empty())
                .unwrap_or_default()
        ),
    );
    for key in NODE_SCALARS {
        if key == "growth" {
            if let Some(flag) = bool_or_none(meta.get(key)) {
                record.insert(key.into(), json!(flag));
            }
            continue;
        }
        if let Some(text) = normalise_text(meta.get(key)).filter(|t| !t.is_empty()) {
            record.insert(key.into(), json!(text));
        }
    }
    Ok(record)
}

// --- resolver --------------------------------------------------------------------

/// Strict M4 classification of `relates_to` targets across the mesh.
pub struct Resolver<'a> {
    pub mesh: &'a Mesh,
    pub members: &'a [Member],
    pub loaded: &'a HashMap<usize, MemberPages>,
    by_key: HashMap<String, usize>,
    hosts: BTreeSet<String>,
    by_root: Vec<usize>,
}

impl<'a> Resolver<'a> {
    pub fn new(mesh: &'a Mesh, all_members: &'a [Member], loaded: &'a HashMap<usize, MemberPages>) -> Self {
        let mut by_key = HashMap::new();
        for (pos, m) in all_members.iter().enumerate() {
            by_key.insert(id_key(&m.atlas_id), pos);
        }
        let hosts = mesh_hosts(
            all_members
                .iter()
                .filter(|m| m.reason != Some(MEMBER_INVALID_ID))
                .map(|m| m.atlas_id.as_str()),
        );
        // Longest root first, so a nested member root wins over its parent.
        let mut by_root: Vec<usize> = (0..all_members.len()).collect();
        by_root.sort_by_key(|&p| std::cmp::Reverse(all_members[p].root.components().count()));
        Resolver {
            mesh,
            members: all_members,
            loaded,
            by_key,
            hosts,
            by_root,
        }
    }

    pub fn classify(&self, source: &Member, target: &str) -> Obj {
        let text = normalise_target(target);
        if text.starts_with(ATLAS_SCHEME) {
            return self.atlas_uri(source, &text);
        }
        let own = &self.loaded[&source.index];
        let local = clean_in_store(&text);
        if own.pages.contains_key(&local) {
            return self.edge(
                source,
                Some(source),
                Some(&local),
                RESOLUTION_LOCAL,
                None,
                None,
                None,
                None,
            );
        }
        if own.withheld.contains(&local) {
            return self.edge(
                source,
                Some(source),
                Some(&local),
                RESOLUTION_LOCAL,
                Some(REASON_WITHHELD),
                None,
                None,
                None,
            );
        }
        if text.starts_with(PROJECT_MOUNT_PREFIX) || local == ".." || local.starts_with("../") {
            return self.mesh_path(source, &text);
        }
        self.edge(
            source,
            Some(source),
            Some(&local),
            RESOLUTION_LOCAL,
            Some(REASON_MISSING),
            Some(&text),
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn edge(
        &self,
        source: &Member,
        target: Option<&Member>,
        path: Option<&str>,
        resolution: &str,
        reason: Option<&str>,
        raw: Option<&str>,
        suggest: Option<&str>,
        cross: Option<bool>,
    ) -> Obj {
        let p = path.unwrap_or("");
        let to = match target {
            Some(t) if !p.is_empty() && p != "." && !p.starts_with("../") => {
                node_id(&t.atlas_id, p).unwrap_or_default()
            }
            _ => raw.map(str::to_string).unwrap_or_else(|| p.to_string()),
        };
        let cross = cross.unwrap_or(match target {
            None => true,
            Some(t) => t.index != source.index,
        });
        let mut rec = Obj::new();
        rec.insert("to".into(), json!(to));
        rec.insert("cross".into(), json!(cross));
        rec.insert("resolved".into(), json!(reason.is_none()));
        rec.insert("resolution".into(), json!(resolution));
        if let Some(r) = reason {
            rec.insert("reason".into(), json!(r));
        }
        if let Some(s) = suggest {
            rec.insert("suggest".into(), json!(s));
        }
        rec
    }

    fn lookup(&self, source: &Member, target: &Member, path: &str, resolution: &str, raw: &str) -> Obj {
        let unresolved = |reason| {
            self.edge(
                source,
                Some(target),
                None,
                resolution,
                Some(reason),
                Some(raw),
                None,
                None,
            )
        };
        if target.status == STATUS_EXCLUDED {
            return unresolved(REASON_EXCLUDED);
        }
        if target.status == STATUS_INVALID {
            return unresolved(REASON_OUTSIDE);
        }
        if target.status != STATUS_OK {
            return unresolved(REASON_UNMOUNTED);
        }
        let pages = &self.loaded[&target.index];
        if pages.pages.contains_key(path) {
            return self.edge(source, Some(target), Some(path), resolution, None, None, None, None);
        }
        if pages.withheld.contains(path) {
            return self.edge(
                source,
                Some(target),
                Some(path),
                resolution,
                Some(REASON_WITHHELD),
                None,
                None,
                None,
            );
        }
        self.edge(
            source,
            Some(target),
            Some(path),
            resolution,
            Some(REASON_MISSING),
            Some(raw),
            None,
            None,
        )
    }

    fn atlas_uri(&self, source: &Member, text: &str) -> Obj {
        let body = &text[ATLAS_SCHEME.len()..];
        let first = first_segment(body);
        if !is_canonical_host(text, Some(&self.hosts)) {
            return self.short_form(source, text, first, body);
        }
        let Ok(parsed) = parse_pointer(text) else {
            return self.edge(
                source,
                None,
                None,
                RESOLUTION_ATLAS_URI,
                Some(REASON_NONCANONICAL),
                Some(text),
                None,
                None,
            );
        };
        // Canonical targets drop the fragment once, so every branch reports the same `to`.
        let bare = text.split('#').next().unwrap_or("");
        let path = clean_in_store(&decode_path(&parsed.in_store));
        let Some(&pos) = self.by_key.get(&id_key(&parsed.atlas_id)) else {
            return self.edge(
                source,
                None,
                None,
                RESOLUTION_ATLAS_URI,
                Some(REASON_UNMOUNTED),
                Some(bare),
                None,
                None,
            );
        };
        let target = &self.members[pos];
        if path.is_empty() {
            return self.edge(
                source,
                Some(target),
                None,
                RESOLUTION_ATLAS_URI,
                Some(REASON_MISSING),
                Some(bare),
                None,
                None,
            );
        }
        if path == ".." || path.starts_with("../") {
            return self.edge(
                source,
                Some(target),
                None,
                RESOLUTION_ATLAS_URI,
                Some(REASON_OUTSIDE),
                Some(bare),
                None,
                None,
            );
        }
        self.lookup(source, target, &path, RESOLUTION_ATLAS_URI, bare)
    }

    /// `atlas://<name>/<path>`: never an alias; suggest only on a unique repo-name match.
    fn short_form(&self, source: &Member, text: &str, name: &str, body: &str) -> Obj {
        let rest = body.split_once('/').map(|(_, r)| r).unwrap_or("");
        let lname = name.to_lowercase();
        let matches: Vec<&Member> = self
            .members
            .iter()
            .filter(|m| repo_name(&m.atlas_id).to_lowercase() == lname)
            .collect();
        let mut suggest = None;
        let mut cross = true;
        if matches.len() == 1 && !rest.split('#').next().unwrap_or("").trim_matches('/').is_empty() {
            suggest = Some(format!(
                "{ATLAS_SCHEME}{}/{}",
                matches[0].atlas_id,
                rest.trim_start_matches('/')
            ));
            cross = matches[0].index != source.index;
        }
        self.edge(
            source,
            None,
            None,
            RESOLUTION_ATLAS_URI,
            Some(REASON_NONCANONICAL),
            Some(text),
            suggest.as_deref(),
            Some(cross),
        )
    }

    fn mesh_path(&self, source: &Member, text: &str) -> Obj {
        let candidate = if text.starts_with(PROJECT_MOUNT_PREFIX) {
            paths::normpath(&self.mesh.project.join(text))
        } else {
            paths::normpath(&source.root.join(text))
        };
        let Some(target) = self
            .by_root
            .iter()
            .map(|&p| &self.members[p])
            .find(|m| candidate.strip_prefix(&m.root).is_ok())
        else {
            return self.edge(
                source,
                None,
                None,
                RESOLUTION_MESH_PATH,
                Some(REASON_OUTSIDE),
                Some(text),
                None,
                None,
            );
        };
        let rel = candidate.strip_prefix(&target.root).unwrap_or(Path::new(""));
        let parts = normal_parts(rel);
        let path = if parts.is_empty() {
            ".".to_string()
        } else {
            parts.join("/")
        };
        if target.status != STATUS_OK {
            return self.lookup(source, target, &path, RESOLUTION_MESH_PATH, text);
        }
        if path == "." || crosses_symlink(&target.root, &parts) {
            return self.edge(
                source,
                None,
                None,
                RESOLUTION_MESH_PATH,
                Some(REASON_OUTSIDE),
                Some(text),
                None,
                None,
            );
        }
        let mut rec = self.lookup(source, target, &path, RESOLUTION_MESH_PATH, text);
        if rec.get("resolved") == Some(&Value::Bool(true)) {
            let to = rec["to"].clone();
            rec.insert("suggest".into(), to);
        }
        rec
    }
}

fn crosses_symlink(root: &Path, parts: &[String]) -> bool {
    let mut acc = root.to_path_buf();
    for part in parts {
        acc.push(part);
        if acc.is_symlink() {
            return true;
        }
    }
    false
}

// --- view ----------------------------------------------------------------------

const EDGE_ORDER: [&str; 8] = [
    "from",
    "to",
    "kind",
    "cross",
    "resolved",
    "resolution",
    "reason",
    "suggest",
];

fn ordered(rec: &Obj) -> Obj {
    EDGE_ORDER
        .iter()
        .filter_map(|k| rec.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect()
}

fn sval<'v>(o: &'v Obj, k: &str) -> &'v str {
    o.get(k).and_then(Value::as_str).unwrap_or("")
}

/// In-memory mesh view: `{members, nodes, edges, warnings, unresolved_by_reason}`.
pub fn build_view(deps: &dyn MeshDeps, mesh: &Mesh) -> Result<Value, MeshScopeError> {
    let all_members = members(mesh);
    let mut loaded = HashMap::new();
    for m in all_members.iter().filter(|m| m.status == STATUS_OK) {
        loaded.insert(m.index, load_member(deps, m)?);
    }
    let resolver = Resolver::new(mesh, &all_members, &loaded);
    let mut nodes: Vec<Obj> = Vec::new();
    let mut edges: Vec<Obj> = Vec::new();
    let mut warnings: Vec<Obj> = Vec::new();
    let mut counts: Vec<(&str, u64)> = REASONS.iter().map(|r| (*r, 0)).collect();
    for member in &all_members {
        let Some(member_pages) = loaded.get(&member.index) else {
            continue;
        };
        for page in member_pages.pages.values() {
            nodes.push(node_record(&member.atlas_id, page)?);
            let from_id = node_id(&member.atlas_id, &page.path)?;
            let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
            for edge in &page.edges {
                let target = normalise_target_value(edge.get("target"));
                if target.is_empty() {
                    continue;
                }
                let kind = match edge.get("kind") {
                    Some(k) if pyval::truthy(k) => pyval::str_(k),
                    _ => "related".to_string(),
                };
                if !seen.insert((target.clone(), kind.clone())) {
                    continue;
                }
                let mut rec = Obj::new();
                rec.insert("from".into(), json!(from_id));
                rec.insert("kind".into(), json!(kind));
                rec.extend(resolver.classify(member, &target));
                edges.push(ordered(&rec));
                if let Some(Value::String(reason)) = rec.get("reason") {
                    if let Some(c) = counts.iter_mut().find(|(r, _)| r == reason) {
                        c.1 += 1;
                    }
                }
                if rec.get("resolution").and_then(Value::as_str) == Some(RESOLUTION_MESH_PATH)
                    && rec.get("resolved") == Some(&Value::Bool(true))
                {
                    let suggest = sval(&rec, "suggest").to_string();
                    let mut w = Obj::new();
                    w.insert("code".into(), json!(NONCANONICAL_LINK));
                    w.insert("level".into(), json!("warning"));
                    w.insert("from".into(), json!(from_id));
                    w.insert("target".into(), json!(target));
                    w.insert("suggest".into(), json!(suggest));
                    w.insert(
                        "message".into(),
                        json!(format!(
                            "{from_id} links to {target} through a mesh-relative path, which breaks \
                             where the stores are mounted elsewhere; write {suggest} instead"
                        )),
                    );
                    warnings.push(w);
                }
            }
        }
    }
    nodes.sort_by(|a, b| sval(a, "id").cmp(sval(b, "id")));
    edges.sort_by(|a, b| {
        (sval(a, "from"), sval(a, "to"), sval(a, "kind")).cmp(&(sval(b, "from"), sval(b, "to"), sval(b, "kind")))
    });
    warnings.sort_by(|a, b| (sval(a, "from"), sval(a, "target")).cmp(&(sval(b, "from"), sval(b, "target"))));
    let counts: Obj = counts.into_iter().map(|(r, c)| (r.to_string(), json!(c))).collect();
    Ok(json!({
        "members": all_members.iter().map(Member::as_dict).collect::<Vec<_>>(),
        "nodes": nodes,
        "edges": edges,
        "warnings": warnings,
        "unresolved_by_reason": counts,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_round_trip() {
        assert_eq!(encode_path("docs/a b#c?%.md"), "docs/a%20b%23c%3F%25.md");
        assert_eq!(encode_path("café/ü.md"), "café/ü.md");
        assert_eq!(encode_path("a\u{a0}\u{200b}.md"), "a%C2%A0%E2%80%8B.md");
        for p in ["docs/a b#c?%.md", "a\u{a0}\u{200b}.md", "x/y.md"] {
            assert_eq!(decode_path(&encode_path(p)), p);
        }
        assert_eq!(decode_path("a%zz%2"), "a%zz%2");
        assert_eq!(decode_path("%E2x"), "\u{fffd}x");
    }

    #[test]
    fn node_ids() {
        let id = node_id("github.com/acme/repo", "./docs/a b.md").unwrap();
        assert_eq!(id, "atlas://github.com/acme/repo/docs/a%20b.md");
        assert_eq!(
            parse_node_id(&format!("{id}#frag"), None).unwrap(),
            ("github.com/acme/repo".to_string(), "docs/a b.md".to_string())
        );
        assert_eq!(
            node_id("", "x").unwrap_err().0,
            "node id needs an atlas id and a path, got '' and 'x'"
        );
        let hosts = mesh_hosts(["corp/acme/repo"]);
        assert!(parse_node_id("atlas://corp/acme/repo/x.md", Some(&hosts)).is_ok());
        assert!(
            parse_node_id("atlas://repo/x.md", Some(&hosts))
                .unwrap_err()
                .0
                .contains("is a short form")
        );
    }

    #[test]
    fn host_shapes_and_member_ids() {
        assert!(is_host_shaped("github.com"));
        assert!(is_host_shaped("localhost"));
        assert!(is_host_shaped("host:8080"));
        assert!(is_host_shaped("[::1]"));
        assert!(!is_host_shaped("repo"));
        assert!(is_member_id(Some(&json!("github.com/acme/repo"))));
        assert!(!is_member_id(Some(&json!("git.example.com:8443/acme/repo"))));
        assert!(!is_member_id(Some(&json!("/acme/repo"))));
        assert!(!is_member_id(Some(&json!(" github.com/acme/repo"))));
        assert!(!is_member_id(Some(&json!(3))));
        assert_eq!(repo_name("github.com/acme/repo/"), "repo");
    }

    #[test]
    fn normpaths() {
        assert_eq!(posix_normpath("a/../../b"), "../b");
        assert_eq!(posix_normpath("/../a/./b/"), "/a/b");
        assert_eq!(posix_normpath("a/.."), ".");
        assert_eq!(pure_posix(".atlas//x/./y/"), ".atlas/x/y");
    }

    struct NoDeps;
    impl MeshDeps for NoDeps {
        fn meshfile_load(&self, _: &Path) -> Result<Obj, String> {
            Err("no".into())
        }
        fn meshfile_load_for_location(&self, _: &Path) -> Result<Obj, String> {
            Err("no".into())
        }
        fn mesh_match(&self, _: &Path) -> Result<Option<PathBuf>, String> {
            Ok(None)
        }
        fn load_source_pages(&self, _: &Path, _: Option<&MemberLocation>) -> Result<Vec<ProjectedPage>, String> {
            Ok(vec![])
        }
    }

    #[test]
    fn members_classify_rows() {
        let dir = pyval::test_dir("mesh_scope_members");
        let a = dir.join(".atlas/github.com/acme/a");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::write(a.join("SCHEMA.json"), "{}").unwrap();
        let doc = json!({"version": 1, "stores": [
            {"id": "github.com/acme/a"},
            {"id": "github.com/acme/b", "mesh_member": false},
            {"id": "github.com/acme/c", "path": "../c"},
            {"id": "/acme/d"},
            {"id": "github.com/acme/e", "path": "."},
            {"id": "github.com/acme/f"},
        ]});
        let mesh = Mesh {
            project: dir.clone(),
            doc: doc.as_object().unwrap().clone(),
        };
        let got: Vec<(&str, Option<&str>)> = members(&mesh).iter().map(|m| (m.status, m.reason)).collect();
        assert_eq!(
            got,
            vec![
                (STATUS_OK, None),
                (STATUS_EXCLUDED, None),
                (STATUS_INVALID, Some(MEMBER_OUTSIDE_PROJECT)),
                (STATUS_INVALID, Some(MEMBER_INVALID_ID)),
                (STATUS_UNMOUNTED, None),
                (STATUS_UNMOUNTED, None),
            ]
        );
        let view = build_view(&NoDeps, &mesh).unwrap();
        assert_eq!(view["members"][0]["path"], ".atlas/github.com/acme/a");
        assert_eq!(view["unresolved_by_reason"]["unmounted"], 0);
        assert!(
            discover(&NoDeps, "/nonexistent-mesh-root-xyz")
                .unwrap_err()
                .0
                .starts_with("no atlas-mesh.json lists this store")
        );
    }

    #[test]
    fn lexical_discovery_matches_python() {
        use crate::core::graph::GraphMeshDeps;
        let dir = crate::core::pyval::test_dir("mesh-lexical");
        for d in ["p/a", "p/b", "q/c", "r/atlas-mesh.json", "e/s"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::os::unix::fs::symlink("p", dir.join("link")).unwrap();
        let listing = |stores: &str| format!(r#"{{"version":1,"stores":[{stores}]}}"#);
        let row = |path: &str| format!(r#"{{"id":"github.com/o/a","path":"{path}","mesh_member":true}}"#);
        std::fs::write(dir.join("p/atlas-mesh.json"), listing(&row("a"))).unwrap();
        std::fs::write(dir.join("q/atlas-mesh.json"), listing(&row("zz"))).unwrap();
        std::fs::write(dir.join("e/atlas-mesh.json"), listing("")).unwrap();
        let run = |rel: &str| discover_opts(&GraphMeshDeps, &paths::s(&dir.join(rel)), true, true);
        let at = |rel: &str| paths::s(&dir.join(rel));
        assert_eq!(run("p/a").unwrap().project, dir.join("p"));
        assert_eq!(run("p").unwrap().project, dir.join("p"));
        assert_eq!(run("p/a/../a").unwrap().project, dir.join("p"));
        for rel in ["p/b", "q/c", "p/a/x"] {
            assert_eq!(
                run(rel).unwrap_err(),
                DiscoverError::Scope(MeshScopeError(format!(
                    "cannot establish lexical mesh membership for {}",
                    at(rel)
                )))
            );
        }
        assert_eq!(
            run("link/a").unwrap_err().to_string(),
            format!("{} is a symlink; mesh scope does not follow it", at("link"))
        );
        assert_eq!(
            run("r").unwrap_err().to_string(),
            format!("{} is not a regular mesh listing", at("r/atlas-mesh.json"))
        );
        assert_eq!(
            run("nope/x/../y").unwrap_err().to_string(),
            format!("cannot verify mesh discovery root: {}", at("nope/x/../y"))
        );
        // An empty listing is not a membership claim; a nonempty one further up is.
        let above = dir.ancestors().skip(1).any(|d| d.join(MESH_NAME).is_file());
        let err = run("e/s").unwrap_err();
        assert_eq!(err.is_no_mesh(), !above, "{err}");
        std::fs::write(dir.join("p/atlas-mesh.json"), "{").unwrap();
        assert!(
            run("p/a")
                .unwrap_err()
                .to_string()
                .starts_with(&format!("{}: ", at("p/atlas-mesh.json")))
        );
    }
}

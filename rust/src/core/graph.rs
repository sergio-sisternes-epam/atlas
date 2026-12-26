//! Port of `scripts/atlas_cli/core/graph.py`: structural graph lookups over
//! the shared page projection.
//!
//! Read-only: pages come from a published recall generation when its cheap
//! fingerprint matches, otherwise from an in-memory projection of the current
//! tree. Nothing is written to the store.

use crate::core::index_location::{self, IndexLocation};
use crate::core::mesh_scope::{MemberLocation, MeshDeps};
use crate::core::overlay::merge_overlays;
use crate::core::paths;
use crate::core::projection::{ProjectedPage, normalise_target, normalise_target_value, project_store};
use crate::core::pyval;
use crate::core::recall_index;
use crate::core::retrieve::{EXIT_FIELDS, Incoming, adjacent, build_incoming, is_exit_page, is_exit_value, is_visible};
use crate::core::schema::load_schema;
use crate::pyjson::{self, Opts};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub type Obj = Map<String, Value>;

pub const EXTERNAL_PREFIX: &str = "atlas://";
pub const MAX_HOPS: i64 = 3;
pub const DEFAULT_MAX_NODES: i64 = 200;
pub const DEFAULT_MAX_EDGES: i64 = 500;
pub const NANOGRAPH_GRAMMAR: &str = "1.3.0";
pub const NANOGRAPH_STRING_PROPS: [&str; 8] = [
    "type",
    "kva",
    "status",
    "work_id",
    "star_kind",
    "kva_role",
    "origin",
    "sensitivity",
];

/// Usage or data error; the CLI maps it to exit 2.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphError(pub String);

impl std::fmt::Display for GraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

// --- data source -----------------------------------------------------------

/// The `source` dict of `graph.load_source`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Source {
    pub schema: Obj,
    /// `None` (projection) or the generation id from the pointer.
    pub generation: Value,
    pub fast_path: bool,
    pub complete: bool,
    pub omitted: Vec<Value>,
    pub corpus_digest: String,
    /// `index_dir` / `index_location` (fast path only).
    pub index_dir: Value,
    pub index_location: Value,
    pub warnings: Vec<Value>,
    pub pages: Vec<ProjectedPage>,
}

fn to_index_location(loc: &MemberLocation) -> IndexLocation {
    IndexLocation {
        store: loc.store.clone(),
        project_root: loc.project_root.clone(),
        atlas_id: loc.atlas_id.clone(),
        id_source: loc.id_source.clone(),
        mode: loc.mode.clone(),
    }
}

/// Pages of `root`; `location`, when given, is the store's known index location (no lookup).
pub fn load_source(root: &Path, allow_partial: bool, location: Option<&IndexLocation>) -> Result<Source, GraphError> {
    match location {
        Some(loc) => index_location::pinned(loc, None, |_| load_source_inner(root, allow_partial)),
        None => load_source_inner(root, allow_partial),
    }
}

fn load_source_inner(root: &Path, allow_partial: bool) -> Result<Source, GraphError> {
    let schema = load_schema(root).map_err(|e| GraphError(if e.is_empty() { "missing schema".into() } else { e }))?;
    let (merged, critical, _) = merge_overlays(&schema, root);
    if !critical.is_empty() {
        let msgs: Vec<String> = critical.iter().map(|i| pyval::str_or_empty(i.get("msg"))).collect();
        return Err(GraphError(msgs.join("; ")));
    }
    let mut source = Source {
        schema: merged.clone(),
        generation: Value::Null,
        fast_path: false,
        complete: true,
        ..Default::default()
    };
    let fast_gen = recall_index::find_generation(root, None, Some(&merged), true);
    let mut pages: Option<Vec<ProjectedPage>> = None;
    if let Some(g) = &fast_gen {
        pages = recall_index::pages_from_db(&g.db).ok();
    }
    let pages = match (pages, fast_gen) {
        (Some(pages), Some(g)) => {
            let cur = &g.pointer;
            source.generation = cur.get("generation").cloned().unwrap_or(Value::Null);
            source.corpus_digest = match cur.get("corpus_digest") {
                Some(v) if pyval::truthy(v) => pyval::str_(v),
                _ => String::new(),
            };
            source.fast_path = true;
            let d = index_location::describe(root, "fts5").map_err(|e| GraphError(e.msg))?;
            source.index_dir = d["index_dir"].clone();
            source.index_location = d["index_location"].clone();
            if g.legacy {
                let w = recall_index::legacy_warning(root).map_err(|e| GraphError(e.msg))?;
                source.warnings = vec![w];
            }
            pages
        }
        _ => {
            let projection = project_store(root, Some(&merged), allow_partial).map_err(|e| GraphError(e.0))?;
            source.corpus_digest = projection.corpus_digest;
            source.complete = projection.complete;
            source.omitted = projection.omitted;
            projection.pages
        }
    };
    let mut pages: Vec<ProjectedPage> = pages.into_iter().filter(|p| p.role != "log").collect();
    pages.sort_by(|a, b| a.page_id.cmp(&b.page_id));
    source.pages = pages;
    Ok(source)
}

/// [`MeshDeps`] wired to the real meshfile / index_location / graph modules.
pub struct GraphMeshDeps;

impl MeshDeps for GraphMeshDeps {
    fn meshfile_load(&self, project: &Path) -> Result<Obj, String> {
        crate::core::meshfile::load(project)
            .map(|v| v.as_object().cloned().unwrap_or_default())
            .map_err(|e| e.msg)
    }

    fn meshfile_load_for_location(&self, project: &Path) -> Result<Obj, String> {
        crate::core::meshfile::load_for_location(project)
            .map(|v| v.as_object().cloned().unwrap_or_default())
            .map_err(|e| e.msg)
    }

    fn mesh_match(&self, start: &Path) -> Result<Option<PathBuf>, String> {
        index_location::mesh_match(start)
            .map(|m| m.map(|m| m.directory))
            .map_err(|e| e.msg)
    }

    fn load_source_pages(&self, root: &Path, location: Option<&MemberLocation>) -> Result<Vec<ProjectedPage>, String> {
        let loc = location.map(to_index_location);
        load_source(root, false, loc.as_ref()).map(|s| s.pages).map_err(|e| e.0)
    }
}

pub fn relation_vocabulary(schema: Option<&Obj>) -> Vec<String> {
    let kinds = schema
        .and_then(|s| s.get("relations"))
        .and_then(Value::as_object)
        .and_then(|r| r.get("recommended_kinds"));
    let Some(Value::Array(kinds)) = kinds else {
        return Vec::new();
    };
    let set: BTreeSet<String> = kinds
        .iter()
        .filter_map(Value::as_str)
        .map(|k| pyval::strip(k).to_string())
        .filter(|k| !k.is_empty())
        .collect();
    set.into_iter().collect()
}

// --- normalisation and filters ----------------------------------------------

/// Comparison text for a scalar: booleans as true/false, numbers via str().
pub fn normalise_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::Bool(b) => Some(if *b { "true" } else { "false" }.into()),
        Value::Number(_) => Some(pyval::str_(value?)),
        Value::String(s) => Some(pyval::strip(s).to_string()),
        _ => None,
    }
}

pub fn scalar_fields(meta: &Obj) -> Obj {
    let mut out = Obj::new();
    for (k, v) in meta {
        if let Some(t) = normalise_text(Some(v)) {
            out.insert(k.clone(), json!(t));
        }
    }
    out
}

pub type Where = (String, String);

pub fn parse_where(raw: &[String]) -> Result<Vec<Where>, GraphError> {
    let mut out = Vec::new();
    for item in raw {
        let Some((field, value)) = item.split_once('=') else {
            return Err(GraphError(format!(
                "malformed --where {}: expected field=value",
                pyjson::py_repr_str(item)
            )));
        };
        let field = pyval::strip(field);
        if field.is_empty() {
            return Err(GraphError(format!(
                "malformed --where {}: empty field name",
                pyjson::py_repr_str(item)
            )));
        }
        out.push((field.to_string(), pyval::strip(value).to_string()));
    }
    Ok(out)
}

pub fn where_matches(meta: &Obj, wheres: &[Where]) -> bool {
    for (field, want) in wheres {
        let Some(value) = meta.get(field) else {
            return false;
        };
        let values: Vec<&Value> = match value {
            Value::Array(a) => a.iter().collect(),
            v => vec![v],
        };
        if !values
            .iter()
            .any(|v| normalise_text(Some(v)).as_deref() == Some(want.as_str()))
        {
            return false;
        }
    }
    true
}

pub fn asks_for_exit(wheres: &[Where]) -> bool {
    wheres
        .iter()
        .any(|(f, v)| EXIT_FIELDS.contains(&f.as_str()) && is_exit_value(Some(&json!(v))))
}

pub fn bool_or_none(value: Option<&Value>) -> Option<bool> {
    let text = normalise_text(value)?.to_lowercase();
    match text.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn path_prefix_matches(path: &str, prefix: Option<&str>) -> bool {
    let Some(prefix) = prefix.filter(|p| !p.is_empty()) else {
        return true;
    };
    let want = normalise_target(prefix);
    let want = want.trim_matches('/');
    if want.is_empty() {
        return true;
    }
    let hay = path.replace('\\', "/");
    let hay = hay.trim_start_matches('/');
    hay == want || hay.starts_with(&format!("{want}/"))
}

// --- records ---------------------------------------------------------------

pub fn node_record(page: &ProjectedPage) -> Obj {
    let meta = &page.meta;
    let mut record = Obj::new();
    record.insert("path".into(), json!(page.path));
    record.insert(
        "type".into(),
        json!(normalise_text(meta.get("type")).unwrap_or_default()),
    );
    record.insert("title".into(), json!(page.title));
    record.insert("fields".into(), Value::Object(scalar_fields(meta)));
    for key in ["kva", "status", "work_id"] {
        if let Some(t) = normalise_text(meta.get(key)).filter(|t| !t.is_empty()) {
            record.insert(key.into(), json!(t));
        }
    }
    if let Some(g) = bool_or_none(meta.get("growth")) {
        record.insert("growth".into(), json!(g));
    }
    record
}

/// One authored relates_to edge.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub resolved: bool,
    pub external: bool,
}

impl Edge {
    pub fn as_value(&self) -> Value {
        let mut m = Obj::new();
        m.insert("from".into(), json!(self.from));
        m.insert("to".into(), json!(self.to));
        m.insert("kind".into(), json!(self.kind));
        m.insert("resolved".into(), json!(self.resolved));
        if self.external {
            m.insert("external".into(), json!(true));
        }
        Value::Object(m)
    }
}

/// Every authored relates_to edge, resolved or not, in authored direction.
pub fn all_edges(pages: &[ProjectedPage]) -> Vec<Edge> {
    let ids: HashSet<&str> = pages.iter().map(|p| p.page_id.as_str()).collect();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut out = Vec::new();
    for page in pages {
        for edge in &page.edges {
            let target = normalise_target_value(edge.get("target"));
            if target.is_empty() {
                continue;
            }
            let kind = match edge.get("kind") {
                Some(k) if pyval::truthy(k) => pyval::str_(k),
                _ => "related".into(),
            };
            let key = (page.page_id.clone(), target.clone(), kind.clone());
            if !seen.insert(key) {
                continue;
            }
            out.push(Edge {
                from: page.page_id.clone(),
                resolved: ids.contains(target.as_str()),
                external: target.starts_with(EXTERNAL_PREFIX),
                to: target,
                kind,
            });
        }
    }
    out.sort_by(|a, b| (&a.from, &a.to, &a.kind).cmp(&(&b.from, &b.to, &b.kind)));
    out
}

fn resolve_page<'a>(by_id: &HashMap<&str, &'a ProjectedPage>, page: &str) -> Result<&'a ProjectedPage, GraphError> {
    let key = normalise_target(page);
    let key = key.trim_start_matches('/');
    by_id.get(key).copied().ok_or_else(|| {
        GraphError(format!(
            "unknown page {} (expected a store-relative path)",
            pyjson::py_repr_str(page)
        ))
    })
}

fn index_pages(pages: &[ProjectedPage]) -> HashMap<&str, &ProjectedPage> {
    pages.iter().map(|p| (p.page_id.as_str(), p)).collect()
}

// --- verbs -----------------------------------------------------------------

/// The page's exit state (first of kva, status), or `None` for a live page.
pub fn exit_state(page: &ProjectedPage) -> Option<String> {
    for key in EXIT_FIELDS {
        let value = page.meta.get(key);
        if is_exit_value(value) {
            return Some(pyval::strip(&pyval::str_or_empty(value)).to_lowercase());
        }
    }
    None
}

/// Exit-state rule for anchors: refuse an exit-state page unless `include_exits`.
pub fn check_anchor(page: &ProjectedPage, include_exits: bool, label: &str) -> Result<(), GraphError> {
    if include_exits {
        return Ok(());
    }
    if let Some(state) = exit_state(page) {
        let tail = if label == "starting page" {
            "pass --include-exits to traverse from it"
        } else {
            "pass --include-exits to include it"
        };
        return Err(GraphError(format!(
            "{label} {} is in exit state {state}; {tail}",
            page.page_id
        )));
    }
    Ok(())
}

/// Resolve a neighbours starting page and apply the exit-state rule.
pub fn check_seed<'a>(
    pages: &'a [ProjectedPage],
    seed: &str,
    include_exits: bool,
) -> Result<&'a ProjectedPage, GraphError> {
    let by_id = index_pages(pages);
    let page = resolve_page(&by_id, seed)?;
    check_anchor(page, include_exits, "starting page")?;
    Ok(page)
}

pub fn query_nodes(
    pages: &[ProjectedPage],
    wheres: &[Where],
    path_prefix: Option<&str>,
    include_exits: bool,
    limit: Option<i64>,
) -> Result<(Vec<Value>, bool), GraphError> {
    if let Some(l) = limit
        && l < 1
    {
        return Err(GraphError("--limit must be at least 1".into()));
    }
    let reveal = include_exits || asks_for_exit(wheres);
    let mut nodes: Vec<Obj> = pages
        .iter()
        .filter(|p| {
            is_visible(p, reveal) && path_prefix_matches(&p.path, path_prefix) && where_matches(&p.meta, wheres)
        })
        .map(node_record)
        .collect();
    nodes.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    let mut truncated = false;
    if let Some(l) = limit
        && nodes.len() as i64 > l
    {
        nodes.truncate(l as usize);
        truncated = true;
    }
    Ok((nodes.into_iter().map(Value::Object).collect(), truncated))
}

pub fn query_edges(
    pages: &[ProjectedPage],
    from_page: Option<&str>,
    to_page: Option<&str>,
    kinds: &[String],
    include_exits: bool,
) -> Result<Vec<Edge>, GraphError> {
    let by_id = index_pages(pages);
    let mut src: Option<String> = None;
    if let Some(f) = from_page.filter(|f| !f.is_empty()) {
        let page = resolve_page(&by_id, f)?;
        check_anchor(page, include_exits, "starting page")?;
        src = Some(page.page_id.clone());
    }
    let dst: Option<String> = to_page
        .filter(|t| !t.is_empty())
        .map(|t| normalise_target(t).trim_start_matches('/').to_string());
    if let Some(d) = &dst
        && let Some(p) = by_id.get(d.as_str())
    {
        check_anchor(p, include_exits, "page")?;
    }
    let kind_set: HashSet<&str> = kinds.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    for edge in all_edges(pages) {
        if src.as_ref().is_some_and(|s| &edge.from != s) {
            continue;
        }
        if dst.as_ref().is_some_and(|d| &edge.to != d) {
            continue;
        }
        if !kind_set.is_empty() && !kind_set.contains(edge.kind.as_str()) {
            continue;
        }
        if !include_exits {
            let ends = [by_id.get(edge.from.as_str()), by_id.get(edge.to.as_str())];
            if ends.iter().any(|p| p.is_some_and(|p| is_exit_page(p))) {
                continue;
            }
        }
        out.push(edge);
    }
    Ok(out)
}

/// Options for [`query_neighbours`].
#[derive(Debug, Clone, PartialEq)]
pub struct NeighbourOpts {
    pub wheres: Vec<Where>,
    pub max_nodes: Option<i64>,
    pub max_edges: Option<i64>,
    pub include_exits: bool,
}

impl Default for NeighbourOpts {
    fn default() -> Self {
        NeighbourOpts {
            wheres: Vec::new(),
            max_nodes: Some(DEFAULT_MAX_NODES),
            max_edges: Some(DEFAULT_MAX_EDGES),
            include_exits: false,
        }
    }
}

pub type Step = (String, String, String);
pub type EdgeKey = (String, String, String);

/// The live traversal state a driver's adjacency may inspect.
pub struct Progress<'a> {
    pub nodes: usize,
    pub edges: usize,
    pub seen: &'a HashMap<String, i64>,
    pub edge_keys: &'a HashSet<EdgeKey>,
    pub accepts: &'a dyn Fn(&str) -> (bool, bool),
}

/// A driver's replacement for the in-memory edge lookup.
pub type Adjacency<'a> = dyn FnMut(&str, &str, &BTreeSet<String>, &Progress<'_>) -> Vec<Step> + 'a;

/// The `query_neighbours` result.
#[derive(Debug, Clone, PartialEq)]
pub struct Neighbours {
    pub seed: String,
    pub direction: String,
    pub hops: i64,
    pub nodes: Vec<Value>,
    pub edges: Vec<Value>,
    pub truncated: bool,
}

impl Neighbours {
    /// The result dict (`seed, direction, hops, nodes, edges, truncated`).
    pub fn as_obj(&self) -> Obj {
        let mut m = Obj::new();
        m.insert("seed".into(), json!(self.seed));
        m.insert("direction".into(), json!(self.direction));
        m.insert("hops".into(), json!(self.hops));
        m.insert("nodes".into(), Value::Array(self.nodes.clone()));
        m.insert("edges".into(), Value::Array(self.edges.clone()));
        m.insert("truncated".into(), json!(self.truncated));
        m
    }
}

/// Bounded BFS. `adjacency(page_id, direction, kinds, progress)` may replace the
/// in-memory edge lookup (drivers); it returns (other, kind, outgoing|incoming).
pub fn query_neighbours(
    pages: &[ProjectedPage],
    seed: &str,
    kinds: &[String],
    direction: &str,
    hops: i64,
    opts: &NeighbourOpts,
    adjacency: Option<&mut Adjacency<'_>>,
) -> Result<Neighbours, GraphError> {
    if !["in", "out", "both"].contains(&direction) {
        return Err(GraphError("--direction must be in, out or both".into()));
    }
    if !(1..=MAX_HOPS).contains(&hops) {
        return Err(GraphError(format!("--hops must be between 1 and {MAX_HOPS}")));
    }
    if opts.max_nodes.is_some_and(|n| n < 1) {
        return Err(GraphError("--max-nodes must be at least 1".into()));
    }
    if opts.max_edges.is_some_and(|n| n < 1) {
        return Err(GraphError("--max-edges must be at least 1".into()));
    }
    let wheres = &opts.wheres;
    let by_id = index_pages(pages);
    let seed_page = resolve_page(&by_id, seed)?;
    check_anchor(seed_page, opts.include_exits, "starting page")?;
    let reveal = opts.include_exits || asks_for_exit(wheres);
    let kind_set: BTreeSet<String> = kinds.iter().cloned().collect();
    let incoming: Incoming = if adjacency.is_none() {
        build_incoming(pages)
    } else {
        Incoming::new()
    };
    let mut native = |page_id: &str, direction: &str, kinds: &BTreeSet<String>, _: &Progress<'_>| -> Vec<Step> {
        adjacent(by_id[page_id], &incoming, direction, Some(kinds))
    };
    let adjacency: &mut Adjacency<'_> = match adjacency {
        Some(a) => a,
        None => &mut native,
    };
    let accepts = |other: &str| -> (bool, bool) {
        let page = by_id.get(other);
        let visible = page.is_some_and(|p| is_visible(p, reveal));
        (visible, visible && page.is_some_and(|p| where_matches(&p.meta, wheres)))
    };
    let mut hop_of: HashMap<String, i64> = HashMap::new();
    hop_of.insert(seed_page.page_id.clone(), 0);
    let mut nodes: Vec<(i64, String, Obj)> = Vec::new();
    let mut edges: Vec<(i64, EdgeKey, Obj)> = Vec::new();
    let mut edge_keys: HashSet<EdgeKey> = HashSet::new();
    let mut truncated = false;
    let mut level = vec![seed_page.page_id.clone()];
    let mut hop = 0;
    while !level.is_empty() && hop < hops && !truncated {
        let mut next_level = Vec::new();
        level.sort();
        for current in &level {
            let mut steps = {
                let progress = Progress {
                    nodes: nodes.len(),
                    edges: edges.len(),
                    seen: &hop_of,
                    edge_keys: &edge_keys,
                    accepts: &accepts,
                };
                adjacency(current, direction, &kind_set, &progress)
            };
            steps.sort();
            for (other, kind, step_dir) in steps {
                let Some(other_page) = by_id.get(other.as_str()).copied() else {
                    continue;
                };
                if !is_visible(other_page, reveal) {
                    continue;
                }
                let key: EdgeKey = if step_dir == "outgoing" {
                    (current.clone(), other.clone(), kind.clone())
                } else {
                    (other.clone(), current.clone(), kind.clone())
                };
                let is_new_node = !hop_of.contains_key(&other);
                if is_new_node
                    && where_matches(&other_page.meta, wheres)
                    && opts.max_nodes.is_some_and(|m| nodes.len() as i64 >= m)
                {
                    truncated = true;
                    break;
                }
                if !edge_keys.contains(&key) {
                    if opts.max_edges.is_some_and(|m| edges.len() as i64 >= m) {
                        truncated = true;
                        break;
                    }
                    edge_keys.insert(key.clone());
                    let mut e = Obj::new();
                    e.insert("from".into(), json!(key.0));
                    e.insert("to".into(), json!(key.1));
                    e.insert("kind".into(), json!(kind));
                    e.insert(
                        "direction".into(),
                        json!(if step_dir == "outgoing" { "out" } else { "in" }),
                    );
                    e.insert("hop".into(), json!(hop + 1));
                    edges.push((hop + 1, key.clone(), e));
                }
                if is_new_node {
                    hop_of.insert(other.clone(), hop + 1);
                    next_level.push(other.clone());
                    if where_matches(&other_page.meta, wheres) {
                        let mut n = node_record(other_page);
                        n.insert("hop".into(), json!(hop + 1));
                        nodes.push((hop + 1, other_page.path.clone(), n));
                    }
                }
            }
            if truncated {
                break;
            }
        }
        level = next_level;
        hop += 1;
    }
    nodes.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    edges.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    Ok(Neighbours {
        seed: seed_page.page_id.clone(),
        direction: direction.into(),
        hops,
        nodes: nodes.into_iter().map(|(_, _, n)| Value::Object(n)).collect(),
        edges: edges.into_iter().map(|(_, _, e)| Value::Object(e)).collect(),
        truncated,
    })
}

// --- export ----------------------------------------------------------------

fn dump_line(v: &Value) -> String {
    pyjson::dumps_canonical(v)
}

fn dump_doc(v: &Value) -> String {
    pyjson::dumps_with(v, &Opts::indent(2).sorted().unicode()) + "\n"
}

pub fn edge_type_name(kind: &str) -> String {
    let name: String = kind
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut cs = p.chars();
            let first = cs
                .next()
                .map(|c| c.to_uppercase().collect::<String>())
                .unwrap_or_default();
            first + cs.as_str()
        })
        .collect();
    let name = if name.is_empty() { "Related".to_string() } else { name };
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        format!("K{name}")
    } else {
        name
    }
}

fn edge_type_suffix(kind: &str, external: bool) -> String {
    let key = format!("{kind}{}", if external { "\0external" } else { "" });
    format!("X{}", &crate::util::sha256_hex(key.as_bytes())[..8])
}

fn is_edge_type_ident(name: &str) -> bool {
    let mut cs = name.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_uppercase()) && cs.all(|c| c.is_ascii_alphanumeric())
}

pub type EdgeTypeMap = BTreeMap<(String, bool), String>;

/// Deterministic, collision-free nanograph edge type per `(kind, is_external)`.
pub fn edge_type_map<'a>(
    page_kinds: impl IntoIterator<Item = &'a String>,
    external_kinds: impl IntoIterator<Item = &'a String>,
) -> Result<EdgeTypeMap, GraphError> {
    let mut pairs: BTreeSet<(String, bool)> = page_kinds.into_iter().map(|k| (k.clone(), false)).collect();
    pairs.extend(external_kinds.into_iter().map(|k| (k.clone(), true)));
    let base: BTreeMap<(String, bool), String> = pairs
        .into_iter()
        .map(|p| {
            let n = edge_type_name(&p.0) + if p.1 { "External" } else { "" };
            (p, n)
        })
        .collect();
    let mut claims: HashMap<&str, usize> = HashMap::new();
    for name in base.values() {
        *claims.entry(name.as_str()).or_default() += 1;
    }
    let out: EdgeTypeMap = base
        .iter()
        .map(|(pair, name)| {
            let n = if claims[name.as_str()] > 1 {
                format!("{name}{}", edge_type_suffix(&pair.0, pair.1))
            } else {
                name.clone()
            };
            (pair.clone(), n)
        })
        .collect();
    let mut owner: HashMap<&str, &(String, bool)> = HashMap::new();
    for (pair, name) in &out {
        if !is_edge_type_ident(name) {
            return Err(GraphError(format!(
                "edge type {} for relation kind {} is not a valid identifier",
                pyjson::py_repr_str(name),
                pyjson::py_repr_str(&pair.0)
            )));
        }
        if let Some(prev) = owner.get(name.as_str()) {
            return Err(GraphError(format!(
                "relation kinds {} and {} still collide on edge type {name} after disambiguation",
                pyjson::py_repr_str(&prev.0),
                pyjson::py_repr_str(&pair.0)
            )));
        }
        owner.insert(name, pair);
    }
    Ok(out)
}

/// The edge type map `export_nanograph` uses for `source`.
pub fn source_edge_type_map(source: &Source, edges: Option<&[Edge]>) -> Result<EdgeTypeMap, GraphError> {
    let owned;
    let edges = match edges {
        Some(e) => e,
        None => {
            owned = all_edges(&source.pages);
            &owned
        }
    };
    let mut page_kinds: BTreeSet<String> = relation_vocabulary(Some(&source.schema)).into_iter().collect();
    page_kinds.extend(edges.iter().map(|e| e.kind.clone()));
    let external_kinds: BTreeSet<String> = edges.iter().filter(|e| e.external).map(|e| e.kind.clone()).collect();
    edge_type_map(&page_kinds, &external_kinds)
}

pub fn check_out_dir(root: &Path, out: &str) -> Result<PathBuf, GraphError> {
    let out_dir = paths::resolve(&paths::expanduser(out));
    if out_dir.starts_with(paths::resolve(root)) {
        return Err(GraphError(format!(
            "--out {} is inside the store root; choose a directory outside it",
            paths::s(&out_dir)
        )));
    }
    Ok(out_dir)
}

fn write(path: &Path, text: &str) -> Result<(), GraphError> {
    std::fs::write(path, text).map_err(|e| GraphError(crate::core::jsonutil::oserror(&e, path)))
}

fn mkdirs(dir: &Path) -> Result<(), GraphError> {
    std::fs::create_dir_all(dir).map_err(|e| GraphError(crate::core::jsonutil::oserror(&e, dir)))
}

pub fn export_json(source: &Source, out_dir: &Path) -> Result<Vec<String>, GraphError> {
    let nodes: Vec<Value> = source
        .pages
        .iter()
        .map(|p| {
            let mut n = node_record(p);
            n.insert("description".into(), json!(p.description));
            Value::Object(n)
        })
        .collect();
    let edges: Vec<Value> = all_edges(&source.pages).iter().map(Edge::as_value).collect();
    let doc = json!({
        "version": 1,
        "corpus_digest": source.corpus_digest,
        "nodes": nodes,
        "edges": edges,
    });
    mkdirs(out_dir)?;
    write(&out_dir.join("graph.json"), &dump_doc(&doc))?;
    Ok(vec!["graph.json".into()])
}

fn page_data(page: &ProjectedPage) -> Value {
    let meta = &page.meta;
    let mut d = Obj::new();
    d.insert("slug".into(), json!(page.page_id));
    d.insert("title".into(), json!(page.title));
    d.insert(
        "description".into(),
        if page.description.is_empty() {
            Value::Null
        } else {
            json!(page.description)
        },
    );
    d.insert("body".into(), json!(page.body));
    d.insert(
        "text".into(),
        json!(format!("{}\n{}\n{}", page.title, page.description, page.body)),
    );
    d.insert("role".into(), json!(page.role));
    d.insert("growth".into(), json!(bool_or_none(meta.get("growth"))));
    d.insert("consolidation".into(), json!(bool_or_none(meta.get("consolidation"))));
    for key in NANOGRAPH_STRING_PROPS {
        let t = normalise_text(meta.get(key)).filter(|t| !t.is_empty());
        d.insert(key.into(), json!(t));
    }
    Value::Object(d)
}

pub fn nanograph_schema(edge_types: &[(String, String)]) -> String {
    let mut lines: Vec<String> = [
        "node Page {",
        "  slug: String @key",
        "  title: String @index",
        "  description: String?",
        "  body: String",
        "  text: String @index",
        "  role: String",
        "  growth: Bool?",
        "  consolidation: Bool?",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    lines.extend(NANOGRAPH_STRING_PROPS.iter().map(|p| format!("  {p}: String?")));
    lines.extend(
        ["}", "", "node External {", "  slug: String @key", "}"]
            .iter()
            .map(|s| s.to_string()),
    );
    if !edge_types.is_empty() {
        lines.push(String::new());
        lines.extend(edge_types.iter().map(|(n, t)| format!("edge {n}: Page -> {t}")));
    }
    lines.join("\n") + "\n"
}

pub fn export_nanograph(source: &Source, out_dir: &Path) -> Result<(Vec<String>, Obj), GraphError> {
    let pages = &source.pages;
    let edges = all_edges(pages);
    let kinds_present: BTreeSet<String> = edges.iter().map(|e| e.kind.clone()).collect();
    let type_map = source_edge_type_map(source, Some(&edges))?;
    let mut edge_types: Vec<(String, String)> = type_map
        .iter()
        .map(|((_, ext), name)| (name.clone(), if *ext { "External" } else { "Page" }.to_string()))
        .collect();
    edge_types.sort();
    let externals: BTreeSet<String> = edges.iter().filter(|e| e.external).map(|e| e.to.clone()).collect();
    let mut edge_lines: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut unresolved: Vec<Value> = Vec::new();
    let mut per_kind: BTreeMap<String, i64> = BTreeMap::new();
    for e in &edges {
        let name = if e.external {
            type_map[&(e.kind.clone(), true)].clone()
        } else if e.resolved {
            type_map[&(e.kind.clone(), false)].clone()
        } else {
            unresolved.push(e.as_value());
            continue;
        };
        if edge_lines.insert((name, e.from.clone(), e.to.clone())) {
            *per_kind.entry(e.kind.clone()).or_default() += 1;
        }
    }
    let mut seed: Vec<String> = pages
        .iter()
        .map(|p| dump_line(&json!({"type": "Page", "data": page_data(p)})))
        .collect();
    seed.extend(
        externals
            .iter()
            .map(|s| dump_line(&json!({"type": "External", "data": {"slug": s}}))),
    );
    seed.extend(
        edge_lines
            .iter()
            .map(|(n, f, t)| dump_line(&json!({"edge": n, "from": f, "to": t}))),
    );
    let files = vec![
        "export-receipt.json".to_string(),
        "schema.pg".to_string(),
        "seed.jsonl".to_string(),
    ];
    let mut receipt = Obj::new();
    receipt.insert("format".into(), json!("nanograph"));
    receipt.insert("nanograph_schema_grammar".into(), json!(NANOGRAPH_GRAMMAR));
    receipt.insert("corpus_digest".into(), json!(source.corpus_digest));
    receipt.insert("complete".into(), json!(source.complete));
    receipt.insert("omitted".into(), Value::Array(source.omitted.clone()));
    receipt.insert("pages".into(), json!(pages.len()));
    receipt.insert("externals".into(), json!(externals.len()));
    receipt.insert("edges".into(), json!(edge_lines.len()));
    receipt.insert(
        "edges_per_kind".into(),
        Value::Object(per_kind.into_iter().map(|(k, v)| (k, json!(v))).collect()),
    );
    receipt.insert("kinds_present".into(), json!(kinds_present));
    receipt.insert(
        "edge_types".into(),
        Value::Array(
            type_map
                .iter()
                .map(|((kind, ext), name)| json!({"kind": kind, "external": ext, "edge_type": name}))
                .collect(),
        ),
    );
    receipt.insert("unresolved".into(), Value::Array(unresolved));
    receipt.insert("files".into(), json!(files));
    mkdirs(out_dir)?;
    write(&out_dir.join("schema.pg"), &nanograph_schema(&edge_types))?;
    write(&out_dir.join("seed.jsonl"), &(seed.join("\n") + "\n"))?;
    write(
        &out_dir.join("export-receipt.json"),
        &dump_doc(&Value::Object(receipt.clone())),
    )?;
    Ok((files, receipt))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(id: &str, meta: Value) -> ProjectedPage {
        let meta = meta.as_object().cloned().unwrap_or_default();
        ProjectedPage {
            page_id: id.into(),
            path: id.into(),
            role: "concept".into(),
            title: id.into(),
            edges: crate::core::projection::edges_from_meta(&meta),
            meta,
            ..Default::default()
        }
    }

    #[test]
    fn edge_type_map_disambiguates_collisions() {
        let kinds: Vec<String> = vec!["part-of".into(), "part_of".into(), "1x".into()];
        let ext: Vec<String> = vec!["part-of".into()];
        let m = edge_type_map(&kinds, &ext).unwrap();
        assert_eq!(m[&("1x".to_string(), false)], "K1x");
        assert!(m[&("part-of".to_string(), false)].starts_with("PartOfX"));
        assert_eq!(m[&("part-of".to_string(), true)], "PartOfExternal");
    }

    #[test]
    fn neighbours_bfs_caps_and_sorts() {
        let pages = vec![
            page(
                "a.md",
                json!({"relates_to": [{"path": "b.md", "kind": "uses"}, {"path": "c.md"}]}),
            ),
            page("b.md", json!({"relates_to": [{"path": "c.md", "kind": "uses"}]})),
            page("c.md", json!({"status": "deprecated"})),
        ];
        let r = query_neighbours(&pages, "./a.md", &[], "both", 2, &NeighbourOpts::default(), None).unwrap();
        assert_eq!(r.nodes.len(), 1);
        assert_eq!(r.edges.len(), 1);
        let opts = NeighbourOpts {
            include_exits: true,
            max_edges: Some(2),
            ..Default::default()
        };
        let r = query_neighbours(&pages, "a.md", &[], "out", 2, &opts, None).unwrap();
        assert!(r.truncated);
        assert_eq!(r.edges.len(), 2);
        assert!(query_neighbours(&pages, "c.md", &[], "both", 1, &NeighbourOpts::default(), None).is_err());
    }

    #[test]
    fn where_parsing_and_matching() {
        let w = parse_where(&["type = concept".into(), "tags=x".into()]).unwrap();
        let meta = json!({"type": "concept", "tags": ["y", "x"]});
        assert!(where_matches(meta.as_object().unwrap(), &w));
        assert_eq!(
            parse_where(&["nope".into()]).unwrap_err().0,
            "malformed --where 'nope': expected field=value"
        );
    }
}

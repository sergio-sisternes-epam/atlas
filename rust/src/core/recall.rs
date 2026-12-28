//! Port of `scripts/atlas_cli/core/recall.py`: SMR pipeline (project current tree, Coarse/Rank, Retrieve).

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::core::drivers::{fts5, scan, tgrep};
use crate::core::ignore_guard::is_warning;
use crate::core::index_location;
use crate::core::overlay::merge_overlays;
use crate::core::projection::{ProjectedPage, Projection, project_store_gated};
use crate::core::pyval;
use crate::core::recall_config::{recall_enabled, resolve_profile, schema_version};
use crate::core::recall_filters::{Filters, split_filters};
use crate::core::recall_gate::{RecallGate, cut_snippet};
use crate::core::recall_index;
use crate::core::retrieve::neighbourhood;
use crate::core::schema::load_schema;

pub type Obj = Map<String, Value>;
pub type Withhold<'a> = &'a dyn Fn(&Obj) -> bool;
pub type Gate<'a> = &'a dyn Fn(&str) -> bool;

pub const EXIT_STATES: [&str; 3] = ["terminated", "deprecated", "superseded"];

fn meta_text(meta: &Obj, key: &str) -> String {
    pyval::strip(&pyval::str_or_empty(meta.get(key))).to_string()
}

fn is_exit_state(text: &str) -> bool {
    EXIT_STATES.contains(&text.to_lowercase().as_str())
}

/// `_effective(root)` -> `(schema, err, effective)`.
fn effective_schema(root: &Path) -> (Option<Obj>, Option<String>, Obj) {
    let schema = match load_schema(root) {
        Ok(s) => s,
        Err(e) => return (None, Some(e), Obj::new()),
    };
    let (merged, critical, _) = merge_overlays(&schema, root);
    if !critical.is_empty() {
        let msg = critical
            .iter()
            .map(|i| pyval::str_or_empty(i.get("msg")))
            .collect::<Vec<_>>()
            .join("; ");
        return (Some(merged.clone()), Some(msg), merged);
    }
    (Some(merged.clone()), None, merged)
}

fn eligible(
    page: &ProjectedPage,
    filters: &Filters,
    include_exits: bool,
    withhold: Option<Withhold>,
    gate: Option<Gate>,
) -> bool {
    if page.role == "log" {
        return false;
    }
    if let Some(g) = gate
        && !g(&page.path)
    {
        return false;
    }
    let meta = &page.meta;
    if let Some(w) = withhold
        && w(meta)
    {
        return false;
    }
    for key in ["type", "kva", "status", "work_id"] {
        if filters.has(key) && meta_text(meta, key) != filters.get(key).unwrap_or_default() {
            return false;
        }
    }
    let asked_exit = is_exit_state(filters.get("kva").unwrap_or_default())
        || is_exit_state(filters.get("status").unwrap_or_default());
    if !include_exits && !asked_exit {
        for key in ["kva", "status"] {
            if is_exit_state(&meta_text(meta, key)) {
                return false;
            }
        }
    }
    if filters.has("path") {
        let raw = filters.get("path").unwrap_or_default().replace('\\', "/");
        let prefix = raw.trim_matches('/');
        let hay = page.path.replace('\\', "/");
        let hay = hay.trim_start_matches('/');
        if !prefix.is_empty() && hay != prefix && !hay.starts_with(&format!("{prefix}/")) {
            return false;
        }
    }
    true
}

fn fail(error: impl Into<String>) -> Obj {
    let mut o = Obj::new();
    o.insert("ok".into(), json!(false));
    o.insert("error".into(), json!(error.into()));
    o
}

fn block<'a>(policy: &'a Obj, key: &str) -> Option<&'a Obj> {
    policy.get(key).filter(|v| pyval::truthy(v)).and_then(Value::as_object)
}

/// `str((policy.get(key) or {}).get("driver") or default)`.
fn driver_of(policy: &Obj, key: &str, default: &str) -> String {
    match block(policy, key).and_then(|b| b.get("driver")) {
        Some(v) if pyval::truthy(v) => pyval::str_(v),
        _ => default.to_string(),
    }
}

fn as_int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        Some(Value::Bool(b)) => *b as i64,
        Some(Value::String(s)) => pyval::parse_int_str(s).unwrap_or(0),
        _ => 0,
    }
}

fn weights_of(policy: &Obj) -> Option<Obj> {
    block(policy, "rank")
        .and_then(|r| r.get("weights"))
        .filter(|w| pyval::truthy(w))
        .and_then(Value::as_object)
        .cloned()
}

fn truncate(hits: &mut Vec<Value>, max_hits: i64) {
    if max_hits != 0 {
        let end = scan::py_slice_end(hits.len(), max_hits);
        hits.truncate(end);
    }
}

fn ephemeral_projection(pages: &[ProjectedPage], digest: &str) -> Projection {
    Projection {
        root: String::new(),
        schema_version: String::new(),
        corpus_digest: digest.to_string(),
        cheap_fingerprint: String::new(),
        complete: true,
        omitted: Vec::new(),
        pages: pages.to_vec(),
    }
}

fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `run_recall(root, query, ...)` -> `(payload, exit code)`.
#[allow(clippy::too_many_arguments)]
pub fn run_recall(
    root: &Path,
    query: &str,
    profile: Option<&str>,
    allow_partial: bool,
    include_exits: bool,
    limit: Option<i64>,
    withhold: Option<Withhold>,
    gate: Option<&RecallGate>,
    omitted_in: Option<Vec<Obj>>,
) -> (Obj, i32) {
    let (schema, err, effective) = effective_schema(root);
    let Some(schema) = schema else {
        return (fail(err.unwrap_or_else(|| "missing schema".into())), 2);
    };
    if let Some(e) = err {
        return (fail(e), 2);
    }
    let profile = profile.filter(|p| !p.is_empty());
    if schema_version(Some(&schema)) != "2.0" {
        if profile.is_some() {
            return (fail("profile requires SCHEMA 2.0"), 2);
        }
        let mut o = fail("legacy_store");
        o.insert("legacy".into(), json!(true));
        return (o, 0);
    }
    if !recall_enabled(Some(&effective)) && profile.is_none() {
        let mut o = fail("recall_disabled");
        o.insert("legacy".into(), json!(true));
        return (o, 0);
    }
    let resolved = match resolve_profile(&effective, profile, None) {
        Ok(r) => r,
        Err(e) => return (fail(e.to_string()), 2),
    };

    let (filters, rest) = split_filters(query);
    let owned_gate;
    let mut omitted_in = omitted_in;
    let gate: &RecallGate = match gate {
        Some(g) => g,
        None => {
            // A direct profile probe must use the same eligibility as recall run.
            let mut omitted_rows: Option<Vec<Obj>> = allow_partial.then(Vec::new);
            let mut known = BTreeSet::new();
            let manifest = match crate::core::eligibility::for_recall_with(
                root,
                Some(&schema),
                None,
                omitted_rows.as_mut(),
                Some(&mut known),
            ) {
                Ok((m, _)) => m,
                Err(e) => {
                    let mut o = fail(e.0);
                    o.insert("complete".into(), json!(false));
                    return (o, 2);
                }
            };
            let asked_exit = ["kva", "status"]
                .iter()
                .any(|k| is_exit_state(filters.get(k).unwrap_or_default()));
            let (allowed, _) = crate::core::eligibility::allowed_paths(&manifest, false, include_exits || asked_exit);
            omitted_in = omitted_rows;
            owned_gate = RecallGate::new(root, allowed, known);
            &owned_gate
        }
    };
    let gate_fn = |p: &str| gate.allows(p);
    let empty = Obj::new();
    let policy = resolved.get("effective").and_then(Value::as_object).unwrap_or(&empty);
    let limits = policy.get("limits").and_then(Value::as_object).unwrap_or(&empty);
    let max_hits = match limit {
        Some(l) => l,
        None => as_int(limits.get("max_hits")),
    };
    let coarse = driver_of(policy, "coarse", "scan");
    let rank = driver_of(policy, "rank", &coarse);
    let retrieve_drv = driver_of(policy, "retrieve", "pages-graph");
    let mut match_mode: Option<&str> = None;
    let text = if rest.is_empty() { query } else { rest.as_str() };

    let mut db_path: Option<std::path::PathBuf> = None;
    let mut ephemeral = false;
    let mut generation_id: Value = Value::Null;
    let mut fast_path = false;
    let mut omitted: Vec<Value> = omitted_in.unwrap_or_default().into_iter().map(Value::Object).collect();
    let projection_pages: Vec<ProjectedPage>;
    let corpus_digest: String;
    let mut complete = true;

    let mut legacy_used = false;
    let mut index_note: Option<String> = None;
    let mut index_rebuilt: Option<bool> = None;
    let mut extra_warnings: Vec<Value> = Vec::new();
    // A full-tree freshness hash would itself read excluded bodies for scan.
    let restricted = coarse == "scan" || coarse == "tgrep" || !omitted.is_empty();
    let fast_gen = if restricted {
        None
    } else {
        recall_index::find_generation(root, None, Some(&schema), true)
    };
    if let Some(fast_gen) = fast_gen {
        projection_pages = recall_index::pages_from_db(&fast_gen.db).unwrap_or_default();
        corpus_digest = pyval::str_or_empty(fast_gen.pointer.get("corpus_digest"));
        generation_id = fast_gen.pointer.get("generation").cloned().unwrap_or(Value::Null);
        db_path = Some(fast_gen.db.clone());
        legacy_used = fast_gen.legacy;
        fast_path = true;
    } else {
        let gate_ref: &dyn Fn(&str) -> bool = &gate_fn;
        let projection = match project_store_gated(
            root,
            Some(&schema),
            allow_partial,
            restricted.then_some(gate_ref),
            if restricted { withhold } else { None },
        ) {
            Ok(p) => p,
            Err(e) => {
                let mut o = fail(e.to_string());
                o.insert("complete".into(), json!(false));
                return (o, 2);
            }
        };
        corpus_digest = projection.corpus_digest.clone();
        omitted.extend(projection.omitted.iter().cloned());
        complete = omitted.is_empty();
        if recall_enabled(Some(&effective)) && complete && !restricted {
            match recall_index::ensure_fresh(root, Some(&schema), Some(&projection), true, None, true, false) {
                Err(e) => index_note = Some(format!("index not written ({e}); used a temporary index")),
                Ok(fresh) => {
                    db_path = Some(fresh.generation.db.clone());
                    generation_id = fresh
                        .generation
                        .pointer
                        .get("generation")
                        .cloned()
                        .unwrap_or(Value::Null);
                    legacy_used = fresh.generation.legacy;
                    index_rebuilt = Some(fresh.rebuilt);
                    extra_warnings.extend(
                        fresh
                            .warnings
                            .iter()
                            .filter(|w| is_warning(Some(w)) && pyval::truthy_opt(w.get("code")))
                            .cloned(),
                    );
                }
            }
        }
        projection_pages = projection.pages;
    }

    let pages: Vec<ProjectedPage> = projection_pages
        .iter()
        .filter(|p| eligible(p, &filters, include_exits, withhold, Some(&gate_fn)))
        .cloned()
        .collect();
    let mut hits: Vec<Value>;
    let engine_used: String;
    if rest.is_empty() && !filters.is_empty() {
        let mut out: Vec<Value> = pages
            .iter()
            .map(|page| {
                let snippet = first_chars(&page.body, 160).replace('\n', " ");
                json!({
                    "path": page.path,
                    "score": 1,
                    "title": page.title,
                    "type": pyval::str_or_empty(page.meta.get("type")),
                    "terms": [],
                    "snippet": pyval::strip(&snippet),
                    "driver": "filter",
                })
            })
            .collect();
        out.sort_by(|a, b| pyval::str_(&a["path"]).cmp(&pyval::str_(&b["path"])));
        hits = out;
        truncate(&mut hits, max_hits);
        engine_used = "filter".into();
    } else if coarse == "tgrep" {
        let (mut thits, tmeta) = match tgrep::search(root, &pages, text, 0, &corpus_digest, Some(&schema), None) {
            Ok(r) => r,
            Err(e) => {
                let mut o = fail(e.to_string());
                o.insert("complete".into(), json!(complete));
                return (o, 2);
            }
        };
        ephemeral = pyval::truthy_opt(tmeta.get("ephemeral"));
        let fts_generation = generation_id.clone();
        generation_id = tmeta.get("index").cloned().unwrap_or(Value::Null);
        if let Some(w) = tmeta.get("legacy_warning").filter(|w| pyval::truthy(w)) {
            extra_warnings.push(w.clone());
        }
        if let Some(Value::Array(ws)) = tmeta.get("index_warnings") {
            extra_warnings.extend(ws.iter().cloned());
        }
        let mut used = "tgrep".to_string();
        if rank == "sqlite-fts5" && !thits.is_empty() {
            let mut fts_ephemeral = false;
            if db_path.is_none() {
                match recall_index::find_generation(root, Some(&corpus_digest), None, false) {
                    None => {
                        match recall_index::build_ephemeral(&ephemeral_projection(&projection_pages, &corpus_digest)) {
                            Ok(p) => {
                                db_path = Some(p);
                                fts_ephemeral = true;
                                ephemeral = true;
                            }
                            Err(e) => return (fail(e.to_string()), 2),
                        }
                    }
                    Some(found) => {
                        db_path = Some(found.db.clone());
                        if let Some(g) = found.pointer.get("generation").filter(|g| pyval::truthy(g)) {
                            generation_id = g.clone();
                        }
                        legacy_used = found.legacy;
                    }
                }
            } else if pyval::truthy(&fts_generation) {
                generation_id = fts_generation;
            }
            let db = db_path.clone().unwrap_or_default();
            let weights = weights_of(policy);
            let ranked = recall_index::open_db(&db)
                .map_err(|e| e.to_string())
                .and_then(|conn| fts5::search(&conn, text, 0, weights.as_ref(), "AND", None));
            if fts_ephemeral {
                let _ = std::fs::remove_file(&db);
            }
            let ranked = match ranked {
                Ok(r) => r,
                Err(e) => return (fail(e), 2),
            };
            let order: HashMap<String, usize> = ranked
                .iter()
                .enumerate()
                .map(|(i, h)| (pyval::str_(&h["path"]), i))
                .collect();
            let score = |h: &Value| -> f64 {
                match h.get("score") {
                    Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
                    _ => 0.0,
                }
            };
            thits.sort_by(|a, b| {
                let pa = pyval::str_(&a["path"]);
                let pb = pyval::str_(&b["path"]);
                let oa = order.get(&pa).copied().unwrap_or(1_000_000_000);
                let ob = order.get(&pb).copied().unwrap_or(1_000_000_000);
                oa.cmp(&ob)
                    .then((-score(a)).partial_cmp(&-score(b)).unwrap_or(std::cmp::Ordering::Equal))
                    .then(pa.cmp(&pb))
            });
            used = "tgrep+sqlite-fts5".into();
        } else if rank == "scan" && !thits.is_empty() {
            let allowed: BTreeSet<String> = thits.iter().map(|h| pyval::str_(&h["path"])).collect();
            let subset: Vec<ProjectedPage> = pages.iter().filter(|p| allowed.contains(&p.path)).cloned().collect();
            thits = scan::search(&subset, text, 0);
            used = "tgrep+scan".into();
        }
        hits = thits;
        truncate(&mut hits, max_hits);
        engine_used = used;
    } else if rank == "sqlite-fts5" || coarse == "sqlite-fts5" {
        if db_path.is_none() {
            match recall_index::find_generation(root, Some(&corpus_digest), None, false) {
                None => match recall_index::build_ephemeral(&ephemeral_projection(&projection_pages, &corpus_digest)) {
                    Ok(p) => {
                        db_path = Some(p);
                        ephemeral = true;
                    }
                    Err(e) => return (fail(e.to_string()), 2),
                },
                Some(found) => {
                    db_path = Some(found.db.clone());
                    if let Some(g) = found.pointer.get("generation").filter(|g| pyval::truthy(g)) {
                        generation_id = g.clone();
                    }
                    legacy_used = found.legacy;
                }
            }
        }
        let db = db_path.clone().unwrap_or_default();
        let allowed: BTreeSet<String> = pages.iter().map(|p| p.page_id.clone()).collect();
        let weights = weights_of(policy);
        let result = recall_index::open_db(&db)
            .map_err(|e| e.to_string())
            .and_then(|conn| fts5::search_eligible(&conn, text, max_hits, weights.as_ref(), Some(&allowed)));
        if ephemeral {
            let _ = std::fs::remove_file(&db);
        }
        let (h, m) = match result {
            Ok(r) => r,
            Err(e) => return (fail(e), 2),
        };
        hits = h;
        match_mode = Some(m);
        truncate(&mut hits, max_hits);
        engine_used = "sqlite-fts5".into();
    } else {
        hits = scan::search(&pages, text, max_hits);
        engine_used = "scan".into();
    }

    let mut by_id: Vec<ProjectedPage> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for p in projection_pages
        .iter()
        .filter(|p| withhold.is_none_or(|w| !w(&p.meta)) && gate.allows(&p.path))
    {
        match index.get(&p.page_id) {
            Some(&i) => by_id[i] = p.clone(),
            None => {
                index.insert(p.page_id.clone(), by_id.len());
                by_id.push(p.clone());
            }
        }
    }
    hits.retain(|h| index.contains_key(&pyval::str_(&h["path"])));
    let retrieve_hops = block(policy, "retrieve")
        .and_then(|r| r.get("max_hops"))
        .filter(|v| pyval::truthy(v));
    let max_hops = match retrieve_hops {
        Some(v) => as_int(Some(v)),
        None => as_int(limits.get("max_hops")),
    };
    if max_hops > 0 {
        for page in by_id.iter_mut() {
            page.edges = gate.edges(page);
        }
    }
    let mut safe_hits: Vec<Value> = Vec::new();
    for mut hit in hits.into_iter() {
        let key = pyval::str_(&hit["path"]);
        let page = &by_id[index[&key]];
        let Some(obj) = hit.as_object_mut() else { continue };
        let edges = if max_hops > 0 {
            page.edges.clone()
        } else {
            gate.edges(page)
        };
        let rel: Vec<Value> = edges
            .iter()
            .take(5)
            .map(|e| json!({"path": e["target"], "kind": e["kind"]}))
            .collect();
        obj.insert("relates_to".into(), Value::Array(rel));
        for key in ["kva", "status", "work_id", "growth"] {
            if let Some(v) = page.meta.get(key)
                && !v.is_null()
                && v.as_str() != Some("")
            {
                obj.insert(key.into(), v.clone());
            }
        }
        if let Some(sn) = obj.get("snippet").cloned() {
            obj.insert("snippet".into(), cut_snippet(gate, page, &sn));
        }
        if gate.redact(obj) {
            safe_hits.push(hit);
        }
    }
    let hits = safe_hits;

    let mut neighbourhood_block = Value::Null;
    if max_hops > 0 {
        let seeds: Vec<String> = hits.iter().map(|h| pyval::str_(&h["path"])).collect();
        neighbourhood_block = neighbourhood(
            &by_id,
            &seeds,
            max_hops,
            as_int(limits.get("max_nodes")),
            as_int(limits.get("max_edges")),
            include_exits,
        );
        if let Some(Value::Array(nodes)) = neighbourhood_block.get_mut("nodes") {
            let taken = std::mem::take(nodes);
            for mut node in taken {
                if let Some(o) = node.as_object_mut()
                    && gate.redact(o)
                {
                    nodes.push(node);
                }
            }
        }
    }

    let mut recall = Obj::new();
    recall.insert("version".into(), json!(1));
    recall.insert("preset".into(), resolved.get("preset").cloned().unwrap_or(Value::Null));
    recall.insert(
        "provenance".into(),
        resolved.get("provenance").cloned().unwrap_or(Value::Null),
    );
    recall.insert(
        "drivers".into(),
        json!({"coarse": coarse, "rank": rank, "retrieve": retrieve_drv}),
    );
    recall.insert("generation".into(), generation_id);
    recall.insert("corpus_digest".into(), json!(corpus_digest));
    recall.insert("complete".into(), json!(complete));
    recall.insert("consistency".into(), json!("current-tree"));
    recall.insert("ephemeral".into(), json!(ephemeral));
    recall.insert("fast_path".into(), json!(fast_path));
    recall.insert("omitted".into(), Value::Array(omitted));
    recall.insert("limits".into(), policy.get("limits").cloned().unwrap_or(Value::Null));
    if let Some(r) = index_rebuilt {
        recall.insert("index_rebuilt".into(), json!(r));
    }
    if db_path.is_some()
        && !ephemeral
        && let Ok(Value::Object(d)) = index_location::describe(root, "fts5")
    {
        for (k, v) in d {
            recall.insert(k, v);
        }
    }

    let mut payload = Obj::new();
    payload.insert("ok".into(), json!(true));
    payload.insert("root".into(), json!(crate::core::paths::s(root)));
    payload.insert("query".into(), json!(query));
    payload.insert("engine_configured".into(), json!(engine_used));
    payload.insert("engine_used".into(), json!(engine_used));
    payload.insert("count".into(), json!(hits.len()));
    payload.insert("hits".into(), Value::Array(hits));
    payload.insert("neighbourhood".into(), neighbourhood_block);
    payload.insert("recall".into(), Value::Object(recall));
    if let Some(n) = index_note {
        payload.insert("driver_note".into(), json!(n));
    }
    if legacy_used && let Ok(w) = recall_index::legacy_warning(root) {
        extra_warnings.insert(0, w);
    }
    if !extra_warnings.is_empty() {
        payload.insert("warnings".into(), Value::Array(extra_warnings));
    }
    if let Some(m) = match_mode {
        payload.insert("match".into(), json!(m));
    }
    (payload, if complete { 0 } else { 1 })
}

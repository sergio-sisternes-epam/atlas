//! Port of `scripts/atlas_cli/core/retrieve.py`: Bounded Retrieve — page
//! evidence and directed graph neighbourhood.

use crate::core::projection::{ProjectedPage, normalise_target_value};
use crate::core::pyval::{self, strip};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

pub const EXIT_STATES: [&str; 3] = ["terminated", "deprecated", "superseded"];
pub const EXIT_FIELDS: [&str; 2] = ["kva", "status"];

/// `incoming[target] = [(source page_id, kind)]`.
pub type Incoming = HashMap<String, Vec<(String, String)>>;

pub fn is_exit_value(value: Option<&Value>) -> bool {
    let s = pyval::str_or_empty(value);
    EXIT_STATES.contains(&strip(&s).to_lowercase().as_str())
}

/// Exit-state rule: kva or status is terminated, deprecated or superseded.
pub fn is_exit_page(page: &ProjectedPage) -> bool {
    EXIT_FIELDS.iter().any(|k| is_exit_value(page.meta.get(*k)))
}

pub fn is_visible(page: &ProjectedPage, include_exits: bool) -> bool {
    if page.role == "log" {
        return false;
    }
    !(!include_exits && is_exit_page(page))
}

/// `edge.get("kind") or "related"` as text.
fn edge_kind(edge: &Value) -> String {
    match edge.get("kind") {
        Some(k) if pyval::truthy(k) => pyval::str_(k),
        _ => "related".into(),
    }
}

pub fn build_incoming(pages: &[ProjectedPage]) -> Incoming {
    let mut incoming: Incoming = HashMap::new();
    let ids: HashSet<&str> = pages.iter().map(|p| p.page_id.as_str()).collect();
    for page in pages {
        for edge in &page.edges {
            let target = normalise_target_value(edge.get("target"));
            if !ids.contains(target.as_str()) {
                continue;
            }
            incoming
                .entry(target)
                .or_default()
                .push((page.page_id.clone(), edge_kind(edge)));
        }
    }
    incoming
}

/// `(other, kind, outgoing|incoming)` steps from `page`: outgoing first, then
/// incoming. `direction` is `both`, `out` or `in`; empty/None `kinds` keeps all.
pub fn adjacent(
    page: &ProjectedPage,
    incoming: &Incoming,
    direction: &str,
    kinds: Option<&BTreeSet<String>>,
) -> Vec<(String, String, String)> {
    let mut steps = Vec::new();
    if direction == "both" || direction == "out" {
        for e in &page.edges {
            steps.push((
                normalise_target_value(e.get("target")),
                edge_kind(e),
                "outgoing".to_string(),
            ));
        }
    }
    if direction == "both" || direction == "in" {
        if let Some(rows) = incoming.get(&page.page_id) {
            for (src, kind) in rows {
                steps.push((src.clone(), kind.clone(), "incoming".to_string()));
            }
        }
    }
    if let Some(k) = kinds
        && !k.is_empty()
    {
        steps.retain(|s| k.contains(&s.1));
    }
    steps
}

pub fn neighbourhood(
    pages: &[ProjectedPage],
    seeds: &[String],
    max_hops: i64,
    max_nodes: i64,
    max_edges: i64,
    include_exits: bool,
) -> Value {
    let by_id: HashMap<&str, &ProjectedPage> = pages.iter().map(|p| (p.page_id.as_str(), p)).collect();
    let incoming = build_incoming(pages);
    let mut nodes: Map<String, Value> = Map::new();
    let mut edges: Vec<Value> = Vec::new();
    let mut truncated = false;
    let mut frontier: VecDeque<(String, i64)> = seeds
        .iter()
        .filter(|s| by_id.contains_key(s.as_str()))
        .map(|s| (s.clone(), 0))
        .collect();
    let mut seen: HashSet<String> = seeds.iter().cloned().collect();
    while let Some((current, hop)) = frontier.pop_front() {
        let Some(page) = by_id.get(current.as_str()).copied() else {
            continue;
        };
        if !is_visible(page, include_exits) {
            continue;
        }
        if !nodes.contains_key(&current) {
            if max_nodes != 0 && nodes.len() as i64 >= max_nodes {
                truncated = true;
                break;
            }
            nodes.insert(
                current.clone(),
                json!({
                    "path": page.path,
                    "title": page.title,
                    "type": pyval::str_or_empty(page.meta.get("type")),
                    "hop": hop,
                }),
            );
        }
        if hop >= max_hops {
            continue;
        }
        for (target, kind, direction) in adjacent(page, &incoming, "both", None) {
            if target.is_empty() || !by_id.contains_key(target.as_str()) {
                continue;
            }
            if max_edges != 0 && edges.len() as i64 >= max_edges {
                truncated = true;
                break;
            }
            let out = direction == "outgoing";
            edges.push(json!({
                "from": if out { &current } else { &target },
                "to": if out { &target } else { &current },
                "kind": kind,
                "direction": direction,
                "hop": hop + 1,
            }));
            if !seen.contains(&target) {
                seen.insert(target.clone());
                frontier.push_back((target, hop + 1));
            }
        }
        if truncated {
            break;
        }
    }
    json!({
        "nodes": nodes.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "edges": edges,
        "truncated": truncated,
        "max_hops": max_hops,
    })
}

/// UTF-8 prefix of at most `max_bytes` bytes (`decode(errors="ignore")`).
pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn evidence(page: &ProjectedPage, max_bytes: usize) -> Value {
    let mut body = page.body.as_str();
    let mut truncated = false;
    if max_bytes != 0 && body.len() > max_bytes {
        body = truncate_utf8(body, max_bytes);
        truncated = true;
    }
    json!({
        "path": page.path,
        "title": page.title,
        "type": pyval::str_or_empty(page.meta.get("type")),
        "body": body,
        "truncated": truncated,
        "relates_to": page.edges.iter().take(5).cloned().collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(id: &str, edges: &[(&str, &str)], meta: Value) -> ProjectedPage {
        ProjectedPage {
            page_id: id.into(),
            path: id.into(),
            role: "concept".into(),
            title: id.into(),
            meta: meta.as_object().cloned().unwrap_or_default(),
            edges: edges
                .iter()
                .map(|(t, k)| json!({"target": t, "kind": k, "direction": "outgoing"}))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn neighbourhood_bfs_and_caps() {
        let pages = vec![
            page("a.md", &[("./b.md", "parent"), ("zz.md", "x")], json!({})),
            page("b.md", &[("c.md", "")], json!({"type": "t"})),
            page("c.md", &[], json!({"status": " Deprecated "})),
        ];
        let n = neighbourhood(&pages, &["a.md".into()], 2, 0, 0, false);
        assert_eq!(n["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(
            n["edges"][0],
            json!({"from": "a.md", "to": "b.md", "kind": "parent", "direction": "outgoing", "hop": 1})
        );
        assert_eq!(n["edges"][1]["kind"], "related");
        let n = neighbourhood(&pages, &["a.md".into()], 2, 0, 1, true);
        assert_eq!(n["truncated"], true);
        let mut p = page("é.md", &[], json!({}));
        p.body = "aé".into();
        assert_eq!(evidence(&p, 2)["body"], "a");
    }
}

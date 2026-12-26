//! Port of `scripts/atlas_cli/core/provenance.py`: provenance edges
//! (`relates_to` kind `derived_from`) into raw envelopes and their selectors.

use crate::core::capabilities::finding;
use crate::core::paths::{rel, relative_to, resolve};
use crate::core::pyval;
use crate::core::raw::{
    DEFERRED, Envelope, HASH_RE, line_spans, load_yaml, read_envelope, representation_text, sha256_tag,
};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::path::Path;

type RangeGroup = (String, Vec<(i64, i64, usize)>);

pub type Obj = Map<String, Value>;

#[derive(Clone, Debug, PartialEq)]
pub struct SelectorError(pub String);

impl std::fmt::Display for SelectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn err<T>(msg: impl Into<String>) -> Result<T, SelectorError> {
    Err(SelectorError(msg.into()))
}

#[derive(Clone, Debug)]
pub struct RawEdge {
    pub page: String,
    /// 1-based over raw derived_from edges.
    pub ordinal: usize,
    /// Index in relates_to.
    pub index: usize,
    pub path: String,
    pub resolved: Option<String>,
    pub cross_store: bool,
    pub target_hash: Option<String>,
    /// The selector mapping; a non-mapping selector becomes `{"__invalid__": value}`.
    pub selector: Obj,
    pub raw_item: Obj,
}

/// Full YAML frontmatter of a Markdown page (nested selectors included).
pub fn page_meta(path: &Path) -> Obj {
    let Ok(bytes) = std::fs::read(path) else {
        return Obj::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    if !text.starts_with("---") {
        return Obj::new();
    }
    let Some(end) = text[3..].find("\n---").map(|i| i + 3) else {
        return Obj::new();
    };
    match load_yaml(&text[3..end]) {
        Ok(Some(Value::Object(m))) => m,
        _ => Obj::new(),
    }
}

fn clean_target(target: &str) -> String {
    pyval::strip(target).replace('\\', "/")
}

/// `local_targets(page_rel, target, markdown=)`: provenance tries the root
/// first; Markdown tries the page's directory first.
pub fn local_targets(page_rel: &str, target: &str, markdown: bool) -> Vec<String> {
    let mut t = pyval::strip(target).replace('\\', "/");
    while let Some(rest) = t.strip_prefix("./") {
        t = rest.to_string();
    }
    if t.starts_with('/') || t.is_empty() {
        return Vec::new();
    }
    let dir = match page_rel.rfind('/') {
        Some(i) => {
            let head = &page_rel[..=i];
            if head.chars().all(|c| c == '/') {
                head.to_string()
            } else {
                head.trim_end_matches('/').to_string()
            }
        }
        None => String::new(),
    };
    let local = if dir.is_empty() {
        t.clone()
    } else if dir.ends_with('/') {
        format!("{dir}{t}")
    } else {
        format!("{dir}/{t}")
    };
    if local == t {
        return vec![t];
    }
    if markdown { vec![local, t] } else { vec![t, local] }
}

pub fn resolve_target(root: &Path, page_rel: &str, target: &str) -> Option<String> {
    let root_r = resolve(root);
    for candidate in local_targets(page_rel, target, false) {
        let Some(r) = relative_to(&resolve(&root.join(&candidate)), &root_r) else {
            continue;
        };
        if root.join(&r).is_file() {
            return Some(r);
        }
    }
    None
}

pub fn raw_edges(root: &Path, page_rel: &str, meta: &Obj) -> Vec<RawEdge> {
    let Some(Value::Array(rels)) = meta.get("relates_to") else {
        return Vec::new();
    };
    let mut edges = Vec::new();
    let mut ordinal = 0;
    for (i, item) in rels.iter().enumerate() {
        let Value::Object(item) = item else { continue };
        let kind_v = item
            .get("kind")
            .filter(|v| pyval::truthy(v))
            .or_else(|| item.get("role").filter(|v| pyval::truthy(v)));
        let kind = pyval::strip(&kind_v.map(pyval::str_).unwrap_or_default()).to_string();
        let target = pyval::strip(&crate::core::raw::or_str(item.get("path"))).to_string();
        if kind != "derived_from" || !target.split('#').next().unwrap_or("").ends_with(".raw.md") {
            continue;
        }
        ordinal += 1;
        let cross = target.starts_with("atlas://") || target.contains("://");
        let mut resolved = if cross {
            None
        } else {
            resolve_target(root, page_rel, &target)
        };
        if resolved.is_none() && !cross && !clean_target(&target).starts_with('/') {
            let local = clean_target(&target);
            let root_r = resolve(root);
            let page_parent = root.join(page_rel).parent().map(Path::to_path_buf).unwrap_or_default();
            for candidate in [root.join(&local), page_parent.join(&local)] {
                let Some(old) = relative_to(&resolve(&candidate), &root_r) else {
                    continue;
                };
                if let Some(moved) = crate::core::redirects::resolve_path(root, &old)
                    && !moved.is_empty()
                    && resolve(&root.join(&moved)).starts_with(&root_r)
                    && root.join(&moved).is_file()
                {
                    resolved = Some(moved);
                    break;
                }
            }
        }
        let selector = match item.get("selector") {
            Some(Value::Object(s)) => s.clone(),
            None | Some(Value::Null) => Obj::new(),
            Some(other) => {
                let mut m = Obj::new();
                m.insert("__invalid__".into(), other.clone());
                m
            }
        };
        edges.push(RawEdge {
            page: page_rel.to_string(),
            ordinal,
            index: i,
            path: target,
            resolved,
            cross_store: cross,
            target_hash: item.get("target_hash").filter(|v| !v.is_null()).map(pyval::str_),
            selector,
            raw_item: item.clone(),
        });
    }
    edges
}

fn sel_int(sel: &Obj, key: &str) -> Result<Option<i64>, SelectorError> {
    let v = match sel.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(v) => v,
    };
    let Some(n) = crate::core::raw::is_int(Some(v)) else {
        return err(format!("selector.{key} must be an integer"));
    };
    if n < 1 {
        return err(format!("selector.{key} must be >= 1"));
    }
    Ok(Some(n))
}

/// Validated `(line_start, line_end)` for a selector over `text` (whole text when absent).
pub fn line_range(env: &Envelope, text: &[u8], sel: &Obj) -> Result<(i64, i64), SelectorError> {
    if sel.contains_key("__invalid__") {
        return err("selector must be a mapping");
    }
    let total = line_spans(text).len() as i64;
    let (mut ls, mut le) = (sel_int(sel, "line_start")?, sel_int(sel, "line_end")?);
    let (ps, pe) = (sel_int(sel, "page_start")?, sel_int(sel, "page_end")?);
    let any_range = ls.is_some() || le.is_some() || ps.is_some() || pe.is_some();
    let rep = sel.get("representation");
    if any_range {
        let rep_s = match rep {
            Some(Value::String(s)) if s == "verbatim" || s == "extracted" => s.as_str(),
            _ => return err("selector.representation (verbatim|extracted) is required with a range"),
        };
        let env_rep = env.representation();
        if rep_s != env_rep && !(rep_s == "extracted" && env_rep == "none") {
            return err(format!(
                "selector.representation {rep_s} != envelope representation {env_rep}"
            ));
        }
    }
    if ls.is_none() != le.is_none() {
        return err("selector needs both line_start and line_end");
    }
    if ps.is_none() != pe.is_none() {
        return err("selector needs both page_start and page_end");
    }
    if let (Some(s), Some(e)) = (ls, le) {
        if s > e {
            return err(format!("inverted line range {s}-{e}"));
        }
        if e > total {
            return err(format!("line_end {e} > line count {total}"));
        }
    }
    if let (Some(ps), Some(pe)) = (ps, pe) {
        if ps > pe {
            return err(format!("inverted page range {ps}-{pe}"));
        }
        let empty = Obj::new();
        let extraction = crate::core::raw::as_obj(env.meta.get("extraction")).unwrap_or(&empty);
        let page_map = match extraction.get("page_map") {
            Some(Value::Array(pm)) if !pm.is_empty() => pm,
            _ => return err("page selector requires extraction.page_map"),
        };
        let mut pages: std::collections::BTreeMap<i64, (i64, i64)> = std::collections::BTreeMap::new();
        for row in page_map {
            let Value::Object(row) = row else {
                return err("extraction.page_map rows must be mappings");
            };
            let vals: Vec<Option<i64>> = ["page", "line_start", "line_end"]
                .iter()
                .map(|k| crate::core::raw::is_int(row.get(*k)).filter(|n| *n >= 1))
                .collect();
            let (Some(page), Some(start), Some(end)) = (vals[0], vals[1], vals[2]) else {
                return err("extraction.page_map needs positive integer page, line_start and line_end");
            };
            if pages.contains_key(&page) || !(start <= end && end <= total) {
                return err("extraction.page_map needs unique pages and ordered, in-bounds line ranges");
            }
            pages.insert(page, (start, end));
        }
        let ranges: Vec<(i64, i64)> = pages.values().copied().collect();
        if ranges.windows(2).any(|w| w[0].1 > w[1].0) {
            return err("extraction.page_map line ranges must follow page order");
        }
        let max_page = *pages.keys().max().unwrap();
        if pe > max_page {
            return err(format!("page_end {pe} > page count {max_page}"));
        }
        if pages.keys().filter(|p| ps <= **p && **p <= pe).count() as i64 != pe - ps + 1 {
            return err("page range not covered by extraction.page_map");
        }
        let (lo, hi) = (pages[&ps].0, pages[&pe].1);
        match ls {
            None => {
                ls = Some(lo);
                le = Some(hi);
            }
            Some(s) if s < lo || le.unwrap_or(0) > hi => {
                return err(format!(
                    "line range {s}-{} lies outside pages {ps}-{pe} (lines {lo}-{hi})",
                    le.map(|x| x.to_string()).unwrap_or_else(|| "None".into())
                ));
            }
            _ => {}
        }
    }
    match ls {
        None => Ok(if total > 0 { (1, total) } else { (0, 0) }),
        Some(s) => Ok((s, le.filter(|x| *x != 0).unwrap_or(s))),
    }
}

pub fn selected_bytes(text: &[u8], start: i64, end: i64) -> Vec<u8> {
    if start == 0 {
        return Vec::new();
    }
    let spans = line_spans(text);
    let lo = ((start - 1).max(0) as usize).min(spans.len());
    let hi = (end.max(0) as usize).min(spans.len());
    if lo >= hi {
        return Vec::new();
    }
    spans[lo..hi].concat()
}

pub fn validate_selector(env: &Envelope, text: &[u8], sel: &Obj) -> Result<(i64, i64, Vec<u8>), SelectorError> {
    let (start, end) = line_range(env, text, sel)?;
    let chosen = selected_bytes(text, start, end);
    if let Some(heading) = sel.get("heading").filter(|h| !h.is_null()) {
        let ok = matches!(heading, Value::String(h) if contains(&chosen, h.as_bytes()));
        if !ok {
            return err(format!(
                "heading {} does not occur within the selected range",
                pyval::repr(heading)
            ));
        }
    }
    if let Some(qh) = sel.get("quote_hash").filter(|h| !h.is_null()) {
        let Value::String(qh) = qh else {
            return err("quote_hash must be sha256:<64 lowercase hex>");
        };
        if !HASH_RE.is_match(qh) {
            return err("quote_hash must be sha256:<64 lowercase hex>");
        }
        if sha256_tag(&chosen) != *qh {
            return err("quote_hash does not match the selected lines");
        }
    }
    Ok((start, end, chosen))
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || hay.windows(needle.len()).any(|w| w == needle)
}

/// `(critical, warnings, referenced envelope paths)` for every raw edge in the store.
pub fn check_store(
    root: &Path,
    pages: &[std::path::PathBuf],
    envelopes: &[(String, Envelope)],
    store_key: Option<&str>,
    verify_payloads: bool,
) -> (Vec<Obj>, Vec<Obj>, BTreeSet<String>) {
    let mut critical = Vec::new();
    let mut warnings = Vec::new();
    let mut referenced = BTreeSet::new();
    let root_r = resolve(root);
    for page in pages {
        let page_rel = relative_to(&resolve(page), &root_r).unwrap_or_else(|| rel(root, page));
        let meta = page_meta(page);
        if meta.is_empty() {
            continue;
        }
        let mut ranges: Vec<RangeGroup> = Vec::new();
        for edge in raw_edges(root, &page_rel, &meta) {
            let mut bad = |msg: &str| {
                critical.push(finding(
                    "SELECTOR-INVALID",
                    "critical",
                    &page_rel,
                    &format!("relates_to[{}] -> {}: {msg}", edge.index, edge.path),
                    store_key,
                    None,
                    Obj::new(),
                ));
            };
            if edge.cross_store {
                bad("cross-store raw edges are invalid in v0.15.0");
                continue;
            }
            let Some(resolved) = edge.resolved.clone() else {
                bad("target raw envelope does not exist in this store");
                continue;
            };
            referenced.insert(resolved.clone());
            let loaded;
            let env = match envelopes.iter().find(|(k, _)| *k == resolved) {
                Some((_, e)) => e,
                None => match read_envelope(root, &resolved) {
                    Ok(e) => {
                        loaded = e;
                        &loaded
                    }
                    Err(_) => {
                        bad("target envelope unreadable");
                        continue;
                    }
                },
            };
            if let Some(e) = &env.error {
                bad(&format!("target envelope invalid: {e}"));
                continue;
            }
            let th = edge.target_hash.clone().unwrap_or_default();
            if th.is_empty() {
                bad("target_hash is required");
                continue;
            }
            if th != env.content_hash() {
                bad("target_hash does not match the envelope content_hash");
                continue;
            }
            let sel = &edge.selector;
            if sel.is_empty() {
                continue;
            }
            let text = match representation_text(root, env, verify_payloads) {
                Ok(t) => t,
                Err(why) => {
                    if why.contains("not hydrated") || why.contains(DEFERRED) {
                        continue;
                    }
                    bad(&why);
                    continue;
                }
            };
            let (start, end) = match validate_selector(env, &text, sel) {
                Ok((s, e, _)) => (s, e),
                Err(e) => {
                    bad(&e.0);
                    continue;
                }
            };
            if sel.contains_key("line_start") || sel.contains_key("page_start") {
                match ranges.iter_mut().find(|(k, _)| *k == resolved) {
                    Some(slot) => slot.1.push((start, end, edge.index)),
                    None => ranges.push((resolved.clone(), vec![(start, end, edge.index)])),
                }
            }
        }
        for (target, mut spans) in ranges {
            spans.sort();
            for w in spans.windows(2) {
                let ((_, e1, i1), (s2, e2, i2)) = (w[0], w[1]);
                if s2 <= e1 {
                    warnings.push(finding(
                        "SELECTOR-OVERLAP",
                        "warning",
                        &page_rel,
                        &format!(
                            "relates_to[{i1}] and relates_to[{i2}] overlap on {target} (lines {s2}-{})",
                            e1.min(e2)
                        ),
                        store_key,
                        Some(false),
                        Obj::new(),
                    ));
                }
            }
        }
    }
    (critical, warnings, referenced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(rep: &str, extra: Value) -> Envelope {
        let mut e = Envelope::new("a.raw.md", Vec::new());
        e.meta.insert("representation".into(), json!(rep));
        if let Value::Object(m) = extra {
            e.meta.extend(m);
        }
        e
    }

    fn sel(v: Value) -> Obj {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn line_selectors() {
        let e = env("verbatim", json!({}));
        let text = b"a\nb\nc\n";
        assert_eq!(line_range(&e, text, &Obj::new()).unwrap(), (1, 3));
        assert_eq!(line_range(&e, b"", &Obj::new()).unwrap(), (0, 0));
        let s = sel(json!({"representation": "verbatim", "line_start": 2, "line_end": 3}));
        let (a, b, chosen) = validate_selector(&e, text, &s).unwrap();
        assert_eq!((a, b, chosen.as_slice()), (2, 3, &b"b\nc\n"[..]));
        let s = sel(json!({"line_start": 1, "line_end": 1}));
        assert_eq!(
            line_range(&e, text, &s).unwrap_err().0,
            "selector.representation (verbatim|extracted) is required with a range"
        );
        let s = sel(json!({"representation": "verbatim", "line_start": 3, "line_end": 2}));
        assert_eq!(line_range(&e, text, &s).unwrap_err().0, "inverted line range 3-2");
        let s = sel(json!({"representation": "verbatim", "line_start": true, "line_end": 2}));
        assert_eq!(
            line_range(&e, text, &s).unwrap_err().0,
            "selector.line_start must be an integer"
        );
        let s = sel(json!({"quote_hash": sha256_tag(b"a\nb\nc\n"), "heading": "b"}));
        assert!(validate_selector(&e, text, &s).is_ok());
        let s = sel(json!({"heading": "zz"}));
        assert_eq!(
            validate_selector(&e, text, &s).unwrap_err().0,
            "heading 'zz' does not occur within the selected range"
        );
    }

    #[test]
    fn page_selectors() {
        let e = env(
            "none",
            json!({"extraction": {"page_map": [
                {"page": 1, "line_start": 1, "line_end": 2},
                {"page": 2, "line_start": 3, "line_end": 3}
            ]}}),
        );
        let text = b"a\nb\nc\n";
        let s = sel(json!({"representation": "extracted", "page_start": 2, "page_end": 2}));
        assert_eq!(line_range(&e, text, &s).unwrap(), (3, 3));
        let s = sel(json!({"representation": "extracted", "page_start": 1, "page_end": 3}));
        assert_eq!(line_range(&e, text, &s).unwrap_err().0, "page_end 3 > page count 2");
        let s =
            sel(json!({"representation": "extracted", "page_start": 1, "page_end": 1, "line_start": 3, "line_end": 3}));
        assert_eq!(
            line_range(&e, text, &s).unwrap_err().0,
            "line range 3-3 lies outside pages 1-1 (lines 1-2)"
        );
    }
}

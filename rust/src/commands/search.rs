//! Port of `scripts/atlas_cli/commands/search.py` (`atlas recall run`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::core::drivers::nanograph::NanographDriver;
use crate::core::drivers::{fts5, scan};
use crate::core::eligibility;
use crate::core::engine_preference::{EnginePreference, effective_engine, ignored_notice, resolve_engine};
use crate::core::frontmatter::{PageError, is_raw_type, read_header, read_page};
use crate::core::index_location::{self, warning_text};
use crate::core::mesh_recall;
use crate::core::overlay::merge_overlays;
use crate::core::paths::{self, leading_symlink, note_skipped_symlink, rel, skipping_symlinks};
use crate::core::projection::{ProjectedPage, Projection, project_store};
use crate::core::pyval;
use crate::core::recall::run_recall;
use crate::core::recall_config::{default_weights, fts5_available, recall_enabled, schema_version};
use crate::core::recall_filters::{Filters, split_filters};
use crate::core::recall_gate::RecallGate;
use crate::core::recall_index;
use crate::core::schema::{load_schema, staging_dir_name};
use crate::out;
use crate::pyjson;

pub type Obj = Map<String, Value>;
pub type Withhold<'a> = &'a dyn Fn(&Obj) -> bool;
pub type Gate<'a> = &'a dyn Fn(&str) -> bool;

const EXIT_STATES: [&str; 3] = ["terminated", "deprecated", "superseded"];
const RELATES_CAP: usize = 5;

pub const AGENTIC_GUIDANCE: &str = "Agentic search pattern (grep mode):
  Protocol is path recall (B17 card). Engine is atlas recall run. Do not merge the names.
  1. Formal lookup: Enter card path=recall, load references/paths/recall.md, then run this command.
  2. Use these ranked hits as the candidate map — do not run unbounded whole-tree grep/rg/find.
  3. Select with traffic on the hit (type, kva, status, work_id). Exit states are not current guidance.
  4. Read 1–3 pages, including a spine or work hub when it ranks. Expand via frontmatter relates_to.
  5. At most one glossary-alias rewrite search (recall path step). Do not invent synonyms.
  6. Never treat staging/ as an answer source. Gap if nothing relevant.";

fn discipline() -> Value {
    json!({
        "path": "recall",
        "engine": "atlas recall run",
        "primary": "atlas recall run",
        "forbidden_primary": ["grep", "rg", "find"],
        "next": [
            "select by type/kva/status/work_id; prefer spine/work hub",
            "read 1-3 pages",
            "hop relates_to",
            "at most one glossary rewrite search",
        ],
    })
}

pub const PROFILE_ENGINE_ERROR: &str = "--engine cannot be used while this store's recall profile is enabled: the profile is authoritative for ranking. Pass --profile <name> to pick another profile for this request, or run `atlas recall disable` to use --engine. Engine preferences (ATLAS_RECALL_ENGINE, atlas-mesh.json recall.engine) are ignored on profile stores.";

static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s\x1c-\x1f]+").unwrap());

fn tokenise(q: &str) -> Vec<String> {
    scan::tokenise(q)
}

fn score_doc(text: &str, tokens: &[String]) -> (i64, Vec<String>) {
    let low = text.to_lowercase();
    let mut score = 0i64;
    let mut hit_terms = Vec::new();
    for t in tokens {
        let c = low.matches(t.as_str()).count() as i64;
        if c > 0 {
            score += c;
            hit_terms.push(t.clone());
        }
    }
    (score, hit_terms)
}

fn chars_slice(s: &str, start: usize, len: usize) -> String {
    s.chars().skip(start).take(len).collect()
}

fn snippet(text: &str, tokens: &[String]) -> String {
    snippet_with(text, tokens, None)
}

/// `_snippet(text, tokens, excerpt=)`: `excerpt(source, start, width)`
/// redacts before the window is cut (character offsets).
/// `excerpt(source, start, width)` (see [`RecallGate::excerpt`]).
type Excerpt<'a> = &'a dyn Fn(&str, usize, usize) -> String;

fn snippet_with(text: &str, tokens: &[String], excerpt: Option<Excerpt>) -> String {
    let width = 120;
    let cut = |source: &str, start: usize, size: usize| -> String {
        match excerpt {
            Some(f) => f(source, start, size),
            None => chars_slice(source, start, size),
        }
    };
    let low = text.to_lowercase();
    let mut pos: Option<usize> = None;
    for t in tokens {
        if let Some(b) = low.find(t.as_str()) {
            pos = Some(low[..b].chars().count());
            break;
        }
    }
    match pos {
        None => {
            let collapsed = WS.replace_all(text, " ");
            pyval::strip(&cut(&collapsed, 0, width)).to_string()
        }
        Some(p) => {
            let start = p.saturating_sub(40);
            let frag = cut(text, start, width);
            pyval::strip(&WS.replace_all(&frag, " ")).to_string()
        }
    }
}

fn meta_text(meta: &Obj, key: &str) -> String {
    pyval::strip(&pyval::str_or_empty(meta.get(key))).to_string()
}

fn is_exit_state(s: &str) -> bool {
    EXIT_STATES.contains(&s.to_lowercase().as_str())
}

fn is_exit(meta: &Obj) -> bool {
    ["kva", "status"].iter().any(|k| is_exit_state(&meta_text(meta, k)))
}

fn relates_preview(meta: &Obj, page: &str, gate: &RecallGate) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(Value::Array(raw)) = meta.get("relates_to") else {
        return out;
    };
    for item in raw {
        let Some(item) = item.as_object() else { continue };
        let target = pyval::strip(&pyval::str_or_empty(item.get("path"))).to_string();
        let path = gate.target(page, &target, false);
        let kind = pyval::strip(&pyval::str_or_empty(item.get("kind"))).to_string();
        let Some(path) = path.filter(|p| !p.is_empty()) else {
            continue;
        };
        if gate.unsafe_str(page, &kind) {
            continue;
        }
        let mut edge = Obj::new();
        edge.insert("path".into(), json!(path));
        if !kind.is_empty() {
            edge.insert("kind".into(), json!(kind));
        }
        out.push(Value::Object(edge));
        if out.len() >= RELATES_CAP {
            break;
        }
    }
    out
}

fn present<'a>(meta: &'a Obj, key: &str) -> Option<&'a Value> {
    match meta.get(key)? {
        Value::Null => None,
        Value::String(s) if pyval::strip(s).is_empty() => None,
        v => Some(v),
    }
}

fn add_signals(hit: &mut Obj, meta: &Obj) {
    for key in ["kva", "status", "work_id", "growth"] {
        if let Some(v) = present(meta, key) {
            hit.insert(key.into(), v.clone());
        }
    }
}

/// A resolved `path:` constraint.
#[derive(Clone, Debug)]
enum Prefix {
    None,
    /// Mesh `path:` crossed a symlink: no hits for this member.
    Invalid,
    Path(PathBuf),
}

fn path_constraint(root: &Path, raw: Option<&str>) -> (Prefix, Option<String>) {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return (Prefix::None, None);
    };
    let candidate = Path::new(raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(raw)
    };
    if skipping_symlinks()
        && let Some(link) = leading_symlink(&joined)
    {
        note_skipped_symlink(&link, "path filter");
        return (
            Prefix::Invalid,
            Some(format!("path: is a symlink; mesh scope does not follow it ({raw})")),
        );
    }
    let resolved = paths::resolve(&joined);
    if !resolved.starts_with(paths::resolve(root)) {
        return (
            Prefix::None,
            Some(format!("path: escapes --root ({raw}); constraint skipped")),
        );
    }
    (Prefix::Path(resolved), None)
}

fn under_prefix(page: &Path, prefix: &Prefix) -> bool {
    match prefix {
        Prefix::Invalid => false,
        Prefix::None => true,
        Prefix::Path(p) => paths::resolve(page).starts_with(p),
    }
}

fn mesh_symlink_path(root: &Path, query: &str) -> bool {
    if !skipping_symlinks() {
        return false;
    }
    let (filters, _) = split_filters(query);
    let Some(raw) = filters.get("path").filter(|r| !r.is_empty()) else {
        return false;
    };
    let candidate = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        root.join(raw)
    };
    leading_symlink(&candidate).is_some()
}

fn asked_exit(filters: &Filters) -> bool {
    is_exit_state(filters.get("kva").unwrap_or_default()) || is_exit_state(filters.get("status").unwrap_or_default())
}

#[allow(clippy::too_many_arguments)]
fn grep_search(
    root: &Path,
    query: &str,
    staging_dir: &str,
    limit: i64,
    include_exits: bool,
    page_schema_version: &str,
    withhold: Option<Withhold>,
    gate: &RecallGate,
) -> (Vec<Value>, Vec<String>) {
    let mut warnings: Vec<String> = Vec::new();
    let (filters, rest) = split_filters(query);
    let tokens = tokenise(&rest);
    let filter_only = !filters.is_empty() && tokens.is_empty();
    if tokens.is_empty() && filters.is_empty() {
        return (Vec::new(), warnings);
    }
    let (prefix, path_warn) = path_constraint(root, filters.get("path"));
    if let Some(w) = path_warn {
        warnings.push(w);
    }
    match &prefix {
        Prefix::Invalid => return (Vec::new(), warnings),
        Prefix::Path(p) if !p.exists() => return (Vec::new(), warnings),
        _ => {}
    }

    let mut results: Vec<(i64, String, Obj)> = Vec::new();
    let mut page_paths: Vec<PathBuf> = Vec::new();
    for path in paths::iter_concept_md(root, staging_dir) {
        if path.file_name().is_some_and(|n| n == "log.md") || !gate.allows(&rel(root, &path)) {
            continue;
        }
        if !matches!(prefix, Prefix::None) && !under_prefix(&path, &prefix) {
            continue;
        }
        if let Some(w) = withhold {
            let header = match read_header(&path, page_schema_version) {
                Ok(h) => h,
                Err(_) => {
                    warnings.push(format!("frontmatter: {}: cannot classify", rel(root, &path)));
                    continue;
                }
            };
            if is_raw_type(&header) || w(&header) {
                continue;
            }
        }
        page_paths.push(path);
    }

    // Explicit files only. An empty list would make rg search cwd or stdin.
    if !page_paths.is_empty() && tokens.len() == 1 && crate::util::which("rg").is_some() {
        let mut cmd = Command::new("rg");
        cmd.args(["--no-config", "-l", "-0", "-i", "--"])
            .arg(&tokens[0])
            .args(&page_paths);
        if let Ok(out) = crate::core::gitcmd::run_capture(&mut cmd, None, Some(Duration::from_secs(30)), false)
            && out.code == 0
            && let Ok(stdout) = String::from_utf8(out.stdout.clone())
        {
            let matches: BTreeSet<&str> = stdout.split('\0').collect();
            page_paths.retain(|p| matches.contains(paths::s(p).as_str()));
        }
    }

    for path in &page_paths {
        let (meta, body) = match read_page(path, page_schema_version) {
            Ok(r) => r,
            Err(PageError::Os(_)) => continue,
            Err(e) => {
                if warnings.iter().filter(|w| w.starts_with("frontmatter:")).count() < 8 {
                    warnings.push(format!("frontmatter: {}: {e}", rel(root, path)));
                }
                continue;
            }
        };
        if let Some(w) = withhold
            && w(&meta)
        {
            continue;
        }
        if ["type", "kva", "status", "work_id"]
            .iter()
            .any(|k| filters.has(k) && meta_text(&meta, k) != filters.get(k).unwrap_or_default())
        {
            continue;
        }
        if !include_exits && !asked_exit(&filters) && is_exit(&meta) {
            continue;
        }
        let title = pyval::str_or_empty(meta.get("title"));
        let desc = pyval::str_or_empty(meta.get("description"));
        let mut parts = [0i64; 4];
        let mut hit_terms: Vec<String> = Vec::new();
        let score = if filter_only {
            1
        } else {
            let blob = format!("{title}\n{desc}\n{body}");
            let (mut score, terms) = score_doc(&blob, &tokens);
            hit_terms = terms;
            parts[0] = score;
            let tl = title.to_lowercase();
            let dl = desc.to_lowercase();
            for t in &tokens {
                if tl.contains(t.as_str()) {
                    score += 5;
                    parts[1] += 5;
                }
                if dl.contains(t.as_str()) {
                    score += 2;
                    parts[2] += 2;
                }
            }
            let fm_work = meta_text(&meta, "work_id").to_lowercase();
            if !fm_work.is_empty() && tokens.contains(&fm_work) {
                score += 8;
                parts[3] = 8;
            }
            if score <= 0 {
                continue;
            }
            score
        };
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let snip_tokens = if tokens.is_empty() {
            vec![filters.first_value().unwrap_or_default().to_string()]
        } else {
            tokens.clone()
        };
        let r = rel(root, path);
        let mut hit = Obj::new();
        hit.insert("path".into(), json!(r));
        hit.insert("score".into(), json!(score));
        hit.insert(
            "score_parts".into(),
            json!({"terms": parts[0], "title": parts[1], "description": parts[2], "work_id": parts[3]}),
        );
        hit.insert(
            "title".into(),
            json!(if title.is_empty() { stem } else { title.clone() }),
        );
        hit.insert("type".into(), json!(pyval::str_or_empty(meta.get("type"))));
        hit.insert("terms".into(), json!(hit_terms));
        let page = r.clone();
        let excerpt = |source: &str, start: usize, size: usize| gate.excerpt(&page, source, start, size);
        hit.insert(
            "snippet".into(),
            json!(snippet_with(&body, &snip_tokens, Some(&excerpt))),
        );
        hit.insert("relates_to".into(), Value::Array(relates_preview(&meta, &r, gate)));
        add_signals(&mut hit, &meta);
        if gate.redact(&mut hit) {
            results.push((score, r, hit));
        }
    }
    if filter_only {
        results.sort_by(|a, b| a.1.cmp(&b.1));
    } else {
        results.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    }
    let end = scan::py_slice_end(results.len(), limit);
    (
        results
            .into_iter()
            .take(end)
            .map(|(_, _, h)| Value::Object(h))
            .collect(),
        warnings,
    )
}

fn bm25_eligible(
    root: &Path,
    page: &ProjectedPage,
    filters: &Filters,
    prefix: &Prefix,
    include_exits: bool,
    withhold: Option<Withhold>,
    gate: &RecallGate,
) -> bool {
    if matches!(prefix, Prefix::Invalid) {
        return false;
    }
    if !gate.allows(&page.path) {
        return false;
    }
    if page.role == "log" {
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
    if !include_exits && !asked_exit(filters) && is_exit(meta) {
        return false;
    }
    if !matches!(prefix, Prefix::None) && !under_prefix(&root.join(&page.path), prefix) {
        return false;
    }
    true
}

fn fts5_rank(
    db: &Path,
    text: &str,
    eligible: &BTreeSet<String>,
    limit: i64,
) -> Result<(Vec<Value>, &'static str), String> {
    let conn = recall_index::open_db(db).map_err(|e| e.to_string())?;
    let w = default_weights();
    fts5::search_eligible(&conn, text, limit, Some(&w), Some(eligible))
}

fn enrich_hits(ranked: Vec<Value>, pages: &[ProjectedPage], text: &str, gate: &RecallGate) -> Vec<Value> {
    let tokens = tokenise(text);
    let by_id: std::collections::HashMap<&str, &ProjectedPage> =
        pages.iter().map(|p| (p.page_id.as_str(), p)).collect();
    let mut hits = Vec::new();
    for mut h in ranked {
        let key = pyval::str_(&h["path"]);
        let Some(page) = by_id.get(key.as_str()).copied() else {
            continue;
        };
        if !gate.allows(&page.path) {
            continue;
        }
        let Some(obj) = h.as_object_mut() else { continue };
        let title = if page.title.is_empty() {
            Path::new(&page.path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            page.title.clone()
        };
        obj.insert("title".into(), json!(title));
        let excerpt = |source: &str, start: usize, size: usize| gate.excerpt(&page.path, source, start, size);
        obj.insert(
            "snippet".into(),
            json!(snippet_with(&page.body, &tokens, Some(&excerpt))),
        );
        obj.insert(
            "relates_to".into(),
            Value::Array(relates_preview(&page.meta, &page.path, gate)),
        );
        add_signals(obj, &page.meta);
        if gate.redact(obj) {
            hits.push(h);
        }
    }
    hits
}

fn ranked_slice(ranked: Vec<Value>, limit: i64) -> Vec<Value> {
    if limit != 0 {
        let end = scan::py_slice_end(ranked.len(), limit);
        ranked.into_iter().take(end).collect()
    } else {
        ranked
    }
}

type EngineResult = (Option<Vec<Value>>, Vec<String>, Obj);

#[allow(clippy::too_many_arguments)]
fn bm25_search(
    root: &Path,
    schema: Option<&Obj>,
    query: &str,
    limit: i64,
    include_exits: bool,
    persist: bool,
    withhold: Option<Withhold>,
    gate: &RecallGate,
) -> EngineResult {
    let mut warnings: Vec<String> = Vec::new();
    if !fts5_available() {
        warnings
            .push("BM25 needs SQLite FTS5, which this Python's sqlite3 lacks; falling back to grep-mode search".into());
        return (None, warnings, Obj::new());
    }
    let (filters, rest) = split_filters(query);
    let (prefix, path_warn) = path_constraint(root, filters.get("path"));
    if let Some(w) = path_warn {
        warnings.push(w);
    }
    let early = || {
        let mut m = Obj::new();
        m.insert("ephemeral".into(), json!(false));
        m.insert("fast_path".into(), json!(false));
        m.insert("match".into(), json!("all"));
        m
    };
    match &prefix {
        Prefix::Invalid => return (Some(Vec::new()), warnings, early()),
        Prefix::Path(p) if !p.exists() => return (Some(Vec::new()), warnings, early()),
        _ => {}
    }

    let mut pages: Option<Vec<ProjectedPage>> = None;
    let mut db_path: Option<PathBuf> = None;
    let mut ephemeral = false;
    let mut legacy = false;
    let mut generation: Value = Value::Null;
    let mut rebuilt = false;
    let mut note: Option<String> = None;
    let mut guard_warnings: Vec<Value> = Vec::new();
    if persist {
        let attempt = recall_index::ensure_fresh(root, schema, None, true, None, true, false).and_then(|fresh| {
            let p = recall_index::pages_from_db(&fresh.generation.db)?;
            Ok((fresh, p))
        });
        match attempt {
            Ok((fresh, p)) => {
                pages = Some(p);
                db_path = Some(fresh.generation.db.clone());
                legacy = fresh.generation.legacy;
                generation = fresh
                    .generation
                    .pointer
                    .get("generation")
                    .cloned()
                    .unwrap_or(Value::Null);
                rebuilt = fresh.rebuilt;
                guard_warnings = fresh
                    .warnings
                    .iter()
                    .filter(|w| w.get("level") == Some(&json!("warning")) && pyval::truthy_opt(w.get("code")))
                    .cloned()
                    .collect();
            }
            Err(recall_index::IndexError::Projection(e)) => {
                warnings.push(format!(
                    "BM25 projection failed ({e}); falling back to grep-mode search"
                ));
                return (None, warnings, Obj::new());
            }
            Err(e) => {
                note = Some(format!("index not written ({e}); used a temporary index"));
            }
        }
    } else if let Some(fast_gen) = recall_index::find_generation(root, None, schema, true)
        && let Ok(p) = recall_index::pages_from_db(&fast_gen.db)
    {
        pages = Some(p);
        db_path = Some(fast_gen.db.clone());
        legacy = fast_gen.legacy;
        generation = fast_gen.pointer.get("generation").cloned().unwrap_or(Value::Null);
    }
    let pages: Vec<ProjectedPage> = match pages {
        Some(p) => p,
        None => {
            let projection = match project_store(root, schema, false) {
                Ok(p) => p,
                Err(e) => {
                    warnings.push(format!(
                        "BM25 projection failed ({e}); falling back to grep-mode search"
                    ));
                    return (None, warnings, Obj::new());
                }
            };
            match recall_index::build_ephemeral(&projection) {
                Ok(p) => db_path = Some(p),
                Err(e) => {
                    warnings.push(format!("BM25 query failed ({e}); falling back to grep-mode search"));
                    return (None, warnings, Obj::new());
                }
            }
            ephemeral = true;
            projection.pages
        }
    };

    let eligible: BTreeSet<String> = pages
        .iter()
        .filter(|p| bm25_eligible(root, p, &filters, &prefix, include_exits, withhold, gate))
        .map(|p| p.page_id.clone())
        .collect();
    let mut db = db_path.clone().unwrap_or_default();
    let mut result = fts5_rank(&db, &rest, &eligible, limit);
    if result.is_err() && !ephemeral {
        let projection = Projection {
            root: String::new(),
            schema_version: String::new(),
            corpus_digest: String::new(),
            cheap_fingerprint: String::new(),
            complete: true,
            omitted: Vec::new(),
            pages: pages.clone(),
        };
        match recall_index::build_ephemeral(&projection) {
            Ok(p) => {
                db = p;
                ephemeral = true;
                legacy = false;
                result = fts5_rank(&db, &rest, &eligible, limit);
            }
            Err(e) => result = Err(e.to_string()),
        }
    }
    if ephemeral {
        let _ = std::fs::remove_file(&db);
    }
    let (ranked, match_mode) = match result {
        Ok(r) => r,
        Err(e) => {
            warnings.push(format!("BM25 query failed ({e}); falling back to grep-mode search"));
            return (None, warnings, Obj::new());
        }
    };

    let hits = enrich_hits(ranked_slice(ranked, limit), &pages, &rest, gate);
    let mut meta_out = Obj::new();
    meta_out.insert("ephemeral".into(), json!(ephemeral));
    meta_out.insert("fast_path".into(), json!(!ephemeral));
    meta_out.insert("match".into(), json!(match_mode));
    if let Some(n) = note {
        meta_out.insert("note".into(), json!(n));
    }
    if !ephemeral {
        if let Ok(Value::Object(d)) = index_location::describe(root, "fts5") {
            meta_out.extend(d);
        }
        meta_out.insert("generation".into(), generation);
        if persist {
            meta_out.insert("index_rebuilt".into(), json!(rebuilt));
        }
        if legacy && let Ok(w) = recall_index::legacy_warning(root) {
            meta_out.insert("legacy_warning".into(), w);
        }
    }
    if !guard_warnings.is_empty() {
        meta_out.insert("index_warnings".into(), Value::Array(guard_warnings));
    }
    (Some(hits), warnings, meta_out)
}

fn nanograph_search(
    root: &Path,
    query: &str,
    limit: i64,
    include_exits: bool,
    withhold: Option<Withhold>,
    gate: &RecallGate,
) -> EngineResult {
    let mut driver = NanographDriver::new();
    let det = driver.detect();
    if !det.available {
        let mut m = Obj::new();
        m.insert("unavailable".into(), json!(det.reason));
        return (None, Vec::new(), m);
    }
    let mut warnings = Vec::new();
    let (filters, rest) = split_filters(query);
    let (prefix, path_warn) = path_constraint(root, filters.get("path"));
    if let Some(w) = path_warn {
        warnings.push(w);
    }
    let no_index = || {
        let mut m = Obj::new();
        m.insert("index".into(), Value::Null);
        m
    };
    if matches!(prefix, Prefix::Invalid) {
        return (Some(Vec::new()), warnings, no_index());
    }
    let failed = |e: String| {
        let mut m = Obj::new();
        m.insert("error".into(), json!(e));
        (None, Vec::new(), m)
    };
    if let Prefix::Path(p) = &prefix
        && !p.exists()
    {
        return (Some(Vec::new()), warnings, no_index());
    }
    let predicate = |p: &ProjectedPage| bm25_eligible(root, p, &filters, &prefix, include_exits, withhold, gate);
    let source = match crate::core::engine_preference::nanograph_source(root, Some(&predicate)) {
        Ok(s) => s,
        Err(e) => return failed(e),
    };
    if source.pages.is_empty() {
        return (Some(Vec::new()), warnings, no_index());
    }
    let eligible: BTreeSet<String> = source.pages.iter().map(|p| p.page_id.clone()).collect();
    let ranked = match driver.bm25_search(root, &rest, 0, Some(&source)) {
        Ok(r) => r,
        Err(e) => return failed(e.to_string()),
    };
    let ranked: Vec<Value> = ranked
        .into_iter()
        .filter(|h| eligible.contains(&pyval::str_(&h["path"])))
        .collect();
    let hits = enrich_hits(ranked_slice(ranked, limit), &source.pages, &rest, gate);
    let mut m = Obj::new();
    m.insert(
        "index".into(),
        driver.last_index.clone().map(Value::Object).unwrap_or(Value::Null),
    );
    (Some(hits), warnings, m)
}

fn print_json(v: &Obj, indent: bool) {
    let v = Value::Object(v.clone());
    let text = if indent {
        pyjson::dumps_with(&v, &pyjson::Opts::indent(2))
    } else {
        pyjson::dumps(&v)
    };
    out::println(&text);
}

fn fail(as_json: bool, payload: &Obj) -> i32 {
    if as_json {
        print_json(payload, true);
    } else {
        out::println(&pyval::str_or_empty(payload.get("error")));
    }
    2
}

fn engine_of(mode: &str) -> &str {
    match mode {
        "nanograph" => "nanograph",
        "sqlite-fts5" => "bm25",
        "grep" => "grep",
        other => other,
    }
}

fn driver_note(steps: &[(String, String, String)], used: &str) -> Option<String> {
    if steps.is_empty() {
        return None;
    }
    let parts: Vec<String> = steps
        .iter()
        .enumerate()
        .map(|(i, (eng, kind, reason))| {
            let prefix = if i == 0 { "preferred engine " } else { "" };
            format!("{prefix}{eng} {kind}: {reason}")
        })
        .collect();
    Some(format!("{}; used {used}", parts.join("; ")))
}

/// One store's `recall run` result before printing.
#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub render: &'static str,
    pub payload: Obj,
    pub code: i32,
    pub root: PathBuf,
    pub query: String,
    pub all_warnings: Vec<String>,
    pub index_warnings: Vec<Value>,
    pub source: String,
    pub path_rejected: bool,
}

impl SearchOutcome {
    fn simple(render: &'static str, payload: Obj, code: i32, root: &Path, query: &str) -> Self {
        SearchOutcome {
            render,
            payload,
            code,
            root: root.to_path_buf(),
            query: query.to_string(),
            all_warnings: Vec::new(),
            index_warnings: Vec::new(),
            source: String::new(),
            path_rejected: false,
        }
    }
}

fn err_payload(error: &str, root: &Path, query: &str) -> Obj {
    let mut p = Obj::new();
    p.insert("ok".into(), json!(false));
    p.insert("error".into(), json!(error));
    p.insert("root".into(), json!(paths::s(root)));
    p.insert("query".into(), json!(query));
    p
}

/// `recall run` CLI entry: store scope is `run`; mesh scope federates.
pub fn run_scoped(m: &Matches) -> i32 {
    let root = m.str("root");
    let query = m.str("query").unwrap_or_default();
    let limit = m.int("limit").unwrap_or(10);
    let as_json = m.json();
    let engine = m.str("engine");
    let include_exits = m.flag("include_exits");
    let include_archived = m.flag("include_archived");
    let profile = m.str("profile");
    let allow_partial = m.flag("allow_partial");
    let scope = m.str("scope");
    let rrf_k = m.str("rrf_k");
    let fleet_policy = m.str("fleet_policy");
    let r = paths::store_root(root.as_deref());
    let settings = match mesh_recall::resolve_settings(&r, scope.as_deref(), rrf_k.as_deref()) {
        Ok(s) => s,
        Err(e) => return fail(as_json, &err_payload(&e.0, &r, &query)),
    };
    if settings.scope != "mesh" {
        let outcome = search(
            &r,
            &query,
            limit,
            engine.as_deref(),
            include_exits,
            profile.as_deref(),
            allow_partial,
            None,
            include_archived,
            fleet_policy.as_deref(),
        );
        return render(&outcome, as_json);
    }
    if profile.as_deref().is_some_and(|p| !p.is_empty()) {
        return fail(as_json, &err_payload(mesh_recall::PROFILE_ERROR, &r, &query));
    }
    if allow_partial {
        return fail(as_json, &err_payload(mesh_recall::PARTIAL_ERROR, &r, &query));
    }
    if limit < 0 {
        return fail(as_json, &err_payload(mesh_recall::LIMIT_ERROR, &r, &query));
    }
    let (payload, code) = match mesh_recall::federate(
        &settings,
        &query,
        limit,
        engine.as_deref().filter(|e| !e.is_empty()),
        include_exits,
        None,
        include_archived,
        fleet_policy.as_deref(),
    ) {
        Ok(r) => r,
        Err(e) => return fail(as_json, &err_payload(&e.0, &r, &query)),
    };
    if as_json {
        print_json(&payload, true);
    } else {
        for line in mesh_recall::render_text(&payload) {
            out::println(&line);
        }
    }
    code
}

/// Run one store's recall without printing.
#[allow(clippy::too_many_arguments)]
pub fn search(
    r: &Path,
    query: &str,
    limit: i64,
    engine_override: Option<&str>,
    include_exits: bool,
    profile: Option<&str>,
    allow_partial: bool,
    withhold: Option<Withhold>,
    include_archived: bool,
    fleet_policy: Option<&str>,
) -> SearchOutcome {
    let engine_override = engine_override.filter(|e| !e.is_empty());
    let profile = profile.filter(|p| !p.is_empty());
    let schema = match load_schema(r) {
        Ok(s) => s,
        Err(error) => {
            let mut p = Obj::new();
            p.insert("ok".into(), json!(false));
            p.insert("code".into(), json!("eligibility_unavailable"));
            p.insert(
                "error".into(),
                json!(format!("eligibility could not be established: {error}")),
            );
            p.insert("root".into(), json!(paths::s(r)));
            p.insert("query".into(), json!(query));
            return SearchOutcome::simple("fail", p, 2, r, query);
        }
    };
    let (merged, crit, _) = merge_overlays(&schema, r);
    if !crit.is_empty() {
        let msg = crit
            .iter()
            .map(|i| pyval::str_or_empty(i.get("msg")))
            .collect::<Vec<_>>()
            .join("; ");
        return SearchOutcome::simple("critical", err_payload(&msg, r, query), 2, r, query);
    }
    let effective = Some(merged);
    let schema = Some(schema);
    // Fail closed: recall never searches an unfiltered corpus (cli-contracts 2.5).
    let mut omitted: Option<Vec<Obj>> = allow_partial.then(Vec::new);
    let mut known: BTreeSet<String> = BTreeSet::new();
    let (manifest, eligibility_source) = match eligibility::for_recall_with(
        r,
        effective.as_ref(),
        fleet_policy.filter(|f| !f.is_empty()),
        omitted.as_mut(),
        Some(&mut known),
    ) {
        Ok(x) => x,
        Err(e) => {
            let mut p = Obj::new();
            p.insert("ok".into(), json!(false));
            p.insert(
                "error".into(),
                json!(format!("eligibility could not be established: {}", e.0)),
            );
            p.insert("code".into(), json!("eligibility_unavailable"));
            p.insert("root".into(), json!(paths::s(r)));
            p.insert("query".into(), json!(query));
            return SearchOutcome::simple("fail", p, 2, r, query);
        }
    };
    let (filters, _) = split_filters(query);
    let asked = ["kva", "status"]
        .iter()
        .any(|k| is_exit_state(filters.get(k).unwrap_or_default()));
    let (allowed_set, historical_set) = eligibility::allowed_paths(&manifest, include_archived, include_exits || asked);
    let gate = RecallGate::new(r, allowed_set, known);

    let eligibility_block = json!({
        "mode": if include_archived { "historical" } else { "default" },
        "manifest_digest": manifest.get("digest").cloned().unwrap_or(Value::Null),
        "source": eligibility_source,
        "excluded_counts": manifest.get("excluded_counts").cloned().unwrap_or(Value::Null),
    });
    let mark = |hits: Option<&mut Value>| {
        if let Some(Value::Array(hs)) = hits {
            for h in hs.iter_mut() {
                let p = h.get("path").and_then(Value::as_str).map(str::to_string);
                if let (Some(p), Some(o)) = (p, h.as_object_mut())
                    && historical_set.contains(&p)
                {
                    o.insert("historical".into(), json!(true));
                }
            }
        }
    };
    if engine_override.is_some() && profile.is_some() {
        return SearchOutcome::simple(
            "fail",
            err_payload("conflicting flags: --engine and --profile", r, query),
            2,
            r,
            query,
        );
    }
    let pref: EnginePreference = match resolve_engine(r, engine_override, schema.as_ref()) {
        Ok(p) => p,
        Err(e) => return SearchOutcome::simple("fail", err_payload(&e.0, r, query), 2, r, query),
    };
    if engine_override.is_some() && recall_enabled(effective.as_ref()) {
        return SearchOutcome::simple("fail", err_payload(PROFILE_ENGINE_ERROR, r, query), 2, r, query);
    }
    let use_smr = profile.is_some() || recall_enabled(effective.as_ref());
    if use_smr {
        let (mut payload, code) = run_recall(
            r,
            query,
            profile,
            allow_partial,
            include_exits,
            Some(limit),
            withhold,
            Some(&gate),
            omitted,
        );
        if !pyval::truthy_opt(payload.get("legacy")) {
            if pyval::truthy_opt(payload.get("ok")) {
                mark(payload.get_mut("hits"));
                payload.insert("eligibility".into(), eligibility_block.clone());
                payload.insert("engine_requested".into(), json!(pref.requested));
                payload.insert("engine_source".into(), json!(pref.source));
                let preset = payload
                    .get("recall")
                    .and_then(|r| r.get("preset"))
                    .cloned()
                    .unwrap_or(Value::Null);
                if pref.is_preference() && pref.requested != "bm25" {
                    let notice = ignored_notice(&pyval::str_(&preset), &pref);
                    match payload.get_mut("info") {
                        Some(Value::Array(a)) => a.push(notice),
                        _ => {
                            payload.insert("info".into(), json!([notice]));
                        }
                    }
                }
            }
            return SearchOutcome::simple("smr", payload, code, r, query);
        }
    }
    if allow_partial && !use_smr {
        let mut p = Obj::new();
        p.insert("ok".into(), json!(false));
        p.insert("error".into(), json!("--allow-partial requires SCHEMA 2.0 recall"));
        p.insert("root".into(), json!(paths::s(r)));
        return SearchOutcome::simple("partial", p, 2, r, query);
    }
    let staging_name = staging_dir_name(effective.as_ref());
    let requested = pref.requested.clone();
    let persist = pref.persist();

    let mut warning: Option<String> = None;
    let mut extra_warnings: Vec<String> = Vec::new();
    let mut mode_used = requested.clone();
    let page_ver = match &effective {
        Some(e) if !e.is_empty() => schema_version(Some(e)),
        _ => "1.0".to_string(),
    };

    let mut bm25_meta = Obj::new();
    let mut nano_meta = Obj::new();
    let mut hits: Option<Vec<Value>> = None;
    let mut steps: Vec<(String, String, String)> = Vec::new();
    let mut engine = requested.clone();
    if requested != "grep" {
        let eff = effective_engine(&requested);
        steps = eff
            .unavailable
            .iter()
            .map(|(e, reason)| (e.clone(), "unavailable".into(), reason.clone()))
            .collect();
        engine = eff.engine.clone();
        if eff
            .unavailable
            .iter()
            .any(|(e, reason)| e == "bm25" && reason == "sqlite3 lacks FTS5")
        {
            warning = Some(
                "BM25 needs SQLite FTS5, which this Python's sqlite3 lacks; falling back to grep-mode search".into(),
            );
        }
    }
    let (_, free_text) = split_filters(query);
    let has_terms = !fts5::query_tokens(&free_text).is_empty();
    if engine == "nanograph" && has_terms {
        let (h, w, meta) = nanograph_search(r, query, limit, include_exits, withhold, &gate);
        extra_warnings = w;
        nano_meta = meta;
        if h.is_some() {
            hits = h;
            mode_used = "nanograph".into();
        } else {
            if let Some(u) = nano_meta.get("unavailable").filter(|u| pyval::truthy(u)) {
                steps.push(("nanograph".into(), "unavailable".into(), pyval::str_(u)));
            } else {
                let err = match nano_meta.get("error") {
                    Some(e) if pyval::truthy(e) => pyval::str_(e),
                    _ => "error".into(),
                };
                steps.push(("nanograph".into(), "failed".into(), err));
            }
            engine = "bm25".into();
        }
    }
    if hits.is_none() && engine == "bm25" && has_terms {
        let (bm25_hits, bm25_warnings, meta) = bm25_search(
            r,
            effective.as_ref(),
            query,
            limit,
            include_exits,
            persist,
            withhold,
            &gate,
        );
        bm25_meta = meta;
        match bm25_hits {
            None => {
                warning = bm25_warnings.last().cloned();
                extra_warnings = bm25_warnings
                    .iter()
                    .filter(|w| Some(*w) != warning.as_ref())
                    .cloned()
                    .collect();
                if let Some(w) = &warning
                    && !w.is_empty()
                {
                    steps.push(("bm25".into(), "failed".into(), w.clone()));
                }
                mode_used = "grep".into();
                let (h, grep_warnings) = grep_search(
                    r,
                    query,
                    &staging_name,
                    limit,
                    include_exits,
                    &page_ver,
                    withhold,
                    &gate,
                );
                hits = Some(h);
                for w in grep_warnings {
                    if !extra_warnings.contains(&w) {
                        extra_warnings.push(w);
                    }
                }
            }
            Some(h) => {
                hits = Some(h);
                extra_warnings = bm25_warnings;
                mode_used = "sqlite-fts5".into();
            }
        }
    } else if hits.is_none() {
        mode_used = "grep".into();
        let (h, w) = grep_search(
            r,
            query,
            &staging_name,
            limit,
            include_exits,
            &page_ver,
            withhold,
            &gate,
        );
        hits = Some(h);
        extra_warnings = w;
    }

    let path_rejected = mesh_symlink_path(r, query);
    let mut hits = Value::Array(if path_rejected {
        Vec::new()
    } else {
        hits.unwrap_or_default()
    });
    mark(Some(&mut hits));

    let all_warnings: Vec<String> = warning
        .iter()
        .chain(extra_warnings.iter())
        .filter(|w| !w.is_empty())
        .cloned()
        .collect();
    let mut index_warnings: Vec<Value> = Vec::new();
    let nano_index = nano_meta.get("index").and_then(Value::as_object);
    if mode_used == "sqlite-fts5"
        && let Some(w) = bm25_meta.get("legacy_warning").filter(|w| pyval::truthy(w))
    {
        index_warnings.push(w.clone());
    }
    if mode_used == "nanograph"
        && let Some(w) = nano_index.and_then(|i| i.get("warning")).filter(|w| pyval::truthy(w))
    {
        index_warnings.push(w.clone());
    }
    if mode_used == "sqlite-fts5"
        && let Some(Value::Array(ws)) = bm25_meta.get("index_warnings")
    {
        index_warnings.extend(ws.iter().cloned());
    }
    if mode_used == "nanograph"
        && let Some(Value::Array(ws)) = nano_index.and_then(|i| i.get("warnings"))
    {
        index_warnings.extend(
            ws.iter()
                .filter(|w| w.get("level") == Some(&json!("warning")) && pyval::truthy_opt(w.get("code")))
                .cloned(),
        );
    }
    let nano_note = if mode_used == "nanograph" {
        nano_index
            .and_then(|i| i.get("driver_note"))
            .filter(|n| pyval::truthy(n))
            .map(pyval::str_)
    } else {
        None
    };
    let notes: Vec<String> = [
        driver_note(&steps, engine_of(&mode_used)),
        bm25_meta.get("note").filter(|n| pyval::truthy(n)).map(pyval::str_),
        nano_note,
    ]
    .into_iter()
    .flatten()
    .collect();
    let count = hits.as_array().map(Vec::len).unwrap_or(0);
    let mut payload = Obj::new();
    payload.insert("root".into(), json!(paths::s(r)));
    payload.insert("query".into(), json!(query));
    payload.insert("engine_requested".into(), json!(requested));
    payload.insert("engine_source".into(), json!(pref.source));
    payload.insert("engine_configured".into(), json!(requested));
    payload.insert("engine_used".into(), json!(mode_used));
    payload.insert("warning".into(), json!(all_warnings.first()));
    let mut ws: Vec<Value> = all_warnings.iter().map(|w| json!(w)).collect();
    ws.extend(index_warnings.iter().cloned());
    payload.insert("warnings".into(), Value::Array(ws));
    payload.insert("include_exits".into(), json!(include_exits));
    payload.insert("count".into(), json!(count));
    payload.insert("hits".into(), hits);
    let grep = mode_used == "grep";
    payload.insert(
        "agentic_guidance".into(),
        if grep { json!(AGENTIC_GUIDANCE) } else { Value::Null },
    );
    payload.insert("discipline".into(), if grep { discipline() } else { Value::Null });
    payload.insert("eligibility".into(), eligibility_block);
    if requested == "bm25" || requested == "nanograph" {
        payload.insert("driver_used".into(), json!(mode_used));
    }
    if !notes.is_empty() {
        payload.insert("driver_note".into(), json!(notes.join("; ")));
    }
    if mode_used == "sqlite-fts5" {
        payload.insert("score_orientation".into(), json!("lower_better"));
        payload.insert("ephemeral".into(), json!(pyval::truthy_opt(bm25_meta.get("ephemeral"))));
        payload.insert("fast_path".into(), json!(pyval::truthy_opt(bm25_meta.get("fast_path"))));
        let m = match bm25_meta.get("match") {
            Some(v) if pyval::truthy(v) => v.clone(),
            _ => json!("all"),
        };
        payload.insert("match".into(), m);
        if let Some(d) = bm25_meta.get("index_dir").filter(|d| pyval::truthy(d)) {
            payload.insert("index_dir".into(), d.clone());
            payload.insert(
                "index_location".into(),
                bm25_meta.get("index_location").cloned().unwrap_or(Value::Null),
            );
        }
        if let Some(g) = bm25_meta.get("generation").filter(|g| pyval::truthy(g)) {
            payload.insert("generation".into(), g.clone());
        }
        if let Some(r) = bm25_meta.get("index_rebuilt") {
            payload.insert("index_rebuilt".into(), r.clone());
        }
    } else if mode_used == "nanograph" {
        payload.insert("score_orientation".into(), json!("higher_better"));
        payload.insert(
            "nanograph_index".into(),
            nano_meta.get("index").cloned().unwrap_or(Value::Null),
        );
    }
    SearchOutcome {
        render: "engine",
        payload,
        code: 0,
        root: r.to_path_buf(),
        query: query.to_string(),
        all_warnings,
        index_warnings,
        source: pref.source.clone(),
        path_rejected,
    }
}

fn print_hit_head(i: usize, h: &Value) {
    let typ = match h.get("type") {
        Some(t) if pyval::truthy(t) => format!(" [{}]", pyval::str_(t)),
        _ => String::new(),
    };
    out::println(&format!(
        "{i}. {}  score={}{typ}",
        pyval::str_(&h["path"]),
        pyval::str_(h.get("score").unwrap_or(&Value::Null))
    ));
    if let Some(t) = h.get("title").filter(|t| pyval::truthy(t)) {
        out::println(&format!("   title: {}", pyval::str_(t)));
    }
}

/// Print one store's outcome exactly as `recall run` always has; return its exit code.
pub fn render(outcome: &SearchOutcome, as_json: bool) -> i32 {
    let payload = &outcome.payload;
    let r = paths::s(&outcome.root);
    let query = &outcome.query;
    match outcome.render {
        "critical" => {
            if as_json {
                print_json(payload, true);
            } else {
                out::println(&format!(
                    "atlas recall run — FAIL: {}",
                    pyval::str_or_empty(payload.get("error"))
                ));
            }
            return outcome.code;
        }
        "fail" => return fail(as_json, payload),
        "partial" => {
            if as_json {
                print_json(payload, false);
            } else {
                out::println(&pyval::str_or_empty(payload.get("error")));
            }
            return outcome.code;
        }
        "smr" => {
            if as_json {
                print_json(payload, true);
            } else {
                for item in payload.get("warnings").and_then(Value::as_array).into_iter().flatten() {
                    out::eprintln(&format!("warning: {}", warning_text(item)));
                }
                for item in payload.get("info").and_then(Value::as_array).into_iter().flatten() {
                    out::eprintln(&format!("info: {}", warning_text(item)));
                }
                if !pyval::truthy_opt(payload.get("ok")) {
                    out::println(&format!(
                        "atlas recall run — FAIL: {}",
                        pyval::str_(payload.get("error").unwrap_or(&Value::Null))
                    ));
                } else {
                    out::println(&format!("atlas recall run — root={r}"));
                    out::println(&format!("query: {query}"));
                    let complete = payload.get("recall").and_then(|x| x.get("complete"));
                    out::println(&format!(
                        "engine: configured={} used={} complete={}",
                        pyval::str_(payload.get("engine_configured").unwrap_or(&Value::Null)),
                        pyval::str_(payload.get("engine_used").unwrap_or(&Value::Null)),
                        pyval::str_(complete.unwrap_or(&Value::Null))
                    ));
                    let hits = payload
                        .get("hits")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if hits.is_empty() {
                        out::println("no hits");
                    }
                    for (i, h) in hits.iter().enumerate() {
                        print_hit_head(i + 1, h);
                    }
                }
            }
            return outcome.code;
        }
        _ => {}
    }
    let requested = pyval::str_or_empty(payload.get("engine_requested"));
    let mode_used = pyval::str_or_empty(payload.get("engine_used"));
    let include_exits = pyval::truthy_opt(payload.get("include_exits"));
    if as_json {
        print_json(payload, true);
        return outcome.code;
    }
    out::println(&format!("atlas recall run — root={r}"));
    out::println(&format!("query: {query}"));
    out::println(&format!(
        "engine: requested={requested} ({}) used={mode_used}",
        outcome.source
    ));
    if let Some(n) = payload.get("driver_note").filter(|n| pyval::truthy(n)) {
        out::println(&format!("driver: {mode_used} ({})", pyval::str_(n)));
    }
    if mode_used == "sqlite-fts5" {
        let kind = if pyval::truthy_opt(payload.get("ephemeral")) {
            "temporary"
        } else {
            "published"
        };
        out::println(&format!(
            "index: {kind}  match: {}",
            pyval::str_(payload.get("match").unwrap_or(&Value::Null))
        ));
    }
    if include_exits {
        out::println("include_exits: yes");
    }
    for w in &outcome.all_warnings {
        out::println(&format!("WARNING: {w}"));
    }
    for item in &outcome.index_warnings {
        out::eprintln(&format!("warning: {}", warning_text(item)));
    }
    let hits = payload
        .get("hits")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if hits.is_empty() {
        out::println("no hits");
    } else {
        for (i, h) in hits.iter().enumerate() {
            print_hit_head(i + 1, h);
            let mut signals = Vec::new();
            for key in ["kva", "status", "work_id"] {
                if let Some(v) = h.get(key)
                    && !v.is_null()
                    && v.as_str() != Some("")
                {
                    signals.push(format!("{key}={}", pyval::str_(v)));
                }
            }
            if !signals.is_empty() {
                out::println(&format!("   {}", signals.join(" ")));
            }
            if let Some(Value::Array(rels)) = h.get("relates_to").filter(|x| pyval::truthy(x)) {
                let kinds: Vec<String> = rels
                    .iter()
                    .take(3)
                    .map(|e| {
                        let kind = match e.get("kind") {
                            Some(k) if pyval::truthy(k) => pyval::str_(k),
                            _ => "related".into(),
                        };
                        format!("{kind}:{}", pyval::str_(e.get("path").unwrap_or(&Value::Null)))
                    })
                    .collect();
                out::println(&format!("   relates_to: {}", kinds.join(", ")));
            }
            if let Some(s) = h.get("snippet").filter(|s| pyval::truthy(s)) {
                out::println(&format!("   {}", chars_slice(&pyval::str_(s), 0, 100)));
            }
        }
    }
    if mode_used == "grep" {
        out::println("");
        out::println(AGENTIC_GUIDANCE);
    }
    outcome.code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_matches_python() {
        let tokens = vec!["needle".to_string()];
        let text = format!("{}needle\n\nafter", "x".repeat(50));
        assert_eq!(snippet(&text, &tokens), format!("{}needle after", "x".repeat(40)));
        assert_eq!(snippet("  a\n b  ", &[]), "a b");
    }

    #[test]
    fn driver_note_lists_steps() {
        let steps = vec![
            (
                "nanograph".to_string(),
                "unavailable".to_string(),
                "missing".to_string(),
            ),
            ("bm25".to_string(), "failed".to_string(), "x".to_string()),
        ];
        assert_eq!(
            driver_note(&steps, "grep").unwrap(),
            "preferred engine nanograph unavailable: missing; bm25 failed: x; used grep"
        );
    }
}

//! Port of `scripts/atlas_cli/core/mesh_recall.py`: federated recall across a mesh (per-member search, tiered RRF).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::core::graph::GraphMeshDeps;
use crate::core::index_location::{self, MeshMatch};
use crate::core::mesh_scope::{self, Member, Mesh};
use crate::core::meshfile;
use crate::core::paths;
use crate::core::pyval;
use crate::pyjson::py_repr_str;

pub type Obj = Map<String, Value>;

pub const SCOPES: [&str; 2] = meshfile::SCOPES;
pub const DEFAULT_SCOPE: &str = "store";
pub const DEFAULT_RRF_K: i64 = 60;
pub const OVERFETCH: i64 = 2;
pub const TIER_ALL: i64 = 1;
pub const TIER_ANY: i64 = 2;

pub const STATUS_ERROR: &str = "error";
pub const ERROR_MAX: usize = 200;

pub const PROFILE_ERROR: &str = "--profile cannot be used with --scope mesh: recall profiles are per store";
pub const PARTIAL_ERROR: &str =
    "--allow-partial cannot be used with --scope mesh: partial projection is a per-store profile option";
pub const LIMIT_ERROR: &str = "--limit with --scope mesh must be 0 (all hits) or a positive integer";
/// `sys.maxsize`: what a member pipeline is asked for when the mesh limit is 0 (all).
pub const MEMBER_UNBOUNDED: i64 = i64::MAX;
pub const RRF_K_STORE_ERROR: &str = "--rrf-k applies only to --scope mesh; this request resolved to store scope";

/// Invalid mesh recall input; callers map it to exit 2.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshRecallError(pub String);

impl std::fmt::Display for MeshRecallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub scope: String,
    pub scope_source: String,
    pub rrf_k: i64,
    pub rrf_k_source: String,
    pub mesh: Option<Mesh>,
}

/// `--rrf-k` as an integer in 1..1000.
pub fn parse_rrf_k(raw: &str) -> Result<i64, MeshRecallError> {
    let value = pyval::parse_int_str(pyval::strip(raw));
    match value {
        Some(v) if meshfile::valid_rrf_k(&json!(v)) => Ok(v),
        _ => Err(MeshRecallError(format!(
            "--rrf-k {} is not allowed; use an integer from {} to {}",
            py_repr_str(raw),
            meshfile::RRF_K_MIN,
            meshfile::RRF_K_MAX
        ))),
    }
}

/// Scope and k with their sources: flag > top-level `recall` > built-in.
pub fn resolve_settings(
    root: &Path,
    scope_flag: Option<&str>,
    rrf_k_flag: Option<&str>,
) -> Result<Settings, MeshRecallError> {
    let k_flag = match rrf_k_flag {
        Some(raw) => Some(parse_rrf_k(raw)?),
        None => None,
    };
    let scope_flag = scope_flag.filter(|s| !s.is_empty());
    let scope = scope_flag.map(|s| pyval::strip(s).to_lowercase());
    if let Some(sc) = &scope
        && !SCOPES.contains(&sc.as_str())
    {
        return Err(MeshRecallError(format!(
            "--scope {} is not allowed; allowed values: {}",
            py_repr_str(scope_flag.unwrap_or_default()),
            SCOPES.join(", ")
        )));
    }
    let root_s = paths::s(root);
    let mesh = match scope.as_deref() {
        Some("mesh") => Some(mesh_scope::discover(&GraphMeshDeps, &root_s).map_err(|e| MeshRecallError(e.0))?),
        None => mesh_scope::discover(&GraphMeshDeps, &root_s).ok(),
        _ => None,
    };
    let empty = Obj::new();
    let block = mesh
        .as_ref()
        .and_then(|m| m.doc.get("recall"))
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let block_scope = block
        .get("scope")
        .and_then(Value::as_str)
        .filter(|s| SCOPES.contains(s));
    let (scope, scope_source) = match (scope, block_scope) {
        (Some(s), _) => (s, "cli"),
        (None, Some(b)) => (b.to_string(), "project"),
        (None, None) => (DEFAULT_SCOPE.to_string(), "default"),
    };
    let block_k = block
        .get("rrf_k")
        .filter(|v| meshfile::valid_rrf_k(v))
        .and_then(Value::as_i64);
    let (rrf_k, k_source) = match (k_flag, block_k) {
        (Some(k), _) => (k, "cli"),
        (None, Some(k)) => (k, "project"),
        (None, None) => (DEFAULT_RRF_K, "default"),
    };
    if scope != "mesh" {
        if k_flag.is_some() {
            return Err(MeshRecallError(RRF_K_STORE_ERROR.into()));
        }
        return Ok(Settings {
            scope,
            scope_source: scope_source.into(),
            rrf_k,
            rrf_k_source: k_source.into(),
            mesh: None,
        });
    }
    Ok(Settings {
        scope,
        scope_source: scope_source.into(),
        rrf_k,
        rrf_k_source: k_source.into(),
        mesh,
    })
}

// --- fusion --------------------------------------------------------------------

/// One member's ranked hits (best first), as fusion sees them.
#[derive(Debug, Clone)]
pub struct RankedList {
    pub row: usize,
    pub atlas_id: String,
    pub tier: i64,
    pub engine_used: String,
    pub hits: Vec<Value>,
}

/// Tier 2 only for an any-word retry; all-words, grep and nanograph lists are tier 1.
pub fn tier_of(m: Option<&str>) -> i64 {
    if pyval::strip(m.unwrap_or_default()).to_lowercase() == "any" {
        TIER_ANY
    } else {
        TIER_ALL
    }
}

fn stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

struct Fused {
    obj: Obj,
    member_rank: i64,
    tier: i64,
    rrf_score: f64,
    row: usize,
    path: String,
    historical: bool,
}

/// Tiered RRF over member lists; deterministic; truncated to `limit` (0 = all).
pub fn fuse(lists: &[RankedList], k: i64, limit: i64) -> Result<Vec<Value>, MeshRecallError> {
    if !meshfile::valid_rrf_k(&json!(k)) {
        return Err(MeshRecallError(format!(
            "rrf_k {k} is not an integer from {} to {}",
            meshfile::RRF_K_MIN,
            meshfile::RRF_K_MAX
        )));
    }
    let mut fused: Vec<Fused> = Vec::new();
    let mut keys: HashMap<(String, String), usize> = HashMap::new();
    for ranked in lists {
        for (i, hit) in ranked.hits.iter().enumerate() {
            let rank = i as i64 + 1;
            let path = pyval::str_(hit.get("path").unwrap_or(&Value::Null));
            let key = (ranked.atlas_id.clone(), path.clone());
            let idx = match keys.get(&key) {
                Some(&idx) => {
                    let e = &mut fused[idx];
                    e.member_rank = e.member_rank.min(rank);
                    e.tier = e.tier.min(ranked.tier);
                    e.row = e.row.min(ranked.row);
                    idx
                }
                None => {
                    // An explicitly empty title may have been redacted by recall.
                    let title = match hit.get("title") {
                        None => stem(&path),
                        Some(t) if pyval::truthy(t) => pyval::str_(t),
                        Some(_) => String::new(),
                    };
                    let uri = mesh_scope::node_id(&ranked.atlas_id, &path).map_err(|e| MeshRecallError(e.0))?;
                    let mut obj = Obj::new();
                    obj.insert("atlas_id".into(), json!(ranked.atlas_id));
                    obj.insert("path".into(), json!(path));
                    obj.insert("uri".into(), json!(uri));
                    obj.insert("title".into(), json!(title));
                    obj.insert("member_rank".into(), Value::Null);
                    obj.insert("tier".into(), Value::Null);
                    obj.insert("rrf_score".into(), Value::Null);
                    obj.insert("engine_used".into(), json!(ranked.engine_used));
                    fused.push(Fused {
                        obj,
                        member_rank: rank,
                        tier: ranked.tier,
                        rrf_score: 0.0,
                        row: ranked.row,
                        path: path.clone(),
                        historical: false,
                    });
                    keys.insert(key, fused.len() - 1);
                    fused.len() - 1
                }
            };
            let e = &mut fused[idx];
            if pyval::truthy_opt(hit.get("historical")) {
                e.historical = true;
            }
            e.rrf_score += 1.0 / ((k + rank) as f64);
        }
    }
    fused.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then(
                (-a.rrf_score)
                    .partial_cmp(&-b.rrf_score)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(a.row.cmp(&b.row))
            .then(a.path.cmp(&b.path))
    });
    if limit > 0 {
        fused.truncate(limit as usize);
    }
    Ok(fused
        .into_iter()
        .map(|f| {
            let mut obj = f.obj;
            obj.insert("member_rank".into(), json!(f.member_rank));
            obj.insert("tier".into(), json!(f.tier));
            obj.insert("rrf_score".into(), json!(f.rrf_score));
            if f.historical {
                obj.insert("historical".into(), json!(true));
            }
            Value::Object(obj)
        })
        .collect())
}

// --- member search -------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct MemberAnswer {
    pub hits: Vec<Value>,
    pub match_: Value,
    pub engine_requested: Value,
    pub engine_used: Value,
    pub driver_note: Value,
    pub path_rejected: bool,
    pub eligibility: Option<Obj>,
}

/// `(root, query, limit, engine_override, include_exits)` -> answer or `MemberError` text.
pub type MemberSearch<'a> = &'a dyn Fn(&Path, &str, i64, Option<&str>, bool) -> Result<MemberAnswer, String>;

/// The mesh pre-filter: restricted pages are never eligible.
pub fn withhold(meta: &Obj) -> bool {
    mesh_scope::is_restricted(Some(meta))
}

/// Run one member's own `recall run` pipeline in process.
pub fn store_search(
    root: &Path,
    query: &str,
    limit: i64,
    engine_override: Option<&str>,
    include_exits: bool,
    include_archived: bool,
    fleet_policy: Option<&str>,
) -> Result<MemberAnswer, String> {
    use crate::commands::search as search_cmd;
    if let Err(e) = crate::core::schema::load_schema(root) {
        return Err(if e.is_empty() { "missing schema".into() } else { e });
    }
    let w: &dyn Fn(&Obj) -> bool = &withhold;
    let outcome = search_cmd::search(
        root,
        query,
        if limit == 0 { MEMBER_UNBOUNDED } else { limit },
        engine_override,
        include_exits,
        None,
        false,
        Some(w),
        include_archived,
        fleet_policy,
    );
    let payload = &outcome.payload;
    if ["critical", "fail", "partial"].contains(&outcome.render)
        || payload.get("ok") == Some(&json!(false))
        || outcome.code != 0
    {
        return Err(match payload.get("error") {
            Some(e) if pyval::truthy(e) => pyval::str_(e),
            _ => format!("exit {}", outcome.code),
        });
    }
    let rejected = outcome.path_rejected;
    let get = |k: &str| payload.get(k).cloned().unwrap_or(Value::Null);
    Ok(MemberAnswer {
        hits: if rejected {
            Vec::new()
        } else {
            payload
                .get("hits")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        },
        match_: get("match"),
        engine_requested: get("engine_requested"),
        engine_used: get("engine_used"),
        driver_note: get("driver_note"),
        path_rejected: rejected,
        eligibility: payload
            .get("eligibility")
            .filter(|e| pyval::truthy(e))
            .and_then(Value::as_object)
            .cloned(),
    })
}

fn short(err: &str) -> String {
    let stripped = pyval::strip(err);
    let text = if stripped.is_empty() {
        "MemberError".to_string()
    } else {
        crate::util::splitlines(stripped)
            .first()
            .map(|l| l.to_string())
            .unwrap_or_default()
    };
    if text.chars().count() <= ERROR_MAX {
        text
    } else {
        text.chars().take(ERROR_MAX - 3).collect::<String>() + "..."
    }
}

fn member_record(member: &Member, status: &str) -> Obj {
    let mut r = Obj::new();
    r.insert("atlas_id".into(), json!(member.atlas_id));
    r.insert("status".into(), json!(status));
    r.insert("engine_requested".into(), Value::Null);
    r.insert("engine_used".into(), Value::Null);
    r.insert("driver_note".into(), Value::Null);
    r.insert("match".into(), Value::Null);
    r.insert("hits".into(), json!(0));
    if let Some(reason) = member.reason {
        r.insert("reason".into(), json!(reason));
    }
    r
}

/// Run `f` with the member's mesh index location and row pinned.
fn pinned<T>(member: &Member, mesh: &Mesh, f: impl FnOnce() -> T) -> T {
    let Some(loc) = member.location() else {
        return f();
    };
    let location = index_location::IndexLocation {
        store: loc.store,
        project_root: loc.project_root,
        atlas_id: loc.atlas_id,
        id_source: loc.id_source,
        mode: loc.mode,
    };
    let row = mesh
        .doc
        .get("stores")
        .and_then(Value::as_array)
        .and_then(|a| a.get(member.index))
        .cloned()
        .unwrap_or(Value::Null);
    let m = MeshMatch {
        directory: mesh.project.clone(),
        row,
        doc: Value::Object(mesh.doc.clone()),
    };
    index_location::pinned(&location, Some(m), |_| f())
}

/// Ask every included member for `2 x limit` hits, fuse, and build the M12 payload.
#[allow(clippy::too_many_arguments)]
pub fn federate(
    settings: &Settings,
    query: &str,
    limit: i64,
    engine_override: Option<&str>,
    include_exits: bool,
    search: Option<MemberSearch>,
    include_archived: bool,
    fleet_policy: Option<&str>,
) -> Result<(Obj, i32), MeshRecallError> {
    let mesh = match (&settings.mesh, settings.scope.as_str()) {
        (Some(m), "mesh") => m,
        _ => return Err(MeshRecallError("federated recall needs mesh scope".into())),
    };
    if limit < 0 {
        return Err(MeshRecallError(LIMIT_ERROR.into()));
    }
    let default_search = |root: &Path, q: &str, l: i64, e: Option<&str>, x: bool| {
        store_search(root, q, l, e, x, include_archived, fleet_policy)
    };
    let run_member: MemberSearch = match search {
        Some(s) => s,
        None => &default_search,
    };
    let per_member = limit * OVERFETCH;
    let mut records: Vec<Value> = Vec::new();
    let mut lists: Vec<RankedList> = Vec::new();
    let mut digests: Vec<(String, Value)> = Vec::new();
    let excluded_keys = ["raw", "staging", "closed_id", "archive", "exits", "log"];
    let mut excluded: Vec<i64> = vec![0; excluded_keys.len()];
    let mut warnings: Vec<String> = Vec::new();
    let mut complete = true;
    let members = mesh_scope::members(mesh);
    let ok_roots: Vec<PathBuf> = members
        .iter()
        .filter(|m| m.status == mesh_scope::STATUS_OK)
        .map(|m| m.root.clone())
        .collect();
    let captures = std::rc::Rc::new(crate::core::xref::RawCaptures::of(ok_roots));
    for member in members {
        if member.status != mesh_scope::STATUS_OK {
            records.push(Value::Object(member_record(&member, member.status)));
            continue;
        }
        let mut record = member_record(&member, mesh_scope::STATUS_OK);
        let root: PathBuf = member.root.clone();
        let (answer, _) = pinned(&member, mesh, || {
            let captures = captures.clone();
            let check: paths::RawAliasCheck = std::rc::Rc::new(move |st| captures.aliased_by(st).unwrap_or(true));
            paths::mesh_walks_with(Some(check), || {
                run_member(&root, query, per_member, engine_override, include_exits)
            })
        });
        let answer = match answer {
            Ok(a) => a,
            Err(e) => {
                complete = false;
                record.insert("status".into(), json!(STATUS_ERROR));
                record.insert("error".into(), json!(short(&e)));
                warnings.push(format!("{}: {}", member.atlas_id, short(&e)));
                records.push(Value::Object(record));
                continue;
            }
        };
        let member_hits = if answer.path_rejected { Vec::new() } else { answer.hits };
        let hits: Vec<Value> = if per_member != 0 {
            member_hits.into_iter().take(per_member as usize).collect()
        } else {
            member_hits
        };
        if let Some(el) = &answer.eligibility {
            digests.push((
                member.atlas_id.clone(),
                el.get("manifest_digest").cloned().unwrap_or(Value::Null),
            ));
            let counts = el.get("excluded_counts").and_then(Value::as_object);
            for (i, key) in excluded_keys.iter().enumerate() {
                excluded[i] += counts.and_then(|c| c.get(*key)).and_then(Value::as_i64).unwrap_or(0);
            }
        }
        record.insert("engine_requested".into(), answer.engine_requested.clone());
        record.insert("engine_used".into(), answer.engine_used.clone());
        record.insert("driver_note".into(), answer.driver_note.clone());
        record.insert("match".into(), answer.match_.clone());
        record.insert("hits".into(), json!(hits.len()));
        records.push(Value::Object(record));
        let engine_used = match &answer.engine_used {
            v if pyval::truthy(v) => pyval::str_(v),
            _ => String::new(),
        };
        let m = match &answer.match_ {
            v if pyval::truthy(v) => Some(pyval::str_(v)),
            _ => None,
        };
        lists.push(RankedList {
            row: member.index,
            atlas_id: member.atlas_id.clone(),
            tier: tier_of(m.as_deref()),
            engine_used,
            hits,
        });
    }
    let fused = fuse(&lists, settings.rrf_k, limit)?;
    let mut payload = Obj::new();
    payload.insert("scope".into(), json!("mesh"));
    payload.insert("scope_source".into(), json!(settings.scope_source));
    payload.insert("rrf_k".into(), json!(settings.rrf_k));
    payload.insert("rrf_k_source".into(), json!(settings.rrf_k_source));
    payload.insert("project".into(), json!(paths::s(&mesh.project)));
    payload.insert("query".into(), json!(query));
    payload.insert("limit".into(), json!(limit));
    payload.insert("complete".into(), json!(complete));
    payload.insert("count".into(), json!(fused.len()));
    payload.insert("hits".into(), Value::Array(fused));
    payload.insert("members".into(), Value::Array(records));
    let pairs: Vec<Value> = digests.into_iter().map(|(a, d)| json!([a, d])).collect();
    let digest = crate::util::sha256_hex(crate::pyjson::dumps(&Value::Array(pairs)).as_bytes());
    let mut counts = Obj::new();
    for (i, key) in excluded_keys.iter().enumerate() {
        counts.insert((*key).into(), json!(excluded[i]));
    }
    payload.insert(
        "eligibility".into(),
        json!({
            "mode": if include_archived { "historical" } else { "default" },
            "manifest_digest": format!("sha256:{digest}"),
            "excluded_counts": counts,
        }),
    );
    if !warnings.is_empty() {
        payload.insert("warnings".into(), json!(warnings));
    }
    Ok((payload, if complete { 0 } else { 1 }))
}

/// Short, stable text: one line per hit led by its atlas id, then one member summary line.
pub fn render_text(payload: &Obj) -> Vec<String> {
    let s = |v: Option<&Value>| pyval::str_(v.unwrap_or(&Value::Null));
    let mut lines: Vec<String> = payload
        .get("hits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|h| {
            let line = format!(
                "{} {} tier={} {}",
                s(h.get("atlas_id")),
                s(h.get("path")),
                s(h.get("tier")),
                s(h.get("title"))
            );
            pyval::rstrip(&line).to_string()
        })
        .collect();
    if lines.is_empty() {
        lines.push("no hits".into());
    }
    let mut parts = Vec::new();
    for m in payload.get("members").and_then(Value::as_array).into_iter().flatten() {
        let id = s(m.get("atlas_id"));
        let status = s(m.get("status"));
        if status == mesh_scope::STATUS_OK {
            let mt = match m.get("match") {
                Some(v) if pyval::truthy(v) => format!(" match={}", pyval::str_(v)),
                _ => String::new(),
            };
            parts.push(format!(
                "{id} ok {} hits={}{mt}",
                s(m.get("engine_used")),
                s(m.get("hits"))
            ));
        } else if status == STATUS_ERROR {
            parts.push(format!("{id} error ({})", s(m.get("error"))));
        } else if let Some(r) = m.get("reason").filter(|r| pyval::truthy(r)) {
            parts.push(format!("{id} {status} ({})", pyval::str_(r)));
        } else {
            parts.push(format!("{id} {status}"));
        }
    }
    let complete = if pyval::truthy_opt(payload.get("complete")) {
        "true"
    } else {
        "false"
    };
    lines.push(format!(
        "members (complete={complete} rrf_k={}): {}",
        s(payload.get("rrf_k")),
        parts.join("; ")
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuse_orders_by_tier_then_score() {
        let lists = vec![
            RankedList {
                row: 1,
                atlas_id: "b".into(),
                tier: TIER_ANY,
                engine_used: "grep".into(),
                hits: vec![json!({"path": "z.md", "title": "Z"})],
            },
            RankedList {
                row: 0,
                atlas_id: "a".into(),
                tier: TIER_ALL,
                engine_used: "grep".into(),
                hits: vec![json!({"path": "x.md"}), json!({"path": "y.md", "historical": true})],
            },
        ];
        let out = fuse(&lists, 60, 0).unwrap();
        let paths: Vec<&str> = out.iter().map(|h| h["path"].as_str().unwrap()).collect();
        assert_eq!(paths, ["x.md", "y.md", "z.md"]);
        assert_eq!(out[0]["title"], json!("x"));
        assert_eq!(out[1]["historical"], json!(true));
        assert_eq!(out[0]["rrf_score"], json!(1.0 / 61.0));
        assert!(fuse(&lists, 0, 0).is_err());
        assert_eq!(fuse(&lists, 60, 1).unwrap().len(), 1);
    }

    #[test]
    fn rrf_k_parsing() {
        assert_eq!(parse_rrf_k(" 10 ").unwrap(), 10);
        assert_eq!(
            parse_rrf_k("0").unwrap_err().0,
            "--rrf-k '0' is not allowed; use an integer from 1 to 1000"
        );
    }
}

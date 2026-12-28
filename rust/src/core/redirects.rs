//! Port of `scripts/atlas_cli/core/redirects.py`: `.atlas/redirects.yaml`,
//! the append-only historical address map (contract `redirects`).

use crate::core::capabilities::finding;
use crate::core::jsonutil::oserror;
use crate::core::paths::has_symlink_component;
use crate::core::pyval;
use crate::pyyaml::{self, YVal};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

pub type Obj = Map<String, Value>;

pub const REDIRECTS_FILE: &str = ".atlas/redirects.yaml";
pub const REASONS: [&str; 5] = [
    "archived",
    "jdex-migration",
    "renamed",
    "restored",
    "migration-rollback",
];
pub const MAX_HOPS: usize = 8;
static DATE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}\n?\z").unwrap());
pub static ULID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9A-HJKMNP-TV-Z]{26}\n?\z").unwrap());
static INBOX_SEGMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[A-Z][0-9]{2}\.)?[0-9]{2}\.01(?:\s|\z)").unwrap());
static DRIVE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]:").unwrap());

#[derive(Clone, Debug, PartialEq)]
pub struct RedirectError(pub String);

impl std::fmt::Display for RedirectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Redirects {
    pub version: i64,
    /// Raw entries (normally mappings; anything else is reported by `validate`).
    pub entries: Vec<Value>,
}

impl Default for Redirects {
    fn default() -> Self {
        Self::new()
    }
}

impl Redirects {
    pub fn new() -> Self {
        Redirects {
            version: 1,
            entries: Vec::new(),
        }
    }

    /// Entries that are mappings without a truthy `restored_at`.
    pub fn active(&self) -> Vec<&Obj> {
        self.entries
            .iter()
            .filter_map(Value::as_object)
            .filter(|e| !pyval::truthy_opt(e.get("restored_at")))
            .collect()
    }
}

pub fn is_inbox_path(path: &str) -> bool {
    path.split('/').any(|seg| INBOX_SEGMENT.is_match(seg))
}

pub fn path_problem(value: &Value) -> Option<&'static str> {
    let Value::String(value) = value else {
        return Some("must be a non-empty string");
    };
    if value.is_empty() {
        return Some("must be a non-empty string");
    }
    if value.nfc().collect::<String>() != *value {
        return Some("must be Unicode NFC");
    }
    if value.starts_with('/') || DRIVE_RE.is_match(value) {
        return Some("must not be absolute");
    }
    if value.starts_with("./") {
        return Some("must not start with ./");
    }
    if value.contains('\\') {
        return Some("must use POSIX separators");
    }
    if value.split('/').any(|s| s == "..") {
        return Some("must not contain ..");
    }
    if value.ends_with('/') || value.contains("//") {
        return Some("must not contain empty segments");
    }
    None
}

fn path_problem_str(value: &str) -> Option<&'static str> {
    path_problem(&Value::String(value.to_string()))
}

/// `date.isoformat()` for a loaded YAML timestamp (`str()` form with `T`).
fn isoformat(ts: &str) -> String {
    match ts.find(' ') {
        Some(i) => format!("{}T{}", &ts[..i], &ts[i + 1..]),
        None => ts.to_string(),
    }
}

fn get<'a>(m: &'a [(YVal, YVal)], key: &str) -> Option<&'a YVal> {
    m.iter()
        .rev()
        .find(|(k, _)| matches!(k, YVal::Str(s) if s == key))
        .map(|(_, v)| v)
}

pub fn load(root: &Path) -> (Option<Redirects>, Option<String>) {
    if has_symlink_component(root, &[REDIRECTS_FILE]) {
        return (None, Some(format!("{REDIRECTS_FILE} crosses a symlink")));
    }
    let path = root.join(REDIRECTS_FILE);
    if !path.is_file() {
        return (None, None);
    }
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => return unparseable(&oserror(&e, &path)),
    };
    if let Some(msg) = pyval::utf8_decode_error(&bytes) {
        return unparseable(&msg);
    }
    parse(&String::from_utf8(bytes).unwrap_or_default())
}

fn unparseable(m: &str) -> (Option<Redirects>, Option<String>) {
    let first = crate::util::splitlines(m)
        .first()
        .map(|s| s.to_string())
        .unwrap_or_default();
    (None, Some(format!("unparseable redirects file: {first}")))
}

/// `_parse(text)`: the YAML document and its `{version: 1, entries: [...]}` shape.
pub fn parse(text: &str) -> (Option<Redirects>, Option<String>) {
    let (data, mut budget) = match pyyaml::load_with_budget(text, &Default::default()) {
        Ok(d) => d,
        Err(e) => return unparseable(&e.0),
    };
    let shape_err = || {
        (
            None,
            Some("redirects file must be {version: 1, entries: [...]}".to_string()),
        )
    };
    let mut data = match data {
        None => return (Some(Redirects::new()), None),
        Some(YVal::Map(m)) => m,
        Some(_) => return shape_err(),
    };
    let version_ok = match get(&data, "version") {
        Some(YVal::Int(1)) | Some(YVal::Bool(true)) => true,
        Some(YVal::Float(f)) => *f == 1.0,
        _ => false,
    };
    let entries_ok = matches!(get(&data, "entries"), None | Some(YVal::Seq(_)));
    if !version_ok || !entries_ok {
        return shape_err();
    }
    let mut entries = Vec::new();
    if let Some(pos) = data
        .iter()
        .rposition(|(k, _)| matches!(k, YVal::Str(s) if s == "entries"))
        && let YVal::Seq(items) = &mut data[pos].1
    {
        for item in items.iter_mut() {
            if let YVal::Map(fields) = item {
                for (k, v) in fields.iter_mut() {
                    if let (YVal::Str(k), YVal::Timestamp(t)) = (&*k, &*v)
                        && (k == "moved_at" || k == "restored_at")
                    {
                        *v = YVal::Str(isoformat(t));
                    }
                }
            }
            match budget.convert(item) {
                Ok(value) => entries.push(value),
                Err(e) => return unparseable(&e.0),
            }
        }
    }
    (Some(Redirects { version: 1, entries }), None)
}

const ORDER: [&str; 7] = [
    "from",
    "to",
    "moved_at",
    "reason",
    "migration_id",
    "moved_by",
    "restored_at",
];

pub fn dump(red: &Redirects) -> String {
    let mut rows = Vec::new();
    for e in &red.entries {
        // Python raises on a non-mapping entry; such entries are dropped here.
        let Some(e) = e.as_object() else {
            continue;
        };
        let mut row = Obj::new();
        for k in ORDER {
            if let Some(v) = e.get(k) {
                row.insert(k.into(), v.clone());
            }
        }
        for (k, v) in e {
            if !ORDER.contains(&k.as_str()) {
                row.insert(k.clone(), v.clone());
            }
        }
        rows.push(Value::Object(row));
    }
    let doc = json!({"version": 1, "entries": rows});
    "# Atlas redirects (append-only). Managed by atlas mv / atlas jdex migrate.\n".to_string()
        + &crate::pyyaml_dump::safe_dump(
            &doc,
            &crate::pyyaml_dump::DumpOpts {
                sort_keys: false,
                allow_unicode: true,
                default_flow_style: false,
                width: 80,
            },
        )
}

pub fn save(root: &Path, red: &Redirects) -> Result<(), RedirectError> {
    if has_symlink_component(root, &[REDIRECTS_FILE]) {
        return Err(RedirectError(format!("{REDIRECTS_FILE} crosses a symlink")));
    }
    let path = root.join(REDIRECTS_FILE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| RedirectError(oserror(&e, parent)))?;
    }
    std::fs::write(&path, dump(red)).map_err(|e| RedirectError(oserror(&e, &path)))
}

/// `_map` (also the `{str(e["from"]): str(e["to"])}` callers build): ordered `str(from) -> str(to)` over mapping entries.
pub struct Mapping {
    pub order: Vec<String>,
    pub to: HashMap<String, String>,
}

pub fn map_entries(entries: &[&Obj]) -> Mapping {
    let mut m = Mapping {
        order: Vec::new(),
        to: HashMap::new(),
    };
    for e in entries {
        let (Some(f), Some(t)) = (e.get("from"), e.get("to")) else {
            continue;
        };
        let f = pyval::str_(f);
        if !m.to.contains_key(&f) {
            m.order.push(f.clone());
        }
        m.to.insert(f, pyval::str_(t));
    }
    m
}

pub fn step(mapping: &Mapping, path: &str) -> Option<String> {
    if let Some(t) = mapping.to.get(path) {
        return Some(t.clone());
    }
    let mut best: Option<&str> = None;
    for src in &mapping.order {
        if path.starts_with(&format!("{src}/")) && best.is_none_or(|b| src.len() > b.len()) {
            best = Some(src);
        }
    }
    let best = best?;
    Some(format!("{}{}", mapping.to[best], &path[best.len()..]))
}

fn safe_path(root: &Path, path: &str) -> bool {
    path_problem_str(path).is_none() && !has_symlink_component(root, &[path])
}

/// Resolve a historical address: live path wins, else follow active entries.
/// Returns `(path or None, hops)`; errors on a cycle or an over-long chain.
pub fn resolve(
    red: &Redirects,
    root: &Path,
    path: &str,
    max_hops: usize,
    live_first: bool,
) -> Result<(Option<String>, usize), RedirectError> {
    if !safe_path(root, path) {
        return Ok((None, 0));
    }
    if live_first && root.join(path).exists() {
        return Ok((Some(path.to_string()), 0));
    }
    let mapping = map_entries(&red.active());
    let mut seen: HashSet<String> = HashSet::from([path.to_string()]);
    let mut cur = path.to_string();
    for hop in 1..=max_hops {
        let Some(nxt) = step(&mapping, &cur) else {
            return Ok((None, hop - 1));
        };
        if !safe_path(root, &nxt) {
            return Ok((None, hop));
        }
        if seen.contains(&nxt) {
            return Err(RedirectError(format!("redirect cycle at {nxt}")));
        }
        seen.insert(nxt.clone());
        cur = nxt;
        if root.join(&cur).exists() {
            return Ok((Some(cur), hop));
        }
    }
    Err(RedirectError(format!("redirect chain longer than {max_hops} hops")))
}

pub fn resolve_path(root: &Path, path: &str) -> Option<String> {
    let (red, err) = load(root);
    match red {
        Some(red) if err.is_none() => resolve(&red, root, path, MAX_HOPS, true).ok().and_then(|r| r.0),
        _ => (safe_path(root, path) && root.join(path).exists()).then(|| path.to_string()),
    }
}

/// `(critical, warnings)` REDIRECT-* findings for the store's redirects file.
pub fn validate(root: &Path, store_key: Option<&str>) -> (Vec<Obj>, Vec<Obj>) {
    let (red, err) = load(root);
    let mut critical: Vec<Obj> = Vec::new();
    let mut warnings: Vec<Obj> = Vec::new();
    let mk = |code: &str, msg: &str| finding(code, "critical", REDIRECTS_FILE, msg, store_key, None, Obj::new());
    if let Some(err) = err {
        critical.push(mk("REDIRECT-MALFORMED", &err));
        return (critical, warnings);
    }
    if crate::core::gitcmd::head_commit(root).is_some() {
        check_history(root, red.as_ref(), &mut critical, &mk);
    }
    let Some(red) = red else {
        return (critical, warnings);
    };
    let mut active_from: HashSet<String> = HashSet::new();
    for (i, e) in red.entries.iter().enumerate() {
        let Some(e) = e.as_object() else {
            critical.push(mk("REDIRECT-MALFORMED", &format!("entries[{i}] must be a mapping")));
            continue;
        };
        let missing: Vec<&str> = ["from", "to", "moved_at", "reason"]
            .into_iter()
            .filter(|k| !e.contains_key(*k))
            .collect();
        if !missing.is_empty() {
            critical.push(mk(
                "REDIRECT-MALFORMED",
                &format!("entries[{i}] missing {}", missing.join(", ")),
            ));
            continue;
        }
        for key in ["from", "to"] {
            if let Some(why) = path_problem(&e[key]) {
                let code = if why == "must not be absolute" || why == "must not contain .." {
                    "REDIRECT-ESCAPE"
                } else {
                    "REDIRECT-MALFORMED"
                };
                critical.push(mk(code, &format!("entries[{i}].{key} {why}")));
            }
        }
        let is_date = |v: &Value| matches!(v, Value::String(s) if DATE_RE.is_match(s));
        if !is_date(&e["moved_at"]) {
            critical.push(mk(
                "REDIRECT-MALFORMED",
                &format!("entries[{i}].moved_at must be YYYY-MM-DD"),
            ));
        }
        let reason = &e["reason"];
        let reason_s = reason.as_str();
        if !reason_s.is_some_and(|r| REASONS.contains(&r)) {
            critical.push(mk(
                "REDIRECT-MALFORMED",
                &format!("entries[{i}].reason must be one of {}", REASONS.join(", ")),
            ));
        }
        if matches!(reason_s, Some("jdex-migration" | "migration-rollback"))
            && !ULID_RE.is_match(&pyval::str_or_empty(e.get("migration_id")))
        {
            critical.push(mk(
                "REDIRECT-MALFORMED",
                &format!(
                    "entries[{i}].migration_id (ULID) is required for reason {}",
                    pyval::str_(reason)
                ),
            ));
        }
        if e.get("restored_at").is_some_and(|v| !v.is_null()) && !is_date(&e["restored_at"]) {
            critical.push(mk(
                "REDIRECT-MALFORMED",
                &format!("entries[{i}].restored_at must be YYYY-MM-DD"),
            ));
        }
        if pyval::truthy_opt(e.get("restored_at")) {
            continue;
        }
        let src = pyval::str_(&e["from"]);
        if active_from.contains(&src) {
            critical.push(mk(
                "REDIRECT-MALFORMED",
                &format!("entries[{i}].from {src} appears more than once without restored_at"),
            ));
        }
        active_from.insert(src);
    }
    if !critical.is_empty() {
        return (critical, warnings);
    }
    let mapping = map_entries(&red.active());
    for src in &mapping.order {
        let dst = &mapping.to[src];
        if root.join(src).exists() {
            critical.push(mk(
                "REDIRECT-ADDRESS-REUSE",
                &format!("historical address {src} is reused by a live artifact"),
            ));
        }
        let (final_, hops) = match resolve(&red, root, src, MAX_HOPS, false) {
            Ok(r) => r,
            Err(e) => {
                critical.push(mk("REDIRECT-CYCLE", &format!("{src}: {e}")));
                continue;
            }
        };
        if final_.is_none() {
            critical.push(mk(
                "REDIRECT-DANGLING",
                &format!("{src} -> {dst} does not resolve to a live path"),
            ));
            continue;
        }
        if hops > 1 {
            warnings.push(finding(
                "REDIRECT-CHAIN",
                "warning",
                REDIRECTS_FILE,
                &format!("{src} needs {hops} hops (flatten on next move)"),
                store_key,
                Some(false),
                Obj::new(),
            ));
        }
    }
    (critical, warnings)
}

/// Committed entries are append-only: each must survive unchanged (`from`,
/// `moved_at`, `reason`, `migration_id`) at the same index in the current file.
fn check_history(root: &Path, red: Option<&Redirects>, critical: &mut Vec<Obj>, mk: &dyn Fn(&str, &str) -> Obj) {
    use crate::core::gitcmd;
    let revisions = gitcmd::out(root, &["log", "--format=%H", "--", REDIRECTS_FILE], true).unwrap_or_default();
    for rev in revisions.lines() {
        let spec = format!("{rev}:{REDIRECTS_FILE}");
        let Ok(shown) = gitcmd::git(root, &["show", &spec], false, None) else {
            continue;
        };
        // Python decodes with surrogateescape; such text fails the YAML reader.
        let Ok(text) = String::from_utf8(shown.stdout) else {
            continue;
        };
        let (Some(previous), _) = parse(text.trim()) else {
            continue;
        };
        for (i, old) in previous.entries.iter().enumerate() {
            let Some(old) = old.as_object() else {
                continue;
            };
            let current = red.and_then(|r| r.entries.get(i)).and_then(Value::as_object);
            let changed = match current {
                None => true,
                Some(cur) => ["from", "moved_at", "reason", "migration_id"]
                    .iter()
                    .any(|k| !pyval::eq(old.get(*k).unwrap_or(&Value::Null), cur.get(*k).unwrap_or(&Value::Null))),
            };
            if changed {
                critical.push(mk(
                    "REDIRECT-MALFORMED",
                    &format!("committed redirect entries[{i}] was removed or changed"),
                ));
                break;
            }
        }
        if !critical.is_empty() {
            break;
        }
    }
}

/// Append `src -> dst` and flatten earlier entries that pointed at `src` (or
/// inside it). `extra` pairs with a `null` value are dropped (Python `None`).
pub fn append(
    red: Option<Redirects>,
    src: &str,
    dst: &str,
    moved_at: &str,
    reason: &str,
    extra: &[(&str, Value)],
) -> (Redirects, usize) {
    let mut red = red.unwrap_or_default();
    let mut flattened = 0;
    let prefix = format!("{src}/");
    for e in red.entries.iter_mut() {
        let Value::Object(e) = e else {
            continue;
        };
        if pyval::truthy_opt(e.get("restored_at")) {
            continue;
        }
        let to = pyval::str_or_empty(e.get("to"));
        if to == src || to.starts_with(&prefix) {
            e.insert("to".into(), json!(format!("{dst}{}", &to[src.len()..])));
            flattened += 1;
        }
    }
    let mut entry = Obj::new();
    entry.insert("from".into(), json!(src));
    entry.insert("to".into(), json!(dst));
    entry.insert("moved_at".into(), json!(moved_at));
    entry.insert("reason".into(), json!(reason));
    for (k, v) in extra {
        if !v.is_null() {
            entry.insert((*k).to_string(), v.clone());
        }
    }
    red.entries.push(Value::Object(entry));
    (red, flattened)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_resolve_validate() {
        let root = pyval::test_dir("redirects");
        std::fs::create_dir_all(root.join(".atlas")).unwrap();
        std::fs::create_dir_all(root.join("c")).unwrap();
        std::fs::write(root.join("c/p.md"), "x").unwrap();
        std::fs::write(
            root.join(REDIRECTS_FILE),
            "version: 1\nentries:\n- {from: a, to: b, moved_at: 2024-01-02, reason: renamed}\n\
             - {from: b, to: c, moved_at: '2024-01-03', reason: renamed}\n",
        )
        .unwrap();
        let (red, err) = load(&root);
        assert!(err.is_none());
        let red = red.unwrap();
        assert_eq!(red.entries[0]["moved_at"], "2024-01-02");
        assert_eq!(
            resolve(&red, &root, "a/p.md", MAX_HOPS, true).unwrap(),
            (Some("c/p.md".into()), 2)
        );
        let (crit, warn) = validate(&root, None);
        assert!(crit.is_empty(), "{crit:?}");
        assert_eq!(warn[0]["msg"], "a needs 2 hops (flatten on next move)");
        let (red2, n) = append(
            Some(red),
            "c",
            "d",
            "2024-02-01",
            "renamed",
            &[("moved_by", Value::Null)],
        );
        assert_eq!(n, 1);
        assert_eq!(red2.entries[1]["to"], "d");
        assert_eq!(path_problem(&json!("e\u{301}")), Some("must be Unicode NFC"));
        assert_eq!(path_problem(&json!("C:x")), Some("must not be absolute"));
        assert!(!is_inbox_path("A10.01 Inbox/x"));
        assert!(is_inbox_path("x/10.01 Inbox") && is_inbox_path("A10.11.01"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn committed_entries_are_append_only() {
        // Expected findings match Python `redirects.validate` on the same history.
        let root = pyval::test_dir("redirects-history");
        let git = |args: &[&str]| crate::core::gitcmd::out(&root, args, true).unwrap();
        git(&["init", "-q"]);
        std::fs::create_dir_all(root.join(".atlas")).unwrap();
        std::fs::create_dir_all(root.join("b/10.01 Inbox")).unwrap();
        std::fs::write(root.join("b/10.01 Inbox/p.md"), "x").unwrap();
        let first = "version: 1\nentries:\n- {from: a, to: b/10.01 Inbox, moved_at: '2024-01-02', reason: renamed}\n";
        std::fs::write(root.join(REDIRECTS_FILE), first).unwrap();
        git(&["add", "-A"]);
        git(&["-c", "user.name=T", "-c", "user.email=t@e", "commit", "-q", "-m", "one"]);
        // A link into an inbox is no longer a finding.
        assert_eq!(validate(&root, None), (vec![], vec![]));
        std::fs::write(
            root.join(REDIRECTS_FILE),
            "version: 1\nentries:\n- {from: a, to: b/10.01 Inbox, moved_at: '2024-01-03', reason: renamed}\n",
        )
        .unwrap();
        let (crit, _) = validate(&root, Some("k"));
        assert_eq!(crit.len(), 1);
        assert_eq!(crit[0]["msg"], "committed redirect entries[0] was removed or changed");
        assert_eq!(crit[0]["store_key"], "k");
        std::fs::write(root.join(REDIRECTS_FILE), "").unwrap();
        assert_eq!(
            validate(&root, None).0[0]["msg"],
            "committed redirect entries[0] was removed or changed"
        );
        std::fs::write(
            root.join(REDIRECTS_FILE),
            format!("{first}- {{from: c, to: b, moved_at: '2024-01-04', reason: renamed}}\n"),
        )
        .unwrap();
        assert!(validate(&root, None).0.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}

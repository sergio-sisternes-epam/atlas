//! Port of `scripts/atlas_cli/core/eligibility.py`: one function decides
//! which pages any recall backend may read.

use std::io::{BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::core::capabilities::{RULES_VERSION, effective, file_digest};
use crate::core::frontmatter::{MAX_FRONTMATTER_BYTES, read_page, split_fm, split_fm_v2};
use crate::core::index_location::{self, IndexLocationError};
use crate::core::paths;
use crate::core::pyval;
use crate::core::recall_config::schema_version;
use crate::core::schema::{find_contract_path, staging_dir_name};
use crate::core::{fleet_policy, jdex, raw};
use crate::pyjson::{self, Opts};

type Obj = Map<String, Value>;

pub const EXIT_STATES: [&str; 3] = ["terminated", "deprecated", "superseded"];
pub const MANIFEST_VERSION: i64 = 1;
pub const PAGE_CACHE_VERSION: i64 = 1;
pub const PAGE_CACHE_NAME: &str = "page-cache.json";
pub const RACY_WINDOW_NS: i128 = 2_000_000_000;

/// `EligibilityError`; the payload is `str(e)`.
#[derive(Clone, Debug, PartialEq)]
pub struct EligibilityError(pub String);

impl std::fmt::Display for EligibilityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn or_str(v: Option<&Value>) -> String {
    pyval::str_or_empty(v.filter(|v| pyval::truthy(v)))
}

fn is_exit(meta: &Obj) -> bool {
    ["kva", "status"]
        .iter()
        .any(|key| EXIT_STATES.contains(&pyval::strip(&or_str(meta.get(*key))).to_lowercase().as_str()))
}

fn historical_prefixes(root: &Path, schema: Option<&Obj>) -> Result<(Vec<String>, Option<String>), EligibilityError> {
    let eff = effective(schema);
    if !pyval::truthy_opt(eff.jdex.get("enabled")) {
        return Ok((Vec::new(), None));
    }
    let (reg, err) = jdex::load_registry(root, schema);
    let Some(reg) = reg else {
        return Err(EligibilityError(format!(
            "JDex registry unreadable: {}",
            err.unwrap_or_else(|| "None".into())
        )));
    };
    let registry = pyval::str_or_empty(eff.jdex.get("registry"));
    Ok((jdex::closed_folders(root, &reg), file_digest(&root.join(registry))))
}

fn freshness_key(path: &Path) -> std::io::Result<Value> {
    let st = std::fs::metadata(path)?;
    let mtime = st.mtime() as i128 * 1_000_000_000 + st.mtime_nsec() as i128;
    let ctime = st.ctime() as i128 * 1_000_000_000 + st.ctime_nsec() as i128;
    Ok(json!([st.dev(), st.ino(), st.size(), mtime as i64, ctime as i64]))
}

fn cache_header(schema: Option<&Obj>, version: &str) -> Value {
    json!({
        "version": PAGE_CACHE_VERSION,
        "rules_version": RULES_VERSION,
        "frontmatter_version": version,
        "atlas_id": or_str(schema.and_then(|s| s.get("atlas_id"))),
    })
}

fn cache_path(root: &Path) -> Result<PathBuf, IndexLocationError> {
    Ok(manifest_path(root)?.with_file_name(PAGE_CACHE_NAME))
}

fn load_page_cache(root: &Path, header: &Value) -> Obj {
    let Ok(path) = cache_path(root) else {
        return Obj::new();
    };
    if path.is_symlink() {
        return Obj::new();
    }
    let Ok(bytes) = std::fs::read(&path) else {
        return Obj::new();
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Obj::new();
    };
    let Ok(Value::Object(mut data)) = crate::core::jsonutil::loads(&text) else {
        return Obj::new();
    };
    if data.get("header").is_none_or(|h| !pyval::eq(h, header)) {
        return Obj::new();
    }
    match data.remove("entries") {
        Some(Value::Object(e)) => e,
        _ => Obj::new(),
    }
}

/// `tempfile.mkstemp(prefix=, suffix=, dir=)`: create a unique file exclusively.
pub(crate) fn mkstemp(dir: &Path, prefix: &str, suffix: &str) -> std::io::Result<(std::fs::File, PathBuf)> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut last = None;
    for _ in 0..100 {
        let p = dir.join(format!("{prefix}{}{suffix}", &pyval::uuid4_hex()[..8]));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&p)
        {
            Ok(f) => return Ok((f, p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("No usable temporary file name found")))
}

fn write_replace(dir: &Path, prefix: &str, path: &Path, data: &str) -> std::io::Result<()> {
    use std::io::Write;
    let (mut f, tmp) = mkstemp(dir, prefix, ".tmp")?;
    let res = f.write_all(data.as_bytes()).and_then(|_| f.flush()).and_then(|_| {
        drop(f);
        std::fs::rename(&tmp, path)
    });
    let _ = std::fs::remove_file(&tmp);
    res
}

fn save_page_cache(root: &Path, header: &Value, entries: &Obj) {
    let Ok(path) = cache_path(root) else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let body = json!({"header": header, "entries": entries});
    let text = pyjson::dumps_with(&body, &Opts::default().sorted().compact());
    let _ = write_replace(parent, ".page-cache-", &path, &text);
}

fn classify(path: &Path, version: &str) -> &'static str {
    let meta = read_page(path, version).map(|(m, _)| m).unwrap_or_default();
    if pyval::strip(&or_str(meta.get("type"))).to_lowercase() == "raw" {
        return "raw";
    }
    if is_exit(&meta) {
        return "exit";
    }
    "page"
}

/// `stream.readline(limit)` on a binary stream.
fn readline(r: &mut impl BufRead, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    while out.len() < limit {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        let want = limit - out.len();
        match buf.iter().take(want).position(|b| *b == b'\n') {
            Some(i) => {
                out.extend_from_slice(&buf[..=i]);
                r.consume(i + 1);
                break;
            }
            None => {
                let n = buf.len().min(want);
                out.extend_from_slice(&buf[..n]);
                r.consume(n);
            }
        }
    }
    Ok(out)
}

fn rstrip_crlf(b: &[u8]) -> &[u8] {
    let mut end = b.len();
    while end > 0 && (b[end - 1] == b'\r' || b[end - 1] == b'\n') {
        end -= 1;
    }
    &b[..end]
}

fn cached_page_is_raw(path: &Path, version: &str) -> Option<bool> {
    let mut stream = BufReader::new(std::fs::File::open(path).ok()?);
    let limit = MAX_FRONTMATTER_BYTES + 5;
    let first = readline(&mut stream, limit).ok()?;
    if rstrip_crlf(&first) != b"---" {
        if first.starts_with(b"---") {
            return None;
        }
        return Some(false);
    }
    let mut data = first;
    while data.len() <= MAX_FRONTMATTER_BYTES {
        let line = readline(&mut stream, limit - data.len()).ok()?;
        if line.is_empty() {
            return Some(false);
        }
        data.extend_from_slice(&line);
        if rstrip_crlf(&line) == b"---" {
            let text = String::from_utf8_lossy(&data).into_owned();
            let meta = if pyval::strip(version) == "2.0" {
                split_fm_v2(&text).ok()?.0
            } else {
                split_fm(&text).0
            };
            return Some(pyval::strip(&or_str(meta.get("type"))).to_lowercase() == "raw");
        }
    }
    None
}

/// Count files under `dir` (`rglob("*")` + `is_file()`; symlinked dirs are not walked).
fn count_files(dir: &Path) -> usize {
    let mut n = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() {
                n += 1;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(p);
            }
        }
    }
    n
}

fn now_ns() -> i128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0)
}

/// `compute(root, schema, policy_digest, cache=, save_cache=)`.
pub fn compute(
    root: &Path,
    schema: Option<&Obj>,
    policy_digest: Option<&str>,
    cache: bool,
    save_cache: bool,
) -> Result<Obj, EligibilityError> {
    let jdex_on = pyval::truthy_opt(effective(schema).jdex.get("enabled"));
    let (closed, registry_digest) = historical_prefixes(root, schema)?;
    let paths_ = crate::core::projection::eligible_paths(root, schema);
    let (envelopes, payloads) = raw::iter_raw_files(root, true, "staging");
    let version = match schema {
        Some(s) if !s.is_empty() => schema_version(Some(s)),
        _ => "1.0".to_string(),
    };
    let staging = staging_dir_name(schema);
    let staging_dir = root.join(&staging);
    let root_resolved = paths::resolve(root);
    let staging_resolved = paths::resolve(&staging_dir);
    let staging_count = if staging_dir.is_dir() {
        count_files(&staging_dir)
    } else {
        0
    };
    let mut default: Vec<String> = Vec::new();
    let mut historical: Vec<String> = Vec::new();
    let mut exits: Vec<(String, bool)> = Vec::new();
    let mut c_raw = envelopes.len() + payloads.len();
    let (mut c_closed, mut c_archive, mut c_exits, mut c_log) = (0usize, 0usize, 0usize, 0usize);
    let header = cache_header(schema, &version);
    let cached = if cache {
        load_page_cache(root, &header)
    } else {
        Obj::new()
    };
    let mut entries = Obj::new();
    let racy_after = now_ns() - RACY_WINDOW_NS;
    for path in &paths_ {
        let r = paths::rel(root, path);
        let target = paths::resolve(path);
        if !target.starts_with(&root_resolved) || target.starts_with(&staging_resolved) {
            continue;
        }
        if r.ends_with(".raw.md") {
            continue;
        }
        if path.file_name().is_some_and(|n| n == "log.md") {
            c_log += 1;
            continue;
        }
        let mut is_hist = false;
        if closed.iter().any(|c| r == *c || r.starts_with(&format!("{c}/"))) {
            c_closed += 1;
            is_hist = true;
        } else if jdex_on && jdex::is_archive_path(&r) {
            c_archive += 1;
            is_hist = true;
        }
        let key = if cache { freshness_key(path).ok() } else { None };
        let hit_class = key
            .as_ref()
            .and_then(|_| cached.get(&r))
            .and_then(Value::as_object)
            .filter(|h| h.get("key") == key.as_ref())
            .and_then(|h| h.get("class"))
            .and_then(Value::as_str)
            .filter(|c| ["raw", "exit", "page"].contains(c));
        let kind: &str = match hit_class {
            Some("page") => match cached_page_is_raw(path, &version) {
                None => classify(path, &version),
                Some(true) => "raw",
                Some(false) => "page",
            },
            Some("raw") => "raw",
            Some(_) => "exit",
            None => classify(path, &version),
        };
        if let Some(k) = &key {
            let mt = k[3].as_i64().unwrap_or(0) as i128;
            let ct = k[4].as_i64().unwrap_or(0) as i128;
            if mt.max(ct) < racy_after {
                entries.insert(r.clone(), json!({"key": k, "class": kind}));
            }
        }
        match kind {
            "raw" => c_raw += 1,
            "exit" => {
                c_exits += 1;
                exits.push((r, is_hist));
            }
            _ if is_hist => historical.push(r),
            _ => default.push(r),
        }
    }
    if cache && save_cache && !pyval::map_eq(&entries, &cached) {
        save_page_cache(root, &header, &entries);
    }
    let contract_path = find_contract_path(root).ok();
    default.sort();
    historical.sort();
    exits.sort_by(|a, b| a.0.cmp(&b.0));
    let mut manifest = Obj::new();
    manifest.insert("version".into(), json!(MANIFEST_VERSION));
    manifest.insert("atlas_id".into(), json!(or_str(schema.and_then(|s| s.get("atlas_id")))));
    manifest.insert("store_revision".into(), json!(crate::core::gitcmd::head_tree(root)));
    manifest.insert(
        "contract_digest".into(),
        json!(contract_path.and_then(|p| file_digest(&p))),
    );
    manifest.insert("policy_digest".into(), json!(policy_digest));
    manifest.insert("registry_digest".into(), json!(registry_digest));
    manifest.insert("rules_version".into(), json!(RULES_VERSION));
    manifest.insert(
        "generated_at".into(),
        json!(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()),
    );
    manifest.insert("default".into(), json!(default));
    manifest.insert("historical_extra".into(), json!(historical));
    manifest.insert(
        "exits_extra".into(),
        Value::Array(
            exits
                .into_iter()
                .map(|(p, h)| json!({"path": p, "historical": h}))
                .collect(),
        ),
    );
    manifest.insert(
        "excluded_counts".into(),
        json!({"raw": c_raw, "staging": staging_count, "closed_id": c_closed, "archive": c_archive, "exits": c_exits, "log": c_log}),
    );
    let d = digest(&manifest);
    manifest.insert("digest".into(), json!(d));
    Ok(manifest)
}

/// `digest(manifest)`.
pub fn digest(manifest: &Obj) -> String {
    let body: Obj = manifest
        .iter()
        .filter(|(k, _)| *k != "generated_at" && *k != "digest")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let text = pyjson::dumps_with(&Value::Object(body), &Opts::default().sorted().compact());
    format!("sha256:{}", crate::util::sha256_hex(text.as_bytes()))
}

type PathSet = std::collections::BTreeSet<String>;

/// `allowed_paths(manifest, include_archived, include_exits)` -> `(allowed, historical)`.
pub fn allowed_paths(manifest: &Obj, include_archived: bool, include_exits: bool) -> (PathSet, PathSet) {
    let strs = |k: &str| -> PathSet {
        manifest
            .get(k)
            .and_then(Value::as_array)
            .map(|a| a.iter().map(pyval::str_).collect())
            .unwrap_or_default()
    };
    let mut allowed = strs("default");
    let mut historical = PathSet::new();
    if include_archived {
        historical = strs("historical_extra");
        allowed.extend(historical.iter().cloned());
    }
    if include_exits {
        for e in manifest
            .get("exits_extra")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
        {
            let hist = pyval::truthy_opt(e.get("historical"));
            if hist && !include_archived {
                continue;
            }
            let p = pyval::str_or_empty(e.get("path"));
            allowed.insert(p.clone());
            if hist {
                historical.insert(p);
            }
        }
    }
    (allowed, historical)
}

/// `manifest_path(root)`.
pub fn manifest_path(root: &Path) -> Result<PathBuf, IndexLocationError> {
    let loc = index_location::resolve(root)?;
    let base = loc.project_root.join(index_location::INDEXES_REL);
    let parent = base.parent().map(Path::to_path_buf).unwrap_or_else(|| base.clone());
    for guarded in [&parent, &base] {
        if guarded.is_symlink() {
            return Err(IndexLocationError::new(format!(
                "{} must not be a symlink",
                paths::s(guarded)
            )));
        }
    }
    let mut path = base.join("eligibility");
    for part in index_location::safe_id_path(&loc.atlas_id)? {
        path.push(part);
    }
    path.push("eligibility.json");
    index_location::reject_symlink_escape(&base, &path)?;
    Ok(path)
}

/// `write(root, manifest)`; `Err` is `str(e)`.
pub fn write(root: &Path, manifest: &Obj) -> Result<PathBuf, String> {
    let path = manifest_path(root).map_err(|e| e.to_string())?;
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    std::fs::create_dir_all(&parent).map_err(|e| crate::core::jsonutil::oserror(&e, &parent))?;
    let text = pyjson::dumps_with(&Value::Object(manifest.clone()), &Opts::indent(2).unicode()) + "\n";
    write_replace(&parent, ".eligibility-", &path, &text).map_err(|e| e.to_string())?;
    Ok(path)
}

/// `read(root)`.
pub fn read(root: &Path) -> Option<Obj> {
    let path = manifest_path(root).ok()?;
    let text = String::from_utf8(std::fs::read(path).ok()?).ok()?;
    match crate::core::jsonutil::loads(&text) {
        Ok(Value::Object(m)) if m.get("version").is_some_and(|v| pyval::eq(v, &json!(MANIFEST_VERSION))) => Some(m),
        _ => None,
    }
}

/// `for_recall(root, schema)` -> `(manifest, "manifest" | "computed")`.
pub fn for_recall(root: &Path, schema: Option<&Obj>) -> Result<(Obj, &'static str), EligibilityError> {
    let fresh = compute(root, schema, None, true, false)?;
    if let Some(stored) = read(root) {
        let same = |k: &str| {
            pyval::eq(
                stored.get(k).unwrap_or(&Value::Null),
                fresh.get(k).unwrap_or(&Value::Null),
            )
        };
        if [
            "store_revision",
            "contract_digest",
            "registry_digest",
            "rules_version",
            "default",
            "historical_extra",
            "exits_extra",
        ]
        .iter()
        .all(|k| same(k))
        {
            return Ok((stored, "manifest"));
        }
    }
    Ok((fresh, "computed"))
}

/// `is_active(root, schema, manifest=None)`.
pub fn is_active(root: &Path, schema: Option<&Obj>, manifest: Option<&Obj>) -> bool {
    if crate::core::capabilities::has_capabilities(schema)
        || root.join(crate::core::redirects::REDIRECTS_FILE).is_file()
    {
        return true;
    }
    if let Some(m) = manifest {
        let raw = m
            .get("excluded_counts")
            .and_then(Value::as_object)
            .and_then(|c| c.get("raw"));
        if pyval::truthy_opt(raw) || pyval::truthy_opt(m.get("historical_extra")) {
            return true;
        }
    } else {
        let (e, p) = raw::iter_raw_files(root, true, "staging");
        if !e.is_empty() || !p.is_empty() {
            return true;
        }
    }
    fleet_policy::resolve_binding(None, root).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readline_honours_limit_and_newline() {
        let mut r = std::io::Cursor::new(b"ab\ncdef".to_vec());
        assert_eq!(readline(&mut r, 10).unwrap(), b"ab\n");
        assert_eq!(readline(&mut r, 2).unwrap(), b"cd");
        assert_eq!(readline(&mut r, 10).unwrap(), b"ef");
        assert!(readline(&mut r, 10).unwrap().is_empty());
    }

    #[test]
    fn digest_ignores_generated_at() {
        let mut m = Obj::new();
        m.insert("version".into(), json!(1));
        m.insert("generated_at".into(), json!("x"));
        let a = digest(&m);
        m.insert("generated_at".into(), json!("y"));
        assert_eq!(a, digest(&m));
        assert!(a.starts_with("sha256:"));
    }
}

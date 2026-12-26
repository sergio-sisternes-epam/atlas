//! Port of `scripts/atlas_cli/core/drivers/tgrep.py`: tgrep coarse driver
//! (argv subprocess, Atlas-owned on-disk index, never serve).

use crate::core::drivers::scan::tokenise;
use crate::core::drivers::subprocess_env::external_driver_env;
use crate::core::frontmatter::is_raw_type;
use crate::core::gitcmd;
use crate::core::ignore_guard::ensure_indexes_ignored;
use crate::core::index_location::{self, IndexLocationError};
use crate::core::index_publish;
use crate::core::jsonutil::oserror;
use crate::core::paths::{self, join_under, mesh_symlink, note_skipped_symlink};
use crate::core::projection::{ProjectedPage, SKIP_TOP};
use crate::core::schema::{Schema, staging_dir_name};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub type Obj = Map<String, Value>;

pub const PIN: &str = "d55b022023518646c90742f4761488dc95633b73";
pub const MISSING: &str = "unsupported_capability: tgrep_binary_missing";
pub const SERVE_FORBIDDEN: &str = "tgrep_serve_forbidden";
pub const SERVE_DETECTED: &str = "tgrep_serve_detected";
pub const NO_INDEX_FORBIDDEN: &str = "tgrep_no_index_forbidden";
pub const TIMEOUT: &str = "tgrep_timeout";
pub const INDEX_NAME: &str = "tgrep";
pub const DRIVER_TYPE: &str = "tgrep";
pub const DIGEST_NAME: &str = "generation.json";
pub const INDEX_TIMEOUT_SEC: u64 = 120;
pub const SEARCH_TIMEOUT_SEC: u64 = 30;

#[derive(Debug, Clone, PartialEq)]
pub struct TgrepError(pub String);

impl std::fmt::Display for TgrepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn find_binary() -> Option<PathBuf> {
    crate::util::which("tgrep")
}

/// `capability(binary, store)`; `binary=None` means "look it up".
pub fn capability(binary: Option<Option<&Path>>, store: Option<&Path>) -> Result<Obj, IndexLocationError> {
    let resolved: Option<PathBuf> = match binary {
        None => find_binary(),
        Some(b) => b.map(Path::to_path_buf),
    };
    let mut index = Value::String(format!("{}/{DRIVER_TYPE}/<atlas-id>", index_location::INDEXES_REL));
    let mut location: Option<Value> = None;
    if let Some(store) = store {
        let where_ = index_location::describe(store, DRIVER_TYPE)?;
        if crate::core::pyval::truthy(&where_["index_dir"]) {
            index = where_["index_dir"].clone();
        }
        location = Some(where_["index_location"].clone());
    }
    let mut out = Obj::new();
    out.insert("id".into(), json!("tgrep"));
    out.insert("stages".into(), json!(["coarse"]));
    out.insert("supported".into(), json!(true));
    out.insert("pin".into(), json!(PIN));
    out.insert("binary".into(), json!(resolved.as_ref().map(|p| paths::s(p))));
    out.insert("requires".into(), json!(["disk_only_indexed_search", "tgrep_binary"]));
    out.insert("serve".into(), json!(false));
    out.insert("index".into(), index.clone());
    out.insert(
        "reason".into(),
        json!(if resolved.is_some() {
            "ok"
        } else {
            "tgrep binary not on PATH"
        }),
    );
    if let Some(loc) = location {
        out.insert("index_dir".into(), index);
        out.insert("index_location".into(), loc);
    }
    Ok(out)
}

pub fn index_dir(store: &Path) -> Result<PathBuf, TgrepError> {
    index_location::index_dir(store, DRIVER_TYPE).map_err(|e| TgrepError(format!("tgrep_index_escape: {}", e.msg)))
}

pub fn legacy_index_dir(store: &Path) -> Result<PathBuf, TgrepError> {
    index_location::legacy_dir(store, DRIVER_TYPE).map_err(|e| TgrepError(e.msg))
}

fn rel(store: &Path, raw: &str) -> Option<String> {
    let text = crate::core::pyval::strip(raw);
    if text.is_empty() {
        return None;
    }
    let path = Path::new(text);
    if path.is_absolute() {
        let r = paths::resolve(path);
        return r
            .strip_prefix(paths::resolve(store))
            .ok()
            .map(|p| paths::s(p).replace('\\', "/"));
    }
    // PurePath normalisation: drop "." segments and duplicate slashes.
    let norm: Vec<&str> = text.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    let posix = if norm.is_empty() {
        ".".to_string()
    } else {
        norm.join("/")
    };
    Some(posix.trim_start_matches(['.', '/']).to_string())
}

fn guard_args(args: &[String]) -> Result<Vec<String>, TgrepError> {
    if args.first().is_some_and(|a| a == "serve") {
        return Err(TgrepError(SERVE_FORBIDDEN.into()));
    }
    if args.iter().any(|a| a == "--no-index") {
        return Err(TgrepError(NO_INDEX_FORBIDDEN.into()));
    }
    Ok(args.to_vec())
}

/// Completed process (`returncode`, decoded stdout/stderr).
pub struct Completed {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Error from [`run_argv`]: a guard refusal, a timeout or an OS error.
pub enum RunError {
    Guard(TgrepError),
    Timeout,
    Os(std::io::Error),
}

pub fn run_argv(binary: &Path, args: &[String], cwd: &Path, timeout: u64) -> Result<Completed, RunError> {
    let argv = guard_args(args).map_err(RunError::Guard)?;
    let mut cmd = Command::new(binary);
    cmd.args(&argv)
        .current_dir(cwd)
        .env_clear()
        .envs(external_driver_env(&[], None));
    match gitcmd::run_capture(&mut cmd, None, Some(Duration::from_secs(timeout)), true) {
        Ok(o) => Ok(Completed {
            code: o.code,
            stdout: gitcmd::text(&o.stdout),
            stderr: gitcmd::text(&o.stderr),
        }),
        Err(e) if gitcmd::is_timeout(&e) => Err(RunError::Timeout),
        Err(e) => Err(RunError::Os(e)),
    }
}

fn detect_serve(store: &Path, dest: &Path) -> Result<(), TgrepError> {
    for path in [store.join(".tgrep").join("serve.json"), dest.join("serve.json")] {
        if mesh_symlink(&path) {
            note_skipped_symlink(&path, "tgrep serve");
            continue;
        }
        if path.is_file() {
            return Err(TgrepError(SERVE_DETECTED.into()));
        }
    }
    Ok(())
}

fn load_digest(dest: &Path) -> Option<String> {
    let meta = dest.join(DIGEST_NAME);
    if mesh_symlink(&meta) {
        note_skipped_symlink(&meta, "tgrep digest");
        return None;
    }
    if !meta.is_file() {
        return None;
    }
    let data = crate::core::jsonutil::loads(&std::fs::read_to_string(&meta).ok()?).ok()?;
    let data = data.as_object()?;
    if !data.get("complete").is_some_and(crate::core::pyval::truthy) {
        return None;
    }
    match data.get("corpus_digest") {
        Some(d) if crate::core::pyval::truthy(d) => Some(crate::core::pyval::str_(d)),
        _ => None,
    }
}

fn new_state(dest: &Path, digest: &str) -> &'static str {
    if load_digest(dest).as_deref() == Some(digest) {
        return index_location::FRESH;
    }
    if dest.exists() || paths::is_symlink_entry(dest) {
        return index_location::STALE;
    }
    index_location::MISSING
}

fn escape_err(e: IndexLocationError) -> TgrepError {
    TgrepError(format!("tgrep_index_escape: {}", e.msg))
}

/// `search` maps an `OSError`/`IndexLocationError` raised around the private corpus to this.
fn unavailable(detail: &str) -> TgrepError {
    TgrepError(format!("tgrep restricted corpus unavailable: {detail}"))
}

fn os_err(e: &std::io::Error, path: &Path) -> TgrepError {
    unavailable(&oserror(e, path))
}

fn loc_err(e: IndexLocationError) -> TgrepError {
    unavailable(&e.msg)
}

fn head240(s: &str) -> String {
    s.chars().take(240).collect()
}

/// `ensure_index(store, digest, corpus=...)`: index only the private candidate
/// corpus, never the checkout.
pub fn ensure_index(
    store: &Path,
    digest: &str,
    corpus: Option<&Path>,
    binary: Option<&Path>,
    warnings: Option<&mut Vec<Value>>,
) -> Result<(PathBuf, bool), TgrepError> {
    let dest = index_dir(store)?;
    let base = index_location::indexes_base(store).map_err(loc_err)?;
    index_location::reject_symlink_escape(&base, &dest).map_err(escape_err)?;
    detect_serve(store, &dest)?;
    let corpus = match corpus {
        Some(c) if paths::resolve(c) != paths::resolve(store) => c,
        _ => return Err(TgrepError("tgrep requires a restricted corpus".into())),
    };
    let legacy = index_location::legacy_dir(store, DRIVER_TYPE).map_err(loc_err)?;
    let choice = index_location::choose_source(new_state(&dest, digest), || {
        !paths::is_symlink_entry(&legacy) && load_digest(&legacy).as_deref() == Some(digest)
    });
    if choice == index_location::USE_NEW {
        return Ok((dest, false));
    }
    if choice == index_location::USE_LEGACY {
        detect_serve(store, &legacy)?;
        return Ok((legacy, false));
    }
    let resolved = match binary {
        Some(b) => b.to_path_buf(),
        None => find_binary().ok_or_else(|| TgrepError(MISSING.into()))?,
    };
    if let Some(g) = ensure_indexes_ignored(store)
        && g.get("level").and_then(Value::as_str) == Some("warning")
        && let Some(w) = warnings
    {
        w.push(g);
    }
    if dest.exists() {
        std::fs::remove_dir_all(&dest).map_err(|e| os_err(&e, &dest))?;
    }
    std::fs::create_dir_all(&dest).map_err(|e| os_err(&e, &dest))?;
    index_location::reject_symlink_escape(&base, &dest).map_err(escape_err)?;
    let args: Vec<String> = vec![
        "index".into(),
        paths::s(corpus),
        "--index-path".into(),
        paths::s(&dest),
        "--hidden".into(),
        "--no-ignore".into(),
    ];
    let proc = match run_argv(&resolved, &args, corpus, INDEX_TIMEOUT_SEC) {
        Ok(p) => p,
        Err(RunError::Timeout) => return Err(TgrepError(TIMEOUT.into())),
        Err(RunError::Guard(e)) => return Err(e),
        Err(RunError::Os(e)) => return Err(os_err(&e, &resolved)),
    };
    if proc.code != 0 {
        let text = if proc.stderr.is_empty() {
            &proc.stdout
        } else {
            &proc.stderr
        };
        return Err(TgrepError(format!("tgrep_index_failed: {}", head240(text))));
    }
    detect_serve(store, &dest)?;
    let doc = json!({"corpus_digest": digest, "complete": true});
    let text = crate::pyjson::dumps_with(&doc, &crate::pyjson::Opts::indent(2)) + "\n";
    let target = dest.join(DIGEST_NAME);
    std::fs::write(&target, text).map_err(|e| os_err(&e, &target))?;
    Ok((dest, true))
}

fn parse_hits(stdout: &str, store: &Path, admitted: &BTreeSet<String>) -> Vec<Value> {
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<String, i64> = HashMap::new();
    let mut snippets: HashMap<String, String> = HashMap::new();
    for line in crate::util::splitlines(stdout) {
        let line = crate::core::pyval::strip(line);
        if line.is_empty() {
            continue;
        }
        let Ok(Value::Object(rec)) = crate::core::jsonutil::loads(line) else {
            continue;
        };
        if rec.get("type").and_then(Value::as_str) != Some("match") {
            continue;
        }
        let empty = Obj::new();
        let data = rec.get("data").and_then(Value::as_object).unwrap_or(&empty);
        let mut raw = data.get("path").cloned().unwrap_or(Value::Null);
        if let Value::Object(m) = &raw {
            raw = match m.get("text") {
                Some(t) if crate::core::pyval::truthy(t) => t.clone(),
                _ => m.get("path").cloned().unwrap_or(Value::Null),
            };
        }
        let raw_s = if crate::core::pyval::truthy(&raw) {
            crate::core::pyval::str_(&raw)
        } else {
            String::new()
        };
        let Some(r) = rel(store, &raw_s).filter(|r| !r.is_empty() && admitted.contains(r)) else {
            continue;
        };
        if !counts.contains_key(&r) {
            order.push(r.clone());
        }
        *counts.entry(r.clone()).or_default() += 1;
        snippets.entry(r).or_insert_with(|| {
            let lines = data.get("lines").and_then(Value::as_object).unwrap_or(&empty);
            let text = match lines.get("text") {
                Some(t) if crate::core::pyval::truthy(t) => crate::core::pyval::str_(t),
                _ => String::new(),
            };
            let text = text.replace('\n', " ");
            crate::core::pyval::strip(&text).chars().take(160).collect()
        });
    }
    let mut hits: Vec<(i64, String)> = order.into_iter().map(|p| (counts[&p], p)).collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    hits.into_iter()
        .map(|(count, path)| {
            json!({
                "path": path,
                "score": count as f64,
                "score_orientation": "higher_better",
                "snippet": snippets.get(&path).cloned().unwrap_or_default(),
                "driver": "tgrep",
                "terms": [],
            })
        })
        .collect()
}

fn meta(store: &Path, dest: &Path, rebuilt: bool, binary: &Path) -> Result<Obj, TgrepError> {
    let mut m = Obj::new();
    m.insert("rebuilt".into(), json!(rebuilt));
    m.insert("binary".into(), json!(paths::s(binary)));
    m.insert("ephemeral".into(), json!(rebuilt));
    if dest == legacy_index_dir(store)? {
        let r = dest.strip_prefix(store).unwrap_or(dest);
        m.insert("index".into(), json!(paths::s(r).replace('\\', "/")));
        m.insert(
            "legacy_warning".into(),
            index_location::legacy_warning(store, DRIVER_TYPE).map_err(|e| TgrepError(e.msg))?,
        );
    } else {
        m.insert(
            "index".into(),
            json!(index_location::project_relative(store, dest).map_err(|e| TgrepError(e.msg))?),
        );
    }
    let loc = index_location::resolve(store).map_err(|e| TgrepError(e.msg))?;
    m.insert("index_location".into(), loc.as_dict());
    Ok(m)
}

/// `_discard_stale_corpus`: a symlink is unlinked, never followed.
fn discard_stale_corpus(corpus: &Path) -> Result<(), TgrepError> {
    let info = match std::fs::symlink_metadata(corpus) {
        Ok(i) => i,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(os_err(&e, corpus)),
    };
    if info.is_dir() {
        std::fs::remove_dir_all(corpus).map_err(|e| os_err(&e, corpus))
    } else {
        std::fs::remove_file(corpus).map_err(|e| os_err(&e, corpus))
    }
}

fn write_candidates(corpus: &Path, pages: &BTreeMap<String, &ProjectedPage>) -> Result<(), TgrepError> {
    for (name, page) in pages {
        let Some(path) = join_under(corpus, &[name.as_str()]) else {
            return Err(TgrepError("invalid tgrep candidate path".into()));
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| os_err(&e, parent))?;
        }
        let text = format!("{}\n{}\n{}", page.title, page.description, page.body);
        std::fs::write(&path, text).map_err(|e| os_err(&e, &path))?;
    }
    Ok(())
}

/// `_candidate_tree`: keep tgrep's source path stable for reuse and private to one search.
fn with_candidate_tree<T>(
    store: &Path,
    dest: &Path,
    pages: &BTreeMap<String, &ProjectedPage>,
    body: impl FnOnce(&Path) -> Result<T, TgrepError>,
) -> Result<T, TgrepError> {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let work = dest.with_file_name(format!(".{name}-query"));
    let base = index_location::indexes_base(store).map_err(loc_err)?;
    index_location::reject_symlink_escape(&base, &work).map_err(loc_err)?;
    let mut lock = index_publish::build_lock(&work);
    match lock.try_acquire() {
        Ok(true) => {}
        Ok(false) => return Err(TgrepError("tgrep index busy".into())),
        Err(e) => return Err(os_err(&e, &work)),
    }
    let corpus = work.join("pages");
    let result = (|| {
        // Only the lock holder reaches here, so leftovers belong to a dead query.
        discard_stale_corpus(&corpus)?;
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&corpus).map_err(|e| os_err(&e, &corpus))?;
        let inner = write_candidates(&corpus, pages).and_then(|()| body(&corpus));
        let cleanup = std::fs::remove_dir_all(&corpus).map_err(|e| os_err(&e, &corpus));
        match (inner, cleanup) {
            (_, Err(e)) => Err(e),
            (r, Ok(())) => r,
        }
    })();
    lock.release();
    let _ = std::fs::remove_dir(&work);
    result
}

pub fn search(
    store: &Path,
    pages: &[ProjectedPage],
    query: &str,
    limit: usize,
    digest: &str,
    schema: Option<&Schema>,
    binary: Option<&Path>,
) -> Result<(Vec<Value>, Obj), TgrepError> {
    let resolved = match binary {
        Some(b) => b.to_path_buf(),
        None => find_binary().ok_or_else(|| TgrepError(MISSING.into()))?,
    };
    let tokens = tokenise(query);
    let staging = staging_dir_name(schema);
    let skipped = |part: &str| SKIP_TOP.contains(&part) || part == "staging" || part == staging;
    let mut admitted: BTreeMap<String, &ProjectedPage> = BTreeMap::new();
    for p in pages {
        if p.role == "log" || is_raw_type(&p.meta) || p.path.ends_with(".raw.md") || p.path.ends_with(".raw.blob") {
            continue;
        }
        let parts: Vec<&str> = p.path.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
        if parts.len() > 1 && parts[..parts.len() - 1].iter().any(|d| skipped(d)) {
            continue;
        }
        admitted.insert(p.path.clone(), p);
    }
    let dest = index_dir(store)?;
    if tokens.is_empty() || admitted.is_empty() {
        return Ok((Vec::new(), meta(store, &dest, false, &resolved)?));
    }
    // The pinned tgrep walks directories. Give both subprocesses a private
    // projection, never the checkout. Reuse an index only for this exact set.
    let names: Vec<Value> = admitted.keys().map(|k| json!(k)).collect();
    let key = crate::pyjson::dumps(&json!(["eligible-v1", digest, names]));
    let digest = crate::util::sha256_hex(key.as_bytes());
    let mut guard_warnings = Vec::new();
    // Tokens are word characters only, which re.escape leaves unchanged.
    let pattern = tokens.join("|");
    let mut corpus_path = PathBuf::new();
    let (dest, rebuilt, proc) = with_candidate_tree(store, &dest, &admitted, |corpus| {
        corpus_path = corpus.to_path_buf();
        let (dest, rebuilt) = ensure_index(store, &digest, Some(corpus), Some(&resolved), Some(&mut guard_warnings))?;
        let args: Vec<String> = vec![
            "search".into(),
            "--json".into(),
            "-i".into(),
            "--hidden".into(),
            "--no-ignore".into(),
            "--index-path".into(),
            paths::s(&dest),
            "--".into(),
            pattern,
            paths::s(corpus),
        ];
        let proc = match run_argv(&resolved, &args, corpus, SEARCH_TIMEOUT_SEC) {
            Ok(p) => p,
            Err(RunError::Timeout) => return Err(TgrepError(TIMEOUT.into())),
            Err(RunError::Guard(e)) => return Err(e),
            Err(RunError::Os(e)) => return Err(os_err(&e, &resolved)),
        };
        Ok((dest, rebuilt, proc))
    })?;
    let mut m = meta(store, &dest, rebuilt, &resolved)?;
    if !guard_warnings.is_empty() {
        m.insert("index_warnings".into(), Value::Array(guard_warnings));
    }
    if proc.code != 0 && proc.code != 1 {
        let text = if proc.stderr.is_empty() {
            &proc.stdout
        } else {
            &proc.stderr
        };
        return Err(TgrepError(format!("tgrep_search_failed: {}", head240(text))));
    }
    let names: BTreeSet<String> = admitted.into_keys().collect();
    let mut hits = parse_hits(&proc.stdout, &corpus_path, &names);
    if limit > 0 {
        hits.truncate(limit);
    }
    Ok((hits, m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_and_parse() {
        assert!(guard_args(&["serve".into()]).is_err());
        assert!(guard_args(&["search".into(), "--no-index".into()]).is_err());
        let admitted: BTreeSet<String> = ["a.md".to_string(), "b.md".to_string()].into();
        let out = "{\"type\":\"match\",\"data\":{\"path\":{\"text\":\"./b.md\"},\"lines\":{\"text\":\" hi\\n\"}}}\n\
                   {\"type\":\"match\",\"data\":{\"path\":{\"text\":\"a.md\"}}}\n\
                   {\"type\":\"match\",\"data\":{\"path\":{\"text\":\"a.md\"}}}\n";
        let hits = parse_hits(out, Path::new("/s"), &admitted);
        assert_eq!(hits[0]["path"], "a.md");
        assert_eq!(hits[0]["score"], 2.0);
        assert_eq!(hits[1]["snippet"], "hi");
    }
}

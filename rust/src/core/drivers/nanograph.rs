//! Port of `scripts/atlas_cli/core/drivers/nanograph.py`: optional, external,
//! macOS arm64 only.
//!
//! Argv-only subprocess (never a shell), bounded timeouts, an allow-listed
//! environment with credentials denied, an absolute binary path fixed at
//! detection time, and an Atlas-owned index under
//! `<project-root>/.atlas/indexes/nanograph/<atlas-id>/<generation>/`. Builds
//! run in a `.tmp-<generation>` sibling under the shared builder lock and are
//! published with an atomic rename and then an atomic replace of
//! `current.json`. Any failure is a [`DriverError`] so callers fall back to the
//! built-in driver. Every nanograph process runs in a private, empty
//! `atlas-nanograph-*` temporary directory (mode 0700, removed afterwards).

use crate::core::driver_overlay::{self, Detection, DriverError};
use crate::core::drivers::fts5::query_tokens;
use crate::core::drivers::subprocess_env::external_driver_env;
use crate::core::gitcmd;
use crate::core::graph::{self, GraphError, NeighbourOpts, Progress, Source, Step};
use crate::core::ignore_guard::ensure_indexes_ignored;
use crate::core::index_location;
use crate::core::index_publish::{self, IndexBusy};
use crate::core::owned_lock::{OwnedLock, strerror};
use crate::core::paths::{self, is_symlink_entry, mesh_symlink, note_skipped_symlink, skipping_symlinks};
use crate::pyjson::{self, Opts};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub type Obj = Map<String, Value>;

pub const MIN_VERSION: (u128, u128, u128) = (1, 3, 0);
pub const BIN_ENV: &str = "ATLAS_NANOGRAPH_BIN";
pub const VERSION_TIMEOUT: u64 = 10;
pub const BUILD_TIMEOUT: u64 = 120;
pub const RUN_TIMEOUT: u64 = 30;
pub const NEIGHBOURS_DEADLINE_RUNS: u64 = 4;
pub const KEEP_GENERATIONS: usize = 2;
pub const INDEX_FORMAT: i64 = 4;
pub const QUERIES_NAME: &str = "atlas.gq";
pub const DB_NAME: &str = "atlas.nano";
pub const READY_NAME: &str = "ready.json";
pub const CURRENT_NAME: &str = "current.json";
pub const ENV_FILES: [&str; 2] = [".env.nano", ".env"];
pub const SCAFFOLD_FILES: [&str; 2] = ["nanograph.toml", ".env.nano"];
pub const FORBIDDEN_FILES: [&str; 3] = [".env.nano", ".env", "nanograph.toml"];
pub const PRIVATE_PREFIX: &str = "atlas-nanograph-";
const PATH_OPTIONS: [&str; 4] = ["--db", "--schema", "--data", "--query"];

static GEN_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{16}(?:-[0-9a-f]{8})?$").unwrap());
static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\.(\d+)\.(\d+)").unwrap());
static DIGEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{16,}$").unwrap());
static PAGE_EDGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^edge (\w+): Page -> Page$").unwrap());

pub fn query_ident(edge_type: &str) -> String {
    let mut cs = edge_type.chars();
    match cs.next() {
        Some(c) => c.to_lowercase().collect::<String>() + cs.as_str(),
        None => String::new(),
    }
}

fn is_absolute(p: &str) -> bool {
    Path::new(p).is_absolute()
}

/// Where `nanograph init` writes `nanograph.toml` / `.env.nano` (nanograph 1.3.0).
pub fn infer_init_project_dir(cwd: &Path, db: &str, schema: &str) -> PathBuf {
    let left = if is_absolute(db) {
        PathBuf::from(db)
    } else {
        cwd.join(db)
    };
    let right = if is_absolute(schema) {
        PathBuf::from(schema)
    } else {
        cwd.join(schema)
    };
    let mut shared: Vec<Component> = Vec::new();
    for (a, b) in left.components().zip(right.components()) {
        if a != b {
            break;
        }
        shared.push(a);
    }
    if shared.is_empty() {
        return cwd.to_path_buf();
    }
    let common: PathBuf = shared.iter().collect();
    if common.parent().is_some() {
        common
    } else {
        cwd.to_path_buf()
    }
}

/// Remove every `.env.nano`, `.env` and `nanograph.toml` under `root` (no symlinks followed).
pub fn scrub_generation(root: &Path) -> Vec<String> {
    let mut removed = Vec::new();
    scrub_into(root, root, &mut removed);
    removed
}

fn scrub_into(root: &Path, here: &Path, removed: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(here) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let target = here.join(&name);
        let link = is_symlink_entry(&target);
        if FORBIDDEN_FILES.contains(&name.as_str()) {
            if target.is_dir() && !link {
                let _ = std::fs::remove_dir_all(&target);
            } else {
                let _ = std::fs::remove_file(&target);
            }
            let rel = target.strip_prefix(root).unwrap_or(&target);
            removed.push(paths::s(rel).replace('\\', "/"));
        } else if !link && target.is_dir() {
            subdirs.push(target);
        }
    }
    for d in subdirs {
        scrub_into(root, &d, removed);
    }
}

/// A fresh, empty, 0700 working directory under the system temp dir, removed on drop.
pub struct PrivateCwd(pub PathBuf, PathBuf);

impl PrivateCwd {
    pub fn new() -> std::io::Result<Self> {
        let raw = crate::util::mkdtemp(PRIVATE_PREFIX)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(e) = std::fs::set_permissions(&raw, std::fs::Permissions::from_mode(0o700)) {
                let _ = std::fs::remove_dir_all(&raw);
                return Err(e);
            }
        }
        let resolved = paths::resolve(&raw);
        Ok(PrivateCwd(resolved, raw))
    }
}

impl Drop for PrivateCwd {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn lexists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

fn check_private_cwd(cwd: &Path) -> Result<(), DriverError> {
    let present: Vec<&str> = ENV_FILES.iter().copied().filter(|n| lexists(&cwd.join(n))).collect();
    if !present.is_empty() {
        return Err(DriverError(format!(
            "private working directory is not clean ({})",
            present.join(", ")
        )));
    }
    Ok(())
}

pub fn generate_queries(page_edge_types: &[String]) -> String {
    let mut blocks = vec![
        "query bm25_text($q: String) {\n    match { $p: Page }\n    return { $p.slug, bm25($p.text, $q) as score }\n    order { bm25($p.text, $q) desc, $p.slug asc }\n}\n"
            .to_string(),
    ];
    let mut names: Vec<&String> = page_edge_types.iter().collect();
    names.sort();
    for name in names {
        let ident = query_ident(name);
        for (direction, pattern) in [("out", format!("$s {ident} $n")), ("in", format!("$n {ident} $s"))] {
            blocks.push(format!(
                "query neighbours_{direction}_{ident}($seed: String) {{\n    match {{\n        $s: Page {{ slug: $seed }}\n        $n: Page\n        {pattern}\n    }}\n    return {{ $n.slug }}\n    order {{ $n.slug asc }}\n}}\n"
            ));
        }
    }
    blocks.join("\n")
}

fn row_value<'a>(row: &'a Value, names: &[&str], index: usize) -> Option<&'a Value> {
    match row {
        Value::Object(m) => names.iter().find_map(|n| m.get(*n)),
        Value::Array(a) => a.get(index),
        _ => None,
    }
}

/// `e.strerror or e` for an OSError the shared lock reported as `[Errno N] text: 'path'`.
fn strerror_of_message(message: &str) -> String {
    if let Some(rest) = message.strip_prefix("[Errno ")
        && let Some((_, tail)) = rest.split_once("] ")
    {
        return match tail.rfind(": '") {
            Some(i) => tail[..i].to_string(),
            None => tail.to_string(),
        };
    }
    message.to_string()
}

fn os_failure(e: &std::io::Error) -> DriverError {
    DriverError(format!("index build failed ({})", strerror(e)))
}

/// Error from [`NanographDriver::neighbours`]: a driver failure or a graph usage error.
#[derive(Debug, Clone, PartialEq)]
pub enum NeighboursError {
    Driver(DriverError),
    Graph(GraphError),
}

pub struct NanographDriver {
    pub last_index: Option<Obj>,
    pub build_notes: Vec<String>,
    detection: Option<Detection>,
}

impl Default for NanographDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl NanographDriver {
    pub const ID: &'static str = "nanograph";
    pub const CAPABILITIES: [&'static str; 2] = ["bm25_search", "graph_traversal"];
    pub const PLATFORMS: [(&'static str, &'static str); 1] = [("darwin", "arm64")];

    pub fn new() -> Self {
        NanographDriver {
            last_index: None,
            build_notes: Vec::new(),
            detection: None,
        }
    }

    pub fn supports_platform(plat: &(String, String)) -> bool {
        driver_overlay::platform_matches(&Self::PLATFORMS, plat)
    }

    // --- detection ------------------------------------------------------

    /// Absolute, resolved path to the binary; later calls run with another cwd.
    pub fn find_binary(&self) -> Option<String> {
        let configured = std::env::var(BIN_ENV).unwrap_or_default();
        let configured = crate::core::pyval::strip(&configured);
        let mut path = if !configured.is_empty() {
            paths::expanduser(configured)
        } else {
            crate::util::which("nanograph")?
        };
        if !path.is_absolute() {
            path = std::env::current_dir().ok()?.join(path);
        }
        let path = paths::resolve(&path);
        if path.is_file() && is_executable(&path) {
            Some(paths::s(&path))
        } else {
            None
        }
    }

    pub fn detect(&mut self) -> Detection {
        let d = self.probe();
        self.detection = Some(d.clone());
        d
    }

    fn probe(&self) -> Detection {
        let plat = driver_overlay::current_platform();
        if !Self::supports_platform(&plat) {
            return Detection::new(
                false,
                format!("unavailable on {}", driver_overlay::platform_label(Some(&plat))),
            );
        }
        let Some(binary) = self.find_binary() else {
            return Detection::new(false, "nanograph binary not found");
        };
        let found = (|| -> Option<(String, [u128; 3])> {
            let cwd = PrivateCwd::new().ok()?;
            check_private_cwd(&cwd.0).ok()?;
            let mut cmd = Command::new(&binary);
            cmd.arg("--version")
                .current_dir(&cwd.0)
                .env_clear()
                .envs(external_driver_env(&[], None));
            let out = gitcmd::run_capture(&mut cmd, None, Some(Duration::from_secs(VERSION_TIMEOUT)), true).ok()?;
            if out.code != 0 {
                return None;
            }
            let text = format!("{}\n{}", gitcmd::text(&out.stdout), gitcmd::text(&out.stderr));
            let c = VERSION.captures(&text)?;
            let num = |i: usize| c[i].parse::<u128>().unwrap_or(u128::MAX);
            Some((c[0].to_string(), [num(1), num(2), num(3)]))
        })();
        let Some((version, parts)) = found else {
            return Detection {
                available: false,
                reason: "nanograph version unreadable".into(),
                version: None,
                binary: Some(binary),
            };
        };
        if (parts[0], parts[1], parts[2]) < MIN_VERSION {
            let minimum = format!("{}.{}.{}", MIN_VERSION.0, MIN_VERSION.1, MIN_VERSION.2);
            return Detection {
                available: false,
                reason: format!("nanograph version {version} below minimum {minimum}"),
                version: Some(version),
                binary: Some(binary),
            };
        }
        Detection {
            available: true,
            reason: "ok".into(),
            version: Some(version),
            binary: Some(binary),
        }
    }

    fn ready(&mut self) -> Result<Detection, DriverError> {
        if self.detection.is_none() {
            self.detect();
        }
        let det = self.detection.clone().unwrap_or_else(|| Detection::new(false, ""));
        if !det.available {
            return Err(DriverError(det.reason));
        }
        Ok(det)
    }

    // --- subprocess -----------------------------------------------------

    /// Run nanograph in `cwd` (a private directory; a fresh one when `None`).
    fn exec(&mut self, args: &[String], timeout: u64, cwd: Option<&Path>) -> Result<String, DriverError> {
        let Some(cwd) = cwd else {
            let fresh = PrivateCwd::new().map_err(|e| os_failure(&e))?;
            return self.exec(args, timeout, Some(&fresh.0.clone()));
        };
        let det = self.ready()?;
        for i in 0..args.len().saturating_sub(1) {
            if PATH_OPTIONS.contains(&args[i].as_str()) && !is_absolute(&args[i + 1]) {
                return Err(DriverError(format!("{} {} path must be absolute", args[0], args[i])));
            }
        }
        check_private_cwd(cwd)?;
        let binary = det.binary.clone().unwrap_or_else(|| "None".into());
        let mut cmd = Command::new(&binary);
        cmd.args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(external_driver_env(&[], None));
        let out = match gitcmd::run_capture(&mut cmd, None, Some(Duration::from_secs(timeout)), true) {
            Ok(o) => o,
            Err(e) if gitcmd::is_timeout(&e) => {
                return Err(DriverError(format!("{} timed out after {timeout}s", args[0])));
            }
            Err(e) => {
                return Err(DriverError(format!("{} could not start ({})", args[0], strerror(&e))));
            }
        };
        if out.code != 0 {
            return Err(DriverError(format!("{} failed (exit {})", args[0], out.code)));
        }
        Ok(gitcmd::text(&out.stdout))
    }

    fn run_query(
        &mut self,
        gen_dir: &Path,
        name: &str,
        params: &[(&str, &str)],
        timeout: u64,
    ) -> Result<Vec<Value>, DriverError> {
        let mut args: Vec<String> = vec![
            "run".into(),
            "--db".into(),
            paths::s(&abspath(&gen_dir.join(DB_NAME))),
            "--query".into(),
            paths::s(&abspath(&gen_dir.join(QUERIES_NAME))),
            "--name".into(),
            name.into(),
            "--format".into(),
            "json".into(),
        ];
        for (k, v) in params {
            args.push("--param".into());
            args.push(format!("{k}={v}"));
        }
        let out = self.exec(&args, timeout, None)?;
        let data = crate::core::jsonutil::loads(&out)
            .map_err(|_| DriverError(format!("run {name} returned non-JSON output")))?;
        match data.get("rows") {
            Some(Value::Array(rows)) if data.is_object() => Ok(rows.clone()),
            _ => Err(DriverError(format!("run {name} returned no rows array"))),
        }
    }

    // --- index ----------------------------------------------------------

    /// Build a generation from an export; OS failures map to `index build failed (...)`.
    pub fn build(&mut self, export_dir: &Path, index_dir: &Path) -> Result<Obj, DriverError> {
        let det = self.ready()?;
        let receipt = std::fs::read_to_string(export_dir.join("export-receipt.json"))
            .ok()
            .and_then(|t| crate::core::jsonutil::loads(&t).ok())
            .ok_or_else(|| DriverError("export receipt unreadable".into()))?;
        let schema_text = std::fs::read_to_string(export_dir.join("schema.pg")).map_err(|e| os_failure(&e))?;
        let mut page_types: Vec<String> = PAGE_EDGE
            .captures_iter(&schema_text)
            .map(|c| c[1].to_string())
            .collect();
        page_types.sort();
        std::fs::write(index_dir.join(QUERIES_NAME), generate_queries(&page_types)).map_err(|e| os_failure(&e))?;
        let db = paths::s(&abspath(&index_dir.join(DB_NAME)));
        {
            let cwd = PrivateCwd::new().map_err(|e| os_failure(&e))?;
            let cwd = cwd_path(&cwd);
            let schema = cwd.join("schema.pg");
            std::fs::copy(export_dir.join("schema.pg"), &schema).map_err(|e| os_failure(&e))?;
            check_private_cwd(&cwd)?;
            let schema_s = paths::s(&schema);
            let project = infer_init_project_dir(&cwd, &db, &schema_s);
            let existed: Vec<(&str, bool)> = SCAFFOLD_FILES.iter().map(|n| (*n, lexists(&project.join(n)))).collect();
            let args: Vec<String> = vec!["init".into(), "--db".into(), db.clone(), "--schema".into(), schema_s];
            let result = self.exec(&args, BUILD_TIMEOUT, Some(&cwd));
            for (name, was_there) in &existed {
                if !was_there && project != cwd {
                    let _ = std::fs::remove_file(project.join(name));
                }
            }
            result?;
            let kept: Vec<&str> = existed
                .iter()
                .filter(|(_, was)| *was && project != cwd)
                .map(|(n, _)| *n)
                .collect();
            if !kept.is_empty() {
                self.build_notes.push(format!(
                    "nanograph init inferred {} as its project directory and left the existing {} there untouched",
                    paths::s(&project),
                    kept.join(", ")
                ));
            }
        }
        scrub_generation(index_dir);
        let args: Vec<String> = vec![
            "load".into(),
            "--db".into(),
            db,
            "--data".into(),
            paths::s(&abspath(&export_dir.join("seed.jsonl"))),
            "--mode".into(),
            "overwrite".into(),
        ];
        self.exec(&args, BUILD_TIMEOUT, None)?;
        let mut ready = Obj::new();
        ready.insert("format".into(), json!(INDEX_FORMAT));
        ready.insert("version".into(), json!(det.version));
        ready.insert(
            "corpus_digest".into(),
            receipt.get("corpus_digest").cloned().unwrap_or(Value::Null),
        );
        ready.insert(
            "built_at".into(),
            json!(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()),
        );
        let tmp = index_dir.join(format!("{READY_NAME}.tmp"));
        let text = pyjson::dumps_with(&Value::Object(ready.clone()), &Opts::indent(2).sorted()) + "\n";
        std::fs::write(&tmp, text).map_err(|e| os_failure(&e))?;
        std::fs::rename(&tmp, index_dir.join(READY_NAME)).map_err(|e| os_failure(&e))?;
        let mut out = Obj::new();
        out.insert("built".into(), json!(true));
        out.extend(ready);
        Ok(out)
    }

    pub fn index_base(store: &Path) -> Result<PathBuf, DriverError> {
        index_location::index_dir(store, "nanograph")
            .map_err(|e| DriverError(format!("index path rejected: {}", e.msg)))
    }

    pub fn legacy_base(store: &Path) -> Result<PathBuf, DriverError> {
        index_location::legacy_dir(store, "nanograph").map_err(|e| DriverError(e.msg))
    }

    fn guard(store: &Path, path: &Path) -> Result<(), DriverError> {
        index_location::indexes_base(store)
            .and_then(|base| index_location::reject_symlink_escape(&base, path))
            .map_err(|e| DriverError(format!("index path rejected: {}", e.msg)))
    }

    fn read_json_obj(path: &Path) -> Option<Obj> {
        let text = std::fs::read_to_string(path).ok()?;
        match crate::core::jsonutil::loads(&text).ok()? {
            Value::Object(m) => Some(m),
            _ => None,
        }
    }

    pub fn read_ready(gen_dir: &Path) -> Option<Obj> {
        let ready = gen_dir.join(READY_NAME);
        if mesh_symlink(&ready) {
            note_skipped_symlink(&ready, "nanograph ready");
            return None;
        }
        Self::read_json_obj(&ready)
    }

    fn reusable(gen_dir: &Path, digest: &str, version: Option<&str>) -> bool {
        let db = gen_dir.join(DB_NAME);
        let queries = gen_dir.join(QUERIES_NAME);
        if mesh_symlink(&db) || mesh_symlink(&queries) {
            note_skipped_symlink(if mesh_symlink(&db) { &db } else { &queries }, "nanograph index");
            return false;
        }
        let Some(ready) = Self::read_ready(gen_dir) else {
            return false;
        };
        !ready.is_empty()
            && ready.get("corpus_digest") == Some(&json!(digest))
            && ready.get("version").unwrap_or(&Value::Null) == &json!(version)
            && ready
                .get("format")
                .is_some_and(|f| crate::core::pyval::eq(f, &json!(INDEX_FORMAT)))
            && db.exists()
            && queries.is_file()
    }

    /// Resolve `current.json` once; fall back to a pre-pointer `<digest16>` generation.
    pub fn current(base: &Path, digest: &str, version: Option<&str>) -> Option<PathBuf> {
        let pointer_path = base.join(CURRENT_NAME);
        let pointer = if mesh_symlink(&pointer_path) {
            note_skipped_symlink(&pointer_path, "nanograph index pointer");
            None
        } else {
            std::fs::read_to_string(&pointer_path)
                .ok()
                .and_then(|t| crate::core::jsonutil::loads(&t).ok())
        };
        let mut names: Vec<String> = Vec::new();
        if let Some(Value::String(g)) = pointer
            .as_ref()
            .and_then(|p| p.as_object())
            .and_then(|p| p.get("generation"))
        {
            names.push(g.clone());
        }
        names.push(digest16(digest));
        for name in names {
            if !GEN_NAME.is_match(&name) {
                continue;
            }
            let gen_dir = base.join(&name);
            if is_symlink_entry(&gen_dir) {
                continue;
            }
            if Self::reusable(&gen_dir, digest, version) {
                return Some(gen_dir);
            }
        }
        None
    }

    /// A ready generation in the deprecated in-store location, used read-only.
    fn legacy_generation(store: &Path, digest: &str, version: Option<&str>) -> Option<PathBuf> {
        let base = Self::legacy_base(store).ok()?;
        let gen_dir = base.join(digest16(digest));
        for path in [&store.join(index_location::LEGACY_DIR), &base, &gen_dir] {
            if is_symlink_entry(path) {
                return None;
            }
        }
        if !paths::resolve(&gen_dir).starts_with(paths::resolve(store)) {
            return None;
        }
        if Self::reusable(&gen_dir, digest, version) {
            Some(gen_dir)
        } else {
            None
        }
    }

    /// Any index at the new location: a `current.json` pointer or a published generation directory.
    pub fn has_new_index(base: &Path) -> bool {
        let pointer = base.join(CURRENT_NAME);
        if mesh_symlink(&pointer) {
            note_skipped_symlink(&pointer, "nanograph index pointer");
            return false;
        }
        if pointer.exists() || is_symlink_entry(&pointer) {
            return true;
        }
        if skipping_symlinks() && is_symlink_entry(base) {
            note_skipped_symlink(base, "nanograph index");
            return false;
        }
        if !base.is_dir() {
            return false;
        }
        let mut found = false;
        if let Ok(entries) = std::fs::read_dir(base) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !GEN_NAME.is_match(&name) {
                    continue;
                }
                let child = base.join(&name);
                if mesh_symlink(&child) {
                    note_skipped_symlink(&child, "nanograph generation");
                    continue;
                }
                if child.is_dir() || is_symlink_entry(&child) {
                    found = true;
                }
            }
        }
        found
    }

    fn choose_legacy(store: &Path, base: &Path, digest: &str, version: Option<&str>) -> Option<PathBuf> {
        let mut found: Option<PathBuf> = None;
        let state = if Self::has_new_index(base) {
            index_location::STALE
        } else {
            index_location::MISSING
        };
        let choice = index_location::choose_source(state, || {
            found = Self::legacy_generation(store, digest, version);
            found.is_some()
        });
        if choice == index_location::USE_LEGACY {
            found
        } else {
            None
        }
    }

    /// Read-only freshness of the new-location index for `digest` (no build).
    pub fn index_state(&mut self, store: &Path, digest: &str) -> Result<Obj, DriverError> {
        let det = self.detect();
        let mut out = Obj::new();
        if !det.available {
            out.insert("fresh".into(), json!(false));
            out.insert("reason".into(), json!(det.reason));
            return Ok(out);
        }
        let base = Self::index_base(store)?;
        let version = det.version.as_deref();
        if let Some(g) = Self::current(&base, digest, version) {
            out.insert("fresh".into(), json!(true));
            out.insert("generation".into(), json!(file_name(&g)));
            return Ok(out);
        }
        if let Some(l) = Self::choose_legacy(store, &base, digest, version) {
            out.insert("fresh".into(), json!(true));
            out.insert("generation".into(), json!(file_name(&l)));
            out.insert("legacy".into(), json!(true));
            return Ok(out);
        }
        out.insert("fresh".into(), json!(false));
        out.insert("reason".into(), json!("missing or stale"));
        Ok(out)
    }

    pub fn ensure_index(
        &mut self,
        store: &Path,
        source: &Source,
        wait: Option<f64>,
        allow_legacy: bool,
        force: bool,
    ) -> Result<PathBuf, DriverError> {
        let det = self.ready()?;
        let version = det.version.clone();
        let digest = source.corpus_digest.clone();
        if !DIGEST.is_match(&digest) {
            return Err(DriverError("corpus digest unavailable".into()));
        }
        let base = Self::index_base(store)?;
        Self::guard(store, &base.join(digest16(&digest)))?;
        let where_ = match index_location::describe(store, "nanograph").map_err(|e| DriverError(e.msg))? {
            Value::Object(m) => m,
            _ => Obj::new(),
        };
        let mut gen_dir = if force {
            None
        } else {
            Self::current(&base, &digest, version.as_deref())
        };
        if gen_dir.is_none()
            && allow_legacy
            && !force
            && let Some(legacy) = Self::choose_legacy(store, &base, &digest, version.as_deref())
        {
            let mut li = Obj::new();
            li.insert("generation".into(), json!(file_name(&legacy)));
            let rel = legacy.strip_prefix(store).unwrap_or(&legacy);
            li.insert("path".into(), json!(paths::s(rel).replace('\\', "/")));
            li.insert("reused".into(), json!(true));
            li.insert("legacy".into(), json!(true));
            li.insert(
                "warning".into(),
                index_location::legacy_warning(store, "nanograph").map_err(|e| DriverError(e.msg))?,
            );
            li.extend(where_);
            self.last_index = Some(li);
            return Ok(legacy);
        }

        let build_warnings: RefCell<Vec<Value>> = RefCell::new(Vec::new());
        let mut release_warnings: Vec<Value> = Vec::new();
        self.build_notes = Vec::new();
        let mut reused = gen_dir.is_some();
        if gen_dir.is_none() {
            let base_c = base.clone();
            let digest_c = digest.clone();
            let version_c = version.clone();
            let fresh = move || {
                if force {
                    None
                } else {
                    Self::current(&base_c, &digest_c, version_c.as_deref())
                }
            };
            let build = |lock: &mut OwnedLock| -> Result<PathBuf, NgBuildError> {
                self.build_generation(lock, store, source, &base, &digest, version.as_deref(), &build_warnings)
            };
            match index_publish::locked_build(&base, fresh, build, wait, Some(&mut release_warnings)) {
                Ok((dir, built)) => {
                    gen_dir = Some(dir);
                    reused = !built;
                }
                Err(NgBuildError(e, _)) => return Err(e),
            }
        }
        let gen_dir = gen_dir.unwrap_or_default();
        let mut lock_warnings = build_warnings.into_inner();
        lock_warnings.extend(release_warnings);
        let mut li = Obj::new();
        li.insert("generation".into(), json!(file_name(&gen_dir)));
        li.insert(
            "path".into(),
            json!(index_location::project_relative(store, &gen_dir).map_err(|e| DriverError(e.msg))?),
        );
        li.insert("reused".into(), json!(reused));
        li.extend(where_);
        if !lock_warnings.is_empty() {
            li.insert("warnings".into(), Value::Array(lock_warnings));
        }
        if !self.build_notes.is_empty() {
            li.insert("driver_note".into(), json!(self.build_notes.join("; ")));
        }
        self.last_index = Some(li);
        Ok(gen_dir)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_generation(
        &mut self,
        lock: &mut OwnedLock,
        store: &Path,
        source: &Source,
        base: &Path,
        digest: &str,
        version: Option<&str>,
        warnings: &RefCell<Vec<Value>>,
    ) -> Result<PathBuf, NgBuildError> {
        if let Some(g) = ensure_indexes_ignored(store)
            && g.get("level").and_then(Value::as_str) == Some("warning")
        {
            warnings.borrow_mut().push(g);
        }
        let mut name = digest16(digest);
        let planted = base.join(&name);
        if mesh_symlink(&planted) {
            note_skipped_symlink(&planted, "nanograph generation");
            name = format!("{name}-{}", index_publish::new_name(""));
        } else if planted.exists() {
            name = format!("{name}-{}", index_publish::new_name(""));
        }
        let tmp_dir = base.join(format!("{}{name}", index_publish::TMP_PREFIX));
        let dest = base.join(&name);
        Self::guard(store, &tmp_dir)?;
        Self::guard(store, &dest)?;
        if tmp_dir.exists() || is_symlink_entry(&tmp_dir) {
            let e = std::io::Error::from_raw_os_error(17);
            return Err(os_failure(&e).into());
        }
        std::fs::create_dir_all(&tmp_dir).map_err(|e| os_failure(&e))?;
        let staged = (|| -> Result<(), NgBuildError> {
            graph::export_nanograph(source, &tmp_dir.join("export")).map_err(|e| DriverError(e.0))?;
            self.build(&tmp_dir.join("export"), &tmp_dir)?;
            scrub_generation(&tmp_dir);
            index_publish::ensure_owned(Some(&mut *lock))?;
            index_publish::publish_dir(&tmp_dir, &dest).map_err(|e| os_failure(&e))?;
            Ok(())
        })();
        if let Err(e) = staged {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(e);
        }
        let ready = Self::read_ready(&dest).unwrap_or_default();
        let mut pointer = Obj::new();
        pointer.insert("generation".into(), json!(name));
        pointer.insert("corpus_digest".into(), json!(digest));
        pointer.insert("version".into(), json!(version));
        pointer.insert("built_at".into(), ready.get("built_at").cloned().unwrap_or(Value::Null));
        let section = index_publish::critical_section(Some(lock), || -> Result<Vec<PathBuf>, NgBuildError> {
            let pointer_path = base.join(CURRENT_NAME);
            let before = if mesh_symlink(&pointer_path) {
                note_skipped_symlink(&pointer_path, "nanograph index pointer");
                None
            } else {
                Self::read_json_obj(&pointer_path)
            };
            let previous = before
                .as_ref()
                .and_then(|b| b.get("generation"))
                .and_then(Value::as_str)
                .map(str::to_string);
            index_publish::write_json_atomic(&pointer_path, &Value::Object(pointer.clone()))
                .map_err(|e| os_failure(&e))?;
            Ok(Self::prune(base, &dest, previous.as_deref()))
        });
        let retired = match section {
            Ok(r) => r,
            Err(e) => {
                if e.1 {
                    let _ = std::fs::remove_dir_all(&dest);
                }
                return Err(e);
            }
        };
        index_publish::discard(&retired);
        Ok(dest)
    }

    /// Retire all but `keep` and one other: the previous pointer's generation if present, else the newest.
    fn prune(base: &Path, keep: &Path, previous: Option<&str>) -> Vec<PathBuf> {
        let mut others: Vec<(i32, String, f64, PathBuf)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(base) {
            for entry in entries.flatten() {
                let child = base.join(entry.file_name());
                if child == keep || is_symlink_entry(&child) || !child.is_dir() {
                    continue;
                }
                let name = file_name(&child);
                if name.starts_with(index_publish::TMP_PREFIX) {
                    continue;
                }
                let ready = Self::read_ready(&child).unwrap_or_default();
                let built_at = match ready.get("built_at") {
                    Some(v) if crate::core::pyval::truthy(v) => crate::core::pyval::str_(v),
                    _ => String::new(),
                };
                let mtime = std::fs::metadata(&child)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0);
                others.push((i32::from(Some(name.as_str()) == previous), built_at, mtime, child));
            }
        }
        others.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.total_cmp(&a.2))
                .then_with(|| b.3.cmp(&a.3))
        });
        let old: Vec<PathBuf> = others.into_iter().skip(KEEP_GENERATIONS - 1).map(|o| o.3).collect();
        index_publish::retire(&old, base)
    }

    // --- capabilities -----------------------------------------------------

    fn load<'a>(store: &Path, source: Option<&'a Source>) -> Result<std::borrow::Cow<'a, Source>, DriverError> {
        match source {
            Some(s) => Ok(std::borrow::Cow::Borrowed(s)),
            None => graph::load_source(store, false, None)
                .map(std::borrow::Cow::Owned)
                .map_err(|e| DriverError(e.0)),
        }
    }

    /// Higher-better hits for every page with a positive score (limit 0 = all).
    pub fn bm25_search(
        &mut self,
        store: &Path,
        query: &str,
        limit: usize,
        source: Option<&Source>,
    ) -> Result<Vec<Value>, DriverError> {
        let text = query_tokens(query).join(" ");
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let source = Self::load(store, source)?;
        let gen_dir = self.ensure_index(store, &source, None, true, false)?;
        let by_id: BTreeMap<&str, &crate::core::projection::ProjectedPage> =
            source.pages.iter().map(|p| (p.page_id.as_str(), p)).collect();
        let mut hits: Vec<(f64, Value)> = Vec::new();
        for row in self.run_query(&gen_dir, "bm25_text", &[("q", &text)], RUN_TIMEOUT)? {
            let slug = row_value(&row, &["slug", "$p.slug", "p.slug"], 0);
            let score = match row_value(&row, &["score"], 1) {
                Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
                _ => continue,
            };
            if score <= 0.0 {
                continue;
            }
            let key = match slug {
                Some(v) => crate::core::pyval::str_(v),
                None => "None".into(),
            };
            let Some(page) = by_id.get(key.as_str()) else {
                continue;
            };
            let title = if page.title.is_empty() {
                Path::new(&page.path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            } else {
                page.title.clone()
            };
            let type_ = match page.meta.get("type") {
                Some(v) if crate::core::pyval::truthy(v) => crate::core::pyval::str_(v),
                _ => String::new(),
            };
            hits.push((
                score,
                json!({
                    "path": page.page_id,
                    "score": score,
                    "title": title,
                    "type": type_,
                    "driver": Self::ID,
                    "score_orientation": "higher_better",
                }),
            ));
        }
        hits.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| a.1["path"].as_str().cmp(&b.1["path"].as_str()))
        });
        let mut hits: Vec<Value> = hits.into_iter().map(|h| h.1).collect();
        if limit > 0 {
            hits.truncate(limit);
        }
        Ok(hits)
    }

    /// Graph traversal through nanograph queries; the result dict carries `driver`
    /// and, when the traversal stopped early, `driver_note`.
    #[allow(clippy::too_many_arguments)]
    pub fn neighbours(
        &mut self,
        store: &Path,
        seed: &str,
        kinds: &[String],
        direction: &str,
        hops: i64,
        source: Option<&Source>,
        opts: &NeighbourOpts,
    ) -> Result<Obj, NeighboursError> {
        let source = Self::load(store, source).map_err(NeighboursError::Driver)?;
        let pages = &source.pages;
        let edges = graph::all_edges(pages);
        let type_map = graph::source_edge_type_map(&source, Some(&edges))
            .map_err(|e| NeighboursError::Driver(DriverError(e.0)))?;
        let mut kind_of: BTreeMap<String, String> = BTreeMap::new();
        for e in edges.iter().filter(|e| e.resolved && !e.external) {
            kind_of.insert(type_map[&(e.kind.clone(), false)].clone(), e.kind.clone());
        }
        let wanted: HashSet<&str> = kinds.iter().map(String::as_str).collect();
        let pairs: Vec<(String, String)> = kind_of
            .into_iter()
            .filter(|(_, k)| wanted.is_empty() || wanted.contains(k.as_str()))
            .collect();
        let ways: Vec<&str> = ["out", "in"]
            .into_iter()
            .filter(|w| direction == *w || direction == "both")
            .collect();
        let max_nodes = opts.max_nodes;
        let max_edges = opts.max_edges;
        let expandable = match max_edges {
            None => pages.len() as i64,
            Some(m) => (pages.len() as i64).min(1 + m.max(0)),
        };
        let deadline = Instant::now() + Duration::from_secs(RUN_TIMEOUT * NEIGHBOURS_DEADLINE_RUNS);
        let mut calls: i64 = (pairs.len() * ways.len()) as i64 * expandable;
        let mut calls_made: i64 = 0;
        let mut stopped: Option<&str> = None;
        let mut gen_dir: Option<PathBuf> = None;
        let mut failure: Option<DriverError> = None;
        let mut cache: BTreeMap<(String, String, String), Vec<String>> = BTreeMap::new();

        let over_cap = |page_id: &str, found: &[Step], progress: &Progress<'_>| -> bool {
            let mut new_nodes: BTreeSet<&str> = BTreeSet::new();
            let mut new_edges: BTreeSet<(String, String, String)> = BTreeSet::new();
            for (other, kind, step_dir) in found {
                let (visible, counts) = (progress.accepts)(other);
                if !visible {
                    continue;
                }
                let key = if step_dir == "outgoing" {
                    (page_id.to_string(), other.clone(), kind.clone())
                } else {
                    (other.clone(), page_id.to_string(), kind.clone())
                };
                if !progress.edge_keys.contains(&key) {
                    new_edges.insert(key);
                }
                if counts && !progress.seen.contains_key(other) {
                    new_nodes.insert(other);
                }
            }
            max_nodes.is_some_and(|m| new_nodes.len() as i64 > m - progress.nodes as i64)
                || max_edges.is_some_and(|m| new_edges.len() as i64 > m - progress.edges as i64)
        };

        let result = {
            let mut adjacency =
                |page_id: &str, _way: &str, _wanted: &BTreeSet<String>, progress: &Progress<'_>| -> Vec<Step> {
                    if stopped.is_some() || failure.is_some() {
                        return Vec::new();
                    }
                    if max_nodes.is_some_and(|m| progress.nodes as i64 >= m)
                        || max_edges.is_some_and(|m| progress.edges as i64 >= m)
                    {
                        stopped = Some("cap");
                        return Vec::new();
                    }
                    let mut out: Vec<Step> = Vec::new();
                    for w in &ways {
                        for (edge_type, kind) in &pairs {
                            let key = (page_id.to_string(), w.to_string(), edge_type.clone());
                            let mut timeout = RUN_TIMEOUT;
                            if !cache.contains_key(&key) {
                                if over_cap(page_id, &out, progress) {
                                    stopped = Some("cap");
                                    return out;
                                }
                                let left = deadline.saturating_duration_since(Instant::now()).as_secs_f64();
                                if calls <= 0 || left < 1.0 {
                                    stopped = Some("budget");
                                    return out;
                                }
                                timeout = RUN_TIMEOUT.min(left as u64);
                                let fetched = (|| -> Result<Vec<String>, DriverError> {
                                    if gen_dir.is_none() {
                                        gen_dir = Some(self.ensure_index(store, &source, None, true, false)?);
                                    }
                                    calls -= 1;
                                    calls_made += 1;
                                    let gd = gen_dir.clone().unwrap_or_default();
                                    let name = format!("neighbours_{w}_{}", query_ident(edge_type));
                                    let rows = self.run_query(&gd, &name, &[("seed", page_id)], timeout)?;
                                    let found: BTreeSet<String> = rows
                                        .iter()
                                        .filter_map(|r| row_value(r, &["slug", "$n.slug", "n.slug"], 0))
                                        .filter_map(Value::as_str)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_string)
                                        .collect();
                                    Ok(found.into_iter().collect())
                                })();
                                match fetched {
                                    Ok(f) => {
                                        cache.insert(key.clone(), f);
                                    }
                                    Err(e) => {
                                        failure = Some(e);
                                        return Vec::new();
                                    }
                                }
                            }
                            let _ = timeout;
                            let dir = if *w == "out" { "outgoing" } else { "incoming" };
                            out.extend(cache[&key].iter().map(|o| (o.clone(), kind.clone(), dir.to_string())));
                        }
                    }
                    out
                };
            graph::query_neighbours(pages, seed, kinds, direction, hops, opts, Some(&mut adjacency))
        };
        if let Some(e) = failure {
            return Err(NeighboursError::Driver(e));
        }
        let result = result.map_err(NeighboursError::Graph)?;
        if gen_dir.is_none() {
            self.ensure_index(store, &source, None, true, false)
                .map_err(NeighboursError::Driver)?;
        }
        let mut out = result.as_obj();
        out.insert("driver".into(), json!(Self::ID));
        match stopped {
            Some("cap") => {
                out.insert("truncated".into(), json!(true));
                out.insert(
                    "driver_note".into(),
                    json!("nanograph traversal stopped at the --max-nodes/--max-edges cap"),
                );
            }
            Some(_) => {
                out.insert("truncated".into(), json!(true));
                out.insert(
                    "driver_note".into(),
                    json!(format!(
                        "nanograph traversal stopped at its work budget ({calls_made} calls, {}s deadline)",
                        RUN_TIMEOUT * NEIGHBOURS_DEADLINE_RUNS
                    )),
                );
            }
            None => {}
        }
        Ok(out)
    }
}

/// Build-closure error: the driver error plus whether it was a lost lock.
#[derive(Debug)]
struct NgBuildError(DriverError, bool);

impl From<DriverError> for NgBuildError {
    fn from(e: DriverError) -> Self {
        NgBuildError(e, false)
    }
}

impl From<IndexBusy> for NgBuildError {
    fn from(e: IndexBusy) -> Self {
        let lost = e.is_lock_lost();
        let msg = match e.kind {
            index_publish::BusyKind::Os => format!("index build failed ({})", strerror_of_message(&e.message)),
            _ => e.message,
        };
        NgBuildError(DriverError(msg), lost)
    }
}

fn cwd_path(c: &PrivateCwd) -> PathBuf {
    c.0.clone()
}

fn digest16(digest: &str) -> String {
    digest.chars().take(16).collect()
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn abspath(p: &Path) -> PathBuf {
    if p.is_absolute() {
        paths::normpath(p)
    } else {
        paths::normpath(&std::env::current_dir().unwrap_or_default().join(p))
    }
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_and_project_dir() {
        let q = generate_queries(&["PartOf".into()]);
        assert!(q.contains("query neighbours_out_partOf($seed: String) {\n"));
        assert!(q.contains("        $n partOf $s\n"));
        assert_eq!(
            infer_init_project_dir(Path::new("/w/cwd"), "/a/b/db", "/a/c/schema.pg"),
            PathBuf::from("/a")
        );
        assert_eq!(
            infer_init_project_dir(Path::new("/w/cwd"), "/a/db", "/b/schema.pg"),
            PathBuf::from("/w/cwd")
        );
        assert_eq!(
            strerror_of_message("[Errno 13] Permission denied: '/x'"),
            "Permission denied"
        );
    }

    #[test]
    fn detect_off_platform() {
        let mut d = NanographDriver::new();
        let det = d.detect();
        if !NanographDriver::supports_platform(&driver_overlay::current_platform()) {
            assert!(!det.available);
            assert!(det.reason.starts_with("unavailable on "));
        }
    }
}

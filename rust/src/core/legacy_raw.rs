//! Port of `scripts/atlas_cli/core/legacy_raw.py`: legacy `*.raw.md` pages.
//!
//! A `*.raw.md` file that predates raw capture (oldest first-parent commit whose
//! contract files carry `capabilities.raw.enabled: true`), was present
//! continuously since, and has neither an admission receipt nor a `type: raw`
//! header is an ordinary page. See the Python module for the full design.

use crate::core::gitcmd;
use crate::core::paths::has_symlink_component;
use regex::Regex;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub const LEGACY_CODE: &str = "RAW-LEGACY-PAGE";
const RAW_GLOB: &str = ":(glob)**/*.raw.md";
const CONTRACT_PATHS: [&str; 3] = ["SCHEMA.json", "CONTRACT.json", "schema.d"];
const MAX_RECEIPT_SCAN: u64 = 1 << 20;

static TYPE_RAW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?im)^[ \t]*["']?type["']?[ \t]*:[ \t]*["']?raw["']?[ \t]*(#.*)?$"#).unwrap());

#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub available: bool,
    pub cutoff: Option<String>,
    pub live: BTreeSet<String>,
    /// `(full commit, path)` history events that touched only a live legacy path.
    pub events: HashSet<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct Legacy {
    pub scan: Scan,
    pub pages: BTreeSet<String>,
    pub exempt_paths: BTreeSet<String>,
}

type LegacyKey = (String, Option<String>, Vec<(String, i128, u64)>, Vec<String>);

thread_local! {
    static SCANS: RefCell<HashMap<(String, String), Scan>> = RefCell::new(HashMap::new());
    static LEGACY: RefCell<HashMap<LegacyKey, BTreeSet<String>>> = RefCell::new(HashMap::new());
}

fn git_text(root: &Path, args: &[&str]) -> Result<String, gitcmd::GitError> {
    let mut full = vec!["--no-replace-objects", "-c", "core.quotepath=off"];
    full.extend(args);
    let p = gitcmd::git(root, &full, true, None)?;
    Ok(String::from_utf8_lossy(&p.stdout).into_owned())
}

fn git_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>, gitcmd::GitError> {
    let mut full = vec!["--no-replace-objects"];
    full.extend(args);
    Ok(gitcmd::git(root, &full, true, None)?.stdout)
}

fn shallow(root: &Path) -> bool {
    if let Ok(p) = gitcmd::git(root, &["rev-parse", "--is-shallow-repository"], false, None)
        && p.code == 0
        && String::from_utf8_lossy(&p.stdout).trim() == "true"
    {
        return true;
    }
    matches!(gitcmd::git_dir(root), Ok(Some(gd)) if gd.join("shallow").exists())
}

fn enables_raw(node: &Value) -> bool {
    match node {
        Value::Object(map) => {
            if let Some(Value::Object(caps)) = map.get("capabilities")
                && let Some(Value::Object(raw)) = caps.get("raw")
                && raw.get("enabled") == Some(&Value::Bool(true))
            {
                return true;
            }
            map.values().any(enables_raw)
        }
        Value::Array(items) => items.iter().any(enables_raw),
        _ => false,
    }
}

fn enabled_at(root: &Path, commit: &str) -> Result<bool, gitcmd::GitError> {
    let mut args = vec!["ls-tree", "-r", "-z", "--name-only", commit, "--"];
    args.extend(CONTRACT_PATHS);
    let listing = git_bytes(root, &args)?;
    for name in listing.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let name = String::from_utf8_lossy(name).into_owned();
        if name.starts_with("schema.d/") && !name.ends_with(".json") {
            continue;
        }
        let spec = format!("{commit}:{name}");
        let data = git_bytes(root, &["cat-file", "blob", &spec])?;
        match std::str::from_utf8(&data)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
        {
            Some(doc) if enables_raw(&doc) => return Ok(true),
            Some(_) => {}
            // Fail closed: an unreadable contract may enable raw.
            None => return Ok(true),
        }
    }
    Ok(false)
}

fn cutoff(root: &Path) -> Result<Option<String>, gitcmd::GitError> {
    let mut args = vec![
        "log",
        "--first-parent",
        "--full-history",
        "-m",
        "--reverse",
        "--format=%H",
        "--",
    ];
    args.extend(CONTRACT_PATHS);
    let touching = git_text(root, &args)?;
    for commit in touching.split_whitespace() {
        if enabled_at(root, commit)? {
            return Ok(Some(commit.to_string()));
        }
    }
    Ok(None)
}

pub fn scan(root: &Path) -> Scan {
    let Some(head) = gitcmd::head_commit(root) else {
        return Scan::default();
    };
    let key = (crate::core::paths::s(&crate::core::paths::resolve(root)), head.clone());
    if let Some(hit) = SCANS.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let result = scan_inner(root, &head).unwrap_or_default();
    SCANS.with(|c| c.borrow_mut().insert(key, result.clone()));
    result
}

fn scan_inner(root: &Path, head: &str) -> Result<Scan, gitcmd::GitError> {
    if shallow(root) {
        return Ok(Scan::default());
    }
    let cut = cutoff(root)?;
    let chain_text = git_text(root, &["rev-list", "--first-parent", head])?;
    let chain: Vec<&str> = chain_text.split_whitespace().collect();
    let post: HashSet<&str> = match &cut {
        Some(c) => match chain.iter().position(|h| *h == c.as_str()) {
            Some(i) => chain[..=i].iter().copied().collect(),
            None => return Ok(Scan::default()),
        },
        None => HashSet::new(),
    };
    let log = git_text(
        root,
        &[
            "log",
            "--first-parent",
            "--full-history",
            "-m",
            "--diff-merges=first-parent",
            "--reverse",
            "--format=@@%H",
            "--name-status",
            "-M100%",
            "--diff-filter=AMDRT",
            "--",
            RAW_GLOB,
        ],
    )?;
    let mut live: BTreeSet<String> = BTreeSet::new();
    let mut events: HashSet<(String, String)> = HashSet::new();
    let mut commit = String::new();
    for line in crate::util::splitlines(&log) {
        if let Some(rest) = line.strip_prefix("@@") {
            commit = rest.to_string();
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }
        let (status, path) = (parts[0], parts[1]);
        let pre = !post.contains(commit.as_str());
        if status == "A" {
            if pre {
                live.insert(path.to_string());
            }
        } else if status.starts_with('R') && parts.len() == 3 {
            if live.contains(path) {
                events.insert((commit.clone(), path.to_string()));
                live.remove(path);
                if pre {
                    live.insert(parts[2].to_string());
                }
            } else if pre {
                live.insert(parts[2].to_string());
            }
        } else if status == "M" || status == "T" {
            if live.contains(path) {
                events.insert((commit.clone(), path.to_string()));
            }
        } else if status == "D" && live.contains(path) {
            events.insert((commit.clone(), path.to_string()));
            live.remove(path);
        }
    }
    let listing = git_bytes(root, &["ls-tree", "-r", "-z", "--name-only", head, "--"])?;
    let tree: BTreeSet<String> = listing
        .split(|b| *b == 0)
        .filter(|n| n.ends_with(b".raw.md"))
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect();
    let live: BTreeSet<String> = live.intersection(&tree).cloned().collect();
    Ok(Scan {
        available: true,
        cutoff: cut,
        live,
        events,
    })
}

fn receipt_files(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in rd.filter_map(|e| e.ok()) {
            let path = entry.path();
            match std::fs::symlink_metadata(&path) {
                Ok(m) if m.file_type().is_dir() => walk(&path, out),
                Ok(_) => {
                    if path
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy().ends_with(".receipt.json"))
                    {
                        out.push(path);
                    }
                }
                Err(_) => {}
            }
        }
    }
    let base = root.join(".atlas").join("receipts");
    let mut out = Vec::new();
    if std::fs::symlink_metadata(&base).is_ok_and(|m| m.file_type().is_dir()) {
        walk(&base, &mut out);
    }
    out.sort();
    out
}

fn receipt_named(root: &Path) -> HashSet<String> {
    let mut named = HashSet::new();
    for path in receipt_files(root) {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() || meta.len() > MAX_RECEIPT_SCAN {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if let Some(Value::String(artifact)) = data.get("artifact_path")
            && !artifact.is_empty()
        {
            named.insert(artifact.clone());
            if let Some(resolved) = crate::core::redirects::resolve_path(root, artifact)
                && !resolved.is_empty()
            {
                named.insert(resolved);
            }
        }
    }
    named
}

/// True when the header claims `type: raw` (any spelling, even if it does not parse).
pub fn typed_raw(path: &Path) -> bool {
    let mut buf = Vec::new();
    match std::fs::File::open(path) {
        Ok(f) => {
            if f.take(65536).read_to_end(&mut buf).is_err() {
                return true;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    if !head.starts_with("---") {
        return false;
    }
    let block = head[3..].split("\n---").next().unwrap_or("");
    TYPE_RAW.is_match(block)
}

fn protected(root: &Path, candidates: &BTreeSet<String>) -> BTreeSet<String> {
    let named = receipt_named(root);
    let mut out: BTreeSet<String> = candidates.iter().filter(|p| named.contains(*p)).cloned().collect();
    for p in candidates {
        if !out.contains(p) && typed_raw(&root.join(p)) {
            out.insert(p.clone());
        }
    }
    out
}

fn stamp(path: &Path) -> (String, i128, u64) {
    match std::fs::symlink_metadata(path) {
        Ok(m) => {
            let ns = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as i128)
                .unwrap_or(0);
            (path.to_string_lossy().into_owned(), ns, m.len())
        }
        Err(_) => (path.to_string_lossy().into_owned(), -1, 0),
    }
}

fn signature(root: &Path, touched: &BTreeSet<String>) -> Vec<(String, i128, u64)> {
    let mut paths: Vec<PathBuf> = touched.iter().map(|p| root.join(p)).collect();
    paths.extend(receipt_files(root));
    paths.push(root.join(".atlas").join("redirects.yaml"));
    paths.iter().map(|p| stamp(p)).collect()
}

fn safe_candidates(root: &Path, live: &BTreeSet<String>) -> BTreeSet<String> {
    live.iter()
        .filter(|rel| {
            std::fs::symlink_metadata(root.join(rel)).is_ok_and(|m| m.file_type().is_file())
                && !has_symlink_component(root, &[rel.as_str()])
        })
        .cloned()
        .collect()
}

/// Legacy pages present in the working tree and the paths whose history is not raw.
pub fn analyse(root: &Path) -> Legacy {
    let sc = scan(root);
    let mut touched: BTreeSet<String> = sc.live.clone();
    touched.extend(sc.events.iter().map(|(_, p)| p.clone()));
    if !sc.available || touched.is_empty() {
        return Legacy {
            scan: sc,
            ..Default::default()
        };
    }
    let key: LegacyKey = (
        crate::core::paths::s(&crate::core::paths::resolve(root)),
        sc.cutoff.clone(),
        signature(root, &touched),
        touched.iter().cloned().collect(),
    );
    let cached = LEGACY.with(|c| c.borrow().get(&key).cloned());
    let exempt = match cached {
        Some(e) => e,
        None => {
            let prot = protected(root, &touched);
            let e: BTreeSet<String> = touched.difference(&prot).cloned().collect();
            LEGACY.with(|c| c.borrow_mut().insert(key, e.clone()));
            e
        }
    };
    let live_exempt: BTreeSet<String> = exempt.intersection(&sc.live).cloned().collect();
    Legacy {
        pages: safe_candidates(root, &live_exempt),
        exempt_paths: exempt,
        scan: sc,
    }
}

pub fn legacy_pages(root: &Path) -> BTreeSet<String> {
    analyse(root).pages
}

/// Store-relative POSIX path of `path` when it is a legacy page.
pub fn legacy_rel(root: &Path, path: &Path) -> Option<String> {
    let rel = crate::core::paths::resolve(path)
        .strip_prefix(crate::core::paths::resolve(root))
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    legacy_pages(root).contains(&rel).then_some(rel)
}

pub fn finding_message(root: &Path) -> String {
    let cutoff = analyse(root).scan.cutoff;
    let place = match cutoff {
        Some(c) => format!(
            "before raw capture was first enabled (commit {})",
            c.chars().take(10).collect::<String>()
        ),
        None => "and raw capture was never enabled in committed history".to_string(),
    };
    format!(
        "legacy page: this file predates the reserved .raw.md suffix ({place}), has no admission receipt and is treated as an ordinary page, not raw evidence; rename it to the .memory.md suffix (git mv or atlas mv) and update references"
    )
}

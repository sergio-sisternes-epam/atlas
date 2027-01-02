//! Port of `scripts/atlas_cli/core/legacy_raw.py`: legacy `*.raw.md` pages.
//!
//! A `*.raw.md` file that predates raw capture (oldest first-parent commit whose
//! contract files carry `capabilities.raw.enabled: true`), was present
//! continuously since, and has neither an admission receipt nor a `type: raw`
//! header is an ordinary page. See the Python module for the full design.

use crate::core::frontmatter::{is_raw_type, read_header, read_header_from};
use crate::core::gitcmd;
use crate::core::paths::has_symlink_component;
use crate::core::recall_config::schema_version;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const LEGACY_CODE: &str = "RAW-LEGACY-PAGE";
const RAW_GLOB: &str = ":(glob)**/*.raw.md";
const CONTRACT_PATHS: [&str; 3] = ["SCHEMA.json", "CONTRACT.json", "schema.d"];
const MAX_RECEIPT_SCAN: u64 = 1 << 20;

#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub available: bool,
    pub cutoff: Option<String>,
    pub live: BTreeSet<String>,
    /// `(full commit, path)` history events that touched only a live legacy path.
    pub events: HashSet<(String, String)>,
    /// Commits at or after the cut-off on the first-parent history.
    pub post: HashSet<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Legacy {
    pub scan: Scan,
    pub pages: BTreeSet<String>,
    pub exempt_paths: BTreeSet<String>,
}

type PinKey = (String, Option<Vec<String>>);

type LegacyKey = (String, Option<String>, Vec<(String, i128, u64)>, Vec<String>);

thread_local! {
    static SCANS: RefCell<HashMap<(String, String), Scan>> = RefCell::new(HashMap::new());
    static LEGACY: RefCell<HashMap<LegacyKey, BTreeSet<String>>> = RefCell::new(HashMap::new());
}

thread_local! {
    static PINNED: RefCell<Option<HashMap<PinKey, Legacy>>> = const { RefCell::new(None) };
}

/// Share one legacy inventory across the lookups of one read-only operation.
///
/// Freshness is checked once, when the scope opens, instead of per looked-up file;
/// do not hold it across anything that changes pages, receipts or history.
pub fn pinned<T>(f: impl FnOnce() -> T) -> T {
    if PINNED.with(|p| p.borrow().is_some()) {
        return f();
    }
    PINNED.with(|p| *p.borrow_mut() = Some(HashMap::new()));
    let out = f();
    PINNED.with(|p| *p.borrow_mut() = None);
    out
}

#[cfg(test)]
thread_local! {
    static TYPED_RAW_CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn run(root: &Path, args: &[&str], check: bool) -> Result<gitcmd::Output, gitcmd::GitError> {
    let mut full = vec!["--no-replace-objects", "-c", "core.quotepath=off"];
    full.extend(args);
    gitcmd::git_env(root, &full, check, None, &gitcmd::NO_GRAFTS)
}

fn git_text(root: &Path, args: &[&str]) -> Result<String, gitcmd::GitError> {
    Ok(String::from_utf8_lossy(&run(root, args, true)?.stdout).into_owned())
}

fn git_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>, gitcmd::GitError> {
    Ok(run(root, args, true)?.stdout)
}

/// HEAD of the repository enclosing `root` (the store folder may be a subfolder of it).
fn head(root: &Path) -> Option<String> {
    let inside = gitcmd::git(root, &["rev-parse", "--is-inside-work-tree"], false, None).ok()?;
    if inside.code != 0 || String::from_utf8_lossy(&inside.stdout).trim() != "true" {
        return None;
    }
    let p = gitcmd::git(root, &["rev-parse", "--verify", "-q", "HEAD"], false, None).ok()?;
    let h = String::from_utf8_lossy(&p.stdout).trim().to_string();
    (p.code == 0 && !h.is_empty()).then_some(h)
}

fn shallow(root: &Path) -> bool {
    if let Ok(p) = gitcmd::git(root, &["rev-parse", "--is-shallow-repository"], false, None)
        && p.code == 0
        && String::from_utf8_lossy(&p.stdout).trim() == "true"
    {
        return true;
    }
    match gitcmd::git(root, &["rev-parse", "--git-common-dir"], false, None) {
        Ok(p) if p.code == 0 => root
            .join(String::from_utf8_lossy(&p.stdout).trim())
            .join("shallow")
            .exists(),
        _ => false,
    }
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
        let spec = format!("{commit}:./{name}");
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
    let Some(head) = head(root) else {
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
            "--relative",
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
        post: post.iter().map(|c| c.to_string()).collect(),
    })
}

/// Receipt files under `.atlas/receipts`; a symlinked component is never entered.
fn receipt_files(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in rd.filter_map(|e| e.ok()) {
            let path = entry.path();
            match std::fs::symlink_metadata(&path) {
                Ok(m) if m.file_type().is_dir() => walk(&path, out),
                Ok(m) if m.file_type().is_symlink() => {}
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
    let mut out = Vec::new();
    if has_symlink_component(root, &[".atlas/receipts"]) {
        return out;
    }
    let base = root.join(".atlas").join("receipts");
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

/// True for a path with a symlink component or an existing non-regular final entry.
fn unsafe_path(root: &Path, rel: &str) -> bool {
    if has_symlink_component(root, &[rel]) {
        return true;
    }
    std::fs::symlink_metadata(root.join(rel)).is_ok_and(|m| !m.file_type().is_file())
}

/// True when the header classifies as raw; fails closed when it cannot be read or parsed.
pub fn typed_raw(path: &Path, schema_version: &str) -> bool {
    #[cfg(test)]
    TYPED_RAW_CALLS.with(|c| c.borrow_mut().push(path.to_string_lossy().into_owned()));
    match std::fs::symlink_metadata(path) {
        Ok(m) if !m.file_type().is_file() => return true,
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    }
    match read_header(path, schema_version) {
        Ok(meta) => is_raw_type(&meta),
        Err(_) => true,
    }
}

/// True when a committed version that matters for an absent candidate is raw-typed or unreadable:
/// the last committed one and every one at or after the cut-off.
fn committed_typed_raw(root: &Path, rel: &str, sc: &Scan, version: &str) -> bool {
    let blob = |commit: &str| -> Option<Vec<u8>> {
        let spec = format!("{commit}:./{rel}");
        let p = run(root, &["cat-file", "blob", &spec], false).ok()?;
        (p.code == 0).then_some(p.stdout)
    };
    let literal = format!(":(literal){rel}");
    let Ok(listing) = git_text(
        root,
        &[
            "log",
            "--first-parent",
            "--full-history",
            "-m",
            "--diff-merges=first-parent",
            "--format=%H",
            "--",
            &literal,
        ],
    ) else {
        return true;
    };
    let touching: Vec<&str> = listing.split_whitespace().collect();
    let Some(newest) = touching.first() else {
        return false;
    };
    let mut versions = vec![blob(newest).or_else(|| blob(&format!("{newest}^1")))];
    versions.extend(touching.iter().filter(|c| sc.post.contains(**c)).map(|c| blob(c)));
    versions.into_iter().flatten().any(|data| {
        match read_header_from(std::io::Cursor::new(data), &root.join(rel), version) {
            Ok(meta) => is_raw_type(&meta),
            Err(_) => true,
        }
    })
}

fn absent(root: &Path, rel: &str) -> bool {
    std::fs::symlink_metadata(root.join(rel)).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn protected(root: &Path, candidates: &BTreeSet<String>, sc: &Scan) -> BTreeSet<String> {
    let named = receipt_named(root);
    let version = schema_version(crate::core::schema::load_schema(root).ok().as_ref());
    let mut out: BTreeSet<String> = candidates.iter().filter(|p| named.contains(*p)).cloned().collect();
    for p in candidates {
        if out.contains(p) {
            continue;
        }
        let raw = if unsafe_path(root, p) {
            true
        } else if absent(root, p) {
            committed_typed_raw(root, p, sc, &version)
        } else {
            typed_raw(&root.join(p), &version)
        };
        if raw {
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
    let mut rels: Vec<String> = touched.iter().cloned().collect();
    rels.extend(receipt_files(root).iter().filter_map(|p| {
        p.strip_prefix(root)
            .ok()
            .map(|r| r.to_string_lossy().replace('\\', "/"))
    }));
    rels.push(".atlas/redirects.yaml".to_string());
    rels.iter()
        .map(|rel| {
            if has_symlink_component(root, &[rel.as_str()]) {
                (root.join(rel).to_string_lossy().into_owned(), -1, 0)
            } else {
                stamp(&root.join(rel))
            }
        })
        .collect()
}

fn safe_candidates(root: &Path, live: &BTreeSet<String>) -> BTreeSet<String> {
    live.iter()
        .filter(|rel| {
            !unsafe_path(root, rel) && std::fs::symlink_metadata(root.join(rel)).is_ok_and(|m| m.file_type().is_file())
        })
        .cloned()
        .collect()
}

/// Legacy pages present in the working tree and the paths whose history is not raw.
///
/// Paths under `forbidden_roots` (excluded mesh members) are dropped before any
/// filesystem access, so they are neither read nor exempt.
pub fn analyse(root: &Path, forbidden_roots: &[PathBuf]) -> Legacy {
    analyse_with(root, Some(forbidden_roots))
}

/// `analyse` with the active mesh exclusions of the store derived from the same
/// discovery xref uses. When that fails (or re-enters), nothing is read or exempt.
pub fn analyse_active(root: &Path) -> Legacy {
    analyse_with(root, None)
}

thread_local! {
    static DISCOVERING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn active_forbidden(root: &Path) -> Option<Vec<PathBuf>> {
    if DISCOVERING.with(|d| d.replace(true)) {
        return None;
    }
    let found = crate::core::xref::mesh_roots(root).ok().map(|(_, forbidden)| forbidden);
    DISCOVERING.with(|d| d.set(false));
    found
}

fn analyse_with(root: &Path, forbidden_roots: Option<&[PathBuf]>) -> Legacy {
    if !PINNED.with(|p| p.borrow().is_some()) {
        return analyse_uncached(root, forbidden_roots);
    }
    let mut forbidden: Option<Vec<String>> = forbidden_roots.map(|f| {
        f.iter()
            .map(|p| crate::core::paths::s(&crate::core::paths::abspath(p)))
            .collect()
    });
    if let Some(f) = forbidden.as_mut() {
        f.sort();
    }
    let key = (crate::core::paths::s(&crate::core::paths::resolve(root)), forbidden);
    if let Some(hit) = PINNED.with(|p| p.borrow().as_ref().and_then(|m| m.get(&key).cloned())) {
        return hit;
    }
    let result = analyse_uncached(root, forbidden_roots);
    PINNED.with(|p| {
        if let Some(m) = p.borrow_mut().as_mut() {
            m.insert(key, result.clone());
        }
    });
    result
}

fn analyse_uncached(root: &Path, forbidden_roots: Option<&[PathBuf]>) -> Legacy {
    let sc = scan(root);
    let derived;
    let forbidden_roots = match forbidden_roots {
        Some(f) => f,
        None => {
            let Some(f) = active_forbidden(root) else {
                return Legacy {
                    scan: sc,
                    ..Default::default()
                };
            };
            derived = f;
            &derived
        }
    };
    let mut touched: BTreeSet<String> = sc.live.clone();
    touched.extend(sc.events.iter().map(|(_, p)| p.clone()));
    if !forbidden_roots.is_empty() {
        let forbidden: Vec<PathBuf> = forbidden_roots.iter().map(|f| crate::core::paths::abspath(f)).collect();
        touched.retain(|rel| {
            let candidate = crate::core::paths::abspath(&root.join(rel));
            !forbidden.iter().any(|f| candidate.starts_with(f))
        });
    }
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
            let prot = protected(root, &touched, &sc);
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
    analyse_active(root).pages
}

/// `legacy_pages(root, forbidden_roots)`.
pub fn legacy_pages_excluding(root: &Path, forbidden_roots: &[PathBuf]) -> BTreeSet<String> {
    analyse(root, forbidden_roots).pages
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
    let cutoff = analyse(root, &[]).scan.cutoff;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const ORDINARY: &[u8] = b"---\ntype: memory\ntitle: T\n---\nbody\n";

    fn repo(name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        // Outside the checkout: its ancestor atlas-mesh.json must not decide mesh discovery.
        let root = std::env::temp_dir().join(format!("atlas-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| crate::core::gitcmd::out(&root, args, true).unwrap();
        git(&["init", "-q"]);
        for (rel, data) in files {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, data).unwrap();
        }
        git(&["add", "-A"]);
        git(&["-c", "user.name=T", "-c", "user.email=t@e", "commit", "-q", "-m", "one"]);
        root
    }

    fn commit_all(root: &Path) {
        let git = |args: &[&str]| crate::core::gitcmd::out(root, args, true).unwrap();
        git(&["add", "-A"]);
        git(&["-c", "user.name=T", "-c", "user.email=t@e", "commit", "-q", "-m", "two"]);
    }

    #[test]
    fn supported_raw_header_spellings_are_not_legacy() {
        let cases: [(&str, &[u8]); 4] = [
            ("crlf", b"---\r\ntype: raw\r\ntitle: T\r\n---\r\nbody\r\n"),
            ("flow", b"---\n{type: raw, title: T}\n---\nbody\n"),
            ("block", b"---\ntype: |\n  raw\ntitle: T\n---\nbody\n"),
            ("unterminated", b"---\ntype: memory\n"),
        ];
        for (label, data) in cases {
            let root = repo(&format!("legacy-hdr-{label}"), &[("n/old.raw.md", data)]);
            assert!(!legacy_pages(&root).contains("n/old.raw.md"), "{label}");
            assert!(!analyse(&root, &[]).exempt_paths.contains("n/old.raw.md"), "{label}");
        }
        let root = repo("legacy-hdr-ok", &[("n/old.raw.md", ORDINARY)]);
        assert!(legacy_pages(&root).contains("n/old.raw.md"));
        crate::core::gitcmd::out(&root, &["rm", "-q", "n/old.raw.md"], true).unwrap();
        commit_all(&root);
        assert!(analyse(&root, &[]).exempt_paths.contains("n/old.raw.md"));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_candidate_parent_and_atlas_are_not_exempt() {
        use std::os::unix::fs::symlink;
        let root = repo(
            "legacy-symlink",
            &[("n/old.raw.md", ORDINARY), ("d/old.raw.md", ORDINARY)],
        );
        let outside = crate::core::pyval::test_dir("legacy-symlink-outside");
        fs::write(outside.join("old.raw.md"), ORDINARY).unwrap();
        fs::remove_file(root.join("n/old.raw.md")).unwrap();
        symlink(outside.join("old.raw.md"), root.join("n/old.raw.md")).unwrap();
        fs::remove_dir_all(root.join("d")).unwrap();
        symlink(&outside, root.join("d")).unwrap();
        let analysis = analyse(&root, &[]);
        for rel in ["n/old.raw.md", "d/old.raw.md"] {
            assert!(!analysis.pages.contains(rel), "{rel}");
            assert!(!analysis.exempt_paths.contains(rel), "{rel}");
        }
        assert!(unsafe_path(&root, "d/old.raw.md"));

        fs::create_dir_all(outside.join("receipts")).unwrap();
        fs::write(outside.join("receipts/x.receipt.json"), r#"{"artifact_path": "a"}"#).unwrap();
        symlink(&outside, root.join(".atlas")).unwrap();
        assert!(receipt_files(&root).is_empty());
        assert!(receipt_named(&root).is_empty());
    }

    #[test]
    fn focused_subfolder_walk_keeps_legacy_pages_with_store_root() {
        use crate::core::paths::{iter_concept_md, iter_concept_md_in};
        let root = repo("legacy-subfolder", &[("n/old.raw.md", ORDINARY)]);
        let folder = root.join("n");
        let page = folder.join("old.raw.md");
        // A subfolder is itself a valid embedded store: its history is scoped to the folder.
        assert!(iter_concept_md(&folder, ".atlas-staging").contains(&page));
        assert!(iter_concept_md_in(&folder, &root, ".atlas-staging").contains(&page));
    }

    #[test]
    fn excluded_member_pages_are_dropped_before_access() {
        let root = repo(
            "legacy-excluded",
            &[("n/old.raw.md", ORDINARY), ("member/n/old.raw.md", ORDINARY)],
        );
        assert!(legacy_pages(&root).contains("member/n/old.raw.md"));
        let got = legacy_pages_excluding(&root, &[root.join("member")]);
        assert_eq!(got, BTreeSet::from(["n/old.raw.md".to_string()]));
        assert!(
            !analyse(&root, &[root.join("member")])
                .exempt_paths
                .contains("member/n/old.raw.md")
        );
    }

    fn excluded_member_store(name: &str) -> PathBuf {
        let mesh =
            br#"{"version":1,"stores":[{"id":"example.org/test-owner/member","path":"member","mesh_member":false}]}"#;
        repo(
            name,
            &[
                ("n/old.raw.md", ORDINARY),
                ("member/n/old.raw.md", ORDINARY),
                ("atlas-mesh.json", mesh),
            ],
        )
    }

    #[test]
    fn page_lookups_derive_mesh_exclusions_before_access() {
        let root = excluded_member_store("legacy-derived-excluded");
        TYPED_RAW_CALLS.with(|c| c.borrow_mut().clear());
        assert_eq!(
            legacy_rel(&root, &root.join("n/old.raw.md")).as_deref(),
            Some("n/old.raw.md")
        );
        assert_eq!(
            crate::core::paths::raw_alias(&root, &root.join("n/old.raw.md"), None),
            Ok(false)
        );
        assert_eq!(legacy_pages(&root), BTreeSet::from(["n/old.raw.md".to_string()]));
        assert!(legacy_rel(&root, &root.join("member/n/old.raw.md")).is_none());
        let calls = TYPED_RAW_CALLS.with(|c| c.borrow().clone());
        assert!(!calls.iter().any(|c| c.contains("/member/")), "{calls:?}");
        assert!(legacy_pages_excluding(&root, &[]).contains("member/n/old.raw.md"));
    }

    fn git_out(root: &Path, args: &[&str]) -> String {
        crate::core::gitcmd::out(root, args, true).unwrap()
    }

    const CONTRACT_ON: &[u8] = br#"{"capabilities":{"raw":{"enabled":true}}}"#;
    const CONTRACT_OFF: &[u8] = br#"{"capabilities":{"raw":{"enabled":false}}}"#;

    #[test]
    fn grafts_cannot_erase_the_cutoff() {
        let root = repo("legacy-graft", &[("n/old.raw.md", ORDINARY), ("SCHEMA.json", b"{}")]);
        fs::write(root.join("SCHEMA.json"), CONTRACT_ON).unwrap();
        commit_all(&root);
        fs::write(root.join("SCHEMA.json"), CONTRACT_OFF).unwrap();
        fs::write(root.join("n/new.raw.md"), ORDINARY).unwrap();
        commit_all(&root);
        let expected = BTreeSet::from(["n/old.raw.md".to_string()]);
        assert_eq!(legacy_pages(&root), expected);
        let head = git_out(&root, &["rev-parse", "HEAD"]);
        let first = git_out(&root, &["rev-list", "--max-parents=0", "HEAD"]);
        fs::write(root.join(".git/info/grafts"), format!("{head} {first}\n")).unwrap();
        assert_eq!(
            git_out(&root, &["rev-list", "--first-parent", "HEAD"]).lines().count(),
            2
        );
        SCANS.with(|c| c.borrow_mut().clear());
        assert_eq!(legacy_pages(&root), expected);
        assert!(!analyse(&root, &[]).exempt_paths.contains("n/new.raw.md"));
    }

    #[test]
    fn embedded_store_keeps_legacy_exemptions_store_relative() {
        let project = repo(
            "legacy-embedded",
            &[("README.md", b"# P\n"), ("docs/n/old.raw.md", ORDINARY)],
        );
        fs::write(project.join("src.raw.md"), ORDINARY).unwrap();
        commit_all(&project);
        let store = project.join("docs");
        assert_eq!(legacy_pages(&store), BTreeSet::from(["n/old.raw.md".to_string()]));
        fs::write(store.join("SCHEMA.json"), CONTRACT_ON).unwrap();
        fs::write(store.join("n/new.raw.md"), ORDINARY).unwrap();
        commit_all(&project);
        SCANS.with(|c| c.borrow_mut().clear());
        let analysis = analyse(&store, &[]);
        assert_eq!(analysis.pages, BTreeSet::from(["n/old.raw.md".to_string()]));
        assert!(analysis.scan.cutoff.is_some());
        assert!(!analysis.exempt_paths.contains("n/new.raw.md"));
    }

    #[test]
    fn deleted_page_converted_to_raw_is_not_exempt() {
        let root = repo(
            "legacy-converted",
            &[("n/old.raw.md", ORDINARY), ("SCHEMA.json", CONTRACT_ON)],
        );
        fs::write(root.join("n/old.raw.md"), b"---\ntype: raw\ntitle: E\n---\nbody\n").unwrap();
        commit_all(&root);
        git_out(&root, &["rm", "-q", "-f", "n/old.raw.md"]);
        assert!(!analyse(&root, &[]).exempt_paths.contains("n/old.raw.md"));
        commit_all(&root);
        SCANS.with(|c| c.borrow_mut().clear());
        assert!(!analyse(&root, &[]).exempt_paths.contains("n/old.raw.md"));
    }

    #[test]
    fn one_inventory_per_pinned_scope() {
        let root = repo(
            "legacy-pinned",
            &[
                ("n/a.raw.md", ORDINARY),
                ("n/b.raw.md", ORDINARY),
                ("n/c.raw.md", ORDINARY),
            ],
        );
        TYPED_RAW_CALLS.with(|c| c.borrow_mut().clear());
        pinned(|| {
            for name in ["a", "b", "c"] {
                assert!(legacy_rel(&root, &root.join(format!("n/{name}.raw.md"))).is_some());
            }
        });
        assert_eq!(TYPED_RAW_CALLS.with(|c| c.borrow().len()), 3);
        fs::write(root.join("n/a.raw.md"), b"---\ntype: raw\n---\n").unwrap();
        assert!(legacy_rel(&root, &root.join("n/a.raw.md")).is_none());
    }

    #[test]
    fn reentrant_discovery_reads_nothing_and_exempts_nothing() {
        let root = excluded_member_store("legacy-reentrant");
        DISCOVERING.with(|d| d.set(true));
        let got = analyse_active(&root);
        DISCOVERING.with(|d| d.set(false));
        assert!(got.pages.is_empty() && got.exempt_paths.is_empty());
    }
}

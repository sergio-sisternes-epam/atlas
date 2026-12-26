//! Port of `scripts/atlas_cli/core/ignore_guard.py`: keep derived indexes out
//! of git via the repository's local exclude file.
//!
//! Primary guard: `/.atlas/indexes/` in the project root's repository
//! ([`ensure_indexes_ignored`]). Legacy guard: `.atlas-index/` in the store's
//! repository ([`ensure_index_ignored`]). Only `info/exclude` is ever edited.

use regex::Regex;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use super::gitcmd::{Output, run_capture};
use super::paths::{resolve, s};

pub const INDEX_DIR: &str = ".atlas-index";
pub const MESH_LOCK_CODE: &str = "atlas_mesh_lock_ignore_failed";
pub const INDEXES_DIR: &str = ".atlas/indexes";

pub const IGNORED_ADDED: &str = "ignored_added";
pub const ALREADY_IGNORED: &str = "already_ignored";
pub const NOT_GIT: &str = "not_git";
pub const NOT_A_STORE: &str = "not_a_store";
pub const FAILED: &str = "failed";

pub const MESH_PATTERNS: [&str; 2] = ["atlas-mesh.json.lock*", ".atlas-mesh.json.*.tmp"];

fn glob_special() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([*?\[\]\\])").unwrap())
}

/// Outcome of an ignore guard: `status` is one of the module constants.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GuardResult {
    pub status: String,
    pub code: String,
    pub pattern: String,
    pub path: Option<String>,
    pub line: Option<String>,
    pub reason: Option<String>,
    pub note: String,
}

impl GuardResult {
    fn new(status: &str, code: &str, pattern: &str) -> Self {
        GuardResult {
            status: status.into(),
            code: code.into(),
            pattern: pattern.into(),
            ..Default::default()
        }
    }

    fn with_note(mut self, note: &str) -> Self {
        self.note = note.into();
        self
    }

    /// Info item when a line was added, warning item on failure, else `None`.
    pub fn item(&self) -> Option<Value> {
        if self.status == IGNORED_ADDED {
            return Some(json!({
                "id": self.code.replace("_ignore_failed", "_ignored"),
                "path": self.path,
                "msg": format!(
                    "added '{}' to git info/exclude so {} untracked",
                    self.line.as_deref().unwrap_or("None"),
                    self.note
                ),
                "line": self.line,
            }));
        }
        let reason = self.reason.as_deref().unwrap_or("None");
        if self.status == FAILED && self.code == MESH_LOCK_CODE {
            return Some(json!({
                "code": self.code,
                "level": "warning",
                "message": format!(
                    "could not add atlas-mesh.json.lock* and temp-file rules to {}: {reason}; add them to .gitignore or info/exclude yourself",
                    self.path.as_deref().filter(|p| !p.is_empty()).unwrap_or("info/exclude")
                ),
            }));
        }
        if self.status == FAILED {
            let target = self.path.as_deref().filter(|p| !p.is_empty()).unwrap_or("info/exclude");
            let what = self.line.as_deref().filter(|l| !l.is_empty()).unwrap_or(&self.pattern);
            let message = format!(
                "could not add {what} to {target}: {reason}; add it to .gitignore or info/exclude yourself to keep derived indexes out of commits"
            );
            return Some(json!({
                "code": self.code,
                "id": self.code,
                "level": "warning",
                "path": target,
                "reason": self.reason,
                "message": message,
                "msg": message,
            }));
        }
        None
    }
}

pub fn is_warning(item: Option<&Value>) -> bool {
    match item {
        Some(v) if super::meshfile::truthy(v) => v.get("level").and_then(Value::as_str) == Some("warning"),
        _ => false,
    }
}

fn run_git(cwd: &Path, args: &[&str]) -> Option<Output> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(cwd);
    run_capture(&mut cmd, None, Some(Duration::from_secs(15)), true).ok()
}

fn git(store: &Path, args: &[&str]) -> Option<String> {
    let p = run_git(store, args)?;
    if p.code != 0 {
        return None;
    }
    Some(super::gitcmd::text(&p.stdout).trim().to_string())
}

fn git_error(proc: Option<&Output>, what: &str) -> String {
    let Some(p) = proc else {
        return format!("{what} could not run");
    };
    let err = super::gitcmd::text(&p.stderr);
    let out = super::gitcmd::text(&p.stdout);
    let raw = if !err.is_empty() { err } else { out };
    let detail = crate::util::splitlines(raw.trim()).last().map(|s| s.to_string());
    match detail {
        Some(d) => format!("{what} failed (exit {}: {d})", p.code),
        None => format!("{what} failed (exit {})", p.code),
    }
}

fn os_reason(e: &std::io::Error) -> String {
    super::owned_lock::strerror(e)
}

fn normalise(line: &str) -> String {
    let mut text = line.trim();
    if let Some(rest) = text.strip_prefix("**/") {
        text = rest;
    }
    text.trim_end_matches('/').to_string()
}

fn content_lines(lines: &[&str]) -> Vec<String> {
    lines
        .iter()
        .map(|raw| raw.trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!'))
        .collect()
}

/// True when an existing exclude line already ignores the store's index dir.
fn covered(lines: &[&str], rel_posix: &str) -> bool {
    let target = if rel_posix.is_empty() {
        INDEX_DIR.to_string()
    } else {
        format!("{rel_posix}/{INDEX_DIR}")
    };
    for line in content_lines(lines) {
        let norm = normalise(&line);
        if norm == INDEX_DIR || norm.trim_start_matches('/') == target {
            return true;
        }
    }
    false
}

/// True when an existing exclude line already ignores `<rel>/.atlas/indexes/`.
fn covers_indexes(lines: &[&str], rel_posix: &str) -> bool {
    let names = [".atlas", INDEXES_DIR];
    let targets: Vec<String> = names
        .iter()
        .map(|n| {
            if rel_posix.is_empty() {
                n.to_string()
            } else {
                format!("{rel_posix}/{n}")
            }
        })
        .collect();
    for line in content_lines(lines) {
        let anywhere = line.starts_with("**/");
        let norm = normalise(&line);
        let bare = norm.trim_start_matches('/');
        if (anywhere || !norm.contains('/')) && names.contains(&bare) {
            return true;
        }
        if targets.iter().any(|t| t == bare) {
            return true;
        }
    }
    false
}

fn check_ignored(cwd: &Path, probe: &Path) -> Option<i32> {
    run_git(cwd, &["check-ignore", "-q", "--", &s(probe)]).map(|p| p.code)
}

fn rel_posix_of(anchor: &Path, top: &str) -> Option<String> {
    let a = resolve(anchor);
    let t = resolve(Path::new(top));
    let rel = a.strip_prefix(&t).ok()?;
    let r = s(rel);
    Some(if r.is_empty() || r == "." { String::new() } else { r })
}

fn exclude_path(anchor: &Path, raw: &str) -> PathBuf {
    let exclude = PathBuf::from(raw);
    if exclude.is_absolute() {
        exclude
    } else {
        resolve(&anchor.join(exclude))
    }
}

fn read_lossy(path: &Path) -> std::io::Result<String> {
    Ok(String::from_utf8_lossy(&std::fs::read(path)?).into_owned())
}

fn append(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut fh = std::fs::OpenOptions::new().append(true).create(true).open(path)?;
    fh.write_all(text.as_bytes())
}

fn guard(anchor: &Path, subdir: &str, code: &str, note: &str, is_covered: fn(&[&str], &str) -> bool) -> GuardResult {
    let pattern = format!("/{subdir}/");
    let failed = |reason: String, path: Option<&Path>, line: Option<&str>| GuardResult {
        status: FAILED.into(),
        code: code.into(),
        pattern: pattern.clone(),
        path: path.map(s),
        line: line.map(String::from),
        reason: Some(reason),
        note: note.into(),
    };
    if crate::util::which("git").is_none() || !anchor.is_dir() {
        return GuardResult::new(NOT_GIT, code, &pattern).with_note(note);
    }
    if git(anchor, &["rev-parse", "--is-inside-work-tree"]).as_deref() != Some("true") {
        return GuardResult::new(NOT_GIT, code, &pattern).with_note(note);
    }
    let top_proc = run_git(anchor, &["rev-parse", "--show-toplevel"]);
    let top = match &top_proc {
        Some(p) if p.code == 0 && !super::gitcmd::text(&p.stdout).trim().is_empty() => {
            super::gitcmd::text(&p.stdout).trim().to_string()
        }
        _ => {
            return failed(
                git_error(top_proc.as_ref(), "git rev-parse --show-toplevel"),
                None,
                None,
            );
        }
    };
    let path_proc = run_git(anchor, &["rev-parse", "--git-path", "info/exclude"]);
    let raw_exclude = match &path_proc {
        Some(p) if p.code == 0 && !super::gitcmd::text(&p.stdout).trim().is_empty() => {
            super::gitcmd::text(&p.stdout).trim().to_string()
        }
        _ => {
            return failed(
                git_error(path_proc.as_ref(), "git rev-parse --git-path info/exclude"),
                None,
                None,
            );
        }
    };
    let Some(rel_posix) = rel_posix_of(anchor, &top) else {
        return failed(
            "the directory is outside the git work tree reported by git".into(),
            None,
            None,
        );
    };
    let exclude = exclude_path(anchor, &raw_exclude);
    let escaped = glob_special().replace_all(&rel_posix, r"\$1").into_owned();
    let line = if escaped.is_empty() {
        pattern.clone()
    } else {
        format!("/{escaped}/{subdir}/")
    };
    let mut existing = String::new();
    if exclude.exists() || exclude.is_symlink() {
        match read_lossy(&exclude) {
            Ok(t) => existing = t,
            Err(e) => {
                return failed(
                    format!("cannot read it ({})", os_reason(&e)),
                    Some(&exclude),
                    Some(&line),
                );
            }
        }
    }
    if is_covered(&crate::util::splitlines(&existing), &rel_posix) {
        return GuardResult {
            status: ALREADY_IGNORED.into(),
            code: code.into(),
            pattern: pattern.clone(),
            path: Some(s(&exclude)),
            line: Some(line),
            reason: None,
            note: note.into(),
        };
    }
    let prefix = if existing.is_empty() || existing.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    if let Err(e) = append(&exclude, &format!("{prefix}{line}\n")) {
        // Unwritable exclude: fine only when git already ignores the directory another way.
        let probe = anchor.join(subdir).join(".atlas-probe");
        let status = if check_ignored(anchor, &probe) == Some(0) {
            ALREADY_IGNORED
        } else {
            return failed(
                format!("cannot write it ({})", os_reason(&e)),
                Some(&exclude),
                Some(&line),
            );
        };
        return GuardResult {
            status: status.into(),
            code: code.into(),
            pattern: pattern.clone(),
            path: Some(s(&exclude)),
            line: Some(line),
            reason: None,
            note: note.into(),
        };
    }
    GuardResult {
        status: IGNORED_ADDED.into(),
        code: code.into(),
        pattern,
        path: Some(s(&exclude)),
        line: Some(line),
        reason: None,
        note: note.into(),
    }
}

/// Legacy guard: `.atlas-index/` in the store's repository. Never fails.
pub fn guard_index(store: &Path) -> GuardResult {
    guard(
        store,
        INDEX_DIR,
        "atlas_index_ignore_failed",
        "the recall index stays",
        covered,
    )
}

/// Primary guard: `/.atlas/indexes/` (anchored at the work-tree top) in `info/exclude`.
pub fn guard_indexes(store: &Path) -> GuardResult {
    let code = "atlas_indexes_ignore_failed";
    let pattern = format!("/{INDEXES_DIR}/");
    let project = match super::index_location::resolve(store) {
        Ok(loc) => loc.project_root,
        Err(e) if e.kind == super::index_location::ErrorKind::NotAStore => {
            return GuardResult::new(NOT_A_STORE, code, &pattern);
        }
        Err(e) => {
            let mut r = GuardResult::new(FAILED, code, &pattern);
            r.reason = Some(if e.msg.is_empty() {
                "IndexLocationError".into()
            } else {
                e.msg
            });
            return r;
        }
    };
    guard_project_indexes(&project)
}

/// `guard_project_indexes(project)`: the `/.atlas/indexes/` guard anchored at a known project.
pub fn guard_project_indexes(project: &Path) -> GuardResult {
    guard(
        project,
        INDEXES_DIR,
        "atlas_indexes_ignore_failed",
        "derived indexes stay",
        covers_indexes,
    )
}

/// Append the mesh write lock and temp-file patterns to `info/exclude`. Never fails.
pub fn ensure_mesh_lock_ignored(project: &Path) -> GuardResult {
    let code = MESH_LOCK_CODE;
    let pattern = format!("/{}", MESH_PATTERNS[0]);
    let mut exclude: Option<PathBuf> = None;
    let mut run = || -> Result<GuardResult, String> {
        if crate::util::which("git").is_none() || !project.is_dir() {
            return Ok(GuardResult::new(NOT_GIT, code, &pattern));
        }
        if git(project, &["rev-parse", "--is-inside-work-tree"]).as_deref() != Some("true") {
            return Ok(GuardResult::new(NOT_GIT, code, &pattern));
        }
        let top = git(project, &["rev-parse", "--show-toplevel"]).unwrap_or_default();
        let exclude_raw = git(project, &["rev-parse", "--git-path", "info/exclude"]).unwrap_or_default();
        if top.is_empty() || exclude_raw.is_empty() {
            let mut r = GuardResult::new(FAILED, code, &pattern);
            r.reason = Some("git rev-parse failed".into());
            return Ok(r);
        }
        let rel_posix = rel_posix_of(project, &top).ok_or_else(|| {
            // `PurePath.relative_to` ValueError text.
            format!(
                "{} is not in the subpath of {}",
                crate::pyjson::py_repr_str(&s(&resolve(project))),
                crate::pyjson::py_repr_str(&s(&resolve(Path::new(&top))))
            )
        })?;
        let ex = exclude_path(project, &exclude_raw);
        exclude = Some(ex.clone());
        let escaped = glob_special().replace_all(&rel_posix, r"\$1").into_owned();
        let prefix_dir = if escaped.is_empty() {
            "/".to_string()
        } else {
            format!("/{escaped}/")
        };
        let wanted: Vec<String> = MESH_PATTERNS.iter().map(|n| format!("{prefix_dir}{n}")).collect();
        let existing = if ex.exists() {
            read_lossy(&ex).map_err(|e| os_reason(&e))?
        } else {
            String::new()
        };
        let have: Vec<&str> = crate::util::splitlines(&existing).into_iter().map(str::trim).collect();
        let missing: Vec<&String> = wanted.iter().filter(|l| !have.contains(&l.as_str())).collect();
        if missing.is_empty() {
            let mut r = GuardResult::new(ALREADY_IGNORED, code, &pattern);
            r.path = Some(s(&ex));
            return Ok(r);
        }
        let lead = if existing.is_empty() || existing.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        let body: String = missing.iter().map(|l| format!("{l}\n")).collect();
        append(&ex, &format!("{lead}{body}")).map_err(|e| os_reason(&e))?;
        let mut r = GuardResult::new(IGNORED_ADDED, code, &pattern);
        r.path = Some(s(&ex));
        r.line = Some(missing[0].clone());
        Ok(r)
    };
    match run() {
        Ok(r) => r,
        Err(reason) => {
            let mut r = GuardResult::new(FAILED, code, &pattern);
            r.path = exclude.as_deref().map(s);
            r.reason = Some(reason);
            r
        }
    }
}

/// Append `.atlas-index/` to `info/exclude` when needed.
pub fn ensure_index_ignored(store: &Path) -> Option<Value> {
    guard_index(store).item()
}

/// Append `/.atlas/indexes/` to `info/exclude` when needed.
pub fn ensure_indexes_ignored(store: &Path) -> Option<Value> {
    guard_indexes(store).item()
}

/// Read-only: is `.atlas/indexes/` actually ignored? `status` ok | missing | failed | n/a.
pub fn indexes_ignore_status(store: Option<&Path>, project: Option<&Path>) -> Value {
    let project: PathBuf = match project {
        Some(p) => p.to_path_buf(),
        None => match store.map(super::index_location::resolve) {
            Some(Ok(loc)) => loc.project_root,
            Some(Err(e)) => {
                let reason = if e.msg.is_empty() {
                    "IndexLocationError".to_string()
                } else {
                    e.msg
                };
                return json!({"status": FAILED, "reason": reason});
            }
            None => {
                return json!({"status": FAILED, "reason": "expected str, bytes or os.PathLike object, not NoneType"});
            }
        },
    };
    if crate::util::which("git").is_none() || !project.is_dir() {
        return json!({"status": "n/a", "reason": "not in a git work tree"});
    }
    if git(&project, &["rev-parse", "--is-inside-work-tree"]).as_deref() != Some("true") {
        return json!({"status": "n/a", "reason": "not in a git work tree"});
    }
    let probe = project.join(INDEXES_DIR).join(".atlas-probe");
    let proc = run_git(&project, &["check-ignore", "-q", "--", &s(&probe)]);
    match &proc {
        Some(p) if p.code == 0 => json!({"status": "ok", "reason": null}),
        Some(p) if p.code == 1 => {
            json!({"status": "missing", "reason": format!("{INDEXES_DIR}/ is not ignored by .gitignore or info/exclude")})
        }
        _ => json!({"status": FAILED, "reason": git_error(proc.as_ref(), "git check-ignore")}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_rules() {
        assert!(covered(&["**/.atlas-index/"], "sub"));
        assert!(covered(&["/sub/.atlas-index"], "sub"));
        assert!(!covered(&["# .atlas-index", "!.atlas-index"], ""));
        assert!(covers_indexes(&[".atlas/"], "x"));
        assert!(covers_indexes(&["/x/.atlas/indexes/"], "x"));
        assert!(!covers_indexes(&["/y/.atlas/"], "x"));
    }

    #[test]
    fn failed_item_shape() {
        let mut r = GuardResult::new(FAILED, "atlas_indexes_ignore_failed", "/.atlas/indexes/");
        r.reason = Some("boom".into());
        let item = r.item().unwrap();
        assert_eq!(item["path"], "info/exclude");
        assert_eq!(
            item["message"],
            "could not add /.atlas/indexes/ to info/exclude: boom; add it to .gitignore or info/exclude yourself to keep derived indexes out of commits"
        );
    }
}

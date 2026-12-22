//! Port of `scripts/atlas_cli/core/gitops.py`: git helpers for mount/resolve.
//! Git is the overlay.

use regex::Regex;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use super::auth::TOKEN_ENV_KEYS;
use super::identity::urlsplit;
use super::paths::{normpath, resolve, s};

pub const EMPTY_MOUNT_AUTHOR: &str = "Atlas CLI";
pub const EMPTY_MOUNT_EMAIL: &str = "atlas@example.invalid";
pub const EMPTY_MOUNT_DATE: &str = "2000-01-01T00:00:00+00:00";
pub const EMPTY_MOUNT_MESSAGE: &str = "Initialize empty Atlas mount";

pub const SHARED_BRANCH: &str = "atlas";
pub const SCHEMA_BLOB: &str = "SCHEMA.json";
pub const CONTRACT_BLOB: &str = "CONTRACT.json";
pub const CONTRACT_BLOBS: [&str; 2] = [SCHEMA_BLOB, CONTRACT_BLOB];

pub fn has_git() -> bool {
    crate::util::which("git").is_some()
}

/// `run_git(args, cwd, env, drop_keys, input_text)` → `(code, stdout.strip(), stderr.strip())`.
pub fn run_git_full(
    args: &[String],
    cwd: Option<&Path>,
    env: &[(&str, &str)],
    drop_keys: &[&str],
    input_text: Option<&str>,
) -> (i32, String, String) {
    let mut cmd = Command::new("git");
    cmd.args(args);
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    for k in drop_keys {
        cmd.env_remove(k);
    }
    match super::gitcmd::run_capture(&mut cmd, input_text.map(str::as_bytes), None, input_text.is_none()) {
        Ok(p) => (
            p.code,
            super::gitcmd::text(&p.stdout).trim().to_string(),
            super::gitcmd::text(&p.stderr).trim().to_string(),
        ),
        // Python raises here (FileNotFoundError / NotADirectoryError); callers
        // only see a failed command.
        Err(e) => (127, String::new(), super::gitcmd::spawn_error(&e, "git")),
    }
}

fn sv(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

/// `run_git(args, cwd=cwd)`.
pub fn run_git(args: &[&str], cwd: Option<&Path>) -> (i32, String, String) {
    run_git_full(&sv(args), cwd, &[], &[], None)
}

pub fn git_root(start: &Path) -> Option<PathBuf> {
    let (code, out, _) = run_git(&["rev-parse", "--show-toplevel"], Some(start));
    if code == 0 && !out.is_empty() {
        return Some(PathBuf::from(out));
    }
    None
}

pub fn is_dirty(repo: &Path) -> bool {
    let (code, out, _) = run_git(&["status", "--porcelain"], Some(repo));
    code == 0 && !out.is_empty()
}

pub fn current_branch(repo: &Path) -> String {
    let (code, out, _) = run_git(&["rev-parse", "--abbrev-ref", "HEAD"], Some(repo));
    if code == 0 {
        return out;
    }
    let (code, out, _) = run_git(&["symbolic-ref", "--short", "HEAD"], Some(repo));
    if code == 0 { out } else { String::new() }
}

/// True for an unborn checkout with no locally recorded refs.
pub fn is_empty_repository(repo: &Path) -> bool {
    let (code, _, _) = run_git(&["rev-parse", "--verify", "HEAD"], Some(repo));
    if code == 0 {
        return false;
    }
    let (code, out, _) = run_git(&["for-each-ref", "--format=%(objectname)"], Some(repo));
    code == 0 && out.is_empty()
}

/// Check the remote directly; authentication or network errors are failures.
pub fn remote_is_empty(url: &str, token: Option<&str>, backend: &str) -> (i32, bool, String) {
    let (auth, drop) = auth_args(token, &https_host(Some(url)), backend);
    let mut args = auth;
    args.extend(sv(&["ls-remote", url]));
    let (code, out, err) = run_git_full(&args, None, &[], drop, None);
    (code, code == 0 && out.is_empty(), redact(&err, token))
}

fn identity_env(with_date: bool) -> Vec<(&'static str, &'static str)> {
    let mut v = vec![
        ("GIT_AUTHOR_NAME", EMPTY_MOUNT_AUTHOR),
        ("GIT_AUTHOR_EMAIL", EMPTY_MOUNT_EMAIL),
    ];
    if with_date {
        v.push(("GIT_AUTHOR_DATE", EMPTY_MOUNT_DATE));
    }
    v.push(("GIT_COMMITTER_NAME", EMPTY_MOUNT_AUTHOR));
    v.push(("GIT_COMMITTER_EMAIL", EMPTY_MOUNT_EMAIL));
    if with_date {
        v.push(("GIT_COMMITTER_DATE", EMPTY_MOUNT_DATE));
    }
    v
}

fn empty_root_commit(repo: &Path, branch: &str) -> (i32, String) {
    let (code, tree, err) = run_git_full(&sv(&["mktree"]), Some(repo), &[], &[], Some(""));
    if code != 0 {
        return (code, err);
    }
    let (code, commit, err) = run_git_full(
        &sv(&["commit-tree", &tree, "-m", EMPTY_MOUNT_MESSAGE]),
        Some(repo),
        &identity_env(true),
        &[],
        None,
    );
    if code != 0 {
        return (code, err);
    }
    let refname = format!("refs/heads/{branch}");
    let (code, _, err) = run_git(&["update-ref", &refname, &commit], Some(repo));
    (code, err)
}

/// Create the deterministic root commit needed for a valid gitlink.
pub fn bootstrap_empty_repository(repo: &Path, branch: &str) -> (i32, String) {
    if !is_empty_repository(repo) {
        return (2, "refuse to bootstrap a repository that already has refs".into());
    }
    let (code, _, err) = run_git(&["check-ref-format", "--branch", branch], Some(repo));
    if code != 0 {
        return (
            code,
            if err.is_empty() {
                format!("invalid branch: {branch}")
            } else {
                err
            },
        );
    }
    let refname = format!("refs/heads/{branch}");
    let (code, _, err) = run_git(&["symbolic-ref", "HEAD", &refname], Some(repo));
    if code != 0 {
        return (code, err);
    }
    empty_root_commit(repo, branch)
}

fn http_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"https?://[^\s'"<>]+"#).unwrap())
}

/// `urllib.parse.urlunsplit`.
fn urlunsplit(scheme: &str, netloc: &str, path: &str, query: &str, fragment: &str) -> String {
    const USES_NETLOC: [&str; 17] = [
        "", "ftp", "http", "gopher", "nntp", "telnet", "imap", "wais", "file", "mms", "https", "shttp", "snews",
        "prospero", "rtsp", "rtsps", "rtspu",
    ];
    let mut url = path.to_string();
    let netloc_scheme = USES_NETLOC.contains(&scheme)
        || [
            "rsync",
            "svn",
            "svn+ssh",
            "sftp",
            "nfs",
            "git",
            "git+ssh",
            "ws",
            "wss",
            "itms-services",
        ]
        .contains(&scheme);
    if !netloc.is_empty() || (!scheme.is_empty() && netloc_scheme && !url.starts_with("//")) {
        if !url.is_empty() && !url.starts_with('/') {
            url = format!("/{url}");
        }
        url = format!("//{netloc}{url}");
    }
    if !scheme.is_empty() {
        url = format!("{scheme}:{url}");
    }
    if !query.is_empty() {
        url = format!("{url}?{query}");
    }
    if !fragment.is_empty() {
        url = format!("{url}#{fragment}");
    }
    url
}

/// Drop userinfo from http(s) remotes so tokens never reach logs.
pub fn redact_remote_userinfo(url: &str) -> String {
    if !url.contains("://") {
        return url.to_string();
    }
    let parts = urlsplit(url);
    if parts.scheme != "http" && parts.scheme != "https" {
        return url.to_string();
    }
    let mut netloc = parts.netloc.as_str();
    if let Some(i) = netloc.rfind('@') {
        netloc = &netloc[i + 1..];
    }
    urlunsplit(&parts.scheme, netloc, &parts.path, &parts.query, &parts.fragment)
}

/// Drop http(s) userinfo from git stdout/stderr.
pub fn redact_git_output(text: &str) -> String {
    if text.is_empty() {
        return text.to_string();
    }
    http_url_re()
        .replace_all(text, |c: &regex::Captures| redact_remote_userinfo(&c[0]))
        .into_owned()
}

/// Configured origin URL, not the insteadOf-rewritten fetch URL.
pub fn origin_url(repo: &Path) -> String {
    let (code, out, _) = run_git(&["config", "--get", "remote.origin.url"], Some(repo));
    if code == 0 && !out.is_empty() {
        redact_remote_userinfo(&out)
    } else {
        String::new()
    }
}

pub fn ref_exists(repo: &Path, branch: &str) -> bool {
    let refname = format!("refs/heads/{branch}");
    run_git(&["show-ref", "--verify", "--quiet", &refname], Some(repo)).0 == 0
}

/// True when the tree carries exactly one of SCHEMA.json / CONTRACT.json.
pub fn tree_has_schema(repo: &Path, treeish: &str) -> bool {
    let found = CONTRACT_BLOBS
        .iter()
        .filter(|blob| run_git(&["cat-file", "-e", &format!("{treeish}:{blob}")], Some(repo)).0 == 0)
        .count();
    found == 1
}

/// Empty-tree orphan ref. Does not checkout; does not copy the working tree.
pub fn create_orphan_empty_branch(repo: &Path, branch: &str) -> (i32, String) {
    if ref_exists(repo, branch) {
        return (2, format!("branch already exists: {branch}"));
    }
    let (code, _, err) = run_git(&["check-ref-format", "--branch", branch], Some(repo));
    if code != 0 {
        return (
            code,
            if err.is_empty() {
                format!("invalid branch: {branch}")
            } else {
                err
            },
        );
    }
    empty_root_commit(repo, branch)
}

/// Reuse atlas if SCHEMA.json is at the store root; else create empty orphan.
///
/// Returns (code, status, error) where status is created|reused|"".
pub fn ensure_shared_branch(repo: &Path, branch: &str, remote: &str) -> (i32, String, String) {
    if !ref_exists(repo, branch) {
        let (code, out, _) = run_git(&["ls-remote", "--heads", remote, branch], Some(repo));
        if code == 0 && !out.is_empty() {
            let spec = format!("{branch}:{branch}");
            let (fetch_code, _, fetch_err) = run_git(&["fetch", remote, &spec], Some(repo));
            if fetch_code != 0 {
                let red = redact_git_output(&fetch_err);
                return (
                    fetch_code,
                    String::new(),
                    if red.is_empty() {
                        "failed to fetch shared branch".into()
                    } else {
                        red
                    },
                );
            }
        }
    }
    if ref_exists(repo, branch) {
        if tree_has_schema(repo, branch) {
            return (0, "reused".into(), String::new());
        }
        return (
            2,
            String::new(),
            format!("branch {branch} exists but is not an Atlas root (missing {SCHEMA_BLOB} or {CONTRACT_BLOB})"),
        );
    }
    let (code, err) = create_orphan_empty_branch(repo, branch);
    if code != 0 {
        return (
            code,
            String::new(),
            if err.is_empty() {
                "orphan branch create failed".into()
            } else {
                err
            },
        );
    }
    (0, "created".into(), String::new())
}

pub fn ensure_attached_branch(repo: &Path, branch: &str) -> (i32, String) {
    let have = current_branch(repo);
    if have == branch {
        return (0, String::new());
    }
    let refname = format!("refs/heads/{branch}");
    let (mut code, _, mut err) = run_git(&["checkout", "-B", branch, &refname], Some(repo));
    if code != 0 {
        (code, _, err) = run_git(&["checkout", "-B", branch], Some(repo));
    }
    (code, err)
}

pub fn commit_all(repo: &Path, message: &str) -> (i32, String) {
    let (code, _, err) = run_git(&["add", "-A"], Some(repo));
    if code != 0 {
        return (code, err);
    }
    let (code, out, err) = run_git(&["status", "--porcelain"], Some(repo));
    if code != 0 {
        let msg = if !err.is_empty() {
            err
        } else if !out.is_empty() {
            out
        } else {
            "git status failed".into()
        };
        return (code, msg);
    }
    if out.is_empty() {
        return (0, String::new());
    }
    let (code, _, err) = run_git_full(
        &sv(&["commit", "-m", message]),
        Some(repo),
        &identity_env(false),
        &[],
        None,
    );
    (code, err)
}

/// Push source_ref to dest_url dest_branch. Fail closed if not fast-forward.
pub fn push_history(
    source: &Path,
    dest_url: &str,
    dest_branch: &str,
    token: Option<&str>,
    backend: &str,
    source_ref: &str,
) -> (i32, String) {
    let (auth, drop) = auth_args(token, &https_host(Some(dest_url)), backend);
    let with = |rest: &[&str]| {
        let mut a = auth.clone();
        a.extend(sv(rest));
        a
    };
    let (code, out, err) = run_git_full(
        &with(&["ls-remote", "--heads", dest_url, dest_branch]),
        Some(source),
        &[],
        drop,
        None,
    );
    if code != 0 {
        let r = redact(&err, token);
        return (
            code,
            if r.is_empty() {
                "unable to list destination heads".into()
            } else {
                r
            },
        );
    }
    let dest_tip = out.split_whitespace().next().unwrap_or("").to_string();
    if !dest_tip.is_empty() {
        let (fetch_code, _, fetch_err) =
            run_git_full(&with(&["fetch", dest_url, dest_branch]), Some(source), &[], drop, None);
        if fetch_code != 0 {
            return (fetch_code, redact(&fetch_err, token));
        }
        let (anc_code, _, anc_err) = run_git(&["merge-base", "--is-ancestor", &dest_tip, source_ref], Some(source));
        if anc_code == 1 {
            return (
                2,
                "destination is not a fast-forward of this history; refuse to rewrite".into(),
            );
        }
        if anc_code != 0 {
            return (
                anc_code,
                if anc_err.is_empty() {
                    "merge-base failed".into()
                } else {
                    anc_err
                },
            );
        }
    }
    let spec = format!("{source_ref}:refs/heads/{dest_branch}");
    let (code, _, err) = run_git_full(&with(&["push", dest_url, &spec]), Some(source), &[], drop, None);
    (code, redact(&err, token))
}

/// `os.path.abspath`.
fn abspath(p: &Path) -> PathBuf {
    if p.is_absolute() {
        normpath(p)
    } else {
        normpath(&super::paths::cwd().join(p))
    }
}

/// `os.path.relpath(path, start)` (lexical, like Python).
pub fn relpath(path: &Path, start: &Path) -> String {
    let comps = |p: &Path| -> Vec<String> {
        abspath(p)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect()
    };
    let a = comps(path);
    let b = comps(start);
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    let mut parts: Vec<String> = vec!["..".to_string(); b.len() - i];
    parts.extend(a[i..].iter().cloned());
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

fn rmtree_quiet(p: &Path) {
    let _ = std::fs::remove_dir_all(p);
}

fn join_posix(base: &Path, rel: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for part in rel.split('/') {
        out.push(part);
    }
    out
}

pub fn remove_submodule(parent: &Path, dest: &Path) -> (i32, String) {
    if !inside_git(parent, dest) {
        return (2, "submodule path escapes the consumer repository".into());
    }
    let rel = relpath(dest, parent).replace('\\', "/");
    run_git(&["submodule", "deinit", "-f", "--", &rel], Some(parent));
    let (code, _, err) = run_git(&["rm", "-f", "--", &rel], Some(parent));
    if code != 0 {
        let missing = err.to_lowercase().contains("did not match");
        if !missing {
            return (code, if err.is_empty() { "git rm failed".into() } else { err });
        }
        if dest.exists() {
            rmtree_quiet(dest);
        }
        return (0, String::new());
    }
    if let Some(modules) = git_path(parent, "modules") {
        let nested = join_posix(&modules, &rel);
        if nested.exists() {
            rmtree_quiet(&nested);
        }
    }
    (0, err)
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileSnapshot {
    pub path: PathBuf,
    pub content: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubmoduleSnapshot {
    pub parent: PathBuf,
    pub dest: PathBuf,
    pub dest_existed: bool,
    pub dest_was_empty: bool,
    pub dest_git_was_dir: bool,
    pub missing_dest_parents: Vec<PathBuf>,
    pub gitmodules: FileSnapshot,
    pub index: Option<FileSnapshot>,
    pub config: Option<FileSnapshot>,
    pub dest_git_config: Option<FileSnapshot>,
    pub dest_head_ref: Option<String>,
    pub dest_head_oid: Option<String>,
    pub modules_root: Option<PathBuf>,
    pub modules_root_existed: bool,
    pub modules_path: Option<PathBuf>,
    pub modules_existed: bool,
    pub modules_config: Option<FileSnapshot>,
    pub modules_head_ref: Option<String>,
    pub modules_head_oid: Option<String>,
}

fn dir_is_empty(p: &Path) -> bool {
    std::fs::read_dir(p).map(|mut r| r.next().is_none()).unwrap_or(false)
}

/// `Path.parent` (lexical; `Path("/").parent == Path("/")`).
fn parent_of(p: &Path) -> PathBuf {
    match p.parent() {
        Some(q) if !q.as_os_str().is_empty() => q.to_path_buf(),
        Some(_) => PathBuf::from("."),
        None => p.to_path_buf(),
    }
}

/// Capture all parent state that submodule add/register can mutate.
pub fn capture_submodule_state(parent: &Path, dest: &Path) -> SubmoduleSnapshot {
    let rel = relpath(dest, parent).replace('\\', "/");
    let modules_root = git_path(parent, "modules");
    let modules_path = modules_root.as_ref().map(|m| join_posix(m, &rel));
    let head_ref = git_output(dest, &["symbolic-ref", "-q", "HEAD"]);
    let head_oid = git_output(dest, &["rev-parse", "--verify", "HEAD"]);
    let modules_head_ref = git_dir_output(modules_path.as_deref(), &["symbolic-ref", "-q", "HEAD"]);
    let modules_head_oid = git_dir_output(modules_path.as_deref(), &["rev-parse", "--verify", "HEAD"]);
    let dest_git = dest.join(".git");
    SubmoduleSnapshot {
        parent: parent.to_path_buf(),
        dest: dest.to_path_buf(),
        dest_existed: dest.exists(),
        dest_was_empty: dest.is_dir() && dir_is_empty(dest),
        dest_git_was_dir: dest_git.is_dir(),
        missing_dest_parents: missing_parents(&parent_of(dest), parent),
        gitmodules: snapshot_file(&parent.join(".gitmodules")),
        index: snapshot_git_file(parent, "index"),
        config: snapshot_git_file(parent, "config"),
        dest_git_config: if dest_git.is_dir() {
            Some(snapshot_file(&dest_git.join("config")))
        } else {
            None
        },
        dest_head_ref: head_ref,
        dest_head_oid: head_oid,
        modules_root_existed: modules_root.as_ref().is_some_and(|m| m.exists()),
        modules_root,
        modules_existed: modules_path.as_ref().is_some_and(|m| m.exists()),
        modules_config: match &modules_path {
            Some(m) if m.is_dir() => Some(snapshot_file(&m.join("config"))),
            _ => None,
        },
        modules_path,
        modules_head_ref,
        modules_head_oid,
    }
}

fn os_msg(e: &std::io::Error, path: &Path) -> String {
    super::jsonutil::oserror(e, path)
}

/// `shutil.move(src, dst)` for a directory on the same file system (rename,
/// falling back to copy + remove).
fn move_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_tree(src, dst)?;
            std::fs::remove_dir_all(src)
        }
    }
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else if ft.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(entry.path())?, &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

/// Restore a captured state after a failed mount operation.
pub fn rollback_submodule_state(snapshot: &SubmoduleSnapshot) -> Vec<String> {
    let mut errors = Vec::new();
    let dest_git = snapshot.dest.join(".git");

    if snapshot.dest_existed
        && dest_git.exists()
        && let Some(e) = restore_checkout_head(
            &snapshot.dest,
            snapshot.dest_head_ref.as_deref(),
            snapshot.dest_head_oid.as_deref(),
        )
    {
        errors.push(e);
    }

    if snapshot.modules_existed
        && let Some(mp) = &snapshot.modules_path
        && let Some(e) = restore_git_dir_head(
            mp,
            snapshot.modules_head_ref.as_deref(),
            snapshot.modules_head_oid.as_deref(),
        )
    {
        errors.push(e);
    }

    if snapshot.dest_existed
        && snapshot.dest_git_was_dir
        && dest_git.is_file()
        && let Some(mp) = &snapshot.modules_path
        && mp.is_dir()
        && !snapshot.modules_existed
    {
        let r = std::fs::remove_file(&dest_git)
            .map_err(|e| os_msg(&e, &dest_git))
            .and_then(|_| move_dir(mp, &dest_git).map_err(|e| os_msg(&e, mp)));
        if let Err(e) = r {
            errors.push(format!("restore nested git directory: {e}"));
        }
    }

    for fs in [&snapshot.dest_git_config, &snapshot.modules_config]
        .into_iter()
        .flatten()
    {
        if let Some(e) = restore_file(fs) {
            errors.push(e);
        }
    }

    if !snapshot.dest_existed || snapshot.dest_was_empty {
        let mut r: Result<(), String> = Ok(());
        if snapshot.dest.exists()
            && let Err(e) = std::fs::remove_dir_all(&snapshot.dest)
        {
            r = Err(os_msg(&e, &snapshot.dest));
        }
        if r.is_ok()
            && snapshot.dest_existed
            && let Err(e) = std::fs::create_dir_all(&snapshot.dest)
        {
            r = Err(os_msg(&e, &snapshot.dest));
        }
        if let Err(e) = r {
            errors.push(format!("restore mount target: {e}"));
        }
    }

    if let Some(mp) = &snapshot.modules_path
        && mp.exists()
        && !snapshot.modules_existed
        && let Err(e) = std::fs::remove_dir_all(mp)
    {
        errors.push(format!("remove partial submodule git directory: {}", os_msg(&e, mp)));
    }

    for fs in [
        Some(&snapshot.gitmodules),
        snapshot.index.as_ref(),
        snapshot.config.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(e) = restore_file(fs) {
            errors.push(e);
        }
    }

    for path in &snapshot.missing_dest_parents {
        match std::fs::remove_dir(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => break,
        }
    }

    if let (Some(mp), Some(root)) = (&snapshot.modules_path, &snapshot.modules_root) {
        let root_parent = parent_of(root);
        let mut current = parent_of(mp);
        while current != root_parent && current != snapshot.parent {
            if &current == root && snapshot.modules_root_existed {
                break;
            }
            match std::fs::remove_dir(&current) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => break,
            }
            if &current == root {
                break;
            }
            let next = parent_of(&current);
            if next == current {
                break;
            }
            current = next;
        }
    }

    errors
}

fn snapshot_file(path: &Path) -> FileSnapshot {
    FileSnapshot {
        path: path.to_path_buf(),
        content: if path.is_file() { std::fs::read(path).ok() } else { None },
    }
}

fn snapshot_git_file(parent: &Path, name: &str) -> Option<FileSnapshot> {
    git_path(parent, name).map(|p| snapshot_file(&p))
}

fn git_output(repo: &Path, args: &[&str]) -> Option<String> {
    if !repo.join(".git").exists() {
        return None;
    }
    let (code, out, _) = run_git(args, Some(repo));
    if code == 0 && !out.is_empty() { Some(out) } else { None }
}

fn git_dir_output(git_dir: Option<&Path>, args: &[&str]) -> Option<String> {
    let gd = git_dir?;
    if !gd.is_dir() {
        return None;
    }
    let mut full = vec!["--git-dir".to_string(), s(gd)];
    full.extend(sv(args));
    let (code, out, _) = run_git_full(&full, None, &[], &[], None);
    if code == 0 && !out.is_empty() { Some(out) } else { None }
}

fn git_path(parent: &Path, name: &str) -> Option<PathBuf> {
    let (code, out, _) = run_git(&["rev-parse", "--git-path", name], Some(parent));
    if code != 0 || out.is_empty() {
        return None;
    }
    let path = PathBuf::from(out);
    Some(if path.is_absolute() {
        path
    } else {
        resolve(&parent.join(path))
    })
}

fn missing_parents(path: &Path, stop: &Path) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    let mut current = path.to_path_buf();
    while current != stop && !current.exists() {
        missing.push(current.clone());
        let next = parent_of(&current);
        if next == current {
            break;
        }
        current = next;
    }
    missing
}

fn restore_file(snapshot: &FileSnapshot) -> Option<String> {
    let r = match &snapshot.content {
        None => match std::fs::remove_file(&snapshot.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
        Some(content) => {
            let parent = parent_of(&snapshot.path);
            std::fs::create_dir_all(&parent).and_then(|_| std::fs::write(&snapshot.path, content))
        }
    };
    r.err()
        .map(|e| format!("restore {}: {}", s(&snapshot.path), os_msg(&e, &snapshot.path)))
}

fn restore_checkout_head(repo: &Path, original_ref: Option<&str>, original_oid: Option<&str>) -> Option<String> {
    let current_ref = git_output(repo, &["symbolic-ref", "-q", "HEAD"]);
    if let Some(cur) = current_ref.as_deref()
        && Some(cur) != original_ref
    {
        let (code, _, err) = run_git(&["update-ref", "-d", cur], Some(repo));
        if code != 0 {
            return Some(format!("remove bootstrap ref: {err}"));
        }
    }
    if let Some(oref) = original_ref {
        let (code, _, err) = run_git(&["symbolic-ref", "HEAD", oref], Some(repo));
        if code != 0 {
            return Some(format!("restore checkout branch: {err}"));
        }
        if let Some(oid) = original_oid {
            let (code, _, err) = run_git(&["update-ref", oref, oid], Some(repo));
            if code != 0 {
                return Some(format!("restore checkout commit: {err}"));
            }
        } else {
            let (code, _, err) = run_git(&["update-ref", "-d", oref], Some(repo));
            if code != 0 {
                return Some(format!("remove bootstrap commit: {err}"));
            }
        }
    } else if let Some(oid) = original_oid {
        let (code, _, err) = run_git(&["update-ref", "--no-deref", "HEAD", oid], Some(repo));
        if code != 0 {
            return Some(format!("restore detached checkout: {err}"));
        }
    }
    None
}

fn restore_git_dir_head(git_dir: &Path, original_ref: Option<&str>, original_oid: Option<&str>) -> Option<String> {
    let gd = s(git_dir);
    let run = |rest: &[&str]| {
        let mut full = vec!["--git-dir".to_string(), gd.clone()];
        full.extend(sv(rest));
        run_git_full(&full, None, &[], &[], None)
    };
    let current_ref = git_dir_output(Some(git_dir), &["symbolic-ref", "-q", "HEAD"]);
    if let Some(cur) = current_ref.as_deref()
        && Some(cur) != original_ref
    {
        let (code, _, err) = run(&["update-ref", "-d", cur]);
        if code != 0 {
            return Some(format!("remove submodule bootstrap ref: {err}"));
        }
    }
    if let Some(oref) = original_ref {
        let (code, _, err) = run(&["symbolic-ref", "HEAD", oref]);
        if code != 0 {
            return Some(format!("restore submodule branch: {err}"));
        }
        let (code, _, err) = match original_oid {
            Some(oid) => run(&["update-ref", oref, oid]),
            None => run(&["update-ref", "-d", oref]),
        };
        if code != 0 {
            return Some(format!("restore submodule commit: {err}"));
        }
    } else if let Some(oid) = original_oid {
        let (code, _, err) = run(&["update-ref", "--no-deref", "HEAD", oid]);
        if code != 0 {
            return Some(format!("restore detached submodule: {err}"));
        }
    }
    None
}

/// True when dest is ignored by parent git (e.g. default .atlas/ overlay).
pub fn is_ignored(parent: &Path, dest: &Path) -> bool {
    let rel = relpath(dest, parent);
    run_git(&["check-ignore", "-q", &rel], Some(parent)).0 == 0
}

pub fn inside_git(parent: &Path, dest: &Path) -> bool {
    resolve(dest).starts_with(resolve(parent))
}

pub fn https_host(url: Option<&str>) -> String {
    let url = match url {
        Some(u) if !u.is_empty() => u,
        _ => return "github.com".into(),
    };
    if let Some(rest) = url.strip_prefix("git@") {
        let h = rest.split(':').next().unwrap_or("");
        return if h.is_empty() {
            "github.com".into()
        } else {
            h.to_string()
        };
    }
    let parts = urlsplit(url);
    let host = parts.hostname().unwrap_or_else(|| "github.com".into());
    match parts.port() {
        Ok(Some(p)) if p != 0 => format!("{host}:{p}"),
        _ => host,
    }
}

pub fn redact(err: &str, token: Option<&str>) -> String {
    let mut e = err.to_string();
    if !e.is_empty()
        && let Some(t) = token.filter(|t| !t.is_empty())
    {
        e = e.replace(t, "***");
    }
    redact_git_output(&e)
}

/// Auth for clone / submodule add / submodule update.
///
/// Never set http.extraHeader=Authorization. An explicitly resolved token
/// uses a process-local URL rewrite for the already-authorized remote host.
/// The gh backend uses its credential helper with token environment
/// variables removed. Anonymous HTTPS disables helpers.
pub fn auth_args(token: Option<&str>, host: &str, backend: &str) -> (Vec<String>, &'static [&'static str]) {
    if let Some(t) = token.filter(|t| !t.is_empty()) {
        let injected = format!("https://x-access-token:{t}@{host}/");
        return (
            vec![
                "-c".into(),
                "credential.helper=".into(),
                "-c".into(),
                format!("url.{injected}.insteadOf=https://{host}/"),
            ],
            &TOKEN_ENV_KEYS,
        );
    }
    if backend == "gh" {
        return (
            sv(&[
                "-c",
                "credential.helper=",
                "-c",
                "credential.helper=!gh auth git-credential",
            ]),
            &TOKEN_ENV_KEYS,
        );
    }
    if backend == "ssh" {
        return (Vec::new(), &[]);
    }
    (sv(&["-c", "credential.helper="]), &TOKEN_ENV_KEYS)
}

pub fn clone(
    url: &str,
    dest: &Path,
    git_ref: Option<&str>,
    extra_env: &[(&str, &str)],
    token: Option<&str>,
    backend: &str,
) -> (i32, String) {
    let _ = std::fs::create_dir_all(parent_of(dest));
    let (mut args, drop) = auth_args(token, &https_host(Some(url)), backend);
    args.push("clone".into());
    if let Some(r) = git_ref.filter(|r| !r.is_empty()) {
        args.extend(sv(&["--branch", r]));
    }
    args.push(url.into());
    args.push(s(dest));
    let (code, _out, err) = run_git_full(&args, None, extra_env, drop, None);
    (code, redact(&err, token))
}

pub fn submodule_add(
    parent: &Path,
    url: &str,
    dest: &Path,
    git_ref: Option<&str>,
    token: Option<&str>,
    backend: &str,
) -> (i32, String) {
    let rel = relpath(dest, parent);
    let (mut args, drop) = auth_args(token, &https_host(Some(url)), backend);
    args.extend(sv(&["submodule", "add"]));
    if let Some(r) = git_ref.filter(|r| !r.is_empty()) {
        args.extend(sv(&["-b", r]));
    }
    args.push(url.into());
    args.push(rel);
    let (code, _out, err) = run_git_full(&args, Some(parent), &[], drop, None);
    (code, redact(&err, token))
}

pub fn is_gitlink(parent: &Path, dest: &Path) -> bool {
    let rel = relpath(dest, parent).replace('\\', "/");
    let (code, out, _) = run_git(&["ls-files", "-s", "--", &rel], Some(parent));
    code == 0 && out.starts_with("160000")
}

/// Register an existing checkout as a submodule of parent.
pub fn submodule_register(parent: &Path, dest: &Path, url: &str, git_ref: Option<&str>) -> (i32, String) {
    let rel = relpath(dest, parent).replace('\\', "/");
    let name = rel.clone();
    for (key, val) in [
        (format!("submodule.{name}.path"), rel.as_str()),
        (format!("submodule.{name}.url"), url),
    ] {
        let (code, _, err) = run_git(&["config", "--file", ".gitmodules", &key, val], Some(parent));
        if code != 0 {
            return (code, err);
        }
    }
    if let Some(r) = git_ref.filter(|r| !r.is_empty()) {
        let key = format!("submodule.{name}.branch");
        let (code, _, err) = run_git(&["config", "--file", ".gitmodules", &key, r], Some(parent));
        if code != 0 {
            return (code, err);
        }
    }
    let (code, _, err) = run_git(&["add", "--", ".gitmodules", &rel], Some(parent));
    if code != 0 {
        return (code, err);
    }
    let (code, _, err) = run_git(&["submodule", "absorbgitdirs", "--", &rel], Some(parent));
    (code, err)
}

pub fn submodule_init(parent: &Path, dest: &Path, token: Option<&str>, host: &str, backend: &str) -> (i32, String) {
    let rel = relpath(dest, parent);
    let (mut args, drop) = auth_args(token, host, backend);
    args.extend(sv(&["submodule", "update", "--init", "--", &rel]));
    let (code, _out, err) = run_git_full(&args, Some(parent), &[], drop, None);
    (code, redact(&err, token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_userinfo() {
        assert_eq!(
            redact_remote_userinfo("https://x-access-token:SECRET@github.com/o/r.git"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            redact_remote_userinfo("git@github.com:o/r.git"),
            "git@github.com:o/r.git"
        );
        assert_eq!(
            redact_git_output("fatal: unable to access 'https://u:p@h.example/o/r/': 403"),
            "fatal: unable to access 'https://h.example/o/r/': 403"
        );
        assert_eq!(redact("bad tok123 here", Some("tok123")), "bad *** here");
    }

    #[test]
    fn https_host_variants() {
        assert_eq!(https_host(None), "github.com");
        assert_eq!(https_host(Some("git@ghe.example:o/r.git")), "ghe.example");
        assert_eq!(https_host(Some("https://GHE.example:8443/o/r")), "ghe.example:8443");
        assert_eq!(https_host(Some("https://github.com/o/r")), "github.com");
    }

    #[test]
    fn auth_args_shapes() {
        let (a, d) = auth_args(Some("T"), "github.com", "token");
        assert_eq!(
            a,
            vec![
                "-c",
                "credential.helper=",
                "-c",
                "url.https://x-access-token:T@github.com/.insteadOf=https://github.com/"
            ]
        );
        assert_eq!(d.len(), 6);
        assert!(auth_args(None, "h", "ssh").0.is_empty());
        assert_eq!(auth_args(None, "h", "none").0, vec!["-c", "credential.helper="]);
    }

    #[test]
    fn relpath_like_python() {
        assert_eq!(relpath(Path::new("/a/b/c"), Path::new("/a")), "b/c");
        assert_eq!(relpath(Path::new("/a"), Path::new("/a/b")), "..");
        assert_eq!(relpath(Path::new("/a"), Path::new("/a")), ".");
    }
}

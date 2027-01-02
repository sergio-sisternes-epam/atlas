//! Port of `scripts/atlas_cli/core/gitcmd.py`: small local Git plumbing
//! helpers (no network) for raw, mv and jdex tooling.
//!
//! Also hosts the shared `subprocess.run` equivalent ([`run_capture`]) used by
//! the git / gh helpers of this crate.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `subprocess.CompletedProcess` with captured bytes.
#[derive(Debug, Clone, Default)]
pub struct Output {
    /// `returncode` (negative signal number when killed by a signal).
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Error raised by `subprocess.run(..., timeout=...)` when the child overran.
pub fn is_timeout(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::TimedOut
}

/// `subprocess.run(cmd, capture_output=True, input=..., timeout=...)`.
///
/// stdin is closed (`DEVNULL`-like empty pipe) when `input` is `None` and
/// `inherit_stdin` is false; Python leaves stdin inherited when no input is
/// given, which `inherit_stdin=true` reproduces.
pub fn run_capture(
    cmd: &mut Command,
    input: Option<&[u8]>,
    timeout: Option<Duration>,
    inherit_stdin: bool,
) -> std::io::Result<Output> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    } else if inherit_stdin {
        cmd.stdin(Stdio::inherit());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd.spawn()?;
    let writer = match (input, child.stdin.take()) {
        (Some(data), Some(mut stdin)) => {
            let data = data.to_vec();
            Some(std::thread::spawn(move || {
                let _ = stdin.write_all(&data);
            }))
        }
        _ => None,
    };
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.read_to_end(&mut b);
        }
        b
    });
    let err_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.read_to_end(&mut b);
        }
        b
    });
    let status = match timeout {
        None => child.wait()?,
        Some(limit) => {
            let start = Instant::now();
            let mut nap = Duration::from_millis(1);
            loop {
                if let Some(st) = child.try_wait()? {
                    break st;
                }
                if start.elapsed() >= limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out"));
                }
                std::thread::sleep(nap);
                nap = (nap * 2).min(Duration::from_millis(20));
            }
        }
    };
    if let Some(w) = writer {
        let _ = w.join();
    }
    let stdout = out_t.join().unwrap_or_default();
    let stderr = err_t.join().unwrap_or_default();
    Ok(Output {
        code: exit_code(&status),
        stdout,
        stderr,
    })
}

pub fn exit_code(status: &std::process::ExitStatus) -> i32 {
    if let Some(c) = status.code() {
        return c;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return -sig;
        }
    }
    -1
}

/// Decode like `text=True`: UTF-8 (lossy) with universal newlines.
pub fn text(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.into_owned()
    }
}

/// `str(subprocess.TimeoutExpired)` for an argv list.
pub fn timeout_message(argv: &[String], secs: u64) -> String {
    let items: Vec<String> = argv.iter().map(|a| crate::pyjson::py_repr_str(a)).collect();
    format!("Command '[{}]' timed out after {secs} seconds", items.join(", "))
}

/// `str(OSError)` raised when spawning `program` failed.
pub fn spawn_error(e: &std::io::Error, program: &str) -> String {
    crate::core::jsonutil::oserror(e, Path::new(program))
}

#[derive(Debug, Clone, PartialEq)]
pub struct GitError(pub String);

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn configure_env(cmd: &mut Command) {
    // Never let an LFS smudge download anything during plumbing reads.
    cmd.env("GIT_LFS_SKIP_SMUDGE", "1");
    if std::env::var_os("GIT_TERMINAL_PROMPT").is_none() {
        cmd.env("GIT_TERMINAL_PROMPT", "0");
    }
}

/// Replace refs (`--no-replace-objects`) are not the only history rewrite: grafts
/// (`.git/info/grafts`, inherited `GIT_GRAFT_FILE`) change parents too.
pub const NO_GRAFTS: [(&str, &str); 1] = [("GIT_GRAFT_FILE", if cfg!(windows) { "NUL" } else { "/dev/null" })];

/// `git(root, *args, check=..., input_bytes=...)`.
pub fn git(root: &Path, args: &[&str], check: bool, input_bytes: Option<&[u8]>) -> Result<Output, GitError> {
    git_env(root, args, check, input_bytes, &[])
}

/// `git` with extra environment variables (for example [`NO_GRAFTS`]).
pub fn git_env(
    root: &Path,
    args: &[&str],
    check: bool,
    input_bytes: Option<&[u8]>,
    env: &[(&str, &str)],
) -> Result<Output, GitError> {
    let mut argv: Vec<String> = vec!["git".into(), "-C".into(), crate::core::paths::s(root)];
    argv.extend(args.iter().map(|a| a.to_string()));
    let mut cmd = Command::new("git");
    cmd.args(&argv[1..]);
    configure_env(&mut cmd);
    cmd.envs(env.iter().copied());
    let head = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
    let proc = match run_capture(
        &mut cmd,
        input_bytes,
        Some(Duration::from_secs(120)),
        input_bytes.is_none(),
    ) {
        Ok(p) => p,
        Err(e) if is_timeout(&e) => {
            return Err(GitError(format!("git {head} failed: {}", timeout_message(&argv, 120))));
        }
        Err(e) => return Err(GitError(format!("git {head} failed: {}", spawn_error(&e, "git")))),
    };
    if check && proc.code != 0 {
        let err = String::from_utf8_lossy(&proc.stderr);
        let err: String = err.trim().chars().take(300).collect();
        return Err(GitError(format!(
            "git {} exited {}: {}",
            args.join(" "),
            proc.code,
            err
        )));
    }
    Ok(proc)
}

/// `out(root, *args, check=...)`.
pub fn out(root: &Path, args: &[&str], check: bool) -> Result<String, GitError> {
    let p = git(root, args, check, None)?;
    Ok(String::from_utf8_lossy(&p.stdout).trim().to_string())
}

pub fn is_repo(root: &Path) -> bool {
    let proc = match git(root, &["rev-parse", "--show-toplevel"], false, None) {
        Ok(p) => p,
        Err(_) => return false,
    };
    if proc.code != 0 {
        return false;
    }
    let top = PathBuf::from(String::from_utf8_lossy(&proc.stdout).trim());
    crate::core::paths::resolve(&top) == crate::core::paths::resolve(root)
}

fn verify(root: &Path, args: &[&str]) -> Option<String> {
    let proc = git(root, args, false, None).ok()?;
    if proc.code != 0 {
        return None;
    }
    let s = String::from_utf8_lossy(&proc.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

pub fn head_commit(root: &Path) -> Option<String> {
    if !is_repo(root) {
        return None;
    }
    verify(root, &["rev-parse", "--verify", "-q", "HEAD"])
}

pub fn head_tree(root: &Path) -> Option<String> {
    if !is_repo(root) {
        return None;
    }
    verify(root, &["rev-parse", "--verify", "-q", "HEAD^{tree}"])
}

pub fn git_dir(root: &Path) -> Result<Option<PathBuf>, GitError> {
    if !is_repo(root) {
        return Ok(None);
    }
    let raw = out(root, &["rev-parse", "--git-common-dir"], true)?;
    let p = PathBuf::from(raw);
    Ok(Some(if p.is_absolute() {
        p
    } else {
        crate::core::paths::resolve(&root.join(p))
    }))
}

pub fn lfs_object_path(root: &Path, oid: &str) -> Result<Option<PathBuf>, GitError> {
    let gd = git_dir(root)?;
    match gd {
        Some(gd) if oid.chars().count() == 64 && oid.is_ascii() => Ok(Some(
            gd.join("lfs")
                .join("objects")
                .join(&oid[..2])
                .join(&oid[2..4])
                .join(oid),
        )),
        _ => Ok(None),
    }
}

pub fn tracked_files(root: &Path) -> Result<Vec<String>, GitError> {
    if !is_repo(root) {
        return Ok(Vec::new());
    }
    let raw = git(root, &["ls-files", "-z"], true, None)?.stdout;
    Ok(String::from_utf8_lossy(&raw)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect())
}

pub fn blob_oid_head(root: &Path, rel_path: &str) -> Result<Option<String>, GitError> {
    let spec = format!("HEAD:{rel_path}");
    let proc = git(root, &["rev-parse", "-q", "--verify", &spec], false, None)?;
    if proc.code != 0 {
        return Ok(None);
    }
    let s = String::from_utf8_lossy(&proc.stdout).trim().to_string();
    Ok(if s.is_empty() { None } else { Some(s) })
}

/// Git blob oid of the file bytes (no filters applied).
pub fn hash_object(path: &Path) -> std::io::Result<String> {
    use sha1::{Digest, Sha1};
    let data = std::fs::read(path)?;
    let mut h = Sha1::new();
    h.update(format!("blob {}\0", data.len()).as_bytes());
    h.update(&data);
    Ok(crate::util::hex(&h.finalize()))
}

pub fn dirty_paths(root: &Path) -> Result<Vec<String>, GitError> {
    let raw = git(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        true,
        None,
    )?
    .stdout;
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let items: Vec<&str> = raw.split('\0').filter(|p| !p.is_empty()).collect();
    Ok(porcelain_paths(&items))
}

/// Paths of `git status --porcelain=v1 -z` items: a rename or copy in either
/// column is followed by its source path, which is dirty too.
fn porcelain_paths(items: &[&str]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut i = 0;
    while i < items.len() {
        let item = items[i];
        let code: String = item.chars().take(2).collect();
        let path: String = item.chars().skip(3).collect();
        paths.push(path);
        i += 1;
        if code.contains(['R', 'C']) && i < items.len() {
            paths.push(items[i].to_string());
            i += 1;
        }
    }
    paths
}

/// Per-path attribute values, in `git check-attr` order.
pub type AttrResults = Vec<(String, Vec<(String, String)>)>;

/// `git check-attr -z` results: `{path: {attr: value}}` (insertion ordered).
pub fn check_attr(root: &Path, paths: &[String], attrs: &[&str]) -> Result<AttrResults, GitError> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut args: Vec<&str> = vec!["check-attr", "-z"];
    args.extend(attrs.iter().copied());
    args.push("--");
    args.extend(paths.iter().map(String::as_str));
    let proc = git(root, &args, true, None)?;
    let text = String::from_utf8_lossy(&proc.stdout).into_owned();
    let parts: Vec<&str> = text.split('\0').collect();
    let mut result: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut i = 0;
    while i + 2 < parts.len() {
        let (path, attr, value) = (parts[i], parts[i + 1], parts[i + 2]);
        let pos = match result.iter().position(|(p, _)| p == path) {
            Some(pos) => pos,
            None => {
                result.push((path.to_string(), Vec::new()));
                result.len() - 1
            }
        };
        let row = &mut result[pos].1;
        if let Some(slot) = row.iter_mut().find(|(a, _)| a == attr) {
            slot.1 = value.to_string();
        } else {
            row.push((attr.to_string(), value.to_string()));
        }
        i += 3;
    }
    Ok(result)
}

/// Default attrs of [`check_attr`].
pub const CHECK_ATTR_DEFAULT: [&str; 2] = ["filter", "text"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_keeps_rename_and_copy_sources() {
        let items = ["R  new.md", "old.md", " R a", "b", "M  c", "C  d", "e", "?? f", "RM g"];
        assert_eq!(
            porcelain_paths(&items),
            ["new.md", "old.md", "a", "b", "c", "d", "e", "f", "g"]
        );
        assert_eq!(porcelain_paths(&["M  x", "R  y"]), ["x", "y"]);
    }

    #[test]
    fn text_universal_newlines() {
        assert_eq!(text(b"a\r\nb\rc\n"), "a\nb\nc\n");
    }

    #[test]
    fn timeout_message_matches_python() {
        let argv = vec!["git".to_string(), "-C".to_string(), "/x".to_string()];
        assert_eq!(
            timeout_message(&argv, 120),
            "Command '['git', '-C', '/x']' timed out after 120 seconds"
        );
    }

    #[test]
    fn hash_object_matches_git() {
        let d = crate::util::mkdtemp("atlas-gitcmd-").unwrap();
        let f = d.join("x");
        std::fs::write(&f, b"hello\n").unwrap();
        assert_eq!(hash_object(&f).unwrap(), "ce013625030ba8dba906f756967f9e9ca394464a");
        let _ = std::fs::remove_dir_all(d);
    }
}

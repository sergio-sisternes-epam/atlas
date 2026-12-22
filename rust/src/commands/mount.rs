//! Port of `scripts/atlas_cli/commands/mount.py`.

use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

use crate::cli::Matches;
use crate::core::auth::{AuthResult, resolve_auth};
use crate::core::authstore::lookup;
use crate::core::github_driver::github_hostname;
use crate::core::gitops::{
    SubmoduleSnapshot, bootstrap_empty_repository, capture_submodule_state, current_branch, git_root, has_git,
    inside_git, is_dirty, is_empty_repository, is_gitlink, remote_is_empty, rollback_submodule_state, run_git,
    submodule_add, submodule_init, submodule_register,
};
use crate::core::identity::parse_pointer;
use crate::core::meshfile::{find_store, py_eq, py_str_opt, truthy, upsert};
use crate::core::paths::{cwd, has_contract_file, resolve, s};
use crate::core::translate::remote_url;
use crate::out;

pub fn default_mount(project: &Path, atlas_id: &str) -> PathBuf {
    super::resolve::default_mount(project, atlas_id)
}

pub fn run(m: &Matches) -> i32 {
    let pointer = m.str("source").unwrap_or_default();
    run_full(
        &pointer,
        m.str("ref").as_deref(),
        m.str("target").as_deref(),
        m.flag("ssh"),
        m.str("start").as_deref(),
        m.json(),
        false,
        None,
        None,
    )
}

/// `mount.run(...)`. With `quiet`, non-fatal warning items go to
/// `warnings_out` (else stderr).
#[allow(clippy::too_many_arguments)]
pub fn run_full(
    pointer: &str,
    git_ref: Option<&str>,
    target: Option<&str>,
    ssh: bool,
    start: Option<&str>,
    as_json: bool,
    quiet: bool,
    strategy: Option<&str>,
    warnings_out: Option<&mut Vec<Value>>,
) -> i32 {
    let git_ref = git_ref.filter(|r| !r.is_empty());
    let mut ssh = ssh;
    let base = match start {
        Some(st) if !st.is_empty() => resolve(Path::new(st)),
        _ => cwd(),
    };
    let parsed = match parse_pointer(pointer) {
        Ok(p) => p,
        Err(e) => return fail(&e.0, as_json),
    };

    if !has_git() {
        return fail("git not on PATH (headless: mount is unavailable)", as_json);
    }

    let Some(parent_git) = git_root(&base) else {
        return fail(
            "no git repository (refuse to mount; persist requires an active repo)",
            as_json,
        );
    };

    let project = parent_git.clone();
    let dest = match target {
        Some(t) if !t.is_empty() => resolve(&project.join(t)),
        _ => default_mount(&project, &parsed.atlas_id),
    };
    if !inside_git(&project, &dest) {
        return fail(
            "target must be inside the active git repository; omit --target to use .atlas/<id>",
            as_json,
        );
    }

    let mut parts = parsed.atlas_id.splitn(3, '/');
    let host = parts.next().unwrap_or("");
    let org = parts.next().unwrap_or("");
    let host = github_hostname(host);
    let recorded = lookup(&host, Some(org));
    if let Some(rec) = recorded.as_ref().filter(|r| truthy(r))
        && !ssh
    {
        ssh = rec.get("ssh").is_some_and(truthy) || py_eq(rec.get("backend"), &json!("ssh"));
    }
    let mut auth = resolve_auth(&host, ssh);
    if let Some(err) = auth.error.clone().filter(|e| !e.is_empty()) {
        auth = AuthResult {
            backend: "none".into(),
            host: host.clone(),
            token: None,
            ssh,
            error: Some(err),
        };
    }
    let url = match remote_url(pointer, &auth) {
        Ok(u) => u,
        Err(e) => return fail(&e.0, as_json),
    };
    let token = explicit_git_token(&auth);
    let token = token.as_deref();

    if dest.exists() && !dest.is_dir() {
        return fail(&format!("target is not a directory: {}", s(&dest)), as_json);
    }

    let existing = dest.join(".git");
    let gitmodules_listed = in_gitmodules(&parent_git, &dest);
    let registered = is_gitlink(&parent_git, &dest);

    if dest.exists() && existing.exists() {
        if is_dirty(&dest) {
            return fail(&format!("dirty worktree: {}", s(&dest)), as_json);
        }
        let (actual_id, identity_error) = checkout_atlas_id(&dest, Some(&parent_git));
        if actual_id.as_deref() != Some(parsed.atlas_id.as_str()) {
            let detail = actual_id
                .filter(|a| !a.is_empty())
                .or(identity_error.filter(|e| !e.is_empty()))
                .unwrap_or_else(|| "unknown origin".into());
            return fail(
                &format!("existing checkout origin is {detail}; expected {}", parsed.atlas_id),
                as_json,
            );
        }
        if !registered {
            let snapshot = capture_submodule_state(&parent_git, &dest);
            if is_empty_repository(&dest) {
                let (verify_code, remote_empty, verify_error) = remote_is_empty(&url, token, &auth.backend);
                if verify_code != 0 || !remote_empty {
                    let cleanup = rollback_submodule_state(&snapshot);
                    let detail = if verify_code != 0 {
                        verify_error
                    } else {
                        "remote contains refs but the checkout has no commit".to_string()
                    };
                    return fail_with_cleanup(
                        if detail.is_empty() {
                            "unable to verify empty remote"
                        } else {
                            &detail
                        },
                        &cleanup,
                        as_json,
                    );
                }
                let branch = match git_ref {
                    Some(r) => r.to_string(),
                    None => current_branch(&dest),
                };
                if branch.is_empty() {
                    return fail("empty repository has no branch; pass --ref", as_json);
                }
                let (code, err) = bootstrap_empty_repository(&dest, &branch);
                if code != 0 {
                    let cleanup = rollback_submodule_state(&snapshot);
                    return fail_with_cleanup(or(&err, "empty repository bootstrap failed"), &cleanup, as_json);
                }
            }
            let (code, err) = submodule_register(&parent_git, &dest, &url, git_ref);
            if code != 0 {
                let cleanup = rollback_submodule_state(&snapshot);
                return fail_with_cleanup(or(&err, "submodule register failed"), &cleanup, as_json);
            }
            let landed = persistable_ref(&[Some(&current_branch(&dest)), git_ref]);
            return finish(
                &project,
                &dest,
                &parsed.atlas_id,
                &landed,
                as_json,
                "mounted",
                Some(&snapshot),
                quiet,
                strategy,
                warnings_out,
            );
        }
        let stored = match find_store(&project, &parsed.atlas_id) {
            Ok(row) => row.and_then(|r| r.get("ref").cloned()),
            Err(e) if e.is_mesh() => None,
            Err(e) => return e.uncaught(),
        };
        let stored = stored.filter(truthy).map(|v| py_str_opt(Some(&v)));
        let want = git_ref.map(str::to_string).or(stored);
        let have = current_branch(&dest);
        if let Some(w) = want.as_deref()
            && !have.is_empty()
            && have != w
            && have != "HEAD"
        {
            return fail(&format!("wrong branch: have {have} want {w}"), as_json);
        }
        return finish(
            &project,
            &dest,
            &parsed.atlas_id,
            &persistable_ref(&[Some(&have), want.as_deref()]),
            as_json,
            "noop",
            None,
            quiet,
            strategy,
            warnings_out,
        );
    }

    let dest_empty = dest.is_dir()
        && std::fs::read_dir(&dest)
            .map(|mut r| r.next().is_none())
            .unwrap_or(false);
    if dest.is_dir() && !dest_empty {
        return fail(&format!("target directory is not empty: {}", s(&dest)), as_json);
    }

    let snapshot = capture_submodule_state(&parent_git, &dest);
    if let Some(p) = dest.parent()
        && let Err(e) = std::fs::create_dir_all(p)
    {
        out::eprintln("Traceback (most recent call last):");
        out::eprintln(&format!("OSError: {}", crate::core::jsonutil::oserror(&e, p)));
        return 1;
    }
    if gitmodules_listed && (!dest.exists() || dest_empty) {
        let (code, err) = submodule_init(&parent_git, &dest, token, &host, &auth.backend);
        if code != 0 {
            let cleanup = rollback_submodule_state(&snapshot);
            return fail_with_cleanup(or(&err, "submodule update failed"), &cleanup, as_json);
        }
    } else {
        let (mut code, mut err) = submodule_add(&parent_git, &url, &dest, git_ref, token, &auth.backend);
        if code != 0 {
            let mut actual_id = None;
            if dest.join(".git").exists() {
                actual_id = checkout_atlas_id(&dest, Some(&parent_git)).0;
            }
            if actual_id.as_deref() == Some(parsed.atlas_id.as_str()) && is_empty_repository(&dest) {
                let (verify_code, remote_empty, verify_error) = remote_is_empty(&url, token, &auth.backend);
                if verify_code == 0 && remote_empty {
                    let branch = match git_ref {
                        Some(r) => r.to_string(),
                        None => current_branch(&dest),
                    };
                    if branch.is_empty() {
                        let cleanup = rollback_submodule_state(&snapshot);
                        return fail_with_cleanup("empty repository has no branch; pass --ref", &cleanup, as_json);
                    }
                    let (bcode, bootstrap_error) = bootstrap_empty_repository(&dest, &branch);
                    code = bcode;
                    if code == 0 {
                        let (rcode, register_error) = submodule_register(&parent_git, &dest, &url, git_ref);
                        code = rcode;
                        err = if code == 0 {
                            String::new()
                        } else {
                            or(&register_error, "submodule register failed").to_string()
                        };
                    } else {
                        err = or(&bootstrap_error, "empty repository bootstrap failed").to_string();
                    }
                } else if verify_code != 0 && !verify_error.is_empty() {
                    err = format!("{err}; remote verification failed: {verify_error}");
                }
            }
            if code != 0 {
                let cleanup = rollback_submodule_state(&snapshot);
                return fail_with_cleanup(or(&err, "submodule add failed"), &cleanup, as_json);
            }
        }
    }
    let landed = persistable_ref(&[Some(&current_branch(&dest)), git_ref]);
    finish(
        &project,
        &dest,
        &parsed.atlas_id,
        &landed,
        as_json,
        "mounted",
        Some(&snapshot),
        quiet,
        strategy,
        warnings_out,
    )
}

fn or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() { b } else { a }
}

pub fn persistable_ref(candidates: &[Option<&str>]) -> String {
    for c in candidates.iter().flatten() {
        if !c.is_empty() && *c != "HEAD" {
            return c.to_string();
        }
    }
    String::new()
}

pub fn infer_subpath(dest: &Path) -> &'static str {
    if has_contract_file(dest) {
        return "";
    }
    if has_contract_file(&dest.join("atlas")) {
        return "atlas";
    }
    if has_contract_file(&dest.join("references").join("atlas")) {
        return "references/atlas";
    }
    ""
}

pub fn explicit_git_token(auth: &AuthResult) -> Option<String> {
    if auth.backend == "token" && !auth.ssh {
        auth.token.clone()
    } else {
        None
    }
}

fn in_gitmodules(parent: &Path, dest: &Path) -> bool {
    let gm = parent.join(".gitmodules");
    if !gm.is_file() {
        return false;
    }
    let Ok(rel) = dest.strip_prefix(parent) else {
        return false;
    };
    let rel = s(rel).replace('\\', "/");
    let (code, stdout, _) = run_git(
        &[
            "config",
            "--file",
            ".gitmodules",
            "--get-regexp",
            r"^submodule\..*\.path$",
        ],
        Some(parent),
    );
    if code != 0 {
        return false;
    }
    for line in crate::util::splitlines(&stdout) {
        // `line.split(maxsplit=1)`: the remainder keeps trailing whitespace.
        let l = line.trim_start();
        if let Some(i) = l.find(char::is_whitespace) {
            let rest = l[i..].trim_start();
            if !rest.is_empty() && rest == rel {
                return true;
            }
        }
    }
    false
}

/// `(atlas_id, error)` for the checkout's `origin` remote.
pub fn checkout_atlas_id(dest: &Path, parent: Option<&Path>) -> (Option<String>, Option<String>) {
    let (code, raw_origin, raw_error) = run_git(&["config", "--get", "remote.origin.url"], Some(dest));
    if code != 0 || raw_origin.is_empty() {
        return (None, Some(or(&raw_error, "origin remote is missing").to_string()));
    }
    let (_, expanded_origin, expanded_error) = run_git(&["remote", "get-url", "origin"], Some(dest));
    let mut errors: Vec<String> = Vec::new();
    let mut origins: Vec<&str> = vec![&raw_origin];
    if expanded_origin != raw_origin {
        origins.push(&expanded_origin);
    }
    for origin in origins {
        if origin.is_empty() {
            continue;
        }
        match parse_pointer(origin) {
            Ok(p) => return (Some(p.atlas_id), None),
            Err(e) => errors.push(e.0),
        }
    }
    let rel_src = if raw_origin.is_empty() {
        &expanded_origin
    } else {
        &raw_origin
    };
    if let Some(parent) = parent
        && relative_origin(rel_src)
    {
        let (p_code, parent_origin, _) = run_git(&["remote", "get-url", "origin"], Some(parent));
        if p_code == 0 && !parent_origin.is_empty() {
            match parse_pointer(&parent_origin) {
                Ok(p) => return (Some(p.atlas_id), None),
                Err(e) => errors.push(e.0),
            }
        }
    }
    let joined = errors.join("; ");
    let detail = if !joined.is_empty() {
        joined
    } else if !expanded_error.is_empty() {
        expanded_error
    } else {
        "unparseable origin".into()
    };
    (None, Some(format!("origin remote is invalid ({detail})")))
}

fn relative_origin(url: &str) -> bool {
    if url.is_empty() {
        return false;
    }
    matches!(url, "." | ".." | "./") || url.starts_with("./") || url.starts_with("../")
}

#[allow(clippy::too_many_arguments)]
fn finish(
    project: &Path,
    dest: &Path,
    atlas_id: &str,
    landed: &str,
    as_json: bool,
    status: &str,
    snapshot: Option<&SubmoduleSnapshot>,
    quiet: bool,
    strategy: Option<&str>,
    warnings_out: Option<&mut Vec<Value>>,
) -> i32 {
    let Ok(rel) = dest.strip_prefix(project) else {
        return fail("mounted Atlas is outside the active git repository", as_json);
    };
    let rel = if rel.as_os_str().is_empty() {
        ".".to_string()
    } else {
        s(rel).replace('\\', "/")
    };
    let mut row = Map::new();
    row.insert("id".into(), json!(atlas_id));
    row.insert("ref".into(), json!(landed));
    row.insert("path".into(), json!(rel));
    row.insert("subpath".into(), json!(infer_subpath(dest)));
    let chosen: Option<Value> = match strategy.filter(|st| !st.is_empty()) {
        Some(st) => Some(json!(st)),
        None => match find_store(project, atlas_id) {
            Ok(existing) => existing.and_then(|e| e.get("strategy").cloned()),
            Err(e) if e.is_mesh() => None,
            Err(e) => return e.uncaught(),
        },
    };
    if let Some(c) = chosen.filter(truthy) {
        row.insert("strategy".into(), c);
    }
    let written = match upsert(project, &row) {
        Ok(w) => w,
        Err(e) if e.is_mesh() => {
            let cleanup = snapshot.map(rollback_submodule_state).unwrap_or_default();
            return fail_with_cleanup(&e.msg, &cleanup, as_json);
        }
        Err(e) => return e.uncaught(),
    };
    let mut warnings = written.warnings;
    if quiet && let Some(w) = warnings_out {
        w.append(&mut warnings);
    }
    ok(&s(dest), atlas_id, landed, as_json, status, quiet, &warnings)
}

fn fail(msg: &str, as_json: bool) -> i32 {
    if as_json {
        out::json1(&json!({"ok": false, "error": msg}));
    } else {
        out::eprintln(&format!("atlas mount: {msg}"));
    }
    2
}

fn fail_with_cleanup(msg: &str, cleanup: &[String], as_json: bool) -> i32 {
    if !cleanup.is_empty() {
        return fail(&format!("{msg}; rollback failed: {}", cleanup.join("; ")), as_json);
    }
    fail(msg, as_json)
}

fn ok(path: &str, atlas_id: &str, git_ref: &str, as_json: bool, status: &str, quiet: bool, warnings: &[Value]) -> i32 {
    if as_json && !quiet {
        let mut payload = json!({"ok": true, "path": path, "id": atlas_id, "ref": git_ref, "status": status});
        if !warnings.is_empty() {
            payload["warnings"] = Value::Array(warnings.to_vec());
        }
        out::json1(&payload);
        return 0;
    }
    for item in warnings {
        out::eprintln(&format!("atlas mount: warning: {}", py_str_opt(item.get("message"))));
    }
    if !quiet {
        out::println(path);
    }
    0
}

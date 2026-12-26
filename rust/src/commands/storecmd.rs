//! Port of `scripts/atlas_cli/commands/storecmd.py`.
//! Storage strategy: shared (consumer atlas branch) vs dedicated (separate repo).

use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

use super::mount as cmd_mount;
use crate::cli::Matches;
use crate::core::auth::{AuthResult, resolve_auth};
use crate::core::authstore::lookup;
use crate::core::github_driver::{github_hostname, protect_atlas_branch_default};
use crate::core::gitops::{
    SHARED_BRANCH, commit_all, current_branch, ensure_attached_branch, ensure_shared_branch, git_root, has_git,
    inside_git, origin_url, push_history, redact_remote_userinfo, ref_exists, remove_submodule, run_git,
    tree_has_schema,
};
use crate::core::identity::parse_pointer;
use crate::core::meshfile::{
    MeshFileError, effective_strategy, find_store, load, py_eq, py_str, py_str_opt, py_value_eq, remove_store,
    strategy_errors, truthy, upsert,
};
use crate::core::paths::{cwd, has_contract_file, is_symlink_entry, resolve, s};
use crate::out;

/// Early return for a `Result<_, MeshFileError>`: mesh errors fail (exit 2),
/// anything else escapes like an uncaught Python exception.
macro_rules! mesh_try {
    ($e:expr, $as_json:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) if e.is_mesh() => return fail(&e.msg, $as_json),
            Err(e) => return e.uncaught(),
        }
    };
}

#[allow(clippy::too_many_arguments)]
fn mount(
    pointer: &str,
    git_ref: Option<&str>,
    target: Option<&str>,
    ssh: bool,
    parent: &Path,
    as_json: bool,
    strategy: &str,
    warnings: &mut Vec<Value>,
) -> i32 {
    cmd_mount::run_full(
        pointer,
        git_ref,
        target,
        ssh,
        Some(&s(parent)),
        as_json,
        true,
        Some(strategy),
        Some(warnings),
    )
}

/// Append mesh writer warning items (e.g. `atlas_mesh_lock_ignore_failed`) once each.
fn add_warnings(warnings: &mut Vec<Value>, items: Vec<Value>) {
    for item in items {
        if !warnings.iter().any(|w| py_value_eq(w, &item)) {
            warnings.push(item);
        }
    }
}

fn print_warnings(prefix: &str, warnings: &[Value], as_json: bool) {
    for item in warnings {
        if item.is_object() {
            if !as_json {
                out::eprintln(&format!("{prefix}: warning: {}", py_str_opt(item.get("message"))));
            }
        } else {
            out::eprintln(&format!("{prefix}: {}", py_str(item)));
        }
    }
}

fn base_dir(start: Option<&str>) -> PathBuf {
    match start {
        Some(st) if !st.is_empty() => resolve(Path::new(st)),
        _ => cwd(),
    }
}

pub fn run_init(m: &Matches) -> i32 {
    let strategy = m.str("strategy").unwrap_or_else(|| "shared".into()).to_lowercase();
    let schema_version = m.str("schema_version").unwrap_or_else(|| "1.0".into());
    init(
        &strategy,
        m.str("remote").as_deref(),
        m.str("start").as_deref(),
        m.flag("ssh"),
        m.json(),
        &schema_version,
    )
}

pub fn init(
    strategy: &str,
    remote: Option<&str>,
    start: Option<&str>,
    ssh: bool,
    as_json: bool,
    schema_version: &str,
) -> i32 {
    if strategy != "shared" && strategy != "dedicated" {
        return fail(&format!("unknown strategy {strategy}"), as_json);
    }
    if !has_git() {
        return fail("git not on PATH", as_json);
    }
    let base = base_dir(start);
    let Some(parent) = git_root(&base) else {
        return fail("no git repository", as_json);
    };
    let remote = remote.filter(|r| !r.is_empty());
    if strategy == "dedicated" {
        let Some(remote) = remote else {
            return fail(
                "dedicated init requires --remote (existing store; never creates it)",
                as_json,
            );
        };
        return init_dedicated(&parent, remote, ssh, as_json, schema_version);
    }
    init_shared(&parent, remote, ssh, as_json, schema_version)
}

pub fn run_rehost(m: &Matches) -> i32 {
    let dest = m.str("destination_strategy").unwrap_or_default().to_lowercase();
    rehost(
        &dest,
        m.str("remote").as_deref(),
        m.str("atlas_id").as_deref(),
        m.str("start").as_deref(),
        m.flag("ssh"),
        m.json(),
    )
}

pub fn rehost(
    destination_strategy: &str,
    remote: Option<&str>,
    atlas_id: Option<&str>,
    start: Option<&str>,
    ssh: bool,
    as_json: bool,
) -> i32 {
    if destination_strategy != "shared" && destination_strategy != "dedicated" {
        return fail(&format!("unknown destination strategy {destination_strategy}"), as_json);
    }
    if !has_git() {
        return fail("git not on PATH", as_json);
    }
    let base = base_dir(start);
    let Some(parent) = git_root(&base) else {
        return fail("no git repository", as_json);
    };
    let source = mesh_try!(source_row(&parent, atlas_id), as_json);
    let source_strategy = effective_strategy(Some(&source));
    if source_strategy == destination_strategy {
        return fail(
            &format!("source and destination strategy are both {destination_strategy}"),
            as_json,
        );
    }
    if destination_strategy == "shared" {
        return rehost_to_shared(&parent, &source, ssh, as_json);
    }
    let Some(remote) = remote.filter(|r| !r.is_empty()) else {
        return fail("dedicated destination requires --remote (existing repository)", as_json);
    };
    rehost_to_dedicated(&parent, &source, remote, ssh, as_json)
}

fn or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() { b } else { a }
}

fn rel_posix(dest: &Path, parent: &Path) -> String {
    let rel = dest.strip_prefix(parent).unwrap_or(dest);
    if rel.as_os_str().is_empty() {
        ".".into()
    } else {
        s(rel).replace('\\', "/")
    }
}

fn store_row(id: &str, git_ref: &str, path: &str, subpath: &str, strategy: &str) -> Map<String, Value> {
    let mut row = Map::new();
    row.insert("id".into(), json!(id));
    row.insert("ref".into(), json!(git_ref));
    row.insert("path".into(), json!(path));
    row.insert("subpath".into(), json!(subpath));
    row.insert("strategy".into(), json!(strategy));
    row
}

fn init_shared(parent: &Path, remote: Option<&str>, ssh: bool, as_json: bool, schema_version: &str) -> i32 {
    let origin = origin_url(parent);
    let pointer = redact_remote_userinfo(if !origin.is_empty() {
        &origin
    } else {
        remote.unwrap_or("")
    });
    if pointer.is_empty() {
        return fail(
            "shared init needs --remote or origin on the consumer repository",
            as_json,
        );
    }
    let parsed = match parse_pointer(&pointer) {
        Ok(p) => p,
        Err(e) => return fail(&e.0, as_json),
    };
    let atlas_id = parsed.atlas_id;
    let dest_url = pointer.clone();
    let fetch_from = if !origin.is_empty() {
        "origin".to_string()
    } else {
        dest_url.clone()
    };
    let (code, status, err) = ensure_shared_branch(parent, SHARED_BRANCH, &fetch_from);
    if code != 0 {
        return fail(or(&err, "shared branch setup failed"), as_json);
    }

    let dest = cmd_mount::default_mount(parent, &atlas_id);
    let mut warnings: Vec<Value> = Vec::new();
    let auth = auth_for(&atlas_id, ssh);
    let token = cmd_mount::explicit_git_token(&auth);
    let token = token.as_deref();
    if status == "created" {
        let (code, err) = push_history(parent, &dest_url, SHARED_BRANCH, token, &auth.backend, SHARED_BRANCH);
        if code == 2 {
            return fail(
                or(&err, "shared atlas push refused; destination is not a fast-forward"),
                as_json,
            );
        }
        if code != 0 {
            warnings.push(json!(or(&err, "push of empty atlas branch failed")));
        }
    }
    if !dest.join(".git").exists() {
        let rc = mount(
            &atlas_id,
            Some(SHARED_BRANCH),
            Some(&s(dest.strip_prefix(parent).unwrap_or(&dest))),
            ssh,
            parent,
            as_json,
            "shared",
            &mut warnings,
        );
        if rc != 0 {
            return rc;
        }
    }
    let (code, err) = ensure_attached_branch(&dest, SHARED_BRANCH);
    if code != 0 {
        return fail(or(&err, "could not attach atlas branch in mount"), as_json);
    }

    let mut created_schema = false;
    if !has_contract_file(&dest) {
        if status == "reused" {
            return fail(
                &format!(
                    "branch {SHARED_BRANCH} exists but is not an Atlas root (missing SCHEMA.json or CONTRACT.json)"
                ),
                as_json,
            );
        }
        let (rc, err) = silent_init(&dest, schema_version);
        if rc != 0 {
            return fail(or(&err, "atlas init failed"), as_json);
        }
        if let Err(code) = stamp_atlas_id(&dest, &atlas_id) {
            return code;
        }
        let (code, err) = commit_all(&dest, "Initialize Atlas SCHEMA");
        if code != 0 {
            return fail(or(&err, "SCHEMA commit failed"), as_json);
        }
        created_schema = true;
        let (code, err) = push_history(&dest, &dest_url, SHARED_BRANCH, token, &auth.backend, "HEAD");
        if code == 2 {
            return fail(
                or(
                    &err,
                    "shared atlas SCHEMA push refused; destination is not a fast-forward",
                ),
                as_json,
            );
        }
        if code != 0 {
            warnings.push(json!(or(
                &err,
                "push of atlas SCHEMA failed; publish it before the GitHub ruleset"
            )));
        } else {
            let (_, warn) = protect_atlas_branch_default(&atlas_id);
            if !warn.is_empty() {
                warnings.push(json!(warn));
            }
        }
    } else {
        let (_, warn) = protect_atlas_branch_default(&atlas_id);
        if !warn.is_empty() {
            warnings.push(json!(warn));
        }
    }

    let row = store_row(
        &atlas_id,
        SHARED_BRANCH,
        &rel_posix(&dest, parent),
        cmd_mount::infer_subpath(&dest),
        "shared",
    );
    let written = mesh_try!(upsert(parent, &row), as_json);
    add_warnings(&mut warnings, written.warnings);
    print_warnings("atlas store init", &warnings, as_json);
    ok(
        as_json,
        &json!({
            "ok": true,
            "strategy": "shared",
            "id": atlas_id,
            "ref": SHARED_BRANCH,
            "path": s(&dest),
            "branch_status": status,
            "schema": created_schema,
            "warnings": warnings,
        }),
    )
}

fn init_dedicated(parent: &Path, remote: &str, ssh: bool, as_json: bool, schema_version: &str) -> i32 {
    let parsed = match parse_pointer(remote) {
        Ok(p) => p,
        Err(e) => return fail(&e.0, as_json),
    };
    let mut warnings: Vec<Value> = Vec::new();
    let rc = mount(remote, None, None, ssh, parent, as_json, "dedicated", &mut warnings);
    if rc != 0 {
        return rc;
    }
    let dest = cmd_mount::default_mount(parent, &parsed.atlas_id);
    let mut created_schema = false;
    if !has_contract_file(&dest) {
        let (rc, err) = silent_init(&dest, schema_version);
        if rc != 0 {
            return fail(or(&err, "atlas init failed"), as_json);
        }
        if let Err(code) = stamp_atlas_id(&dest, &parsed.atlas_id) {
            return code;
        }
        let (code, err) = commit_all(&dest, "Initialize Atlas SCHEMA");
        if code != 0 {
            return fail(or(&err, "SCHEMA commit failed"), as_json);
        }
        created_schema = true;
    }
    let landed = cmd_mount::persistable_ref(&[Some(&current_branch(&dest))]);
    let row = store_row(
        &parsed.atlas_id,
        &landed,
        &rel_posix(&dest, parent),
        cmd_mount::infer_subpath(&dest),
        "dedicated",
    );
    let written = mesh_try!(upsert(parent, &row), as_json);
    add_warnings(&mut warnings, written.warnings);
    print_warnings("atlas store init", &warnings, as_json);
    ok(
        as_json,
        &json!({
            "ok": true,
            "strategy": "dedicated",
            "id": parsed.atlas_id,
            "ref": landed,
            "path": s(&dest),
            "schema": created_schema,
            "warnings": warnings,
        }),
    )
}

fn rehost_to_shared(parent: &Path, source: &Value, ssh: bool, as_json: bool) -> i32 {
    let consumer = origin_url(parent);
    if consumer.is_empty() {
        return fail("shared destination needs origin on the consumer repository", as_json);
    }
    let dest_id = match parse_pointer(&consumer) {
        Ok(p) => p.atlas_id,
        Err(e) => return fail(&e.0, as_json),
    };
    let src_id = py_str_opt(source.get("id"));
    let src_path = mesh_try!(store_path(parent, source), as_json);
    if !src_path.join(".git").exists() && !has_contract_file(&src_path) {
        return fail(&format!("source mount missing: {}", s(&src_path)), as_json);
    }

    let (code, status, err) = ensure_shared_branch(parent, SHARED_BRANCH, "origin");
    if code != 0 {
        return fail(&err, as_json);
    }
    if status == "created" || !tree_has_schema(parent, SHARED_BRANCH) {
        let auth = auth_for(&dest_id, ssh);
        let token = cmd_mount::explicit_git_token(&auth);
        let cb = current_branch(&src_path);
        let source_ref = or(&cb, "HEAD");
        let (code, err) = push_history(
            &src_path,
            &consumer,
            SHARED_BRANCH,
            token.as_deref(),
            &auth.backend,
            source_ref,
        );
        if code != 0 {
            return fail(or(&err, "history push to shared atlas failed"), as_json);
        }
        let spec = format!("{SHARED_BRANCH}:{SHARED_BRANCH}");
        run_git(&["fetch", "origin", &spec], Some(parent));
    }

    let dest = cmd_mount::default_mount(parent, &dest_id);
    let mut warnings: Vec<Value> = Vec::new();
    if resolve(&dest) != resolve(&src_path) {
        let rc = mount(
            &dest_id,
            Some(SHARED_BRANCH),
            Some(&s(dest.strip_prefix(parent).unwrap_or(&dest))),
            ssh,
            parent,
            as_json,
            "shared",
            &mut warnings,
        );
        if rc != 0 {
            return rc;
        }
        let (code, err) = remove_submodule(parent, &src_path);
        if code != 0 {
            return fail(or(&err, "could not remove previous submodule"), as_json);
        }
        let removed = mesh_try!(remove_store(parent, &src_id), as_json);
        add_warnings(&mut warnings, removed.warnings);
    }

    let (_, warn) = protect_atlas_branch_default(&dest_id);
    if !warn.is_empty() {
        warnings.push(json!(warn));
    }
    let row = store_row(
        &dest_id,
        SHARED_BRANCH,
        &rel_posix(&dest, parent),
        cmd_mount::infer_subpath(&dest),
        "shared",
    );
    let written = mesh_try!(upsert(parent, &row), as_json);
    add_warnings(&mut warnings, written.warnings);
    let mut check = Map::new();
    check.insert("id".into(), json!(dest_id));
    check.insert("ref".into(), json!(SHARED_BRANCH));
    check.insert("strategy".into(), json!("shared"));
    let row_errs = strategy_errors(&check, "");
    if !row_errs.is_empty() {
        return fail(&row_errs.join("; "), as_json);
    }
    print_warnings("atlas store rehost", &warnings, as_json);
    ok(
        as_json,
        &json!({
            "ok": true,
            "strategy": "shared",
            "id": dest_id,
            "from": src_id,
            "path": s(&dest),
            "warnings": warnings,
        }),
    )
}

fn rehost_to_dedicated(parent: &Path, source: &Value, remote: &str, ssh: bool, as_json: bool) -> i32 {
    let dest_id = match parse_pointer(remote) {
        Ok(p) => p.atlas_id,
        Err(e) => return fail(&e.0, as_json),
    };
    let src_id = py_str_opt(source.get("id"));
    let src_path = mesh_try!(store_path(parent, source), as_json);
    if !src_path.join(".git").exists() && !has_contract_file(&src_path) {
        return fail(&format!("source mount missing: {}", s(&src_path)), as_json);
    }
    let auth = auth_for(&dest_id, ssh);
    let token = cmd_mount::explicit_git_token(&auth);
    let cb = current_branch(&src_path);
    let mut source_ref = or(&cb, SHARED_BRANCH).to_string();
    let mut dest_branch = if source_ref != "HEAD" && source_ref != SHARED_BRANCH {
        source_ref.clone()
    } else {
        "main".to_string()
    };
    if source_ref == SHARED_BRANCH {
        dest_branch = "main".into();
        source_ref = SHARED_BRANCH.into();
    }
    let push_ref = if ref_exists(&src_path, &source_ref) {
        source_ref.as_str()
    } else {
        "HEAD"
    };
    let (code, err) = push_history(
        &src_path,
        remote,
        &dest_branch,
        token.as_deref(),
        &auth.backend,
        push_ref,
    );
    if code != 0 {
        return fail(or(&err, "history push to dedicated remote failed"), as_json);
    }
    let dest = cmd_mount::default_mount(parent, &dest_id);
    let mut warnings: Vec<Value> = Vec::new();
    let rc = mount(
        remote,
        Some(&dest_branch),
        None,
        ssh,
        parent,
        as_json,
        "dedicated",
        &mut warnings,
    );
    if rc != 0 {
        return rc;
    }
    if resolve(&dest) != resolve(&src_path) {
        let (code, err) = remove_submodule(parent, &src_path);
        if code != 0 {
            return fail(or(&err, "could not remove previous submodule"), as_json);
        }
        let removed = mesh_try!(remove_store(parent, &src_id), as_json);
        add_warnings(&mut warnings, removed.warnings);
    }
    let landed = cmd_mount::persistable_ref(&[Some(&current_branch(&dest)), Some(&dest_branch)]);
    let row = store_row(
        &dest_id,
        &landed,
        &rel_posix(&dest, parent),
        cmd_mount::infer_subpath(&dest),
        "dedicated",
    );
    let written = mesh_try!(upsert(parent, &row), as_json);
    add_warnings(&mut warnings, written.warnings);
    print_warnings("atlas store rehost", &warnings, as_json);
    ok(
        as_json,
        &json!({
            "ok": true,
            "strategy": "dedicated",
            "id": dest_id,
            "from": src_id,
            "path": s(&dest),
            "warnings": warnings,
        }),
    )
}

fn source_row(parent: &Path, atlas_id: Option<&str>) -> Result<Value, MeshFileError> {
    if let Some(id) = atlas_id.filter(|a| !a.is_empty()) {
        let row = find_store(parent, id)?;
        return match row.filter(truthy) {
            Some(r) => Ok(r),
            None => Err(MeshFileError::new(format!("no mesh row for {id}"))),
        };
    }
    let data = load(parent)?;
    let stores = match data.get("stores") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    if stores.len() != 1 {
        return Err(MeshFileError::new(
            "pass --id when the mesh does not have exactly one store",
        ));
    }
    Ok(stores[0].clone())
}

fn store_path(parent: &Path, source: &Value) -> Result<PathBuf, MeshFileError> {
    let raw = match source.get("path") {
        Some(v) if truthy(v) => py_str(v).trim().to_string(),
        _ => String::new(),
    };
    let dest = if !raw.is_empty() {
        resolve(&parent.join(&raw))
    } else {
        cmd_mount::default_mount(parent, &py_str_opt(source.get("id")))
    };
    if !inside_git(parent, &dest) {
        let shown = if raw.is_empty() { s(&dest) } else { raw };
        return Err(MeshFileError::new(format!(
            "mesh path escapes the consumer repository: {shown}"
        )));
    }
    Ok(dest)
}

/// `commands/init.py::run(str(dest), False, False, schema_version)` with
/// stdout/stderr captured. The init command is ported elsewhere; run this
/// binary's own `init` subcommand to get identical behaviour.
fn silent_init(dest: &Path, schema_version: &str) -> (i32, String) {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return (1, e.to_string()),
    };
    let res = std::process::Command::new(exe)
        .arg("init")
        .arg(format!("--root={}", s(dest)))
        .arg(format!("--schema-version={schema_version}"))
        .stdin(std::process::Stdio::null())
        .output();
    match res {
        Ok(o) => {
            let mut buf = String::from_utf8_lossy(&o.stdout).into_owned();
            buf.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.code().unwrap_or(1), buf.trim().to_string())
        }
        Err(e) => (1, e.to_string()),
    }
}

/// Private copy of `core/schema.py::contract_filename` (store scope; the
/// schema module is ported separately).
fn contract_filename(root: &Path) -> Option<&'static str> {
    let schema_path = root.join("SCHEMA.json");
    let contract_path = root.join("CONTRACT.json");
    if is_symlink_entry(&schema_path) || is_symlink_entry(&contract_path) {
        return None;
    }
    let has_schema = schema_path.is_file();
    let has_contract = contract_path.is_file();
    if has_schema == has_contract {
        return None;
    }
    Some(if has_schema { "SCHEMA.json" } else { "CONTRACT.json" })
}

/// Stamp `atlas_id` into the contract file. `Err(exit)` mirrors an uncaught Python exception.
fn stamp_atlas_id(root: &Path, atlas_id: &str) -> Result<(), i32> {
    let Some(name) = contract_filename(root) else {
        return Ok(());
    };
    let path = root.join(name);
    let uncaught = |kind: &str, msg: String| {
        out::eprintln("Traceback (most recent call last):");
        out::eprintln(&format!("{kind}: {msg}"));
        1
    };
    let text =
        std::fs::read_to_string(&path).map_err(|e| uncaught("OSError", crate::core::jsonutil::oserror(&e, &path)))?;
    let mut data = crate::core::jsonutil::loads(&text).map_err(|e| uncaught("json.decoder.JSONDecodeError", e.0))?;
    let Some(obj) = data.as_object_mut() else {
        return Err(uncaught(
            "TypeError",
            "list indices must be integers or slices, not str".into(),
        ));
    };
    obj.insert("atlas_id".into(), json!(atlas_id));
    std::fs::write(&path, crate::pyjson::dumps2(&data) + "\n")
        .map_err(|e| uncaught("OSError", crate::core::jsonutil::oserror(&e, &path)))?;
    Ok(())
}

fn auth_for(atlas_id: &str, ssh: bool) -> AuthResult {
    let mut ssh = ssh;
    let mut parts = atlas_id.splitn(3, '/');
    let host = github_hostname(parts.next().unwrap_or(""));
    let org = parts.next().unwrap_or("");
    let recorded = lookup(&host, Some(org));
    if let Some(rec) = recorded.as_ref().filter(|r| truthy(r))
        && !ssh
    {
        ssh = rec.get("ssh").is_some_and(truthy) || py_eq(rec.get("backend"), &json!("ssh"));
    }
    let auth = resolve_auth(&host, ssh);
    if let Some(err) = auth.error.clone().filter(|e| !e.is_empty()) {
        return AuthResult {
            backend: "none".into(),
            host,
            token: None,
            ssh,
            error: Some(err),
        };
    }
    auth
}

fn fail(msg: &str, as_json: bool) -> i32 {
    if as_json {
        out::json1(&json!({"ok": false, "error": msg}));
    } else {
        out::eprintln(&format!("atlas store: {msg}"));
    }
    2
}

fn ok(as_json: bool, payload: &Value) -> i32 {
    if as_json {
        out::json1(payload);
    } else {
        let shown = ["path", "id"]
            .iter()
            .filter_map(|k| payload.get(*k).filter(|v| truthy(v)))
            .map(py_str)
            .next()
            .unwrap_or_else(|| "ok".into());
        out::println(&shown);
    }
    0
}

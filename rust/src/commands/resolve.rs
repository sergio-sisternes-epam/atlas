//! Port of `scripts/atlas_cli/commands/resolve.py`.

use serde_json::json;
use std::path::{Path, PathBuf};

use crate::cli::Matches;
use crate::core::gitops::{git_root, inside_git};
use crate::core::identity::parse_pointer;
use crate::core::meshfile::{find_store, py_str, truthy};
use crate::core::paths::{cwd, join_under, resolve, s};
use crate::out;

pub fn default_mount(project: &Path, atlas_id: &str) -> PathBuf {
    let mut p = project.join(".atlas");
    for part in atlas_id.split('/') {
        p.push(part);
    }
    p
}

pub fn run(m: &Matches) -> i32 {
    let pointer = m.str("pointer").unwrap_or_default();
    run_with(&pointer, m.str("start").as_deref(), m.json())
}

pub fn run_with(pointer: &str, start: Option<&str>, as_json: bool) -> i32 {
    let base = match start {
        Some(st) if !st.is_empty() => resolve(Path::new(st)),
        _ => cwd(),
    };
    let parsed = match parse_pointer(pointer) {
        Ok(p) => p,
        Err(e) => return fail(&e.0, as_json),
    };
    let Some(project) = git_root(&base) else {
        return fail("no git repository (refuse to resolve)", as_json);
    };
    let row = match find_store(&project, &parsed.atlas_id) {
        Ok(r) => r,
        Err(e) if e.is_mesh() => return fail(&e.msg, as_json),
        Err(e) => return e.uncaught(),
    };
    let Some(row) = row.filter(truthy) else {
        return fail(&format!("not mounted: {}", parsed.atlas_id), as_json);
    };
    let mut mount = match row.get("path") {
        Some(p) if truthy(p) => PathBuf::from(py_str(p)),
        _ => default_mount(&project, &parsed.atlas_id),
    };
    if !mount.is_absolute() {
        mount = project.join(mount);
    }
    let mount = resolve(&mount);
    if !inside_git(&project, &mount) {
        return fail("resolved path must be inside the active git repository", as_json);
    }
    let subpath = match row.get("subpath") {
        Some(v) if truthy(v) => py_str(v),
        _ => String::new(),
    };
    let Some(target) = join_under(&mount, &[&subpath, &parsed.in_store]) else {
        return fail("resolved path must stay under the registered mount", as_json);
    };
    if !target.exists() {
        return fail(&format!("missing path: {}", s(&target)), as_json);
    }
    let target = resolve(&target);
    if !inside_git(&project, &target) || !inside_git(&mount, &target) {
        return fail("resolved path must stay under the registered mount", as_json);
    }
    if as_json {
        out::json1(&json!({"ok": true, "path": s(&target), "id": parsed.atlas_id}));
    } else {
        out::println(&s(&target));
    }
    0
}

fn fail(msg: &str, as_json: bool) -> i32 {
    if as_json {
        out::json1(&json!({"ok": false, "error": msg}));
    } else {
        out::eprintln(&format!("atlas resolve: {msg}"));
    }
    2
}

//! Port of `scripts/atlas_cli/commands/authcmd.py`.

use serde_json::{Value, json};

use crate::cli::Matches;
use crate::core::auth::resolve_auth;
use crate::core::authstore::{AuthStoreError, load, remove_host, upsert_host};
use crate::core::gitops::has_git;
use crate::core::meshfile::{py_str_opt, truthy};
use crate::out;

pub fn run(m: &Matches) -> i32 {
    let action = m.str("action").unwrap_or_default();
    let host = m.str("host").unwrap_or_else(|| "github.com".into());
    let org = m.str("org");
    run_with(&action, &host, m.flag("ssh"), m.json(), org.as_deref())
}

/// Python lets these exceptions escape `run` (traceback, exit 1).
fn uncaught(e: &AuthStoreError) -> i32 {
    out::eprintln("Traceback (most recent call last):");
    let kind = if e.value_error { "ValueError" } else { "OSError" };
    out::eprintln(&format!("{kind}: {}", e.msg));
    1
}

pub fn run_with(action: &str, host: &str, ssh: bool, as_json: bool, org: Option<&str>) -> i32 {
    let action = if action.is_empty() {
        "login".to_string()
    } else {
        action.to_lowercase()
    };
    if action == "login" || action == "status" {
        if !has_git() {
            return emit(
                &json!({"ok": false, "error": "git not on PATH (headless: auth login is unavailable)"}),
                as_json,
                2,
            );
        }
        let result = resolve_auth(host, ssh);
        if let Some(err) = result.error.as_deref().filter(|e| !e.is_empty()) {
            return emit(&json!({"ok": false, "error": err}), as_json, 2);
        }
        if let Err(e) = upsert_host(host, &result.backend, result.ssh, org) {
            return uncaught(&e);
        }
        return emit(
            &json!({
                "ok": true,
                "action": action,
                "host": host,
                "backend": result.backend,
                "ssh": result.ssh,
                "recorded": true,
                "token_stored": false,
            }),
            as_json,
            0,
        );
    }
    if action == "list" {
        let doc = match load() {
            Ok(d) => d,
            Err(e) if e.value_error => return emit(&json!({"ok": false, "error": e.msg}), as_json, 2),
            Err(e) => return uncaught(&e),
        };
        let rows: Vec<Value> = match doc.get("hosts") {
            Some(Value::Array(a)) => a.clone(),
            _ => Vec::new(),
        };
        if as_json {
            out::json1(&json!({"ok": true, "hosts": rows}));
        } else if rows.is_empty() {
            out::println("(no recorded hosts)");
        } else {
            for row in &rows {
                let extra = match row.get("org") {
                    Some(o) if truthy(o) => format!(" org={}", py_str_opt(Some(o))),
                    _ => String::new(),
                };
                out::println(&format!(
                    "{} backend={} ssh={}{extra}",
                    py_str_opt(row.get("host")),
                    py_str_opt(row.get("backend")),
                    py_str_opt(row.get("ssh"))
                ));
            }
        }
        return 0;
    }
    if action == "logout" {
        let removed = match remove_host(host, org) {
            Ok(r) => r,
            Err(e) => return uncaught(&e),
        };
        return emit(&json!({"ok": true, "removed": removed, "host": host}), as_json, 0);
    }
    emit(
        &json!({"ok": false, "error": format!("unknown action {action}")}),
        as_json,
        2,
    )
}

fn emit(payload: &Value, as_json: bool, code: i32) -> i32 {
    if as_json {
        out::json1(payload);
    } else if !payload.get("ok").is_some_and(truthy) {
        out::eprintln(&format!("atlas auth: {}", py_str_opt(payload.get("error"))));
    } else if payload.get("action").is_some_and(truthy) {
        out::println(&format!(
            "{} backend={} recorded=yes token_stored=no",
            py_str_opt(payload.get("host")),
            py_str_opt(payload.get("backend"))
        ));
    } else if let Some(r) = payload.get("removed") {
        out::println(if truthy(r) { "removed" } else { "nothing to remove" });
    }
    code
}

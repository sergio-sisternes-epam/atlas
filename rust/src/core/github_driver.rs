//! Port of `scripts/atlas_cli/core/github_driver.py`: post-git GitHub driver
//! for shared atlas branch protection.

use serde_json::{Value, json};
use std::process::Command;

use super::gitops::SHARED_BRANCH;

pub const RULESET_NAME: &str = "atlas-no-direct-push";

/// Host without a trailing :port so GHE atlas_ids still match.
pub fn github_hostname(host: &str) -> String {
    let h = host.trim().to_lowercase();
    if h.starts_with('[')
        && let Some(i) = h.find(']')
    {
        return h[1..i].to_string();
    }
    if let Some((name, port)) = h.rsplit_once(':')
        && !port.is_empty()
        && port.chars().all(|c| c.is_ascii_digit())
    {
        return name.to_string();
    }
    h
}

pub fn host_is_github(host: &str) -> bool {
    let h = github_hostname(host);
    h == "github.com" || h.ends_with(".ghe.com")
}

fn truthy(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| super::meshfile::truthy(v))
}

pub fn ruleset_targets_branch(ruleset: &Value, branch: &str) -> bool {
    let include = truthy(ruleset.get("conditions"))
        .and_then(|c| truthy(c.get("ref_name")))
        .and_then(|r| truthy(r.get("include")));
    let wanted = format!("refs/heads/{branch}");
    match include {
        Some(Value::Array(items)) => items
            .iter()
            .any(|i| i.as_str() == Some(wanted.as_str()) || i.as_str() == Some("~ALL")),
        // `in` on a str is a substring test.
        Some(Value::String(text)) => text.contains(&wanted) || text.contains("~ALL"),
        Some(Value::Object(map)) => map.contains_key(&wanted) || map.contains_key("~ALL"),
        _ => false,
    }
}

pub fn ruleset_payload(branch: &str) -> Value {
    json!({
        "name": RULESET_NAME,
        "target": "branch",
        "enforcement": "active",
        "conditions": {
            "ref_name": {
                "include": [format!("refs/heads/{branch}")],
                "exclude": [],
            }
        },
        "rules": [
            {
                "type": "pull_request",
                "parameters": {
                    "required_approving_review_count": 0,
                    "dismiss_stale_reviews_on_push": false,
                    "require_code_owner_review": false,
                    "require_last_push_approval": false,
                    "required_review_thread_resolution": false,
                },
            },
            {"type": "deletion"},
            {"type": "non_fast_forward"},
        ],
        "bypass_actors": [],
    })
}

fn gh(args: &[String], input: Option<&str>) -> (i32, String, String) {
    let mut cmd = Command::new("gh");
    cmd.args(args);
    match super::gitcmd::run_capture(&mut cmd, input.map(str::as_bytes), None, input.is_none()) {
        Ok(o) => (o.code, super::gitcmd::text(&o.stdout), super::gitcmd::text(&o.stderr)),
        Err(e) => (127, String::new(), super::gitcmd::spawn_error(&e, "gh")),
    }
}

/// Create the no-direct-push ruleset. Warn-and-continue: always return 0.
///
/// Second value is a warning (empty if applied or already present).
pub fn protect_atlas_branch(atlas_id: &str, branch: &str) -> (i32, String) {
    let parts: Vec<&str> = atlas_id.splitn(3, '/').collect();
    if parts.len() != 3 {
        return (0, format!("github driver skipped: unparseable id {atlas_id}"));
    }
    let (host, org, repo) = (parts[0], parts[1], parts[2]);
    let hostname = github_hostname(host);
    if !host_is_github(host) {
        return (
            0,
            format!(
                "github driver skipped: self-hosted git has no Atlas ruleset; protect branch '{branch}' on the server if you can"
            ),
        );
    }
    if crate::util::which("gh").is_none() {
        return (
            0,
            format!("github driver skipped: gh not on PATH; protect branch {branch} manually"),
        );
    }
    let owner_repo = format!("{org}/{repo}");
    let env_host: Vec<String> = if hostname == "github.com" {
        Vec::new()
    } else {
        vec!["--hostname".into(), hostname.clone()]
    };
    let with = |rest: &[String]| {
        let mut a: Vec<String> = vec!["api".into()];
        a.extend(env_host.iter().cloned());
        a.extend(rest.iter().cloned());
        a
    };
    let (code, stdout, _) = gh(&with(&[format!("repos/{owner_repo}/rulesets")]), None);
    if code == 0 {
        let rows =
            super::jsonutil::loads(if stdout.is_empty() { "[]" } else { &stdout }).unwrap_or(Value::Array(vec![]));
        let found = match &rows {
            Value::Array(items) => items
                .iter()
                .find(|r| r.is_object() && r.get("name").and_then(Value::as_str) == Some(RULESET_NAME)),
            _ => None,
        };
        if let Some(m) = found {
            let mut detail = m.clone();
            if let Some(rid) = m.get("id").filter(|v| !v.is_null()) {
                let rid = super::meshfile::py_str(rid);
                let (gcode, gout, _) = gh(&with(&[format!("repos/{owner_repo}/rulesets/{rid}")]), None);
                if gcode == 0
                    && let Ok(loaded @ Value::Object(_)) =
                        super::jsonutil::loads(if gout.is_empty() { "{}" } else { &gout })
                {
                    detail = loaded;
                }
            }
            if ruleset_targets_branch(&detail, branch) {
                return (0, String::new());
            }
            return (
                0,
                format!("github driver skipped: ruleset {RULESET_NAME} does not target branch {branch}"),
            );
        }
    }
    let payload = crate::pyjson::dumps(&ruleset_payload(branch));
    let (code, out, err) = gh(
        &with(&[
            "--method".into(),
            "POST".into(),
            format!("repos/{owner_repo}/rulesets"),
            "--input".into(),
            "-".into(),
        ]),
        Some(&payload),
    );
    if code != 0 {
        let e = if !err.is_empty() {
            err
        } else if !out.is_empty() {
            out
        } else {
            "ruleset create failed".into()
        };
        return (0, format!("github driver skipped: {}", e.trim()));
    }
    (0, String::new())
}

pub fn protect_atlas_branch_default(atlas_id: &str) -> (i32, String) {
    protect_atlas_branch(atlas_id, SHARED_BRANCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostname_strip_port() {
        assert_eq!(github_hostname(" GitHub.com:443 "), "github.com");
        assert_eq!(github_hostname("[::1]:80"), "::1");
        assert!(host_is_github("acme.ghe.com"));
        assert!(!host_is_github("git.example"));
    }

    #[test]
    fn targets() {
        assert!(ruleset_targets_branch(&ruleset_payload("atlas"), "atlas"));
        assert!(!ruleset_targets_branch(&ruleset_payload("x"), "atlas"));
        assert!(ruleset_targets_branch(
            &json!({"conditions": {"ref_name": {"include": ["~ALL"]}}}),
            "atlas"
        ));
    }
}

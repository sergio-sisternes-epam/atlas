//! Port of `scripts/atlas_cli/core/auth.py`.
//! Auth backends: gh, token, ssh. No tokens written to atlas-mesh.json.

use std::io::IsTerminal;
use std::process::Command;

pub const TOKEN_ENV_KEYS: [&str; 6] = [
    "ATLAS_PAT",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GITHUB_APM_PAT",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
];
pub const GITHUB_CLOUD_TOKEN_KEYS: [&str; 4] = ["ATLAS_PAT", "GITHUB_TOKEN", "GH_TOKEN", "GITHUB_APM_PAT"];
pub const GHES_TOKEN_KEYS: [&str; 4] = [
    "ATLAS_PAT",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITHUB_APM_PAT",
];

#[derive(Debug, Clone, PartialEq)]
pub struct AuthResult {
    pub backend: String,
    pub host: String,
    pub token: Option<String>,
    pub ssh: bool,
    pub error: Option<String>,
}

fn run(argv: &[&str], drop_keys: &[&str]) -> (i32, String) {
    let mut cmd = Command::new(argv[0]);
    cmd.args(&argv[1..]);
    for key in drop_keys {
        cmd.env_remove(key);
    }
    match super::gitcmd::run_capture(&mut cmd, None, None, true) {
        Ok(p) => (p.code, super::gitcmd::text(&p.stdout).trim().to_string()),
        Err(e) => (127, super::gitcmd::spawn_error(&e, argv[0])),
    }
}

fn normalise_host(host: &str) -> String {
    host.trim().to_lowercase()
}

fn is_github_cloud_host(host: &str) -> bool {
    let n = normalise_host(host);
    n == "github.com" || n.ends_with(".ghe.com")
}

fn env_str(key: &str) -> String {
    std::env::var_os(key)
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn env_token(host: &str) -> Option<String> {
    let normalised = normalise_host(host);
    let configured_host = normalise_host(&env_str("GH_HOST"));
    let keys: &[&str] = if is_github_cloud_host(&normalised) {
        &GITHUB_CLOUD_TOKEN_KEYS
    } else if !configured_host.is_empty() && configured_host == normalised {
        &GHES_TOKEN_KEYS
    } else {
        return None;
    };
    for key in keys {
        let val = env_str(key).trim().to_string();
        if !val.is_empty() {
            return Some(val);
        }
    }
    None
}

pub fn gh_token(host: &str) -> Option<String> {
    crate::util::which("gh")?;
    let (code, out) = run(&["gh", "auth", "token", "--hostname", host], &TOKEN_ENV_KEYS);
    if code == 0 && !out.is_empty() {
        let first = crate::util::splitlines(&out).first().map(|l| l.trim().to_string());
        return first;
    }
    None
}

pub fn interactive_login(host: &str) -> Option<String> {
    if !std::io::stdin().is_terminal() || crate::util::which("gh").is_none() {
        return None;
    }
    let (code, _) = run(&["gh", "auth", "login", "--hostname", host, "--web"], &TOKEN_ENV_KEYS);
    if code != 0 {
        return None;
    }
    gh_token(host)
}

pub fn resolve_auth(host: &str, want_ssh: bool) -> AuthResult {
    let mk = |backend: &str, token: Option<String>, ssh: bool, error: Option<String>| AuthResult {
        backend: backend.to_string(),
        host: host.to_string(),
        token,
        ssh,
        error,
    };
    if want_ssh {
        return mk("ssh", None, true, None);
    }
    if let Some(tok) = env_token(host) {
        return mk("token", Some(tok), false, None);
    }
    if let Some(tok) = gh_token(host) {
        return mk("gh", Some(tok), false, None);
    }
    if let Some(tok) = interactive_login(host) {
        return mk("gh", Some(tok), false, None);
    }
    let hint = format!("atlas auth login --host {host}");
    mk(
        "none",
        None,
        false,
        Some(format!("no credentials for {host}; run {hint}")),
    )
}

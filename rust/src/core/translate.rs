//! Port of `scripts/atlas_cli/core/translate.py`: pointer → authenticated git remote URL.

use super::auth::AuthResult;
use super::identity::{IdentityError, parse_pointer};

pub fn remote_url(pointer: &str, auth: &AuthResult) -> Result<String, IdentityError> {
    let parsed = parse_pointer(pointer)?;
    let mut it = parsed.atlas_id.splitn(3, '/');
    let host = it.next().unwrap_or("");
    let org = it.next().unwrap_or("");
    let repo = it.next().unwrap_or("");
    if auth.ssh {
        return Ok(format!("git@{host}:{org}/{repo}.git"));
    }
    Ok(format!("https://{host}/{org}/{repo}.git"))
}

pub fn git_env(auth: &AuthResult) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if auth.token.as_deref().is_some_and(|t| !t.is_empty()) && !auth.ssh {
        env.push(("GIT_ASKPASS".to_string(), "echo".to_string()));
        env.push(("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()));
    }
    env
}

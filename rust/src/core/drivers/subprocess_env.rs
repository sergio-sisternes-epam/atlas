//! Port of `scripts/atlas_cli/core/drivers/subprocess_env.py`: allow-listed
//! environment for every external driver subprocess.
//!
//! External drivers (nanograph and tgrep) never inherit Atlas's environment.
//! They get only the variables in [`ALLOWED_ENV`] that are already set, and a
//! deny pass then removes anything that looks like a credential.

use crate::core::auth::TOKEN_ENV_KEYS;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

pub const ALLOWED_ENV: [&str; 17] = [
    "PATH",
    "HOME",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "USER",
    "LOGNAME",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "NO_COLOR",
];

// Case-insensitive. `PAT` only matches as a whole `_`-separated word so PATH survives.
static DENY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)TOKEN|SECRET|PASSWORD|CREDENTIAL|API_KEY",
        r"|(?:^|_)PAT(?:_|$)",
        r"|^GH_|^GITHUB_|^GITHUB_APM_PAT|^COPILOT_|^ATLAS_PAT|^NANOGRAPH_EMBED",
        r"|^OPENAI_|^GEMINI_|^ANTHROPIC_|^AZURE_OPENAI_|^AWS_",
    ))
    .unwrap()
});

// Test-only: name prefixes the test harness lets through.
static TEST_PASSTHROUGH: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Test-only: also pass variables starting with these prefixes (the deny pass still wins).
pub fn set_test_passthrough_prefixes(prefixes: &[&str]) {
    *TEST_PASSTHROUGH.lock().unwrap() = prefixes.iter().map(|p| p.to_uppercase()).collect();
}

pub fn reset_test_passthrough() {
    TEST_PASSTHROUGH.lock().unwrap().clear();
}

/// True when `name` must never reach an external driver.
pub fn denied(name: &str) -> bool {
    let upper = name.to_uppercase();
    TOKEN_ENV_KEYS.iter().any(|k| k.to_uppercase() == upper) || DENY.is_match(name)
}

/// The environment for an external driver: allow-list first, then the deny pass.
pub fn external_driver_env(
    extra_allowed: &[&str],
    source: Option<&BTreeMap<String, String>>,
) -> BTreeMap<String, String> {
    let env: Vec<(String, String)> = match source {
        Some(s) => s.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        None => std::env::vars_os()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
            .collect(),
    };
    let extra: Vec<String> = extra_allowed.iter().map(|k| k.to_uppercase()).collect();
    let passthrough = TEST_PASSTHROUGH.lock().unwrap().clone();
    env.into_iter()
        .filter(|(k, _)| {
            let up = k.to_uppercase();
            let allowed = ALLOWED_ENV.contains(&up.as_str())
                || extra.contains(&up)
                || (!passthrough.is_empty() && passthrough.iter().any(|p| up.starts_with(p.as_str())));
            allowed && !denied(k)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_pass_wins() {
        assert!(denied("GH_TOKEN"));
        assert!(denied("my_pat"));
        assert!(!denied("PATH"));
        let src: BTreeMap<String, String> = [("PATH", "/bin"), ("GITHUB_TOKEN", "x"), ("FOO", "y"), ("aws_x", "z")]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let env = external_driver_env(&["aws_x", "foo"], Some(&src));
        assert_eq!(env.keys().cloned().collect::<Vec<_>>(), vec!["FOO", "PATH"]);
    }
}

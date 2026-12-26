//! Port of `scripts/atlas_cli/core/deployment.py`: host-owned Atlas client
//! trust inputs, never read from the store.
//!
//! Every error is the Python `ValueError` text.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::core::paths::{self, pure, resolve};

const UNSAFE_PATH: &str = "trust inputs must be absolute, non-symlink paths outside the store";

#[cfg(unix)]
mod sys {
    unsafe extern "C" {
        safe fn geteuid() -> u32;
    }

    pub fn euid() -> u32 {
        geteuid()
    }
}

/// `os.geteuid()`.
#[cfg(unix)]
pub fn current_euid() -> u32 {
    sys::euid()
}

/// `path` and its ancestors, nearest first (`(path, *path.parents)`).
fn self_and_parents(path: &Path) -> Vec<PathBuf> {
    let mut out = vec![path.to_path_buf()];
    let mut cur = path.parent();
    while let Some(p) = cur {
        out.push(p.to_path_buf());
        cur = p.parent();
    }
    out
}

#[cfg(unix)]
fn check_parts(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    const S_ISVTX: u32 = 0o1000;
    let euid = sys::euid();
    for part in self_and_parents(path) {
        let info = std::fs::symlink_metadata(&part).map_err(|_| "deployment input is unavailable".to_string())?;
        let mode = info.mode();
        let uid = info.uid();
        if (uid != 0 && uid != euid) || (mode & 0o022 != 0 && !(part != path && mode & S_ISVTX != 0 && uid == 0)) {
            return Err("unsafe owner or permissions on deployment input".into());
        }
        if part == path {
            if !info.file_type().is_file() {
                return Err("deployment input is not a regular file".into());
            }
            if info.nlink() != 1 {
                return Err("deployment input must not have hard links".into());
            }
        } else if part.join("CONTRACT.json").exists() || part.join("SCHEMA.json").exists() {
            return Err("deployment input inside a store".into());
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_parts(_path: &Path) -> Result<(), String> {
    // Python has no `os.geteuid` here, so no deployment input can be trusted.
    Err("deployment input is unavailable".into())
}

/// `trusted_file(path, root)`.
pub fn trusted_file(path: &Path, root: &Path) -> Result<PathBuf, String> {
    let path = pure(path);
    if !path.is_absolute() || resolve(&path) != path || path.starts_with(resolve(root)) {
        return Err(UNSAFE_PATH.into());
    }
    check_parts(&path)?;
    Ok(path)
}

fn config_home() -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(v) => PathBuf::from(v),
        None => paths::expanduser("~").join(".config"),
    }
}

/// `deployment(root)`: the first host deployment configuration, or `{}`.
pub fn deployment(root: &Path) -> Result<Map<String, Value>, String> {
    let candidates = [
        PathBuf::from("/etc/atlas-client/deployment.json"),
        config_home().join("atlas/deployment.json"),
    ];
    for path in candidates {
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err("cannot access deployment configuration".into()),
        }
        let invalid = || "invalid deployment configuration".to_string();
        let trusted = trusted_file(&path, root).map_err(|_| invalid())?;
        let bytes = std::fs::read(&trusted).map_err(|_| invalid())?;
        let text = String::from_utf8(bytes).map_err(|_| invalid())?;
        // `json.loads(bytes)` decodes as `utf-8-sig`.
        let doc =
            crate::core::jsonutil::loads(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|_| invalid())?;
        return match doc {
            Value::Object(map) => Ok(map),
            _ => Err("deployment configuration must be an object".into()),
        };
    }
    Ok(Map::new())
}

/// `trusted_command(root, key, env)`: the deployment-pinned executable.
pub fn trusted_command(root: &Path, key: &str, env: &str) -> Result<PathBuf, String> {
    let doc = deployment(root)?;
    let spec = match doc.get(key) {
        Some(Value::Object(spec)) if matches!(spec.get("path"), Some(Value::String(_))) => spec.clone(),
        _ => return Err(format!("no pinned {key} in deployment configuration")),
    };
    if key == "jdex_checker" && spec.get("version") != Some(&Value::String("0.1.1".into())) {
        return Err("JDex checker must be pinned at version 0.1.1".into());
    }
    let pinned = spec.get("path").and_then(Value::as_str).unwrap_or_default();
    let path = trusted_file(Path::new(pinned), root)?;
    if let Ok(value) = std::env::var(env)
        && !value.is_empty()
        && value != paths::s(&path)
    {
        return Err(format!("{env} differs from the deployment pin"));
    }
    let digest = crate::util::sha256_file(&path).map_err(|_| format!("cannot read {key}"))?;
    let matches = match spec.get("sha256") {
        Some(Value::String(pin)) => *pin == digest || *pin == format!("sha256:{digest}"),
        _ => false,
    };
    if !matches {
        return Err(format!("{key} digest differs from the deployment pin"));
    }
    Ok(path)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn trusted_file_rejects_relative_store_and_permissive_paths() {
        let dir = crate::core::pyval::test_dir("deployment-trusted-file");
        let base = resolve(&dir);
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755)).unwrap();
        let store = base.join("store");
        std::fs::create_dir_all(&store).unwrap();
        let inside = store.join("deployment.json");
        std::fs::write(&inside, "{}").unwrap();
        assert_eq!(trusted_file(Path::new("rel.json"), &store).unwrap_err(), UNSAFE_PATH);
        assert_eq!(trusted_file(&inside, &store).unwrap_err(), UNSAFE_PATH);
        let outside = base.join("deployment.json");
        std::fs::write(&outside, "{}").unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert_eq!(
            trusted_file(&outside, &store).unwrap_err(),
            "unsafe owner or permissions on deployment input"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

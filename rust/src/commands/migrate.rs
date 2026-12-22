//! Port of `scripts/atlas_cli/commands/migrate.py`.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::cli::Matches;
use crate::core::jsonutil::oserror;
use crate::core::paths::{self, rel, store_root};
use crate::core::schema::{load_schema, staging_dir_name};
use crate::out;
use crate::pyjson;

/// `(stem, suffix)` as `pathlib` (Python 3.13) splits a file name.
fn stem_suffix(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// `sorted(src.rglob("*"))`: every entry below `src`, directory symlinks not followed.
fn rglob_sorted(src: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            out.push(p.clone());
            if is_dir {
                walk(&p, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(src, &mut out);
    out.sort();
    out
}

fn copy2(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::copy(src, dst)?;
    if let Ok(mtime) = std::fs::metadata(src).and_then(|m| m.modified()) {
        if let Ok(f) = std::fs::File::options().write(true).open(dst) {
            let _ = f.set_modified(mtime);
        }
    }
    Ok(())
}

pub fn run(m: &Matches) -> i32 {
    let as_json = m.json();
    let r = store_root(m.str("root").as_deref());
    let schema = match load_schema(&r) {
        Ok(s) => s,
        Err(e) => {
            out::println(&format!("CRITICAL: {e} — refuse migrate without a contract file"));
            return 2;
        }
    };
    let staging_name = match m.str("into") {
        Some(i) if !i.is_empty() => i,
        _ => staging_dir_name(Some(&schema)),
    };
    let staging = r.join(&staging_name);
    if let Err(e) = std::fs::create_dir_all(&staging) {
        out::eprintln(&oserror(&e, &staging));
        return 1;
    }
    let src = paths::resolve(&paths::expanduser(&m.str("source").unwrap_or_default()));
    if !src.exists() {
        out::println(&format!("CRITICAL: source not found: {}", paths::s(&src)));
        return 2;
    }
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let src_is_file = src.is_file();

    let copy_file = |f: &Path, dest_dir: &Path| -> Result<PathBuf, String> {
        std::fs::create_dir_all(dest_dir).map_err(|e| oserror(&e, dest_dir))?;
        let fname = f
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut dest = dest_dir.join(&fname);
        if dest.exists() {
            let (stem, suf) = stem_suffix(&fname);
            let mut n = 1;
            while dest.exists() {
                dest = dest_dir.join(format!("{stem}-{n}{suf}"));
                n += 1;
            }
        }
        copy2(f, &dest).map_err(|e| oserror(&e, f))?;
        let dname = dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let prov = dest_dir.join(format!("{dname}.provenance.json"));
        let source = if src_is_file { &src } else { f };
        let doc = json!({
            "migrated_at": now,
            "source": paths::s(source),
            "original_name": fname,
        });
        std::fs::write(&prov, pyjson::dumps2(&doc) + "\n").map_err(|e| oserror(&e, &prov))?;
        Ok(dest)
    };

    let mut copied: Vec<String> = Vec::new();
    if src_is_file {
        match copy_file(&src, &staging) {
            Ok(dest) => copied.push(rel(&r, &dest)),
            Err(e) => {
                out::eprintln(&e);
                return 1;
            }
        }
    } else {
        for f in rglob_sorted(&src) {
            if !f.is_file() {
                continue;
            }
            let parent = f
                .strip_prefix(&src)
                .ok()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .unwrap_or_default();
            let dest_dir = if parent.as_os_str().is_empty() {
                staging.clone()
            } else {
                staging.join(parent)
            };
            match copy_file(&f, &dest_dir) {
                Ok(dest) => copied.push(rel(&r, &dest)),
                Err(e) => {
                    out::eprintln(&e);
                    return 1;
                }
            }
        }
    }

    if as_json {
        out::json2(&json!({
            "root": paths::s(&r),
            "source": paths::s(&src),
            "staging_dir": staging_name,
            "copied": copied,
            "count": copied.len(),
            "note": "Content is in staging only. Agent must compile into concept pages; atlas compile fails until staging is empty.",
        }));
    } else {
        out::println(&format!("atlas migrate — root={}", paths::s(&r)));
        out::println(&format!("source: {}", paths::s(&src)));
        out::println(&format!("staging: {staging_name}/ ({} file(s))", copied.len()));
        for c in &copied {
            out::println(&format!("  + {c}"));
        }
        out::println("");
        out::println("Next: agent turns staging items into claim-bearing OKF pages,");
        out::println("      then `atlas compile` must go green (staging empty).");
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems() {
        assert_eq!(stem_suffix("a.tar.gz"), ("a.tar", ".gz"));
        assert_eq!(stem_suffix(".bashrc"), (".bashrc", ""));
        assert_eq!(stem_suffix("a."), ("a.", ""));
        assert_eq!(stem_suffix("noext"), ("noext", ""));
    }
}

//! Port of `scripts/atlas_cli/commands/init.py`.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::core::jsonutil::oserror;
use crate::core::paths::{self, CONTRACT_NAME, has_contract_file, store_root};
use crate::core::recall_config::default_recall_block;
use crate::core::schema::{BETA3_LAYERS, CURRENT_RELEASE, skill_root};
use crate::core::schema_upgrade::{
    INIT_FORCE_LOCK_TAG, LOCK_NAME, acquire_store_lock, lock_held_message, release_store_lock,
};
use crate::out;
use crate::pyjson;

pub fn default_contract() -> Value {
    json!({
        "schema_version": "1.0",
        "atlas_id": "new-atlas",
        "title": "New Atlas",
        "atlas_release": CURRENT_RELEASE,
        "structure": {
            "free_layout": true,
            "staging_dir": "staging",
            "require_index_in_folders": true,
            "reserved_names": ["index.md", "log.md", "staging", "schema.d"],
        },
        "compile": {
            "hard_fail": true,
            "allow_inline_ignores": true,
            "min_body_chars": 40,
            "structure": {"mode": "off"},
            "core_checks": [
                "okf_compliance",
                "frontmatter",
                "internal_links",
                "not_just_links",
                "schema_present",
                "no_answerable_in_staging",
                "index_md_present",
                "index_md_listing",
            ],
            "simplicity_budget": {
                "max_required_frontmatter_keys_per_type": 8,
                "max_required_sections_per_type": 6,
            },
            "page_contract": {
                "when_work_id": {"require_kind": "implements"},
                "when_type": {"protostar": {"require_kind": "derived_from"}},
                "forming_requires_type": "protostar",
            },
        },
        "templates": {"directory": "templates/", "by_type": {}},
        "types": {
            "recommended": [
                "experience",
                "decision",
                "lesson",
                "recipe",
                "work",
                "protostar",
                "gist",
                "schema",
                "memory",
            ],
            "unconstrained": [],
        },
        "memory": {"layers": BETA3_LAYERS},
        "query": {"default_mode": "local", "search_engine": "grep", "fallback": "rg", "staging_visible": false},
    })
}

pub const FM_ONLY: [(&str, &[&str]); 10] = [
    ("experience", &["type", "title", "created", "work_id"]),
    ("decision", &["type", "title", "created"]),
    ("work", &["type", "title", "created", "work_id"]),
    ("document", &["type", "title", "created"]),
    ("protostar", &["type", "title", "created"]),
    ("lesson", &["type", "title", "created"]),
    ("recipe", &["type", "title", "created"]),
    ("memory", &["type", "title", "created"]),
    ("gist", &["type", "title", "created"]),
    ("schema", &["type", "title", "created"]),
];

fn by_type_block(tname: &str) -> Value {
    let required: &[&str] = FM_ONLY
        .iter()
        .find(|(n, _)| *n == tname)
        .map(|(_, r)| *r)
        .unwrap_or(&["type", "title", "created"]);
    json!({
        "file": format!("templates/{tname}.md"),
        "frontmatter": {"required": required, "recommended": []},
        "sections": {"required": [], "recommended": []},
    })
}

fn fail(r: &Path, msg: &str, as_json: bool) -> i32 {
    if as_json {
        out::json1(&json!({"ok": false, "error": msg, "root": paths::s(r)}));
    } else {
        out::println(&format!("atlas init — {msg}"));
    }
    2
}

/// An uncaught Python exception: report it and exit 1.
fn crash(msg: String) -> i32 {
    out::eprintln(&msg);
    1
}

pub fn run(m: &Matches) -> i32 {
    let as_json = m.json();
    let force = m.flag("force");
    let r = store_root(m.str("root").as_deref());
    if let Err(e) = std::fs::create_dir_all(&r) {
        return crash(oserror(&e, &r));
    }
    let contract_path = r.join(CONTRACT_NAME);
    let schema_path = r.join("SCHEMA.json");
    for (path, name) in [(&schema_path, "SCHEMA.json"), (&contract_path, CONTRACT_NAME)] {
        if path.is_symlink() {
            return fail(
                &r,
                &format!("{name} is a symlink; refusing to write through it"),
                as_json,
            );
        }
    }
    if has_contract_file(&r) && !force {
        return fail(
            &r,
            &format!("{CONTRACT_NAME} already exists; pass --force to overwrite"),
            as_json,
        );
    }
    let raw = m.str("schema_version").unwrap_or_default();
    let version = match crate::core::pyval::strip(&raw) {
        "" => "1.0".to_string(),
        v => v.to_string(),
    };
    if version != "1.0" && version != "2.0" {
        return fail(&r, &format!("unsupported --schema-version {version}"), as_json);
    }
    if !has_contract_file(&r) {
        return init_locked(&r, &version, force, as_json);
    }
    let lock = match acquire_store_lock(&r, INIT_FORCE_LOCK_TAG) {
        Ok(l) => l,
        Err(e) => {
            let msg = if e.kind() == std::io::ErrorKind::AlreadyExists {
                lock_held_message(&r)
            } else {
                format!("cannot lock store: {}", oserror(&e, &r.join(LOCK_NAME)))
            };
            return fail(&r, &msg, as_json);
        }
    };
    let code = init_locked(&r, &version, force, as_json);
    if code == 0 {
        release_store_lock(&lock);
    }
    code
}

fn copy2(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::copy(src, dst)?;
    if let Ok(meta) = std::fs::metadata(src)
        && let Ok(mtime) = meta.modified()
        && let Ok(f) = std::fs::File::options().write(true).open(dst)
    {
        let _ = f.set_modified(mtime);
    }
    Ok(())
}

fn init_locked(r: &Path, version: &str, force: bool, as_json: bool) -> i32 {
    let contract_path = r.join(CONTRACT_NAME);
    let schema_path = r.join("SCHEMA.json");
    let mut schema = default_contract();
    schema["schema_version"] = json!(version);
    let name = r
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    schema["atlas_id"] = json!(if name.is_empty() { "new-atlas".to_string() } else { name });
    let by_type: Map<String, Value> = FM_ONLY.iter().map(|(n, _)| (n.to_string(), by_type_block(n))).collect();
    schema["templates"]["by_type"] = Value::Object(by_type);
    if version == "2.0" {
        schema["recall"] = default_recall_block();
    }
    if let Err(e) = std::fs::write(&contract_path, pyjson::dumps2(&schema) + "\n") {
        return crash(oserror(&e, &contract_path));
    }
    if force
        && schema_path.is_file()
        && let Err(e) = std::fs::remove_file(&schema_path)
    {
        return crash(oserror(&e, &schema_path));
    }
    let tmpl_src = skill_root().map(|s| s.join("references").join("templates"));
    let tmpl_dst = r.join("templates");
    if let Err(e) = std::fs::create_dir(&tmpl_dst)
        && (e.kind() != std::io::ErrorKind::AlreadyExists || !tmpl_dst.is_dir())
    {
        return crash(oserror(&e, &tmpl_dst));
    }
    let mut copied: Vec<String> = Vec::new();
    match &tmpl_src {
        Some(tmpl_src) if tmpl_src.is_dir() => {
            let names: Vec<String> = paths::sorted_listdir(tmpl_src)
                .into_iter()
                .filter(|n| n.ends_with(".md"))
                .collect();
            for n in names {
                if let Err(e) = copy2(&tmpl_src.join(&n), &tmpl_dst.join(&n)) {
                    return crash(oserror(&e, &tmpl_src.join(&n)));
                }
                copied.push(n);
            }
        }
        Some(_) => {}
        None => {
            for (n, data) in crate::core::bundled::TEMPLATES {
                let dst = tmpl_dst.join(n);
                if let Err(e) = std::fs::write(&dst, data) {
                    return crash(oserror(&e, &dst));
                }
                copied.push((*n).to_string());
            }
        }
    }
    let atlas_id = schema["atlas_id"].as_str().unwrap_or_default().to_string();
    let index = r.join("index.md");
    if (!index.is_file() || force)
        && let Err(e) = std::fs::write(&index, format!("# {atlas_id}\n\nInitialised by atlas init.\n"))
    {
        return crash(oserror(&e, &index));
    }
    let log = r.join("log.md");
    if (!log.is_file() || force)
        && let Err(e) = std::fs::write(&log, "# Log\n\n- init\n")
    {
        return crash(oserror(&e, &log));
    }
    if as_json {
        out::json2(&json!({"ok": true, "root": paths::s(r), "schema": CONTRACT_NAME, "templates": copied}));
    } else {
        out::println(&format!("atlas init — root={}", paths::s(r)));
        out::println(&format!("wrote {CONTRACT_NAME} and {} templates", copied.len()));
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_binary_initialises_with_the_bundled_templates() {
        let checkout = skill_root().expect("checkout").join("references").join("templates");
        crate::core::schema::AS_INSTALLED.set(true);
        let base = crate::util::mkdtemp("atlas-rs-init-installed-").unwrap();
        assert_eq!(init_locked(&base, "1.0", false, true), 0);
        let mut want = paths::sorted_listdir(&checkout);
        want.retain(|n| n.ends_with(".md"));
        let got = paths::sorted_listdir(&base.join("templates"));
        assert_eq!(got, want);
        for n in &got {
            let disk = std::fs::read(checkout.join(n)).unwrap();
            assert_eq!(std::fs::read(base.join("templates").join(n)).unwrap(), disk, "{n}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}

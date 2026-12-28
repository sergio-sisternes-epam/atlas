//! Port of `scripts/atlas_cli/commands/promote.py`.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::cli::Matches;
use crate::core::frontmatter::split_fm;
use crate::core::jsonutil::oserror;
use crate::core::paths::{self, rel, store_root};
use crate::core::pyval;
use crate::core::schema::{Schema, load_schema, skill_root, staging_dir_name};
use crate::out;

pub const CHECKLIST: &str = "Agent checklist (promote only scaffolds — you must finish compilation):
  [ ] Complete required frontmatter (type, title, … per template / SCHEMA)
  [ ] Write claim-bearing body (not just links)
  [ ] Write relates_to frontmatter (authoritative) with kinds: follows, records, supersedes, implements, derived_from, related
  [ ] Optionally mirror in ## Related for human body reading; agents use frontmatter
  [ ] Update targets' relates_to (backlinks) when the relationship is important
  [ ] Update folder index.md if the stub is insufficient
  [ ] Remove any leftover staging material
  [ ] Run: atlas compile --root <atlas>  → must be green";

/// `Path.stem` (Python 3.13).
fn stem(p: &Path) -> String {
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => name[..i].to_string(),
        _ => name,
    }
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Where skeletons come from: a directory, or the bundled package templates of
/// an installed binary (Python's skill `references/templates`).
enum Templates {
    Dir(PathBuf),
    Bundled,
}

/// A chosen skeleton.
enum Template {
    File(PathBuf),
    Bundled(&'static str, &'static [u8]),
}

fn templates_dir(root: &Path, schema: Option<&Schema>) -> Templates {
    let skill_tpl = skill_root().map(|s| s.join("references").join("templates"));
    if let Some(schema) = schema.filter(|s| !s.is_empty()) {
        let t = pyval::as_obj(schema.get("templates"))
            .and_then(|t| t.get("directory"))
            .filter(|d| pyval::truthy(d))
            .map(pyval::str_)
            .unwrap_or_else(|| "templates/".into());
        let local = root.join(t);
        if local.is_dir() {
            return Templates::Dir(local);
        }
    }
    match skill_tpl {
        None => Templates::Bundled,
        Some(skill_tpl) if skill_tpl.is_dir() => Templates::Dir(skill_tpl),
        Some(_) => Templates::Dir(root.join("templates")),
    }
}

fn pick_template(templates: &Templates, type_hint: Option<&str>, target: &Path) -> Option<Template> {
    let mut candidates = Vec::new();
    if let Some(h) = type_hint.filter(|h| !h.is_empty()) {
        candidates.push(format!("{h}.md"));
    }
    let folder = target.parent().map(name_of).unwrap_or_default();
    let mapped = match folder.as_str() {
        "experiences" | "experience" => Some("experience"),
        "decisions" | "decision" => Some("decision"),
        "recipes" => Some("recipe"),
        "work" => Some("work"),
        _ => None,
    };
    if let Some(mp) = mapped {
        candidates.push(format!("{mp}.md"));
    }
    candidates.push(format!("{}.md", stem(target)));
    match templates {
        Templates::Dir(dir) => {
            if let Some(c) = candidates.iter().map(|n| dir.join(n)).find(|c| c.is_file()) {
                return Some(Template::File(c));
            }
            paths::sorted_listdir(dir)
                .into_iter()
                .find(|n| n.ends_with(".md"))
                .map(|n| Template::File(dir.join(n)))
        }
        Templates::Bundled => {
            let bundled = crate::core::bundled::TEMPLATES;
            candidates
                .iter()
                .find_map(|c| bundled.iter().find(|(n, _)| n == c))
                .or_else(|| bundled.first())
                .map(|(n, data)| Template::Bundled(n, data))
        }
    }
}

fn today() -> String {
    chrono::Local::now().date_naive().format("%Y-%m-%d").to_string()
}

fn fill_skeleton(skel: &str, title: &str, source_name: &str) -> String {
    let (mut meta, body) = split_fm(skel);
    let today = today();
    for (key, fill) in [("title", title), ("created", today.as_str()), ("status", "raw")] {
        if meta.contains_key(key) && pyval::strip(&pyval::str_or_empty(meta.get(key))).is_empty() {
            meta.insert(key.into(), json!(fill));
        }
    }
    let mut lines = vec!["---".to_string()];
    for (k, v) in &meta {
        if let Value::Array(items) = v {
            lines.push(format!("{k}:"));
            if items.is_empty() {
                lines.push("  []".into());
            } else {
                for item in items {
                    lines.push(format!("  - {}", pyval::str_(item)));
                }
            }
        } else {
            lines.push(format!("{k}: {}", pyval::str_(v)));
        }
    }
    lines.push("---".into());
    let note = format!("\n<!-- promoted from staging:{source_name} on {today} — complete claims and links -->\n");
    lines.join("\n") + &note + &body
}

fn ensure_index_stub(root: &Path, target: &Path, title: &str) -> Result<Option<String>, String> {
    let parent = target.parent().unwrap_or(Path::new("/"));
    let index = parent.join("index.md");
    let link = name_of(target);
    let entry = format!("- [{title}]({link}) — promoted (complete me)\n");
    if !index.exists() {
        std::fs::write(&index, format!("# {}\n\n{entry}", name_of(parent))).map_err(|e| oserror(&e, &index))?;
        return Ok(Some(rel(root, &index)));
    }
    let text = crate::util::read_text_lossy(&index).map_err(|e| oserror(&e, &index))?;
    if text.contains(&link) || text.contains(&stem(target)) {
        return Ok(None);
    }
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&index)
        .map_err(|e| oserror(&e, &index))?;
    let mut add = String::new();
    if !text.ends_with('\n') {
        add.push('\n');
    }
    add.push_str(&entry);
    f.write_all(add.as_bytes()).map_err(|e| oserror(&e, &index))?;
    Ok(Some(rel(root, &index)))
}

pub fn run(m: &Matches) -> i32 {
    match run_inner(m) {
        Ok(code) => code,
        Err(e) => {
            out::eprintln(&e);
            1
        }
    }
}

fn run_inner(m: &Matches) -> Result<i32, String> {
    let as_json = m.json();
    let r = store_root(m.str("root").as_deref());
    let schema = match load_schema(&r) {
        Ok(s) => s,
        Err(e) => {
            out::println(&format!("CRITICAL: {e}"));
            return Ok(2);
        }
    };
    let staging_name = staging_dir_name(Some(&schema));
    let staging_file = m.str("staging_file").unwrap_or_default();
    let raw_src = PathBuf::from(&staging_file);
    let src = if !raw_src.is_absolute() {
        let mut cand = paths::resolve(&r.join(&raw_src));
        if !cand.exists() {
            cand = paths::resolve(&r.join(&staging_name).join(&raw_src));
        }
        cand
    } else {
        paths::resolve(&raw_src)
    };
    if !src.is_file() {
        out::println(&format!("CRITICAL: staging file not found: {}", paths::s(&src)));
        return Ok(2);
    }
    let staging_root = paths::resolve(&r.join(&staging_name));
    if src.strip_prefix(&staging_root).is_err() {
        out::println(&format!(
            "CRITICAL: source is not under {staging_name}/: {}",
            paths::s(&src)
        ));
        return Ok(2);
    }
    let to = m.str("to_path").unwrap_or_default();
    let target = if Path::new(&to).is_absolute() {
        paths::resolve(Path::new(&to))
    } else {
        paths::resolve(&r.join(&to))
    };
    if target.strip_prefix(paths::resolve(&r)).is_err() {
        out::println(&format!("CRITICAL: target outside atlas root: {}", paths::s(&target)));
        return Ok(2);
    }
    if target.exists() {
        out::println(&format!("CRITICAL: target already exists: {}", rel(&r, &target)));
        return Ok(2);
    }

    let templates = templates_dir(&r, Some(&schema));
    let type_hint = m.str("type_hint");
    let tpl = pick_template(&templates, type_hint.as_deref(), &target);
    let guess = stem(&target).replace(['-', '_'], " ");
    let title_guess = match pyval::strip(&guess) {
        "" => stem(&src),
        t => t.to_string(),
    };
    let (content, template_used) = match &tpl {
        Some(Template::File(tpl)) => {
            let skel = crate::util::read_text_lossy(tpl).map_err(|e| oserror(&e, tpl))?;
            (fill_skeleton(&skel, &title_guess, &name_of(&src)), Some(paths::s(tpl)))
        }
        Some(Template::Bundled(name, data)) => {
            let skel = String::from_utf8_lossy(data);
            (
                fill_skeleton(&skel, &title_guess, &name_of(&src)),
                Some(crate::core::bundled::template_label(name)),
            )
        }
        None => (
            format!(
                "---\ntype: note\ntitle: {title_guess}\ncreated: {}\n---\n\n\
                 <!-- promoted from staging:{} — complete claims and links -->\n\n\
                 ## Summary\n\n",
                today(),
                name_of(&src)
            ),
            None,
        ),
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| oserror(&e, parent))?;
    }
    std::fs::write(&target, content).map_err(|e| oserror(&e, &target))?;

    let index_touched = ensure_index_stub(&r, &target, &title_guess)?;

    let mut removed = vec![rel(&r, &src)];
    if let Err(e) = std::fs::remove_file(&src)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(oserror(&e, &src));
    }
    let prov = PathBuf::from(format!("{}.provenance.json", paths::s(&src)));
    if prov.exists() {
        removed.push(rel(&r, &prov));
        std::fs::remove_file(&prov).map_err(|e| oserror(&e, &prov))?;
    }

    if as_json {
        out::json2(&json!({
            "root": paths::s(&r),
            "from": removed[0],
            "to": rel(&r, &target),
            "template": template_used,
            "index_updated": index_touched,
            "removed_staging": removed,
            "checklist": CHECKLIST,
            "note": "Scaffold only. atlas compile will still fail until body/links satisfy schema.",
        }));
    } else {
        out::println(&format!("atlas promote — root={}", paths::s(&r)));
        out::println(&format!("from: {}", removed[0]));
        out::println(&format!("to:   {}", rel(&r, &target)));
        if let Some(t) = &template_used {
            out::println(&format!("template: {t}"));
        }
        if let Some(i) = &index_touched {
            out::println(&format!("index: {i} (stub entry added)"));
        }
        out::println("");
        out::println(CHECKLIST);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn target_through_a_link_out_of_the_store_is_refused_before_anything_changes() {
        let base = paths::resolve(&crate::util::mkdtemp("atlas-rs-promote-").unwrap());
        let (store, outside) = (base.join("store"), base.join("outside"));
        std::fs::create_dir_all(store.join("staging")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(store.join("SCHEMA.json"), "{\"schema_version\": \"1.0\"}\n").unwrap();
        let staged = store.join("staging").join("note.md");
        std::fs::write(&staged, "---\ntitle: note\n---\nbody\n").unwrap();
        std::os::unix::fs::symlink(&outside, store.join("link")).unwrap();
        std::os::unix::fs::symlink(outside.join("gone.md"), store.join("dangling.md")).unwrap();
        for to in [
            "missing/../link/new.md",
            "missing/deeper/../../link/new.md",
            "dangling.md",
        ] {
            let argv: Vec<String> = ["promote", "--root", &paths::s(&store), "staging/note.md", "--to", to]
                .into_iter()
                .map(String::from)
                .collect();
            let crate::cli::Outcome::Run(m) = crate::cli::parse("atlas", &argv) else {
                panic!("promote {to} did not parse");
            };
            assert_eq!(run_inner(&m), Ok(2), "{to}");
            assert!(
                paths::sorted_listdir(&outside).is_empty(),
                "{to} wrote outside the store"
            );
            assert_eq!(
                std::fs::read_to_string(&staged).unwrap(),
                "---\ntitle: note\n---\nbody\n",
                "{to}"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}

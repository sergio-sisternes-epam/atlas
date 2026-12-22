//! Port of `scripts/atlas_cli/core/xref.py`: cross-store `atlas://`
//! references among locally mounted mesh members.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::core::graph::GraphMeshDeps;
use crate::core::identity::parse_pointer;
use crate::core::mesh_scope::{self, MeshDeps, STATUS_OK};
use crate::core::paths;
use crate::core::raw::{load_yaml, pyutil};

pub static URI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"atlas://[^\s)\]"'<>`]+"#).unwrap());
pub const WITHHELD_PAGE: &str = "<withheld>";

/// `xref.Ref`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ref {
    /// atlas_id of the referring store
    pub store: String,
    /// store-relative referring page (WITHHELD_PAGE for restricted consumer pages)
    pub page: String,
    pub target_id: String,
    pub target_path: String,
    pub withheld: bool,
}

impl Ref {
    /// `Ref.source()`.
    pub fn source(&self) -> String {
        if self.withheld {
            "a withheld restricted page in another mesh store".to_string()
        } else {
            format!("{}:{}", self.store, self.page)
        }
    }
}

fn restricted(text: &str) -> bool {
    if !text.starts_with("---") {
        return false;
    }
    let Some(end) = text[3..].find("\n---").map(|i| i + 3) else {
        return false;
    };
    let fm = &text[3..end];
    match load_yaml(fm) {
        Ok(meta) => mesh_scope::is_restricted(meta.as_ref().and_then(Value::as_object)),
        Err(_) => fm.to_lowercase().contains("restricted"),
    }
}

/// `xref.members(root)` with explicit mesh dependencies.
pub fn members_with(deps: &dyn MeshDeps, root: &Path) -> Vec<(String, PathBuf)> {
    let root_r = paths::resolve(root);
    let Ok(mesh) = mesh_scope::discover(deps, &root_r.to_string_lossy()) else {
        return Vec::new();
    };
    mesh_scope::members(&mesh)
        .into_iter()
        .filter(|m| m.status == STATUS_OK && paths::resolve(&m.root) != root_r)
        .map(|m| (m.atlas_id, m.root))
        .collect()
}

/// `xref.members(root)`: (atlas_id, root) of mounted mesh members other than `root`.
pub fn members(root: &Path) -> Vec<(String, PathBuf)> {
    members_with(&GraphMeshDeps, root)
}

fn walk_md(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut dirs = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if name != ".git" && name != ".atlas" {
                dirs.push(p);
            }
        } else if name.ends_with(".md") {
            out.push(p);
        }
    }
    dirs.sort();
    for d in dirs {
        walk_md(&d, out);
    }
}

/// `xref.refs_in(store_root, store_id, withhold_restricted=)`.
pub fn refs_in(store_root: &Path, store_id: &str, withhold_restricted: bool) -> Vec<Ref> {
    let mut out = Vec::new();
    let mut files = Vec::new();
    walk_md(store_root, &mut files);
    pyutil::sort_paths(&mut files);
    for path in files {
        let Ok(relp) = path.strip_prefix(store_root) else {
            continue;
        };
        let first = relp
            .iter()
            .next()
            .map(|c| c.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if first == ".git" || first == ".atlas" || name.ends_with(".raw.md") {
            continue;
        }
        let Some(text) = fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) else {
            continue;
        };
        let withheld = withhold_restricted && restricted(&text);
        let page_rel = if withheld {
            WITHHELD_PAGE.to_string()
        } else {
            relp.to_string_lossy().into_owned()
        };
        for m in URI_RE.find_iter(&text) {
            let raw = m.as_str().trim_end_matches(['.', ',', ';', '`', '\'', '"']);
            let Ok(ptr) = parse_pointer(raw) else { continue };
            out.push(Ref {
                store: store_id.to_string(),
                page: page_rel.clone(),
                target_id: ptr.atlas_id,
                target_path: mesh_scope::decode_path(&ptr.in_store),
                withheld,
            });
        }
    }
    out
}

/// `xref.inbound(root, atlas_id)`.
pub fn inbound(root: &Path, atlas_id: &str) -> Vec<Ref> {
    let mut refs = Vec::new();
    for (mid, mroot) in members(root) {
        refs.extend(
            refs_in(&mroot, &mid, true)
                .into_iter()
                .filter(|r| r.target_id == atlas_id && !r.target_path.is_empty()),
        );
    }
    refs
}

/// `xref.member_root(root, atlas_id)`.
pub fn member_root(root: &Path, atlas_id: &str) -> Option<PathBuf> {
    members(root)
        .into_iter()
        .find(|(mid, _)| mid == atlas_id)
        .map(|(_, r)| r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_in_finds_pointers_and_withholds_restricted() {
        let dir = crate::core::pyval::test_dir("xref-refs");
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::create_dir_all(dir.join(".atlas")).unwrap();
        fs::write(
            dir.join("a/p.md"),
            "see atlas://org/other/x/y.md. and `atlas://org/other/z.md`\n",
        )
        .unwrap();
        fs::write(
            dir.join("r.md"),
            "---\nsensitivity: restricted\n---\natlas://org/other/q.md\n",
        )
        .unwrap();
        fs::write(dir.join(".atlas/n.md"), "atlas://org/other/no.md").unwrap();
        let refs = refs_in(&dir, "me", true);
        let got: Vec<(String, String)> = refs.iter().map(|r| (r.page.clone(), r.target_path.clone())).collect();
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0].0, "a/p.md");
        assert_eq!(got[2].0, WITHHELD_PAGE);
        assert!(refs[2].source().contains("withheld"));
    }
}

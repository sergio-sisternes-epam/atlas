//! Port of `scripts/atlas_cli/core/xref.py`: cross-store `atlas://`
//! references among locally mounted mesh members.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::fsx::{self, Meta, MetadataExt};

use crate::core::frontmatter::{is_raw_type, read_header};
use crate::core::graph::GraphMeshDeps;
use crate::core::identity::parse_pointer;
use crate::core::mesh_scope::{self, STATUS_OK};
use crate::core::paths::{self, DEFAULT_STAGING, INGEST_WORKSPACE_PREFIX};
use crate::core::raw::{RECEIPTS_DIR, load_yaml, pyutil};
use crate::core::recall_config::schema_version;
use crate::core::schema::{self, Schema};

pub static URI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"atlas://[^\s)\]"'<>`]+"#).unwrap());
pub const WITHHELD_PAGE: &str = "<withheld>";

/// `xref.IncompleteScan`: a consumer cannot be verified; never include
/// private page names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncompleteScan(pub String);

impl std::fmt::Display for IncompleteScan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What `RawCaptures.aliased_by` (and `paths.raw_alias`) can raise: the
/// roots callable's `IncompleteScan`, or an `OSError` (message) while
/// inventorying or reading metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AliasError {
    Scan(IncompleteScan),
    Os(String),
}

impl std::fmt::Display for AliasError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AliasError::Scan(e) => e.fmt(f),
            AliasError::Os(e) => f.write_str(e),
        }
    }
}

/// (device, inode) of an evidence file.
type Inode = (u64, u64);

/// `scan_inbound`'s `dict(mesh)`: (atlas_id, root) of mounted members.
pub type Mounted = Vec<(String, PathBuf)>;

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
        // Unparseable frontmatter cannot prove the page is public.
        Err(_) => fm.to_lowercase().contains("restricted"),
    }
}

/// `_mesh_roots(root)`: mounted member roots and roots that must not be inspected.
type MeshRoots = (Vec<(String, PathBuf)>, Vec<PathBuf>);

pub(crate) fn mesh_roots(root: &Path) -> Result<MeshRoots, IncompleteScan> {
    let root = paths::expanduser(&paths::s(root));
    let mesh = match mesh_scope::discover_opts(&GraphMeshDeps, &paths::s(&root), true, true) {
        Ok(mesh) => mesh,
        Err(e) if e.is_no_mesh() => return Ok((Vec::new(), Vec::new())),
        Err(_) => return Err(IncompleteScan("consumer discovery failed".into())),
    };
    let root_absolute = paths::abspath(&root);
    let all_members = mesh_scope::members(&mesh);
    let mounted = all_members
        .iter()
        .filter(|m| m.status == STATUS_OK && m.root != root_absolute)
        .map(|m| (m.atlas_id.clone(), m.root.clone()))
        .collect();
    let forbidden = all_members
        .iter()
        .filter(|m| m.status != STATUS_OK)
        .map(|m| m.root.clone())
        .collect();
    Ok((mounted, forbidden))
}

/// `xref.members(root)`: (atlas_id, root) of mounted mesh members other than `root`.
pub fn members(root: &Path) -> Result<Vec<(String, PathBuf)>, IncompleteScan> {
    Ok(mesh_roots(root)?.0)
}

/// `_staging_dirs(base, schema)`: resolved default and configured staging
/// directories of the store at `base`.
fn staging_dirs(base: &Path, schema: Option<&Schema>) -> HashSet<PathBuf> {
    let configured = schema::staging_dir_name(schema);
    [DEFAULT_STAGING, configured.as_str()]
        .into_iter()
        .map(|name| paths::resolve(&base.join(name)))
        .collect()
}

/// `candidate == root or candidate.is_relative_to(root)` for any `forbidden` root.
fn under_any(forbidden: &[PathBuf], path: &Path) -> bool {
    let candidate = paths::abspath(path);
    forbidden.iter().any(|root| candidate.starts_with(root))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `_raw_inodes(roots, include_typed=, forbidden_roots=)`: (device, inode) of
/// raw envelopes, payloads and admission receipts under `roots`.
///
/// Every directory a page walk could reach is inventoried, staging included;
/// `.git`, `.atlas` (except receipts), forbidden member roots and symlinked
/// directories are pruned. Evidence names are inventoried by `lstat` first.
/// With `include_typed`, a hard-linked page that matches no evidence name gets
/// one bounded header read. Returns `None` when the inventory is incomplete (an
/// unreadable directory or a failed metadata read), so no hard link can be
/// proven safe; a linked page whose header cannot be read is counted as
/// evidence. When a forbidden root exists, hard-linked pages are unverifiable
/// without reading it and are counted as evidence without a header read.
fn raw_inodes(
    roots: &[PathBuf],
    include_typed: bool,
    forbidden_roots: &[PathBuf],
) -> Result<Option<HashSet<Inode>>, String> {
    let mut ids: HashSet<Inode> = HashSet::new();
    let mut linked: HashMap<Inode, (PathBuf, String)> = HashMap::new();
    let mut incomplete = false;
    let forbidden: Vec<PathBuf> = forbidden_roots.iter().map(|p| paths::abspath(p)).collect();
    let forbidden_path = |path: &Path| under_any(&forbidden, path);
    for root in roots {
        if forbidden_path(root) {
            continue;
        }
        let mut version = None;
        if include_typed {
            let schema = match schema::load_schema(root) {
                Ok(schema) => Some(schema),
                Err(e) if schema_unreadable(root) => return Err(e),
                Err(_) => None,
            };
            version = Some(schema_version(schema.as_ref()));
        }
        let receipts = root.join(RECEIPTS_DIR);
        if !forbidden_path(&receipts)
            && !paths::has_symlink_component(root, &[RECEIPTS_DIR])
            && fs::symlink_metadata(&receipts).is_ok()
        {
            incomplete |= !paths::os_walk_checked(&receipts, &mut |folder, dirs, files| {
                dirs.retain(|name| {
                    let p = folder.join(name);
                    !forbidden_path(&p) && !paths::is_symlink_entry(&p)
                });
                for name in files.iter().filter(|n| n.ends_with(".receipt.json")) {
                    match fsx::lstat(&folder.join(name)) {
                        Ok(st) if st.file_type().is_file() => {
                            ids.insert((st.dev(), st.ino()));
                        }
                        Ok(_) => {}
                        Err(_) => incomplete = true,
                    }
                }
            });
        }
        let legacy = crate::core::legacy_raw::legacy_pages_excluding(root, &forbidden);
        incomplete |= !paths::os_walk_checked(root, &mut |folder, dirs, files| {
            dirs.retain(|d| {
                let p = folder.join(d);
                !forbidden_path(&p) && d != ".git" && d != ".atlas" && !paths::is_symlink_entry(&p)
            });
            for name in files {
                let legacy_page = name.ends_with(".raw.md")
                    && folder
                        .strip_prefix(root)
                        .map(|r| legacy.contains(&r.join(name).to_string_lossy().replace('\\', "/")))
                        .unwrap_or(false);
                let evidence = (name.ends_with(".raw.md") && !legacy_page) || name.ends_with(".raw.blob");
                if !evidence && !name.ends_with(".md") {
                    continue;
                }
                let st = match fsx::lstat(&folder.join(name)) {
                    Ok(st) => st,
                    Err(_) => {
                        incomplete = true;
                        continue;
                    }
                };
                if !st.file_type().is_file() {
                    continue;
                }
                let key = (st.dev(), st.ino());
                if evidence {
                    ids.insert(key);
                } else if let Some(version) = version.as_ref().filter(|_| st.nlink() > 1) {
                    if forbidden.is_empty() {
                        linked
                            .entry(key)
                            .or_insert_with(|| (folder.join(name), version.clone()));
                    } else {
                        // Ownership cannot be checked without entering a forbidden member.
                        ids.insert(key);
                    }
                }
            }
        });
    }
    if incomplete {
        return Ok(None);
    }
    for (key, (path, version)) in linked {
        if ids.contains(&key) {
            continue;
        }
        if read_header(&path, &version).map_or(true, |header| is_raw_type(&header)) {
            ids.insert(key);
        }
    }
    Ok(Some(ids))
}

type RootsFn = Box<dyn Fn() -> Result<Option<Vec<PathBuf>>, IncompleteScan>>;

/// `xref.RawCaptures`: evidence inodes under some store roots, inventoried
/// once on first use.
pub struct RawCaptures {
    roots: RootsFn,
    include_typed: bool,
    ids: RefCell<Option<Option<HashSet<Inode>>>>,
}

impl RawCaptures {
    /// `RawCaptures(roots, include_typed=)`; `roots` may fail like Python's
    /// callable, and `Ok(None)` means the roots are unknown.
    pub fn new(
        roots: impl Fn() -> Result<Option<Vec<PathBuf>>, IncompleteScan> + 'static,
        include_typed: bool,
    ) -> Self {
        RawCaptures {
            roots: Box::new(roots),
            include_typed,
            ids: RefCell::new(None),
        }
    }

    /// `RawCaptures(lambda: roots)`.
    pub fn of(roots: Vec<PathBuf>) -> Self {
        Self::new(move || Ok(Some(roots.clone())), true)
    }

    /// `_ids` (a `cached_property`: an exception is not cached).
    fn ids(&self) -> Result<std::cell::Ref<'_, Option<HashSet<Inode>>>, AliasError> {
        if self.ids.borrow().is_none() {
            let ids = self.inventory()?;
            *self.ids.borrow_mut() = Some(ids);
        }
        Ok(std::cell::Ref::map(self.ids.borrow(), |ids| {
            ids.as_ref().expect("inventory cached above")
        }))
    }

    fn inventory(&self) -> Result<Option<HashSet<Inode>>, AliasError> {
        let Some(root_list) = (self.roots)().map_err(AliasError::Scan)? else {
            return Ok(None);
        };
        let mut forbidden: Vec<PathBuf> = Vec::new();
        for root in &root_list {
            match mesh_roots(root) {
                Ok((_, roots)) => forbidden.extend(roots),
                Err(_) => return Ok(None),
            }
        }
        raw_inodes(&root_list, self.include_typed, &forbidden).map_err(AliasError::Os)
    }

    /// True for hard links to evidence or hard links we cannot verify.
    pub fn aliased_by(&self, st: &Meta) -> Result<bool, AliasError> {
        if st.nlink() < 2 {
            return Ok(false);
        }
        let ids = self.ids()?;
        Ok(ids.as_ref().is_none_or(|ids| ids.contains(&(st.dev(), st.ino()))))
    }
}

/// Keyword arguments of [`refs_in`].
#[derive(Default, Clone, Copy)]
pub struct RefsIn<'a> {
    pub withhold_restricted: bool,
    pub raw_captures: Option<&'a RawCaptures>,
    pub strict: bool,
    pub mesh_root: Option<&'a Path>,
}

/// Python's `read_text(encoding="utf-8")` (universal newlines).
fn read_text(path: &Path) -> Option<String> {
    let text = String::from_utf8(fs::read(path).ok()?).ok()?;
    Some(if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    })
}

/// `load_schema` raised (`OSError`/`UnicodeError`) instead of returning an error message.
fn schema_unreadable(base: &Path) -> bool {
    schema::find_contract_path(base).is_ok_and(|p| fs::read(&p).map_or(true, |b| String::from_utf8(b).is_err()))
}

/// `xref.refs_in(store_root, store_id, withhold_restricted=, raw_captures=, strict=, mesh_root=)`:
/// `atlas://` references in the published pages of one store.
///
/// Standard walk exclusions, staging and ingest workspaces are pruned
/// unread. Raw captures and their aliases (the `.raw.md` suffix, a
/// `type: raw` header in any spelling, or an inode in `raw_captures`) are not
/// references. A bounded header read classifies each page before its body is
/// read. In strict mode an unreadable page invalidates the scan.
/// `raw_captures` defaults to this store and its mounted mesh members.
pub fn refs_in(store_root: &Path, store_id: &str, opts: RefsIn<'_>) -> Result<Vec<Ref>, IncompleteScan> {
    let mut out = Vec::new();
    let base = store_root;
    let failed = || {
        if opts.strict {
            Err(IncompleteScan(format!(
                "consumer {store_id} could not be fully inspected"
            )))
        } else {
            Ok(())
        }
    };
    let real_base = paths::resolve(base);
    let schema = match schema::load_schema(base) {
        Ok(schema) => Some(schema),
        Err(_) => {
            failed()?;
            if schema_unreadable(base) {
                return Ok(out);
            }
            None
        }
    };
    let staging = staging_dirs(&real_base, schema.as_ref());
    let boundary_root = opts.mesh_root.unwrap_or(base);
    let forbidden = match mesh_roots(boundary_root).and_then(|(_, forbidden)| {
        let live_store = member_root(boundary_root, store_id)?.unwrap_or_else(|| boundary_root.to_path_buf());
        Ok(forbidden
            .iter()
            .filter_map(|path| path.strip_prefix(&live_store).ok())
            .map(|rel| paths::abspath(&base.join(rel)))
            .collect::<Vec<PathBuf>>())
    }) {
        Ok(forbidden) => forbidden,
        Err(_) => {
            failed()?;
            return Ok(out);
        }
    };
    let is_forbidden = |path: &Path| under_any(&forbidden, path);
    if is_forbidden(base) {
        return Ok(out);
    }
    let version = schema_version(schema.as_ref());
    let walk_skipped = mesh_scope::walk_skipped();
    let mut found = Vec::new();
    let complete = paths::os_walk_checked(base, &mut |directory, dirs, files| {
        let real = match directory.strip_prefix(base) {
            Ok(rel) if !rel.as_os_str().is_empty() => real_base.join(rel),
            _ => real_base.clone(),
        };
        dirs.retain(|d| {
            !walk_skipped.contains(d.as_str())
                && !d.starts_with(INGEST_WORKSPACE_PREFIX)
                && !staging.contains(&real.join(d))
                && !is_forbidden(&directory.join(d))
                && !paths::is_symlink_entry(&directory.join(d))
        });
        dirs.sort();
        found.extend(
            files
                .iter()
                .map(|f| directory.join(f))
                .filter(|p| file_name(p).ends_with(".md") && !is_forbidden(p) && !paths::is_symlink_entry(p)),
        );
    });
    if !complete {
        failed()?;
    }
    let default_captures;
    let raw_captures = match opts.raw_captures {
        Some(c) => c,
        None => {
            let base = base.to_path_buf();
            default_captures = RawCaptures::new(
                move || {
                    let mut roots = vec![base.clone()];
                    roots.extend(members(&base)?.into_iter().map(|(_, m)| m));
                    Ok(Some(roots))
                },
                true,
            );
            &default_captures
        }
    };
    pyutil::sort_paths(&mut found);
    let legacy_set = crate::core::legacy_raw::legacy_pages_excluding(base, &forbidden);
    for path in found {
        let relp = path.strip_prefix(base).unwrap_or(&path);
        let first = relp
            .iter()
            .next()
            .map(|c| c.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_forbidden(&path) || first == ".git" || first == ".atlas" {
            continue;
        }
        if file_name(&path).ends_with(".raw.md") && !legacy_set.contains(&relp.to_string_lossy().replace('\\', "/")) {
            continue;
        }
        let st = match fsx::lstat(&path) {
            Ok(st) => st,
            Err(_) => {
                failed()?;
                continue;
            }
        };
        if !st.file_type().is_file() {
            continue;
        }
        match raw_captures.aliased_by(&st) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(AliasError::Scan(e)) => return Err(e),
            Err(AliasError::Os(_)) => {
                failed()?;
                continue;
            }
        }
        let header = match read_header(&path, &version) {
            Ok(header) => header,
            Err(_) => {
                failed()?;
                continue;
            }
        };
        if is_raw_type(&header) {
            continue;
        }
        let Some(text) = read_text(&path) else {
            failed()?;
            continue;
        };
        let withheld = opts.withhold_restricted && (mesh_scope::is_restricted(Some(&header)) || restricted(&text));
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
    Ok(out)
}

/// `xref.scan_inbound(root, atlas_id, strict=)`: the mounted members (as
/// `dict(mesh)` pairs) and their references into `atlas_id`.
pub fn scan_inbound(root: &Path, atlas_id: &str, strict: bool) -> Result<(Mounted, Vec<Ref>), IncompleteScan> {
    let mut refs = Vec::new();
    let mesh = members(root)?;
    let mut roots = vec![root.to_path_buf()];
    roots.extend(mesh.iter().map(|(_, mroot)| mroot.clone()));
    let captures = RawCaptures::of(roots);
    for (mid, mroot) in &mesh {
        // Restricted consumer pages still count for link validation but are never named.
        let opts = RefsIn {
            withhold_restricted: true,
            raw_captures: Some(&captures),
            strict,
            mesh_root: None,
        };
        refs.extend(
            refs_in(mroot, mid, opts)?
                .into_iter()
                .filter(|r| r.target_id == atlas_id && !r.target_path.is_empty()),
        );
    }
    let mut mounted: Mounted = Vec::new();
    for (mid, mroot) in mesh {
        match mounted.iter_mut().find(|(id, _)| *id == mid) {
            Some(slot) => slot.1 = mroot,
            None => mounted.push((mid, mroot)),
        }
    }
    Ok((mounted, refs))
}

/// `xref.inbound(root, atlas_id)`.
pub fn inbound(root: &Path, atlas_id: &str) -> Result<Vec<Ref>, IncompleteScan> {
    Ok(scan_inbound(root, atlas_id, true)?.1)
}

/// `xref.member_root(root, atlas_id)`.
pub fn member_root(root: &Path, atlas_id: &str) -> Result<Option<PathBuf>, IncompleteScan> {
    Ok(members(root)?
        .into_iter()
        .find(|(mid, _)| mid == atlas_id)
        .map(|(_, r)| r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_in_finds_pointers_and_withholds_restricted() {
        let dir = crate::core::pyval::test_dir("xref-refs");
        // Its own (empty) mesh project, so no ancestor listing applies.
        fs::write(dir.join("atlas-mesh.json"), r#"{"version": 1, "stores": []}"#).unwrap();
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
        let refs = refs_in(
            &dir,
            "me",
            RefsIn {
                withhold_restricted: true,
                ..Default::default()
            },
        )
        .unwrap();
        let got: Vec<(String, String)> = refs.iter().map(|r| (r.page.clone(), r.target_path.clone())).collect();
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0].0, "a/p.md");
        assert_eq!(got[2].0, WITHHELD_PAGE);
        assert!(refs[2].source().contains("withheld"));
    }

    fn write(base: &Path, rel: &str, text: &[u8]) {
        let p = base.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    type Row = (String, String, String, String, bool);

    fn show(refs: &[Ref]) -> Vec<Row> {
        refs.iter()
            .map(|r| {
                (
                    r.store.clone(),
                    r.page.clone(),
                    r.target_id.clone(),
                    r.target_path.clone(),
                    r.withheld,
                )
            })
            .collect()
    }

    fn row(store: &str, page: &str, id: &str, path: &str, withheld: bool) -> Row {
        (store.into(), page.into(), id.into(), path.into(), withheld)
    }

    /// Expectations recorded from the Python reference on the same fixture.
    #[test]
    fn mesh_scan_matches_python() {
        let b = crate::core::pyval::test_dir("xref-mesh");
        let mesh = r#"{"version": 1, "stores": [
            {"id": "github.com/o/a", "path": "a", "mesh_member": true},
            {"id": "github.com/o/b", "path": "b", "mesh_member": true},
            {"id": "github.com/o/c", "path": "c", "mesh_member": false}]}"#;
        write(&b, "atlas-mesh.json", mesh.as_bytes());
        write(
            &b,
            "a/SCHEMA.json",
            br#"{"schema_version": "1.0", "atlas_id": "github.com/o/a", "structure": {"staging_dir": "deep/stage"}}"#,
        );
        write(
            &b,
            "b/SCHEMA.json",
            br#"{"schema_version": "1.0", "atlas_id": "github.com/o/b"}"#,
        );
        write(
            &b,
            "a/p.md",
            b"see atlas://github.com/o/b/x/y.md. and `atlas://github.com/o/b/z%20q.md`\n",
        );
        write(
            &b,
            "a/crlf.md",
            b"---\r\nsensitivity: restricted\r\n---\r\natlas://github.com/o/b/r.md\r\n",
        );
        write(
            &b,
            "a/bad.md",
            b"---\r[: restricted\r---\ratlas://github.com/o/b/bad.md\n",
        );
        write(
            &b,
            "a/rawtype.md",
            b"---\ntype: raw\n---\natlas://github.com/o/b/raw.md\n",
        );
        write(&b, "a/staging/s.md", b"atlas://github.com/o/b/staged.md\n");
        write(&b, "a/deep/stage/s.md", b"atlas://github.com/o/b/deep.md\n");
        write(&b, "a/.atlas-ingest-x/i.md", b"atlas://github.com/o/b/ingest.md\n");
        write(&b, "c/hidden.md", b"atlas://github.com/o/b/forbidden.md\n");
        write(&b, "c/SCHEMA.json", b"{}");
        write(&b, "a/templates/t.md", b"atlas://github.com/o/b/template.md\n");
        write(&b, "a/e.raw.md", b"atlas://github.com/o/b/evidence.md\n");
        write(
            &b,
            "b/ev.raw.md",
            b"---\ntype: raw\n---\natlas://github.com/o/a/linked.md\n",
        );
        fs::hard_link(b.join("b/ev.raw.md"), b.join("a/alias.md")).unwrap();
        write(
            &b,
            "b/page.md",
            b"atlas://github.com/o/a/target.md atlas://github.com/o/a/ atlas://github.com/o/c/x.md\n",
        );
        write(&b, "b/two.md", b"atlas://github.com/o/a/two.md\n");
        fs::hard_link(b.join("b/two.md"), b.join("b/two-again.md")).unwrap();
        write(&b, "a/nonutf.md", b"\xff atlas://github.com/o/b/nonutf.md\n");
        let (a, bb) = (b.join("a"), b.join("b"));

        assert_eq!(members(&a).unwrap(), vec![("github.com/o/b".to_string(), bb.clone())]);
        let withheld = RefsIn {
            withhold_restricted: true,
            ..Default::default()
        };
        assert_eq!(
            show(&refs_in(&a, "github.com/o/a", withheld).unwrap()),
            vec![
                row("github.com/o/a", WITHHELD_PAGE, "github.com/o/b", "r.md", true),
                row("github.com/o/a", "p.md", "github.com/o/b", "x/y.md", false),
                row("github.com/o/a", "p.md", "github.com/o/b", "z q.md", false),
            ]
        );
        let strict = RefsIn {
            strict: true,
            ..Default::default()
        };
        assert_eq!(
            refs_in(&a, "github.com/o/a", strict).unwrap_err().0,
            "consumer github.com/o/a could not be fully inspected"
        );
        let page = |store: &str, page: &str| {
            vec![
                row(store, page, "github.com/o/a", "target.md", false),
                row(store, page, "github.com/o/a", "", false),
                row(store, page, "github.com/o/c", "x.md", false),
            ]
        };
        let mut whole = vec![
            row("proj", "a/crlf.md", "github.com/o/b", "r.md", false),
            row("proj", "a/deep/stage/s.md", "github.com/o/b", "deep.md", false),
            row("proj", "a/p.md", "github.com/o/b", "x/y.md", false),
            row("proj", "a/p.md", "github.com/o/b", "z q.md", false),
            row("proj", "a/staging/s.md", "github.com/o/b", "staged.md", false),
        ];
        whole.extend(page("proj", "b/page.md"));
        assert_eq!(show(&refs_in(&b, "proj", RefsIn::default()).unwrap()), whole);
        assert_eq!(
            show(&refs_in(&bb, "github.com/o/b", RefsIn::default()).unwrap()),
            page("github.com/o/b", "page.md")
        );
        let (mounted, inbound) = scan_inbound(&b, "github.com/o/a", false).unwrap();
        assert_eq!(
            mounted,
            vec![
                ("github.com/o/a".to_string(), a.clone()),
                ("github.com/o/b".to_string(), bb.clone())
            ]
        );
        assert_eq!(
            show(&inbound),
            vec![row("github.com/o/b", "page.md", "github.com/o/a", "target.md", false)]
        );
        let names = |root: &Path, staging: &str| -> Vec<String> {
            paths::iter_concept_md(root, staging)
                .iter()
                .map(|p| paths::relative_to(p, root).unwrap())
                .collect()
        };
        assert_eq!(
            names(&a, "deep/stage"),
            [
                ".atlas-ingest-x/i.md",
                "bad.md",
                "crlf.md",
                "nonutf.md",
                "p.md",
                "rawtype.md"
            ]
        );
        assert_eq!(names(&bb, "staging"), ["page.md"]);
    }

    #[test]
    fn unverifiable_hard_links_are_aliases() {
        let b = crate::core::pyval::test_dir("xref-captures");
        write(&b, "atlas-mesh.json", br#"{"version": 1, "stores": []}"#);
        write(&b, "one.md", b"plain\n");
        fs::hard_link(b.join("one.md"), b.join("two.md")).unwrap();
        let st = fsx::stat(&b.join("one.md")).unwrap();
        let unknown = RawCaptures::new(|| Ok(None), true);
        assert_eq!(unknown.aliased_by(&st), Ok(true));
        let failing = RawCaptures::new(|| Err(IncompleteScan("consumer discovery failed".into())), true);
        assert_eq!(
            failing.aliased_by(&st),
            Err(AliasError::Scan(IncompleteScan("consumer discovery failed".into())))
        );
        // A plain page linked inside a store without forbidden members is not evidence.
        let known = RawCaptures::of(vec![b.clone()]);
        assert_eq!(known.aliased_by(&st), Ok(false));
        write(&b, "e.raw.md", b"evidence\n");
        fs::hard_link(b.join("e.raw.md"), b.join("e.md")).unwrap();
        let st = fsx::stat(&b.join("e.md")).unwrap();
        assert_eq!(RawCaptures::of(vec![b.clone()]).aliased_by(&st), Ok(true));
        assert!(paths::raw_alias(&b, &b.join("e.md"), None).unwrap());
        assert!(!paths::raw_alias(&b, &b.join("one.md"), None).unwrap());
    }
}

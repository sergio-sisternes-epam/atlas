"""Cross-store ``atlas://`` references among locally mounted mesh members."""

from __future__ import annotations

import os
import re
import stat
from collections.abc import Callable, Iterable
from dataclasses import dataclass
from functools import cached_property
from pathlib import Path

import yaml

from . import legacy_raw
from .identity import IdentityError, parse_pointer

URI_RE = re.compile(r"atlas://[^\s)\]\"'<>`]+")
WITHHELD_PAGE = "<withheld>"


class IncompleteScan(Exception):
    """A consumer cannot be verified; never include private page names."""


@dataclass(frozen=True)
class Ref:
    store: str  # atlas_id of the referring store
    page: str  # store-relative referring page (WITHHELD_PAGE for restricted consumer pages)
    target_id: str
    target_path: str
    withheld: bool = False

    def source(self) -> str:
        """Diagnostic label for the referring page; restricted consumers are never named (mesh M7)."""
        return "a withheld restricted page in another mesh store" if self.withheld else f"{self.store}:{self.page}"


def _restricted(text: str) -> bool:
    from .mesh_scope import is_restricted
    from .raw import load_yaml

    if not text.startswith("---"):
        return False
    end = text.find("\n---", 3)
    if end < 0:
        return False
    try:
        meta = load_yaml(text[3:end])
    except (yaml.YAMLError, RecursionError):
        # Unparseable frontmatter cannot prove the page is public.
        return "restricted" in text[3:end].lower()
    return is_restricted(meta if isinstance(meta, dict) else None)


def _mesh_roots(root: Path) -> tuple[list[tuple[str, Path]], list[Path]]:
    """Mounted member roots and roots that must not be inspected."""
    from .mesh_scope import STATUS_OK, MeshScopeError, NoMesh, discover
    from .mesh_scope import members as mesh_members

    try:
        root = Path(root).expanduser()
        mesh = discover(root, strict=True, lexical_only=True)
        root_absolute = Path(os.path.abspath(root))
        all_members = mesh_members(mesh)
        mounted = [
            (member.atlas_id, member.root)
            for member in all_members
            if member.status == STATUS_OK and member.root != root_absolute
        ]
        forbidden = [member.root for member in all_members if member.status != STATUS_OK]
        return mounted, forbidden
    except NoMesh:
        return [], []
    except (MeshScopeError, OSError, RuntimeError, UnicodeError) as e:
        raise IncompleteScan("consumer discovery failed") from e


def members(root: Path) -> list[tuple[str, Path]]:
    """(atlas_id, root) of mounted mesh members other than ``root``."""
    return _mesh_roots(root)[0]


def _staging_dirs(base: Path, schema: dict | None) -> set[Path]:
    """Resolved default and configured staging directories of the store at ``base``."""
    from .paths import DEFAULT_STAGING
    from .schema import staging_dir_name

    out: set[Path] = set()
    try:
        configured = staging_dir_name(schema)
    except (AttributeError, TypeError):
        # A malformed consumer contract still has the default staging directory.
        configured = DEFAULT_STAGING
    for name in (DEFAULT_STAGING, configured):
        out.add((base / name).resolve())
    return out


def _raw_inodes(
    roots: Iterable[Path], *, include_typed: bool, forbidden_roots: Iterable[Path] = ()
) -> set[tuple[int, int]] | None:
    """(device, inode) of raw envelopes, payloads and admission receipts under ``roots``.

    Every directory a page walk could reach is inventoried, staging included;
    ``.git``, ``.atlas`` (except receipts), forbidden member roots and
    symlinked directories are pruned.
    Evidence names are inventoried by ``lstat`` first. With ``include_typed``,
    a hard-linked page that matches no evidence name gets one bounded header read.
    Returns ``None`` when the inventory is incomplete (an unreadable directory
    or a failed metadata read), so no hard link can be proven safe; a linked page whose header cannot be read is counted as evidence. When a
    forbidden root exists, hard-linked pages are unverifiable without reading
    it and are counted as evidence without a header read.
    """
    from .frontmatter import FrontmatterError, is_raw_type, read_header
    from .legacy_raw import legacy_pages
    from .paths import has_symlink_component
    from .raw import RECEIPTS_DIR
    from .recall_config import schema_version
    from .schema import load_schema

    ids: set[tuple[int, int]] = set()
    linked: dict[tuple[int, int], tuple[Path, str]] = {}
    incomplete = False
    forbidden = tuple(Path(os.path.abspath(path)) for path in forbidden_roots)

    def forbidden_path(path: Path) -> bool:
        candidate = Path(os.path.abspath(path))
        return any(candidate == root or candidate.is_relative_to(root) for root in forbidden)

    def failed(_error: OSError) -> None:
        nonlocal incomplete
        incomplete = True

    for root in roots:
        if forbidden_path(root):
            continue
        version = None
        if include_typed:
            schema, _ = load_schema(root)
            version = schema_version(schema)
        receipts = root / RECEIPTS_DIR
        if (
            not forbidden_path(receipts)
            and not has_symlink_component(root, RECEIPTS_DIR)
            and os.path.lexists(receipts)
        ):
            for folder, dirs, files in os.walk(receipts, followlinks=False, onerror=failed):
                dirs[:] = [
                    name for name in dirs
                    if not forbidden_path(Path(folder) / name)
                    and not os.path.islink(os.path.join(folder, name))
                ]
                for name in files:
                    if not name.endswith(".receipt.json"):
                        continue
                    try:
                        st = os.lstat(os.path.join(folder, name))
                    except OSError:
                        incomplete = True
                        continue
                    if stat.S_ISREG(st.st_mode):
                        ids.add((st.st_dev, st.st_ino))
        for folder, dirs, files in os.walk(root, followlinks=False, onerror=failed):
            dirs[:] = [
                d for d in dirs
                if not forbidden_path(Path(folder) / d)
                and d not in (".git", ".atlas")
                and not os.path.islink(os.path.join(folder, d))
            ]
            for name in files:
                if not name.endswith((".raw.md", ".raw.blob", ".md")):
                    continue
                try:
                    st = os.lstat(os.path.join(folder, name))
                except OSError:
                    incomplete = True
                    continue
                if not stat.S_ISREG(st.st_mode):
                    continue
                if name.endswith((".raw.md", ".raw.blob")) and not (
                    name.endswith(".raw.md")
                    and (Path(folder) / name).relative_to(root).as_posix() in legacy_pages(root, forbidden)
                ):
                    ids.add((st.st_dev, st.st_ino))
                elif version is not None and st.st_nlink > 1:
                    key = (st.st_dev, st.st_ino)
                    if forbidden:
                        # Ownership cannot be checked without entering a forbidden member.
                        ids.add(key)
                    else:
                        linked.setdefault(key, (Path(folder) / name, version))
    if incomplete:
        return None
    for key, (path, version) in linked.items():
        if key in ids:
            continue
        try:
            if is_raw_type(read_header(path, version)):
                ids.add(key)
        except (FrontmatterError, OSError, UnicodeError):
            ids.add(key)
    return ids


class RawCaptures:
    """Evidence inodes under some store roots, inventoried once on first use."""

    def __init__(self, roots: Callable[[], Iterable[Path] | None], *, include_typed: bool = True):
        self._roots = roots
        self._include_typed = include_typed

    @cached_property
    def _ids(self) -> set[tuple[int, int]] | None:
        roots = self._roots()
        if roots is None:
            return None
        root_list = list(roots)
        forbidden: list[Path] = []
        try:
            for root in root_list:
                forbidden.extend(_mesh_roots(root)[1])
        except IncompleteScan:
            return None
        return _raw_inodes(root_list, include_typed=self._include_typed, forbidden_roots=forbidden)

    def aliased_by(self, st: os.stat_result) -> bool:
        """True for hard links to evidence or hard links we cannot verify."""
        if st.st_nlink < 2:
            return False
        ids = self._ids
        return ids is None or (st.st_dev, st.st_ino) in ids


def refs_in(
    store_root: Path,
    store_id: str,
    *,
    withhold_restricted: bool = False,
    raw_captures: RawCaptures | None = None,
    strict: bool = False,
    mesh_root: Path | None = None,
) -> list[Ref]:
    """``atlas://`` references in the published pages of one store.

    Standard walk exclusions, staging and ingest workspaces are pruned
    unread. Raw captures and their aliases (the
    ``.raw.md`` suffix, a ``type: raw`` header in any spelling, or an inode in
    ``raw_captures``) are not references. A bounded header read classifies each
    page before its body is read. In strict mode an unreadable page invalidates
    the scan. ``raw_captures`` defaults to this store and its mounted mesh members.
    """
    from .frontmatter import FrontmatterError, is_raw_type, read_header
    from .mesh_scope import WALK_SKIPPED, decode_path, is_restricted
    from .paths import INGEST_WORKSPACE_PREFIX
    from .recall_config import schema_version
    from .schema import load_schema

    out: list[Ref] = []
    base = Path(store_root)
    def failed(error: Exception) -> None:
        if strict:
            raise IncompleteScan(f"consumer {store_id} could not be fully inspected") from error

    try:
        real_base = base.resolve()
        schema, error = load_schema(base)
        if error:
            failed(ValueError(error))
        staging = _staging_dirs(real_base, schema)
    except (OSError, RuntimeError, ValueError) as e:
        failed(e)
        return out
    boundary_root = Path(mesh_root) if mesh_root is not None else base
    try:
        _, forbidden = _mesh_roots(boundary_root)
        live_store = member_root(boundary_root, store_id) or boundary_root
        forbidden = [
            Path(os.path.abspath(base / path.relative_to(live_store)))
            for path in forbidden
            if path == live_store or path.is_relative_to(live_store)
        ]
    except (IncompleteScan, OSError, RuntimeError, ValueError) as e:
        failed(e)
        return out

    forbidden = [Path(os.path.abspath(path)) for path in forbidden]

    def is_forbidden(path: Path) -> bool:
        candidate = Path(os.path.abspath(path))
        return any(candidate == root or candidate.is_relative_to(root) for root in forbidden)

    if is_forbidden(base):
        return out
    version = schema_version(schema)
    paths = []
    for folder, dirs, files in os.walk(base, followlinks=False, onerror=failed):
        directory = Path(folder)
        real = real_base / directory.relative_to(base)
        dirs[:] = sorted(
            d
            for d in dirs
            if d not in WALK_SKIPPED
            and not d.startswith(INGEST_WORKSPACE_PREFIX)
            and real / d not in staging
            and not is_forbidden(directory / d)
            and not (directory / d).is_symlink()
        )
        paths.extend(
            directory / f
            for f in files
            if f.endswith(".md") and not is_forbidden(directory / f) and not (directory / f).is_symlink()
        )
    if raw_captures is None:
        raw_captures = RawCaptures(lambda: [base, *(m for _, m in members(base))])
    legacy: frozenset[str] | None = None
    for path in sorted(paths):
        parts = path.relative_to(base).parts
        if is_forbidden(path) or (parts and parts[0] in (".git", ".atlas")):
            continue
        if path.name.endswith(".raw.md"):
            if legacy is None:
                legacy = legacy_raw.legacy_pages(base, forbidden)
            if path.relative_to(base).as_posix() not in legacy:
                continue
        try:
            st = os.lstat(path)
            if not stat.S_ISREG(st.st_mode) or raw_captures.aliased_by(st):
                continue
            header = read_header(path, version)
            if is_raw_type(header):
                continue
            text = path.read_text(encoding="utf-8")
        except (FrontmatterError, OSError, UnicodeError) as e:
            failed(e)
            continue
        withheld = withhold_restricted and (is_restricted(header) or _restricted(text))
        page_rel = WITHHELD_PAGE if withheld else path.relative_to(base).as_posix()
        for m in URI_RE.finditer(text):
            raw = m.group(0).rstrip(".,;`'\"")
            try:
                ptr = parse_pointer(raw)
            except IdentityError:
                continue
            out.append(Ref(store_id, page_rel, ptr.atlas_id, decode_path(ptr.in_store), withheld))
    return out


def scan_inbound(root: Path, atlas_id: str, *, strict: bool = True) -> tuple[dict[str, Path], list[Ref]]:
    refs: list[Ref] = []
    mesh = members(root)
    captures = RawCaptures(lambda: [Path(root), *(mroot for _, mroot in mesh)])
    for mid, mroot in mesh:
        # Restricted consumer pages still count for link validation but are never named.
        refs.extend(
            r
            for r in refs_in(mroot, mid, withhold_restricted=True, raw_captures=captures, strict=strict)
            if r.target_id == atlas_id and r.target_path
        )
    return dict(mesh), refs


def inbound(root: Path, atlas_id: str) -> list[Ref]:
    return scan_inbound(root, atlas_id)[1]


def member_root(root: Path, atlas_id: str) -> Path | None:
    for mid, mroot in members(root):
        if mid == atlas_id:
            return mroot
    return None

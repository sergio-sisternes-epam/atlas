"""Cross-store ``atlas://`` references among locally mounted mesh members."""

from __future__ import annotations

import os
import re
from dataclasses import dataclass
from pathlib import Path

import yaml

from .identity import IdentityError, parse_pointer

URI_RE = re.compile(r"atlas://[^\s)\]\"'<>`]+")
WITHHELD_PAGE = "<withheld>"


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
    except yaml.YAMLError:
        # Unparseable frontmatter cannot prove the page is public.
        return "restricted" in text[3:end].lower()
    return is_restricted(meta if isinstance(meta, dict) else None)


def members(root: Path) -> list[tuple[str, Path]]:
    """(atlas_id, root) of mounted mesh members other than ``root``."""
    root_r = Path(root).resolve()
    from .mesh_scope import MeshScopeError, STATUS_OK, discover, members as mesh_members

    try:
        mesh = discover(root_r)
    except (MeshScopeError, OSError):
        return []
    return [(m.atlas_id, m.root) for m in mesh_members(mesh) if m.status == STATUS_OK and m.root.resolve() != root_r]


def refs_in(store_root: Path, store_id: str, *, withhold_restricted: bool = False) -> list[Ref]:
    from .mesh_scope import decode_path

    out: list[Ref] = []
    base = Path(store_root)
    paths = []
    for folder, dirs, files in os.walk(base, followlinks=False):
        directory = Path(folder)
        dirs[:] = sorted(d for d in dirs if d not in (".git", ".atlas") and not (directory / d).is_symlink())
        paths.extend(directory / f for f in files if f.endswith(".md") and not (directory / f).is_symlink())
    for path in sorted(paths):
        parts = path.relative_to(base).parts
        if parts and parts[0] in (".git", ".atlas") or path.name.endswith(".raw.md"):
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        withheld = withhold_restricted and _restricted(text)
        page_rel = WITHHELD_PAGE if withheld else path.relative_to(base).as_posix()
        for m in URI_RE.finditer(text):
            raw = m.group(0).rstrip(".,;`'\"")
            try:
                ptr = parse_pointer(raw)
            except IdentityError:
                continue
            out.append(Ref(store_id, page_rel, ptr.atlas_id, decode_path(ptr.in_store), withheld))
    return out


def inbound(root: Path, atlas_id: str) -> list[Ref]:
    refs: list[Ref] = []
    for mid, mroot in members(root):
        # Restricted consumer pages still count for link validation but are never named.
        refs.extend(r for r in refs_in(mroot, mid, withhold_restricted=True) if r.target_id == atlas_id and r.target_path)
    return refs


def member_root(root: Path, atlas_id: str) -> Path | None:
    for mid, mroot in members(root):
        if mid == atlas_id:
            return mroot
    return None

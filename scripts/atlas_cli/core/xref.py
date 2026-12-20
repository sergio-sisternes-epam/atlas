"""Cross-store ``atlas://`` references among locally mounted mesh members."""

from __future__ import annotations

import re
from dataclasses import dataclass
from pathlib import Path

from .identity import IdentityError, parse_pointer
from .meshfile import MeshFileError
from .meshfile import load as load_mesh

URI_RE = re.compile(r"atlas://[^\s)\]\"'<>`]+")


@dataclass(frozen=True)
class Ref:
    store: str  # atlas_id of the referring store
    page: str  # store-relative referring page
    target_id: str
    target_path: str


def members(root: Path) -> list[tuple[str, Path]]:
    """(atlas_id, root) of mounted mesh members other than ``root``."""
    root_r = Path(root).resolve()
    project = None
    doc: dict = {}
    for d in [root_r, *root_r.parents]:
        if (d / "atlas-mesh.json").is_file():
            try:
                doc = load_mesh(d)
            except (MeshFileError, OSError):
                return []
            project = d
            break
    if project is None:
        return []
    out: list[tuple[str, Path]] = []
    for row in doc.get("stores") or []:
        if not isinstance(row, dict) or not row.get("id") or not row.get("path"):
            continue
        p = (project / str(row["path"])).resolve()
        if p == root_r or not p.is_dir():
            continue
        out.append((str(row["id"]), p))
    return out


def refs_in(store_root: Path, store_id: str) -> list[Ref]:
    out: list[Ref] = []
    base = Path(store_root)
    for path in sorted(base.rglob("*.md")):
        parts = path.relative_to(base).parts
        if parts and parts[0] in (".git", ".atlas") or path.name.endswith(".raw.md"):
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        for m in URI_RE.finditer(text):
            raw = m.group(0).rstrip(".,;`'\"")
            try:
                ptr = parse_pointer(raw)
            except IdentityError:
                continue
            out.append(Ref(store_id, path.relative_to(base).as_posix(), ptr.atlas_id, ptr.in_store))
    return out


def inbound(root: Path, atlas_id: str) -> list[Ref]:
    refs: list[Ref] = []
    for mid, mroot in members(root):
        refs.extend(r for r in refs_in(mroot, mid) if r.target_id == atlas_id and r.target_path)
    return refs


def member_root(root: Path, atlas_id: str) -> Path | None:
    for mid, mroot in members(root):
        if mid == atlas_id:
            return mroot
    return None

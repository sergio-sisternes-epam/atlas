"""Reconstruct migration lineage from Git, not today's folder contents."""

from __future__ import annotations

import json
import re
from collections.abc import Iterator
from contextlib import contextmanager
from contextvars import ContextVar
from pathlib import Path
from typing import Any

from . import gitcmd, redirects
from .paths import has_symlink_component

MIGRATION_DIR = ".atlas/jdex-migration"
_staging: ContextVar[Path | None] = ContextVar("rollback_staging", default=None)


@contextmanager
def staging_rollback(root: Path) -> Iterator[None]:
    token = _staging.set(root.resolve())
    try:
        yield
    finally:
        _staging.reset(token)


def tree(root: Path, ref: str) -> dict[str, str]:
    listing = gitcmd.git(root, "ls-tree", "-rz", ref).stdout.decode("utf-8", "surrogateescape")
    result = {}
    for row in listing.split("\0"):
        if row:
            meta, path = row.split("\t", 1)
            result[path] = meta.split()[2]
    return result


def valid_moves(moves: Any) -> bool:
    return isinstance(moves, list) and all(
        isinstance(move, dict) and not any(redirects.path_problem(move.get(k)) for k in ("from", "to"))
        for move in moves
    )


class ReusedPath(ValueError):
    pass


def reverse_files(root: Path, data: dict[str, Any], parent: str) -> dict[str, str]:
    mid = data["migration_id"]
    base = data.get("base_revision")
    tip = data.get("published_revision")
    rel = f"{MIGRATION_DIR}/{mid}.json"
    if not tip and data.get("local_only") is True:
        tip = gitcmd.out(root, "log", "-1", "--format=%H", "--diff-filter=A", parent, "--", rel)
    if not all(isinstance(v, str) and re.fullmatch("[0-9a-f]{40}|[0-9a-f]{64}", v) for v in (base, tip, parent)):
        raise ValueError("invalid migration revision")
    if (gitcmd.out(root, "rev-parse", f"{tip}^") != base
            or gitcmd.git(root, "merge-base", "--is-ancestor", tip, parent, check=False).returncode):
        raise ValueError("migration is not on the baseline-to-current lineage")
    original = json.loads(gitcmd.out(root, "show", f"{tip}:{rel}"))
    if original != {**data, "published_revision": None} or data.get("baseline_tag") != f"atlas-migration/pre-jdex-{mid}":
        raise ValueError("migration receipt differs from its original revision")
    before, after = tree(root, base), tree(root, tip)
    reverse: dict[str, str] = {}
    if not valid_moves(data.get("moves")):
        raise ValueError("invalid migration moves")
    for move in data["moves"]:
        src, dst = move["from"], move["to"]
        files = [p for p in before if p == src or p.startswith(src + "/")]
        if not files:
            raise ValueError("missing baseline source")
        for old in files:
            new = dst + old[len(src):]
            if old in after or new not in after or new in before or new in reverse:
                raise ValueError("ambiguous migration move")
            reverse[new] = old
    if reverse:
        deleted = gitcmd.git(root, "log", "--format=", "--name-only", "-z", "--no-renames", "--diff-filter=D",
                             "--full-history", "-m", "--ancestry-path", f"{tip}..{parent}").stdout
        reused = reverse.keys() & set(deleted.decode("utf-8", "surrogateescape").split("\0"))
        if reused:
            raise ReusedPath(f"{min(reused)} was deleted after migration; steward resolution required")
    return reverse


def _completed(root: Path, key: str, mid: str, rel: str) -> bool:
    rollback = json.loads((root / rel).read_bytes())
    if (not isinstance(rollback, dict) or type(rollback.get("receipt_version")) is not int
            or rollback["receipt_version"] != 1 or rollback.get("rollback_of") != mid
            or rollback.get("store_key") != key or rollback.get("published_rollback") is not True):
        return False
    if _staging.get() == root.resolve() and rollback.get("base_revision") == gitcmd.head_commit(root):
        revision = gitcmd.out(root, "write-tree")
        parent = gitcmd.out(root, "rev-parse", "HEAD")
    else:
        revision = gitcmd.out(root, "log", "-1", "--format=%H", "--", rel)
        if not revision:
            return False
        parent = gitcmd.out(root, "rev-parse", f"{revision}^")
    if rollback.get("base_revision") != parent or json.loads(gitcmd.out(root, "show", f"{revision}:{rel}")) != rollback:
        return False
    receipt = f"{MIGRATION_DIR}/{mid}.json"
    data = json.loads(gitcmd.out(root, "show", f"{parent}:{receipt}"))
    if (not isinstance(data, dict) or data.get("store_key") != key or data.get("migration_id") != mid
            or data.get("receipt_version") != 1 or has_symlink_component(root, receipt)
            or data != json.loads((root / receipt).read_bytes())):
        return False
    files = reverse_files(root, data, parent)
    if type(rollback.get("moves_reverted")) is not int or rollback["moves_reverted"] != len(files):
        return False
    prior, result = tree(root, parent), tree(root, revision)
    if files:
        red, _ = redirects._parse(gitcmd.out(root, "show", f"{revision}:{redirects.REDIRECTS_FILE}"))
        if red is None:
            return False
        restored = {e.get("from") for e in red.entries if isinstance(e, dict) and e.get("migration_id") == mid
                    and e.get("reason") == "jdex-migration" and e.get("restored_at") and isinstance(e.get("from"), str)}
        if restored != {m["from"] for m in data["moves"]}:
            return False
        reverse = redirects._map([e for e in red.active() if e.get("reason") == "migration-rollback" and e.get("migration_id") == mid])
        for src, dst in files.items():
            if src not in prior or dst in prior or dst not in result:
                return False
            if src in result:
                if not src.endswith("/index.md"):
                    return False
            elif redirects._step(reverse, src) != dst:
                return False
            if src.endswith((".raw.md", ".raw.blob")) and prior[src] != result[dst]:
                return False
    return True


def validated_rollbacks(root: Path, store_key: str) -> set[str]:
    if not store_key or has_symlink_component(root, MIGRATION_DIR):
        return set()
    valid = set()
    for path in (root / MIGRATION_DIR).glob("*.rollback.json"):
        mid = path.name.removesuffix(".rollback.json")
        if not redirects.ULID_RE.fullmatch(mid) or path.is_symlink() or not path.is_file():
            continue
        try:
            if _completed(root, store_key, mid, path.relative_to(root).as_posix()):
                valid.add(mid)
        except (gitcmd.GitError, OSError, ValueError):
            # Unverifiable evidence never cancels a regression.
            continue
    return valid

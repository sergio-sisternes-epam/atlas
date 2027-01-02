"""Legacy ``*.raw.md`` pages: ordinary pages that predate the reserved raw suffix.

Before v0.15 the suffix ``.raw.md`` was not reserved, so some stores hold
ordinary pages (``type: memory`` ...) with that name. A file is a *legacy page*
(and is treated as an ordinary page everywhere) only when ALL of these hold:

* the history is complete: the repository is not shallow and the cut-off below
  could be read (anything else fails closed: nothing is exempt);
* its path was present continuously, along the first-parent history of ``HEAD``,
  from a commit that predates the cut-off until now (a path deleted and added
  again after the cut-off is never legacy; neither is a path first added at or
  after the cut-off commit);
* no admission receipt names it (``artifact_path``, directly or through a
  redirect) and its header does not say ``type: raw``.

Cut-off. The cut-off is the oldest commit on the first-parent history of
``HEAD`` whose contract files (``SCHEMA.json``, ``CONTRACT.json`` and every
``schema.d`` overlay) carry ``capabilities.raw.enabled: true`` (anywhere in the
JSON document; an unreadable document counts as enabled). When no commit ever
enabled raw capture the whole history predates it. Ancestry decides, never
commit or author dates, so a backdated commit cannot move a file before the
cut-off. The record is append-only Git history, not editable configuration.
Later disabling, renaming the contract file between ``SCHEMA.json`` and
``CONTRACT.json``, or a side branch that enables raw (the merge into the first
parent is the cut-off) cannot move the cut-off later. Replace refs and grafts are
ignored (``--no-replace-objects`` and an empty ``GIT_GRAFT_FILE``) for every history read.

An embedded store (contract in a subfolder of a project repository) is read
through the enclosing repository: HEAD is the repository's, and contract and page
history is limited to the store's folder with store-relative paths.

A candidate absent from the working tree (deleted, renamed away) is exempt only
when its last committed version and every committed version after the cut-off
are not raw-typed, so an ordinary page converted to ``type: raw`` and deleted
still reports its history.

History events (modify, delete, relocate) of a legacy path are not raw
mutations: pre-cut-off events touch ordinary pages by definition, and a legacy
page renamed or edited after the cut-off is still an ordinary page.
"""

from __future__ import annotations

import io
import json
import os
import stat
import threading
from contextlib import contextmanager
from dataclasses import dataclass
from collections.abc import Iterable
from pathlib import Path
from typing import Any

from . import gitcmd

LEGACY_CODE = "RAW-LEGACY-PAGE"
RAW_GLOB = ":(glob)**/*.raw.md"
CONTRACT_PATHS = ("SCHEMA.json", "CONTRACT.json", "schema.d")
NO_REPLACE = "--no-replace-objects"
MAX_RECEIPT_SCAN = 1 << 20


@dataclass(frozen=True)
class Scan:
    available: bool = False
    cutoff: str | None = None
    live: frozenset[str] = frozenset()
    # (full commit, path) history events that touched only a live legacy path.
    events: frozenset[tuple[str, str]] = frozenset()
    # Commits at or after the cut-off on the first-parent history.
    post: frozenset[str] = frozenset()
    reason: str = ""


_SCANS: dict[tuple[str, str], Scan] = {}
_LEGACY: dict[tuple, frozenset[str]] = {}


def _run(root: Path, *args: str, check: bool = True):
    return gitcmd.git(root, NO_REPLACE, "-c", "core.quotepath=off", *args, check=check, env=gitcmd.NO_GRAFTS)


def _git(root: Path, *args: str) -> str:
    return _run(root, *args).stdout.decode("utf-8", "surrogateescape")


def _head(root: Path) -> str | None:
    """HEAD of the repository enclosing ``root`` (the store folder may be a subfolder of it)."""
    inside = gitcmd.git(root, "rev-parse", "--is-inside-work-tree", check=False)
    if inside.returncode != 0 or inside.stdout.strip() != b"true":
        return None
    proc = gitcmd.git(root, "rev-parse", "--verify", "-q", "HEAD", check=False)
    return proc.stdout.decode().strip() or None if proc.returncode == 0 else None


def _shallow(root: Path) -> bool:
    proc = gitcmd.git(root, "rev-parse", "--is-shallow-repository", check=False)
    if proc.returncode == 0 and proc.stdout.strip() == b"true":
        return True
    proc = gitcmd.git(root, "rev-parse", "--git-common-dir", check=False)
    if proc.returncode != 0:
        return False
    common = Path(proc.stdout.decode().strip())
    return (Path(root) / common / "shallow").exists()


def _enables_raw(node: Any) -> bool:
    if isinstance(node, dict):
        caps = node.get("capabilities")
        if isinstance(caps, dict) and isinstance(caps.get("raw"), dict) and caps["raw"].get("enabled") is True:
            return True
        return any(_enables_raw(v) for v in node.values())
    if isinstance(node, list):
        return any(_enables_raw(v) for v in node)
    return False


def _enabled_at(root: Path, commit: str) -> bool:
    names = [
        os.fsdecode(n)
        for n in _run(root, "ls-tree", "-r", "-z", "--name-only", commit, "--", *CONTRACT_PATHS)
        .stdout.split(b"\0")
        if n
    ]
    for name in names:
        if name.startswith("schema.d/") and not name.endswith(".json"):
            continue
        data = _run(root, "cat-file", "blob", f"{commit}:./{name}").stdout
        try:
            if _enables_raw(json.loads(data.decode("utf-8"))):
                return True
        except (UnicodeDecodeError, ValueError):
            return True  # fail closed: an unreadable contract may enable raw
    return False


def _cutoff(root: Path) -> str | None:
    """Oldest first-parent commit that enables raw capture, or None when none does."""
    touching = _git(
        root, "log", "--first-parent", "--full-history", "-m", "--reverse", "--format=%H", "--", *CONTRACT_PATHS
    ).split()
    for commit in touching:
        if _enabled_at(root, commit):
            return commit
    return None


def scan(root: Path) -> Scan:
    root = Path(root)
    head = _head(root)
    if head is None:
        return Scan(reason="no Git history")
    key = (str(root.resolve()), head)
    cached = _SCANS.get(key)
    if cached is not None:
        return cached
    try:
        result = _scan(root, head)
    except gitcmd.GitError as e:
        result = Scan(reason=f"cannot read Git history: {e}")
    _SCANS[key] = result
    return result


def _scan(root: Path, head: str) -> Scan:
    if _shallow(root):
        return Scan(reason="shallow history: the raw-capture cut-off cannot be established")
    cutoff = _cutoff(root)
    chain = _git(root, "rev-list", "--first-parent", head).split()
    if cutoff is not None and cutoff not in chain:
        return Scan(reason="cut-off commit is not on the first-parent history")
    post = set(chain[: chain.index(cutoff) + 1]) if cutoff is not None else set()
    log = _git(
        root, "log", "--first-parent", "--full-history", "-m", "--diff-merges=first-parent", "--reverse",
        "--format=@@%H", "--name-status", "-M100%", "--diff-filter=AMDRT", "--relative", "--", RAW_GLOB,
    )
    live: set[str] = set()
    events: set[tuple[str, str]] = set()
    commit = ""
    for line in log.splitlines():
        if line.startswith("@@"):
            commit = line[2:]
            continue
        parts = line.split("\t")
        if len(parts) < 2:
            continue
        status, path = parts[0], parts[1]
        pre = commit not in post
        if status == "A":
            if pre:
                live.add(path)
        elif status.startswith("R") and len(parts) == 3:
            if path in live:
                events.add((commit, path))
                live.discard(path)
                if pre:
                    live.add(parts[2])
            elif pre:
                live.add(parts[2])
        elif status in ("M", "T"):
            if path in live:
                events.add((commit, path))
        elif status == "D":
            if path in live:
                events.add((commit, path))
                live.discard(path)
    tree = {
        os.fsdecode(n)
        for n in _run(root, "ls-tree", "-r", "-z", "--name-only", head, "--").stdout.split(b"\0")
        if n.endswith(b".raw.md")
    }
    return Scan(True, cutoff, frozenset(live & tree), frozenset(events), frozenset(post))


def _receipt_files(root: Path) -> list[Path]:
    """Receipt files under ``.atlas/receipts``; a symlinked component is never entered."""
    from .paths import has_symlink_component

    rel = ".atlas/receipts"
    base = root / rel
    if has_symlink_component(root, rel) or not base.is_dir():
        return []
    found: list[Path] = []
    for folder, dirs, files in os.walk(base, followlinks=False):
        dirs[:] = sorted(d for d in dirs if not os.path.islink(os.path.join(folder, d)))
        found.extend(Path(folder) / n for n in files if n.endswith(".receipt.json"))
    return sorted(found)


def _receipt_named(root: Path) -> set[str]:
    from . import redirects

    named: set[str] = set()
    for path in _receipt_files(root):
        try:
            if path.is_symlink() or not path.is_file() or path.stat().st_size > MAX_RECEIPT_SCAN:
                continue
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        artifact = data.get("artifact_path") if isinstance(data, dict) else None
        if isinstance(artifact, str) and artifact:
            named.add(artifact)
            try:
                resolved = redirects.resolve_path(root, artifact)
            except Exception:  # noqa: BLE001 - an unreadable redirects file exempts nothing extra
                resolved = None
            if resolved:
                named.add(resolved)
    return named


def _unsafe(root: Path, rel: str) -> bool:
    """True for a path with a symlink component or an existing non-regular final entry."""
    from .paths import has_symlink_component

    if has_symlink_component(root, rel):
        return True
    try:
        return not stat.S_ISREG((root / rel).lstat().st_mode)
    except OSError:
        return False


def typed_raw(path: Path, schema_version: str = "1.0") -> bool:
    """True when the header classifies as raw; fails closed when it cannot be read or parsed."""
    from .frontmatter import FrontmatterError, is_raw_type, read_header

    try:
        if not stat.S_ISREG(path.lstat().st_mode):
            return True
        return is_raw_type(read_header(path, schema_version))
    except FileNotFoundError:
        return False
    except (FrontmatterError, OSError, UnicodeError, ValueError):
        return True


def _committed_typed_raw(root: Path, rel: str, sc: Scan, version: str) -> bool:
    """True when a committed version that matters for an absent candidate is raw-typed or unreadable.

    The versions are the last committed one and every one at or after the cut-off.
    """
    from .frontmatter import FrontmatterError, is_raw_type, read_header_stream

    def blob(commit: str) -> bytes | None:
        proc = _run(root, "cat-file", "blob", f"{commit}:./{rel}", check=False)
        return proc.stdout if proc.returncode == 0 else None

    try:
        touching = _git(
            root, "log", "--first-parent", "--full-history", "-m", "--diff-merges=first-parent", "--format=%H",
            "--", f":(literal){rel}",
        ).split()
        versions = []
        if touching:
            last = blob(touching[0])
            versions.append(last if last is not None else blob(f"{touching[0]}^1"))
            versions.extend(blob(c) for c in touching if c in sc.post)
        for data in versions:
            if data is not None and is_raw_type(read_header_stream(io.BytesIO(data), version)):
                return True
    except (gitcmd.GitError, FrontmatterError, OSError, UnicodeError, ValueError):
        return True
    return False


def _absent(root: Path, rel: str) -> bool:
    try:
        (root / rel).lstat()
    except FileNotFoundError:
        return True
    except OSError:
        return False
    return False


def protected(root: Path, candidates: frozenset[str] | set[str], sc: Scan | None = None) -> set[str]:
    """Candidates that are real raw evidence after all: receipt-named, typed raw or unsafe to read.

    A candidate absent from the working tree is judged by its committed versions.
    """
    from .recall_config import schema_version
    from .schema import load_schema

    root = Path(root)
    named = _receipt_named(root)
    schema, _ = load_schema(root)
    version = schema_version(schema)
    out = {p for p in candidates if p in named}
    for p in candidates:
        if p in out:
            continue
        if _unsafe(root, p):
            out.add(p)
        elif _absent(root, p):
            if sc is not None and _committed_typed_raw(root, p, sc, version):
                out.add(p)
        elif typed_raw(root / p, version):
            out.add(p)
    return out


def _signature(root: Path, live: frozenset[str] | set[str]) -> tuple:
    from .paths import has_symlink_component

    sig: list[tuple[str, int, int]] = []
    paths = [root / p for p in sorted(live)]
    paths.extend(_receipt_files(root))
    paths.append(root / ".atlas" / "redirects.yaml")
    for p in paths:
        try:
            if has_symlink_component(root, p.relative_to(root).as_posix()):
                raise OSError
            st = p.lstat()
            sig.append((str(p), st.st_mtime_ns, st.st_size))
        except OSError:
            sig.append((str(p), -1, -1))
    return tuple(sig)


def _safe_candidates(root: Path, live: frozenset[str] | set[str]) -> set[str]:
    return {rel for rel in live if not _unsafe(root, rel) and (root / rel).is_file()}


@dataclass
class Legacy:
    scan: Scan
    pages: frozenset[str] = frozenset()
    # Paths whose history events (and pending index/worktree changes) are ordinary-page edits.
    exempt_paths: frozenset[str] = frozenset()


def _excluded(root: Path, rel: str, forbidden: tuple[Path, ...]) -> bool:
    candidate = Path(os.path.abspath(root / rel))
    return any(candidate == f or candidate.is_relative_to(f) for f in forbidden)


_DISCOVERING = threading.local()


def _active_forbidden(root: Path) -> tuple[Path, ...] | None:
    """Excluded mesh member roots for the store at ``root``; None when they cannot be determined.

    Uses the same discovery as xref. Re-entry (discovery classifying pages) also
    returns None, so nothing is read and nothing is exempt.
    """
    from .xref import IncompleteScan, _mesh_roots

    if getattr(_DISCOVERING, "active", False):
        return None
    _DISCOVERING.active = True
    try:
        return tuple(Path(os.path.abspath(f)) for f in _mesh_roots(root)[1])
    except (IncompleteScan, OSError, RuntimeError, ValueError):
        return None
    finally:
        _DISCOVERING.active = False


_PINNED = threading.local()


@contextmanager
def pinned():
    """Share one legacy inventory across the lookups of one read-only operation.

    Freshness is checked once, when the scope opens, instead of per looked-up file;
    do not hold it across anything that changes pages, receipts or history.
    """
    if getattr(_PINNED, "memo", None) is not None:
        yield
        return
    _PINNED.memo = {}
    try:
        yield
    finally:
        _PINNED.memo = None


def analyse(root: Path, forbidden_roots: Iterable[Path] | None = None) -> Legacy:
    """Legacy pages present in the working tree and the paths whose history is not raw.

    Paths under ``forbidden_roots`` (excluded mesh members) are dropped before any
    filesystem access, so they are neither read nor exempt. When ``forbidden_roots``
    is None the active mesh exclusions of the store are derived; if that fails,
    nothing is read and nothing is exempt.
    """
    root = Path(root)
    memo = getattr(_PINNED, "memo", None)
    if memo is None:
        return _analyse(root, forbidden_roots)
    if forbidden_roots is not None:
        forbidden_roots = list(forbidden_roots)
    key = (str(root.resolve()), None if forbidden_roots is None else tuple(sorted(os.path.abspath(f) for f in forbidden_roots)))
    if key not in memo:
        memo[key] = _analyse(root, forbidden_roots)
    return memo[key]


def _analyse(root: Path, forbidden_roots: Iterable[Path] | None) -> Legacy:
    sc = scan(root)
    if forbidden_roots is None:
        forbidden = _active_forbidden(root)
        if forbidden is None:
            return Legacy(sc)
    else:
        forbidden = tuple(Path(os.path.abspath(f)) for f in forbidden_roots)
    touched = sc.live | {path for _, path in sc.events}
    if forbidden:
        touched = frozenset(p for p in touched if not _excluded(root, p, forbidden))
    if not sc.available or not touched:
        return Legacy(sc)
    key = (str(root.resolve()), sc.cutoff, _signature(root, touched), touched)
    exempt = _LEGACY.get(key)
    if exempt is None:
        exempt = _LEGACY[key] = frozenset(touched - protected(root, touched, sc))
    return Legacy(sc, frozenset(_safe_candidates(root, exempt & sc.live)), exempt)


def legacy_pages(root: Path, forbidden_roots: Iterable[Path] | None = None) -> frozenset[str]:
    return analyse(root, forbidden_roots).pages


def is_legacy(root: Path, rel: str) -> bool:
    return rel in legacy_pages(root)


def legacy_rel(root: Path, path: Path) -> str | None:
    """Store-relative POSIX path of ``path`` when it is a legacy page, else None."""
    try:
        rel = Path(os.path.realpath(path)).relative_to(os.path.realpath(root)).as_posix()
    except ValueError:
        return None
    return rel if rel in legacy_pages(root) else None


def finding_message(root: Path) -> str:
    cutoff = analyse(root).scan.cutoff
    where = f"before raw capture was first enabled (commit {cutoff[:10]})" if cutoff else "and raw capture was never enabled in committed history"
    return (
        f"legacy page: this file predates the reserved .raw.md suffix ({where}), has no admission receipt and is "
        "treated as an ordinary page, not raw evidence; rename it to the .memory.md suffix (git mv or atlas mv) and update references"
    )

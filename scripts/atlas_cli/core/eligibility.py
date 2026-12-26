"""Recall eligibility: one function decides which pages any recall backend may read.

``compute`` is the single source of truth (cli-contracts 1.5). ``atlas compile``
writes the manifest to ``<project>/.atlas/indexes/eligibility/<atlas_id>/eligibility.json``
(derived, never committed); every recall backend (fts5, tgrep, scan, nanograph)
filters its candidates through :func:`allowed_paths` before ranking or opening
document bodies. Raw envelopes/payloads and staging are never eligible.
The stat-keyed page cache may exclude unchanged raw files, but is never
authority to admit a page. Admission always requires a bounded header read.
"""

from __future__ import annotations

import datetime as dt
import hashlib
import json
import os
import tempfile
import time
from pathlib import Path
from typing import Any

from . import gitcmd
from .capabilities import RULES_VERSION, effective, file_digest
from .frontmatter import FrontmatterError, is_raw_type, read_header
from .raw import iter_raw_files
from .recall_config import schema_version
from .schema import find_contract_path, load_schema, staging_dir_name

EXIT_STATES = frozenset({"terminated", "deprecated", "superseded"})
MANIFEST_VERSION = 1
PAGE_CACHE_VERSION = 2
PAGE_CACHE_NAME = "page-cache.json"
# Entries touched this close to computation time are not cached (racy-git rule):
# a same-tick rewrite could otherwise keep an unchanged freshness key.
RACY_WINDOW_NS = 2_000_000_000


class EligibilityError(RuntimeError):
    pass


def _is_exit(meta: dict[str, Any]) -> bool:
    for key in ("kva", "status"):
        if str(meta.get(key) or "").strip().lower() in EXIT_STATES:
            return True
    return False


def _historical_prefixes(root: Path, schema: dict[str, Any] | None) -> tuple[list[str], str | None]:
    """Closed-ID folders (registry) when JDex is enabled. Raises on an unreadable registry."""
    if not effective(schema)["jdex"]["enabled"]:
        return [], None
    from .jdex import closed_folders, load_registry, registry_path, registry_rel
    from .paths import raw_alias

    path = registry_path(root, registry_rel(schema))
    if path.is_file() and (raw_alias(root, path) or is_raw_type(read_header(path, schema_version(schema)))):
        raise EligibilityError("JDex registry cannot be raw evidence")
    reg, err = load_registry(root, schema)
    if reg is None:
        raise EligibilityError(f"JDex registry unreadable: {err}")
    return closed_folders(root, reg), file_digest(path)


def _freshness_key(path: Path) -> list[int]:
    st = path.stat()
    return [st.st_dev, st.st_ino, st.st_size, st.st_mtime_ns, st.st_ctime_ns]


def _cache_header(schema: dict[str, Any] | None, version: str) -> dict[str, Any]:
    return {
        "version": PAGE_CACHE_VERSION,
        "rules_version": RULES_VERSION,
        "frontmatter_version": version,
        "atlas_id": str((schema or {}).get("atlas_id") or ""),
    }


def _cache_path(root: Path) -> Path:
    return manifest_path(root).with_name(PAGE_CACHE_NAME)


def _load_page_cache(root: Path, header: dict[str, Any]) -> dict[str, Any]:
    try:
        path = _cache_path(root)
        if path.is_symlink():
            return {}
        data = json.loads(path.read_text(encoding="utf-8"))
    except Exception:  # noqa: BLE001 - an absent or unreadable cache only costs a re-read
        return {}
    if not isinstance(data, dict) or data.get("header") != header or not isinstance(data.get("entries"), dict):
        return {}
    return data["entries"]


def _save_page_cache(root: Path, header: dict[str, Any], entries: dict[str, Any]) -> None:
    try:
        path = _cache_path(root)
        path.parent.mkdir(parents=True, exist_ok=True)
        fd, name = tempfile.mkstemp(prefix=".page-cache-", suffix=".tmp", dir=path.parent)
        tmp = Path(name)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as stream:
                json.dump({"header": header, "entries": entries}, stream, sort_keys=True, separators=(",", ":"))
            tmp.replace(path)
        finally:
            tmp.unlink(missing_ok=True)
    except Exception:  # noqa: BLE001 - the cache is an optimisation; recall must not fail on it
        return


def _classify(path: Path, version: str) -> str:
    meta = read_header(path, version)
    if is_raw_type(meta):
        return "raw"
    if _is_exit(meta):
        return "exit"
    return "page"


def compute(
    root: Path,
    schema: dict[str, Any] | None,
    policy_digest: str | None = None,
    *,
    cache: bool = False,
    save_cache: bool = False,
    omitted: list[dict[str, str]] | None = None,
    preview_paths: set[str] | None = None,
) -> dict[str, Any]:
    """Fresh eligibility. Only compile persists the negative cache. ``omitted``
    is supplied exclusively for an explicitly requested partial projection."""
    from .jdex import is_archive_path
    from .paths import rel
    from .projection import eligible_paths

    root = Path(root)
    try:
        closed, registry_digest = _historical_prefixes(root, schema)
        paths = eligible_paths(root, schema, preview_paths=preview_paths)
        envelopes, payloads = iter_raw_files(root, check_type=False)
    except OSError as e:
        raise EligibilityError(str(e)) from e
    version = schema_version(schema) if schema else "1.0"
    staging = staging_dir_name(schema)
    staging_dir = root / staging
    root_resolved = root.resolve()
    staging_resolved = staging_dir.resolve()
    staging_count = 0
    if not staging_dir.is_symlink() and staging_dir.is_dir():
        staging_count = sum(1 for p in staging_dir.rglob("*") if not p.is_symlink() and p.is_file())
    default: list[str] = []
    historical: list[str] = []
    exits: list[dict[str, Any]] = []
    counts = {"raw": len(envelopes) + len(payloads), "staging": staging_count, "closed_id": 0, "archive": 0, "exits": 0, "log": 0}
    def historical_path(path: str) -> bool:
        return any(path == c or path.startswith(c + "/") for c in closed) or is_archive_path(path)

    historical_ids = {
        rel(root, path)
        for path in paths
        if historical_path(path.relative_to(root).as_posix()) or historical_path(rel(root, path))
    }
    seen_paths: set[str] = set()
    header = _cache_header(schema, version)
    cached = _load_page_cache(root, header) if cache else {}
    entries: dict[str, Any] = {}
    racy_after = time.time_ns() - RACY_WINDOW_NS
    for path in paths:
        r = rel(root, path)
        if r in seen_paths:
            continue
        seen_paths.add(r)
        try:
            target = path.resolve()
        except (OSError, RuntimeError):
            continue
        if not target.is_relative_to(root_resolved):
            continue
        if target.is_relative_to(staging_resolved):
            continue
        if r.endswith(".raw.md"):
            continue
        if path.name == "log.md":
            counts["log"] += 1
            continue
        is_hist = r in historical_ids
        if any(r == c or r.startswith(c + "/") for c in closed):
            counts["closed_id"] += 1
        elif is_archive_path(r):
            counts["archive"] += 1
        elif is_hist:
            counts["archive"] += 1
        try:
            key = _freshness_key(path) if cache else None
        except OSError:
            key = None
        hit = cached.get(r) if key is not None else None
        if isinstance(hit, dict) and hit.get("key") == key and hit.get("class") == "raw":
            kind = "raw"
        else:
            try:
                kind = _classify(path, version)
            except (FrontmatterError, OSError) as e:
                if omitted is None:
                    raise EligibilityError(f"cannot classify {r}") from e
                omitted.append({"path": r, "reason": "unclassified frontmatter"})
                continue
        if kind == "raw" and key is not None and max(key[3], key[4]) < racy_after:
            entries[r] = {"key": key, "class": kind}
        if kind == "raw":
            counts["raw"] += 1
            continue
        if kind == "exit":
            counts["exits"] += 1
            exits.append({"path": r, "historical": is_hist})
            continue
        (historical if is_hist else default).append(r)
    if cache and save_cache and entries != cached:
        _save_page_cache(root, header, entries)
    contract_path, _ = find_contract_path(root)
    manifest = {
        "version": MANIFEST_VERSION,
        "atlas_id": _atlas_id(root, schema),
        "store_revision": gitcmd.head_tree(root),
        "contract_digest": file_digest(contract_path) if contract_path else None,
        "policy_digest": policy_digest,
        "registry_digest": registry_digest,
        "rules_version": RULES_VERSION,
        "generated_at": dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "default": sorted(default),
        "historical_extra": sorted(historical),
        "exits_extra": sorted(exits, key=lambda e: e["path"]),
        "excluded_counts": counts,
    }
    manifest["digest"] = digest(manifest)
    return manifest


def digest(manifest: dict[str, Any]) -> str:
    body = {k: v for k, v in manifest.items() if k not in ("generated_at", "digest")}
    return "sha256:" + hashlib.sha256(json.dumps(body, sort_keys=True, separators=(",", ":")).encode("utf-8")).hexdigest()


def allowed_paths(manifest: dict[str, Any], include_archived: bool = False, include_exits: bool = True) -> tuple[set[str], set[str]]:
    """(allowed, historical) path sets. Exit pages stay subject to each engine's exit filter."""
    allowed = set(manifest["default"])
    historical: set[str] = set()
    if include_archived:
        historical = set(manifest["historical_extra"])
        allowed |= historical
    if include_exits:
        for e in manifest.get("exits_extra") or []:
            if e.get("historical") and not include_archived:
                continue
            allowed.add(e["path"])
            if e.get("historical"):
                historical.add(e["path"])
    return allowed, historical


def _atlas_id(root: Path, schema: dict[str, Any] | None) -> str:
    from . import index_location

    return str((schema or {}).get("atlas_id") or index_location.resolve(root).atlas_id)


def manifest_path(root: Path) -> Path:
    from . import index_location

    schema, error = load_schema(root)
    if error:
        raise EligibilityError(error)
    base = index_location.external_project_root(root) / index_location.INDEXES_REL
    for guarded in (base.parent, base):
        if guarded.is_symlink():
            raise index_location.IndexLocationError(f"{guarded} must not be a symlink")
    path = base / "eligibility" / index_location.safe_id_path(_atlas_id(root, schema)) / "eligibility.json"
    index_location.reject_symlink_escape(base, path)
    return path


def guard_publication(root: Path) -> None:
    from . import ignore_guard, index_location

    path = manifest_path(root)
    project = index_location.external_project_root(root)
    if project != index_location.resolve(root).project_root:
        guard = ignore_guard.guard_project_indexes(project)
        if guard.status == ignore_guard.FAILED:
            raise EligibilityError("cannot keep eligibility manifest out of Git")
    if project.is_dir() and gitcmd.out(project, "ls-files", "--", str(path.parent), check=False):
        raise EligibilityError("eligibility index directory is tracked by Git")


def write(root: Path, manifest: dict[str, Any]) -> Path:
    path = manifest_path(root)
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, name = tempfile.mkstemp(prefix=".eligibility-", suffix=".tmp", dir=path.parent)
    tmp = Path(name)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            stream.write(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n")
        tmp.replace(path)
    finally:
        tmp.unlink(missing_ok=True)
    return path


def read(root: Path) -> dict[str, Any] | None:
    try:
        path = manifest_path(root)
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, ValueError, Exception):  # noqa: BLE001 - absent/invalid manifest is "none"
        return None
    return data if isinstance(data, dict) and data.get("version") == MANIFEST_VERSION else None


def for_recall(
    root: Path, schema: dict[str, Any] | None, fleet_policy: str | None = None,
    *, omitted: list[dict[str, str]] | None = None, preview_paths: set[str] | None = None,
) -> tuple[dict[str, Any], str]:
    """Eligibility for one recall: the compile manifest when it is bound to the
    current revision and its lists equal a fresh computation, else the fresh
    computation. Raises EligibilityError (recall exits 2, never unfiltered)."""
    from . import index_location
    from .fleet_policy import PolicyError, load_state

    try:
        state = load_state(
            str((schema or {}).get("atlas_id") or ""), fleet_policy,
            index_location.resolve(root).project_root, dt.datetime.now(dt.timezone.utc),
            write_cache=False,
        )
        policy_digest = state.digest
    except (PolicyError, OSError, index_location.IndexLocationError):
        # Policy availability is not a prerequisite for offline retrieval.
        policy_digest = None
    fresh = compute(root, schema, policy_digest, cache=True, omitted=omitted, preview_paths=preview_paths)
    stored = read(root)
    if (
        stored is not None
        and not omitted
        and stored.get("digest") == fresh["digest"] == digest(stored)
    ):
        return stored, "manifest"
    return fresh, "computed"

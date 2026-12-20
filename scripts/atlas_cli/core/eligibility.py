"""Recall eligibility: one function decides which pages any recall backend may read.

``compute`` is the single source of truth (cli-contracts 1.5). ``atlas compile``
writes the manifest to ``<project>/.atlas/indexes/eligibility/<atlas_id>/eligibility.json``
(derived, never committed); every recall backend (fts5, tgrep, scan, nanograph)
filters its candidates through :func:`allowed_paths` before ranking or opening
document bodies. Raw envelopes/payloads and staging are never eligible.
Per-page frontmatter classification is cached beside the manifest
(``page-cache.json``) under a stat freshness key, so unchanged pages are not
re-read on every recall.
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
from .frontmatter import (
    MAX_FRONTMATTER_BYTES,
    FrontmatterError,
    read_page,
    split_fm,
    split_fm_v2,
)
from .raw import iter_raw_files
from .recall_config import schema_version
from .schema import find_contract_path, staging_dir_name

EXIT_STATES = frozenset({"terminated", "deprecated", "superseded"})
MANIFEST_VERSION = 1
PAGE_CACHE_VERSION = 1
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
    from .jdex import closed_folders, load_registry

    reg, err = load_registry(root, schema)
    if reg is None:
        raise EligibilityError(f"JDex registry unreadable: {err}")
    return closed_folders(root, reg), file_digest(Path(root) / effective(schema)["jdex"]["registry"])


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
    """'raw', 'exit' or 'page' from the page frontmatter (the expensive step)."""
    try:
        meta, _ = read_page(path, version)
    except (FrontmatterError, OSError):
        meta = {}
    if isinstance(meta, dict) and str(meta.get("type") or "").strip().lower() == "raw":
        return "raw"
    if isinstance(meta, dict) and _is_exit(meta):
        return "exit"
    return "page"


def _cached_page_is_raw(path: Path, version: str) -> bool | None:
    """Recheck a cached page's bounded frontmatter without reading its body."""
    try:
        with path.open("rb") as stream:
            first = stream.readline(MAX_FRONTMATTER_BYTES + 5)
            if first.rstrip(b"\r\n") != b"---":
                if first.startswith(b"---"):
                    return None
                return False
            data = bytearray(first)
            while len(data) <= MAX_FRONTMATTER_BYTES:
                line = stream.readline(MAX_FRONTMATTER_BYTES + 5 - len(data))
                if not line:
                    return False
                data.extend(line)
                if line.rstrip(b"\r\n") == b"---":
                    text = data.decode("utf-8", errors="replace")
                    meta, _ = split_fm_v2(text) if str(version).strip() == "2.0" else split_fm(text)
                    return isinstance(meta, dict) and str(meta.get("type") or "").strip().lower() == "raw"
    except (FrontmatterError, OSError):
        return None
    return None


def compute(
    root: Path,
    schema: dict[str, Any] | None,
    policy_digest: str | None = None,
    *,
    cache: bool = False,
    save_cache: bool = False,
) -> dict[str, Any]:
    """Fresh eligibility. With ``cache``, per-page frontmatter classification is
    reused when the file's freshness key (device, inode, size, mtime_ns,
    ctime_ns) is unchanged; path-based raw/staging/log/historical exclusion is
    always re-evaluated, so a cache entry can never make such a path eligible.
    ``save_cache`` (compile) persists the refreshed entries; recall only reads."""
    from .jdex import is_archive_path
    from .paths import rel
    from .projection import eligible_paths

    root = Path(root)
    # Archive folders are JDex semantics: a store that has not opted in keeps 0.14.x recall.
    jdex_on = effective(schema)["jdex"]["enabled"]
    try:
        closed, registry_digest = _historical_prefixes(root, schema)
        paths = eligible_paths(root, schema)
        envelopes, payloads = iter_raw_files(root)
    except OSError as e:
        raise EligibilityError(str(e)) from e
    version = schema_version(schema) if schema else "1.0"
    staging = staging_dir_name(schema)
    staging_dir = root / staging
    root_resolved = root.resolve()
    staging_resolved = staging_dir.resolve()
    staging_count = sum(1 for p in staging_dir.rglob("*") if p.is_file()) if staging_dir.is_dir() else 0
    default: list[str] = []
    historical: list[str] = []
    exits: list[dict[str, Any]] = []
    counts = {"raw": len(envelopes) + len(payloads), "staging": staging_count, "closed_id": 0, "archive": 0, "exits": 0, "log": 0}
    header = _cache_header(schema, version)
    cached = _load_page_cache(root, header) if cache else {}
    entries: dict[str, Any] = {}
    racy_after = time.time_ns() - RACY_WINDOW_NS
    for path in paths:
        r = rel(root, path)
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
        is_hist = False
        if any(r == c or r.startswith(c + "/") for c in closed):
            counts["closed_id"] += 1
            is_hist = True
        elif jdex_on and is_archive_path(r):
            counts["archive"] += 1
            is_hist = True
        try:
            key = _freshness_key(path) if cache else None
        except OSError:
            key = None
        hit = cached.get(r) if key is not None else None
        if isinstance(hit, dict) and hit.get("key") == key and hit.get("class") in ("raw", "exit", "page"):
            kind = hit["class"]
            if kind == "page":
                raw_type = _cached_page_is_raw(path, version)
                if raw_type is None:
                    kind = _classify(path, version)
                elif raw_type:
                    kind = "raw"
        else:
            kind = _classify(path, version)
        if key is not None and max(key[3], key[4]) < racy_after:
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
        "atlas_id": str((schema or {}).get("atlas_id") or ""),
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


def manifest_path(root: Path) -> Path:
    from . import index_location

    loc = index_location.resolve(root)
    base = loc.project_root / index_location.INDEXES_REL
    for guarded in (base.parent, base):
        if guarded.is_symlink():
            raise index_location.IndexLocationError(f"{guarded} must not be a symlink")
    path = base / "eligibility" / index_location.safe_id_path(loc.atlas_id) / "eligibility.json"
    index_location.reject_symlink_escape(base, path)
    return path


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


def for_recall(root: Path, schema: dict[str, Any] | None) -> tuple[dict[str, Any], str]:
    """Eligibility for one recall: the compile manifest when it is bound to the
    current revision and its lists equal a fresh computation, else the fresh
    computation. Raises EligibilityError (recall exits 2, never unfiltered)."""
    fresh = compute(root, schema, cache=True)
    stored = read(root)
    if (
        stored is not None
        and stored.get("store_revision") == fresh["store_revision"]
        and stored.get("contract_digest") == fresh["contract_digest"]
        and stored.get("registry_digest") == fresh["registry_digest"]
        and stored.get("rules_version") == fresh["rules_version"]
        and stored.get("default") == fresh["default"]
        and stored.get("historical_extra") == fresh["historical_extra"]
        and stored.get("exits_extra") == fresh["exits_extra"]
    ):
        return stored, "manifest"
    return fresh, "computed"


def is_active(root: Path, schema: dict[str, Any] | None, manifest: dict[str, Any] | None = None) -> bool:
    """True when contract 0.14.0 surfaces apply to this store.

    A 0.13.0 store with no capabilities block, no raw files, no redirects file
    and no fleet-policy binding keeps byte-identical 0.14.x outputs (AC01/B01).
    """
    from .capabilities import has_capabilities
    from .fleet_policy import resolve_binding
    from .redirects import REDIRECTS_FILE

    if has_capabilities(schema) or (Path(root) / REDIRECTS_FILE).is_file():
        return True
    if manifest is not None:
        if (manifest.get("excluded_counts") or {}).get("raw") or manifest.get("historical_extra"):
            return True
    else:
        envelopes, payloads = iter_raw_files(Path(root))
        if envelopes or payloads:
            return True
    try:
        return resolve_binding(None) is not None
    except Exception:  # noqa: BLE001 - an unreadable binding is itself a policy signal
        return True

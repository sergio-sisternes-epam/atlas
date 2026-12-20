"""Recall eligibility: one function decides which pages any recall backend may read.

``compute`` is the single source of truth (cli-contracts 1.5). ``atlas compile``
writes the manifest to ``<project>/.atlas/indexes/eligibility/<atlas_id>/eligibility.json``
(derived, never committed); every recall backend (fts5, tgrep, scan, nanograph)
filters its candidates through :func:`allowed_paths` before ranking or opening
document bodies. Raw envelopes/payloads and staging are never eligible.
"""

from __future__ import annotations

import datetime as dt
import hashlib
import json
import os
import tempfile
from pathlib import Path
from typing import Any

from . import gitcmd
from .capabilities import RULES_VERSION, effective, file_digest
from .frontmatter import FrontmatterError, read_page
from .raw import iter_raw_files
from .recall_config import schema_version
from .schema import find_contract_path, staging_dir_name

EXIT_STATES = frozenset({"terminated", "deprecated", "superseded"})
MANIFEST_VERSION = 1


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


def compute(root: Path, schema: dict[str, Any] | None, policy_digest: str | None = None) -> dict[str, Any]:
    from .jdex import is_archive_path
    from .projection import eligible_paths
    from .paths import rel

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
    staging_count = sum(1 for p in staging_dir.rglob("*") if p.is_file()) if staging_dir.is_dir() else 0
    default: list[str] = []
    historical: list[str] = []
    exits: list[dict[str, Any]] = []
    counts = {"raw": len(envelopes) + len(payloads), "staging": staging_count, "closed_id": 0, "archive": 0, "exits": 0, "log": 0}
    for path in paths:
        r = rel(root, path)
        if path.resolve().is_relative_to(staging_dir.resolve()):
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
            meta, _ = read_page(path, version)
        except (FrontmatterError, OSError):
            meta = {}
        if isinstance(meta, dict) and str(meta.get("type") or "").strip().lower() == "raw":
            counts["raw"] += 1
            continue
        if isinstance(meta, dict) and _is_exit(meta):
            counts["exits"] += 1
            exits.append({"path": r, "historical": is_hist})
            continue
        (historical if is_hist else default).append(r)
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
    fresh = compute(root, schema)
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

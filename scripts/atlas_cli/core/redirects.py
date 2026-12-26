"""``.atlas/redirects.yaml``: append-only historical address map (contract ``redirects``)."""

from __future__ import annotations

import re
import unicodedata
from dataclasses import dataclass
from datetime import date
from pathlib import Path
from typing import Any

import yaml

from . import gitcmd
from .capabilities import finding
from .paths import has_symlink_component

REDIRECTS_FILE = ".atlas/redirects.yaml"
REASONS = ("archived", "jdex-migration", "renamed", "restored", "migration-rollback")
MAX_HOPS = 8
DATE_RE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
ULID_RE = re.compile(r"^[0-9A-HJKMNP-TV-Z]{26}$")
INBOX_SEGMENT = re.compile(r"^(?:[A-Z][0-9]{2}\.)?[0-9]{2}\.01(?:\s|$)")


class RedirectError(ValueError):
    pass


@dataclass
class Redirects:
    version: int
    entries: list[dict[str, Any]]

    def active(self) -> list[dict[str, Any]]:
        return [e for e in self.entries if isinstance(e, dict) and not e.get("restored_at")]


def is_inbox_path(path: str) -> bool:
    return any(INBOX_SEGMENT.match(seg) for seg in path.split("/"))


def path_problem(value: Any) -> str | None:
    if not isinstance(value, str) or not value:
        return "must be a non-empty string"
    if unicodedata.normalize("NFC", value) != value:
        return "must be Unicode NFC"
    if value.startswith("/") or re.match(r"^[A-Za-z]:", value):
        return "must not be absolute"
    if value.startswith("./"):
        return "must not start with ./"
    if "\\" in value:
        return "must use POSIX separators"
    if ".." in value.split("/"):
        return "must not contain .."
    if value.endswith("/") or "//" in value:
        return "must not contain empty segments"
    return None


def load(root: Path) -> tuple[Redirects | None, str | None]:
    if has_symlink_component(Path(root), REDIRECTS_FILE):
        return None, f"{REDIRECTS_FILE} crosses a symlink"
    path = Path(root) / REDIRECTS_FILE
    if not path.is_file():
        return None, None
    try:
        return _parse(path.read_text(encoding="utf-8"))
    except (UnicodeDecodeError, OSError) as e:
        return None, f"unparseable redirects file: {str(e).splitlines()[0]}"


def _parse(text: str) -> tuple[Redirects | None, str | None]:
    try:
        data = yaml.safe_load(text)
    except yaml.YAMLError as e:
        return None, f"unparseable redirects file: {str(e).splitlines()[0]}"
    if data is None:
        data = {"version": 1, "entries": []}
    if not isinstance(data, dict) or data.get("version") != 1 or not isinstance(data.get("entries", []), list):
        return None, "redirects file must be {version: 1, entries: [...]}"
    entries = data.get("entries") or []
    for e in entries:
        if isinstance(e, dict):
            for k in ("moved_at", "restored_at"):
                if isinstance(e.get(k), date):
                    e[k] = e[k].isoformat()
    return Redirects(1, entries), None


def dump(red: Redirects) -> str:
    order = ("from", "to", "moved_at", "reason", "migration_id", "moved_by", "restored_at")
    rows = []
    for e in red.entries:
        rows.append({k: e[k] for k in order if k in e} | {k: v for k, v in e.items() if k not in order})
    return "# Atlas redirects (append-only). Managed by atlas mv / atlas jdex migrate.\n" + yaml.safe_dump(
        {"version": 1, "entries": rows}, sort_keys=False, allow_unicode=True, default_flow_style=False
    )


def save(root: Path, red: Redirects) -> None:
    if has_symlink_component(Path(root), REDIRECTS_FILE):
        raise RedirectError(f"{REDIRECTS_FILE} crosses a symlink")
    path = Path(root) / REDIRECTS_FILE
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(dump(red), encoding="utf-8")


def _map(entries: list[dict[str, Any]]) -> dict[str, str]:
    return {str(e["from"]): str(e["to"]) for e in entries if isinstance(e, dict) and "from" in e and "to" in e}


def _step(mapping: dict[str, str], path: str) -> str | None:
    if path in mapping:
        return mapping[path]
    best = None
    for src in mapping:
        if path.startswith(src + "/") and (best is None or len(src) > len(best)):
            best = src
    if best is None:
        return None
    return mapping[best] + path[len(best) :]


def _safe_path(root: Path, path: str) -> bool:
    return not path_problem(path) and not has_symlink_component(Path(root), path)


def resolve(red: Redirects, root: Path, path: str, max_hops: int = MAX_HOPS, live_first: bool = True) -> tuple[str | None, int]:
    """Resolve a historical address: live path wins, else follow active entries.

    Returns (path or None, hops). Raises RedirectError on a cycle or a chain
    longer than ``max_hops``.
    """
    if not _safe_path(root, path):
        return None, 0
    if live_first and (Path(root) / path).exists():
        return path, 0
    mapping = _map(red.active())
    seen = {path}
    cur = path
    for hop in range(1, max_hops + 1):
        nxt = _step(mapping, cur)
        if nxt is None:
            return None, hop - 1
        if not _safe_path(root, nxt):
            return None, hop
        if nxt in seen:
            raise RedirectError(f"redirect cycle at {nxt}")
        seen.add(nxt)
        cur = nxt
        if (Path(root) / cur).exists():
            return cur, hop
    raise RedirectError(f"redirect chain longer than {max_hops} hops")


def resolve_path(root: Path, path: str) -> str | None:
    red, err = load(root)
    if red is None or err:
        return path if _safe_path(root, path) and (Path(root) / path).exists() else None
    try:
        return resolve(red, root, path)[0]
    except RedirectError:
        return None


def validate(root: Path, store_key: str | None = None) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """(critical, warnings) REDIRECT-* findings for the store's redirects file."""
    red, err = load(root)
    critical: list[dict[str, Any]] = []
    warnings: list[dict[str, Any]] = []
    if err:
        critical.append(finding("REDIRECT-MALFORMED", "critical", REDIRECTS_FILE, err, store_key))
        return critical, warnings
    if gitcmd.head_commit(root):
        revisions = gitcmd.out(root, "log", "--format=%H", "--", REDIRECTS_FILE).splitlines()
        for rev in revisions:
            previous, _ = _parse(gitcmd.out(root, "show", f"{rev}:{REDIRECTS_FILE}", check=False))
            if previous is None:
                continue
            for i, old in enumerate(previous.entries):
                current = red.entries[i] if red and i < len(red.entries) else None
                if isinstance(old, dict) and (not isinstance(current, dict) or any(
                    old.get(k) != current.get(k) for k in ("from", "moved_at", "reason", "migration_id")
                )):
                    critical.append(finding("REDIRECT-MALFORMED", "critical", REDIRECTS_FILE,
                                            f"committed redirect entries[{i}] was removed or changed", store_key))
                    break
            if critical:
                break
    if red is None:
        return critical, warnings

    def crit(code: str, msg: str) -> None:
        critical.append(finding(code, "critical", REDIRECTS_FILE, msg, store_key))

    active_from: set[str] = set()
    for i, e in enumerate(red.entries):
        if not isinstance(e, dict):
            crit("REDIRECT-MALFORMED", f"entries[{i}] must be a mapping")
            continue
        missing = [k for k in ("from", "to", "moved_at", "reason") if k not in e]
        if missing:
            crit("REDIRECT-MALFORMED", f"entries[{i}] missing {', '.join(missing)}")
            continue
        for key in ("from", "to"):
            why = path_problem(e[key])
            if why:
                code = "REDIRECT-ESCAPE" if why in ("must not be absolute", "must not contain ..") else "REDIRECT-MALFORMED"
                crit(code, f"entries[{i}].{key} {why}")
        if not (isinstance(e["moved_at"], str) and DATE_RE.match(e["moved_at"])):
            crit("REDIRECT-MALFORMED", f"entries[{i}].moved_at must be YYYY-MM-DD")
        if e["reason"] not in REASONS:
            crit("REDIRECT-MALFORMED", f"entries[{i}].reason must be one of {', '.join(REASONS)}")
        if e["reason"] in ("jdex-migration", "migration-rollback") and not ULID_RE.match(str(e.get("migration_id") or "")):
            crit("REDIRECT-MALFORMED", f"entries[{i}].migration_id (ULID) is required for reason {e['reason']}")
        if e.get("restored_at") is not None and not (isinstance(e["restored_at"], str) and DATE_RE.match(e["restored_at"])):
            crit("REDIRECT-MALFORMED", f"entries[{i}].restored_at must be YYYY-MM-DD")
        if e.get("restored_at"):
            continue
        src = str(e["from"])
        if src in active_from:
            crit("REDIRECT-MALFORMED", f"entries[{i}].from {src} appears more than once without restored_at")
        active_from.add(src)
    if critical:
        return critical, warnings
    root = Path(root)
    mapping = _map(red.active())
    for src, dst in mapping.items():
        if (root / src).exists():
            crit("REDIRECT-ADDRESS-REUSE", f"historical address {src} is reused by a live artifact")
        try:
            final, hops = resolve(red, root, src, live_first=False)
        except RedirectError as e:
            # A cycle, or a chain that never terminates within MAX_HOPS, cannot resolve.
            crit("REDIRECT-CYCLE", f"{src}: {e}")
            continue
        if final is None:
            crit("REDIRECT-DANGLING", f"{src} -> {dst} does not resolve to a live path")
            continue
        if hops > 1:
            warnings.append(
                finding("REDIRECT-CHAIN", "warning", REDIRECTS_FILE, f"{src} needs {hops} hops (flatten on next move)", store_key, blocking=False)
            )
    return critical, warnings


def append(
    red: Redirects | None,
    src: str,
    dst: str,
    moved_at: str,
    reason: str,
    **extra: Any,
) -> tuple[Redirects, int]:
    """Append ``src -> dst`` and flatten earlier entries that pointed at ``src`` (or inside it)."""
    red = red or Redirects(1, [])
    flattened = 0
    for e in red.active():
        to = str(e.get("to") or "")
        if to == src or to.startswith(src + "/"):
            e["to"] = dst + to[len(src) :]
            flattened += 1
    entry: dict[str, Any] = {"from": src, "to": dst, "moved_at": moved_at, "reason": reason}
    entry.update({k: v for k, v in extra.items() if v is not None})
    red.entries.append(entry)
    return red, flattened

"""JDex v0.1.1 overlay: registry reader, Atlas listing adapter and checker bridge.

JDex rules R1-R11 are consumed, never redefined. Compliance and migration
require a deployment-pinned v0.1.1 checker; no auto-discovery or fallback.
"""

from __future__ import annotations

import datetime as dt
import json
import os
import re
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import yaml

from . import gitcmd
from .capabilities import effective, finding
from .deployment import trusted_command
from .paths import has_symlink_component, join_under

JDEX_PROFILE = "0.1.1"
RESERVED_TOP = frozenset(
    {"CONTRACT.json", "atlas-mesh.json", "index.md", "log.md", ".gitattributes", ".gitignore"}
)
RESERVED_DIRS = frozenset({"staging", "schema.d", "tasks", "templates", ".atlas"})
CAT_RE = re.compile(r"^([0-9]{2})(?:\s+(.*))?$")
ID_RE = re.compile(r"^([0-9]{2})\.([0-9]{2})(?:\s+(.*))?$")
SYS_RE = re.compile(r"^([A-Z][0-9]{2})(?:\s+(.*))?$")
DATED_RE = re.compile(r"^([0-9]{4})(?:-([0-9]{2}))?(?:-([0-9]{2}))?(?:\s.*)?$")
ZEROS = (".00", ".01", ".02", ".03", ".04", ".05", ".09")
ZERO_NAMES = {".00": "Management", ".01": "Inbox", ".02": "Tasks", ".03": "Templates", ".04": "Links", ".05": "AI", ".09": "Archive"}
ARCHIVE_SEGMENT = re.compile(r"^(?:[A-Z][0-9]{2}\.)?[0-9]{2}\.09(?:\s|$)")
INBOX_SEGMENT = re.compile(r"^(?:[A-Z][0-9]{2}\.)?[0-9]{2}\.01(?:\s|$)")


class JdexError(ValueError):
    pass


@dataclass
class JdexId:
    sys: str | None
    ac: str
    id: str
    name: str
    status: str = "open"
    closed: str | None = None
    legacy: bool = False


@dataclass
class Category:
    sys: str | None
    ac: str
    name: str
    zeros: list[str] = field(default_factory=list)
    ids: list[JdexId] = field(default_factory=list)


@dataclass
class Registry:
    store: str
    inbox_stale_days: int
    systems: list[dict[str, Any]]
    categories: list[Category]
    raw: dict[str, Any]

    def ids(self) -> list[JdexId]:
        return [i for c in self.categories for i in c.ids]

    def find(self, ref: str) -> JdexId | None:
        for i in self.ids():
            if i.id == ref or (i.sys and f"{i.sys}.{i.id}" == ref):
                return i
        return None

    def category(self, ac: str, sys_code: str | None = None) -> Category | None:
        for c in self.categories:
            if c.ac == ac and (sys_code is None or c.sys == sys_code):
                return c
        return None


def extract_index_block(text: str) -> tuple[str, int]:
    """First ```yaml block under a ``## Index`` heading: (yaml text, first line number)."""
    lines = text.splitlines()
    in_index = False
    for i, line in enumerate(lines):
        if re.match(r"^##\s+Index\s*$", line):
            in_index = True
            continue
        if in_index and re.match(r"^##\s", line):
            break
        if in_index and re.match(r"^```yaml\s*$", line.strip()):
            body: list[str] = []
            for j in range(i + 1, len(lines)):
                if lines[j].strip().startswith("```"):
                    return "\n".join(body) + "\n", i + 2
                body.append(lines[j])
            raise JdexError("unterminated yaml block under ## Index")
    raise JdexError("no ```yaml block under a '## Index' heading")


def _bool(v: Any) -> bool:
    return str(v).strip().lower() == "true"


def parse_registry_text(text: str) -> Registry:
    block, _ = extract_index_block(text)
    if "\t" in "".join(line[: len(line) - len(line.lstrip())] for line in block.splitlines()):
        raise JdexError("tabs in indentation are not allowed")
    try:
        data = yaml.load(block, Loader=yaml.BaseLoader)  # noqa: S506 - BaseLoader: scalars stay strings
    except yaml.YAMLError as e:
        raise JdexError(f"registry YAML parse error: {str(e).splitlines()[0]}") from e
    if not isinstance(data, dict):
        raise JdexError("registry index must be a mapping")
    if str(data.get("jdex")) != "1":
        raise JdexError("'jdex' must be 1")
    systems = data.get("systems")
    if not isinstance(systems, list) or not systems:
        raise JdexError("'systems' is required and must be a non-empty list")
    try:
        days = int(data.get("inbox_stale_days", 7))
    except (TypeError, ValueError) as e:
        raise JdexError("'inbox_stale_days' must be an integer") from e
    cats: list[Category] = []
    for s in systems:
        if not isinstance(s, dict):
            raise JdexError("a system must be a mapping")
        code = s.get("sys")
        if code is not None and (not isinstance(code, str) or not re.fullmatch(r"[A-Z][0-9]{2}", code)):
            raise JdexError("system 'sys' must be an uppercase letter followed by two digits")
        categories = s.get("categories", [])
        if not isinstance(categories, list):
            raise JdexError("system categories must be a list")
        for c in categories:
            if not isinstance(c, dict) or "ac" not in c:
                raise JdexError("a category must be a mapping with 'ac'")
            zeros = c.get("zeros", [])
            ids = c.get("ids", [])
            if not isinstance(zeros, list):
                raise JdexError("category zeros must be a list")
            if not isinstance(ids, list):
                raise JdexError("category ids must be a list")
            cat = Category(code, str(c["ac"]), str(c.get("name") or ""), [str(z) for z in zeros])
            for e in ids:
                if not isinstance(e, dict) or "id" not in e:
                    raise JdexError("an id entry must be a mapping with 'id'")
                cat.ids.append(
                    JdexId(
                        code,
                        cat.ac,
                        str(e["id"]),
                        str(e.get("name") or ""),
                        str(e.get("status") or "open"),
                        str(e["closed"]) if e.get("closed") else None,
                        _bool(e.get("legacy", "false")),
                    )
                )
            cats.append(cat)
    return Registry(str(data.get("store") or ""), days, systems, cats, data)


def registry_rel(schema: dict[str, Any] | None) -> str:
    return str(effective(schema)["jdex"]["registry"])


def registry_path(root: Path, rel: str) -> Path:
    path = join_under(root, rel)
    if path is None or path == root or has_symlink_component(root, rel):
        raise JdexError(f"JDex registry {rel} must be a non-symlink path inside the store")
    return path


def load_registry(root: Path, schema: dict[str, Any] | None) -> tuple[Registry | None, str | None]:
    rel = registry_rel(schema)
    try:
        path = registry_path(Path(root), rel)
        if not path.is_file():
            return None, f"JDex registry {rel} is missing"
        return parse_registry_text(path.read_text(encoding="utf-8")), None
    except (JdexError, OSError, UnicodeDecodeError) as e:
        return None, str(e)


def _top_dirs(root: Path) -> list[str]:
    try:
        return sorted(
            d for d in os.listdir(root)
            if d not in RESERVED_DIRS and not has_symlink_component(root, d) and (root / d).is_dir()
        )
    except OSError:
        return []


def system_root(root: Path, reg: Registry, sys_code: str | None) -> str | None:
    if sys_code is None:
        return ""
    if not re.fullmatch(r"[A-Z][0-9]{2}", sys_code):
        return None
    for d in _top_dirs(root):
        m = SYS_RE.match(d)
        if m and m.group(1) == sys_code:
            return d
    return None if has_symlink_component(root, sys_code) else sys_code


def category_folder(root: Path, reg: Registry, cat: Category) -> str | None:
    base = system_root(root, reg, cat.sys)
    if base is None:
        return None
    where = Path(root) / base if base else Path(root)
    try:
        names = sorted(os.listdir(where))
    except OSError:
        return None
    for d in names:
        m = CAT_RE.match(d)
        rel = f"{base}/{d}" if base else d
        if m and m.group(1) == cat.ac and not has_symlink_component(root, rel) and (where / d).is_dir():
            return rel
    return None


def id_folder(root: Path, reg: Registry, ident: JdexId) -> str | None:
    return next(iter(id_folders(root, reg, ident)), None)


def id_folders(root: Path, reg: Registry, ident: JdexId) -> list[str]:
    """All store folders matching an ID; registries can contain legacy duplicates."""
    cat = path_category(reg, ident.ac, ident.sys)
    if cat is None:
        return []
    cfolder = category_folder(root, reg, cat)
    if cfolder is None:
        return []
    try:
        names = sorted(os.listdir(Path(root) / cfolder))
    except OSError:
        return []
    out = []
    for d in names:
        m = ID_RE.match(d)
        rel = f"{cfolder}/{d}"
        if m and f"{m.group(1)}.{m.group(2)}" == ident.id and not has_symlink_component(root, rel) and (root / rel).is_dir():
            out.append(rel)
    return out


def expected_id_folder(reg: Registry, ident: JdexId, root: Path | None = None) -> str:
    """Folder an ID should live in (existing folders win when ``root`` is given)."""
    if root is not None:
        found = id_folder(root, reg, ident)
        if found:
            return found
    cat = path_category(reg, ident.ac, ident.sys)
    cname = f"{cat.ac} {cat.name}" if cat else ident.ac
    if root is not None and cat is not None:
        cfolder = category_folder(root, reg, cat)
        if cfolder:
            return f"{cfolder}/{ident.id} {ident.name}"
    base = ident.sys or ""
    if base and root is not None:
        base = system_root(root, reg, ident.sys) or base
    return "/".join(p for p in (base, cname, f"{ident.id} {ident.name}") if p)


def closed_folders(root: Path, reg: Registry) -> list[str]:
    out: list[str] = []
    for ident in reg.ids():
        if ident.status == "closed":
            out.extend(id_folders(root, reg, ident))
    return out


def is_archive_path(path: str) -> bool:
    return any(ARCHIVE_SEGMENT.match(seg) for seg in path.split("/")[:-1] or [path])


def is_inbox_path(path: str) -> bool:
    return any(INBOX_SEGMENT.match(seg) for seg in path.split("/"))


def path_system(reg: Registry, path: str) -> str | None:
    first = path.lstrip("/").split("/", 1)[0]
    match = SYS_RE.match(first)
    if match:
        return match.group(1)
    return None


def path_category(reg: Registry, ac: str, sys_code: str | None) -> Category | None:
    return next((cat for cat in reg.categories if cat.ac == ac and cat.sys == sys_code), None)


def path_id(reg: Registry, ref: str, sys_code: str | None) -> JdexId | None:
    return next((ident for ident in reg.ids() if ident.id == ref and ident.sys == sys_code), None)


def placement_problem(root: Path, reg: Registry, dst: str, is_dir: bool = False) -> str | None:
    """R1-R11 placement for an ``atlas mv`` destination (None when valid)."""
    parts = dst.split("/")
    folders = parts if is_dir else parts[:-1]
    sys_code = path_system(reg, dst)
    # Locate the ID or zero folder segment.
    for i, seg in enumerate(folders):
        m = ID_RE.match(seg)
        if not m:
            continue
        nn = m.group(2)
        ref = f"{m.group(1)}.{nn}"
        if nn in ("06", "07", "08"):
            return f"{seg}: .06-.08 are never used (R4)"
        if f".{nn}" in ZEROS and ref != "00.00":
            cat = path_category(reg, m.group(1), sys_code)
            if cat is None or f".{nn}" not in cat.zeros:
                return f"{seg}: zero {ref} is not declared in the JDex (R4)"
        elif path_id(reg, ref, sys_code) is None:
            return f"{seg}: ID {ref} is not registered in the JDex"
        ident = path_id(reg, ref, sys_code)
        inner = folders[i + 1 :]
        if ident is not None and ident.legacy:
            return None
        if f".{nn}" == ".09":
            # Archive: one YYYY level then the originating-ID-prefixed item.
            if len(inner) > 1:
                return f"{dst}: archive allows one YYYY level (R5)"
            if inner and not re.match(r"^[0-9]{4}$", inner[0]):
                return f"{dst}: archive subfolder must be YYYY"
            return None
        if len(inner) > 1:
            return f"{dst}: more than one dated level inside {seg} (R5)"
        if inner and not DATED_RE.match(inner[0]):
            return f"{dst}: subfolder inside an ID must be date-prefixed (R5)"
        return None
    return f"{dst}: destination is not inside a registered JDex ID folder"


# ---------------------------------------------------------------- listing adapter


def _modified(root: Path, rel: str) -> str:
    if is_inbox_path(rel):
        try:
            iso = gitcmd.out(root, "log", "-1", "--format=%cI", "--", rel)
            if iso:
                t = dt.datetime.fromisoformat(iso.replace("Z", "+00:00")).astimezone(dt.timezone.utc)
                return t.strftime("%Y-%m-%dT%H:%M:%SZ")
        except (gitcmd.GitError, ValueError):
            pass
    t = dt.datetime.fromtimestamp((Path(root) / rel).stat().st_mtime, tz=dt.timezone.utc)
    return t.strftime("%Y-%m-%dT%H:%M:%SZ")


def listing(root: Path, *, registry: str | None = None) -> list[dict[str, str]]:
    """Build JDex files and their parent folders exclusively from the Git index."""
    root = Path(root)
    tracked = set(gitcmd.tracked_files(root))
    if not tracked or (registry and registry not in tracked):
        raise JdexError("JDex requires a Git-tracked store and registry")
    rows: list[dict[str, str]] = []
    folders: set[Path] = set()
    for rel in sorted(tracked):
        path = Path(rel)
        if rel in RESERVED_TOP or path.parts[0] in RESERVED_DIRS:
            continue
        if has_symlink_component(root, rel) or not (root / rel).is_file():
            raise JdexError(f"tracked JDex input is missing or not a regular file: {rel}")
        folders.update(p for p in path.parents if p != Path("."))
        rows.append({"path": "/" + rel, "kind": "file", "name": path.name, "modified": _modified(root, rel)})
    for folder in folders:
        rows.append({"path": "/" + folder.as_posix(), "kind": "folder", "name": folder.name})
    return sorted(rows, key=lambda r: r["path"])


# ---------------------------------------------------------------- checker bridge


def find_checker(root: Path) -> Path:
    try:
        return trusted_command(root, "jdex_checker", "ATLAS_JDEX_CHECKER")
    except (OSError, ValueError) as e:
        raise JdexError(f"JDex v{JDEX_PROFILE} checker unavailable: {e}") from e


def _run_checker(checker: Path, args: list[str]) -> tuple[int, dict[str, Any]]:
    command = args[0]
    try:
        proc = subprocess.run([sys.executable, "-I", str(checker), *args], check=False, capture_output=True, text=True, timeout=120)
        lines = proc.stdout.strip().splitlines()
        payload = json.loads(lines[-1]) if lines else None
    except (OSError, subprocess.TimeoutExpired, UnicodeDecodeError, json.JSONDecodeError):
        return 2, {"error": f"{command} checker could not run or returned invalid JSON"}
    key = "stale" if command == "inbox-age" else "findings"
    rows = payload.get(key) if isinstance(payload, dict) else None
    if proc.returncode not in (0, 1) or not isinstance(rows, list) or (proc.returncode == 1 and not rows):
        return 2, {"error": f"{command} checker returned exit {proc.returncode} without a valid {key} result"}
    for row in rows:
        if not isinstance(row, dict):
            return 2, {"error": f"{command} checker returned a malformed {key} row"}
        valid = isinstance(row.get("path"), str) and bool(row["path"]) if key == "stale" else (
            isinstance(row.get("code"), str) and bool(row["code"])
            and row.get("severity") in ("error", "warning", "warn", "info")
            and isinstance(row.get("message"), str)
            and (row.get("path") is None or isinstance(row["path"], str))
        )
        if not valid:
            return 2, {"error": f"{command} checker returned a malformed {key} row"}
    if key == "findings" and any(row["severity"] == "error" for row in rows):
        return 1, payload
    return proc.returncode, payload


def _map_jd(rows: list[dict[str, Any]], store_key: str | None, default_path: str) -> list[dict[str, Any]]:
    out = []
    for r in rows:
        code = str(r.get("code") or "JD000")
        sev = "critical" if r.get("severity") == "error" else "warning"
        path = str(r.get("path") or default_path).lstrip("/") or default_path
        out.append(
            finding(
                "JDEX-RULE",
                sev,
                path,
                f"{code}: {r.get('message') or ''}".strip(),
                store_key,
                blocking=(sev == "critical"),
                jd_code=code,
            )
        )
    return out


def run_rules(
    root: Path,
    schema: dict[str, Any],
    *,
    now: dt.datetime,
    store_key: str | None = None,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    """Run check-index, check-tree --mode live and inbox-age; map to JDEX-RULE."""
    root = Path(root)
    caps = effective(schema)["jdex"]
    reg_rel = str(caps["registry"])
    days = int(caps.get("inbox_stale_days") or 7)
    info: dict[str, Any] = {"enabled": True, "registry": reg_rel, "checker": None, "ids": 0, "closed_ids": 0, "inbox_stale": 0}
    reg, reg_err = load_registry(root, schema)
    if reg is None:
        info["checker"] = "none"
        return [finding("JDEX-RULE", "critical", reg_rel, f"JD018: {reg_err}", store_key, jd_code="JD018")], info
    reg_path = root / reg_rel
    now_s = now.astimezone(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    info["ids"] = len(reg.ids())
    info["closed_ids"] = sum(1 for i in reg.ids() if i.status == "closed")
    try:
        checker = find_checker(root)
        rows = listing(root, registry=reg_rel)
    except (JdexError, gitcmd.GitError, OSError) as e:
        info["checker"] = "none"
        return [finding("JDEX-RULE", "critical", reg_rel, f"JD018: {e}", store_key, jd_code="JD018")], info
    findings: list[dict[str, Any]] = []
    info["checker"] = checker.name

    def unstaged(e: OSError) -> tuple[list[dict[str, Any]], dict[str, Any]]:
        # Nothing can be checked without the listing: fail closed.
        msg = f"JD018: cannot stage the checker listing: {e.strerror or e}"
        return [finding("JDEX-RULE", "critical", reg_rel, msg, store_key, jd_code="JD018")], info

    try:
        staged = tempfile.TemporaryDirectory(prefix="atlas-jdex-")
    except OSError as e:
        return unstaged(e)
    with staged as tmp:
        lst = Path(tmp) / "listing.jsonl"
        try:
            lst.write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
        except OSError as e:
            return unstaged(e)
        for args in (
            ["check-index", str(reg_path)],
            ["check-tree", str(lst), "--jdex", str(reg_path), "--mode", "live", "--now", now_s],
            ["inbox-age", str(lst), "--jdex", str(reg_path), "--days", str(days), "--now", now_s],
        ):
            code, payload = _run_checker(checker, args)
            if code == 2:
                findings.append(finding("JDEX-RULE", "critical", reg_rel, f"JD018: {payload.get('error')}", store_key, jd_code="JD018"))
                break
            if args[0] != "inbox-age":
                findings += _map_jd(payload["findings"], store_key, reg_rel)
                if args[0] == "check-index" and any(f["blocking"] for f in findings):
                    break
                continue
            info["inbox_stale"] = len(payload["stale"])
            # check-tree can also report JD013; emit it once per path.
            seen = {f["path"] for f in findings if f.get("jd_code") == "JD013"}
            for item in payload["stale"]:
                path = item["path"].lstrip("/")
                if path not in seen:
                    findings.append(finding("JDEX-RULE", "warning", path, f"JD013: inbox item older than {days} days", store_key, blocking=False, jd_code="JD013"))
                    seen.add(path)
    return findings, info


# Synthetic checker fixture helpers only. Never use them to certify a store.
def inbox_age(rows: list[dict[str, str]], days: int, now: dt.datetime) -> list[str]:
    stale = []
    for r in rows:
        if r["kind"] != "file" or not any(INBOX_SEGMENT.match(p) for p in r["path"].split("/")[1:-1]):
            continue
        try:
            t = dt.datetime.fromisoformat(r["modified"].replace("Z", "+00:00"))
        except (KeyError, ValueError):
            continue
        if (now - t).total_seconds() / 86400.0 > days:
            stale.append(r["path"].lstrip("/"))
    return stale


def builtin_check(root: Path, reg: Registry, rows: list[dict[str, str]], reg_rel: str, store_key: str | None) -> list[dict[str, Any]]:
    """Subset of jdex check-index / check-tree --mode live with the same JD codes."""
    out: list[dict[str, Any]] = []

    def add(code: str, sev: str, path: str, msg: str) -> None:
        out.append(finding("JDEX-RULE", "critical" if sev == "error" else "warning", path, f"{code}: {msg}", store_key, blocking=sev == "error", jd_code=code))

    seen_ids: set[tuple[str | None, str]] = set()
    for cat in reg.categories:
        if not re.match(r"^[0-9]{2}$", cat.ac):
            add("JD002", "error", reg_rel, f"category '{cat.ac}' must be 00 or 01..99")
        for z in cat.zeros:
            if z not in ZEROS:
                add("JD006", "error", reg_rel, f"zero '{z}' is not allowed")
        for ident in cat.ids:
            m = re.match(r"^([0-9]{2})\.([0-9]{2})$", ident.id)
            if not m or m.group(1) != cat.ac:
                add("JD004", "error", reg_rel, f"id '{ident.id}' does not belong to category {cat.ac}")
            elif ident.id != "00.00" and int(m.group(2)) < 10:
                add("JD004", "error", reg_rel, f"id '{ident.id}' is a zero slot")
            if (ident.sys, ident.id) in seen_ids:
                add("JD004", "error", reg_rel, f"id '{ident.id}' is listed twice")
            seen_ids.add((ident.sys, ident.id))
            if ident.status not in ("open", "closed"):
                add("JD018", "error", reg_rel, f"id '{ident.id}' status must be open or closed")
            if ident.status == "closed" and not (ident.closed and re.match(r"^\d{4}-\d{2}-\d{2}$", ident.closed)):
                add("JD012", "error", reg_rel, f"closed id '{ident.id}' needs a valid closed date")
    if reg.find("00.00") is None:
        add("JD016", "error", reg_rel, "no category 00 with id 00.00")
    if any(f["severity"] == "critical" for f in out):
        return out
    for ident in reg.ids():
        if id_folder(root, reg, ident) is None:
            add("JD009A", "error", expected_id_folder(reg, ident), f"id {ident.id} has no folder")
    folders = [r["path"].lstrip("/") for r in rows if r["kind"] == "folder"]
    for f in folders:
        parts = f.split("/")
        sys_code = path_system(reg, f)
        leaf = parts[-1]
        m = ID_RE.match(leaf)
        if m:
            nn = m.group(2)
            ref = f"{m.group(1)}.{nn}"
            if nn in ("06", "07", "08"):
                add("JD006", "error", f, f"a .{nn} folder exists (.06-.08 are never used)")
            elif f".{nn}" in ZEROS and ref != "00.00":
                cat = path_category(reg, m.group(1), sys_code)
                if cat is None or f".{nn}" not in cat.zeros:
                    add("JD009E", "error", f, f"zero folder {ref} is not declared in the JDex")
            elif path_id(reg, ref, sys_code) is None:
                add("JD009B", "error", f, f"id folder {ref} has no JDex entry")
        # Dated-level rule inside open, non-legacy IDs.
        for i, seg in enumerate(parts):
            mm = ID_RE.match(seg)
            if not mm:
                continue
            ref = f"{mm.group(1)}.{mm.group(2)}"
            ident = path_id(reg, ref, sys_code)
            if ident is None or ident.legacy or f".{mm.group(2)}" in ZEROS:
                break
            inner = parts[i + 1 :]
            if len(inner) >= 1 and not DATED_RE.match(inner[0]):
                add("JD008", "error", f, "subfolder inside an id must start with YYYY, YYYY-MM or YYYY-MM-DD")
            elif len(inner) >= 2:
                add("JD008", "error", f, "folder sits two or more levels below the id folder")
            break
    return out

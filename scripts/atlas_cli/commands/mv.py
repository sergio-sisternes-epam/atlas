"""``atlas mv``: transactional, redirect-preserving moves (cli-contracts section 4).

One local commit carries the moves (raw files as identical blobs), every local
reference rewrite and the ``.atlas/redirects.yaml`` append. Any failure after
staging restores the working tree and index to the base revision.

Exit codes: 0 moved / clean plan; 2 usage; 3 refused; 4 aborted after staging
(compile failed); 5 lock busy or dirty working tree.
"""

from __future__ import annotations

import contextlib
import datetime as dt
import io
import json
import posixpath
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable

import yaml

from ..core import fleet_policy as policy, gitcmd, markdown_links, provenance, raw, redirects, xref
from ..core.capabilities import effective
from ..core.frontmatter import WIKILINK, legacy_entries
from ..core.paths import has_symlink_component, raw_alias, store_raw_captures, store_root
from ..core.recall_config import schema_version
from ..core.schema import load_schema, staging_dir_name

RESERVED = frozenset({"CONTRACT.json", "SCHEMA.json", "index.md", "log.md", "atlas-mesh.json", ".gitattributes", ".gitignore"})
RESERVED_DIRS = frozenset({".git", ".atlas", "staging", "schema.d", "tasks", "templates", ".atlas-index", "mesh"})
IGNORED_DIRTY = (".atlas/indexes/", ".atlas/policy/", ".atlas-upgrade.lock", ".atlas-index/")
PLAIN_PATH_RE = re.compile(r"^[A-Za-z0-9_][A-Za-z0-9_./+@~-]*(?: [A-Za-z0-9_./+@~-]+)*$")
FENCE_RE = re.compile(r"^ {0,3}(`{3,}|~{3,})")


class MvError(Exception):
    def __init__(self, code: int, msg: str, finding: str | None = None) -> None:
        super().__init__(msg)
        self.exit_code = code
        self.finding = finding


@dataclass
class Plan:
    base_revision: str | None
    moves: list[dict[str, Any]] = field(default_factory=list)
    rewrites: dict[str, str] = field(default_factory=dict)  # new page path -> new text
    rewrite_counts: dict[str, int] = field(default_factory=dict)
    redirects_flattened: int = 0
    unresolved: list[dict[str, Any]] = field(default_factory=list)
    mapping: dict[str, str] = field(default_factory=dict)


def _norm(p: str) -> str:
    v = p.strip().replace("\\", "/")
    while v.startswith("./"):
        v = v[2:]
    return v.rstrip("/")


def _today(now: str | None) -> str:
    if now:
        from ..core.fleet_policy import parse_now

        return parse_now(now).date().isoformat()
    return dt.datetime.now(dt.timezone.utc).date().isoformat()


def _check_path(root: Path, p: str, label: str, staging_dir: str = "staging") -> None:
    prob = redirects.path_problem(p)
    if prob:
        raise MvError(3, f"{label} {p!r} {prob}", "REDIRECT-ESCAPE")
    top = p.split("/", 1)[0]
    if (p in RESERVED or top in RESERVED_DIRS
            or p == staging_dir or p.startswith(staging_dir.rstrip("/") + "/")):
        raise MvError(3, f"{label} {p} is a reserved Atlas path")
    cur = root
    for seg in p.split("/"):
        cur = cur / seg
        if cur.is_symlink():
            raise MvError(3, f"{label} {p} crosses a symlink", "REDIRECT-ESCAPE")
    try:
        (root / p).resolve().relative_to(root.resolve())
    except ValueError as e:
        raise MvError(3, f"{label} {p} escapes the store", "REDIRECT-ESCAPE") from e


def _store_files(root: Path) -> list[str]:
    files = gitcmd.tracked_files(root)
    return sorted(f for f in files if has_symlink_component(root, f) or (root / f).is_file())


def _payload_owners(root: Path, files: list[str]) -> dict[str, list[str]]:
    owners: dict[str, list[str]] = {}
    for f in files:
        if not f.endswith(".raw.md"):
            continue
        try:
            env = raw.read_envelope(root, f)
        except OSError:
            continue
        for value in (env.meta.get("payload"), (env.meta.get("extraction") or {}).get("payload") if isinstance(env.meta.get("extraction"), dict) else None):
            rel = raw._payload_rel(f, value)
            if rel:
                owners.setdefault(rel, []).append(f)
    return owners


def _mapper(mapping: dict[str, str], src: str, dst: str):
    def mapf(path: str) -> str:
        if path in mapping:
            return mapping[path]
        if path == src or path.startswith(src + "/"):
            return dst + path[len(src) :]
        return path

    return mapf


def _path_scalars(
    frontmatter: str, version: str = "2.0"
) -> list[tuple[yaml.ScalarNode, int, int]]:
    """Scalar ``path`` values in any mapping, whatever the YAML presentation style."""
    try:
        root = yaml.compose(frontmatter, Loader=yaml.SafeLoader)
    except yaml.YAMLError:
        if version == "2.0":
            return []
        source_lines = frontmatter.splitlines(keepends=True)
        groups = legacy_entries(frontmatter)
        found: list[tuple[yaml.ScalarNode, int, int]] = []
        line_index = 0
        source_offset = 0
        for group in groups:
            lines = source_lines[line_index : line_index + len(group)]
            line_index += len(group)
            chunk = "".join(lines)
            try:
                entry_root = yaml.compose(chunk, Loader=yaml.SafeLoader)
            except yaml.YAMLError:
                source_offset += sum(len(line) for line in lines)
                continue
            line_offsets = [0]
            for line in lines:
                line_offsets.append(line_offsets[-1] + len(line))

            def source_index(mark: yaml.Mark) -> int:
                line_start = line_offsets[min(mark.line, len(lines))]
                return source_offset + line_start + mark.column

            found.extend(_collect_path_scalars(entry_root, source_index))
            source_offset += sum(len(line) for line in lines)
        return found
    return _collect_path_scalars(root, lambda mark: mark.index)


def _collect_path_scalars(
    root: yaml.Node | None, source_index: Callable[[yaml.Mark], int]
) -> list[tuple[yaml.ScalarNode, int, int]]:
    found: list[tuple[yaml.ScalarNode, int, int]] = []
    seen: set[int] = set()
    stack = [root] if root is not None else []
    while stack:
        node = stack.pop()
        if id(node) in seen:
            continue
        seen.add(id(node))
        if isinstance(node, yaml.MappingNode):
            for key, value in node.value:
                if isinstance(key, yaml.ScalarNode) and key.value == "path" and isinstance(value, yaml.ScalarNode) and value.tag == "tag:yaml.org,2002:str":
                    found.append((value, source_index(value.start_mark), source_index(value.end_mark)))
                stack.append(value)
        elif isinstance(node, yaml.SequenceNode):
            stack.extend(node.value)
    return found


def _yaml_scalar(value: str, style: str | None, original: str) -> str:
    """Render ``value`` in the original scalar style when that is safe."""
    if style == "'":
        return "'" + value.replace("'", "''") + "'"
    if style is None and PLAIN_PATH_RE.match(value) and yaml.safe_load(value) == value:
        return value
    rendered = json.dumps(value, ensure_ascii=False)
    return rendered + original[len(original.rstrip()) :] if style in ("|", ">") else rendered


def _mask_code_spans(text: str) -> str:
    """Return same-length Markdown with fenced and inline code hidden."""
    masked = list(text)
    if text.startswith("---"):
        end = text.find("\n---", 3)
        if end >= 0:
            for i in range(end + 4):
                if masked[i] not in "\r\n":
                    masked[i] = " "
    fence: str | None = None
    offset = 0
    for line in text.splitlines(keepends=True):
        marker = FENCE_RE.match(line)
        if fence is not None or marker:
            for i in range(offset, offset + len(line)):
                if masked[i] not in "\r\n":
                    masked[i] = " "
            if marker:
                run = marker.group(1)
                if fence is None:
                    fence = run
                elif run[0] == fence[0] and len(run) >= len(fence) and not line[marker.end():].strip():
                    fence = None
        offset += len(line)

    i = 0
    while i < len(masked):
        if masked[i] != "`" or (i and text[i - 1] == "\\"):
            i += 1
            continue
        end = i + 1
        while end < len(masked) and masked[end] == "`":
            end += 1
        run = end - i
        search = end
        close = None
        while search < len(masked):
            found = text.find("`", search)
            if found < 0:
                break
            stop = found + 1
            while stop < len(masked) and text[stop] == "`":
                stop += 1
            if stop - found == run:
                close = stop
                break
            search = stop
        if close is None:
            i = end
            continue
        for j in range(i, close):
            if masked[j] not in "\r\n":
                masked[j] = " "
        i = close
    return "".join(masked)


def _rewrite_text(
    text: str,
    old_page: str,
    new_page: str,
    mapf,
    files: set[str],
    version: str = "2.0",
) -> tuple[str, int]:
    """Rewrite Markdown links, wikilinks and ``relates_to`` paths in one non-raw page."""
    count = 0
    old_dir = posixpath.dirname(old_page)
    new_dir = posixpath.dirname(new_page)

    def resolve_rel(target: str, base_dir: str) -> str:
        return posixpath.normpath(posixpath.join(base_dir, target)) if base_dir else posixpath.normpath(target)

    def relink(target: str) -> str | None:
        if re.match(r"^[a-zA-Z][a-zA-Z0-9+.-]*:", target) or target.startswith(("#", "//")):
            return None
        path, fragment = markdown_links.split_local_destination(target)
        if not path or "\0" in path:
            return None
        trailing = "/" if path.endswith("/") else ""
        if path.startswith("/"):
            old_target = posixpath.normpath(path.lstrip("/"))
            if old_target == ".." or old_target.startswith("../"):
                return None
            new_target = mapf(old_target)
            if new_target == old_target:
                return None
            return markdown_links.encode_local_path("/" + new_target + trailing) + fragment
        old_target = resolve_rel(path, old_dir)
        root_target = posixpath.normpath(path)
        exists = lambda p: p in files or any(f.startswith(p.rstrip("/") + "/") for f in files)
        if not exists(old_target) and exists(root_target):
            old_target = root_target
        if old_target.startswith(".."):
            return None
        new_target = mapf(old_target)
        if new_target == old_target and old_dir == new_dir:
            return None
        out = markdown_links.encode_local_path(posixpath.relpath(new_target, new_dir or ".") + trailing) + fragment
        return out if out != target else None

    def rewrite_rel(value: str) -> str | None:
        path, hashmark, frag = value.partition("#")
        norm = _norm(path.strip())
        if not norm:
            return None
        replacement = None
        if norm in files or mapf(norm) != norm:
            # Store-relative (the 0.14.x relates_to convention).
            replacement = mapf(norm)
        else:
            pr = resolve_rel(norm, old_dir)
            if mapf(pr) != pr or (old_dir != new_dir and pr in files):
                replacement = posixpath.relpath(mapf(pr), new_dir or ".")
        if replacement is None:
            return None
        replacement += hashmark + frag
        return replacement if replacement != value else None

    if text.startswith("---\n"):
        end = text.find("\n---", 3)
        if end > 0:
            fm = text[4 : end + 1]
            edits = []
            for node, start, stop in _path_scalars(fm, version):
                replacement = rewrite_rel(node.value)
                if replacement is not None:
                    span = fm[start:stop]
                    edits.append((start, stop, _yaml_scalar(replacement, node.style, span)))
            for start, stop, value in sorted(edits, reverse=True):
                fm = fm[:start] + value + fm[stop:]
                count += 1
            text = "---\n" + fm + text[end + 1 :]

    visible = _mask_code_spans(text)
    edits: list[tuple[int, int, str]] = []
    for start, end, dest in markdown_links.inline_destinations(visible):
        new = relink(markdown_links.decode_reference_destination(dest))
        if new is not None:
            count += 1
            edits.append((start, end, markdown_links.encode_reference_destination(new, angled=dest.startswith("<"))))
    for start, end, dest in markdown_links.reference_destinations(visible):
        new = relink(markdown_links.decode_reference_destination(dest))
        if new is not None:
            replacement = markdown_links.encode_reference_destination(new, angled=dest.startswith("<"))
            edits.append((start, end, replacement))
            count += 1
    for match in WIKILINK.finditer(visible):
        start, end = match.span(1)
        dest = match[1]
        if dest != text[start:end]:
            continue
        if new := relink(dest.strip()):
            leading = len(dest) - len(dest.lstrip())
            edits.append((start + leading, start + len(dest.rstrip()), new))
            count += 1
    for start, end, replacement in sorted(edits, reverse=True):
        text = text[:start] + replacement + text[end:]
    return text, count


def plan_move(
    root: Path,
    schema: dict[str, Any],
    src: str,
    dst: str,
    *,
    restore: bool,
    reason: str,
    moved_at: str,
    restore_reason: str = "restored",
    extra: dict[str, Any] | None = None,
    check_placement: bool = True,
    mesh_root: Path | None = None,
) -> tuple[Plan, redirects.Redirects]:
    base = gitcmd.head_commit(root)
    plan = Plan(base_revision=base)
    staging_dir = staging_dir_name(schema)
    _check_path(root, src, "<src>", staging_dir)
    _check_path(root, dst, "<dst>", staging_dir)
    if src == dst or dst.startswith(src + "/"):
        raise MvError(3, "<dst> must differ from <src> and must not be inside it")
    if not (root / src).exists():
        raise MvError(3, f"<src> {src} does not exist")
    if (root / dst).exists():
        raise MvError(3, f"<dst> {dst} already exists")
    red, err = redirects.load(root)
    if err:
        raise MvError(3, err, "REDIRECT-MALFORMED")
    red = red or redirects.Redirects(1, [])
    lineage = [e for e in red.active() if str(e.get("from")) == dst]
    covering = [e for e in red.active() if dst.startswith(str(e.get("from")) + "/")]
    if lineage or covering:
        entry = (lineage or covering)[0]
        if not (restore and lineage and str(entry.get("to")) == src):
            raise MvError(3, f"<dst> {dst} is an unrestored redirect address (address reuse); use --restore to return it", "REDIRECT-ADDRESS-REUSE")
    elif restore:
        raise MvError(3, f"--restore needs an active redirect {dst} -> {src}")
    is_dir = (root / src).is_dir()
    caps = effective(schema)
    if caps["jdex"]["enabled"] and check_placement:
        from ..core import jdex

        reg, rerr = jdex.load_registry(root, schema)
        if reg is None:
            raise MvError(3, f"JDex registry unreadable: {rerr}", "JDEX-RULE")
        prob = jdex.placement_problem(root, reg, dst, is_dir=is_dir)
        if prob:
            raise MvError(3, f"JDex placement: {prob}", "JDEX-RULE")
    files = _store_files(root)
    if is_dir:
        moved = [f for f in files if f.startswith(src + "/")]
        if not moved:
            raise MvError(3, f"<src> folder {src} has no tracked files")
    else:
        if src not in files:
            raise MvError(3, f"<src> {src} is not tracked; commit it first")
        moved = [src]
    mapping = {f: dst + f[len(src) :] for f in moved}
    for f in moved:
        _check_path(root, f, "<src>", staging_dir)
    safe_files = [f for f in files if not has_symlink_component(root, f)]
    captures = store_raw_captures(root)
    pages = [
        f for f in safe_files
        if f.endswith(".md") and not raw.is_raw_path(f, root) and not raw_alias(root, root / f, captures)
    ]
    # Exclusive raw payloads travel with their envelope (same-folder rule).
    owners = _payload_owners(root, safe_files)
    for f in moved:
        new_folder = posixpath.dirname(mapping[f])
        if not f.endswith(".raw.md"):
            continue
        env = raw.read_envelope(root, f)
        if env.meta.get("payload") and posixpath.basename(mapping[f]) != posixpath.basename(f):
            raise MvError(3, "renaming this envelope would break its immutable payload stem")
        if posixpath.dirname(f) == new_folder:
            continue
        for value in (env.meta.get("payload"), (env.meta.get("extraction") or {}).get("payload") if isinstance(env.meta.get("extraction"), dict) else None):
            prel = raw._payload_rel(f, value)
            if not prel or prel in mapping:
                continue
            others = [o for o in owners.get(prel, []) if o not in mapping]
            if others:
                raise MvError(3, f"payload {prel} is shared with {others[0]}; shared raw stays at its canonical home")
            mapping[prel] = posixpath.join(new_folder, posixpath.basename(prel)) if new_folder else posixpath.basename(prel)
    if not is_dir and src.endswith(".raw.blob"):
        own = owners.get(src, [])
        if own:
            raise MvError(3, f"payload {src} moves only with its envelope {own[0]}")
    version = schema_version(schema)
    envelopes = {f for f in moved if f.endswith(".raw.md")}
    if envelopes and reason != "jdex-migration":
        consumers: dict[str, set[str]] = {}
        for page in pages:
            for edge in provenance.raw_edges(root, page, provenance.page_meta(root / page, version)):
                if edge.resolved in envelopes:
                    consumers.setdefault(edge.resolved, set()).add(page)
        for capture, references in consumers.items():
            if len(references) > 1 and references.difference(mapping):
                raise MvError(3, f"shared raw {capture} must stay at its canonical home")
    for old, new in mapping.items():
        _check_path(root, old, "<src>")
        _check_path(root, new, "<dst>")
        if (root / new).exists():
            raise MvError(3, f"destination {new} already exists")
        plan.moves.append(
            {"from": old, "to": new, "raw": raw.is_raw_path(old, root), "blob_oid": gitcmd.blob_oid_head(root, old)}
        )
    plan.mapping = mapping
    # A detached migration checkout still uses its live store's mesh.
    atlas_id = str(schema.get("atlas_id") or "")
    try:
        inbound = [
            r for r in xref.inbound(mesh_root or root, atlas_id)
            if r.target_path == src or r.target_path.startswith(src + "/")
        ] if atlas_id else []
    except (xref.IncompleteScan, OSError, UnicodeError) as e:
        raise MvError(3, "consumer unavailable: incomplete link scan", "JDEX-LINK-UNRESOLVED") from e
    if inbound and redirects.is_inbox_path(dst):
        raise MvError(3, f"{src} has {len(inbound)} inbound cross-store reference(s); it may not move into a .01 inbox", "LINK-INTO-INBOX")
    # Rewrites over every mutable, non-raw Markdown page.
    file_set = set(files)
    mapf = _mapper(mapping, src, dst)
    for f in pages:
        new_page = mapping.get(f, f)
        try:
            text = (root / f).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        new_text, n = _rewrite_text(text, f, new_page, mapf, file_set, version)
        if n and new_text != text:
            plan.rewrites[new_page] = new_text
            plan.rewrite_counts[new_page] = n
    # Destination folders that gain concept pages get an index.md (index_md_present).
    new_indexes: dict[str, list[str]] = {}
    for new_path in mapping.values():
        if not new_path.endswith(".md") or new_path.endswith(".raw.md") or posixpath.basename(new_path) == "index.md":
            continue
        folder = posixpath.dirname(new_path)
        idx = f"{folder}/index.md" if folder else "index.md"
        if (root / idx).exists() or idx in mapping.values() or idx in plan.rewrites:
            continue
        new_indexes.setdefault(idx, []).append(posixpath.basename(new_path))
    for idx, names in sorted(new_indexes.items()):
        if has_symlink_component(root, idx):
            raise MvError(3, f"index destination {idx} crosses a symlink", "REDIRECT-ESCAPE")
        title = posixpath.basename(posixpath.dirname(idx)) or "Index"
        lines = []
        for name in sorted(names):
            path = markdown_links.encode_local_path(name).replace(" ", "%20")
            destination = markdown_links.encode_reference_destination(path, angled=False)
            lines.append(f"- [{posixpath.splitext(name)[0]}]({destination})\n")
        plan.rewrites[idx] = f"# {title}\n\n" + "".join(lines)
        plan.rewrite_counts[idx] = len(names)
    # Redirect append (+ flatten). Restore marks the lineage entry restored first.
    if restore:
        for e in red.active():
            if str(e.get("from")) == dst and str(e.get("to")) == src:
                e["restored_at"] = moved_at
    red, plan.redirects_flattened = redirects.append(red, src, dst, moved_at, restore_reason if restore else reason, **(extra or {}))
    # Inbound cross-store references must resolve to the new address via the redirect.
    mapping_red = {str(e["from"]): str(e["to"]) for e in red.active()}
    for ref in inbound:
        target = ref.target_path.strip("/")
        nxt = redirects._step(mapping_red, target)
        if nxt is None or (nxt not in mapping.values() and not any(v.startswith(nxt + "/") or v == nxt for v in mapping.values())):
            plan.unresolved.append({"consumer": None if ref.withheld else ref.store, "page": ref.page, "target": target})
    return plan, red


def _compile_exit(root: Path, fleet_policy: str | None = None, now: str | None = None) -> tuple[int, list[dict[str, Any]]]:
    from . import validate as cmd_validate

    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        code = cmd_validate.run(str(root), True, None, None, True, migration_check=True, fleet_policy=fleet_policy, now=now)
    try:
        data = json.loads(buf.getvalue())
    except json.JSONDecodeError:
        data = {}
    return int(code), list(data.get("critical") or []) + [
        f for f in data.get("warnings", []) if f.get("id") not in cmd_validate.NON_BLOCKING_WARNING_IDS
    ]


def _restore_base(root: Path, plan: Plan, originals: dict[str, bytes | None], index_tree: str) -> None:
    if gitcmd.head_commit(root) != plan.base_revision:
        raise MvError(4, "HEAD changed during move; refusing to overwrite concurrent changes")
    for m in reversed(plan.moves):
        src, dst = root / m["from"], root / m["to"]
        if dst.exists() and not src.exists():
            src.parent.mkdir(parents=True, exist_ok=True)
            dst.rename(src)
    for rel, original in originals.items():
        if original is None:
            (root / rel).unlink(missing_ok=True)
        else:
            (root / rel).write_bytes(original)
    gitcmd.git(root, "restore", "--staged", f"--source={index_tree}", "--", ".")
    paths = set(plan.mapping.values()) | set(originals)
    for rel in sorted({posixpath.dirname(c) for c in paths}, key=len, reverse=True):
        d = root / rel
        while rel and d.is_dir() and not any(d.iterdir()):
            d.rmdir()
            rel = posixpath.dirname(rel)
            d = root / rel


def execute(root: Path, schema: dict[str, Any], plan: Plan, red: redirects.Redirects, *, no_commit: bool, message: str, validate: bool = True, fleet_policy: str | None = None, now: str | None = None) -> str | None:
    """Apply a plan in the working tree; returns the commit or None (staged). Raises MvError(4)."""
    if has_symlink_component(root, redirects.REDIRECTS_FILE):
        raise MvError(3, f"{redirects.REDIRECTS_FILE} crosses a symlink", "REDIRECT-MALFORMED")
    originals: dict[str, bytes | None] = {}
    # A migration can already have staged a registry or an earlier move.
    index_tree = gitcmd.out(root, "write-tree")
    reverse = {dst: src for src, dst in plan.mapping.items()}
    for path in {*plan.rewrites, redirects.REDIRECTS_FILE}:
        rel = reverse.get(path, path)
        originals[rel] = (root / rel).read_bytes() if (root / rel).exists() else None
    try:
        for m in plan.moves:
            dest = root / m["to"]
            dest.parent.mkdir(parents=True, exist_ok=True)
            gitcmd.git(root, "mv", "--", m["from"], m["to"])
            if not dest.exists():
                raise MvError(4, f"git mv failed for {m['from']}")
        for rel in sorted({posixpath.dirname(m["from"]) for m in plan.moves}, key=len, reverse=True):
            d = root / rel
            while rel and d.is_dir() and not any(d.iterdir()):
                d.rmdir()
                rel = posixpath.dirname(rel)
                d = root / rel
        for page, text in plan.rewrites.items():
            (root / page).write_text(text, encoding="utf-8")
        try:
            redirects.save(root, red)
        except redirects.RedirectError as e:
            raise MvError(4, str(e), "REDIRECT-MALFORMED") from e
        gitcmd.git(root, "add", "--", *sorted({*plan.rewrites, redirects.REDIRECTS_FILE}))
        for m in plan.moves:
            if m["raw"] and m["blob_oid"]:
                got = gitcmd.out(root, "rev-parse", f":{m['to']}")
                if got != m["blob_oid"]:
                    raise MvError(4, f"raw file {m['from']} changed bytes during the move")
        if validate:
            code, critical = _compile_exit(root, fleet_policy, now)
            if code != 0:
                if any(f.get("code", f.get("id")) == "JDEX-LINK-UNRESOLVED" for f in critical):
                    raise MvError(3, "unresolved migration reference", "JDEX-LINK-UNRESOLVED")
                detail = "; ".join(f"{c.get('id')} {c.get('path')}: {c.get('msg')}" for c in critical[:3]) or f"compile exit {code}"
                raise MvError(4, f"compile --migration-check failed on the staged result: {detail}")
        if no_commit:
            return None
        gitcmd.git(root, "commit", "-q", "-m", message)
        return gitcmd.head_commit(root)
    except BaseException:
        _restore_base(root, plan, originals, index_tree)
        raise


def run(
    src: str,
    dst: str,
    root: str | None,
    *,
    dry_run: bool,
    reason: str,
    restore: bool,
    no_commit: bool,
    fleet_policy: str | None,
    now: str | None,
    as_json: bool,
) -> int:
    r = store_root(root)
    payload: dict[str, Any] = {"ok": False, "dry_run": dry_run, "base_revision": None}
    lock = None
    try:
        if reason not in ("renamed", "archived"):
            raise MvError(2, "--reason must be renamed or archived")
        schema, err = load_schema(r)
        if schema is None:
            raise MvError(2, err or "missing contract")
        if not gitcmd.is_repo(r) or gitcmd.head_commit(r) is None:
            raise MvError(2, "atlas mv needs the store root to be a Git repository with at least one commit")
        dirty = [p for p in gitcmd.dirty_paths(r) if not p.startswith(IGNORED_DIRTY)]
        if dirty:
            raise MvError(5, f"working tree is not clean ({len(dirty)} path(s), e.g. {dirty[0]})")
        if not dry_run:
            from ..core.schema_upgrade import acquire_store_lock, release_store_lock

            try:
                lock = acquire_store_lock(r, "mv")
            except FileExistsError as e:
                raise MvError(5, "store writer lock is busy") from e
            schema, err = load_schema(r)
            if schema is None:
                raise MvError(2, err or "missing contract")
            dirty = [p for p in gitcmd.dirty_paths(r) if not p.startswith(IGNORED_DIRTY)]
            if dirty:
                raise MvError(5, f"working tree is not clean ({len(dirty)} path(s), e.g. {dirty[0]})")
        src_n, dst_n = _norm(src), _norm(dst)
        tree_before = gitcmd.head_tree(r)
        plan, red = plan_move(r, schema, src_n, dst_n, restore=restore, reason=reason, moved_at=_today(now))
        payload.update(
            {
                "base_revision": plan.base_revision,
                "moves": plan.moves,
                "rewrites": [{"page": p, "count": n} for p, n in sorted(plan.rewrite_counts.items())],
                "redirects_appended": 1,
                "redirects_flattened": plan.redirects_flattened,
                "unresolved": plan.unresolved,
                "commit": None,
            }
        )
        if plan.unresolved:
            raise MvError(3, f"{len(plan.unresolved)} inbound reference(s) would not resolve", "JDEX-LINK-UNRESOLVED")
        if dry_run:
            assert gitcmd.head_tree(r) == tree_before
            payload["ok"] = True
        else:
            payload["commit"] = execute(r, schema, plan, red, no_commit=no_commit, message=f"atlas mv: {src_n} -> {dst_n}", fleet_policy=fleet_policy, now=now)
            payload["ok"] = True
    except MvError as e:
        payload.update({"ok": False, "error": str(e), "code": e.finding, "exit": e.exit_code})
        _emit(payload, as_json)
        return e.exit_code
    except policy.PolicyError as e:
        _emit({"ok": False, "error": str(e)}, as_json)
        return 2
    except (gitcmd.GitError, OSError) as e:
        payload.update({"ok": False, "error": str(e), "exit": 4})
        _emit(payload, as_json)
        return 4
    finally:
        if lock is not None:
            from ..core.schema_upgrade import release_store_lock

            release_store_lock(lock)
    _emit(payload, as_json)
    return 0


def _emit(payload: dict[str, Any], as_json: bool) -> None:
    if as_json:
        print(json.dumps(payload, indent=2))
        return
    if not payload.get("ok"):
        print(f"atlas mv — refused: {payload.get('error')}")
        return
    verb = "plan" if payload.get("dry_run") else "moved"
    print(f"atlas mv — {verb}: {len(payload.get('moves') or [])} file(s), {sum(r['count'] for r in payload.get('rewrites') or [])} link rewrite(s)")
    for m in payload.get("moves") or []:
        print(f"  {m['from']} -> {m['to']}{' (raw, identical blob)' if m['raw'] else ''}")
    if payload.get("commit"):
        print(f"commit: {payload['commit']}")

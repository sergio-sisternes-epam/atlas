"""Provenance edges (``relates_to`` kind ``derived_from``) into raw envelopes.

Selectors address 1-based inclusive line ranges of the declared representation
(inline body or extraction), optionally combined with physical page ranges via
``extraction.page_map``. ``quote_hash`` is always tooling-computed.
"""

from __future__ import annotations

import codecs
import hashlib
import io
import posixpath
import re
from dataclasses import dataclass
from itertools import pairwise
from pathlib import Path
from typing import Any

import yaml

from . import legacy_raw
from .capabilities import finding
from .frontmatter import legacy_entries, split_fm
from .raw import DEFERRED, HASH_RE, Envelope, line_spans, load_yaml, read_envelope, representation_source, sha256_tag


class SelectorError(ValueError):
    pass


@dataclass
class RawEdge:
    page: str
    ordinal: int  # 1-based over raw derived_from edges
    index: int  # index in relates_to
    path: str
    resolved: str | None
    cross_store: bool
    target_hash: str | None
    selector: dict[str, Any] | None
    raw_item: dict[str, Any]


def page_meta(path: Path, version: str = "1.0") -> dict[str, Any]:
    """Page frontmatter with nested provenance, including SCHEMA 1.x scalars."""
    text = path.read_text(encoding="utf-8", errors="replace")
    if not text.startswith("---"):
        return {}
    end = text.find("\n---", 3)
    if end < 0:
        return {}
    block = text[3:end].strip("\n")
    try:
        meta = load_yaml(block)
    except yaml.YAMLError:
        if version == "2.0":
            return {}
        # The legacy reader handles plain scalars with colons, but flattens
        # selectors. Load the provenance field separately as nested YAML.
        meta, _ = split_fm(text)
        relations = "\n".join(
            "\n".join(lines) for lines in legacy_entries(block)
            if re.match(r"^ *relates_to\s*:", lines[0])
        )
        if relations:
            try:
                parsed = load_yaml(relations)
            except yaml.YAMLError:
                return {}
            if isinstance(parsed, dict) and "relates_to" in parsed:
                meta["relates_to"] = parsed["relates_to"]
    return meta if isinstance(meta, dict) else {}


def local_targets(page_rel: str, target: str, *, markdown: bool = False) -> tuple[str, ...]:
    """Provenance tries the root first; Markdown tries the page's directory first."""
    t = target.strip().replace("\\", "/")
    while t.startswith("./"):
        t = t[2:]
    if t.startswith("/") or not t:
        return ()
    local = posixpath.join(posixpath.dirname(page_rel), t)
    if local == t:
        return (t,)
    return (local, t) if markdown else (t, local)


def resolve_target(root: Path, page_rel: str, target: str) -> str | None:
    root_r = root.resolve()
    for candidate in local_targets(page_rel, target):
        try:
            rel = (root / candidate).resolve().relative_to(root_r).as_posix()
        except (OSError, ValueError):
            continue
        if (root / rel).is_file():
            return rel
    return None


def raw_edges(root: Path, page_rel: str, meta: dict[str, Any]) -> list[RawEdge]:
    rels = meta.get("relates_to")
    if not isinstance(rels, list):
        return []
    edges: list[RawEdge] = []
    ordinal = 0
    for i, item in enumerate(rels):
        if not isinstance(item, dict):
            continue
        kind = str(item.get("kind") or item.get("role") or "").strip()
        target = str(item.get("path") or "").strip()
        if kind != "derived_from" or not target.split("#", 1)[0].endswith(".raw.md"):
            continue
        cross = target.startswith("atlas://") or "://" in target
        resolved = None if cross else resolve_target(root, page_rel, target)
        if resolved is None and not cross and not target.strip().replace("\\", "/").startswith("/"):
            from .redirects import resolve_path

            local_target = target.strip().replace("\\", "/")
            for candidate in (root / local_target, (root / page_rel).parent / local_target):
                try:
                    old = candidate.resolve().relative_to(root.resolve()).as_posix()
                except (OSError, ValueError):
                    continue
                moved = resolve_path(root, old)
                if moved and (root / moved).resolve().is_relative_to(root.resolve()) and (root / moved).is_file():
                    resolved = moved
                    break
        if resolved is not None and resolved in legacy_raw.legacy_pages(root):
            continue  # an ordinary page, not raw provenance
        ordinal += 1
        sel = item.get("selector")
        edges.append(
            RawEdge(
                page=page_rel,
                ordinal=ordinal,
                index=i,
                path=target,
                resolved=resolved,
                cross_store=cross,
                target_hash=str(item.get("target_hash")) if item.get("target_hash") is not None else None,
                selector=sel if isinstance(sel, dict) else ({} if sel is None else {"__invalid__": sel}),
                raw_item=item,
            )
        )
    return edges


def _int(sel: dict[str, Any], key: str) -> int | None:
    v = sel.get(key)
    if key not in sel:
        return None
    if isinstance(v, bool) or not isinstance(v, int):
        raise SelectorError(f"selector.{key} must be an integer")
    if v < 1:
        raise SelectorError(f"selector.{key} must be >= 1")
    return v


def line_range(env: Envelope, text: bytes, sel: dict[str, Any]) -> tuple[int, int]:
    """Validated (line_start, line_end) for a selector over ``text`` (whole text when absent)."""
    return _bounds(env, sel, len(line_spans(text)))


def _bounds(env: Envelope, sel: dict[str, Any], total: int | None) -> tuple[int, int]:
    """Check all structural rules even when pointer-only compile has no line count."""
    if "__invalid__" in sel:
        raise SelectorError("selector must be a mapping")
    if "heading" in sel and not isinstance(sel["heading"], str):
        raise SelectorError("selector.heading must be a string")
    if "quote_hash" in sel and (not isinstance(sel["quote_hash"], str) or not HASH_RE.fullmatch(sel["quote_hash"])):
        raise SelectorError("quote_hash must be sha256:<64 lowercase hex>")
    ls, le = _int(sel, "line_start"), _int(sel, "line_end")
    ps, pe = _int(sel, "page_start"), _int(sel, "page_end")
    any_range = any(v is not None for v in (ls, le, ps, pe))
    rep = sel.get("representation")
    if any_range or "representation" in sel:
        if rep not in ("verbatim", "extracted"):
            raise SelectorError("selector.representation (verbatim|extracted) is required with a range")
        if rep != env.representation and not (rep == "extracted" and env.representation == "none"):
            raise SelectorError(f"selector.representation {rep} != envelope representation {env.representation}")
    if (ls is None) != (le is None):
        raise SelectorError("selector needs both line_start and line_end")
    if (ps is None) != (pe is None):
        raise SelectorError("selector needs both page_start and page_end")
    if ls is not None and le is not None:
        if ls > le:
            raise SelectorError(f"inverted line range {ls}-{le}")
        if total is not None and le > total:
            raise SelectorError(f"line_end {le} > line count {total}")
    if ps is not None and pe is not None:
        if ps > pe:
            raise SelectorError(f"inverted page range {ps}-{pe}")
        extraction = env.meta.get("extraction") if isinstance(env.meta.get("extraction"), dict) else {}
        page_map = extraction.get("page_map")
        if not isinstance(page_map, list) or not page_map:
            raise SelectorError("page selector requires extraction.page_map")
        pages: dict[int, tuple[int, int]] = {}
        for row in page_map:
            if not isinstance(row, dict):
                raise SelectorError("extraction.page_map rows must be mappings")
            page, start, end = (row.get(key) for key in ("page", "line_start", "line_end"))
            if any(type(value) is not int or value < 1 for value in (page, start, end)):
                raise SelectorError("extraction.page_map needs positive integer page, line_start and line_end")
            if page in pages or start > end or (total is not None and end > total):
                raise SelectorError("extraction.page_map needs unique pages and ordered, in-bounds line ranges")
            pages[page] = (start, end)
        ranges = [pages[page] for page in sorted(pages)]
        if any(left[1] > right[0] for left, right in pairwise(ranges)):
            raise SelectorError("extraction.page_map line ranges must follow page order")
        if pe > max(pages):
            raise SelectorError(f"page_end {pe} > page count {max(pages)}")
        if sum(ps <= page <= pe for page in pages) != pe - ps + 1:
            raise SelectorError("page range not covered by extraction.page_map")
        lo, hi = pages[ps][0], pages[pe][1]
        if ls is None:
            ls, le = lo, hi
        elif ls < lo or (le or 0) > hi:
            raise SelectorError(f"line range {ls}-{le} lies outside pages {ps}-{pe} (lines {lo}-{hi})")
    if ls is None:
        return (1, total) if total else (0, 0)
    return ls, int(le or ls)


@dataclass
class Selection:
    start: int
    end: int
    text: bytes
    truncated: bool
    quote_hash: str


def select(env: Envelope, source: bytes | Path, sel: dict[str, Any], limit: int = 0) -> Selection:
    """Hash the whole representation and selection, retaining only complete lines within budget."""
    start, end = _bounds(env, sel, None)
    expected = env.content_hash if env.representation == "verbatim" else env.meta["extraction"]["content_hash"]
    full, quote = hashlib.sha256(), hashlib.sha256()
    decoder = codecs.getincrementaldecoder("utf-8")()
    heading = sel.get("heading", "").encode()
    found = not heading
    tail = b""
    output = bytearray()
    complete = total = selected = 0
    pending_cr = unfinished = False

    def consume(part: bytes, newline: bool) -> None:
        nonlocal found, tail, selected, complete, total, unfinished
        if not start or start <= total + 1 <= end:
            quote.update(part)
            selected += len(part)
            if not found:
                combined = tail + part
                found = heading in combined
                tail = combined[-(len(heading) - 1):] if len(heading) > 1 else b""
            if selected <= limit:
                output.extend(part)
                if newline:
                    complete = len(output)
        unfinished = not newline
        if newline:
            total += 1

    try:
        with (source.open("rb") if isinstance(source, Path) else io.BytesIO(source)) as stream:
            for chunk in iter(lambda: stream.read(65536), b""):
                full.update(chunk)
                decoder.decode(chunk)
                if pending_cr:
                    chunk = b"\r" + chunk
                pending_cr = chunk.endswith(b"\r")
                if pending_cr:
                    chunk = chunk[:-1]
                offset = 0
                for match in re.finditer(rb"\r\n?|\n", chunk):
                    consume(chunk[offset:match.end()], True)
                    offset = match.end()
                if offset < len(chunk):
                    consume(chunk[offset:], False)
            decoder.decode(b"", final=True)
    except (OSError, UnicodeDecodeError) as e:
        raise SelectorError("representation is corrupt or unreadable") from e
    if pending_cr or unfinished:
        consume(b"\r" if pending_cr else b"", True)
    if "sha256:" + full.hexdigest() != expected:
        raise SelectorError("representation hash is corrupt")
    start, end = _bounds(env, sel, total)
    if not found:
        raise SelectorError("heading does not occur within the selected range")
    digest = "sha256:" + quote.hexdigest()
    if sel.get("quote_hash", digest) != digest:
        raise SelectorError("quote_hash does not match the selected lines")
    return Selection(start, end, bytes(output[:complete]), selected > limit, digest)


def selected_bytes(text: bytes, start: int, end: int) -> bytes:
    if start == 0:
        return b""
    return b"".join(line_spans(text)[start - 1 : end])


def validate_selector(env: Envelope, text: bytes, sel: dict[str, Any]) -> tuple[int, int, bytes]:
    start, end = line_range(env, text, sel)
    chosen = selected_bytes(text, start, end)
    heading = sel.get("heading")
    if heading is not None:
        if not isinstance(heading, str) or heading.encode("utf-8") not in chosen:
            raise SelectorError(f"heading {heading!r} does not occur within the selected range")
    qh = sel.get("quote_hash")
    if qh is not None:
        if not isinstance(qh, str) or not HASH_RE.match(qh):
            raise SelectorError("quote_hash must be sha256:<64 lowercase hex>")
        if sha256_tag(chosen) != qh:
            raise SelectorError("quote_hash does not match the selected lines")
    return start, end, chosen


def check_store(
    root: Path,
    pages: list[Path],
    envelopes: dict[str, Envelope],
    store_key: str | None = None,
    verify_payloads: bool = False,
    *,
    page_schema_version: str = "1.0",
) -> tuple[list[dict[str, Any]], list[dict[str, Any]], set[str]]:
    """(critical, warnings, referenced envelope paths) for every raw edge in the store.

    Pointer-only runs check selector structure but never open LFS objects.
    """
    critical: list[dict[str, Any]] = []
    warnings: list[dict[str, Any]] = []
    referenced: set[str] = set()
    for page in pages:
        page_rel = page.resolve().relative_to(root.resolve()).as_posix()
        meta = page_meta(page, page_schema_version)
        if not meta:
            continue
        ranges: dict[str, list[tuple[int, int, int]]] = {}
        for edge in raw_edges(root, page_rel, meta):
            def bad(msg: str) -> None:
                critical.append(finding("SELECTOR-INVALID", "critical", page_rel, f"relates_to[{edge.index}] -> {edge.path}: {msg}", store_key))

            if edge.cross_store:
                bad("cross-store raw edges are invalid in v0.15.0")
                continue
            if edge.resolved is None:
                bad("target raw envelope does not exist in this store")
                continue
            referenced.add(edge.resolved)
            env = envelopes.get(edge.resolved)
            if env is None:
                try:
                    env = read_envelope(root, edge.resolved)
                except OSError:
                    bad("target envelope unreadable")
                    continue
            if env.error:
                bad(f"target envelope invalid: {env.error}")
                continue
            if not edge.target_hash:
                bad("target_hash is required")
                continue
            if edge.target_hash != env.content_hash:
                bad("target_hash does not match the envelope content_hash")
                continue
            sel = edge.selector or {}
            if not sel:
                continue
            source, why = representation_source(root, env, verify_lfs=verify_payloads)
            try:
                if source is None:
                    if DEFERRED not in str(why):
                        raise SelectorError(str(why))
                    start, end = _bounds(env, sel, None)
                elif isinstance(source, Path):
                    selection = select(env, source, sel)
                    start, end = selection.start, selection.end
                else:
                    start, end, _ = validate_selector(env, source, sel)
            except SelectorError as e:
                bad(str(e))
                continue
            if any(k in sel for k in ("line_start", "page_start")):
                ranges.setdefault(edge.resolved, []).append((start, end, edge.index))
        for target, spans in ranges.items():
            spans.sort()
            for (s1, e1, i1), (s2, e2, i2) in zip(spans, spans[1:]):
                if s2 <= e1:
                    warnings.append(
                        finding(
                            "SELECTOR-OVERLAP",
                            "warning",
                            page_rel,
                            f"relates_to[{i1}] and relates_to[{i2}] overlap on {target} (lines {s2}-{min(e1, e2)})",
                            store_key,
                            blocking=False,
                        )
                    )
    return critical, warnings, referenced

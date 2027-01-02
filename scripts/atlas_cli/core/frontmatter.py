from __future__ import annotations

import re
from pathlib import Path
from typing import Any, BinaryIO

from .paths import is_symlink_entry, note_skipped_symlink, skipping_symlinks

MAX_FRONTMATTER_BYTES = 1_000_000
MAX_YAML_EVENTS = 20_000
MAX_YAML_DEPTH = 32
# Fields that decide what a reader may see. SCHEMA 1.x pages keep the legacy
# parser for every field, but a YAML reading of these must not be weaker.
CLASSIFYING_KEYS = ("type", "sensitivity")
LIFECYCLE_KEYS = ("kva", "status")
# A legacy key with no YAML quoting, escapes or indicators: its YAML key is
# the same text, so it cannot spell a classifying key.
_LEGACY_PLAIN_KEY = re.compile(r"^\w[^\"'\\#{}\[\]&*!|>%@`,?]*$")

LINK_MD = re.compile(r"\[([^\]]*)\]\([^)]+\)")
WIKILINK = re.compile(r"\[\[([^\]|#]+)(?:[|#][^\]]*)?\]\]")
HTML_LINK = re.compile(r"<a\s[^>]*href=", re.I)


def _strip_q(v: str) -> str:
    v = v.strip()
    if (v.startswith('"') and v.endswith('"')) or (v.startswith("'") and v.endswith("'")):
        return v[1:-1]
    return v


def split_fm(text: str) -> tuple[dict, str]:
    """
    Minimal YAML-ish frontmatter parser.
    Supports:
      key: value
      key:              # list of scalars or list of maps
        - item
        - path: foo
          role: bar
    """
    if not text.startswith(("---\n", "---\r")):
        return {}, text
    end = text.find("\n---", 3)
    if end == -1:
        return {}, text
    block = text[3:end].strip("\n")
    body = text[end + 4 :]
    meta: dict = {}
    current: str | None = None
    current_obj: dict | None = None

    for raw in block.splitlines():
        if not raw.strip() or raw.strip().startswith("#"):
            continue

        # nested key under list object: "    role: records"
        if current is not None and current_obj is not None and re.match(r"^\s{2,}\w", raw):
            if ":" in raw:
                k, v = raw.split(":", 1)
                current_obj[k.strip()] = _strip_q(v)
            continue

        # list item
        m = re.match(r"^(\s*)-\s+(.*)$", raw)
        if m and current is not None:
            rest = m.group(2).strip()
            if ":" in rest and not rest.startswith("["):
                # start of map item: - path: foo
                k, v = rest.split(":", 1)
                current_obj = {k.strip(): _strip_q(v)}
                meta.setdefault(current, [])
                if not isinstance(meta[current], list):
                    meta[current] = []
                meta[current].append(current_obj)
            else:
                current_obj = None
                meta.setdefault(current, [])
                if not isinstance(meta[current], list):
                    meta[current] = []
                meta[current].append(_strip_q(rest))
            continue

        if ":" not in raw:
            continue

        # top-level key (no leading list indent treated as new key)
        if raw.startswith(" ") or raw.startswith("\t"):
            # orphan indented line — skip
            continue

        k, v = raw.split(":", 1)
        k, v = k.strip(), v.strip()
        current_obj = None
        if v in ("", "[]"):
            meta[k] = []
            current = k
        else:
            current = None
            meta[k] = _strip_q(v)

    return meta, body


class FrontmatterError(ValueError):
    pass


def _jsonish(value: Any, depth: int = 0) -> Any:
    if depth > MAX_YAML_DEPTH:
        raise FrontmatterError("frontmatter nesting exceeds limit")
    if value is None or isinstance(value, (str, bool, int)):
        return value
    if isinstance(value, float):
        if value != value or value in (float("inf"), float("-inf")):
            raise FrontmatterError("non-finite number in frontmatter")
        return value
    if isinstance(value, list):
        return [_jsonish(v, depth + 1) for v in value]
    if isinstance(value, dict):
        out: dict[str, Any] = {}
        for k, v in value.items():
            if not isinstance(k, str):
                raise FrontmatterError("frontmatter keys must be strings")
            out[k] = _jsonish(v, depth + 1)
        return out
    raise FrontmatterError(f"unsupported frontmatter value type {type(value).__name__}")


def split_fm_v2(text: str) -> tuple[dict, str]:
    """Safe YAML frontmatter for SCHEMA 2.0 stores."""
    if not text.startswith(("---\n", "---\r")):
        return {}, text
    end = text.find("\n---", 3)
    if end == -1:
        return {}, text
    block = text[3:end].strip("\n")
    body = text[end + 4 :]
    data = _safe_yaml(block)
    if data is None:
        return {}, body
    if not isinstance(data, dict):
        raise FrontmatterError("frontmatter must be a mapping")
    return _jsonish(data), body


def _safe_yaml(block: str) -> Any:
    """One YAML document under the SCHEMA 2.0 limits (no aliases, merges or custom tags)."""
    if len(block.encode("utf-8")) > MAX_FRONTMATTER_BYTES:
        raise FrontmatterError("frontmatter exceeds size limit")
    try:
        import yaml
        from yaml.nodes import MappingNode
    except ImportError as e:
        raise FrontmatterError("PyYAML is required for SCHEMA 2.0 frontmatter") from e

    class UniqueSafeLoader(yaml.SafeLoader):
        pass

    UniqueSafeLoader.yaml_implicit_resolvers = {
        ch: [
            (tag, regexp)
            for tag, regexp in resolvers
            if tag
            not in (
                "tag:yaml.org,2002:bool",
                "tag:yaml.org,2002:timestamp",
            )
        ]
        for ch, resolvers in yaml.SafeLoader.yaml_implicit_resolvers.items()
    }

    def construct_mapping(loader: yaml.SafeLoader, node: MappingNode, deep: bool = False):
        if not isinstance(node, MappingNode):
            raise FrontmatterError("expected a mapping")
        seen: set[Any] = set()
        for key_node, _ in node.value:
            key = loader.construct_object(key_node, deep=deep)
            try:
                if key in seen:
                    raise FrontmatterError(f"duplicate key {key!r}")
                seen.add(key)
            except TypeError as e:
                raise FrontmatterError("mapping keys must be hashable strings") from e
            tag = getattr(key_node, "tag", "") or ""
            if tag.startswith("!") and not tag.startswith("tag:yaml.org,2002:"):
                raise FrontmatterError(f"unsafe YAML tag {tag}")
        return yaml.SafeLoader.construct_mapping(loader, node, deep=deep)

    UniqueSafeLoader.add_constructor(
        yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, construct_mapping
    )
    try:
        count = 0
        depth = 0
        for event in yaml.parse(block, Loader=yaml.SafeLoader):
            count += 1
            if count > MAX_YAML_EVENTS:
                raise FrontmatterError("frontmatter exceeds event limit")
            kind = event.__class__.__name__
            if kind == "AliasEvent":
                raise FrontmatterError("YAML aliases are not supported")
            # Bound nesting before the recursive composer runs; _jsonish keeps the exact limit.
            if kind in ("MappingStartEvent", "SequenceStartEvent"):
                depth += 1
                if depth > MAX_YAML_DEPTH + 1:
                    raise FrontmatterError("frontmatter nesting exceeds limit")
            elif kind in ("MappingEndEvent", "SequenceEndEvent"):
                depth -= 1
            tag = getattr(event, "tag", None) or ""
            if tag in ("tag:yaml.org,2002:merge",) or tag.startswith("!"):
                raise FrontmatterError(f"unsupported YAML tag {tag}")
    except yaml.YAMLError as e:
        raise FrontmatterError(f"invalid YAML frontmatter: {e}") from e
    try:
        return yaml.load(block, Loader=UniqueSafeLoader)
    except yaml.YAMLError as e:
        raise FrontmatterError(f"invalid YAML frontmatter: {e}") from e


def _header_line(stream: BinaryIO, limit: int, first: bytes = b"") -> bytes:
    line = bytearray(first)
    while len(line) < limit and not line.endswith((b"\n", b"\r")):
        byte = stream.read(1)
        if not byte:
            break
        line.extend(byte)
    return bytes(line)


def read_header(path: Path, schema_version: str = "1.0") -> dict:
    """Classify a candidate without buffering bytes beyond the closing delimiter."""
    if skipping_symlinks() and is_symlink_entry(path):
        note_skipped_symlink(path, "page")
        raise OSError(f"mesh scope skipped symlink page: {path}")
    with path.open("rb", buffering=0) as stream:
        return read_header_stream(stream, schema_version)


def read_header_stream(stream: BinaryIO, schema_version: str = "1.0") -> dict:
    """Classify a header read from an already open binary stream (for example a committed blob)."""
    marker = stream.read(3)
    if marker != b"---":
        return {}
    ending = stream.read(1)
    if ending not in (b"\n", b"\r"):
        return {}
    data = bytearray(marker + ending)
    start = len(data)
    while len(data) <= MAX_FRONTMATTER_BYTES + start:
        # Consume the optional LF of the previous CR, charging it to
        # that line rather than treating it as another newline.
        first = b""
        if data.endswith(b"\r"):
            first = stream.read(1)
            if first == b"\n":
                if len(data) == start:
                    start += 1
                data.extend(first)
                first = b""
        remaining = MAX_FRONTMATTER_BYTES + start - len(data)
        if remaining < 0:
            raise FrontmatterError("frontmatter exceeds size limit")
        line = _header_line(stream, remaining + 5, first)
        if not line:
            raise FrontmatterError("unterminated frontmatter")
        data.extend(line)
        if line.rstrip(b"\r\n") == b"---":
            if line.endswith(b"\r"):
                # Distinguish CRLF from CR with one byte of lookahead.
                # Leave the stream at the end of the delimiter in either case.
                following = stream.read(1)
                if following == b"\n":
                    data.extend(following)
                elif following:
                    stream.seek(-1, 1)
            break
    else:
        raise FrontmatterError("frontmatter exceeds size limit")
    try:
        text = data.decode("utf-8").replace("\r\n", "\n").replace("\r", "\n")
    except UnicodeDecodeError as e:
        raise FrontmatterError("invalid UTF-8 in frontmatter") from e
    if str(schema_version).strip() == "2.0":
        meta, _ = split_fm_v2(text)
        if "type" in meta and not isinstance(meta["type"], str):
            raise FrontmatterError("frontmatter type must be a string")
        return meta
    return _legacy_header(text)


def _legacy_header(text: str) -> dict:
    """SCHEMA 1.x header: legacy field values, never a weaker classification than YAML.

    Fields keep :func:`split_fm` semantics, so a value such as
    ``title: Retry: policy`` stays a string. YAML quoting, comments or block
    scalars must still not disguise a raw type or a restricted sensitivity
    from the legacy parser: when the block is not YAML as a whole, each
    top-level entry that could spell a classifying key is read on its own,
    and one that YAML cannot read safely fails closed. When the block is
    YAML, lifecycle values are read as SCHEMA 2.0 would read them.
    """
    meta, _ = split_fm(text)
    if is_raw_type(meta):
        return meta
    out = dict(meta)
    try:
        strict, _ = split_fm_v2(text)
    except FrontmatterError:
        views = _classifying_entries(text)
    else:
        views = [strict]
        out.update({k: strict[k] for k in LIFECYCLE_KEYS if isinstance(strict.get(k), str)})
    for view in views:
        kind = view.get("type")
        if kind is not None and not isinstance(kind, str):
            raise FrontmatterError("frontmatter type must be a string")
        if is_raw_type(view):
            out["type"] = kind
            return out
        sensitivity = view.get("sensitivity")
        if isinstance(sensitivity, str) and sensitivity.strip().lower() == "restricted":
            out["sensitivity"] = sensitivity
    return out


def legacy_entries(block: str) -> list[list[str]]:
    """Top-level legacy entries, with their nested lines and without document end markers."""
    entries: list[list[str]] = []
    base: int | None = None
    for line in block.splitlines():
        if re.fullmatch(r"\.\.\.(?:[ \t]+#.*)?[ \t]*", line):
            # A document end isn't a field. Only the closing --- ends v1
            # frontmatter, so read any following entries independently.
            base = None
            continue
        body = line.lstrip(" ")
        indent = len(line) - len(body)
        if base is None and body and body[0] != "#":
            base = indent
        # Entries start at the mapping's indentation; deeper, blank, tab-led,
        # comment, sequence and explicit-value lines continue the current one.
        if entries and (not body or body[0] in "\t#-:" or base is None or indent > base):
            entries[-1].append(line)
        else:
            entries.append([line])
    return entries


def _classifying_entries(text: str) -> list[dict]:
    """YAML readings of the top-level entries that could set a classifying key."""
    end = text.find("\n---", 3)
    block = text[3:end].strip("\n") if end != -1 else ""
    views: list[dict] = []
    for lines in legacy_entries(block):
        entry = "\n".join(lines)
        if ":" in entry:
            key = lines[0].split(":", 1)[0].strip()
            if key not in CLASSIFYING_KEYS and _LEGACY_PLAIN_KEY.match(key):
                continue
        elif _LEGACY_PLAIN_KEY.match(lines[0].strip()):
            # Stray legacy text: YAML reads it as a scalar, never as a key.
            continue
        # Anything else (flow collections, explicit or quoted keys) must read alone or fail closed.
        data = _safe_yaml(entry)
        # A scalar (``type:memory``) sets no key, so the legacy reading stands.
        if isinstance(data, dict):
            views.append({k: data[k] for k in CLASSIFYING_KEYS if k in data})
    return views


def is_raw_type(meta: dict) -> bool:
    return str(meta.get("type") or "").strip().lower() == "raw"


def read_page(path: Path, schema_version: str = "1.0") -> tuple[dict, str]:
    if skipping_symlinks() and is_symlink_entry(path):
        note_skipped_symlink(path, "page")
        raise OSError(f"mesh scope skipped symlink page: {path}")
    text = path.read_text(encoding="utf-8", errors="replace")
    if str(schema_version).strip() == "2.0":
        return split_fm_v2(text)
    return split_fm(text)


def leftover_prose(body: str) -> str:
    text = WIKILINK.sub("", body)
    text = LINK_MD.sub(r"\1", text)
    text = HTML_LINK.sub("", text)
    text = re.sub(r"<!--.*?-->", "", text, flags=re.S)
    text = re.sub(r"`[^`]+`", "", text)
    text = re.sub(r"^#+\s+.*$", "", text, flags=re.M)
    return re.sub(r"\s+", " ", text).strip()


def is_just_links(body: str, min_prose: int = 40) -> bool:
    """True when body is effectively only links / headings (thin page)."""
    return len(leftover_prose(body)) < min_prose

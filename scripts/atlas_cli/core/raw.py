"""SGM(R) raw primitive: envelopes, LFS pointers, receipts and RAW-* compile checks.

Normative source: contract 0.14.0 ``raw_primitive`` and receipt-and-storage
contract ws1-r2 sections 2 and 4. Compile validates LFS *pointers* only and
never downloads anything; ``verify_payloads`` streams local LFS objects.
"""

from __future__ import annotations

import fnmatch
import hashlib
import json
import os
import re
import stat
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any
from urllib.parse import parse_qsl, urlsplit

import yaml
from yaml.constructor import ConstructorError
from yaml.nodes import MappingNode

from . import gitcmd, legacy_raw
from .capabilities import (
    RAW_DEFAULTS,
    RAW_GITATTRIBUTES,
    effective,
    finding,
)
from .frontmatter import FrontmatterError, is_raw_type, read_header
from .paths import has_symlink_component, join_under, regular_file, store_raw_captures
from .receipts import timestamp

ENVELOPE_RE = re.compile(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}-[a-z0-9][a-z0-9-]{0,79}-[0-9a-f]{8}\.raw\.md$")
HASH_RE = re.compile(r"^sha256:[0-9a-f]{64}$")
ULID_RE = re.compile(r"^[0-9A-HJKMNP-TV-Z]{26}$")
OID_RE = re.compile(r"^[0-9a-f]{64}$")
LFS_VERSION_LINE = b"version https://git-lfs.github.com/spec/v1"
MAX_POINTER_BYTES = 200
MAX_RECEIPT_BYTES = 8192
MAX_OBJECT_BYTES = 2 * 1024**3
MAX_HEADER_BYTES = RAW_DEFAULTS["frontmatter_max_bytes"]
MAX_INLINE_BYTES = RAW_DEFAULTS["inline_max_bytes"]
RECEIPTS_DIR = ".atlas/receipts"
UNSAFE_PATH = "must be a non-symlink path inside the store"
DEFERRED = "deferred until payload verification"

REQUIRED_FIELDS = (
    "type",
    "title",
    "origin",
    "sensitivity",
    "captured_at",
    "representation",
    "content_hash",
    "content_bytes",
    "redaction",
    "admission",
)
ORIGINS = ("internal", "third-party", "user", "derived")
SENSITIVITIES = ("public", "internal", "restricted")
REPRESENTATIONS = ("verbatim", "extracted", "none")
REDACTIONS = ("none", "transformed")
# Top-level directories that never hold publishable store content (pruned unread).
SKIP_WALK = frozenset({".git", ".atlas", ".atlas-index", "templates", "mesh", "schema.d"})
CREDENTIAL_PARAMS = frozenset(
    {
        "token",
        "access_token",
        "id_token",
        "refresh_token",
        "auth",
        "authorization",
        "api_key",
        "apikey",
        "key",
        "secret",
        "client_secret",
        "password",
        "passwd",
        "sig",
        "signature",
        "x-amz-signature",
        "x-amz-credential",
        "x-amz-security-token",
        "x-goog-signature",
        "x-goog-credential",
        "sv",
        "se",
        "sp",
        "skoid",
        "sktid",
        "code",
    }
)


class RawError(ValueError):
    pass


class _NoTimestampLoader(yaml.SafeLoader):
    """SafeLoader that keeps timestamps and dates as strings (no normalisation)."""

    def construct_mapping(self, node: MappingNode, deep: bool = False):
        if not isinstance(node, MappingNode):
            raise ConstructorError(None, None, "expected a mapping", node.start_mark)
        self.flatten_mapping(node)
        seen: set[Any] = set()
        for key_node, _ in node.value:
            key = self.construct_object(key_node, deep=deep)
            try:
                if key in seen:
                    raise ConstructorError(
                        "while constructing a mapping", node.start_mark,
                        f"duplicate key {key!r}", key_node.start_mark,
                    )
                seen.add(key)
            except TypeError as e:
                raise ConstructorError(
                    "while constructing a mapping", node.start_mark,
                    "found an unhashable key", key_node.start_mark,
                ) from e
        return super().construct_mapping(node, deep=deep)

_NoTimestampLoader.yaml_implicit_resolvers = {
    key: [(tag, rx) for tag, rx in resolvers if tag != "tag:yaml.org,2002:timestamp"]
    for key, resolvers in yaml.SafeLoader.yaml_implicit_resolvers.items()
}


def load_yaml(text: str) -> Any:
    return yaml.load(text, Loader=_NoTimestampLoader)  # noqa: S506 - SafeLoader subclass


def _unique_json_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key {key!r}")
        result[key] = value
    return result


@dataclass
class Envelope:
    path: str
    data: bytes
    frontmatter: bytes = b""
    body: bytes = b""
    meta: dict[str, Any] = field(default_factory=dict)
    error: str | None = None

    @property
    def stem(self) -> str:
        name = Path(self.path).name
        return name[: -len(".raw.md")] if name.endswith(".raw.md") else name

    @property
    def content_hash(self) -> str:
        return str(self.meta.get("content_hash") or "")

    @property
    def representation(self) -> str:
        return str(self.meta.get("representation") or "")


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_tag(data: bytes) -> str:
    return "sha256:" + sha256_hex(data)


def split_envelope(data: bytes) -> tuple[bytes, bytes, bytes]:
    """Return (frontmatter bytes incl. delimiters, yaml bytes, body).

    The frontmatter runs from the opening ``---`` line through the newline that
    terminates the closing ``---`` line; the body starts right after it.
    """
    if not data.startswith(b"---\n"):
        raise RawError("envelope must start with a '---' line")
    if data[4:8] == b"---\n":
        return data[:8], b"", data[8:]
    idx = data.find(b"\n---\n", 3)
    if idx < 0:
        if data.endswith(b"\n---"):
            raise RawError("closing '---' line must end with a newline")
        raise RawError("envelope has no closing '---' line")
    end = idx + 5
    return data[:end], data[4 : idx + 1], data[end:]


def parse_envelope(rel_path: str, data: bytes) -> Envelope:
    env = Envelope(path=rel_path, data=data)
    try:
        fm, yml, body = split_envelope(data)
    except RawError as e:
        env.error = str(e)
        return env
    env.frontmatter, env.body = fm, body
    try:
        meta = load_yaml(yml.decode("utf-8")) if yml else {}
    except (yaml.YAMLError, UnicodeDecodeError) as e:
        env.error = f"invalid envelope YAML: {str(e).splitlines()[0]}"
        return env
    if not isinstance(meta, dict):
        env.error = "envelope frontmatter must be a mapping"
        return env
    env.meta = meta
    return env


def unsafe_path(root: Path, rel_path: str) -> bool:
    """True for an absolute/``..`` path or one crossing a symlink under ``root`` (``lstat`` only)."""
    return join_under(Path(root), rel_path) is None or has_symlink_component(Path(root), rel_path)


def read_envelope(root: Path, rel_path: str, *, header_only: bool = False) -> Envelope:
    path = Path(root) / rel_path
    if unsafe_path(root, rel_path) or not regular_file(path):
        return Envelope(path=rel_path, data=b"", error=f"raw envelope {UNSAFE_PATH}")
    with path.open("rb", buffering=0 if header_only else -1) as source:
        if header_only:
            header = bytearray()
            while len(header) <= MAX_HEADER_BYTES:
                line = source.readline(MAX_HEADER_BYTES + 1 - len(header))
                if not line:
                    break
                header.extend(line)
                if line == b"---\n" and len(header) > len(line):
                    break
            data = bytes(header)
        else:
            data = source.read(MAX_HEADER_BYTES + MAX_INLINE_BYTES + 1)
    return parse_envelope(rel_path, data)


def parse_lfs_pointer(data: bytes) -> tuple[str, int] | None:
    """Return (oid, size) for a valid Git LFS v1 pointer, else None."""
    if len(data) >= MAX_POINTER_BYTES or not data.endswith(b"\n"):
        return None
    lines = data[:-1].split(b"\n")
    if not lines or lines[0] != LFS_VERSION_LINE:
        return None
    keys: dict[bytes, bytes] = {}
    order: list[bytes] = []
    for line in lines[1:]:
        if b" " not in line:
            return None
        k, v = line.split(b" ", 1)
        if k in keys:
            return None
        keys[k] = v
        order.append(k)
    if order != sorted(order) or set(keys) - {b"oid", b"size"} and not all(k.startswith(b"ext-") for k in set(keys) - {b"oid", b"size"}):
        return None
    oid = keys.get(b"oid", b"")
    size = keys.get(b"size", b"")
    if not oid.startswith(b"sha256:") or not OID_RE.match(oid[7:].decode("ascii", "replace")):
        return None
    if not size.isdigit():
        return None
    return oid[7:].decode("ascii"), int(size)


def _index_pointer(root: Path, rel_path: str) -> bytes | None:
    """Pointer recorded for ``rel_path`` in the Git index (what ``git lfs`` cleaned), if any."""
    try:
        proc = gitcmd.git(Path(root), "--literal-pathspecs", "ls-files", "-s", "-z", "--", rel_path, check=False)
    except gitcmd.GitError:
        return None
    entries = [e for e in proc.stdout.split(b"\0") if e] if proc.returncode == 0 else []
    if len(entries) != 1:
        return None
    head, _, name = entries[0].partition(b"\t")
    fields = head.split()
    if len(fields) != 3 or fields[2] != b"0" or name.decode("utf-8", "surrogateescape") != rel_path:
        return None
    blob = fields[1].decode("ascii", "replace")
    try:
        size = gitcmd.git(Path(root), "cat-file", "-s", blob, check=False)
        if size.returncode != 0 or int(size.stdout.strip() or b"0") >= MAX_POINTER_BYTES:
            return None
        data = gitcmd.git(Path(root), "cat-file", "blob", blob, check=False)
    except (gitcmd.GitError, ValueError):
        return None
    return data.stdout if data.returncode == 0 else None


def read_payload_pointer(root: Path, rel_path: str) -> tuple[tuple[str, int] | None, bool]:
    """``((oid, size) | None, hydrated)`` for a ``.raw.blob`` in the working tree.

    A smudged checkout supplies only size metadata here. The selected reader
    must verify its bytes separately; pointer-only compile never streams them.
    """
    path = Path(root) / rel_path
    size = path.stat().st_size
    indexed = _index_pointer(root, rel_path)
    tracked = parse_lfs_pointer(indexed) if indexed else None
    if tracked and size == tracked[1]:
        # Even a hydrated object can have the exact length of its pointer.
        # Only a selected or explicitly verified reader may disambiguate.
        return tracked, True
    if size < MAX_POINTER_BYTES:
        with path.open("rb") as fh:
            ptr = parse_lfs_pointer(fh.read(MAX_POINTER_BYTES))
        if ptr is not None:
            return ptr, False
    return None, False


def _payload_source(root: Path, rel: str, ptr: tuple[str, int], hydrated: bool) -> Path | bytes | None:
    if hydrated:
        path = root / rel
        if ptr[1] >= MAX_POINTER_BYTES:
            return path
        indexed = _index_pointer(root, rel)
        if indexed is None or ptr[1] != len(indexed):
            return path
        data = path.read_bytes()
        if data != indexed:
            return data
    return gitcmd.lfs_object_path(root, ptr[0])


def make_lfs_pointer(oid: str, size: int) -> bytes:
    return LFS_VERSION_LINE + f"\noid sha256:{oid}\nsize {size}\n".encode("ascii")


def line_spans(text: bytes) -> list[bytes]:
    """1-based line addressing: each element keeps its line terminator."""
    return text.splitlines(keepends=True) if text else []


def credential_in_uri(uri: str) -> str | None:
    try:
        parts = urlsplit(uri)
    except ValueError:
        return "source.uri is not a parseable URI"
    if parts.username or parts.password or "@" in (parts.netloc or ""):
        return "source.uri carries userinfo"
    for key, _value in parse_qsl(parts.query, keep_blank_values=True):
        if key.lower() in CREDENTIAL_PARAMS:
            return f"source.uri carries a token-like or signing query parameter ({key})"
    if parts.fragment and re.search(r"(access_token|id_token|token)=", parts.fragment, re.I):
        return "source.uri fragment carries a token"
    return None


def iter_raw_files(root: Path, include_staging: bool = True, staging_dir: str = "staging", *, check_type: bool = False, include_legacy: bool = False) -> tuple[list[str], list[str]]:
    """(envelopes, payloads) store-relative POSIX paths, sorted.

    Legacy ``*.raw.md`` pages (see ``legacy_raw``) are ordinary pages and are omitted
    unless ``include_legacy`` is set.
    """
    envelopes: list[str] = []
    payloads: list[str] = []
    root = Path(root)
    staging = Path(staging_dir)
    # Skip aliases of named evidence but still diagnose misnamed raw envelopes.
    captures = store_raw_captures(root, include_typed=False) if check_type else None
    legacy = legacy_raw.legacy_pages(root) if not include_legacy else frozenset()
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        here = Path(dirpath)
        rel_dir = here.relative_to(root)
        if rel_dir == Path("."):
            dirnames[:] = [d for d in dirnames if d not in SKIP_WALK]
        dirnames[:] = [
            d for d in dirnames
            if (include_staging or rel_dir / d != staging) and not (here / d).is_symlink()
        ]
        for name in filenames:
            rel = (rel_dir / name).as_posix()
            if name.endswith(".raw.md"):
                if rel not in legacy:
                    envelopes.append(rel)
            elif name.endswith(".raw.blob"):
                payloads.append(rel)
            elif captures is not None and name.endswith(".md"):
                path = here / name
                try:
                    st = path.lstat()
                    if stat.S_ISREG(st.st_mode) and not captures.aliased_by(st) and is_raw_type(read_header(path)):
                        envelopes.append(rel)
                except (FrontmatterError, OSError, UnicodeError):
                    # Malformed Markdown is diagnosed by the normal page checks.
                    continue
    return sorted(envelopes), sorted(payloads)


def is_raw_path(path: str, root: Path | None = None) -> bool:
    """True for a raw name; with ``root`` a legacy ``*.raw.md`` page is an ordinary page."""
    name = path.rsplit("/", 1)[-1]
    if name.endswith(".raw.md") and root is not None and path in legacy_raw.legacy_pages(Path(root)):
        return False
    return name.endswith(".raw.md") or name.endswith(".raw.blob")


# ---------------------------------------------------------------- receipts


@dataclass
class Receipt:
    path: str
    data: dict[str, Any]
    size: int


def load_receipts(root: Path) -> tuple[dict[str, Receipt], list[dict[str, Any]]]:
    """Index ``.atlas/receipts/YYYY/<receipt_id>.receipt.json`` by receipt_id.

    Returns (receipts, problems). Problems are findings-ready dicts (path, msg).
    """
    base = Path(root) / RECEIPTS_DIR
    receipts: dict[str, Receipt] = {}
    problems: list[dict[str, Any]] = []
    if has_symlink_component(Path(root), RECEIPTS_DIR):
        problems.append({"path": RECEIPTS_DIR, "msg": f"receipts directory {UNSAFE_PATH}"})
        return receipts, problems
    if not base.is_dir():
        return receipts, problems
    for path in sorted(base.rglob("*")):
        rel = path.relative_to(root).as_posix()
        if path.is_symlink():
            problems.append({"path": rel, "msg": f"receipt path {UNSAFE_PATH}"})
            continue
        if not regular_file(path):
            continue
        if path.name.endswith(".receipt.json.sig"):
            problems.append({"path": rel, "msg": "detached receipt signature sidecars are invalid in receipt_version 1"})
            continue
        if not path.name.endswith(".receipt.json"):
            continue
        with path.open("rb") as source:
            raw = source.read(MAX_RECEIPT_BYTES + 1)
        if len(raw) > MAX_RECEIPT_BYTES:
            problems.append({"path": rel, "msg": f"receipt exceeds {MAX_RECEIPT_BYTES} bytes"})
            continue
        try:
            data = json.loads(raw.decode("utf-8"), object_pairs_hook=_unique_json_pairs)
        except (UnicodeDecodeError, ValueError):
            problems.append({"path": rel, "msg": "receipt is not valid UTF-8 JSON"})
            continue
        if not isinstance(data, dict):
            problems.append({"path": rel, "msg": "receipt must be a JSON object"})
            continue
        rid = str(data.get("receipt_id") or "")
        if rel != receipt_path_for(data):
            problems.append({"path": rel, "msg": f"receipt path must be {RECEIPTS_DIR}/<issued_at UTC year>/{rid}.receipt.json"})
        if rid in receipts:
            problems.append({"path": rel, "msg": "duplicate receipt_id"})
        if rid:
            receipts[rid] = Receipt(rel, data, len(raw))
    return receipts, problems


def invalid_receipt_ids(problems: list[dict[str, Any]]) -> set[str]:
    suffix = ".receipt.json"
    return {
        name[:-len(suffix)]
        for problem in problems
        if (name := Path(str(problem.get("path") or "")).name).endswith(suffix)
    }


def receipt_path_for(receipt: dict[str, Any]) -> str:
    try:
        year = timestamp(receipt.get("issued_at")).year
    except ValueError:
        return ""
    return f"{RECEIPTS_DIR}/{year:04d}/{receipt.get('receipt_id')}.receipt.json"


def receipt_location_matches(root: Path, env: Envelope, rec: Receipt) -> bool:
    from .redirects import resolve_path

    artifact = rec.data.get("artifact_path")
    return rec.size <= MAX_RECEIPT_BYTES and rec.path == receipt_path_for(rec.data) and isinstance(artifact, str) and (
        artifact == env.path or resolve_path(root, artifact) == env.path
    )


# ---------------------------------------------------------------- attributes


def _attr_lines(text: str) -> list[tuple[str, list[str]]]:
    rows: list[tuple[str, list[str]]] = []
    for line in text.splitlines():
        s = line.strip()
        if not s or s.startswith("#"):
            continue
        parts = s.split()
        rows.append((parts[0], parts[1:]))
    return rows


def attribute_problems(root: Path, raw_paths: list[str], require_lines: bool) -> list[tuple[str, str]]:
    """(path, msg) pairs for the storage boundary (RAW-ATTRIBUTES)."""
    problems: list[tuple[str, str]] = []
    ga = Path(root) / ".gitattributes"
    text = ga.read_text(encoding="utf-8", errors="replace") if regular_file(ga) else ""
    if require_lines:
        present = set(text.splitlines())
        for line in RAW_GITATTRIBUTES:
            if line not in present:
                problems.append((".gitattributes", f"root .gitattributes must contain the exact line {line!r}"))
    probes = ["sample.raw.md", "sample.raw.blob", *(p for p in raw_paths if is_raw_path(p))]
    if gitcmd.is_repo(root):
        # Check overrides even in empty folders, before their first capture.
        for directory, dirs, files in os.walk(root, followlinks=False):
            dirs[:] = [d for d in dirs if d not in SKIP_WALK]
            if ".gitattributes" not in files:
                continue
            folder = Path(directory).relative_to(root)
            attrs_file = Path(directory) / ".gitattributes"
            if not regular_file(attrs_file):
                problems.append(((folder / ".gitattributes").as_posix(), "unsafe attributes file"))
                continue
            probes.extend((folder / name).as_posix() for name in ("sample.raw.md", "sample.raw.blob"))
            for pattern, _ in _attr_lines(attrs_file.read_text(encoding="utf-8", errors="replace")):
                sample = pattern.lstrip("/").replace("**/", "").replace("*", "sample").replace("?", "x")
                if ".." in Path(sample).parts:
                    continue
                if is_raw_path(sample):
                    probes.append((folder / sample).as_posix())
                prefix = sample.rpartition("/")[0]
                for name in ("sample.raw.md", "sample.raw.blob"):
                    probes.append((folder / prefix / name).as_posix())
        probes = list(dict.fromkeys(probes))
        try:
            attrs = gitcmd.check_attr(root, probes, ("filter", "text", "diff", "merge"))
        except gitcmd.GitError as e:
            return problems + [(".gitattributes", f"git check-attr failed: {e}")]
        for path in probes:
            a = attrs.get(path, {})
            if path.endswith(".raw.md"):
                if a.get("filter") != "unset" or a.get("text") != "unset":
                    problems.append((path, f"git check-attr shows filter={a.get('filter')} text={a.get('text')} (expected unset/unset)"))
            elif a.get("text") != "unset" or any(a.get(k) != "lfs" for k in ("filter", "diff", "merge")):
                problems.append((path, "git check-attr expected filter=lfs diff=lfs merge=lfs -text"))
    else:
        rows = _attr_lines(text)
        for path in probes:
            name = path.rsplit("/", 1)[-1]
            state: dict[str, str] = {}
            for pattern, attrs_ in rows:
                pat = pattern.lstrip("/")
                target = path if "/" in pat else name
                if not (fnmatch.fnmatchcase(target, pat) or fnmatch.fnmatchcase(path, pat.replace("**/", ""))):
                    continue
                for attr in attrs_:
                    if attr.startswith("-"):
                        state[attr[1:]] = "unset"
                    elif "=" in attr:
                        k, v = attr.split("=", 1)
                        state[k] = v
                    elif attr.startswith("!"):
                        state.pop(attr[1:], None)
                    else:
                        state[attr] = "set"
            if path.endswith(".raw.md"):
                if state.get("filter") != "unset" or state.get("text") != "unset":
                    problems.append((path, f".gitattributes resolves filter={state.get('filter')} text={state.get('text')} (expected unset/unset)"))
            elif state.get("text") != "unset" or any(state.get(k) != "lfs" for k in ("filter", "diff", "merge")):
                problems.append((path, ".gitattributes expected filter=lfs diff=lfs merge=lfs -text"))
    # De-duplicate probe noise: only report sample probes when no real path covers it.
    seen: set[tuple[str, str]] = set()
    out: list[tuple[str, str]] = []
    for item in problems:
        if item not in seen:
            seen.add(item)
            out.append(item)
    return out


# ---------------------------------------------------------------- immutability


def mutation_problems(root: Path) -> list[tuple[str, str]]:
    """Published raw envelopes/payloads changed or deleted outside identical-blob relocation."""
    if not gitcmd.is_repo(root) or gitcmd.head_commit(root) is None:
        return []
    specs = [":(glob)**/*.raw.md", ":(glob)**/*.raw.blob", f":(glob){RECEIPTS_DIR}/**/*.receipt.json"]
    problems: list[tuple[str, str]] = []
    try:
        log = gitcmd.out(
            root,
            "--no-replace-objects",
            "-c",
            "core.quotepath=off",
            "log",
            "--first-parent",
            "--full-history",
            "-m",
            "--diff-merges=first-parent",
            "--format=@@%H",
            "--name-status",
            "-M100%",
            "--diff-filter=MDRT",
            "--",
            *specs,
            env=gitcmd.NO_GRAFTS,
        )
        # A worktree diff of smudged payloads runs the LFS clean filter. Compare
        # those pointers via the index and stat instead, never via git diff.
        diff = ("-c", "core.quotepath=off", "diff", "--name-status", "-M100%", "--diff-filter=MDRT")
        staged = gitcmd.out(root, *diff, "--cached", "HEAD", "--", *specs)
        wt = gitcmd.out(root, *diff, "--", specs[0], specs[2])
        blobs = gitcmd.git(root, "ls-files", "-z", "--", specs[1]).stdout
        for entry in blobs.split(b"\0"):
            if not entry:
                continue
            rel = os.fsdecode(entry)
            if unsafe_path(root, rel) or not regular_file(root / rel):
                problems.append((rel, "published raw payload deleted or replaced in working tree"))
            else:
                pointer, hydrated = read_payload_pointer(root, rel)
                if not pointer or (not hydrated and (root / rel).read_bytes() != _index_pointer(root, rel)):
                    problems.append((rel, "published raw pointer modified in working tree"))
    except gitcmd.GitError as e:
        return [(".", f"cannot read Git history for raw immutability: {e}")]
    analysis = legacy_raw.analyse(root)
    legacy = analysis.exempt_paths
    commit = ""
    for line in log.splitlines():
        if line.startswith("@@"):
            commit = line[2:]
            continue
        path = line.split("\t")[1] if line.count("\t") else ""
        if (commit, path) in analysis.scan.events and path in legacy:
            continue  # history event on a legacy page: ordinary page, not raw evidence
        problems.extend(_status_problem(line, f"commit {commit[:10]}"))
    for where, text in (("index", staged), ("working tree", wt)):
        for line in text.splitlines():
            parts = line.split("\t")
            if len(parts) > 1 and parts[1] in legacy and parts[1] in analysis.scan.live:
                continue
            problems.extend(_status_problem(line, where))
    return problems


def _status_problem(line: str, where: str) -> list[tuple[str, str]]:
    if not line.strip():
        return []
    parts = line.split("\t")
    status = parts[0]
    if status.startswith("R"):
        score = status[1:] or "0"
        if score == "100" and len(parts) == 3:
            return []
        return [(parts[-1], f"raw file relocated with changed bytes ({parts[1]} -> {parts[-1]}) in {where}")]
    if status in ("M", "T"):
        return [(parts[1], f"published raw file modified in {where}")]
    if status == "D":
        return [(parts[1], f"published raw file deleted in {where} (no identical-blob relocation)")]
    return []


# ---------------------------------------------------------------- envelope checks


@dataclass
class RawReport:
    critical: list[dict[str, Any]] = field(default_factory=list)
    warnings: list[dict[str, Any]] = field(default_factory=list)
    info: list[dict[str, Any]] = field(default_factory=list)
    envelopes: dict[str, Envelope] = field(default_factory=dict)
    payload_pointers: int = 0
    verified_payloads: int = 0
    payload_paths: list[str] = field(default_factory=list)

    def add(self, f: dict[str, Any]) -> None:
        sev = f.get("severity")
        (self.critical if sev == "critical" else self.warnings if sev == "warning" else self.info).append(f)

    def summary(self) -> dict[str, int]:
        return {
            "envelopes": len(self.envelopes),
            "payload_pointers": self.payload_pointers,
            "verified_payloads": self.verified_payloads,
        }


def _payload_rel(envelope_rel: str, value: Any) -> str | None:
    if not isinstance(value, str) or not value.strip():
        return None
    v = value.strip().replace("\\", "/")
    if v.startswith("/") or ".." in v.split("/"):
        return None
    folder = envelope_rel.rsplit("/", 1)[0] if "/" in envelope_rel else ""
    if "/" in v:
        # Relative paths are page-relative; the contract requires the same folder.
        cand = f"{folder}/{v}" if folder else v
        return os.path.normpath(cand).replace("\\", "/")
    return f"{folder}/{v}" if folder else v


def representation_source(root: Path, env: Envelope, verify_lfs: bool = True) -> tuple[bytes | Path | None, str | None]:
    """Locate a representation, checking extraction metadata but not reading payload bytes."""
    rep = env.representation
    if rep in ("verbatim", "extracted"):
        return env.body, None
    extraction = env.meta.get("extraction") if isinstance(env.meta.get("extraction"), dict) else None
    if not extraction or not extraction.get("payload"):
        return None, "representation none has no addressable text"
    rel = _payload_rel(env.path, extraction.get("payload"))
    if rel is None:
        return None, "extraction.payload path is invalid"
    if unsafe_path(root, rel):
        return None, f"extraction payload {rel} {UNSAFE_PATH}"
    try:
        ptr, hydrated = read_payload_pointer(root, rel)
    except OSError:
        return None, f"extraction payload {rel} missing"
    if ptr is None:
        return None, f"extraction payload {rel} is not an LFS pointer"
    if "sha256:" + ptr[0] != extraction.get("content_hash") or ptr[1] > MAX_OBJECT_BYTES:
        return None, f"extraction payload {rel} pointer is corrupt"
    if not verify_lfs:
        return None, f"extraction payload {rel} object check {DEFERRED}"
    obj = _payload_source(Path(root), rel, ptr, hydrated)
    if isinstance(obj, bytes):
        if sha256_hex(obj) != ptr[0]:
            return None, f"extraction payload {rel} object is corrupt"
        return obj, None
    if obj is None or not regular_file(obj):
        return None, f"extraction payload {rel} is not hydrated"
    if obj.stat().st_size != ptr[1]:
        return None, f"extraction payload {rel} object is corrupt"
    return obj, None


def representation_text(root: Path, env: Envelope, verify_lfs: bool = True) -> tuple[bytes | None, str | None]:
    """Small representations only; larger ones must use streaming selector validation."""
    source, why = representation_source(root, env, verify_lfs)
    if isinstance(source, Path):
        with source.open("rb") as stream:
            data = stream.read(MAX_INLINE_BYTES + 1)
        if len(data) > MAX_INLINE_BYTES:
            return None, "large extraction requires streaming"
        if sha256_tag(data) != env.meta["extraction"]["content_hash"]:
            return None, "extraction payload is corrupt"
        return data, None
    return source, why


def utf8_ok(data: bytes) -> bool:
    try:
        data.decode("utf-8")
    except UnicodeDecodeError:
        return False
    return True


def _stream_sha256(path: Path) -> tuple[str, int]:
    h = hashlib.sha256()
    size = 0
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
            size += len(chunk)
    return h.hexdigest(), size


def check_envelope_fields(env: Envelope, limits: dict[str, Any]) -> list[tuple[str, str, str]]:
    """(code, severity, msg) for one parsed envelope's own shape, sizes and inline hashes."""
    out: list[tuple[str, str, str]] = []
    if len(env.frontmatter) > int(limits["frontmatter_max_bytes"]):
        out.append(("RAW-FRONTMATTER-OVERSIZE", "critical", f"frontmatter is {len(env.frontmatter)} bytes > {limits['frontmatter_max_bytes']}"))
    if len(env.body) > int(limits["inline_max_bytes"]):
        out.append(("RAW-OVERSIZE", "critical", f"inline body is {len(env.body)} bytes > {limits['inline_max_bytes']}"))
    meta = env.meta
    missing = [k for k in REQUIRED_FIELDS if k not in meta]
    if missing:
        out.append(("frontmatter", "critical", f"raw envelope missing required fields: {', '.join(missing)}"))
    if meta.get("type") != "raw" and "type" in meta:
        out.append(("frontmatter", "critical", f"raw envelope type must be 'raw' (found {meta.get('type')!r})"))
    for key, allowed in (("origin", ORIGINS), ("sensitivity", SENSITIVITIES), ("representation", REPRESENTATIONS), ("redaction", REDACTIONS)):
        if key in meta and meta.get(key) not in allowed:
            out.append(("frontmatter", "critical", f"{key} must be one of {', '.join(allowed)}"))
    if "captured_at" in meta:
        try:
            timestamp(meta["captured_at"], utc_only=True)
        except ValueError:
            out.append(("frontmatter", "critical", "captured_at must be an RFC 3339 UTC timestamp"))
    ch = meta.get("content_hash")
    if "content_hash" in meta and not (isinstance(ch, str) and HASH_RE.match(ch)):
        out.append(("frontmatter", "critical", "content_hash must be sha256:<64 lowercase hex>"))
    cb = meta.get("content_bytes")
    if "content_bytes" in meta and (not isinstance(cb, int) or isinstance(cb, bool) or cb < 0):
        out.append(("frontmatter", "critical", "content_bytes must be a non-negative integer"))
    if meta.get("redaction") == "transformed" and not meta.get("redaction_policy"):
        out.append(("frontmatter", "critical", "redaction transformed requires redaction_policy"))
    adm = meta.get("admission")
    if "admission" in meta:
        if not isinstance(adm, dict):
            out.append(("frontmatter", "critical", "admission must be a mapping"))
        else:
            for k in ("receipt_id", "security_domain", "policy_version"):
                if not adm.get(k):
                    out.append(("frontmatter", "critical", f"admission.{k} is required"))
            if adm.get("receipt_id") and not ULID_RE.match(str(adm["receipt_id"])):
                out.append(("frontmatter", "critical", "admission.receipt_id must be a 26-char Crockford ULID"))
    rep = meta.get("representation")
    extraction = meta.get("extraction")
    if rep in ("extracted", "none") and not meta.get("payload"):
        out.append(("frontmatter", "critical", f"representation {rep} requires payload"))
    if rep == "verbatim" and ("payload" in meta or "extraction" in meta):
        out.append(("frontmatter", "critical", "verbatim cannot declare a payload or extraction"))
    if isinstance(extraction, dict) and bool(extraction.get("payload")) != (rep == "none"):
        out.append(("frontmatter", "critical", "extraction.payload must be present only for an external extraction"))
    if rep == "extracted" and not isinstance(extraction, dict):
        out.append(("frontmatter", "critical", "representation extracted requires extraction"))
    if extraction is not None and isinstance(extraction, dict):
        if "extracted_at" in extraction:
            try:
                timestamp(extraction["extracted_at"], utc_only=True)
            except ValueError:
                out.append(("frontmatter", "critical", "extraction.extracted_at must be an RFC 3339 UTC timestamp"))
        ech = extraction.get("content_hash")
        if not (isinstance(ech, str) and HASH_RE.match(ech)):
            out.append(("frontmatter", "critical", "extraction.content_hash must be sha256:<64 lowercase hex>"))
    elif extraction is not None:
        out.append(("frontmatter", "critical", "extraction must be a mapping"))
    if isinstance(meta.get("source"), dict):
        uri = meta["source"].get("uri")
        if isinstance(uri, str) and uri:
            why = credential_in_uri(uri)
            if why:
                out.append(("RAW-SOURCE-CREDENTIAL", "critical", why))
    elif "source" in meta:
        out.append(("frontmatter", "critical", "source must be a mapping"))
    # Filename and hash8 binding.
    name = Path(env.path).name
    if not ENVELOPE_RE.fullmatch(name):
        out.append(("page_contract", "critical", "envelope filename must be YYYY-MM-DD-<slug>-<hash8>.raw.md"))
    elif isinstance(ch, str) and HASH_RE.match(ch) and name[-15:-7] != ch[7:15]:
        out.append(("RAW-HASH-MISMATCH", "critical", f"filename hash8 {name[-15:-7]} != content_hash prefix {ch[7:15]}"))
    # Inline hash bindings.
    if rep == "verbatim" and isinstance(ch, str):
        if sha256_tag(env.body) != ch:
            out.append(("RAW-HASH-MISMATCH", "critical", "sha256(inline body) != content_hash"))
        if isinstance(cb, int) and len(env.body) != cb:
            out.append(("RAW-HASH-MISMATCH", "critical", f"inline body is {len(env.body)} bytes != content_bytes {cb}"))
    elif rep == "extracted" and isinstance(extraction, dict):
        if sha256_tag(env.body) != extraction.get("content_hash"):
            out.append(("RAW-HASH-MISMATCH", "critical", "sha256(inline body) != extraction.content_hash"))
    elif rep == "none" and env.body:
        out.append(("RAW-HASH-MISMATCH", "critical", "representation none requires an empty body"))
    if not utf8_ok(env.body):
        out.append(("frontmatter", "critical", "raw envelope body must be valid UTF-8 (bytes are stored exactly as admitted)"))
    return out


def check_payloads(root: Path, env: Envelope, verify: bool, report: RawReport, receipt: Receipt | None = None, limits: dict[str, Any] | None = None) -> list[tuple[str, str, str]]:
    out: list[tuple[str, str, str]] = []
    meta = env.meta
    wanted: list[tuple[str, Any, str, int | None]] = []
    ch = str(meta.get("content_hash") or "")
    if meta.get("payload"):
        wanted.append(("payload", meta.get("payload"), ch, meta.get("content_bytes") if isinstance(meta.get("content_bytes"), int) else None))
    extraction = meta.get("extraction") if isinstance(meta.get("extraction"), dict) else None
    if extraction and extraction.get("payload"):
        wanted.append(("extraction.payload", extraction.get("payload"), str(extraction.get("content_hash") or ""), None))
    for label, value, want_hash, want_size in wanted:
        rel = _payload_rel(env.path, value)
        env_folder = env.path.rsplit("/", 1)[0] if "/" in env.path else ""
        rel_folder = rel.rsplit("/", 1)[0] if rel and "/" in rel else ""
        if rel is None or rel_folder != env_folder:
            out.append(("RAW-PAYLOAD-MISSING", "critical", f"{label} must name a .raw.blob in the envelope folder"))
            continue
        expected = env.stem + (".raw.blob" if label == "payload" else ".extracted.raw.blob")
        if value != expected:
            out.append(("RAW-PAYLOAD-MISSING", "critical", f"{label} must name {expected}"))
            continue
        report.payload_paths.append(rel)
        p = Path(root) / rel
        if unsafe_path(root, rel):
            out.append(("RAW-PAYLOAD-MISSING", "critical", f"{label} {rel} {UNSAFE_PATH}"))
            continue
        if not regular_file(p):
            out.append(("RAW-PAYLOAD-MISSING", "critical", f"{label} {rel} is absent"))
            continue
        ptr, hydrated = read_payload_pointer(root, rel)
        if ptr is None:
            out.append(("RAW-PAYLOAD-MISSING", "critical", f"{label} {rel} is not a Git LFS pointer"))
            continue
        report.payload_pointers += 1
        oid, size = ptr
        if receipt is not None:
            role = "original" if label == "payload" else "extraction"
            name = Path(rel).name
            original_path = str(Path(str(receipt.data.get("artifact_path") or "")).parent / name)
            items = [item for item in _receipt_payloads(receipt.data) if item.get("role") == role and item.get("path") in (name, original_path)]
            if len(items) != 1 or items[0].get("byte_size") != size:
                out.append(("RAW-HASH-MISMATCH", "critical", f"{label} pointer size or path does not match receipt payload"))
            ext = receipt.data.get("extraction")
            if role == "extraction" and (not isinstance(ext, dict) or ext.get("byte_size") != size):
                out.append(("RAW-HASH-MISMATCH", "critical", "extraction pointer size does not match receipt extraction"))
            approval = receipt.data.get("large_object_approval") if isinstance(receipt.data.get("large_object_approval"), dict) else {}
            threshold = int((limits or {}).get("approval_threshold_bytes") or 104857600)
            if size > MAX_OBJECT_BYTES:
                out.append(("ADM-RECEIPT-INVALID", "critical", f"{label} pointer exceeds the {MAX_OBJECT_BYTES}-byte absolute cap"))
            elif size > threshold and not approval.get("ref_id"):
                out.append(("ADM-RECEIPT-INVALID", "critical", f"{label} pointer needs large_object_approval.ref_id"))
        if want_hash[7:] != oid:
            out.append(("RAW-HASH-MISMATCH", "critical", f"{label} pointer oid != {('content_hash' if label == 'payload' else 'extraction.content_hash')}"))
        if want_size is not None and size != want_size:
            out.append(("RAW-HASH-MISMATCH", "critical", f"{label} pointer size {size} != content_bytes {want_size}"))
        if verify:
            obj = _payload_source(Path(root), rel, ptr, hydrated)
            if isinstance(obj, bytes):
                got, got_size = sha256_hex(obj), len(obj)
            elif obj is None or not regular_file(obj):
                out.append(("RAW-PAYLOAD-MISSING", "critical", f"{label} {rel}: LFS object {oid[:12]} is missing"))
                continue
            else:
                got, got_size = _stream_sha256(obj)
            if got != oid or got_size != size:
                out.append(("RAW-HASH-MISMATCH", "critical", f"{label} {rel}: LFS object {oid[:12]} is corrupt (sha256 or size mismatch)"))
                continue
            report.verified_payloads += 1
    return out


def _receipt_payloads(data: dict[str, Any]) -> list[dict[str, Any]]:
    """Mapping items of ``data["payloads"]``; empty for any malformed collection."""
    items = data.get("payloads")
    return [item for item in items if isinstance(item, dict)] if isinstance(items, list) else []


def check_receipt(
    env: Envelope,
    receipts: dict[str, Receipt],
    schema: dict[str, Any],
    invalid_ids: set[str] | None = None,
) -> list[tuple[str, str, str]]:
    out: list[tuple[str, str, str]] = []
    adm = env.meta.get("admission") if isinstance(env.meta.get("admission"), dict) else None
    if not adm or not adm.get("receipt_id"):
        return out
    rid = str(adm["receipt_id"])
    rec = receipts.get(rid)
    if rec is None:
        if invalid_ids and rid in invalid_ids:
            return []
        return [("RAW-RECEIPT-MISSING", "critical", f"no receipt {rid} under {RECEIPTS_DIR}/")]
    r = rec.data
    mismatches: list[str] = []
    expect = {
        "content_hash": env.meta.get("content_hash"),
        "byte_size": env.meta.get("content_bytes"),
        "security_domain": adm.get("security_domain"),
        "policy_version": adm.get("policy_version"),
        "sensitivity": env.meta.get("sensitivity"),
    }
    for key, value in expect.items():
        if r.get(key) != value:
            mismatches.append(key)
    if r.get("representation") is not None and r.get("representation") != env.meta.get("representation"):
        mismatches.append("representation")
    raw_cap = effective(schema)["raw"]
    if raw_cap.get("security_domain") and r.get("security_domain") != raw_cap.get("security_domain"):
        mismatches.append("security_domain (capabilities.raw)")
    atlas_id = schema.get("atlas_id")
    if not atlas_id or r.get("store_key") != atlas_id:
        mismatches.append("store_key (atlas_id)")
    extraction = env.meta.get("extraction") if isinstance(env.meta.get("extraction"), dict) else None
    rext = r.get("extraction") if isinstance(r.get("extraction"), dict) else None
    if extraction is not None and (not rext or not extraction.get("content_hash") or rext.get("content_hash") != extraction.get("content_hash")):
        mismatches.append("extraction.content_hash")
    if env.meta.get("representation") == "extracted" and (not rext or rext.get("byte_size") != len(env.body)):
        mismatches.append("extraction.byte_size")
    raw_payloads = r.get("payloads")
    if raw_payloads is not None and not (isinstance(raw_payloads, list) and all(isinstance(item, dict) for item in raw_payloads)):
        mismatches.append("payloads")
    roles = (["original"] if env.meta.get("payload") else []) + (["extraction"] if extraction and extraction.get("payload") else [])
    if sorted(str(item.get("role")) for item in _receipt_payloads(r)) != sorted(roles):
        mismatches.append("payloads (roles)")
    if rext and not extraction:
        mismatches.append("extraction")
    for item in _receipt_payloads(r):
        if item.get("role") == "original" and item.get("lfs_oid") != str(env.meta.get("content_hash") or "")[7:]:
            mismatches.append("payloads[original].lfs_oid")
        if item.get("role") == "extraction" and (not extraction or item.get("lfs_oid") != str(extraction.get("content_hash") or "")[7:]):
            mismatches.append("payloads[extraction].lfs_oid")
    if r.get("receipt_version") != 1:
        mismatches.append("receipt_version")
    sig = r.get("signature") if isinstance(r.get("signature"), dict) else {}
    if sig.get("mode") != "embedded" or not sig.get("value"):
        mismatches.append("signature (embedded only)")
    if mismatches:
        out.append(("ADM-RECEIPT-INVALID", "critical", f"receipt {rid} does not match the envelope: {', '.join(sorted(set(mismatches)))}"))
    if r.get("verdict") == "transformed" and env.meta.get("redaction") != "transformed":
        out.append(("RAW-REDACTION-UNDISCLOSED", "critical", f"receipt {rid} verdict transformed but envelope redaction is {env.meta.get('redaction')!r}"))
    threshold = int(raw_cap.get("approval_threshold_bytes") or 104857600)
    sizes = [env.meta.get("content_bytes"), r.get("byte_size")] + [p.get("byte_size") for p in _receipt_payloads(r)]
    biggest = max((s for s in sizes if isinstance(s, int) and not isinstance(s, bool)), default=0)
    approval = r.get("large_object_approval") if isinstance(r.get("large_object_approval"), dict) else {}
    if biggest > MAX_OBJECT_BYTES:
        out.append(("ADM-RECEIPT-INVALID", "critical", f"admitted object of {biggest} bytes exceeds the {MAX_OBJECT_BYTES}-byte absolute cap"))
    elif biggest > threshold and not approval.get("ref_id"):
        out.append(("ADM-RECEIPT-INVALID", "critical", f"admitted object of {biggest} bytes > {threshold} needs large_object_approval.ref_id in receipt {rid}"))
    if r.get("verdict") not in ("approved", "transformed"):
        out.append(("ADM-RECEIPT-INVALID", "critical", f"receipt {rid} verdict {r.get('verdict')!r} is not committable"))
    return out


def validate_store(
    root: Path,
    schema: dict[str, Any],
    *,
    verify_payloads: bool = False,
    store_key: str | None = None,
    staging_dir: str = "staging",
    include_staging: bool = True,
) -> RawReport:
    report = RawReport()
    root = Path(root)
    caps = effective(schema)["raw"]
    def mutations() -> list[tuple[str, str]]:
        found = mutation_problems(root)
        if include_staging:
            return found
        staging = Path(staging_dir)
        return [(path, msg) for path, msg in found if not Path(path).is_relative_to(staging)]

    envelopes, payloads = iter_raw_files(root, include_staging=include_staging, staging_dir=staging_dir, check_type=True)
    legacy = sorted(
        p for p in legacy_raw.legacy_pages(root)
        if include_staging or not Path(p).is_relative_to(Path(staging_dir))
    )
    if legacy:
        message = legacy_raw.finding_message(root)
        for path in legacy:
            report.add(finding(legacy_raw.LEGACY_CODE, "warning", path, message, store_key, blocking=False))
    if not envelopes and not payloads and not caps["enabled"]:
        # Published raw history still binds: deleting every raw file must not hide RAW-MUTATED.
        for path, msg in mutations():
            report.add(finding("RAW-MUTATED", "critical", path, msg, store_key))
        return report

    def add(code: str, severity: str, path: str, msg: str) -> None:
        if code == "frontmatter":
            report.add({"id": "frontmatter", "severity": "critical", "path": path, "msg": msg})
        else:
            report.add(finding(code, severity, path, msg, store_key))

    if (envelopes or payloads) and not caps["enabled"]:
        for p in [*envelopes, *payloads]:
            add("RAW-CAPABILITY-DISABLED", "critical", p, "raw content present while capabilities.raw.enabled is false")
    for path, msg in attribute_problems(root, [*envelopes, *payloads], require_lines=caps["enabled"]):
        add("RAW-ATTRIBUTES", "critical", path, msg)
    receipts, receipt_problems = load_receipts(root)
    invalid_ids = invalid_receipt_ids(receipt_problems)
    for prob in receipt_problems:
        add("ADM-RECEIPT-INVALID", "critical", prob["path"], prob["msg"])
    from .receipts import schema_errors

    for rec in receipts.values():
        errs = schema_errors(rec.data, root)
        if errs:
            add("ADM-RECEIPT-INVALID", "critical", rec.path, "receipt fails admission-receipt v1 schema: " + "; ".join(errs[:3]))
    for rel in envelopes:
        try:
            env = read_envelope(root, rel)
        except OSError as e:
            add("frontmatter", "critical", rel, f"unreadable raw envelope: {e}")
            continue
        if env.error:
            add("frontmatter", "critical", rel, env.error)
            continue
        report.envelopes[rel] = env
        for code, sev, msg in check_envelope_fields(env, caps):
            add(code, sev, rel, msg)
        adm = env.meta.get("admission") if isinstance(env.meta.get("admission"), dict) else {}
        rec = receipts.get(str(adm.get("receipt_id") or ""))
        if rec is not None and not receipt_location_matches(root, env, rec):
            add("ADM-RECEIPT-INVALID", "critical", rel, "receipt artifact_path does not name this envelope directly or through a redirect")
        for code, sev, msg in check_payloads(root, env, verify_payloads, report, rec, caps):
            add(code, sev, rel, msg)
        for code, sev, msg in check_receipt(env, receipts, schema, invalid_ids):
            add(code, sev, rel, msg)
    referenced = set(report.payload_paths)
    for p in payloads:
        if p not in referenced:
            if unsafe_path(root, p):
                add("RAW-PAYLOAD-MISSING", "critical", p, f"payload blob {UNSAFE_PATH}")
            else:
                ptr, _ = read_payload_pointer(root, p)
                if ptr is None:
                    add("RAW-PAYLOAD-MISSING", "critical", p, "payload blob is not a Git LFS pointer")
                elif ptr[1] > MAX_OBJECT_BYTES:
                    add("page_contract", "critical", p, f"payload pointer exceeds the {MAX_OBJECT_BYTES}-byte absolute cap")
            add("RAW-ORPHAN", "warning", p, "payload blob is not referenced by any envelope in its folder")
    for path, msg in mutations():
        add("RAW-MUTATED", "critical", path, msg)
    return report

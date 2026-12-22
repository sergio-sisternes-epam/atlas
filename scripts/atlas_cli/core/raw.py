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
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any
from urllib.parse import parse_qsl, urlsplit

import yaml

from . import gitcmd
from .capabilities import (
    RAW_GITATTRIBUTES,
    effective,
    finding,
)
from .paths import has_symlink_component, join_under, regular_file

ENVELOPE_RE = re.compile(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}-[a-z0-9][a-z0-9-]{0,79}-[0-9a-f]{8}\.raw\.md$")
HASH_RE = re.compile(r"^sha256:[0-9a-f]{64}$")
ULID_RE = re.compile(r"^[0-9A-HJKMNP-TV-Z]{26}$")
OID_RE = re.compile(r"^[0-9a-f]{64}$")
DATE_TIME_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$")
LFS_VERSION_LINE = b"version https://git-lfs.github.com/spec/v1"
MAX_POINTER_BYTES = 200
MAX_RECEIPT_BYTES = 8192
MAX_OBJECT_BYTES = 2 * 1024**3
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


_NoTimestampLoader.yaml_implicit_resolvers = {
    key: [(tag, rx) for tag, rx in resolvers if tag != "tag:yaml.org,2002:timestamp"]
    for key, resolvers in yaml.SafeLoader.yaml_implicit_resolvers.items()
}


def load_yaml(text: str) -> Any:
    return yaml.load(text, Loader=_NoTimestampLoader)  # noqa: S506 - SafeLoader subclass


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


def read_envelope(root: Path, rel_path: str) -> Envelope:
    if unsafe_path(root, rel_path):
        return Envelope(path=rel_path, data=b"", error=f"raw envelope {UNSAFE_PATH}")
    return parse_envelope(rel_path, (Path(root) / rel_path).read_bytes())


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


def _index_pointer(root: Path, rel_path: str) -> tuple[str, int] | None:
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
    return parse_lfs_pointer(data.stdout) if data.returncode == 0 else None


def read_payload_pointer(root: Path, rel_path: str) -> tuple[tuple[str, int] | None, bool]:
    """``((oid, size) | None, hydrated)`` for a ``.raw.blob`` in the working tree.

    A worktree pointer is used as-is. A normal ``git lfs`` checkout replaces the
    pointer with payload bytes: those are accepted only when the file is tracked
    with a valid index pointer *and* the bytes hash to that pointer's oid and size
    (``hydrated`` is then true). Modified hydrated files and untracked non-pointer
    blobs yield ``None``.
    """
    path = Path(root) / rel_path
    with path.open("rb") as fh:
        ptr = parse_lfs_pointer(fh.read(MAX_POINTER_BYTES))
    if ptr is not None:
        return ptr, False
    tracked = _index_pointer(root, rel_path)
    if tracked is None or path.stat().st_size != tracked[1]:
        return None, False
    got, got_size = _stream_sha256(path)
    if got != tracked[0] or got_size != tracked[1]:
        return None, False
    return tracked, True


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


def iter_raw_files(root: Path, include_staging: bool = True, staging_dir: str = "staging") -> tuple[list[str], list[str]]:
    """(envelopes, payloads) store-relative POSIX paths, sorted."""
    envelopes: list[str] = []
    payloads: list[str] = []
    root = Path(root)
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        here = Path(dirpath)
        rel_dir = here.relative_to(root)
        if rel_dir == Path("."):
            dirnames[:] = [d for d in dirnames if d not in SKIP_WALK and (include_staging or d != staging_dir)]
        dirnames[:] = [d for d in dirnames if not os.path.islink(os.path.join(dirpath, d))]
        for name in filenames:
            rel = (rel_dir / name).as_posix()
            if name.endswith(".raw.md"):
                envelopes.append(rel)
            elif name.endswith(".raw.blob"):
                payloads.append(rel)
    return sorted(envelopes), sorted(payloads)


def is_raw_path(path: str) -> bool:
    name = path.rsplit("/", 1)[-1]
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
        raw = path.read_bytes()
        try:
            data = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError):
            problems.append({"path": rel, "msg": "receipt is not valid UTF-8 JSON"})
            continue
        if not isinstance(data, dict):
            problems.append({"path": rel, "msg": "receipt must be a JSON object"})
            continue
        rid = str(data.get("receipt_id") or "")
        expected_name = f"{rid}.receipt.json"
        year = str(data.get("issued_at") or "")[:4]
        if path.name != expected_name or path.parent.name != year or path.parent.parent != base:
            problems.append({"path": rel, "msg": f"receipt path must be {RECEIPTS_DIR}/<issued_at year>/{expected_name}"})
        if len(raw) > MAX_RECEIPT_BYTES:
            problems.append({"path": rel, "msg": f"receipt exceeds {MAX_RECEIPT_BYTES} bytes"})
        if rid:
            receipts[rid] = Receipt(rel, data, len(raw))
    return receipts, problems


def receipt_path_for(receipt: dict[str, Any]) -> str:
    return f"{RECEIPTS_DIR}/{str(receipt.get('issued_at') or '')[:4]}/{receipt.get('receipt_id')}.receipt.json"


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
    text = ga.read_text(encoding="utf-8", errors="replace") if ga.is_file() else ""
    if require_lines:
        present = set(text.splitlines())
        for line in RAW_GITATTRIBUTES:
            if line not in present:
                problems.append((".gitattributes", f"root .gitattributes must contain the exact line {line!r}"))
    probes = ["sample.raw.md", "sample.raw.blob", *raw_paths]
    if gitcmd.is_repo(root):
        try:
            attrs = gitcmd.check_attr(root, probes, ("filter", "text"))
        except gitcmd.GitError as e:
            return problems + [(".gitattributes", f"git check-attr failed: {e}")]
        for path in probes:
            a = attrs.get(path, {})
            if path.endswith(".raw.md"):
                if a.get("filter") != "unset" or a.get("text") != "unset":
                    problems.append((path, f"git check-attr shows filter={a.get('filter')} text={a.get('text')} (expected unset/unset)"))
            elif a.get("filter") != "lfs" or a.get("text") != "unset":
                problems.append((path, f"git check-attr shows filter={a.get('filter')} text={a.get('text')} (expected lfs/unset)"))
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
            elif state.get("filter") != "lfs" or state.get("text") != "unset":
                problems.append((path, f".gitattributes resolves filter={state.get('filter')} text={state.get('text')} (expected lfs/unset)"))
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
    specs = [":(glob)**/*.raw.md", ":(glob)**/*.raw.blob"]
    problems: list[tuple[str, str]] = []
    try:
        log = gitcmd.out(
            root,
            "-c",
            "core.quotepath=off",
            "log",
            "--format=@@%H",
            "--name-status",
            "-M100%",
            "--diff-filter=MDRT",
            "--",
            *specs,
        )
        wt = gitcmd.out(
            root, "-c", "core.quotepath=off", "diff", "--name-status", "-M100%", "--diff-filter=MDRT", "HEAD", "--", *specs
        )
    except gitcmd.GitError as e:
        return [(".", f"cannot read Git history for raw immutability: {e}")]
    commit = ""
    for line in log.splitlines():
        if line.startswith("@@"):
            commit = line[2:12]
            continue
        problems.extend(_status_problem(line, f"commit {commit}"))
    for line in wt.splitlines():
        problems.extend(_status_problem(line, "working tree"))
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


def representation_text(root: Path, env: Envelope, verify_lfs: bool = True) -> tuple[bytes | None, str | None]:
    """Bytes of the declared representation (inline body or local extraction object).

    Returns (bytes, None) or (None, reason). Never downloads. With ``verify_lfs``
    false the extraction object is never opened: the reason names ``DEFERRED``.
    """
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
    if not verify_lfs:
        return None, f"extraction payload {rel} object check {DEFERRED}"
    obj = gitcmd.lfs_object_path(Path(root), ptr[0])
    if obj is None or not obj.is_file():
        if not hydrated:
            return None, f"extraction payload {rel} is not hydrated"
        obj = Path(root) / rel
    data = obj.read_bytes()
    if len(data) != ptr[1] or sha256_hex(data) != ptr[0]:
        return None, f"extraction payload {rel} object is corrupt"
    return data, None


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
    if "captured_at" in meta and not (isinstance(meta["captured_at"], str) and DATE_TIME_RE.match(meta["captured_at"])):
        out.append(("frontmatter", "critical", "captured_at must be an RFC 3339 timestamp"))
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
    if rep == "extracted" and not isinstance(extraction, dict):
        out.append(("frontmatter", "critical", "representation extracted requires extraction"))
    if extraction is not None and isinstance(extraction, dict):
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
    if not ENVELOPE_RE.match(name):
        out.append(("RAW-HASH-MISMATCH", "critical", "envelope filename must be YYYY-MM-DD-<slug>-<hash8>.raw.md"))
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
        if not rel.endswith(".raw.blob"):
            out.append(("RAW-PAYLOAD-MISSING", "critical", f"{label} {rel} is not a .raw.blob"))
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
                out.append(("RAW-OVERSIZE", "critical", f"{label} pointer exceeds the {MAX_OBJECT_BYTES}-byte absolute cap"))
            elif size > threshold and not approval.get("ref_id"):
                out.append(("RAW-OVERSIZE", "critical", f"{label} pointer needs large_object_approval.ref_id"))
        if want_hash[7:] != oid:
            out.append(("RAW-HASH-MISMATCH", "critical", f"{label} pointer oid != {('content_hash' if label == 'payload' else 'extraction.content_hash')}"))
        if want_size is not None and size != want_size:
            out.append(("RAW-HASH-MISMATCH", "critical", f"{label} pointer size {size} != content_bytes {want_size}"))
        if verify:
            obj = gitcmd.lfs_object_path(Path(root), oid)
            if (obj is None or not obj.is_file()) and hydrated:
                obj = p
            if obj is None or not obj.is_file():
                out.append(("RAW-PAYLOAD-MISSING", "critical", f"{label} {rel}: LFS object {oid[:12]} is missing"))
                continue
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


def check_receipt(env: Envelope, receipts: dict[str, Receipt], schema: dict[str, Any]) -> list[tuple[str, str, str]]:
    out: list[tuple[str, str, str]] = []
    adm = env.meta.get("admission") if isinstance(env.meta.get("admission"), dict) else None
    if not adm or not adm.get("receipt_id"):
        return out
    rid = str(adm["receipt_id"])
    rec = receipts.get(rid)
    if rec is None:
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
    if atlas_id and r.get("store_key") != atlas_id:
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
        out.append(("RAW-RECEIPT-MISSING", "critical", f"receipt {rid} does not match the envelope: {', '.join(sorted(set(mismatches)))}"))
    if r.get("verdict") == "transformed" and env.meta.get("redaction") != "transformed":
        out.append(("RAW-REDACTION-UNDISCLOSED", "critical", f"receipt {rid} verdict transformed but envelope redaction is {env.meta.get('redaction')!r}"))
    threshold = int(raw_cap.get("approval_threshold_bytes") or 104857600)
    sizes = [env.meta.get("content_bytes")] + [p.get("byte_size") for p in _receipt_payloads(r)]
    biggest = max((s for s in sizes if isinstance(s, int) and not isinstance(s, bool)), default=0)
    approval = r.get("large_object_approval") if isinstance(r.get("large_object_approval"), dict) else {}
    if biggest > MAX_OBJECT_BYTES:
        out.append(("RAW-OVERSIZE", "critical", f"admitted object of {biggest} bytes exceeds the {MAX_OBJECT_BYTES}-byte absolute cap"))
    elif biggest > threshold and not approval.get("ref_id"):
        out.append(("RAW-OVERSIZE", "critical", f"admitted object of {biggest} bytes > {threshold} needs large_object_approval.ref_id in receipt {rid}"))
    if r.get("verdict") not in ("approved", "transformed"):
        out.append(("RAW-RECEIPT-MISSING", "critical", f"receipt {rid} verdict {r.get('verdict')!r} is not committable"))
    return out


def validate_store(
    root: Path,
    schema: dict[str, Any],
    *,
    verify_payloads: bool = False,
    store_key: str | None = None,
    staging_dir: str = "staging",
) -> RawReport:
    report = RawReport()
    root = Path(root)
    caps = effective(schema)["raw"]
    envelopes, payloads = iter_raw_files(root)
    if not envelopes and not payloads and not caps["enabled"]:
        # Published raw history still binds: deleting every raw file must not hide RAW-MUTATED.
        for path, msg in mutation_problems(root):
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
    for prob in receipt_problems:
        add("RAW-RECEIPT-MISSING", "critical", prob["path"], prob["msg"])
    from .receipts import schema_errors

    for rec in receipts.values():
        errs = schema_errors(rec.data)
        if errs:
            add("RAW-RECEIPT-MISSING", "critical", rec.path, "receipt fails admission-receipt v1 schema: " + "; ".join(errs[:3]))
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
            add("RAW-RECEIPT-MISSING", "critical", rel, "receipt artifact_path does not name this envelope directly or through a redirect")
        for code, sev, msg in check_payloads(root, env, verify_payloads, report, rec, caps):
            add(code, sev, rel, msg)
        for code, sev, msg in check_receipt(env, receipts, schema):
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
                    add("RAW-OVERSIZE", "critical", p, f"payload pointer exceeds the {MAX_OBJECT_BYTES}-byte absolute cap")
            add("RAW-ORPHAN", "warning", p, "payload blob is not referenced by any envelope in its folder")
    for path, msg in mutation_problems(root):
        add("RAW-MUTATED", "critical", path, msg)
    return report

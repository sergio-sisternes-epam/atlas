"""``atlas ingest``: prepare one local SGM(R) chain for trusted publication.

Flow (receipt-and-storage contract section 3): private workspace outside the
store -> King's Guard admission (``atlas-raw-admission admit``) or a pre-admitted
bundle -> Atlas verification of envelope, payload pointers, LFS objects and the
signed receipt -> dedup on (store_key, security_domain, sha256(admitted bytes))
-> complete memory, gist and schema in a private checkout, then exchange it
atomically with the live checkout. Nothing is pushed.

Exit codes: 0 prepared locally (or deduplicated); 2 usage; 3 refused (capability,
attributes, store state); 4 admission denied or verification failed;
5 admission unavailable.
"""

from __future__ import annotations

import datetime as dt
import io
import json
import os
import re
import shutil
import subprocess
import tempfile
from collections.abc import Callable
from contextlib import nullcontext, redirect_stdout
from pathlib import Path
from typing import Any

import yaml

from ..core import capabilities, fleet_policy, gitcmd, ingest_workspace, provenance, raw, receipts
from ..core.capabilities import effective
from ..core.compile_v015 import mesh_context
from ..core.deployment import deployment, trusted_command
from ..core.frontmatter import legacy_entries
from ..core.overlay import merge_overlays
from ..core.paths import INGEST_WORKSPACE_PREFIX, has_symlink_component, iter_concept_md, join_under, raw_alias, regular_file, store_root
from ..core.recall_config import schema_version
from ..core.schema import compute_stamp_shape, contract_filename, load_schema, staging_dir_name

SLUG_RE = re.compile(r"^[a-z0-9][a-z0-9-]{0,79}$")
ADMISSION_ENV = "ATLAS_RAW_ADMISSION_CMD"
ADMISSION_DIAGNOSTIC_CODES = frozenset(
    {
        "ADM-ATTRIBUTES",
        "ADM-RAW-DISABLED",
        "ADM-RAW-MUTATION",
        "ADM-FRONTMATTER-OVERSIZE",
        "ADM-INLINE-OVERSIZE",
        "ADM-RECEIPT-MISMATCH",
        "ADM-NOT-LFS-POINTER",
        "ADM-LFS-OBJECT-MISSING",
        "ADM-LFS-SIZE",
        "ADM-RECEIPT-MISSING",
        "ADM-RECEIPT-INVALID",
        "ADM-UNSIGNED",
        "ADM-SIGNATURE-INVALID",
        "ADM-SIGNER-UNTRUSTED",
        "ADM-POLICY-UNKNOWN",
        "ADM-POLICY-EXPIRED",
        "ADM-RECEIPT-STALE",
        "ADM-RECEIPT-FUTURE",
        "ADM-VERDICT",
        "ADM-REDACTION-UNDISCLOSED",
        "ADM-OVER-THRESHOLD-UNAPPROVED",
        "ADM-LOCKED",
        "ADM-BUDGET-EXCEEDED",
        "ADM-INTERNAL",
    }
)


class IngestError(Exception):
    def __init__(self, code: int, finding: str, msg: str) -> None:
        super().__init__(msg)
        self.exit_code = code
        self.finding = finding


def _emit(as_json: bool, payload: dict[str, Any]) -> None:
    if as_json:
        print(json.dumps(payload, indent=2))
        return
    if payload.get("ok"):
        if payload.get("deduplicated"):
            print(f"atlas ingest — deduplicated: {payload['envelope']}")
        else:
            print(f"atlas ingest — prepared {payload['envelope']} (receipt {payload['receipt']})")
            for p in payload.get("payloads") or []:
                print(f"  payload: {p}")
        if payload.get("commit"):
            print(f"commit: {payload['commit']}")
        print(f"{payload['handoff']['state']}; not pushed")
    else:
        print(f"atlas ingest — FAIL [{payload.get('code')}]: {payload.get('error')}")


def admission_command(root: Path, flag: str | None) -> list[str]:
    try:
        command = trusted_command(root, "raw_admission", ADMISSION_ENV)
    except ValueError as e:
        raise IngestError(5, "ADM-INTERNAL", f"untrusted admission command: {e}") from e
    if flag and flag != str(command):
        raise IngestError(5, "ADM-INTERNAL", "--admission-cmd differs from trusted deployment")
    return [str(command)]


def _trusted_signers(root: Path, requested: str | None) -> Path:
    try:
        return receipts.trusted_signers(root, requested)
    except ValueError as e:
        raise IngestError(4, "ADM-SIGNER-UNTRUSTED", f"receipt signature unchecked: {e}") from e


def _require_signature(root: Path, data: dict[str, Any], requested: str | None) -> None:
    ok, code, msg = receipts.verify_signature(data, _trusted_signers(root, requested))
    if not ok:
        raise IngestError(4, code, msg)


def _ingest_schema(root: Path) -> dict[str, Any]:
    schema, err = load_schema(root)
    if schema is None:
        raise IngestError(3, "schema_present", err or "missing contract")
    name = contract_filename(root) or "CONTRACT.json"
    _, stamp_error = compute_stamp_shape(name, schema)
    if stamp_error:
        raise IngestError(3, "stamp_shape", stamp_error)
    merged, issues, _ = merge_overlays(schema, root)
    issues += capabilities.validate(schema, name) + capabilities.validate(merged, name)
    if issues:
        raise IngestError(3, issues[0]["id"], issues[0]["msg"])
    if merged.get("capabilities") != schema.get("capabilities"):
        raise IngestError(3, "schema_v2", "an overlay cannot change raw admission capabilities")
    return merged


def _preflight(root: Path) -> dict[str, Any]:
    schema = _ingest_schema(root)
    caps = effective(schema)["raw"]
    if not caps["enabled"]:
        raise IngestError(3, "RAW-CAPABILITY-DISABLED", "capabilities.raw.enabled is false; raw ingestion is refused")
    if not gitcmd.is_repo(root):
        raise IngestError(3, "RAW-ATTRIBUTES", "raw ingestion needs the store to be a Git repository root")
    store = schema.get("atlas_id")
    try:
        grants = deployment(root).get("raw_ingest_stores")
    except ValueError as e:
        raise IngestError(3, "ADM-RAW-DISABLED", str(e)) from e
    if not isinstance(store, str) or not store or not isinstance(grants, dict) or grants.get(store) != caps["security_domain"]:
        raise IngestError(3, "ADM-RAW-DISABLED", "store and security domain are not enabled for raw admission in the deployment")
    state = fleet_policy.load_state(store, None, root, dt.datetime.now(dt.timezone.utc), write_cache=False)
    if state.unknown_reason or (state.binding and not state.entry):
        raise IngestError(3, "ADM-POLICY-UNKNOWN", "cannot establish store confidentiality")
    if (state.entry or {}).get("confidentiality_boundary") == "confidential_local_only" or schema.get("confidentiality_boundary") == "confidential_local_only":
        raise IngestError(3, "ADM-RAW-DISABLED", "confidential local stores cannot ingest raw content")
    problems = raw.attribute_problems(root, [], require_lines=True)
    if problems:
        raise IngestError(3, "RAW-ATTRIBUTES", "; ".join(f"{p}: {m}" for p, m in problems))
    return schema


def _graph_gate(root: Path, schema: dict[str, Any], chain: dict[str, str]) -> None:
    from . import validate

    store = schema["atlas_id"]
    version = schema_version(schema)
    report = raw.validate_store(root, schema, verify_payloads=True, store_key=store)
    problems = list(report.critical)
    if not problems:
        pages = list(iter_concept_md(root, staging_dir_name(schema)))
        problems, _, referenced = provenance.check_store(
            root, pages, report.envelopes, store, verify_payloads=True, page_schema_version=version,
        )
        if set(report.envelopes) - referenced or any(f["id"] == "RAW-ORPHAN" for f in report.warnings):
            raise IngestError(4, "RAW-ORPHAN", "an orphan cannot be handed to the publisher")
    if problems:
        raise IngestError(4, problems[0]["id"], "store-side verification failed: " + "; ".join(f"{f['id']} {f['path']}: {f['msg']}" for f in problems))
    for key, kinds, edge, target in (
        ("memory", validate.GIST_PARENT_TYPES, "derived_from", "raw"),
        ("gist", {"gist"}, "derived_from", "memory"),
        ("schema", {"schema"}, "related", "gist"),
    ):
        meta = provenance.page_meta(root / chain[key], version)
        if meta.get("type") not in kinds or not _has_edge(meta, edge, chain[target]):
            raise IngestError(4, "page_contract", f"incomplete {key} layer")
    output = io.StringIO()
    with redirect_stdout(output):
        result = validate.run(str(root), as_json=True, dry_run=True, verify_payloads=True)
    if result != 0:
        raise IngestError(4, "validation", f"graph validation failed (compile exit {result})")
    if any(f.get("id") == "RAW-ORPHAN" for f in json.loads(output.getvalue())["warnings"]):
        raise IngestError(4, "RAW-ORPHAN", "compile found an orphan")


def _has_edge(meta: dict, kind: str, target: str) -> bool:
    return any(isinstance(item, dict) and item.get("kind") == kind and item.get("path") == target
               for item in meta.get("relates_to") or [])


def _find_duplicate(root: Path, content_hash: str, domain: str | None, staging: str) -> str | None:
    envelopes, _ = raw.iter_raw_files(root)
    for rel in envelopes:
        if Path(rel).is_relative_to(Path(staging)):
            continue
        try:
            env = raw.read_envelope(root, rel)
        except OSError:
            continue
        adm = env.meta.get("admission") if isinstance(env.meta.get("admission"), dict) else {}
        if env.content_hash == content_hash and (domain is None or adm.get("security_domain") == domain):
            return rel
    return None


def _append_legacy_edge(fm: str, edges: list[Any], edge: dict[str, str]) -> str:
    lines = fm.splitlines(keepends=True)
    groups = legacy_entries(fm)
    line_index = 0
    for group in groups:
        source_lines = lines[line_index : line_index + len(group)]
        line_index += len(group)
        if not group or not re.match(r"^\s*relates_to\s*:", group[0]):
            continue
        indentation = next(
            (len(match.group(1)) for line in group if (match := re.match(r"^(\s*)-\s+", line))),
            None,
        )
        if indentation is None:
            replacement = yaml.safe_dump(
                {"relates_to": [*edges, edge]}, sort_keys=False, allow_unicode=True
            )
            start = sum(len(line) for line in lines[: line_index - len(group)])
            stop = start + sum(len(line) for line in source_lines)
            return fm[:start] + replacement + fm[stop:]
        rendered = yaml.safe_dump([edge], sort_keys=False, allow_unicode=True)
        rendered = "".join(" " * indentation + line for line in rendered.splitlines(keepends=True))
        offset = sum(len(line) for line in lines[:line_index])
        if offset and not fm[:offset].endswith(("\n", "\r")):
            rendered = "\n" + rendered
        return fm[:offset] + rendered + fm[offset:]
    if fm and not fm.endswith(("\n", "\r")):
        fm += "\n"
    return fm + yaml.safe_dump(
        {"relates_to": [edge]}, sort_keys=False, allow_unicode=True
    )


def append_derived_from(
    page: Path, target_rel: str, target_hash: str, version: str = "2.0"
) -> bool:
    """Append a ``derived_from`` edge to a memory page's frontmatter (idempotent)."""
    text = page.read_text(encoding="utf-8")
    if not text.startswith("---\n"):
        raise IngestError(2, "frontmatter", f"{page.name} has no frontmatter")
    end = text.find("\n---", 3)
    if end < 0:
        raise IngestError(2, "frontmatter", f"{page.name} has no closing frontmatter delimiter")
    fm, rest = text[4 : end + 1], text[end + 1 :]
    try:
        meta = raw.load_yaml(fm)
    except yaml.YAMLError as e:
        if version == "2.0":
            raise IngestError(2, "frontmatter", f"{page.name} has invalid frontmatter: {e}") from e
        meta = provenance.page_meta(page, version)
        if not isinstance(meta, dict):
            raise IngestError(2, "frontmatter", f"{page.name} frontmatter must be a mapping")
        edges = meta.setdefault("relates_to", [])
        if not isinstance(edges, list):
            raise IngestError(2, "frontmatter", f"{page.name} relates_to must be a list")
        edge = {"path": target_rel, "kind": "derived_from", "target_hash": target_hash}
        if any(
            isinstance(existing, dict)
            and existing.get("path") == target_rel
            and existing.get("target_hash") == target_hash
            and existing.get("kind") == "derived_from"
            for existing in edges
        ):
            return False
        page.write_text(
            "---\n" + _append_legacy_edge(fm, edges, edge) + rest,
            encoding="utf-8",
        )
        return True
    if not isinstance(meta, dict):
        raise IngestError(2, "frontmatter", f"{page.name} frontmatter must be a mapping")
    edges = meta.setdefault("relates_to", [])
    if not isinstance(edges, list):
        raise IngestError(2, "frontmatter", f"{page.name} relates_to must be a list")
    if any(isinstance(edge, dict) and edge.get("path") == target_rel and edge.get("target_hash") == target_hash and edge.get("kind") == "derived_from" for edge in edges):
        return False
    edges.append({"path": target_rel, "kind": "derived_from", "target_hash": target_hash})
    page.write_text("---\n" + yaml.safe_dump(meta, sort_keys=False, allow_unicode=True) + rest, encoding="utf-8")
    return True


def _chain(root: Path, env: raw.Envelope, link: str | None, staging: str,
           progress: Callable[[str], None], *, version: str) -> tuple[dict[str, str], bool, list[str]]:
    from .validate import GIST_PARENT_TYPES

    changed = []
    day = str(env.meta["captured_at"])[:10]
    identity = env.content_hash[7:23]
    sensitivity = env.meta["sensitivity"]

    def create(path: str, kind: str, title: str, prose: str, edges: list[dict]) -> None:
        if has_symlink_component(root, path):
            raise IngestError(4, "destination", "unsafe chain destination")
        meta = {"type": kind, "title": title, "created": day, "sensitivity": sensitivity, "relates_to": edges}
        with (root / path).open("x", encoding="utf-8") as out:
            out.write("---\n" + yaml.safe_dump(meta, sort_keys=False) + "---\n\n" + prose + "\n")
        changed.append(path)

    pages = {p.relative_to(root).as_posix(): provenance.page_meta(p, version) for p in iter_concept_md(root, staging)
             if not p.is_symlink() and not p.is_relative_to(root / staging)}
    memory = link or next((p for p, m in pages.items()
                          if m.get("type") in GIST_PARENT_TYPES and _has_edge(m, "derived_from", env.path)), None)
    linked = False
    if memory is None:
        memory = str(Path(env.path).with_name(f"admission-{identity}.memory.md"))
        create(memory, "memory", f"Admission on {day}",
               f"On {day} this store received an approved source through the admission service. "
               "Its evidence is available through the verified provenance edge.",
               [{"path": env.path, "kind": "derived_from", "target_hash": env.content_hash}])
    elif link:
        linked = append_derived_from(root / memory, env.path, env.content_hash, version=version)
        if linked:
            changed.append(memory)
    progress("memory")
    folder = Path(memory).parent
    local = {p: m for p, m in pages.items() if Path(p).parent == folder}
    gist = next((p for p, m in local.items() if m.get("type") == "gist" and _has_edge(m, "derived_from", memory)), None)
    if gist is None:
        gist = str(folder / f"{Path(memory).stem}.gist.md")
        create(gist, "gist", "Evidence provenance",
               "The linked memory is supported by an admitted source. Follow its provenance to verify the original evidence.",
               [{"path": memory, "kind": "derived_from"}])
    progress("gist")
    schema = next((p for p, m in local.items() if m.get("type") == "schema" and _has_edge(m, "related", gist)), None)
    if schema is None:
        schema = str(folder / f"{Path(memory).stem}.schema.md")
        create(schema, "schema", "Evidence-backed memory",
               "This schema groups evidence-backed knowledge by the memory that records its provenance.",
               [{"path": gist, "kind": "related"}])
        index = str(folder / "index.md")
        if has_symlink_component(root, index):
            raise IngestError(4, "destination", "unsafe index destination")
        with (root / index).open("a", encoding="utf-8") as out:
            out.write(f"\n- [Evidence-backed memory](<{Path(schema).name}>)\n")
        changed.append(index)
    progress("schema")
    return {"raw": env.path, "memory": memory, "gist": gist, "schema": schema}, linked, changed


def _rewrite_frontmatter(envelope: bytes, overrides: dict[str, Any]) -> bytes:
    """Apply Atlas-side descriptive fields; the body bytes are never touched."""
    fm, yml, body = raw.split_envelope(envelope)
    meta = raw.load_yaml(yml.decode("utf-8")) or {}
    for key, value in overrides.items():
        if value is None:
            continue
        meta[key] = value
    order = [
        "type", "title", "description", "origin", "sensitivity", "captured_at", "representation",
        "content_hash", "content_bytes", "redaction", "redaction_policy", "admission", "source",
        "payload", "extraction", "supersedes", "tags",
    ]
    ordered = {k: meta[k] for k in order if k in meta}
    ordered.update({k: v for k, v in meta.items() if k not in ordered})
    text = yaml.safe_dump(ordered, sort_keys=False, allow_unicode=True, default_flow_style=False)
    return b"---\n" + text.encode("utf-8") + b"---\n" + body


def _run_admission(
    cmd: list[str], source: Path, artifact: str, workspace: Path, opts: dict[str, Any]
) -> dict[str, Any]:
    args = [
        *cmd,
        "admit",
        str(source),
        "--artifact-path",
        artifact,
        "--policy",
        str(opts["policy"]),
        "--signing-key",
        str(opts["signing_key"]),
        "--public-key",
        str(opts["public_key"]),
        "--audit-log",
        str(opts["audit_log"]),
        "--output-dir",
        str(workspace),
        "--sensitivity",
        opts["sensitivity"],
        "--media-type",
        opts["media_type"],
    ]
    for flag, key in (
        ("--source-uri", "source_uri"),
        ("--quota-approvals", "quota_approvals"),
        ("--policy-version", "policy_version"),
        ("--large-object-approval-ref-id", "approval_ref"),
    ):
        if opts.get(key):
            args += [flag, str(opts[key])]
    try:
        proc = subprocess.run(args, capture_output=True, text=True, timeout=300)
    except subprocess.TimeoutExpired:
        # The exception text carries the full argv (including --source-uri credentials).
        raise IngestError(5, "ADM-INTERNAL", "admission command timed out") from None
    except OSError:
        raise IngestError(5, "ADM-INTERNAL", "admission command failed to run") from None
    line = (proc.stdout.strip().splitlines() or [""])[-1]
    try:
        payload = json.loads(line) if line else {}
    except json.JSONDecodeError:
        payload = {}
    if proc.returncode != 0 or payload.get("verdict") in (None, "DENY"):
        code = payload.get("code")
        if not isinstance(code, str) or code not in ADMISSION_DIAGNOSTIC_CODES:
            code = "ADM-INTERNAL"
        raise IngestError(4, code, "admission denied")
    return payload


def _safe_bundle_file(bundle: Path, rel: str) -> Path:
    path = join_under(bundle, rel)
    if path is None or has_symlink_component(bundle, rel) or not regular_file(path):
        raise IngestError(4, "ADM-RECEIPT-INVALID", f"unsafe bundle path {rel}")
    return path


def _bundle_files(bundle: Path) -> tuple[str, str, list[str]]:
    """(envelope rel, receipt rel, pointer rels) found in an admitted bundle directory."""
    if has_symlink_component(bundle, raw.RECEIPTS_DIR):
        raise IngestError(4, "ADM-RECEIPT-INVALID", "bundle receipts directory crosses a symlink")
    envs, ptrs = raw.iter_raw_files(bundle)
    recs = sorted(p.relative_to(bundle).as_posix() for p in (bundle / raw.RECEIPTS_DIR).rglob("*.receipt.json")) if (bundle / raw.RECEIPTS_DIR).is_dir() else []
    if len(envs) != 1 or len(recs) != 1:
        raise IngestError(4, "ADM-RECEIPT-MISSING", f"bundle must hold exactly one envelope and one receipt (found {len(envs)} and {len(recs)})")
    for rel in [*envs, *recs, *ptrs]:
        _safe_bundle_file(bundle, rel)
    return envs[0], recs[0], ptrs


def _lfs_source(bundle: Path, oid: str, extra_objects: Path | None) -> Path | None:
    cands = []
    gd = gitcmd.git_dir(bundle) if (bundle / ".git").exists() else None
    if gd is not None:
        cands.append(gd / "lfs" / "objects" / oid[:2] / oid[2:4] / oid)
    if extra_objects is not None:
        cands += [extra_objects / oid[:2] / oid[2:4] / oid, extra_objects / oid]
    for c in cands:
        base = bundle if c.is_relative_to(bundle) else extra_objects
        if base is not None and not has_symlink_component(base, c.relative_to(base).as_posix()) and regular_file(c):
            return c
    return None


def _lfs_object_shared(root: Path, oid: str) -> bool:
    """Keep an object if any other worktree or Git history references it."""
    worktrees = gitcmd.git(root, "worktree", "list", "--porcelain", check=False)
    if worktrees.returncode != 0 or sum(line.startswith(b"worktree ") for line in worktrees.stdout.splitlines()) != 1:
        return True
    proc = gitcmd.git(root, "lfs", "ls-files", "--all", "--long", check=False)
    if proc.returncode != 0:
        return True
    if any(line.startswith(oid + " ") for line in proc.stdout.decode("utf-8", "replace").splitlines()):
        return True
    errors: list[OSError] = []
    for directory, dirs, files in os.walk(root, followlinks=False, onerror=errors.append):
        dirs[:] = [d for d in dirs if d != ".git" and not (Path(directory) / d).is_symlink()]
        for name in files:
            path = Path(directory) / name
            try:
                if regular_file(path):
                    with path.open("rb") as source:
                        prefix = source.read(1024)
                    if prefix.startswith(b"version https://git-lfs.github.com/spec/v1\n") and b"oid sha256:" + oid.encode("ascii") in prefix:
                        return True
            except OSError:
                return True
    return bool(errors)


def run(
    source: str | None,
    root: str | None,
    *,
    folder: str | None,
    slug: str | None,
    date: str | None,
    title: str | None,
    origin: str | None,
    description: str | None,
    sensitivity: str,
    media_type: str | None,
    source_uri: str | None,
    bundle: str | None,
    lfs_objects: str | None,
    admission_cmd: str | None,
    policy: str | None,
    signing_key: str | None,
    public_key: str | None,
    audit_log: str | None,
    quota_approvals: str | None,
    policy_version: str | None,
    approval_ref: str | None,
    allowed_signers: str | None,
    link: str | None,
    no_commit: bool,
    as_json: bool,
) -> int:
    from ..core.schema_upgrade import acquire_store_lock, release_store_lock

    r = store_root(root)
    lock = None
    try:
        try:
            identity = json.dumps([str(r), source, bundle, folder, slug, link, no_commit])
            lock = acquire_store_lock(r, "resume:ingest:" + raw.sha256_hex(identity.encode()))
        except FileExistsError as e:
            raise IngestError(5, "lock", "store writer lock is busy") from e
        except OSError as e:
            raise IngestError(3, "lock", f"cannot acquire store writer lock: {e}") from e
        return _run(
            r,
            source,
            folder=folder,
            slug=slug,
            date=date,
            title=title,
            origin=origin,
            description=description,
            sensitivity=sensitivity,
            media_type=media_type,
            source_uri=source_uri,
            bundle=bundle,
            lfs_objects=lfs_objects,
            admission_cmd=admission_cmd,
            policy=policy,
            signing_key=signing_key,
            public_key=public_key,
            audit_log=audit_log,
            quota_approvals=quota_approvals,
            policy_version=policy_version,
            approval_ref=approval_ref,
            allowed_signers=allowed_signers,
            link=link,
            no_commit=no_commit,
            as_json=as_json,
        )
    except IngestError as e:
        _emit(as_json, {"ok": False, "code": e.finding, "error": str(e), "root": str(r)})
        return e.exit_code
    except (gitcmd.GitError, OSError, ValueError) as e:
        _emit(as_json, {"ok": False, "code": "ADM-INTERNAL", "error": str(e), "root": str(r)})
        return 4
    finally:
        if lock is not None:
            release_store_lock(lock)


def _run(r: Path, source: str | None, **o: Any) -> int:
    as_json = o["as_json"]
    schema = _preflight(r)
    version = schema_version(schema)
    staging = Path(staging_dir_name(schema))
    if staging.is_absolute() or not staging.parts or ".." in staging.parts or staging.parts[0] in (".git", ".atlas"):
        raise IngestError(3, "schema_contract", "invalid configured staging directory")
    caps = effective(schema)["raw"]
    domain = caps.get("security_domain")
    store_key = str(schema.get("atlas_id") or "")
    if o["link"]:
        link_path = (r / o["link"]).resolve()
        try:
            link_path.relative_to(r.resolve())
        except ValueError as e:
            raise IngestError(2, "usage", "--link must be a page inside the store") from e
        if not link_path.is_file() or link_path.name.endswith(".raw.md"):
            raise IngestError(2, "usage", f"--link page {o['link']} does not exist")
        # Edit, stage and commit one path: refuse links, use the canonical relative path.
        canonical = link_path.relative_to(r.resolve()).as_posix()
        lexical = os.path.normpath(os.path.join(r, o["link"]))
        if has_symlink_component(r, canonical) or lexical not in (os.path.normpath(r / canonical), str(r.resolve() / canonical)):
            raise IngestError(2, "usage", f"--link page {o['link']} must not be or cross a symlink")
        from .validate import GIST_PARENT_TYPES

        if (link_path.suffix != ".md" or Path(canonical).is_relative_to(staging)
                or raw_alias(r, link_path)
                or provenance.page_meta(link_path, version).get("type") not in GIST_PARENT_TYPES):
            raise IngestError(2, "usage", "--link must be a memory page outside staging")
        if gitcmd.out(r, "--literal-pathspecs", "ls-files", "-u", "--", canonical):
            raise IngestError(3, "dirty", "--link has unresolved index conflicts")
        o["link"] = canonical
    if gitcmd.is_repo(r) and gitcmd.head_commit(r) is not None:
        dirty = [p for p in gitcmd.dirty_paths(r) if not p.startswith(".atlas/indexes") and not p.startswith(".atlas/policy") and p != ".atlas-upgrade.lock"]
        if dirty and not o["no_commit"]:
            raise IngestError(3, "dirty", f"working tree is not clean ({len(dirty)} paths); commit or use --no-commit")

    src = Path(source).expanduser().resolve() if source and not o["bundle"] else None
    if src is not None and not src.is_file():
        raise IngestError(2, "usage", f"source {source} is not a file")
    source_digest = raw._stream_sha256(src)[0] if src else None
    request = raw.sha256_hex(json.dumps([str(r), store_key, domain, str(src), source_digest, o], sort_keys=True).encode())
    workspace = ingest_workspace.workspace_for(r, request)
    capture = workspace / "capture"
    keep_workspace = (workspace / "manifest.json").is_file()
    try:
        if capture.is_symlink():
            raise IngestError(4, "destination", "unsafe admission checkpoint")
        if o["bundle"] or capture.is_dir():
            bundle = Path(o["bundle"]).expanduser().resolve() if o["bundle"] else capture
            if capture.is_dir() and not bundle.exists():
                bundle = capture
            if bundle.name.startswith(INGEST_WORKSPACE_PREFIX) and (bundle / "manifest.json").is_file():
                bundle = bundle / "capture"
            if not bundle.is_dir():
                raise IngestError(2, "usage", f"--bundle {bundle} is not a directory")
            env_rel, rec_rel, ptr_rels = _bundle_files(bundle)
            src_root = bundle
            extra_objects = Path(o["lfs_objects"]).expanduser().resolve() if o.get("lfs_objects") else None
        else:
            if not src:
                raise IngestError(2, "usage", "a source file (or --bundle) is required")
            for key in ("folder", "slug"):
                if not o[key]:
                    raise IngestError(2, "usage", f"--{key} is required when admitting a source")
            if not SLUG_RE.match(o["slug"]):
                raise IngestError(2, "usage", "--slug must match [a-z0-9][a-z0-9-]{0,79}")
            folder = o["folder"].strip("/")
            if ".." in folder.split("/") or folder.startswith((".", "staging")):
                raise IngestError(2, "usage", "--folder must be a store-relative content folder")
            if Path(folder).is_relative_to(staging):
                raise IngestError(2, "usage", "--folder must not be inside the configured staging directory")
            cmd = admission_command(r, o["admission_cmd"])
            _trusted_signers(r, o["allowed_signers"])
            for key in ("policy", "signing_key", "public_key", "audit_log"):
                if not o[key]:
                    raise IngestError(2, "usage", f"--{key.replace('_', '-')} is required for admission")
            day = o["date"] or dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%d")
            if not re.match(r"^\d{4}-\d{2}-\d{2}$", day):
                raise IngestError(2, "usage", "--date must be YYYY-MM-DD")
            admission = Path(tempfile.mkdtemp(dir=workspace))
            gitcmd.git(admission, "init", "-q")
            opts = {
                "policy": Path(o["policy"]).expanduser(),
                "signing_key": Path(o["signing_key"]).expanduser(),
                "public_key": Path(o["public_key"]).expanduser(),
                "audit_log": Path(o["audit_log"]).expanduser(),
                "sensitivity": o["sensitivity"],
                "media_type": o["media_type"] or "text/plain",
                "source_uri": o["source_uri"],
                "quota_approvals": o["quota_approvals"],
                "policy_version": o["policy_version"],
                "approval_ref": o["approval_ref"],
            }
            hash8 = source_digest[:8]
            artifact = f"{folder}/{day}-{o['slug']}-{hash8}.raw.md"
            _run_admission(cmd, src, artifact, admission, opts)
            env_rel, rec_rel, ptr_rels = _bundle_files(admission)
            admitted = raw.read_envelope(admission, env_rel)
            if admitted.content_hash[7:15] != hash8:
                # Transformed admission changed the bytes: re-admit at the bound name.
                admission = Path(tempfile.mkdtemp(dir=workspace))
                gitcmd.git(admission, "init", "-q")
                artifact = f"{folder}/{day}-{o['slug']}-{admitted.content_hash[7:15]}.raw.md"
                _run_admission(cmd, src, artifact, admission, opts)
                env_rel, rec_rel, ptr_rels = _bundle_files(admission)
            src_root = admission
            extra_objects = None

        bundle_paths = [env_rel, rec_rel, *ptr_rels]
        destinations = bundle_paths
        for dest_rel in destinations:
            dest = join_under(r, dest_rel)
            if dest is not None and dest.is_relative_to(r / staging):
                raise IngestError(4, "usage", f"staging destination {dest_rel} is not allowed")

        env = raw.read_envelope(src_root, env_rel)
        if env.error:
            raise IngestError(4, "frontmatter", f"admitted envelope invalid: {env.error}")
        overrides = {"title": o["title"], "origin": o["origin"], "description": o["description"]}
        rewritten = env.data
        if any(v is not None for v in overrides.values()):
            rewritten = _rewrite_frontmatter(rewritten, overrides)
        env = raw.parse_envelope(env_rel, rewritten)
        recs, receipt_problems = raw.load_receipts(src_root)
        if receipt_problems or len(recs) != 1:
            raise IngestError(4, "ADM-RECEIPT-INVALID", receipt_problems[0]["msg"] if receipt_problems else "missing admitted receipt")
        rec = next(iter(recs.values()))
        receipt_data = rec.data

        # Verification in the private workspace (fail closed). The incoming
        # bundle (bytes, receipt, payloads, signature) is verified before any
        # dedup decision so a forged envelope cannot borrow an existing hash.
        problems: list[str] = []
        for code, sev, msg in raw.check_envelope_fields(env, caps):
            if sev == "critical":
                problems.append(f"{code}: {msg}")
        schema_errs = receipts.schema_errors(receipt_data, r)
        if schema_errs:
            problems.append("ADM-RECEIPT-INVALID: " + "; ".join(schema_errs[:3]))
        if rec_rel != raw.receipt_path_for(receipt_data):
            problems.append(f"ADM-RECEIPT-INVALID: receipt path {rec_rel} != {raw.receipt_path_for(receipt_data)}")
        if receipt_data.get("artifact_path") != env_rel:
            problems.append("ADM-RECEIPT-MISMATCH: receipt artifact_path does not name the envelope")
        rmap = {str(receipt_data.get("receipt_id")): raw.Receipt(rec_rel, receipt_data, 0)}
        for code, sev, msg in raw.check_receipt(env, rmap, schema):
            problems.append(f"{code}: {msg}")
        for code, sev, msg in raw.check_payloads(src_root, env, False, raw.RawReport(), rmap[str(receipt_data.get("receipt_id"))], caps):
            if sev == "critical":
                problems.append(f"{code}: {msg}")
        if problems:
            raise IngestError(4, problems[0].split(":", 1)[0], "admitted bundle failed verification: " + " | ".join(problems))
        _require_signature(r, receipt_data, o["allowed_signers"])
        objects: list[tuple[str, Path, str, int]] = []
        for prel in ptr_rels:
            with _safe_bundle_file(src_root, prel).open("rb") as source_file:
                ptr = raw.parse_lfs_pointer(source_file.read(raw.MAX_POINTER_BYTES))
            if ptr is None:
                problems.append(f"RAW-PAYLOAD-MISSING: {prel} is not an LFS pointer")
                continue
            obj = _lfs_source(src_root, ptr[0], extra_objects)
            if obj is None:
                problems.append(f"RAW-PAYLOAD-MISSING: LFS object for {prel} is not available")
                continue
            got, size = raw._stream_sha256(obj)
            if got != ptr[0] or size != ptr[1]:
                problems.append(f"RAW-HASH-MISMATCH: LFS object for {prel} is corrupt")
                continue
            objects.append((prel, obj, ptr[0], ptr[1]))
        declared = set()
        if env.meta.get("payload"):
            declared.add(raw._payload_rel(env_rel, env.meta["payload"]))
        ext = env.meta.get("extraction") if isinstance(env.meta.get("extraction"), dict) else {}
        if ext.get("payload"):
            declared.add(raw._payload_rel(env_rel, ext["payload"]))
        if declared != set(ptr_rels):
            problems.append(f"RAW-PAYLOAD-MISSING: declared payloads {sorted(p for p in declared if p)} != bundle pointers {ptr_rels}")
        if problems:
            raise IngestError(4, problems[0].split(":", 1)[0], "admitted bundle failed verification: " + " | ".join(problems))

        dup = _find_duplicate(r, env.content_hash, domain, str(staging))
        if dup:
            if raw.read_envelope(r, dup).meta.get("sensitivity") != env.meta.get("sensitivity"):
                raise IngestError(4, "ADM-RECEIPT-MISMATCH", "duplicate sensitivity differs from the canonical capture")
            env = _dedup(r, schema, dup, env.content_hash, o, as_json)
            env_rel = dup
            rec = raw.load_receipts(r)[0][env.meta["admission"]["receipt_id"]]
            rec_rel, receipt_data = rec.path, rec.data
            destinations = []

        for dest_rel in destinations:
            dest = join_under(r, dest_rel)
            if dest is None or has_symlink_component(r, dest_rel):
                problems.append(f"unsafe destination {dest_rel}")
            elif dest.exists() or gitcmd.git(r, "ls-files", "--error-unmatch", "--", dest_rel, check=False).returncode == 0:
                problems.append(f"{dest_rel} already exists in the store or index")
        if problems:
            raise IngestError(4, "destination", "admitted bundle cannot be published: " + " | ".join(problems))

        def progress(phase: str) -> None:
            ingest_workspace.checkpoint(workspace, store_key, env_rel, phase)

        if src_root != capture:
            if o["bundle"]:
                saved = Path(tempfile.mkdtemp(dir=workspace))
                gitcmd.git(saved, "init", "-q")
                for rel in bundle_paths:
                    path = saved / rel
                    path.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(_safe_bundle_file(src_root, rel), path)
                for _, obj, oid, _ in objects:
                    dest = gitcmd.lfs_object_path(saved, oid)
                    assert dest is not None
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(obj, dest)
            else:
                saved = src_root
            if capture.exists():
                # The supplied bundle may have changed since the last attempt.
                previous = Path(tempfile.mkdtemp(dir=workspace))
                capture.rename(previous / "capture")
            saved.rename(capture)
        keep_workspace = True
        progress("verified")
        baseline = ingest_workspace.snapshot(r)
        candidate = ingest_workspace.checkout(r, workspace)
        commit = None
        try:
            if not dup:
                for _, _, oid, _ in objects:
                    obj = _lfs_source(capture, oid, None)
                    dest = gitcmd.lfs_object_path(candidate, oid)
                    if not obj or not dest or has_symlink_component(candidate, dest.relative_to(candidate).as_posix()):
                        raise IngestError(4, "RAW-PAYLOAD-MISSING", "unsafe or absent staged object")
                    if not dest.exists():
                        dest.parent.mkdir(parents=True, exist_ok=True)
                        shutil.copyfile(obj, dest)
                for rel in destinations:
                    path = candidate / rel
                    path.parent.mkdir(parents=True, exist_ok=True)
                    with path.open("xb") as out:
                        out.write(rewritten if rel == env_rel else _safe_bundle_file(capture, rel).read_bytes())
            progress("raw")
            chain, linked, changed = _chain(candidate, env, o["link"], str(staging), progress, version=version)
            paths = list(dict.fromkeys([*destinations, *changed, *chain.values()]))
            if paths:
                gitcmd.git(candidate, "add", "-f", "--", *paths)
            progress("index")
            validation_checkout = (
                ingest_workspace.index_checkout(candidate, workspace) if o["no_commit"] else nullcontext(candidate)
            )
            with validation_checkout as proposed, mesh_context(proposed, r):
                installed, errors = raw.load_receipts(proposed)
                if errors or installed.get(str(receipt_data["receipt_id"])) != rec:
                    raise IngestError(4, "ADM-RECEIPT-MISMATCH", "admitted receipt changed during ingest")
                _graph_gate(proposed, _ingest_schema(proposed) if o["no_commit"] else schema, chain)
            progress("validated")
            staged = gitcmd.git(candidate, "diff", "--cached", "--quiet", check=False)
            if staged.returncode not in (0, 1):
                raise IngestError(4, "validation", "could not inspect staged ingest changes")
            if paths and not o["no_commit"] and staged.returncode == 1:
                tree = gitcmd.out(candidate, "write-tree")
                gitcmd.git(candidate, "commit", "-q", "-m", f"atlas ingest: {Path(env_rel).name}", "--", *paths)
                commit = gitcmd.head_commit(candidate)
                remaining = [p for p in gitcmd.dirty_paths(candidate)
                             if p != ".atlas-upgrade.lock" and not p.startswith((".atlas/indexes/", ".atlas/policy/"))]
                if not commit or gitcmd.head_tree(candidate) != tree or remaining:
                    raise IngestError(4, "validation", "ingest commit differs from the validated tree")
            progress("prepared")
            if ingest_workspace.snapshot(r) != baseline:
                raise IngestError(3, "dirty", "live checkout changed during ingest")
            if paths:
                ingest_workspace.exchange(r, candidate)
            progress("installed")
        except IngestError as e:
            raise IngestError(e.exit_code, e.finding, f"{e}; resume verified capture with --bundle {workspace}") from e
        except OSError:
            # A concurrent writer may have independently referenced a verified
            # object. Preserve its cache entry without installing any pages.
            for _, _, oid, _ in objects:
                dest = gitcmd.lfs_object_path(r, oid)
                obj = _lfs_source(capture, oid, None)
                if (dest and obj and not dest.exists() and not has_symlink_component(r, dest.relative_to(r).as_posix())
                        and ingest_workspace.snapshot(r) != baseline and _lfs_object_shared(r, oid)):
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    os.link(obj, dest)
            raise
        keep_workspace = False
        payload = {
            "ok": True,
            "root": str(r),
            "deduplicated": bool(dup),
            "envelope": env_rel,
            "receipt": rec_rel,
            "receipt_id": receipt_data.get("receipt_id"),
            "verdict": receipt_data.get("verdict"),
            "content_hash": env.content_hash,
            "representation": env.representation,
            "payloads": [str(Path(env_rel).parent / Path(item["path"]).name) for item in receipt_data.get("payloads", [])],
            "signature_verified": True,
            "linked": o["link"] if linked else None,
            "commit": commit,
            "chain": chain,
            "handoff": {"state": "staged" if o["no_commit"] else "awaiting_trusted_publisher",
                        "revision": None if o["no_commit"] else gitcmd.head_commit(r),
                        "lfs_oids": [item["lfs_oid"] for item in receipt_data.get("payloads", [])],
                        "remote_published": False},
        }
        _emit(as_json, payload)
        return 0
    finally:
        if not keep_workspace:
            shutil.rmtree(workspace, ignore_errors=True)


def _dedup(r: Path, schema: dict[str, Any], existing: str, content_hash: str, o: dict[str, Any], as_json: bool) -> raw.Envelope:
    """Re-verify the canonical capture before staging any additional provenance."""
    env = raw.read_envelope(r, existing)
    recs, receipt_problems = raw.load_receipts(r)
    adm = env.meta.get("admission") if isinstance(env.meta.get("admission"), dict) else {}
    rec = recs.get(str(adm.get("receipt_id") or ""))
    problems = raw.check_envelope_fields(env, effective(schema)["raw"])
    problems += raw.check_receipt(env, recs, schema)
    if env.error or env.content_hash != content_hash or receipt_problems or rec is None or not raw.receipt_location_matches(r, env, rec) or receipts.schema_errors(rec.data, r) or any(sev == "critical" for _, sev, _ in problems):
        raise IngestError(4, "ADM-RECEIPT-INVALID", "existing duplicate failed integrity or receipt validation")
    _require_signature(r, rec.data, o["allowed_signers"])
    if raw.check_payloads(r, env, True, raw.RawReport(), rec, effective(schema)["raw"]):
        raise IngestError(4, "ADM-RECEIPT-INVALID", "existing duplicate failed payload verification")
    return env

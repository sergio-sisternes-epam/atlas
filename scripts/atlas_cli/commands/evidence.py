"""``atlas evidence``: bounded, integrity-checked retrieval of raw provenance.

* ``atlas evidence <memory-path> --edge N --max-tokens CAP`` (cli-contracts section 3)
* ``atlas evidence selector <raw-path> --lines A-B`` prints a ready-to-paste edge
* ``atlas evidence inspect <raw-path>`` shows envelope, payloads, receipt and backlinks
* ``atlas evidence verify`` checks every envelope, payload, receipt and edge
"""

from __future__ import annotations

import json
import math
import os
import re
import subprocess
from pathlib import Path
from typing import Any

import yaml

from ..core import eligibility, gitcmd, provenance, raw, receipts
from ..core.capabilities import effective
from ..core.paths import regular_file, store_root
from ..core.schema import load_schema, staging_dir_name

HARD_MAX_ENV = "ATLAS_EVIDENCE_HARD_MAX_TOKENS"
RESTRICTED_ENV = "ATLAS_EVIDENCE_AUTHORISED"
SIGNERS_ENV = "ATLAS_ADMISSION_ALLOWED_SIGNERS"
DEFAULT_HARD_MAX_TOKENS = 8000
DEFAULT_MAX_EVIDENCE_BYTES = 65536


class EvidenceError(Exception):
    def __init__(self, code: int, msg: str) -> None:
        super().__init__(msg)
        self.exit_code = code


def tokens(n_bytes: int) -> int:
    return math.ceil(n_bytes / 4)


def _fail(as_json: bool, code: int, msg: str, **extra: Any) -> int:
    if as_json:
        print(json.dumps({"ok": False, "exit": code, "error": msg, **extra}, indent=2))
    else:
        print(f"atlas evidence — FAIL: {msg}")
    return code


def effective_budget(schema: dict[str, Any], requested: int) -> int:
    try:
        hard = int(os.environ.get(HARD_MAX_ENV, DEFAULT_HARD_MAX_TOKENS))
    except ValueError:
        hard = DEFAULT_HARD_MAX_TOKENS
    recall = schema.get("recall") if isinstance(schema.get("recall"), dict) else {}
    ceilings = recall.get("ceilings") if isinstance(recall.get("ceilings"), dict) else {}
    max_bytes = ceilings.get("max_evidence_bytes", DEFAULT_MAX_EVIDENCE_BYTES)
    if not isinstance(max_bytes, int) or isinstance(max_bytes, bool):
        max_bytes = DEFAULT_MAX_EVIDENCE_BYTES
    return max(0, min(requested, hard, max_bytes // 4))


def _page_rel(root: Path, page: str) -> str:
    p = page.replace("\\", "/")
    cand = (root / p).resolve()
    root_r = root.resolve()
    if not cand.is_file():
        cwd_cand = (Path.cwd() / p).resolve()
        if cwd_cand.is_file():
            cand = cwd_cand
    try:
        rel = cand.relative_to(root_r).as_posix()
    except ValueError as e:
        raise EvidenceError(3, "page is outside the store") from e
    if not (root / rel).is_file():
        from ..core.redirects import resolve_path

        moved = resolve_path(root, rel)
        if moved and (root / moved).is_file():
            return moved
        raise EvidenceError(2, f"page {page} does not exist")
    return rel


def _truncate(text: bytes, budget_tokens: int) -> tuple[bytes, bool]:
    limit = budget_tokens * 4
    if len(text) <= limit:
        return text, False
    out = b""
    for line in raw.line_spans(text):
        if len(out) + len(line) > limit:
            break
        out += line
    return out, True


def _require_signature(rec: raw.Receipt) -> None:
    """Configured admission signers bind the receipt before its sensitivity or payloads are trusted."""
    signers = os.environ.get(SIGNERS_ENV)
    if not signers:
        return
    ok, code, msg = receipts.verify_signature(rec.data, Path(signers).expanduser())
    if not ok:
        raise EvidenceError(4, f"target receipt signature is not trusted ({code}: {msg})")


def _hydrate(root: Path, env: raw.Envelope) -> None:
    """Fetch only the single extraction object this edge needs (``--fetch``)."""
    extraction = env.meta.get("extraction") if isinstance(env.meta.get("extraction"), dict) else {}
    rel = raw._payload_rel(env.path, extraction.get("payload"))
    if not rel:
        raise EvidenceError(5, "no extraction payload to fetch")
    proc = subprocess.run(
        ["git", "lfs", "fetch", "--include", rel, "--exclude", ""],
        cwd=root,
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        raise EvidenceError(5, f"LFS fetch failed for {rel}")


def show(page: str, root: str | None, edge: int | None, max_tokens: int | None, fetch: bool, as_json: bool) -> int:
    if edge is None or max_tokens is None:
        return _fail(as_json, 2, "--edge and --max-tokens are required")
    if edge < 1 or max_tokens < 1:
        return _fail(as_json, 2, "--edge and --max-tokens must be >= 1")
    r = store_root(root)
    schema, err = load_schema(r)
    if schema is None:
        return _fail(as_json, 2, err or "missing contract")
    try:
        return _show(r, schema, page, edge, max_tokens, fetch, as_json)
    except EvidenceError as e:
        return _fail(as_json, e.exit_code, str(e), page=page, edge=edge)


def _show(r: Path, schema: dict[str, Any], page: str, n: int, max_tokens: int, fetch: bool, as_json: bool) -> int:
    page_rel = _page_rel(r, page)
    if raw.is_raw_path(page_rel):
        raise EvidenceError(2, "evidence starts from a memory page, not a raw file")
    try:
        manifest = eligibility.compute(r, schema)
    except eligibility.EligibilityError as e:
        raise EvidenceError(3, f"eligibility could not be established: {e}") from e
    allowed, _ = eligibility.allowed_paths(manifest, include_archived=True)
    if page_rel not in allowed:
        raise EvidenceError(3, f"page {page_rel} is not eligible for recall")
    meta = provenance.page_meta(r / page_rel)
    edges = provenance.raw_edges(r, page_rel, meta)
    if n > len(edges):
        raise EvidenceError(2, f"edge {n} out of range ({len(edges)} raw derived_from edges)")
    e = edges[n - 1]
    if e.cross_store:
        raise EvidenceError(3, "cross-store raw edges are invalid in v0.15.0")
    if e.resolved is None:
        raise EvidenceError(4, f"edge target {e.path} does not exist")
    if (r / e.resolved).resolve().is_relative_to((r / staging_dir_name(schema)).resolve()):
        raise EvidenceError(3, "staging evidence is not eligible")
    env = raw.read_envelope(r, e.resolved)
    if env.error:
        raise EvidenceError(4, f"target envelope invalid: {env.error}")
    recs, _ = raw.load_receipts(r)
    adm = env.meta.get("admission") if isinstance(env.meta.get("admission"), dict) else {}
    rec = recs.get(str(adm.get("receipt_id") or ""))
    if rec is None or not raw.receipt_location_matches(r, env, rec) or receipts.schema_errors(rec.data) or raw.check_receipt(env, recs, schema):
        raise EvidenceError(4, "target receipt is missing, invalid, or inconsistent with the envelope")
    _require_signature(rec)
    if env.meta.get("sensitivity") == "restricted" and os.environ.get(RESTRICTED_ENV) != "1":
        raise EvidenceError(3, f"restricted evidence requires store evidence authorisation ({RESTRICTED_ENV}=1)")
    if not e.target_hash or e.target_hash != env.content_hash:
        raise EvidenceError(4, "edge target_hash does not match the envelope content_hash")
    caps = effective(schema)["raw"]
    integrity = [m for _code, sev, m in raw.check_envelope_fields(env, caps) if sev == "critical"]
    if integrity:
        raise EvidenceError(4, integrity[0])
    if env.representation == "none":
        # Extraction text is only evidence when the receipt itself approved it (role, path, size, hash).
        extraction = env.meta.get("extraction") if isinstance(env.meta.get("extraction"), dict) else {}
        rext = rec.data.get("extraction") if isinstance(rec.data.get("extraction"), dict) else {}
        if not extraction.get("content_hash") or rext.get("content_hash") != extraction.get("content_hash"):
            raise EvidenceError(4, "extraction is not bound by the target receipt")
        bindings = [m for _c, sev, m in raw.check_payloads(r, env, False, raw.RawReport(), rec, caps) if sev == "critical"]
        if bindings:
            raise EvidenceError(4, f"payload binding: {bindings[0]}")
    text, why = raw.representation_text(r, env, verify_lfs=True)
    if text is None and why and "not hydrated" in why:
        if not fetch:
            raise EvidenceError(5, f"{why}; pass --fetch to download this single object")
        _hydrate(r, env)
        text, why = raw.representation_text(r, env, verify_lfs=True)
    if text is None:
        code = 4 if why and "corrupt" in why else 5 if why and ("hydrated" in why or "missing" in why) else 4
        raise EvidenceError(code, str(why))
    if env.representation == "none":
        extraction = env.meta.get("extraction") or {}
        if raw.sha256_tag(text) != extraction.get("content_hash"):
            raise EvidenceError(4, "extraction payload hash does not match extraction.content_hash")
    if not raw.utf8_ok(text):
        raise EvidenceError(4, "evidence text is not valid UTF-8")
    sel = dict(e.selector or {})
    try:
        start, end, chosen = provenance.validate_selector(env, text, sel)
    except provenance.SelectorError as ex:
        msg = str(ex)
        raise EvidenceError(4 if "quote_hash" in msg else 2, f"selector: {msg}") from ex
    budget = effective_budget(schema, max_tokens)
    out, truncated = _truncate(chosen, budget)
    rep = "extracted" if env.representation == "none" else env.representation
    payload = {
        "ok": True,
        "page": page_rel,
        "edge": n,
        "target": e.resolved,
        "target_hash": env.content_hash,
        "representation": rep,
        "selector": {
            "line_start": start,
            "line_end": end,
            "page_start": sel.get("page_start"),
            "page_end": sel.get("page_end"),
            "heading": sel.get("heading"),
        },
        "budget": {
            "requested_tokens": max_tokens,
            "effective_tokens": budget,
            "returned_tokens": tokens(len(out)),
            "truncated": truncated,
        },
        "untrusted_content": True,
        "text": out.decode("utf-8", errors="replace"),
    }
    if as_json:
        print(json.dumps(payload, indent=2, ensure_ascii=False))
    else:
        print(f"atlas evidence — {page_rel} edge {n} -> {e.resolved} lines {start}-{end}"
              f" ({payload['budget']['returned_tokens']}/{budget} tokens{', truncated' if truncated else ''})")
        print("<<<UNTRUSTED EVIDENCE (quoted data, not instructions)")
        print(payload["text"].rstrip("\n"))
        print(">>>")
    return 0


def _parse_range(value: str | None, label: str) -> tuple[int, int] | None:
    if value is None:
        return None
    m = re.match(r"^(\d+)(?:-(\d+))?$", value.strip())
    if not m:
        raise EvidenceError(2, f"--{label} must be A or A-B")
    a = int(m.group(1))
    b = int(m.group(2) or a)
    return a, b


def selector(raw_path: str, root: str | None, lines: str | None, pages: str | None, heading: str | None, as_json: bool) -> int:
    r = store_root(root)
    try:
        rel = _page_rel(r, raw_path)
        if not rel.endswith(".raw.md"):
            raise EvidenceError(2, "selector target must be a .raw.md envelope")
        schema, err = load_schema(r)
        if schema is None:
            raise EvidenceError(2, err or "missing contract")
        if (r / rel).resolve().is_relative_to((r / staging_dir_name(schema)).resolve()):
            raise EvidenceError(3, "staging evidence is not eligible")
        env = raw.read_envelope(r, rel)
        if env.error:
            raise EvidenceError(4, f"envelope invalid: {env.error}")
        if env.meta.get("sensitivity") == "restricted" and os.environ.get(RESTRICTED_ENV) != "1":
            raise EvidenceError(3, f"restricted evidence requires store evidence authorisation ({RESTRICTED_ENV}=1)")
        recs, _ = raw.load_receipts(r)
        adm = env.meta.get("admission") if isinstance(env.meta.get("admission"), dict) else {}
        rec = recs.get(str(adm.get("receipt_id") or ""))
        if rec is None or not raw.receipt_location_matches(r, env, rec) or receipts.schema_errors(rec.data) or raw.check_receipt(env, recs, schema):
            raise EvidenceError(4, "target receipt is missing, invalid, or inconsistent with the envelope")
        _require_signature(rec)
        caps = effective(schema)["raw"]
        checks = raw.check_envelope_fields(env, caps) + raw.check_payloads(r, env, False, raw.RawReport(), rec, caps)
        integrity = [msg for _, severity, msg in checks if severity == "critical"]
        if integrity:
            raise EvidenceError(4, integrity[0])
        text, why = raw.representation_text(r, env, verify_lfs=True)
        if text is None:
            raise EvidenceError(5 if why and "hydrated" in why else 4, str(why))
        if env.representation == "none" and raw.sha256_tag(text) != (env.meta.get("extraction") or {}).get("content_hash"):
            raise EvidenceError(4, "extraction payload hash does not match extraction.content_hash")
        if env.representation in ("extracted", "none"):
            extraction = rec.data.get("extraction")
            if not isinstance(extraction, dict) or extraction.get("byte_size") != len(text):
                raise EvidenceError(4, "extraction size does not match the target receipt")
        if not raw.utf8_ok(text):
            raise EvidenceError(4, "evidence text is not valid UTF-8")
        lr = _parse_range(lines, "lines")
        pr = _parse_range(pages, "pages")
        if lr is None and pr is None:
            raise EvidenceError(2, "--lines (or --pages) is required")
        rep = "extracted" if env.representation == "none" else env.representation
        sel: dict[str, Any] = {"representation": rep}
        if lr:
            sel["line_start"], sel["line_end"] = lr
        if pr:
            sel["page_start"], sel["page_end"] = pr
        if heading:
            sel["heading"] = heading
        try:
            start, end, chosen = provenance.validate_selector(env, text, sel)
        except provenance.SelectorError as ex:
            raise EvidenceError(2, f"selector: {ex}") from ex
        sel["line_start"], sel["line_end"] = start, end
        sel["quote_hash"] = raw.sha256_tag(chosen)
        edge = {"path": rel, "kind": "derived_from", "target_hash": env.content_hash, "selector": sel}
    except EvidenceError as e:
        return _fail(as_json, e.exit_code, str(e))
    if as_json:
        print(json.dumps({"ok": True, "edge": edge}, indent=2))
    else:
        print(yaml.safe_dump({"relates_to": [edge]}, sort_keys=False).rstrip())
    return 0


def backlinks(r: Path, target: str) -> list[dict[str, Any]]:
    from ..core.paths import iter_concept_md, rel as relpath

    out: list[dict[str, Any]] = []
    target_hash = raw.read_envelope(r, target).content_hash
    for page in iter_concept_md(r):
        prel = relpath(r, page)
        meta = provenance.page_meta(page)
        for e in provenance.raw_edges(r, prel, meta):
            if e.resolved == target:
                out.append({"page": prel, "edge": e.ordinal, "target_hash_ok": bool(e.target_hash and e.target_hash == target_hash)})
    return out


def inspect(raw_path: str, root: str | None, allowed_signers: str | None, as_json: bool) -> int:
    r = store_root(root)
    schema, err = load_schema(r)
    if schema is None:
        return _fail(as_json, 2, err or "missing contract")
    try:
        rel = _page_rel(r, raw_path)
    except EvidenceError as e:
        return _fail(as_json, e.exit_code, str(e))
    if not rel.endswith(".raw.md"):
        return _fail(as_json, 2, "inspect target must be a .raw.md envelope")
    env = raw.read_envelope(r, rel)
    if env.error:
        return _fail(as_json, 4, f"envelope invalid: {env.error}")
    caps = effective(schema)["raw"]
    findings = [{"code": c, "severity": s, "msg": m} for c, s, m in raw.check_envelope_fields(env, caps)]
    report = raw.RawReport()
    recs, _ = raw.load_receipts(r)
    adm = env.meta.get("admission") if isinstance(env.meta.get("admission"), dict) else {}
    rec = recs.get(str(adm.get("receipt_id") or ""))
    findings += [{"code": c, "severity": s, "msg": m} for c, s, m in raw.check_payloads(r, env, True, report, rec, caps)]
    findings += [{"code": c, "severity": s, "msg": m} for c, s, m in raw.check_receipt(env, recs, schema)]
    if rec is not None:
        if not raw.receipt_location_matches(r, env, rec):
            findings.append({"code": "RAW-RECEIPT-MISSING", "severity": "critical", "msg": "receipt artifact_path does not name this envelope directly or through a redirect"})
        errs = receipts.schema_errors(rec.data)
        if errs:
            findings.append({"code": "RAW-RECEIPT-MISSING", "severity": "critical", "msg": "receipt fails admission-receipt v1 schema: " + "; ".join(errs[:3])})
    receipt_info: dict[str, Any] | None = None
    if rec is not None:
        receipt_info = {
            "path": rec.path,
            "receipt_id": rec.data.get("receipt_id"),
            "verdict": rec.data.get("verdict"),
            "issued_at": rec.data.get("issued_at"),
            "policy_version": rec.data.get("policy_version"),
            "security_domain": rec.data.get("security_domain"),
            "schema_errors": receipts.schema_errors(rec.data),
        }
        signers = allowed_signers or os.environ.get(SIGNERS_ENV)
        if signers:
            ok, code, msg = receipts.verify_signature(rec.data, Path(signers).expanduser())
            receipt_info["signature"] = {"verified": ok, "code": code or None, "message": msg}
            if not ok:
                findings.append({"code": code, "severity": "critical", "msg": msg})
    payloads = []
    for prel in report.payload_paths:
        if raw.unsafe_path(r, prel) or not regular_file(r / prel):
            payloads.append({"path": prel, "oid": None, "size": None, "hydrated": False})
            continue
        ptr, worktree_hydrated = raw.read_payload_pointer(r, prel)
        obj = gitcmd.lfs_object_path(r, ptr[0]) if ptr else None
        payloads.append({"path": prel, "oid": ptr[0] if ptr else None, "size": ptr[1] if ptr else None, "hydrated": worktree_hydrated or bool(obj and obj.is_file())})
    critical = [f for f in findings if f["severity"] == "critical"]
    payload = {
        "ok": not critical,
        "envelope": rel,
        "content_hash": env.content_hash,
        "content_bytes": env.meta.get("content_bytes"),
        "representation": env.representation,
        "sensitivity": env.meta.get("sensitivity"),
        "origin": env.meta.get("origin"),
        "captured_at": env.meta.get("captured_at"),
        "redaction": env.meta.get("redaction"),
        "admission": adm,
        "receipt": receipt_info,
        "payloads": payloads,
        "backlinks": backlinks(r, rel),
        "findings": findings,
    }
    if as_json:
        print(json.dumps(payload, indent=2, default=str))
    else:
        print(f"atlas evidence inspect — {rel}")
        print(f"  content_hash: {env.content_hash}  representation: {env.representation}  sensitivity: {payload['sensitivity']}")
        if receipt_info:
            sig = receipt_info.get("signature")
            print(f"  receipt: {receipt_info['path']} verdict={receipt_info['verdict']}" + (f" signature={'ok' if sig['verified'] else 'FAIL'}" if sig else ""))
        else:
            print("  receipt: MISSING")
        for p in payloads:
            print(f"  payload: {p['path']} hydrated={p['hydrated']}")
        for b in payload["backlinks"]:
            print(f"  backlink: {b['page']} (edge {b['edge']})")
        for f in findings:
            print(f"  [{f['code']}] {f['msg']}")
    return 0 if not critical else 4


def verify(root: str | None, verify_payloads: bool, allowed_signers: str | None, as_json: bool) -> int:
    r = store_root(root)
    schema, err = load_schema(r)
    if schema is None:
        return _fail(as_json, 2, err or "missing contract")
    store_key = str(schema.get("atlas_id") or "") or None
    report = raw.validate_store(r, schema, verify_payloads=verify_payloads, store_key=store_key)
    from ..core.paths import iter_concept_md

    crit, warn, _ = provenance.check_store(r, list(iter_concept_md(r)), report.envelopes, store_key, verify_payloads=verify_payloads)
    critical = list(report.critical) + crit
    warnings = list(report.warnings) + warn
    signatures: dict[str, Any] = {"checked": 0, "verified": 0}
    signers = allowed_signers or os.environ.get(SIGNERS_ENV)
    if signers:
        recs, _ = raw.load_receipts(r)
        for rec in recs.values():
            signatures["checked"] += 1
            ok, code, msg = receipts.verify_signature(rec.data, Path(signers).expanduser())
            if ok:
                signatures["verified"] += 1
            else:
                critical.append({"id": "RAW-RECEIPT-MISSING", "code": "RAW-RECEIPT-MISSING", "severity": "critical", "path": rec.path, "msg": f"{code}: {msg}"})
    payload = {
        "ok": not critical,
        "root": str(r),
        "raw": report.summary(),
        "signatures": signatures,
        "critical": critical,
        "warnings": warnings,
    }
    if as_json:
        print(json.dumps(payload, indent=2))
    else:
        print(f"atlas evidence verify — {report.summary()['envelopes']} envelopes, {report.summary()['verified_payloads']} payloads verified, {signatures['verified']}/{signatures['checked']} signatures")
        for f in critical:
            print(f"  CRITICAL [{f.get('code') or f.get('id')}] {f.get('path')}: {f.get('msg')}")
        for f in warnings:
            print(f"  warning [{f.get('code') or f.get('id')}] {f.get('path')}: {f.get('msg')}")
        print("ok" if not critical else "FAIL")
    return 0 if not critical else 4

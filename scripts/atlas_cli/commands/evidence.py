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
from ..core.capabilities import effective, finding, validate
from ..core.deployment import deployment
from ..core.paths import regular_file, store_root
from ..core.recall_config import schema_version
from ..core.schema import load_schema, staging_dir_name

HARD_MAX_ENV = "ATLAS_EVIDENCE_HARD_MAX_TOKENS"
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


def _verified_target(root: Path, schema: dict[str, Any], rel: str) -> raw.Envelope:
    caps = effective(schema)["raw"]
    if not caps["enabled"] or validate(schema, "CONTRACT.json"):
        raise EvidenceError(3, "raw evidence is not enabled under a valid contract")
    if (root / rel).resolve().is_relative_to((root / staging_dir_name(schema)).resolve()):
        raise EvidenceError(3, "staging evidence is not eligible")
    header = raw.read_envelope(root, rel, header_only=True)
    if header.error:
        raise EvidenceError(4, f"target envelope invalid: {header.error}")
    adm = header.meta.get("admission") if isinstance(header.meta.get("admission"), dict) else {}
    recs, problems = raw.load_receipts(root)
    rec = recs.get(str(adm.get("receipt_id") or ""))
    if problems or rec is None or not raw.receipt_location_matches(root, header, rec) or receipts.schema_errors(rec.data, root):
        raise EvidenceError(4, "target receipt is missing, invalid, or inconsistent with the envelope")
    store = schema.get("atlas_id")
    if not store or store != rec.data["store_key"] or header.meta.get("sensitivity") != rec.data["sensitivity"]:
        raise EvidenceError(4, "receipt store or sensitivity mismatch")
    if rec.data["sensitivity"] == "restricted":
        try:
            grants = deployment(root).get("restricted_evidence")
        except ValueError:
            grants = None
        users = grants.get(store) if isinstance(grants, dict) else None
        if not isinstance(users, list) or not any(type(uid) is int and uid == os.geteuid() for uid in users):
            raise EvidenceError(3, "restricted evidence requires authorisation for this store and user")
    try:
        signers = receipts.trusted_signers(root)
    except ValueError as e:
        raise EvidenceError(4, f"receipt signature unchecked: {e}") from e
    ok, code, msg = receipts.verify_signature(rec.data, signers)
    if not ok:
        raise EvidenceError(4, f"target receipt signature is not trusted ({code}: {msg})")
    env = raw.read_envelope(root, rel)
    if env.error or env.frontmatter != header.frontmatter:
        raise EvidenceError(4, "target envelope changed while verifying")
    checks = raw.check_envelope_fields(env, caps) + raw.check_receipt(
        env, recs, schema, raw.invalid_receipt_ids(problems),
    )
    checks += raw.check_payloads(root, env, False, raw.RawReport(), rec, caps)
    for _, severity, message in checks:
        if severity == "critical":
            raise EvidenceError(4, message)
    return env


def _select(root: Path, env: raw.Envelope, sel: dict[str, Any], limit: int = 0, fetch: bool = False) -> provenance.Selection:
    source, why = raw.representation_source(root, env)
    if source is None and why and "not hydrated" in why and fetch:
        _hydrate(root, env)
        source, why = raw.representation_source(root, env)
    if source is None:
        if why and "not hydrated" in why:
            raise EvidenceError(5, f"{why}; pass --fetch to download this single object")
        raise EvidenceError(4, str(why))
    try:
        return provenance.select(env, source, sel, limit)
    except provenance.SelectorError as ex:
        msg = str(ex)
        raise EvidenceError(4 if "quote_hash" in msg or "corrupt" in msg else 2, f"selector: {msg}") from ex


def _hydrate(root: Path, env: raw.Envelope) -> None:
    """Fetch only the single extraction object this edge needs (``--fetch``)."""
    extraction = env.meta.get("extraction") if isinstance(env.meta.get("extraction"), dict) else {}
    rel = raw._payload_rel(env.path, extraction.get("payload"))
    if not rel or any(c in rel for c in "*?[],!\n"):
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
    if raw.is_raw_path(page_rel, r):
        raise EvidenceError(2, "evidence starts from a memory page, not a raw file")
    try:
        manifest = eligibility.compute(r, schema)
    except eligibility.EligibilityError as e:
        raise EvidenceError(3, f"eligibility could not be established: {e}") from e
    allowed, _ = eligibility.allowed_paths(manifest, include_archived=True)
    if page_rel not in allowed:
        raise EvidenceError(3, f"page {page_rel} is not eligible for recall")
    meta = provenance.page_meta(r / page_rel, schema_version(schema))
    edges = provenance.raw_edges(r, page_rel, meta)
    if n > len(edges):
        raise EvidenceError(2, f"edge {n} out of range ({len(edges)} raw derived_from edges)")
    e = edges[n - 1]
    if e.cross_store:
        raise EvidenceError(3, "cross-store raw edges are invalid in v0.15.0")
    if e.resolved is None:
        raise EvidenceError(4, f"edge target {e.path} does not exist")
    env = _verified_target(r, schema, e.resolved)
    if not e.target_hash or e.target_hash != env.content_hash:
        raise EvidenceError(4, "edge target_hash does not match the envelope content_hash")
    sel = dict(e.selector or {})
    budget = effective_budget(schema, max_tokens)
    selected = _select(r, env, sel, budget * 4, fetch)
    start, end, out, truncated = selected.start, selected.end, selected.text, selected.truncated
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
        if not raw.is_raw_path(rel, r):
            raise EvidenceError(2, "selector target is a legacy page, not a raw envelope")
        schema, err = load_schema(r)
        if schema is None:
            raise EvidenceError(2, err or "missing contract")
        env = _verified_target(r, schema, rel)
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
        selected = _select(r, env, sel)
        sel["line_start"], sel["line_end"] = selected.start, selected.end
        sel["quote_hash"] = selected.quote_hash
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

    schema, error = load_schema(r)
    if schema is None:
        raise EvidenceError(2, error or "missing contract")
    out: list[dict[str, Any]] = []
    target_hash = raw.read_envelope(r, target).content_hash
    version = schema_version(schema)
    for page in iter_concept_md(r, staging_dir_name(schema)):
        prel = relpath(r, page)
        meta = provenance.page_meta(page, version)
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
    if Path(rel).is_relative_to(staging_dir_name(schema)):
        return _fail(as_json, 3, "staging evidence is not eligible")
    if not rel.endswith(".raw.md"):
        return _fail(as_json, 2, "inspect target must be a .raw.md envelope")
    if not raw.is_raw_path(rel, r):
        return _fail(as_json, 2, "inspect target is a legacy page, not a raw envelope")
    env = raw.read_envelope(r, rel)
    if env.error:
        return _fail(as_json, 4, f"envelope invalid: {env.error}")
    caps = effective(schema)["raw"]
    findings = [{"code": c, "severity": s, "msg": m} for c, s, m in raw.check_envelope_fields(env, caps)]
    report = raw.RawReport()
    recs, receipt_problems = raw.load_receipts(r)
    adm = env.meta.get("admission") if isinstance(env.meta.get("admission"), dict) else {}
    receipt_id = str(adm.get("receipt_id") or "")
    rec = recs.get(receipt_id)
    for problem in receipt_problems:
        if Path(str(problem.get("path") or "")).name == f"{receipt_id}.receipt.json":
            findings.append({
                "code": "ADM-RECEIPT-INVALID",
                "severity": "critical",
                "msg": str(problem.get("msg") or "receipt is invalid"),
            })
    findings += [{"code": c, "severity": s, "msg": m} for c, s, m in raw.check_payloads(r, env, False, report, rec, caps)]
    findings += [
        {"code": c, "severity": s, "msg": m}
        for c, s, m in raw.check_receipt(env, recs, schema, raw.invalid_receipt_ids(receipt_problems))
    ]
    if rec is not None:
        if not raw.receipt_location_matches(r, env, rec):
            findings.append({"code": "ADM-RECEIPT-INVALID", "severity": "critical", "msg": "receipt artifact_path does not name this envelope directly or through a redirect"})
        errs = receipts.schema_errors(rec.data, r)
        if errs:
            findings.append({"code": "ADM-RECEIPT-INVALID", "severity": "critical", "msg": "receipt fails admission-receipt v1 schema: " + "; ".join(errs[:3])})
    receipt_info: dict[str, Any] | None = None
    if rec is not None:
        receipt_info = {
            "path": rec.path,
            "receipt_id": rec.data.get("receipt_id"),
            "verdict": rec.data.get("verdict"),
            "issued_at": rec.data.get("issued_at"),
            "policy_version": rec.data.get("policy_version"),
            "security_domain": rec.data.get("security_domain"),
            "schema_errors": errs,
        }
        if errs:
            ok, code, msg = False, "ADM-RECEIPT-INVALID", "invalid receipt"
        else:
            try:
                signers = receipts.trusted_signers(r, allowed_signers)
                ok, code, msg = receipts.verify_signature(rec.data, signers)
            except ValueError as e:
                ok, code, msg = False, "ADM-SIGNER-UNTRUSTED", f"unchecked: {e}"
        receipt_info["signature"] = {"verified": ok, "code": code or None, "message": msg}
        if not ok:
            findings.append(finding(code, "critical", rec.path, msg, schema.get("atlas_id")))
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
    report = raw.validate_store(
        r, schema, verify_payloads=verify_payloads, store_key=store_key,
        staging_dir=staging_dir_name(schema), include_staging=False,
    )
    from ..core.paths import iter_concept_md

    crit, warn, _ = provenance.check_store(
        r, list(iter_concept_md(r, staging_dir_name(schema))), report.envelopes,
        store_key, verify_payloads=verify_payloads, page_schema_version=schema_version(schema),
    )
    critical = list(report.critical) + crit
    warnings = list(report.warnings) + warn
    signatures: dict[str, Any] = {"checked": 0, "verified": 0}
    recs, _ = raw.load_receipts(r)
    try:
        signers = receipts.trusted_signers(r, allowed_signers)
    except ValueError as e:
        critical.append(finding("ADM-SIGNER-UNTRUSTED", "critical", raw.RECEIPTS_DIR, f"signatures unchecked: {e}", store_key))
    else:
        for rec in recs.values():
            if receipts.schema_errors(rec.data, r):
                continue  # Already reported by validate_store; never count it as trusted.
            signatures["checked"] += 1
            ok, code, msg = receipts.verify_signature(rec.data, signers)
            if ok:
                signatures["verified"] += 1
            else:
                critical.append(finding(code, "critical", rec.path, msg, store_key))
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

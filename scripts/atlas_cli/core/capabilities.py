"""Contract 0.14.0 capabilities (raw, jdex) and the shipped locked contract.

The normative limits and codes live in ``references/contracts/0.14.0/CONTRACT.json``
(the ws1-r2 locked contract, host-redacted). This module exposes the values
Atlas enforces and validates a store's optional ``capabilities`` block.
"""

from __future__ import annotations

import hashlib
import json
from functools import lru_cache
from pathlib import Path
from typing import Any

from .schema import CAPABILITY_RELEASE, skill_root

CONTRACT_VERSION = "0.14.0"
CONTRACT_REVISION = "ws1-r2"
RULES_VERSION = CONTRACT_VERSION
ACCEPTED_RELEASES = ("0.13.0", CAPABILITY_RELEASE)

RAW_DEFAULTS: dict[str, Any] = {
    "enabled": False,
    "inline_max_bytes": 262144,
    "frontmatter_max_bytes": 16384,
    "approval_threshold_bytes": 104857600,
}
JDEX_DEFAULTS: dict[str, Any] = {
    "enabled": False,
    "profile": "0.1.1",
    "registry": "00 System/00.00 JDex/jdex.md",
    "inbox_stale_days": 7,
    "redirects": ".atlas/redirects.yaml",
}

# Sergio's approved Wave 3 dates (wave3-deadline-proposal.md, approved 2026-12-20).
WAVE3_ENFORCEMENT_AT = "2027-06-01T00:00:00+02:00"
B18_NEW_STORE_EFFECTIVE_FROM = "2027-02-12"

RAW_ENVELOPE_SUFFIX = ".raw.md"
RAW_PAYLOAD_SUFFIX = ".raw.blob"
RAW_GITATTRIBUTES = (
    "*.raw.md   -filter -text",
    "*.raw.blob filter=lfs diff=lfs merge=lfs -text",
)

# New compile warnings that never change the exit code (CONTRACT diagnostics note).
NON_BLOCKING_CODES = frozenset(
    {
        "JDEX-MIGRATION-PENDING",
        "JDEX-POLICY-UNKNOWN",
        "RAW-ORPHAN",
        "RAW-LEGACY-PAGE",
        "SELECTOR-OVERLAP",
        "REDIRECT-CHAIN",
        "JDEX-RULE",
    }
)


def contract_path() -> Path:
    return skill_root() / "references" / "contracts" / CONTRACT_VERSION / "CONTRACT.json"


@lru_cache(maxsize=1)
def locked_contract() -> dict[str, Any]:
    """The shipped contract 0.14.0 document (empty dict when missing)."""
    try:
        data = json.loads(contract_path().read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return {}
    return data if isinstance(data, dict) else {}


def contract_codes() -> set[str]:
    """Every RAW-*, SELECTOR-*, REDIRECT-*, LINK-*, JDEX-* code in the locked contract."""
    diags = locked_contract().get("diagnostics") or {}
    codes: set[str] = set()
    for key in ("jdex_policy", "raw", "redirects"):
        for row in diags.get(key) or []:
            if isinstance(row, dict) and row.get("code"):
                codes.add(str(row["code"]))
    rules = diags.get("jdex_rules") or {}
    if rules.get("code"):
        codes.add(str(rules["code"]))
    return codes


def finding(
    code: str,
    severity: str,
    path: str,
    msg: str,
    store_key: str | None = None,
    blocking: bool | None = None,
    **extra: Any,
) -> dict[str, Any]:
    """CONTRACT finding shape: ``id`` duplicates ``code`` for 0.14.1 consumers."""
    if blocking is None:
        blocking = severity == "critical"
    out: dict[str, Any] = {
        "id": code,
        "code": code,
        "severity": severity,
        "blocking": blocking,
        "path": path,
        "msg": msg,
    }
    if store_key is not None:
        out["store_key"] = store_key
    out.update(extra)
    return out


def has_capabilities(schema: dict[str, Any] | None) -> bool:
    return isinstance(schema, dict) and "capabilities" in schema


def effective(schema: dict[str, Any] | None) -> dict[str, dict[str, Any]]:
    """Effective raw/jdex values: absent block or key means disabled with defaults."""
    caps = schema.get("capabilities") if isinstance(schema, dict) else None
    caps = caps if isinstance(caps, dict) else {}
    raw = dict(RAW_DEFAULTS)
    jdex = dict(JDEX_DEFAULTS)
    if isinstance(caps.get("raw"), dict):
        raw.update(caps["raw"])
    if isinstance(caps.get("jdex"), dict):
        jdex.update(caps["jdex"])
    raw["enabled"] = raw.get("enabled") is True
    jdex["enabled"] = jdex.get("enabled") is True
    return {"raw": raw, "jdex": jdex}


def raw_enabled(schema: dict[str, Any] | None) -> bool:
    return effective(schema)["raw"]["enabled"]


def jdex_enabled(schema: dict[str, Any] | None) -> bool:
    return effective(schema)["jdex"]["enabled"]


def validate(schema: dict[str, Any], contract_name: str, run_json_schema: bool = True) -> list[dict[str, Any]]:
    """Contract 0.14.0 shape: stamp vs capabilities and the capabilities schema.

    ``run_json_schema`` is False when store-v2 validation (which references the
    same capabilities schema) already ran, so findings are not duplicated.
    """
    findings: list[dict[str, Any]] = []
    if not has_capabilities(schema):
        return findings
    release = schema.get("atlas_release")
    if release != CAPABILITY_RELEASE:
        findings.append(
            {
                "id": "stamp_shape",
                "path": contract_name,
                "msg": (
                    f"a capabilities block requires atlas_release {CAPABILITY_RELEASE!r} "
                    f"(found {release!r}); restamp required"
                ),
            }
        )
    if run_json_schema:
        from .recall_config import RecallConfigError, validate_against

        try:
            errs = validate_against("capabilities-v1.schema.json", schema.get("capabilities"))
        except RecallConfigError as e:
            errs = [str(e)]
        for msg in errs:
            findings.append({"id": "schema_v2", "path": contract_name, "msg": f"capabilities{msg[1:] if msg.startswith('$') else ': ' + msg}"})
    return findings


def file_digest(path: Path) -> str | None:
    try:
        return "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()
    except OSError:
        return None

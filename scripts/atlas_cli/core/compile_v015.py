"""Contract 0.14.0 compile checks (cli-contracts 1.3 steps 2-8).

Runs after the unchanged 0.14.1 checks. A valid 0.13.0 store with no
``capabilities``, no raw content, no redirects file and no fleet binding gets
no new findings (AC01/B01).
"""

from __future__ import annotations

import datetime as dt
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from . import capabilities as caps_core
from . import eligibility, fleet_policy, jdex, provenance, raw, redirects, xref
from .paths import iter_concept_md
from .recall_config import schema_version
from .schema import staging_dir_name


@dataclass
class V015Result:
    critical: list[dict[str, Any]] = field(default_factory=list)
    warnings: list[dict[str, Any]] = field(default_factory=list)
    info: list[dict[str, Any]] = field(default_factory=list)
    extras: dict[str, Any] = field(default_factory=dict)

    def add(self, f: dict[str, Any]) -> None:
        sev = f.get("severity")
        if sev == "critical":
            self.critical.append(f)
        elif sev == "warning":
            self.warnings.append(f)
        else:
            self.info.append(f)


def link_findings(
    root: Path, schema: dict[str, Any], migration_check: bool, *, mesh_root: Path | None = None
) -> list[dict[str, Any]]:
    """LINK-INTO-INBOX (always) and JDEX-LINK-UNRESOLVED (``--migration-check`` only)."""
    store_key = str(schema.get("atlas_id") or "")
    out: list[dict[str, Any]] = []
    mesh_root = root if mesh_root is None else mesh_root
    for ref in xref.inbound(mesh_root, store_key):
        target = ref.target_path
        live = redirects.resolve_path(root, target)
        if jdex.is_inbox_path(target) or (live and jdex.is_inbox_path(live)):
            out.append(
                caps_core.finding(
                    "LINK-INTO-INBOX",
                    "critical",
                    target,
                    f"atlas:// reference from {ref.store}:{ref.page} targets a .01 Inbox path",
                    store_key,
                )
            )
        if migration_check and live is None:
            out.append(
                caps_core.finding(
                    "JDEX-LINK-UNRESOLVED",
                    "critical",
                    target,
                    f"inbound reference from {ref.store}:{ref.page} cannot be verified after the moves",
                    store_key,
                )
            )
    for ref in xref.refs_in(root, store_key):
        if ref.target_id == store_key:
            continue
        if jdex.is_inbox_path(ref.target_path):
            out.append(
                caps_core.finding(
                    "LINK-INTO-INBOX",
                    "critical",
                    ref.page,
                    f"atlas:// reference to {ref.target_id}/{ref.target_path} targets a .01 Inbox path",
                    store_key,
                )
            )
        if migration_check:
            mroot = xref.member_root(mesh_root, ref.target_id)
            if mroot is not None and redirects.resolve_path(mroot, ref.target_path) is None:
                out.append(
                    caps_core.finding(
                        "JDEX-LINK-UNRESOLVED",
                        "critical",
                        ref.page,
                        f"outbound reference to {ref.target_id}/{ref.target_path} does not resolve",
                        store_key,
                    )
                )
    return out


def run(
    root: Path,
    schema: dict[str, Any] | None,
    contract: dict[str, Any] | None,
    contract_name: str,
    *,
    verify_payloads: bool = False,
    fleet_policy_src: str | None = None,
    fleet_compliance: bool = False,
    migration_check: bool = False,
    now: dt.datetime | None = None,
    schema_v2_validated: bool = False,
) -> V015Result:
    res = V015Result()
    now = now or dt.datetime.now(dt.timezone.utc)
    invalid_capabilities = False
    if contract is not None:
        for f in caps_core.validate(contract, contract_name):
            if f.get("id") == "schema_v2":
                invalid_capabilities = True
                if schema_v2_validated:
                    continue
            f.setdefault("severity", "critical")
            res.critical.append(f)
    if schema is None or invalid_capabilities:
        return res
    store_key = str(schema.get("atlas_id") or "") or None
    eff = caps_core.effective(schema)
    res.extras["capabilities"] = eff
    staging = staging_dir_name(schema)

    # Raw (step 3)
    report = raw.validate_store(root, schema, verify_payloads=verify_payloads, store_key=store_key, staging_dir=staging)
    for f in report.critical + report.warnings + report.info:
        res.add(f)
    res.extras["raw"] = report.summary()

    # Provenance selectors (step 4) + orphans
    if report.envelopes or eff["raw"]["enabled"]:
        pages = list(iter_concept_md(root, staging))
        crit, warn, referenced = provenance.check_store(root, pages, report.envelopes, store_key)
        res.critical.extend(crit)
        res.warnings.extend(warn)
        for rel in sorted(report.envelopes):
            if rel not in referenced:
                res.warnings.append(
                    caps_core.finding("RAW-ORPHAN", "warning", rel, "no memory derives from this capture", store_key, blocking=False)
                )

    # Redirects (step 5)
    crit, warn = redirects.validate(root, store_key)
    res.critical.extend(crit)
    res.warnings.extend(warn)
    for f in link_findings(root, schema, migration_check):
        res.add(f)

    # JDex rules (step 6)
    if eff["jdex"]["enabled"]:
        findings, info = jdex.run_rules(root, schema, now=now, store_key=store_key)
        for f in findings:
            res.add(f)
        res.extras["jdex"] = info
    else:
        res.extras["jdex"] = {"enabled": False}

    # Fleet policy (step 7)
    project = root
    try:
        from . import index_location

        project = index_location.resolve(root).project_root
    except Exception:  # noqa: BLE001 - policy cache falls back to the store root
        project = root
    state = fleet_policy.load_state(store_key or "", fleet_policy_src, Path(project), now)
    decision = fleet_policy.decide(root, schema, state, now, store_key=store_key, fleet_compliance=fleet_compliance)
    if decision is not None:
        res.add(decision)
    res.extras["policy"] = state.block()
    res.extras["_policy_digest"] = state.digest
    _ = schema_version
    return res


def write_eligibility(root: Path, schema: dict[str, Any], policy_digest: str | None) -> dict[str, Any]:
    manifest = eligibility.compute(root, schema, policy_digest)
    path = eligibility.write(root, manifest)
    return {
        "path": str(path),
        "digest": manifest["digest"],
        "default_count": len(manifest["default"]),
        "historical_extra_count": len(manifest["historical_extra"]),
    }

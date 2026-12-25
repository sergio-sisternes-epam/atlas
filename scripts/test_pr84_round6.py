"""Focused regressions for the sixth PR 84 review pass."""

import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.commands import jdex_cmd
from atlas_cli.core import raw, receipts, xref
from atlas_cli.core.compile_v015 import link_findings
from atlas_cli.core.mesh_scope import node_id
from v015_testlib import (
    NOW,
    STORE_ID,
    atlas_json,
    commit_all,
    contract,
    derived_page,
    git,
    make_store,
    page,
    registry_text,
    set_contract,
    status,
    write,
)
from ws1_evidence_testlib import sign as _sign, synthetic_capture

OTHER_ID = "example.org/test-owner/other"
MID = "01JFR2V3K0A1B2C3D4E5F6G7H8"


# ---------------------------------------------------------------- evidence signatures


def _signer(tmp_path: Path) -> tuple[Path, Path]:
    key = tmp_path / "admission_key"
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)], check=True)
    signers = tmp_path / "allowed_signers"
    pub = (tmp_path / "admission_key.pub").read_text().strip()
    signers.write_text(f'{receipts.PRINCIPAL} namespaces="{receipts.NAMESPACE}" {pub}\n')
    return key, signers


def _downgrade(root: Path, cap: dict[str, str]) -> None:
    envelope = root / cap["envelope"]
    envelope.write_text(envelope.read_text().replace("sensitivity: restricted", "sensitivity: internal"))
    receipt = root / cap["receipt"]
    receipt.write_text(receipt.read_text().replace('"sensitivity": "restricted"', '"sensitivity": "internal"'))


def test_evidence_show_and_selector_verify_configured_signers(tmp_path):
    key, signers = _signer(tmp_path)
    root = make_store(tmp_path, raw=True)
    good = synthetic_capture(root, "notes", "public", b"public line\n")
    _sign(root / good["receipt"], key)
    secret = synthetic_capture(root, "notes", "secret", b"secret line\n", sensitivity="restricted")
    _sign(root / secret["receipt"], key)
    derived_page(root, "notes/good.md", good["envelope"], good["content_hash"])
    derived_page(root, "notes/secret.md", secret["envelope"], secret["content_hash"])
    write(tmp_path, "atlas/deployment.json", json.dumps({"admission_allowed_signers": str(signers), "receipt_host": STORE_ID.split("/")[0]}))
    env = {"ATLAS_ADMISSION_ALLOWED_SIGNERS": str(signers), "XDG_CONFIG_HOME": str(tmp_path)}
    show = ("evidence", "--edge", "1", "--max-tokens", "10", "--root", str(root))

    code, result = atlas_json(show[0], "notes/good.md", *show[1:], env=env)
    assert code == 0 and result["text"] == "public line\n", result
    code, result = atlas_json(show[0], "notes/secret.md", *show[1:], env=env)
    assert code == 3 and "text" not in result, result

    _downgrade(root, secret)
    code, result = atlas_json(show[0], "notes/secret.md", *show[1:], env=env)
    assert code == 4 and "text" not in result and "signature" in result["error"], result
    code, result = atlas_json("evidence", "selector", secret["envelope"], "--lines", "1", "--root", str(root), env=env)
    assert code == 4 and "edge" not in result and "signature" in result["error"], result
    code, result = atlas_json("evidence", "selector", good["envelope"], "--lines", "1", "--root", str(root), env=env)
    assert code == 0 and result["edge"]["target_hash"] == good["content_hash"], result


# ---------------------------------------------------------------- hydrated LFS payloads


def _hydrated_capture(tmp_path: Path) -> tuple[Path, dict[str, str], bytes]:
    root = make_store(tmp_path, raw=True)
    extraction = b"extracted line one\nextracted line two\n"
    cap = synthetic_capture(root, "notes", "scan", b"", representation="none", payload=b"%PDF synthetic\n", extraction=extraction)
    derived_page(root, "notes/derived.md", cap["envelope"], cap["content_hash"])
    commit_all(root, "capture with pointers")
    # A normal `git lfs` checkout smudges the tracked pointers into payload bytes.
    (root / cap["payload"]).write_bytes(b"%PDF synthetic\n")
    (root / cap["extraction"]).write_bytes(extraction)
    return root, cap, extraction


def test_hydrated_lfs_checkout_payloads_are_accepted(tmp_path):
    root, cap, extraction = _hydrated_capture(tmp_path)
    ptr, hydrated = raw.read_payload_pointer(root, cap["extraction"])
    assert hydrated and ptr == (raw.sha256_hex(extraction), len(extraction))
    env = raw.read_envelope(root, cap["envelope"])
    report = raw.RawReport()
    recs, _ = raw.load_receipts(root)
    rec = recs[env.meta["admission"]["receipt_id"]]
    findings = raw.check_payloads(root, env, True, report, rec, {"approval_threshold_bytes": 104857600})
    assert not findings and report.verified_payloads == 2, findings
    assert raw.representation_text(root, env) == (extraction, None)
    code, result = atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "20", "--root", str(root))
    assert code == 0 and result["text"] == extraction.decode(), result
    code, result = atlas_json("evidence", "inspect", cap["envelope"], "--root", str(root))
    assert all(p["oid"] and p["hydrated"] for p in result["payloads"]), result


def test_modified_hydrated_and_untracked_blobs_still_fail_integrity(tmp_path):
    root, cap, _ = _hydrated_capture(tmp_path)
    (root / cap["extraction"]).write_bytes(b"tampered extraction\n")
    assert raw.read_payload_pointer(root, cap["extraction"]) == (None, False)
    code, result = atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "20", "--root", str(root))
    assert code == 4 and "text" not in result, result
    write(root, "notes/stray.raw.blob", b"untracked payload bytes\n")
    assert raw.read_payload_pointer(root, "notes/stray.raw.blob") == (None, False)
    report = raw.validate_store(root, contract(root))
    assert any(f.get("path") == "notes/stray.raw.blob" and "not a Git LFS pointer" in f.get("msg", "") for f in report.critical), report.critical


# ---------------------------------------------------------------- JDex publish / rollback


def _applied_migration(tmp_path: Path) -> tuple[Path, str]:
    from v015_testlib import migration_origin

    root = make_store(tmp_path)
    migration_origin(root)
    draft = tmp_path / "draft-jdex.md"
    draft.write_text(registry_text(closed=False), encoding="utf-8")
    mapping = tmp_path / "mapping.jsonl"
    mapping.write_text(json.dumps({"src": "notes", "id": "10.11", "legacy": True}) + "\n")
    _, plan = atlas_json("jdex", "migrate", "--dry-run", "--root", str(root), "--jdex", str(draft), "--mapping", str(mapping), "--out", str(tmp_path / "plans"), "--now", NOW)
    code, applied = atlas_json("jdex", "migrate", "--apply", plan["plan_path"], "--root", str(root), "--approved-by", "test-steward", "--staging", str(tmp_path / "staging"), "--now", NOW)
    assert code == 0, applied
    return root, plan["migration_id"]


def _rewrite_branch(root: Path, tmp_path: Path, mid: str, *, atlas_id: str | None, receipt_key: str) -> None:
    wt = tmp_path / "tamper"
    git(root, "worktree", "add", "-q", str(wt), f"atlas-migration/{mid}")
    if atlas_id is not None:
        c = contract(wt)
        c["atlas_id"] = atlas_id
        set_contract(wt, c)
    rp = wt / f".atlas/jdex-migration/{mid}.json"
    data = json.loads(rp.read_text())
    data["store_key"] = receipt_key
    rp.write_text(json.dumps(data, indent=2) + "\n")
    commit_all(wt, "change identity")
    git(root, "worktree", "remove", "--force", str(wt))


def test_publish_rejects_candidate_identity_change(tmp_path):
    root, mid = _applied_migration(tmp_path)
    head = git(root, "rev-parse", "HEAD")
    _rewrite_branch(root, tmp_path, mid, atlas_id=OTHER_ID, receipt_key=OTHER_ID)
    code, result = atlas_json("jdex", "migrate", "--publish", mid, "--root", str(root))
    assert code == 4 and "store_key" in result["error"], result
    assert git(root, "rev-parse", "HEAD") == head


def test_publish_rejects_candidate_atlas_id_change_with_bound_receipt(tmp_path):
    root, mid = _applied_migration(tmp_path)
    head = git(root, "rev-parse", "HEAD")
    _rewrite_branch(root, tmp_path, mid, atlas_id=OTHER_ID, receipt_key=STORE_ID)
    code, result = atlas_json("jdex", "migrate", "--publish", mid, "--root", str(root))
    assert code == 4 and "atlas_id" in result["error"], result
    assert git(root, "rev-parse", "HEAD") == head and status(root) == ""


def test_rollback_rejects_unbound_or_malformed_receipt_before_moves(tmp_path):
    root = make_store(tmp_path)
    git(root, "tag", "baseline")
    head = git(root, "rev-parse", "HEAD")
    bound = {
        "receipt_version": 1, "migration_id": MID, "store_key": STORE_ID,
        "baseline_tag": "baseline", "moves": [{"from": "notes/old.md", "to": "notes/alpha.md"}],
    }
    cases = [
        ([], "must be an object"),
        ({**bound, "migration_id": "01JFR2V3K0A1B2C3D4E5F6G7H9"}, "migration_id"),
        ({**bound, "store_key": OTHER_ID}, "store_key"),
        ({**bound, "receipt_version": 2}, "receipt_version"),
        ({**bound, "baseline_tag": ["baseline"]}, "baseline_tag"),
        ({**bound, "moves": {"from": "x"}}, "moves"),
        ({**bound, "moves": [{"from": "../escape.md", "to": "notes/alpha.md"}]}, "moves"),
    ]
    for data, needle in cases:
        write(root, f".atlas/jdex-migration/{MID}.json", json.dumps(data))
        commit_all(root, "receipt")
        code, result = atlas_json("jdex", "migrate", "--rollback", MID, "--dry-run", "--root", str(root))
        assert code == 4 and needle in result["error"] and "moves" not in result, (data, result)
        code, result = atlas_json("jdex", "migrate", "--rollback", MID, "--root", str(root))
        assert code == 4 and needle in result["error"], (data, result)
        assert (root / "notes/alpha.md").is_file() and not (root / "notes/old.md").exists()
        assert not (root / f".atlas/jdex-migration/{MID}.rollback.json").exists()
    assert git(root, "rev-list", "--count", f"{head}..HEAD") == str(len(cases))


# ---------------------------------------------------------------- inbound xref privacy


def test_inbound_refs_from_restricted_pages_are_validated_but_not_named(tmp_path):
    root = make_store(tmp_path)
    other = make_store(tmp_path, "other", atlas_id=OTHER_ID)
    inbox = node_id(STORE_ID, "10 Projects/10.01 Inbox/item.md")
    write(other, "secret/plans.md", page("Plans", "sensitivity: restricted\n", body=f"See {inbox}.\n"))
    write(other, "notes/open.md", page("Open", body=f"See {inbox}.\n"))
    with patch.object(xref, "members", return_value=[(OTHER_ID, other)]):
        refs = xref.inbound(root, STORE_ID)
        findings = link_findings(root, {"atlas_id": STORE_ID}, migration_check=True)
    assert sorted((r.page, r.withheld) for r in refs) == [("<withheld>", True), ("notes/open.md", False)]
    assert all(r.store == OTHER_ID for r in refs)
    text = json.dumps(findings)
    assert "secret/plans.md" not in text and f"{OTHER_ID}:<withheld>" not in text
    assert [f["code"] for f in findings].count("LINK-INTO-INBOX") == 2
    assert f"{OTHER_ID}:notes/open.md" in text and "withheld restricted page" in text


def _mesh(*stores: tuple[str, Path]):
    """Patch ``xref.members`` with a mesh of ``stores``: every member except the asking root."""
    return patch.object(
        xref, "members", side_effect=lambda r: [(sid, p) for sid, p in stores if p.resolve() != Path(r).resolve()]
    )


def test_consumer_staging_drafts_are_not_inbound_dependencies(tmp_path):
    root = make_store(tmp_path)
    other = make_store(tmp_path, "other", atlas_id=OTHER_ID)
    data = contract(other)
    data["structure"]["staging_dir"] = "work/drafts"
    set_contract(other, data)
    inbox = node_id(STORE_ID, "10 Projects/10.01 Inbox/item.md")
    for rel in ("staging/draft.md", "work/drafts/draft.md", "work/drafts/deep/draft.md", ".atlas-ingest-x1/draft.md"):
        write(other, rel, page("Draft", body=f"Unpublished draft linking {inbox}.\n"))
    write(other, "work/published.md", page("Published", body=f"See {node_id(STORE_ID, 'notes/alpha.md')}.\n"))
    with _mesh((STORE_ID, root), (OTHER_ID, other)):
        refs = xref.inbound(root, STORE_ID)
        findings = link_findings(root, {"atlas_id": STORE_ID}, migration_check=True)
        own = link_findings(other, {"atlas_id": OTHER_ID}, migration_check=False)
        pages = [r.page for r in xref.refs_in(other, OTHER_ID)]
    assert [(r.page, r.target_path) for r in refs] == [("work/published.md", "notes/alpha.md")]
    assert findings == [] and own == [] and pages == ["work/published.md"]


def test_incomplete_consumer_inspection_is_not_zero_references(tmp_path):
    root = make_store(tmp_path)
    other = make_store(tmp_path, "other", atlas_id=OTHER_ID)
    data = {"store_key": STORE_ID, "link_impact": {"inbound": [{"consumer": OTHER_ID, "references": 1}]}}
    target = other / "notes/alpha.md"
    original = Path.read_text

    def check():
        assert "JDEX-LINK-UNRESOLVED" in jdex_cmd._consumer_problems(root, data)[0]
        finding, = link_findings(root, {"atlas_id": STORE_ID}, True)
        assert finding["code"] == "JDEX-LINK-UNRESOLVED" and finding["blocking"]
        assert target.name not in finding["msg"]

    with _mesh((STORE_ID, root), (OTHER_ID, other)):
        for error in (PermissionError(), OSError()):
            def fail(path, *args, **kwargs):
                if path == target:
                    raise error
                return original(path, *args, **kwargs)

            with patch.object(Path, "read_text", fail):
                check()
        target.write_bytes(b"not utf8: \xff")
        check()
    write(tmp_path, "atlas-mesh.json", "{")
    check()


def test_raw_aliases_are_not_references_and_never_named(tmp_path):
    root = make_store(tmp_path)
    other = make_store(tmp_path, "other", atlas_id=OTHER_ID)
    inbox = node_id(STORE_ID, "10 Projects/10.01 Inbox/rawsecret-target.md")
    write(other, "notes/typed.md", f"---\ntype: raw\n---\nCaptured {inbox}\n")
    write(other, "notes/disguised.md", f"---\ntitle: Retry: policy\ntype: 'raw' # evidence\n---\nCaptured {inbox}\n")
    envelope = write(other, "notes/capture.raw.md", f"---\ntype: raw\n---\nCaptured {inbox}\n")
    os.link(envelope, other / "notes/envelope-alias.md")
    payload = write(other, "notes/capture.raw.blob", f"Hydrated payload {inbox}\n")
    os.link(payload, other / "notes/payload.md")
    staged = write(other, "staging/held.raw.blob", f"Staged payload {inbox}\n")
    os.link(staged, other / "notes/staged-payload.md")
    pruned = write(other, "templates/drafts/kept.raw.blob", f"Template payload {inbox}\n")
    os.link(pruned, other / "notes/template-payload.md")
    foreign = write(root, "notes/evidence.raw.blob", f"Target-store payload {inbox}\n")
    os.link(foreign, other / "notes/cross-store.md")
    # A legacy SCHEMA 1.x page with a colon in a value is still a live reference.
    write(other, "notes/legacy.md", page("Retry: policy", body=f"See {node_id(STORE_ID, 'notes/alpha.md')}.\n"))
    with _mesh((STORE_ID, root), (OTHER_ID, other)):
        refs = xref.inbound(root, STORE_ID)
        findings = link_findings(root, {"atlas_id": STORE_ID}, migration_check=True)
        own = link_findings(other, {"atlas_id": OTHER_ID}, migration_check=True)
    assert [(r.page, r.target_path) for r in refs] == [("notes/legacy.md", "notes/alpha.md")]
    assert findings == [] and own == []
    text = json.dumps([findings, own, [r.__dict__ for r in refs]])
    assert "rawsecret" not in text and "Inbox" not in text


def test_deeply_nested_consumer_header_does_not_abort_inbound_scan(tmp_path):
    root = make_store(tmp_path)
    other = make_store(tmp_path, "other", atlas_id=OTHER_ID)
    deep = "nested: " + "[" * 700 + "]" * 700
    write(other, "notes/deep.md", f"---\n{deep}\n---\nSee {node_id(STORE_ID, 'notes/alpha.md')}.\n")
    with _mesh((STORE_ID, root), (OTHER_ID, other)):
        refs = xref.inbound(root, STORE_ID)
    assert [(r.page, r.target_path) for r in refs] == [("notes/deep.md", "notes/alpha.md")]


def test_malformed_consumer_structure_keeps_default_staging_pruned(tmp_path):
    root = make_store(tmp_path)
    other = make_store(tmp_path, "other", atlas_id=OTHER_ID)
    data = contract(other)
    data["structure"] = "not a mapping"
    set_contract(other, data)
    write(other, "staging/draft.md", page("Draft", body=f"See {node_id(STORE_ID, '10 Projects/10.01 Inbox/item.md')}.\n"))
    with _mesh((STORE_ID, root), (OTHER_ID, other)):
        assert xref.inbound(root, STORE_ID) == []


if __name__ == "__main__":
    def run_case(fn):
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r6-") as directory:
            if fn.__code__.co_argcount:
                fn(Path(directory))
            else:
                fn()

    suite = unittest.TestSuite(
        unittest.FunctionTestCase(lambda fn=fn: run_case(fn), description=name)
        for name, fn in sorted(globals().copy().items()) if name.startswith("test_") and callable(fn)
    )
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

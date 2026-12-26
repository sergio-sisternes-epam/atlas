"""Focused regressions for the fourth PR 84 review pass."""

import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.commands import evidence, ingest, jdex_cmd, mv
from atlas_cli.core import (
    eligibility,
    fleet_policy,
    gitcmd,
    index_location,
    jdex,
    mesh_scope,
    projection,
    provenance,
    raw,
    redirects,
    schema_upgrade,
)
from atlas_cli.core.schema_upgrade import acquire_store_lock, release_store_lock
from test_pr84_round3_jdex import _two_system_registry
from v015_testlib import (
    JDEX_CAP,
    NOW,
    REGISTRY_REL,
    atlas_json,
    commit_all,
    contract,
    derived_page,
    git,
    lfs_pointer,
    make_store,
    synthetic_host,
    page,
    set_contract,
    write,
)
from ws1_evidence_testlib import configure_admission, synthetic_capture


def test_system_qualified_placement_and_checker(tmp_path):
    root = make_store(tmp_path, jdex=dict(JDEX_CAP))
    reg = jdex.parse_registry_text(_two_system_registry())
    for folder in ("A01/00 System/00.00 JDex", "A01/10 Projects/10.11 First", "B02/10 Projects/10.11 Second"):
        write(root, f"{folder}/index.md", "# Index\n")
    rows = [{"path": "/" + p.relative_to(root).as_posix(), "kind": "folder"} for p in root.rglob("*") if p.is_dir()]
    findings = jdex.builtin_check(root, reg, rows, REGISTRY_REL, None)
    assert not [f for f in findings if f.get("jd_code") == "JD004"]
    assert jdex.placement_problem(root, reg, "B02/10 Projects/10.11 Second/note.md") is None
    reg.categories[-1].ids.clear()
    assert jdex.placement_problem(root, reg, "B02/10 Projects/10.11 Second/note.md")
    assert any(f.get("jd_code") == "JD009B" for f in jdex.builtin_check(root, reg, rows, REGISTRY_REL, None))


def test_partial_archive_uses_source_system(tmp_path):
    root = make_store(tmp_path, jdex=dict(JDEX_CAP))
    write(root, REGISTRY_REL, _two_system_registry())
    for folder in ("A01/10 Projects/10.11 First", "B02/10 Projects/10.11 Second"):
        write(root, f"{folder}/note.md", page("Note"))
    with patch.object(mv, "run", return_value=0) as run:
        assert jdex_cmd.archive("B02/10 Projects/10.11 Second/note.md", str(root), None, "2026", NOW, True, True, True) == 0
    assert run.call_args.args[1] == "B02/10 Projects/10.09 Archive/2026/10.11 note.md"


def test_page_relative_historical_raw_target(tmp_path):
    root = make_store(tmp_path)
    write(root, "new/cap.raw.md", "capture")
    redirects.save(root, redirects.Redirects(1, [{"from": "notes/cap.raw.md", "to": "new/cap.raw.md", "moved_at": "2026-12-01", "reason": "renamed"}]))
    edges = provenance.raw_edges(root, "notes/derived.md", {"relates_to": [{"kind": "derived_from", "path": "cap.raw.md"}]})
    assert edges[0].resolved == "new/cap.raw.md"
    assert provenance.resolve_target(root, "notes/derived.md", "../../outside.raw.md") is None


def test_staging_target_and_alias_are_ineligible(tmp_path):
    root = make_store(tmp_path, raw=True)
    schema = contract(root)
    schema["structure"]["staging_dir"] = "drafts"
    set_contract(root, schema)
    cap = synthetic_capture(root, "drafts", "capture", b"secret\n")
    derived_page(root, "notes/derived.md", cap["envelope"], cap["content_hash"])
    write(root, "drafts/secret.md", page("Secret"))
    (root / "notes/alias.md").symlink_to(root / "drafts/secret.md")
    allowed, _ = eligibility.allowed_paths(eligibility.compute(root, schema))
    assert "drafts/secret.md" not in allowed
    code, result = atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "10", "--root", str(root))
    assert code == 3 and "text" not in result


def test_eligibility_rejects_symlinked_base(tmp_path):
    for base in (".atlas", ".atlas/indexes"):
        root = make_store(tmp_path / base.replace("/", "-"))
        outside = tmp_path / ("outside-" + base.replace("/", "-"))
        outside.mkdir()
        target = root.parent / base
        target.parent.mkdir(parents=True, exist_ok=True)
        target.symlink_to(outside, target_is_directory=True)
        with unittest.TestCase().assertRaises(index_location.IndexLocationError):
            eligibility.manifest_path(root)


def test_eligibility_temporary_file_does_not_follow_symlink(tmp_path):
    root = make_store(tmp_path)
    dest = eligibility.manifest_path(root)
    dest.parent.mkdir(parents=True)
    outside = tmp_path / "outside"
    outside.write_text("unchanged")
    dest.with_suffix(".json.tmp").symlink_to(outside)
    eligibility.write(root, {"version": 1})
    assert outside.read_text() == "unchanged"
    assert not dest.is_symlink()
    assert json.loads(dest.read_text()) == {"version": 1}


def test_extraction_receipt_and_tampered_envelope_refused(tmp_path):
    root = make_store(tmp_path, raw=True)
    cap = synthetic_capture(root, "notes", "scan", b"", representation="extracted", payload=b"source", extraction=b"approved\n")
    derived_page(root, "notes/derived.md", cap["envelope"], cap["content_hash"])
    receipt = root / cap["receipt"]
    original = json.loads(receipt.read_text())
    rec = dict(original)
    rec.pop("extraction")
    receipt.write_text(json.dumps(rec))
    assert raw.check_receipt(raw.read_envelope(root, cap["envelope"]), {original["receipt_id"]: raw.Receipt(cap["receipt"], rec, 0)}, contract(root))
    code, result = atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "10", "--root", str(root))
    assert code == 4 and "text" not in result
    receipt.write_text(json.dumps(original))
    env = root / cap["envelope"]
    data = env.read_text()
    data = data.replace("extraction:\n  content_hash: " + original["extraction"]["content_hash"] + "\n  tool: synthetic-extractor/1\n", "")
    env.write_text(data.replace("approved\n", "tampered\n"))
    code, result = atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "10", "--root", str(root))
    assert code == 4 and "text" not in result


def test_selector_authorisation_before_read(tmp_path):
    root = make_store(tmp_path, raw=True)
    cap = synthetic_capture(root, "notes", "secret", b"private\n", sensitivity="restricted")
    env = {k: v for k, v in os.environ.items() if k != "ATLAS_EVIDENCE_AUTHORISED"}
    with synthetic_host(), patch.dict(os.environ, env, clear=True), patch.object(raw, "representation_text", side_effect=AssertionError("must not read")):
        assert evidence.selector(cap["envelope"], str(root), "1", None, "private", True) == 3
        path = root / cap["envelope"]
        path.write_bytes(path.read_bytes().replace(b"sensitivity: restricted", b"sensitivity: internal"))
        assert evidence.selector(cap["envelope"], str(root), "1", None, "private", True) == 4


def test_fetch_preserves_pointer(tmp_path):
    root = make_store(tmp_path, raw=True)
    cap = synthetic_capture(root, "notes", "scan", b"", representation="none", payload=b"source", extraction=b"text\n")
    pointer = root / cap["extraction"]
    before = pointer.read_bytes()
    env = raw.read_envelope(root, cap["envelope"])
    with patch.object(evidence.subprocess, "run") as run:
        run.return_value.returncode = 0
        evidence._hydrate(root, env)
    assert run.call_args.args[0][:3] == ["git", "lfs", "fetch"]
    assert pointer.read_bytes() == before


def test_fetch_hydrates_from_local_lfs_remote(tmp_path):
    if not shutil.which("git-lfs"):
        raise unittest.SkipTest("git-lfs is not installed")
    root = make_store(tmp_path, raw=True)
    cap = synthetic_capture(root, "notes", "scan", b"", representation="none", payload=b"source", extraction=b"approved text\n")
    derived_page(root, "notes/derived.md", cap["envelope"], cap["content_hash"])
    commit_all(root, "capture")
    remote = tmp_path / "remote.git"
    subprocess.run(["git", "init", "--bare", "-q", str(remote)], check=True)
    git(root, "remote", "add", "origin", str(remote))
    git(root, "push", "-u", "origin", "atlas")
    git(root, "lfs", "push", "--all", "origin", "atlas")
    pointer = root / cap["extraction"]
    before = pointer.read_bytes()
    oid, _ = raw.parse_lfs_pointer(before)
    obj = root / ".git" / "lfs" / "objects" / oid[:2] / oid[2:4] / oid
    obj.unlink()
    code, result = atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "20", "--fetch", "--root", str(root))
    assert code == 0, result
    assert result["text"] == "approved text\n"
    assert pointer.read_bytes() == before and obj.is_file()


def test_move_rewrites_root_relative_links():
    files = {"notes/alpha.md", "notes/consumer.md"}
    text, count = mv._rewrite_text("[alpha](notes/alpha.md)\n", "notes/consumer.md", "notes/consumer.md", mv._mapper({"notes/alpha.md": "notes/beta.md"}, "notes/alpha.md", "notes/beta.md"), files)
    assert count == 1 and text == "[alpha](beta.md)\n"


def test_move_rewrites_reference_definitions_and_validate_checks_them(tmp_path):
    from atlas_cli.commands.validate import _check_internal_links

    root = tmp_path
    (root / "notes").mkdir()
    (root / "notes" / "beta.md").write_text("ok", encoding="utf-8")
    page = root / "notes" / "consumer.md"
    text = '[a]: alpha.md#part "Title"\n[b]: <alpha.md#part> \'Title\'\n[c]:\n  alpha.md\n```\n[d]: alpha.md\n```\n'
    files = {"notes/alpha.md", "notes/consumer.md"}
    mapping = mv._mapper({"notes/alpha.md": "notes/beta.md"}, "notes/alpha.md", "notes/beta.md")
    rewritten, count = mv._rewrite_text(text, "notes/consumer.md", "notes/consumer.md", mapping, files)
    assert count == 3
    assert rewritten == '[a]: beta.md#part "Title"\n[b]: <beta.md#part> \'Title\'\n[c]:\n  beta.md\n```\n[d]: alpha.md\n```\n'
    assert _check_internal_links(root, page, rewritten) == []
    assert len(_check_internal_links(root, page, text)) == 3


def test_ingest_respects_and_releases_writer_lock(tmp_path):
    configure_admission()
    root = make_store(tmp_path, raw=True)
    lock = acquire_store_lock(root, "test")
    try:
        code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(tmp_path / "missing"))
        assert code == 5 and not result["ok"]
    finally:
        release_store_lock(lock)
    code, _ = atlas_json("ingest", "--root", str(root), "--bundle", str(tmp_path / "missing"))
    assert code == 2 and not (root / ".atlas-upgrade.lock").exists()


def test_move_rechecks_cleanliness_after_lock(tmp_path):
    root = make_store(tmp_path)
    real_acquire = schema_upgrade.acquire_store_lock
    before = git(root, "rev-parse", "HEAD")

    def competing_writer(path, purpose):
        write(root, "concurrent.txt", "keep staged\n")
        git(root, "add", "concurrent.txt")
        return real_acquire(path, purpose)

    with patch.object(schema_upgrade, "acquire_store_lock", side_effect=competing_writer):
        code = mv.run("notes/alpha.md", "notes/beta.md", str(root), dry_run=False, reason="renamed",
                      restore=False, no_commit=False, fleet_policy=None, now=NOW, as_json=True)
    assert code == 5
    assert git(root, "rev-parse", "HEAD") == before
    assert git(root, "show", ":concurrent.txt") == "keep staged"
    assert (root / "notes/alpha.md").exists()


def test_recorded_excluded_consumer_is_not_read(tmp_path):
    root = make_store(tmp_path)
    consumer = make_store(tmp_path, "consumer", atlas_id="example.org/test-owner/consumer")
    write(tmp_path, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
        {"id": contract(root)["atlas_id"], "path": "store"},
        {"id": "example.org/test-owner/consumer", "path": "consumer", "mesh_member": False},
    ]}))
    original = mesh_scope._included_has_contract

    def check_root(path):
        assert path != consumer, "excluded consumer was read"
        return original(path)

    with patch.object(mesh_scope, "_included_has_contract", side_effect=check_root):
        problems = jdex_cmd._consumer_problems(root, {"link_impact": {"inbound": [{"consumer": "example.org/test-owner/consumer"}]}})
    assert len(problems) == 1 and "JDEX-LINK-UNRESOLVED" in problems[0]


def test_duplicate_fleet_entries_reject_conflicting_enforcement_metadata():
    from test_jdex_capability import entry

    first = entry()
    for changed in (entry(confidentiality_boundary="confidential_local_only"),
                    entry(compliance_state="enforced"), entry(migration_wave=2),
                    entry(enforcement={"status": "active"})):
        for rows in ([first, changed], [changed, first]):
            assert fleet_policy._entry({"stores": rows}, first["store_key"])[1] == "contradictory entries for this store"
    assert fleet_policy._entry({"stores": [first, dict(first)]}, first["store_key"]) == (first, None)


def test_wrong_inline_extraction_size_rejected_by_compile_and_show(tmp_path):
    root = make_store(tmp_path, raw=True)
    cap = synthetic_capture(root, "notes", "scan", b"", representation="extracted", payload=b"source", extraction=b"approved\n")
    derived_page(root, "notes/derived.md", cap["envelope"], cap["content_hash"])
    code, result = atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "10", "--root", str(root))
    assert code == 0, result
    receipt = root / cap["receipt"]
    data = json.loads(receipt.read_text())
    data["extraction"]["byte_size"] += 1
    receipt.write_text(json.dumps(data))
    code, result = atlas_json("compile", "--root", str(root))
    assert code == 2 and any("extraction.byte_size" in f.get("msg", "") for f in result["critical"]), result
    code, result = atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "10", "--root", str(root))
    assert code == 4 and "text" not in result, result


def test_ingest_rejects_wrong_inline_extraction_size(tmp_path):
    root = make_store(tmp_path, raw=True)
    bundle = tmp_path / "bundle"
    bundle.mkdir()
    git(bundle, "init", "-q")
    cap = synthetic_capture(bundle, "notes", "scan", b"", representation="extracted", payload=b"source", extraction=b"approved\n")
    receipt = bundle / cap["receipt"]
    data = json.loads(receipt.read_text())
    data["extraction"]["byte_size"] += 1
    receipt.write_text(json.dumps(data))
    code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--no-commit")
    assert code == 4 and "extraction.byte_size" in result["error"], result
    assert not (root / cap["envelope"]).exists()


def test_rollback_rejects_dangling_receipt_symlink(tmp_path):
    root = make_store(tmp_path)
    mid = "01JFR2V3K0A1B2C3D4E5F6G7H8"
    write(root, f".atlas/jdex-migration/{mid}.json", "{}")
    outside = tmp_path / "outside"
    link = root / f".atlas/jdex-migration/{mid}.rollback.json"
    link.symlink_to(outside)
    commit_all(root, "receipt and symlink")
    head = git(root, "rev-parse", "HEAD")
    code, result = atlas_json("jdex", "migrate", "--rollback", mid, "--root", str(root))
    assert code == 4 and "symlink" in result["error"]
    assert link.is_symlink() and not outside.exists() and git(root, "rev-parse", "HEAD") == head


def test_selector_rejects_tampered_inline_representations(tmp_path):
    root = make_store(tmp_path, raw=True)
    for representation in ("verbatim", "extracted"):
        cap = synthetic_capture(root, "notes", representation, b"approved\n", representation=representation,
                                payload=b"original" if representation == "extracted" else None,
                                extraction=b"approved\n" if representation == "extracted" else None)
        code, result = atlas_json("evidence", "selector", cap["envelope"], "--lines", "1", "--root", str(root))
        assert code == 0, result
        path = root / cap["envelope"]
        path.write_bytes(path.read_bytes().replace(b"approved\n", b"modified\n"))
        code, result = atlas_json("evidence", "selector", cap["envelope"], "--lines", "1", "--root", str(root))
        assert code == 4 and "edge" not in result, result


def test_selector_rejects_wrong_receipt_extraction_size(tmp_path):
    root = make_store(tmp_path, raw=True)
    for representation in ("extracted", "none"):
        cap = synthetic_capture(root, "notes", representation, b"", representation=representation,
                                payload=b"source", extraction=b"approved\n")
        receipt = root / cap["receipt"]
        data = json.loads(receipt.read_text())
        data["extraction"]["byte_size"] += 1
        receipt.write_text(json.dumps(data))
        code, result = atlas_json("evidence", "selector", cap["envelope"], "--lines", "1", "--root", str(root))
        assert code == 4 and "edge" not in result, result


def test_compile_accepts_page_relative_raw_relation(tmp_path):
    root = make_store(tmp_path, raw=True)
    cap = synthetic_capture(root, "notes", "capture", b"content\n")
    derived_page(root, "notes/derived.md", Path(cap["envelope"]).name, cap["content_hash"])
    write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
    commit_all(root, "page-relative relation")
    code, result = atlas_json("compile", "--root", str(root))
    assert code == 0, result["critical"]


def test_ingest_ignores_configured_staging_duplicates(tmp_path):
    root = make_store(tmp_path, raw=True)
    schema = contract(root)
    schema["structure"]["staging_dir"] = "drafts/nested"
    set_contract(root, schema)
    staged = synthetic_capture(root, "drafts/nested", "capture", b"same\n")
    bundle = tmp_path / "bundle"
    cap = synthetic_capture(bundle, "notes", "capture", b"same\n")
    code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--no-commit")
    assert code == 0 and not result["deduplicated"], result
    assert result["envelope"] == cap["envelope"] != staged["envelope"]


def test_ingest_rejects_symlinked_bundle_files(tmp_path):
    root = make_store(tmp_path, raw=True)
    for key in ("envelope", "receipt", "payload"):
        bundle = tmp_path / ("bundle-" + key)
        bundle.mkdir()
        git(bundle, "init", "-q")
        cap = synthetic_capture(bundle, "notes", key, b"", representation="none", payload=b"source")
        target = bundle / cap[key]
        outside = tmp_path / ("outside-" + key)
        target.rename(outside)
        target.symlink_to(outside)
        code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--no-commit")
        assert code == 4 and not result["ok"], result
        assert not (root / cap["envelope"]).exists()


def test_ingest_checks_pointer_receipt_before_publishing(tmp_path):
    root = make_store(tmp_path, raw=True)
    bundle = tmp_path / "bundle"
    bundle.mkdir()
    git(bundle, "init", "-q")
    cap = synthetic_capture(bundle, "notes", "capture", b"", representation="none", payload=b"source", extraction=b"extract")
    receipt = bundle / cap["receipt"]
    data = json.loads(receipt.read_text())
    data["payloads"][1]["byte_size"] += 1
    receipt.write_text(json.dumps(data))
    code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--no-commit")
    assert code == 4 and not result["ok"], result
    for content in (b"source", b"extract"):
        assert not gitcmd.lfs_object_path(root, hashlib.sha256(content).hexdigest()).exists()


def test_ingest_failure_cleans_new_but_preserves_shared_lfs_objects(tmp_path):
    root = make_store(tmp_path, raw=True)
    bundle = tmp_path / "bundle"
    bundle.mkdir()
    git(bundle, "init", "-q")
    cap = synthetic_capture(bundle, "notes", "capture", b"", representation="none", payload=b"source", extraction=b"extract")
    opts = {"bundle": str(bundle), "link": None, "no_commit": True, "as_json": True, "lfs_objects": None,
            "title": None, "origin": None, "description": None, "allowed_signers": None}
    shared = gitcmd.lfs_object_path(root, hashlib.sha256(b"source").hexdigest())
    shared.parent.mkdir(parents=True, exist_ok=True)
    shared.write_bytes(b"source")
    new = gitcmd.lfs_object_path(root, hashlib.sha256(b"extract").hexdigest())
    with synthetic_host(), patch.object(raw, "validate_store", side_effect=OSError("synthetic post-write failure")), \
         unittest.TestCase().assertRaises(OSError):
        ingest._run(root, None, **opts)
    assert shared.read_bytes() == b"source"
    assert not new.exists()
    assert not (root / cap["envelope"]).exists()


def test_ingest_failure_preserves_new_object_if_referenced(tmp_path):
    root = make_store(tmp_path, raw=True)
    bundle = tmp_path / "bundle"
    bundle.mkdir()
    git(bundle, "init", "-q")
    synthetic_capture(bundle, "notes", "capture", b"", representation="none", payload=b"source")
    obj = gitcmd.lfs_object_path(root, hashlib.sha256(b"source").hexdigest())
    opts = {"bundle": str(bundle), "link": None, "no_commit": True, "as_json": True, "lfs_objects": None,
            "title": None, "origin": None, "description": None, "allowed_signers": None}

    def fail_after_reference(*args, **kwargs):
        pointer = lfs_pointer(b"source").replace(b"oid sha256:", b"ext-0-custom " + b"x" * 150 + b"\noid sha256:")
        write(root, "notes/other.raw.blob", pointer)
        raise OSError("synthetic post-write failure")

    with synthetic_host(), patch.object(raw, "validate_store", side_effect=fail_after_reference), \
         unittest.TestCase().assertRaises(OSError):
        ingest._run(root, None, **opts)
    assert obj.read_bytes() == b"source"


def test_migration_plan_rejects_ambiguous_bare_id(tmp_path):
    root = make_store(tmp_path)
    draft = write(tmp_path, "jdex.md", _two_system_registry())
    mapping = write(tmp_path, "mapping.jsonl", json.dumps({"src": "notes/alpha.md", "id": "10.11"}) + "\n")
    args = ("jdex", "migrate", "--dry-run", "--root", str(root), "--jdex", str(draft), "--mapping", str(mapping), "--out", str(tmp_path / "plans"), "--now", NOW)
    _, plan = atlas_json(*args)
    assert any("more than one system" in item["detail"] for item in plan["blockers"]), plan
    mapping.write_text(json.dumps({"src": "notes/alpha.md", "id": "B02.10.11"}) + "\n")
    _, plan = atlas_json(*args)
    assert not plan["blockers"] and plan["moves"][0]["to"].startswith("B02/"), plan


def test_rollback_preserves_commit_made_before_lock(tmp_path):
    root = make_store(tmp_path)
    git(root, "tag", "baseline")
    mid = "01JFR2V3K0A1B2C3D4E5F6G7H8"
    write(root, f".atlas/jdex-migration/{mid}.json", json.dumps({
        "receipt_version": 1, "migration_id": mid, "store_key": contract(root)["atlas_id"],
        "baseline_tag": "baseline", "moves": [],
    }))
    commit_all(root, "migration receipt")
    real_acquire = schema_upgrade.acquire_store_lock
    latest = []

    def competing_writer(path, purpose):
        write(root, "concurrent.txt", "survives\n")
        latest.append(commit_all(root, "concurrent writer"))
        return real_acquire(path, purpose)

    with patch.object(schema_upgrade, "acquire_store_lock", side_effect=competing_writer), \
         patch.object(mv, "_compile_exit", return_value=(2, [{"id": "synthetic", "path": "", "msg": "failure"}])):
        assert jdex_cmd.migrate_rollback(mid, str(root), False, False, NOW, True) == 4
    assert git(root, "rev-parse", "HEAD") == latest[0]
    assert (root / "concurrent.txt").read_text() == "survives\n"


def test_migration_plan_does_not_read_tracked_symlink(tmp_path):
    root = make_store(tmp_path)
    outside = write(tmp_path, "outside.md", "notes/alpha.md\n")
    link = root / "notes/alias.md"
    link.symlink_to(outside)
    commit_all(root, "tracked symlink")
    draft = write(tmp_path, "draft.md", _two_system_registry())
    mapping = write(tmp_path, "mapping.jsonl", json.dumps({"src": "notes/alpha.md", "id": "A01.10.11"}) + "\n")
    original = Path.read_text

    def guarded(path, *args, **kwargs):
        assert path != link, "migration read a tracked symlink"
        return original(path, *args, **kwargs)

    with patch.object(Path, "read_text", guarded):
        plan = jdex_cmd.build_plan(root, contract(root), draft=str(draft), mapping_path=str(mapping),
                                   now=fleet_policy.parse_now(NOW), local_only=False, fleet_policy_src=None)
    assert not plan["blockers"]


def test_migration_apply_rechecks_state_under_lock(tmp_path):
    for kind in ("head", "dirty", "identity"):
        root = make_store(tmp_path, "store-" + kind)
        draft = write(tmp_path, "draft-" + kind + ".md", _two_system_registry())
        plan = jdex_cmd.build_plan(root, contract(root), draft=str(draft), mapping_path=None,
                                   now=fleet_policy.parse_now(NOW), local_only=False, fleet_policy_src=None)
        plan_file = write(tmp_path, "plan-" + kind + ".json", json.dumps(plan))
        acquire = schema_upgrade.acquire_store_lock

        def competing_writer(path, purpose, *, kind=kind, root=root, acquire=acquire):
            if kind == "identity":
                schema = contract(root)
                schema["atlas_id"] = "example.org/test-owner/other"
                set_contract(root, schema)
            else:
                write(root, "concurrent.txt", "keep\n")
                if kind == "head":
                    commit_all(root, "concurrent commit")
            return acquire(path, purpose)

        with patch.object(schema_upgrade, "acquire_store_lock", side_effect=competing_writer):
            code = jdex_cmd.migrate_apply(str(plan_file), str(root), "test-steward", None, False, NOW, True)
        assert code == (5 if kind == "dirty" else 3)
        assert not git(root, "tag", "--list", "atlas-migration/*")
        assert not git(root, "branch", "--list", "atlas-migration/*")
        assert not (root / ".atlas-upgrade.lock").exists()


def test_policy_rejects_malformed_confidentiality_before_publication(tmp_path):
    from test_jdex_capability import entry, policy_doc

    root = make_store(tmp_path)
    for value in (None, "unknown", [], {}):
        doc = policy_doc([entry(confidentiality_boundary=value)])
        assert "confidentiality_boundary" in fleet_policy.validate_document(doc)
        policy = write(tmp_path, "bad-policy.json", json.dumps(doc))
        state = fleet_policy.load_state(contract(root)["atlas_id"], str(policy), root, fleet_policy.parse_now(NOW))
        assert state.policy is None and state.unknown_reason
        with unittest.TestCase().assertRaises(jdex_cmd.JdexCmdError):
            jdex_cmd._check_publish_boundary(root, str(policy), NOW)
        assert not (root / ".atlas/policy").exists()


def test_registry_rejects_collection_inbox_age():
    for value in ("[]", "{}"):
        text = _two_system_registry().replace("inbox_stale_days: 7", "inbox_stale_days: " + value)
        with unittest.TestCase().assertRaisesRegex(jdex.JdexError, "must be an integer"):
            jdex.parse_registry_text(text)


def test_projection_excludes_aliases_to_raw_and_reserved_targets(tmp_path):
    root = make_store(tmp_path, raw=True)
    raw_blob = write(root, "notes/capture.raw.blob", page("Not a concept"))
    receipt = write(root, ".atlas/receipts/record.receipt.json", page("Not a concept"))
    nested_receipt = write(root, "notes/.atlas/receipts/record.receipt.json", page("Not a concept"))
    raw_envelope = write(root, "notes/capture.raw.md", page("Not a concept"))
    for name, target in (("blob", raw_blob), ("receipt", receipt), ("nested", nested_receipt), ("envelope", raw_envelope)):
        (root / f"notes/{name}.md").symlink_to(target)
    paths = projection.eligible_paths(root, contract(root))
    assert all(path.name not in {"blob.md", "receipt.md", "nested.md", "envelope.md"} for path in paths)
    allowed, _ = eligibility.allowed_paths(eligibility.compute(root, contract(root)))
    assert not {"notes/blob.md", "notes/receipt.md", "notes/nested.md", "notes/envelope.md"} & set(allowed)


def test_evidence_rejects_extraction_object_with_wrong_pointer_size(tmp_path):
    root = make_store(tmp_path, raw=True)
    cap = synthetic_capture(root, "notes", "scan", b"", representation="none", payload=b"source", extraction=b"approved\n")
    derived_page(root, "notes/derived.md", cap["envelope"], cap["content_hash"])
    assert atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "10", "--root", str(root))[0] == 0
    pointer = root / cap["extraction"]
    pointer.write_bytes(pointer.read_bytes().replace(b"size 9\n", b"size 10\n"))
    receipt = root / cap["receipt"]
    data = json.loads(receipt.read_text())
    data["payloads"][1]["byte_size"] = 10
    data["extraction"]["byte_size"] = 10
    receipt.write_text(json.dumps(data))
    code, result = atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "10", "--root", str(root))
    assert code == 4 and "text" not in result, result
    code, result = atlas_json("evidence", "selector", cap["envelope"], "--lines", "1", "--root", str(root))
    assert code == 4 and "edge" not in result, result


if __name__ == "__main__":
    def run_case(fn):
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r4-") as directory:
            if fn.__code__.co_argcount:
                fn(Path(directory))
            else:
                fn()

    suite = unittest.TestSuite(
        unittest.FunctionTestCase(lambda fn=fn: run_case(fn), description=name)
        for name, fn in sorted(globals().copy().items()) if name.startswith("test_") and callable(fn)
    )
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

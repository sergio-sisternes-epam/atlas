"""Focused regressions for the fourth PR 84 review pass."""

import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.commands import evidence, jdex_cmd, mv
from atlas_cli.core import eligibility, index_location, jdex, provenance, raw, redirects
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
    make_store,
    page,
    set_contract,
    synthetic_capture,
    write,
)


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
        root = make_store(tmp_path, "store-" + base.replace("/", "-"))
        outside = tmp_path / ("outside-" + base.replace("/", "-"))
        outside.mkdir()
        target = root / base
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
    with patch.dict(os.environ, env, clear=True), patch.object(raw, "representation_text", side_effect=AssertionError("must not read")):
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


def test_ingest_respects_and_releases_writer_lock(tmp_path):
    root = make_store(tmp_path, raw=True)
    lock = acquire_store_lock(root, "test")
    try:
        code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(tmp_path / "missing"))
        assert code == 5 and not result["ok"]
    finally:
        release_store_lock(lock)
    code, _ = atlas_json("ingest", "--root", str(root), "--bundle", str(tmp_path / "missing"))
    assert code == 2 and not (root / ".atlas-upgrade.lock").exists()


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

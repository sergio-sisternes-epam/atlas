"""Focused regressions for the fifth PR 84 review pass."""

import io
import json
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from contextlib import redirect_stdout
from unittest.mock import patch

import yaml

from atlas_cli.commands import evidence, ingest, jdex_cmd, mv
from atlas_cli.core import eligibility, fleet_policy, jdex, raw
from v015_testlib import (
    JDEX_CAP,
    atlas_json,
    commit_all,
    contract,
    derived_page,
    git,
    jdex_tree,
    make_store,
    page,
    synthetic_host,
    write,
)
from ws1_evidence_testlib import configure_admission, synthetic_capture
from test_jdex_capability import entry, policy_doc


def _bundle(tmp_path: Path, name: str = "bundle") -> Path:
    bundle = tmp_path / name
    bundle.mkdir()
    git(bundle, "init", "-q")
    return bundle


def test_ingest_bundle_with_forged_bytes_does_not_deduplicate(tmp_path):
    root = make_store(tmp_path, raw=True)
    existing = synthetic_capture(root, "notes", "capture", b"same\n")
    commit_all(root, "existing capture")
    bundle = _bundle(tmp_path)
    forged = synthetic_capture(bundle, "elsewhere", "capture", b"same\n")
    envelope = bundle / forged["envelope"]
    envelope.write_bytes(envelope.read_bytes().replace(b"---\nsame\n", b"---\nforged\n"))
    head = git(root, "rev-parse", "HEAD")
    before = (root / "notes/alpha.md").read_text()
    code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--link", "notes/alpha.md")
    assert code == 4 and not result["ok"] and "RAW-HASH-MISMATCH" in result["error"], result
    assert (root / "notes/alpha.md").read_text() == before
    assert git(root, "rev-parse", "HEAD") == head
    assert not (root / forged["envelope"]).exists() and (root / existing["envelope"]).is_file()


def test_ingest_bundle_with_invalid_receipt_does_not_deduplicate(tmp_path):
    root = make_store(tmp_path, raw=True)
    synthetic_capture(root, "notes", "capture", b"same\n")
    commit_all(root, "existing capture")
    bundle = _bundle(tmp_path)
    forged = synthetic_capture(bundle, "elsewhere", "capture", b"same\n")
    receipt = bundle / forged["receipt"]
    receipt.write_text(receipt.read_text().replace('"verdict": "approved"', '"verdict": "bogus"'))
    before = (root / "notes/alpha.md").read_text()
    code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--link", "notes/alpha.md")
    assert code == 4 and not result["ok"], result
    assert (root / "notes/alpha.md").read_text() == before


def test_ingest_rejects_duplicate_receipt_json_keys_before_dedup(tmp_path):
    for location in ("bundle", "existing"):
        case = tmp_path / location
        case.mkdir()
        root = make_store(case, "store", raw=True)
        existing = synthetic_capture(root, "notes", "capture", b"same\n")
        commit_all(root, "existing capture")
        bundle = _bundle(case)
        capture = synthetic_capture(bundle, "notes", "capture", b"same\n")
        target = root / existing["receipt"] if location == "existing" else bundle / capture["receipt"]
        target.write_text(target.read_text().replace(
            '"verdict": "approved"',
            '"verdict": "approved", "verdict": "approved"',
        ))
        before = git(root, "rev-parse", "HEAD")
        code, result = atlas_json(
            "ingest", "--root", str(root), "--bundle", str(bundle), "--link", "notes/alpha.md",
        )
        assert code != 0 and not result["ok"], result
        assert git(root, "rev-parse", "HEAD") == before


def test_ingest_valid_bundle_at_existing_destination_still_deduplicates(tmp_path):
    root = make_store(tmp_path, raw=True)
    existing = synthetic_capture(root, "notes", "capture", b"same\n")
    commit_all(root, "existing capture")
    bundle = _bundle(tmp_path)
    synthetic_capture(bundle, "notes", "capture", b"same\n")
    code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--link", "notes/alpha.md")
    assert code == 0 and result["deduplicated"] and result["envelope"] == existing["envelope"], result
    assert result["linked"] == "notes/alpha.md"


def test_duplicate_yaml_keys_block_compile_and_bundle_ingest(tmp_path):
    root = make_store(tmp_path, raw=True)
    rels = synthetic_capture(root, "notes", "duplicate", b"credential test\n")
    envelope = root / rels["envelope"]
    envelope.write_bytes(envelope.read_bytes().replace(
        b"redaction: none\n",
        b"redaction: none\nsource:\n  uri: https://example.invalid/?token=hidden\nsource:\n  uri: https://example.invalid/safe\n",
    ))
    code, report = atlas_json("compile", "--root", str(root))
    assert code == 2 and any(f.get("id") == "frontmatter" for f in report["critical"]), report
    code, inspected = atlas_json("evidence", "inspect", rels["envelope"], "--root", str(root))
    assert code == 4 and "invalid envelope YAML" in inspected["error"], inspected

    bundle = _bundle(tmp_path)
    rels = synthetic_capture(bundle, "notes", "duplicate", b"credential test\n")
    envelope = bundle / rels["envelope"]
    envelope.write_bytes(envelope.read_bytes().replace(
        b"redaction: none\n",
        b"redaction: none\nsource:\n  uri: https://example.invalid/?token=hidden\n  uri: https://example.invalid/safe\n",
    ))
    head = git(root, "rev-parse", "HEAD")
    code, result = atlas_json(
        "ingest", "--root", str(root), "--bundle", str(bundle), "--link", "notes/alpha.md",
    )
    assert code != 0 and not result["ok"], result
    assert git(root, "rev-parse", "HEAD") == head
    commit_all(root, "persist malformed duplicate-key fixture")
    valid_bundle = _bundle(tmp_path, "valid-bundle")
    synthetic_capture(valid_bundle, "notes", "duplicate", b"credential test\n")
    head = git(root, "rev-parse", "HEAD")
    code, result = atlas_json(
        "ingest", "--root", str(root), "--bundle", str(valid_bundle), "--link", "notes/alpha.md",
    )
    assert code != 0 and not result["ok"], result
    assert git(root, "rev-parse", "HEAD") == head


def test_ingest_tracks_reused_untracked_and_ignored_memory(tmp_path):
    for ignored in (False, True):
        case = tmp_path / ("ignored" if ignored else "untracked")
        case.mkdir()
        root = make_store(case, "store", raw=True, schema_version="2.0")
        capture = synthetic_capture(root, "notes", "reused", b"reused evidence\n")
        commit_all(root, "capture")
        if ignored:
            write(root, ".gitignore", "notes/reused-memory.md\n")
            commit_all(root, "ignore reused memory")
        write(root, "notes/reused-memory.md", page("Existing memory", f"""relates_to:
  - path: {capture['envelope']}
    kind: derived_from
    target_hash: {capture['content_hash']}
"""))
        bundle = _bundle(case, "bundle")
        synthetic_capture(bundle, "notes", "reused", b"reused evidence\n")
        before = git(root, "rev-parse", "HEAD")
        with synthetic_host():
            code, result = atlas_json(
                "ingest", "--root", str(root), "--bundle", str(bundle), "--link", "notes/reused-memory.md",
                "--no-commit",
            )
        assert code == 0, result
        assert git(root, "rev-parse", "HEAD") == before
        assert "notes/reused-memory.md" in git(root, "ls-files").splitlines()
        commit_all(root, "publish complete ingest chain")
        clean = case / "clean-checkout"

        subprocess.run(["git", "clone", "-q", str(root), str(clean)], check=True)
        with synthetic_host():
            code, compiled = atlas_json("compile", "--root", str(clean))
        assert code == 0, compiled["critical"]


def test_ingest_no_commit_checks_provenance_in_the_index(tmp_path):
    root = make_store(tmp_path, raw=True, schema_version="2.0")
    existing = synthetic_capture(root, "notes", "existing", b"existing evidence\n")
    git(root, "add", "--", existing["envelope"], existing["receipt"])
    memory = "notes/existing-memory.md"
    derived_page(root, memory, existing["envelope"], existing["content_hash"])
    git(root, "add", "-N", "--", memory)
    pending = write(root, "unrelated.txt", "not part of the handoff\n")
    bundle = _bundle(tmp_path)
    incoming = synthetic_capture(bundle, "notes", "incoming", b"incoming evidence\n")
    args = ("ingest", "--root", str(root), "--bundle", str(bundle), "--no-commit")
    before = git(root, "write-tree")

    code, result = atlas_json(*args)
    assert code == 4 and result["code"] == "RAW-ORPHAN", result
    assert git(root, "write-tree") == before
    assert (root / memory).is_file() and not (root / incoming["envelope"]).exists()

    git(root, "add", "--", memory)
    # Valid staged provenance must still count when its worktree copy differs.
    draft = page("Work in progress")
    write(root, memory, draft)
    code, result = atlas_json(*args)
    assert code == 0 and result["handoff"]["state"] == "staged", result
    assert (root / memory).read_text() == draft and pending.is_file()
    git(root, "commit", "-qm", "publish only the staged tree")
    clean = tmp_path / "clean-checkout"
    subprocess.run(["git", "clone", "-q", str(root), str(clean)], check=True)
    assert not (clean / pending.name).exists() and (clean / memory).read_text() != draft
    code, compiled = atlas_json("compile", "--root", str(clean))
    assert code == 0 and not any(f["id"] == "RAW-ORPHAN" for f in compiled["warnings"]), compiled


def test_move_rewrites_flow_style_relations(tmp_path):
    root = make_store(tmp_path, schema_version="2.0")
    write(root, "notes/consumer.md", page(
        "Consumer",
        "# keep this comment\n"
        "relates_to: [{path: notes/alpha.md, kind: related}, {kind: supports, path: 'notes/alpha.md'}]\n"
        "see_also:\n  - path: \"notes/alpha.md\"  # inline comment\n    kind: related\n",
    ))
    write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Consumer](consumer.md)\n")
    commit_all(root, "flow relation")
    code, result = atlas_json("mv", "notes/alpha.md", "notes/beta.md", "--reason", "renamed", "--root", str(root))
    assert code == 0, result
    text = (root / "notes/consumer.md").read_text()
    assert "relates_to: [{path: notes/beta.md, kind: related}, {kind: supports, path: 'notes/beta.md'}]\n" in text
    assert '  - path: "notes/beta.md"  # inline comment\n' in text
    assert "# keep this comment\n" in text and "alpha.md" not in text


def test_move_preserves_single_quoted_titles_and_code_spans(tmp_path):
    text = (
        "[Page](alpha.md 'quoted title')\n"
        "`[Code](alpha.md)` and ``[More code](alpha.md)``\n"
        "```markdown\n[Example](alpha.md)\n```\n"
    )
    mapping = {"notes/alpha.md": "notes/beta.md"}
    rewritten, count = mv._rewrite_text(
        text, "notes/consumer.md", "notes/consumer.md",
        mv._mapper(mapping, "notes/alpha.md", "notes/beta.md"),
        {"notes/alpha.md"},
    )
    assert count == 1
    assert "[Page](beta.md 'quoted title')" in rewritten
    assert "`[Code](alpha.md)`" in rewritten and "``[More code](alpha.md)``" in rewritten
    assert "```markdown\n[Example](alpha.md)\n```" in rewritten


def test_configured_staging_is_protected_from_moves_and_evidence_walks(tmp_path):
    root = make_store(tmp_path, raw=False, schema_version="2.0")
    schema = contract(root)
    schema["structure"] = {"staging_dir": "drafts"}
    write(root, "CONTRACT.json", json.dumps(schema))
    commit_all(root, "configure staging")
    write(root, "drafts/draft.md", page("Draft"))
    write(root, "drafts/bad.raw.md", "first draft evidence")
    commit_all(root, "add staging drafts")
    write(root, "drafts/bad.raw.md", "changed draft evidence")
    commit_all(root, "change staging draft")
    with patch.object(evidence.receipts, "trusted_signers", return_value=tmp_path), redirect_stdout(io.StringIO()):
        assert evidence.verify(str(root), False, None, True) == 0
    code, result = atlas_json("evidence", "inspect", "drafts/bad.raw.md", "--root", str(root))
    assert code == 3 and "staging" in result["error"]
    code, result = atlas_json(
        "mv", "drafts/draft.md", "notes/draft.md", "--reason", "renamed", "--root", str(root),
    )
    assert code == 3 and "reserved Atlas path" in result["error"], result


def test_fleet_inventory_validation_precedes_missing_checkout_reports(tmp_path):
    checkouts = tmp_path / "empty-checkouts"
    checkouts.mkdir()
    cases = (
        ("confidentiality_boundary", "not-a-boundary", "confidentiality_boundary is invalid"),
        ("compliance_state", "unknown", "compliance_state is invalid"),
    )
    for field, value, expected in cases:
        inventory = policy_doc([entry()])
        inventory["stores"][0][field] = value
        inv_path = write(tmp_path, "inventory.yaml", yaml.safe_dump(inventory))
        code, result = atlas_json(
            "jdex", "compliance", "--fleet", str(inv_path), "--checkouts", str(checkouts),
            "--now", "2026-12-20T00:00:00Z",
        )
        assert code == 3 and expected in result["error"], result

    malformed = policy_doc([entry()])
    del malformed["namespaces"]
    inv_path = write(tmp_path, "inventory.yaml", yaml.safe_dump(malformed))
    code, result = atlas_json(
        "jdex", "compliance", "--fleet", str(inv_path), "--checkouts", str(checkouts),
        "--now", "2026-12-20T00:00:00Z",
    )
    assert code == 3 and "missing namespaces" in result["error"], result

    malformed = policy_doc([entry()])
    malformed["enforcement"] = []
    inv_path.write_text(yaml.safe_dump(malformed))
    code, result = atlas_json(
        "jdex", "compliance", "--fleet", str(inv_path), "--checkouts", str(checkouts),
        "--now", "2026-12-20T00:00:00Z",
    )
    assert code == 3 and "policy enforcement.enforcement_at is required" in result["error"], result


def test_jdex_registry_rejects_empty_mapping_collections_and_supports_00_00(tmp_path):
    for collection in ("categories", "ids"):
        text = f"""jdex: 1
store: example.org/test-owner/store
systems:
  - sys: A01
    categories: {{}}
"""
        if collection == "ids":
            text = """jdex: 1
store: example.org/test-owner/store
systems:
  - sys: A01
    categories:
      - ac: "10"
        ids: {}
"""
        with unittest.TestCase().assertRaises(jdex.JdexError):
            jdex.parse_registry_text(text)

    reg = jdex.parse_registry_text(jdex_tree_text())
    assert jdex.placement_problem(tmp_path, reg, "00 System/00.00 JDex/guide.md") is None


def jdex_tree_text():
    from v015_testlib import registry_text

    return registry_text(closed=False)


def test_closed_id_folders_returns_all_duplicate_legacy_locations(tmp_path):
    from v015_testlib import registry_text

    root = make_store(tmp_path, jdex=dict(JDEX_CAP))
    jdex_tree(root, closed=True)
    write(root, "10 Projects/10.12 Beta old/page.md", page("Old"))
    commit_all(root, "duplicate closed folder")
    reg = jdex.parse_registry_text(registry_text(closed=True))
    ident = next(i for i in reg.ids() if i.id == "10.12")
    assert jdex.closed_folders(root, reg) == [
        "10 Projects/10.12 Beta",
        "10 Projects/10.12 Beta old",
    ]
    manifest = eligibility.compute(root, contract(root))
    closed_pages = {"10 Projects/10.12 Beta/old.md", "10 Projects/10.12 Beta old/page.md"}
    assert not closed_pages & set(manifest["default"])
    assert closed_pages <= set(manifest["historical_extra"])


def test_jdex_verify_receipt_decode_errors_are_structured(tmp_path):
    root = make_store(tmp_path)
    mid = "01JFR2V3K0A1B2C3D4E5F6G7H8"
    receipt = root / ".atlas/jdex-migration" / f"{mid}.json"
    receipt.parent.mkdir(parents=True)
    receipt.write_bytes(b"\xff")
    code, result = atlas_json("jdex", "verify", mid, "--root", str(root))
    assert code == 4
    assert "migration receipt unreadable" in result["problems"][0]


def _counting_classify():
    calls: list[str] = []
    real = eligibility.read_header

    def counted(path, version):
        calls.append(Path(path).name)
        return real(path, version)

    return calls, counted


def _age(root: Path, *rels: str) -> None:
    old = time.time() - 3600
    for rel in rels:
        os.utime(root / rel, (old, old))


def test_eligibility_cache_skips_unchanged_raw_and_rechecks_admissions(tmp_path):
    root = make_store(tmp_path)
    write(root, "notes/beta.md", page("Beta", type_="raw"))
    schema = contract(root)
    calls, counted = _counting_classify()
    with patch.object(eligibility, "RACY_WINDOW_NS", 0), patch.object(eligibility, "read_header", side_effect=counted):
        first = eligibility.compute(root, schema, cache=True, save_cache=True)
        assert {"alpha.md", "beta.md"} <= set(calls)
        calls.clear()
        again = eligibility.compute(root, schema, cache=True, save_cache=True)
        assert "beta.md" not in calls and "alpha.md" in calls and again["default"] == first["default"]
        calls.clear()
        write(root, "notes/beta.md", page("Beta", "status: deprecated\n"))
        third = eligibility.compute(root, schema, cache=True, save_cache=True)
        assert "beta.md" in calls
        assert "notes/beta.md" not in third["default"] and {"path": "notes/beta.md", "historical": False} in third["exits_extra"]
        calls.clear()
        write(root, "notes/gamma.md", page("Gamma"))
        fourth = eligibility.compute(root, schema, cache=True, save_cache=True)
        assert "gamma.md" in calls and "notes/gamma.md" in fourth["default"]


def test_recall_reuses_compile_cache_without_writing(tmp_path):
    root = make_store(tmp_path)
    write(root, "notes/typed.md", page("Typed", type_="raw"))
    schema = contract(root)
    calls, counted = _counting_classify()
    with patch.object(eligibility, "RACY_WINDOW_NS", 0):
        eligibility.compute(root, schema, cache=True, save_cache=True)
        cache_file = eligibility._cache_path(root)
        stamp = cache_file.stat().st_mtime_ns
        write(root, "notes/beta.md", page("Beta"))
        with patch.object(eligibility, "read_header", side_effect=counted):
            manifest, _ = eligibility.for_recall(root, schema)
    assert "typed.md" not in calls and "beta.md" in calls and "notes/beta.md" in manifest["default"]
    assert cache_file.stat().st_mtime_ns == stamp


def test_eligibility_cache_does_not_store_racy_entries(tmp_path):
    root = make_store(tmp_path)
    write(root, "notes/alpha.md", page("Alpha", type_="raw"))
    schema = contract(root)
    calls, counted = _counting_classify()
    with patch.object(eligibility, "read_header", side_effect=counted):
        eligibility.compute(root, schema, cache=True, save_cache=True)
        calls.clear()
        eligibility.compute(root, schema, cache=True, save_cache=True)
        assert "alpha.md" in calls


def test_eligibility_cache_hit_cannot_admit_raw_or_staging_paths(tmp_path):
    root = make_store(tmp_path)
    schema = contract(root)
    write(root, "notes/secret.md", page("Secret"))
    write(root, "notes/typed.md", page("Typed", type_="raw"))
    with patch.object(eligibility, "RACY_WINDOW_NS", 0):
        eligibility.compute(root, schema, cache=True, save_cache=True)
        # A stale or forged "page" entry for a path that is now raw or staging is ignored.
        entries = eligibility._load_page_cache(root, eligibility._cache_header(schema, "1.0"))
        assert entries
        (root / "staging").mkdir(exist_ok=True)
        (root / "notes/secret.md").rename(root / "staging/secret.md")
        (root / "notes/x.raw.md").write_text(page("Raw by name"))
        write(root, "notes/typed.md", page("Typed", type_="raw"))
        _age(root, "staging/secret.md", "notes/x.raw.md")
        for rel in ("staging/secret.md", "notes/x.raw.md", "notes/typed.md"):
            entries[rel] = {"key": eligibility._freshness_key(root / rel), "class": "page"}
        eligibility._save_page_cache(root, eligibility._cache_header(schema, "1.0"), entries)
        manifest = eligibility.compute(root, schema, cache=True, save_cache=True)
    allowed, _ = eligibility.allowed_paths(manifest, include_archived=True)
    assert not {"staging/secret.md", "notes/x.raw.md", "notes/typed.md"} & allowed
    assert "notes/alpha.md" in allowed


def test_eligibility_skips_outside_store_markdown_symlink_before_classification(tmp_path):
    root = make_store(tmp_path)
    outside = tmp_path / "outside.md"
    outside.write_text(page("External target"))
    link = root / "notes/escape.md"
    link.symlink_to(outside)
    calls, counted = _counting_classify()
    with patch.object(eligibility, "read_header", side_effect=counted):
        manifest = eligibility.compute(root, contract(root))
    allowed, _ = eligibility.allowed_paths(manifest, include_archived=True)
    assert "notes/escape.md" not in allowed
    assert "outside.md" not in calls


def test_ingest_streams_source_and_lfs_object_hashes(tmp_path):
    configure_admission()
    root = make_store(tmp_path, raw=True)
    source_bytes = b"streamed source\n"
    source = tmp_path / "source.bin"
    source.write_bytes(source_bytes)

    def admit(_cmd, _source, _artifact, workspace, _opts):
        synthetic_capture(workspace, "notes", "streamed", source_bytes)

    source_opts = {
        "folder": "notes", "slug": "streamed", "date": "2026-12-20",
        "title": None, "origin": None, "description": None, "sensitivity": "internal",
        "media_type": None, "source_uri": None, "bundle": None, "lfs_objects": None,
        "admission_cmd": "unused", "policy": "policy", "signing_key": "signing",
        "public_key": "public", "audit_log": "audit", "quota_approvals": None,
        "policy_version": None, "approval_ref": None, "allowed_signers": None,
        "link": None, "no_commit": True, "as_json": True,
    }
    with synthetic_host(), patch.object(ingest, "admission_command", return_value=["unused"]), patch.object(ingest, "_run_admission", side_effect=admit), patch.object(raw, "_stream_sha256", wraps=raw._stream_sha256) as stream:
        assert ingest._run(root, str(source), **source_opts) == 0
        assert source.resolve() in [Path(call.args[0]).resolve() for call in stream.call_args_list]

    bundle = _bundle(tmp_path)
    payload = b"large object " * 1024
    synthetic_capture(bundle, "notes", "object", b"", representation="none", payload=payload)
    object_path = next((bundle / ".git/lfs/objects").glob("*/*/*"))
    bundle_opts = {
        "bundle": str(bundle), "lfs_objects": None, "title": None, "origin": None,
        "description": None, "allowed_signers": None, "link": None,
        "no_commit": True, "as_json": True,
    }
    with synthetic_host(), patch.object(raw, "_stream_sha256", wraps=raw._stream_sha256) as stream:
        assert ingest._run(root, None, **bundle_opts) == 0
        assert object_path.resolve() in [Path(call.args[0]).resolve() for call in stream.call_args_list]


def test_migration_attestation_ignores_symlinked_receipts_and_directory(tmp_path):
    root = make_store(tmp_path)
    outside = tmp_path / "external"
    outside.mkdir()
    (outside / "01JFR2V3K0A1B2C3D4E5F6G7H8.json").write_text(json.dumps({"plan_digest": "external-value"}))
    migration_dir = root / ".atlas/jdex-migration"
    migration_dir.parent.mkdir(parents=True, exist_ok=True)
    migration_dir.symlink_to(outside, target_is_directory=True)
    report = {
        "findings": [], "store_key": "store", "compliance_state": None,
        "management_classification": "unmanaged", "revision": "revision",
    }
    now = fleet_policy.parse_now("2026-12-20T00:00:00Z")
    assert jdex_cmd._attest(report, root, now)["plan_digest"] is None

    migration_dir.unlink()
    migration_dir.mkdir()
    (migration_dir / "01JFR2V3K0A1B2C3D4E5F6G7H8.json").symlink_to(
        outside / "01JFR2V3K0A1B2C3D4E5F6G7H8.json"
    )
    assert jdex_cmd._attest(report, root, now)["plan_digest"] is None


def test_migration_evidence_does_not_follow_symlink_rollback_receipt(tmp_path):
    root = make_store(tmp_path)
    migration_dir = root / ".atlas/jdex-migration"
    migration_dir.mkdir(parents=True)
    mid = "01JFR2V3K0A1B2C3D4E5F6G7H8"
    (migration_dir / f"{mid}.json").write_text("{}")
    outside = tmp_path / "rollback.json"
    outside.write_text(json.dumps({"rollback_of": mid, "published_rollback": True}))
    (migration_dir / f"{mid}.rollback.json").symlink_to(outside)
    evidence = fleet_policy.migration_evidence(root, contract(root), None)
    assert f"migration receipt {mid}.json" in evidence


def test_migration_verify_rejects_symlink_and_unbound_receipts(tmp_path):
    root = make_store(tmp_path)
    migration_dir = root / ".atlas/jdex-migration"
    migration_dir.mkdir(parents=True)
    mid = "01JFR2V3K0A1B2C3D4E5F6G7H8"
    outside = tmp_path / "receipt.json"
    outside.write_text(json.dumps({
        "receipt_version": 1, "migration_id": mid,
        "store_key": contract(root)["atlas_id"], "baseline_tag": "external",
    }))
    (migration_dir / f"{mid}.json").symlink_to(outside)
    code, result = atlas_json("jdex", "verify", mid, "--root", str(root))
    assert code == 4
    assert "symlink" in result["problems"][0]
    invalid = jdex_cmd._verify_migration(root, mid, {})
    assert not invalid["ok"]
    assert any("receipt_version" in problem for problem in invalid["problems"])
    assert any("migration_id" in problem for problem in invalid["problems"])
    assert any("store_key" in problem for problem in invalid["problems"])
    boolean_version = jdex_cmd._verify_migration(root, mid, {
        "receipt_version": True, "migration_id": mid, "store_key": contract(root)["atlas_id"],
    })
    assert any("receipt_version" in problem for problem in boolean_version["problems"])


def test_migration_rollback_rejects_symlinked_input_receipt(tmp_path):
    root = make_store(tmp_path)
    migration_dir = root / ".atlas/jdex-migration"
    migration_dir.mkdir(parents=True)
    mid = "01JFR2V3K0A1B2C3D4E5F6G7H8"
    outside = tmp_path / "receipt.json"
    outside.write_text(json.dumps({"baseline_tag": "external", "moves": []}))
    (migration_dir / f"{mid}.json").symlink_to(outside)
    code, result = atlas_json("jdex", "migrate", "--rollback", mid, "--root", str(root))
    assert code == 4 and "symlink" in result["error"], result


def test_explicit_missing_jdex_checker_fails_instead_of_using_builtin(tmp_path):
    root = make_store(tmp_path, jdex=dict(JDEX_CAP))
    jdex_tree(root)
    commit_all(root, "tracked JDex")
    schema = contract(root)
    checker = tmp_path / "missing-checker.py"
    with patch.dict(os.environ, {"ATLAS_JDEX_CHECKER": str(checker)}):
        with unittest.TestCase().assertRaises(jdex.JdexError):
            jdex.find_checker(root)
        findings, info = jdex.run_rules(root, schema, now=fleet_policy.parse_now("2026-12-20T00:00:00Z"))
    assert info["checker"] == "none"
    assert any(f.get("code") == "JDEX-RULE" and f.get("severity") == "critical" for f in findings), findings


if __name__ == "__main__":
    def run_case(fn):
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r5-") as directory:
            if fn.__code__.co_argcount:
                fn(Path(directory))
            else:
                fn()

    suite = unittest.TestSuite(
        unittest.FunctionTestCase(lambda fn=fn: run_case(fn), description=name)
        for name, fn in sorted(globals().copy().items()) if name.startswith("test_") and callable(fn)
    )
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

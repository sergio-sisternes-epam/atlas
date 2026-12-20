"""Focused regressions for the fifth PR 84 review pass."""

import os
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.core import eligibility
from v015_testlib import (
    atlas_json,
    commit_all,
    contract,
    git,
    make_store,
    page,
    synthetic_capture,
    write,
)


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


def test_ingest_valid_bundle_at_existing_destination_still_deduplicates(tmp_path):
    root = make_store(tmp_path, raw=True)
    existing = synthetic_capture(root, "notes", "capture", b"same\n")
    commit_all(root, "existing capture")
    bundle = _bundle(tmp_path)
    synthetic_capture(bundle, "notes", "capture", b"same\n")
    code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--link", "notes/alpha.md")
    assert code == 0 and result["deduplicated"] and result["envelope"] == existing["envelope"], result
    assert result["linked"] == "notes/alpha.md"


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


def _counting_classify():
    calls: list[str] = []
    real = eligibility.read_page

    def counted(path, version):
        calls.append(Path(path).name)
        return real(path, version)

    return calls, counted


def _age(root: Path, *rels: str) -> None:
    old = time.time() - 3600
    for rel in rels:
        os.utime(root / rel, (old, old))


def test_eligibility_cache_skips_unchanged_pages_and_rereads_changed(tmp_path):
    root = make_store(tmp_path)
    write(root, "notes/beta.md", page("Beta"))
    schema = contract(root)
    calls, counted = _counting_classify()
    with patch.object(eligibility, "RACY_WINDOW_NS", 0), patch.object(eligibility, "read_page", side_effect=counted):
        first = eligibility.compute(root, schema, cache=True, save_cache=True)
        assert {"alpha.md", "beta.md"} <= set(calls)
        calls.clear()
        again = eligibility.compute(root, schema, cache=True, save_cache=True)
        assert calls == [] and again["default"] == first["default"]
        write(root, "notes/beta.md", page("Beta", "status: deprecated\n"))
        third = eligibility.compute(root, schema, cache=True, save_cache=True)
        assert calls == ["beta.md"]
        assert "notes/beta.md" not in third["default"] and {"path": "notes/beta.md", "historical": False} in third["exits_extra"]
        calls.clear()
        write(root, "notes/gamma.md", page("Gamma"))
        fourth = eligibility.compute(root, schema, cache=True, save_cache=True)
        assert calls == ["gamma.md"] and "notes/gamma.md" in fourth["default"]


def test_recall_reuses_compile_cache_without_writing(tmp_path):
    root = make_store(tmp_path)
    schema = contract(root)
    calls, counted = _counting_classify()
    with patch.object(eligibility, "RACY_WINDOW_NS", 0):
        eligibility.compute(root, schema, cache=True, save_cache=True)
        cache_file = eligibility._cache_path(root)
        stamp = cache_file.stat().st_mtime_ns
        write(root, "notes/beta.md", page("Beta"))
        with patch.object(eligibility, "read_page", side_effect=counted):
            manifest, _ = eligibility.for_recall(root, schema)
    assert calls == ["beta.md"] and "notes/beta.md" in manifest["default"]
    assert cache_file.stat().st_mtime_ns == stamp


def test_eligibility_cache_does_not_store_racy_entries(tmp_path):
    root = make_store(tmp_path)
    schema = contract(root)
    calls, counted = _counting_classify()
    with patch.object(eligibility, "read_page", side_effect=counted):
        eligibility.compute(root, schema, cache=True, save_cache=True)
        calls.clear()
        eligibility.compute(root, schema, cache=True, save_cache=True)
        assert "alpha.md" in calls


def test_eligibility_cache_hit_cannot_admit_raw_or_staging_paths(tmp_path):
    root = make_store(tmp_path)
    schema = contract(root)
    write(root, "notes/secret.md", page("Secret"))
    write(root, "notes/typed.md", page("Typed"))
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
        for rel in ("staging/secret.md", "notes/x.raw.md"):
            entries[rel] = {"key": eligibility._freshness_key(root / rel), "class": "page"}
        eligibility._save_page_cache(root, eligibility._cache_header(schema, "1.0"), entries)
        manifest = eligibility.compute(root, schema, cache=True, save_cache=True)
    allowed, _ = eligibility.allowed_paths(manifest, include_archived=True)
    assert not {"staging/secret.md", "notes/x.raw.md", "notes/typed.md"} & allowed
    assert "notes/alpha.md" in allowed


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

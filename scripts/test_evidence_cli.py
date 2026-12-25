#!/usr/bin/env python3
"""``atlas evidence`` and provenance selectors (cli-contracts section 3; CONTRACT provenance)."""

from __future__ import annotations

import hashlib
import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from v015_testlib import (  # noqa: E402
    TmpCase,
    atlas,
    atlas_json,
    commit_all,
    contract,
    derived_page,
    git,
    make_store,
    page,
    set_contract,
    write,
)
from ws1_evidence_testlib import synthetic_capture  # noqa: E402

BODY = b"".join(f"line {i:03d} of the synthetic transcript\n".encode() for i in range(1, 201))


class Evidence(TmpCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp, raw=True)
        self.rels = synthetic_capture(self.root, "notes", "transcript", BODY)
        write(self.root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")

    def edge(self, selector: dict | None = None, target_hash: str | None = None) -> None:
        derived_page(self.root, "notes/derived.md", self.rels["envelope"], target_hash or self.rels["content_hash"], selector)

    def ev(self, *args: str, env: dict | None = None) -> tuple[int, dict]:
        return atlas_json("evidence", "notes/derived.md", "--root", str(self.root), *args, env=env)

    def test_selector_roundtrip_and_bounded_passage(self) -> None:
        code, out = atlas_json("evidence", "selector", self.rels["envelope"], "--lines", "10-12", "--root", str(self.root))
        self.assertEqual(code, 0, out)
        sel = out["edge"]["selector"]
        self.assertEqual((sel["line_start"], sel["line_end"]), (10, 12))
        expected = b"".join(BODY.splitlines(keepends=True)[9:12])
        self.assertEqual(sel["quote_hash"], "sha256:" + hashlib.sha256(expected).hexdigest())
        self.assertEqual(out["edge"]["target_hash"], self.rels["content_hash"])
        self.edge(sel)
        code, data = self.ev("--edge", "1", "--max-tokens", "500")
        self.assertEqual(code, 0, data)
        self.assertEqual(data["text"].encode(), expected)
        self.assertTrue(data["untrusted_content"])
        self.assertEqual(data["budget"]["returned_tokens"], -(-len(expected) // 4))
        self.assertFalse(data["budget"]["truncated"])
        commit_all(self.root, "edge")
        self.assertEqual(atlas("compile", "--root", str(self.root)).returncode, 0)

    def test_budget_truncates_at_line_boundary(self) -> None:
        self.edge()
        code, data = self.ev("--edge", "1", "--max-tokens", "20")
        self.assertEqual(code, 0)
        self.assertTrue(data["budget"]["truncated"])
        self.assertLessEqual(len(data["text"].encode()), 80)
        self.assertTrue(data["text"].endswith("\n"))
        code, data = self.ev("--edge", "1", "--max-tokens", "100000")
        self.assertEqual(data["budget"]["effective_tokens"], 8000)
        code, data = self.ev("--edge", "1", "--max-tokens", "100000", env={"ATLAS_EVIDENCE_HARD_MAX_TOKENS": "50"})
        self.assertEqual(data["budget"]["effective_tokens"], 50)
        self.assertLessEqual(data["budget"]["returned_tokens"], 50)

    def test_exit_codes(self) -> None:
        self.edge()
        self.assertEqual(atlas("evidence", "notes/derived.md", "--root", str(self.root), "--max-tokens", "5").returncode, 2)
        self.assertEqual(self.ev("--edge", "2", "--max-tokens", "5")[0], 2)
        self.assertEqual(atlas_json("evidence", self.rels["envelope"], "--edge", "1", "--max-tokens", "5", "--root", str(self.root))[0], 2)
        # Integrity: wrong target_hash.
        self.edge(target_hash="sha256:" + "0" * 64)
        self.assertEqual(self.ev("--edge", "1", "--max-tokens", "5")[0], 4)
        # Integrity: wrong quote_hash returns no text.
        self.edge({"representation": "verbatim", "line_start": 1, "line_end": 2, "quote_hash": "sha256:" + "1" * 64})
        code, data = self.ev("--edge", "1", "--max-tokens", "5")
        self.assertEqual(code, 4)
        self.assertNotIn("text", data)
        # Cross-store edges are refused.
        write(self.root, "notes/derived.md", page("Derived", "relates_to:\n- path: atlas://example.org/other/store/x.raw.md\n  kind: derived_from\n  target_hash: sha256:" + "2" * 64 + "\n"))
        self.assertEqual(self.ev("--edge", "1", "--max-tokens", "5")[0], 3)

    def test_restricted_needs_authorisation(self) -> None:
        rels = synthetic_capture(self.root, "notes", "secret", b"restricted line\n", sensitivity="restricted")
        derived_page(self.root, "notes/derived.md", rels["envelope"], rels["content_hash"])
        self.assertEqual(self.ev("--edge", "1", "--max-tokens", "5")[0], 3)
        self.assertEqual(self.ev("--edge", "1", "--max-tokens", "5", env={"ATLAS_EVIDENCE_AUTHORISED": "1"})[0], 3)

    def test_unhydrated_extraction_is_exit_5(self) -> None:
        rels = synthetic_capture(
            self.root, "notes", "scan", b"", representation="none", payload=b"%PDF-synthetic\n", extraction=b"page one text\npage two text\n", hydrate=False
        )
        derived_page(self.root, "notes/derived.md", rels["envelope"], rels["content_hash"])
        code, data = self.ev("--edge", "1", "--max-tokens", "50")
        self.assertEqual(code, 5, data)

    def test_extraction_page_map_selector(self) -> None:
        extraction = b"p1 a\np1 b\np2 a\np2 b\np3 a\n"
        rels = synthetic_capture(self.root, "notes", "doc", b"", representation="none", payload=b"%PDF-synthetic\n", extraction=extraction)
        env = self.root / rels["envelope"]
        env.write_bytes(env.read_bytes().replace(b"  tool: synthetic-extractor/1\n", b"  tool: synthetic-extractor/1\n  page_map:\n  - {page: 1, line_start: 1, line_end: 2}\n  - {page: 2, line_start: 3, line_end: 4}\n  - {page: 3, line_start: 5, line_end: 5}\n"))
        code, out = atlas_json("evidence", "selector", rels["envelope"], "--pages", "2-2", "--root", str(self.root))
        self.assertEqual(code, 0, out)
        self.assertEqual((out["edge"]["selector"]["line_start"], out["edge"]["selector"]["line_end"]), (3, 4))
        derived_page(self.root, "notes/derived.md", rels["envelope"], rels["content_hash"], out["edge"]["selector"])
        code, data = self.ev("--edge", "1", "--max-tokens", "50")
        self.assertEqual(code, 0, data)
        self.assertEqual(data["text"], "p2 a\np2 b\n")
        self.assertEqual(data["representation"], "extracted")

    def test_compile_selector_findings(self) -> None:
        self.edge({"representation": "verbatim", "line_start": 5, "line_end": 999})
        code, data = atlas_json("compile", "--root", str(self.root))
        self.assertEqual(code, 2)
        self.assertIn("SELECTOR-INVALID", [f.get("code") for f in data["critical"]])
        import yaml

        edges = [
            {"path": self.rels["envelope"], "kind": "derived_from", "target_hash": self.rels["content_hash"], "selector": {"representation": "verbatim", "line_start": 1, "line_end": 10}},
            {"path": self.rels["envelope"], "kind": "derived_from", "target_hash": self.rels["content_hash"], "selector": {"representation": "verbatim", "line_start": 5, "line_end": 15}},
        ]
        write(self.root, "notes/derived.md", page("Derived", yaml.safe_dump({"relates_to": edges}, sort_keys=False)))
        commit_all(self.root, "overlap")
        code, data = atlas_json("compile", "--root", str(self.root))
        self.assertEqual(code, 0, data["critical"])
        self.assertIn("SELECTOR-OVERLAP", [f.get("code") for f in data["warnings"]])

    def test_inspect_and_verify(self) -> None:
        self.edge()
        commit_all(self.root, "edge")
        code, data = atlas_json("evidence", "inspect", self.rels["envelope"], "--root", str(self.root))
        self.assertEqual(code, 0, data)
        self.assertEqual(data["receipt"]["path"], self.rels["receipt"])
        self.assertEqual(data["backlinks"], [{"page": "notes/derived.md", "edge": 1, "target_hash_ok": True}])
        code, data = atlas_json("evidence", "verify", "--root", str(self.root), "--verify-payloads")
        self.assertEqual(code, 0, data)
        self.assertEqual(git(self.root, "status", "--porcelain"), "")

    def test_verify_skips_nested_staging_but_checks_its_siblings(self) -> None:
        schema = contract(self.root)
        schema.setdefault("structure", {})["staging_dir"] = "drafts/nested"
        set_contract(self.root, schema)
        write(self.root, "drafts/nested/deep/draft.raw.md", "unfinished envelope")
        write(self.root, "drafts/nested/draft.raw.blob", "unfinished payload")
        derived_page(self.root, "drafts/nested/concept.md", "missing.raw.md", self.rels["content_hash"])
        self.edge()
        commit_all(self.root, "nested staging")
        args = ("evidence", "verify", "--root", str(self.root), "--verify-payloads")
        code, data = atlas_json(*args)
        self.assertEqual(code, 0, data)
        self.assertEqual(data["raw"]["envelopes"], 1)

        outside = "drafts/nested-sibling/capture.raw.md"
        write(self.root, outside, "invalid published envelope")
        code, data = atlas_json(*args)
        self.assertEqual(code, 4, data)
        self.assertEqual({finding["path"] for finding in data["critical"]}, {outside})


if __name__ == "__main__":
    unittest.main()

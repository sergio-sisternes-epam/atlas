#!/usr/bin/env python3
"""Recall isolation (cli-contracts section 2; recall_isolation, F01, F02).

A sentinel that exists only in a raw body never appears in recall on any
backend (fts5/bm25, tgrep, scan/grep, SMR profiles), in default or historical
mode. Archived and closed-ID content is hidden by default and returned with
``--include-archived`` (marked ``historical``).
"""

from __future__ import annotations

import json
import os
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from v015_testlib import (  # noqa: E402
    JDEX_CAP,
    TmpCase,
    atlas_json,
    commit_all,
    derived_page,
    fake_tgrep_dir,
    jdex_tree,
    make_store,
    synthetic_capture,
    write,
)

RAW_SENTINEL = "RAWONLYSENTINEL"
MODES = (
    ("--engine", "grep"),
    ("--engine", "bm25"),
    ("--profile", "atlas:scan"),
    ("--profile", "atlas:ranked"),
    ("--profile", "atlas:ranked-graph"),
    ("--profile", "atlas:tgrep"),
)


class RecallIsolation(TmpCase):
    SCHEMA_VERSION = "1.0"
    MODES = MODES[:2]

    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp, raw=True, jdex=dict(JDEX_CAP), schema_version=self.SCHEMA_VERSION)
        jdex_tree(self.root)
        body = f"captured transcript line\n{RAW_SENTINEL} quasar marmalade\n".encode()
        rels = synthetic_capture(self.root, "notes", "transcript", body)
        synthetic_capture(self.root, "notes", "binary", b"", representation="none", payload=f"{RAW_SENTINEL} in a payload\n".encode())
        derived_page(self.root, "notes/derived.md", rels["envelope"], rels["content_hash"])
        write(self.root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
        write(self.root, "notes/raw-mention.md", "---\ntype: memory\ntitle: Mention\ncreated: 2026-12-01\n---\n\n# Mention\n\nThis page talks about quasar topics but never the raw sentinel term itself.\n")
        write(self.root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n- [Mention](raw-mention.md)\n")
        commit_all(self.root, "fixture")
        self.env = {"PATH": f"{fake_tgrep_dir(self.tmp)}{os.pathsep}{os.environ.get('PATH', '')}"}
        code, data = atlas_json("compile", "--root", str(self.root))
        self.assertEqual(code, 0, json.dumps(data["critical"] + data["warnings"], indent=1))

    def recall(self, query: str, *flags: str) -> tuple[int, dict]:
        return atlas_json("recall", "run", query, "--root", str(self.root), *flags, env=self.env)

    def test_raw_sentinel_never_recalled(self) -> None:
        for mode in self.MODES:
            for extra in ((), ("--include-archived",), ("--include-exits", "--include-archived")):
                with self.subTest(mode=mode, extra=extra):
                    code, data = self.recall(RAW_SENTINEL, *mode, *extra)
                    self.assertEqual(code, 0, data)
                    paths = [h.get("path", "") for h in data.get("hits") or []]
                    self.assertEqual(paths, [], data)
                    blob = json.dumps(data)
                    self.assertNotIn(".raw.md", blob)
                    self.assertNotIn(".raw.blob", blob)

    def test_control_term_is_found(self) -> None:
        for mode in self.MODES:
            with self.subTest(mode=mode):
                code, data = self.recall("quasar", *mode)
                self.assertEqual(code, 0, data)
                paths = {h["path"] for h in data.get("hits") or []}
                self.assertIn("notes/raw-mention.md", paths)
                if mode[1] == "atlas:tgrep":
                    # The adversarial fake tgrep returns raw paths too; the manifest gate drops them.
                    self.assertTrue(str(data.get("engine_used")).startswith("tgrep"), data.get("engine_used"))
                self.assertFalse(any(p.endswith(".raw.md") for p in paths))
                self.assertEqual(data["eligibility"]["mode"], "default")
                self.assertGreaterEqual(data["eligibility"]["excluded_counts"]["raw"], 3)

    def test_archived_and_closed_content_is_historical_only(self) -> None:
        for sentinel, path in (
            ("CLOSEDSENTINEL", "10 Projects/10.12 Beta/old.md"),
            ("ARCHIVESENTINEL", "10 Projects/10.09 Archive/2026/10.11 retired.md"),
        ):
            for mode in self.MODES:
                with self.subTest(sentinel=sentinel, mode=mode):
                    code, data = self.recall(sentinel, *mode)
                    self.assertEqual(code, 0, data)
                    self.assertEqual(data.get("hits") or [], [])
                    code, data = self.recall(sentinel, *mode, "--include-archived")
                    self.assertEqual(code, 0, data)
                    hits = {h["path"]: h for h in data.get("hits") or []}
                    self.assertIn(path, hits, data)
                    self.assertTrue(hits[path].get("historical"))
                    self.assertEqual(data["eligibility"]["mode"], "historical")

    def test_eligibility_failure_fails_closed(self) -> None:
        reg = self.root / "00 System/00.00 JDex/jdex.md"
        reg.write_text("# broken registry without an index block\n", encoding="utf-8")
        code, data = self.recall("quasar", "--engine", "grep")
        self.assertEqual(code, 2)
        self.assertIn("eligibility could not be established", data["error"])


class RecallIsolationSchema2(RecallIsolation):
    """SMR profiles (atlas:scan, atlas:ranked[-graph], atlas:tgrep) on a SCHEMA 2.0 store."""

    SCHEMA_VERSION = "2.0"
    MODES = MODES[2:]


class ManifestFreshness(TmpCase):
    def test_stale_manifest_is_recomputed(self) -> None:
        root = make_store(self.tmp, raw=True)
        code, data = atlas_json("compile", "--root", str(root))
        self.assertEqual(code, 0)
        write(root, "notes/later.md", "---\ntype: memory\ntitle: Later\ncreated: 2026-12-02\n---\n\n# Later\n\nLATERSENTINEL was added after the last compile of this store.\n")
        write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Later](later.md)\n")
        commit_all(root, "later")
        code, data = atlas_json("recall", "run", "LATERSENTINEL", "--root", str(root), "--engine", "grep")
        self.assertEqual(code, 0)
        self.assertEqual([h["path"] for h in data["hits"]], ["notes/later.md"])
        self.assertEqual(data["eligibility"]["source"], "computed")
        atlas_json("compile", "--root", str(root))
        code, data = atlas_json("recall", "run", "LATERSENTINEL", "--root", str(root), "--engine", "grep")
        self.assertEqual(data["eligibility"]["source"], "manifest")


if __name__ == "__main__":
    unittest.main()

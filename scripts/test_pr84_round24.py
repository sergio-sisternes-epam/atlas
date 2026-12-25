"""Focused regressions for the twenty-fourth PR 84 implementation pass."""

import tempfile
import unittest
from pathlib import Path

from atlas_cli.commands import ingest, mv
from atlas_cli.core import provenance
from v015_testlib import atlas_json, commit_all, make_store, page, write
from ws1_evidence_testlib import synthetic_capture


class Round24(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r24-"))
        self.base = Path(temp).resolve()

    def test_ingest_appends_legacy_edge_once_without_reformatting_header(self):
        root = make_store(self.base, raw=True)
        memory = write(
            root,
            "notes/alpha.md",
            "---\ntype: memory\ntitle: Retry: policy\ncreated: 2026-12-01\n"
            "---\n\nThis legacy memory has enough explanatory prose for compilation.\n",
        )
        commit_all(root, "legacy memory")
        bundle = self.base / "bundle"
        bundle.mkdir()
        synthetic_capture(bundle, "notes", "capture", b"synthetic source\n")

        for index in range(2):
            code, result = atlas_json(
                "ingest", "--root", str(root), "--bundle", str(bundle), "--link", "notes/alpha.md"
            )
            self.assertEqual(code, 0, result)
            if index == 0:
                self.assertEqual(result["linked"], "notes/alpha.md")
            else:
                self.assertTrue(result["deduplicated"])

        text = memory.read_text(encoding="utf-8")
        self.assertIn("title: Retry: policy\n", text)
        edges = provenance.page_meta(memory, "1.0")["relates_to"]
        self.assertEqual(
            sum(edge.get("kind") == "derived_from" for edge in edges if isinstance(edge, dict)),
            1,
        )

    def test_mv_rewrites_legacy_relation_spans_and_compiles(self):
        root = make_store(self.base)
        write(root, "notes/target.md", page("Target"))
        memory = write(
            root,
            "notes/alpha.md",
            "---\ntype: memory\ntitle: Retry: policy\ncreated: 2026-12-01\n"
            "relates_to:\n  - path: 'notes/target.md'\n    kind: related\n"
            "references:\n  - path: \"notes/target.md\"\n    note: 'literal notes/target.md'\n"
            "---\n\nThis legacy memory has enough explanatory prose for compilation.\n",
        )
        commit_all(root, "legacy relation")

        code, result = atlas_json(
            "mv",
            "notes/target.md",
            "notes/renamed.md",
            "--root",
            str(root),
            "--now",
            "2026-12-20T10:00:00Z",
        )

        self.assertEqual(code, 0, result)
        text = memory.read_text(encoding="utf-8")
        self.assertIn("path: 'notes/renamed.md'", text)
        self.assertIn('path: "notes/renamed.md"', text)
        self.assertIn("note: 'literal notes/target.md'", text)
        compile_code, compile_result = atlas_json("compile", "--root", str(root))
        self.assertEqual(compile_code, 0, compile_result)

    def test_schema_2_invalid_yaml_remains_strict(self):
        root = make_store(self.base, schema_version="2.0")
        memory = write(
            root,
            "notes/invalid.md",
            "---\ntype: memory\ntitle: Retry: policy\n---\n\nInvalid strict YAML.\n",
        )
        before = memory.read_text(encoding="utf-8")

        with self.assertRaises(ingest.IngestError):
            ingest.append_derived_from(
                memory, "notes/example.raw.md", "sha256:" + "1" * 64, version="2.0"
            )
        self.assertEqual(memory.read_text(encoding="utf-8"), before)
        self.assertEqual(mv._path_scalars("title: Retry: policy\npath: notes/target.md\n", "2.0"), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)

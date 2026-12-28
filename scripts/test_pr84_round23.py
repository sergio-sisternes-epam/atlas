"""Focused regression for the twenty-third PR 84 implementation pass."""

import tempfile
import unittest
from pathlib import Path

from v015_testlib import atlas_json, make_store, page, write


class Round23(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r23-"))
        self.base = Path(temp).resolve()

    def test_recall_withholds_alias_under_skipped_atlas_path(self):
        root = make_store(self.base)
        raw = write(root, "notes/capture.raw.md", page("Capture", type_="raw"))
        alias = root / ".atlas" / "evidence-alias.md"
        alias.parent.mkdir(parents=True, exist_ok=True)
        alias.symlink_to(raw)
        source = "notes/source.md"
        write(
            root,
            source,
            page(
                "Source",
                body="previewneedle [Evidence](.atlas/evidence-alias.md) "
                "and [Concept](notes/alpha.md)\n",
            ),
        )

        code, result = atlas_json("recall", "run", "previewneedle", "--root", str(root), "--engine", "grep")

        self.assertEqual(code, 0, result)
        hit = next(hit for hit in result["hits"] if hit["path"] == source)
        self.assertNotIn(".atlas/evidence-alias.md", hit["snippet"])
        self.assertIn("[redacted]", hit["snippet"])
        self.assertIn("notes/alpha.md", hit["snippet"])


if __name__ == "__main__":
    unittest.main(verbosity=2)

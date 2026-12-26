"""Focused regressions for the nineteenth PR 84 implementation pass."""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.core import projection, recall_index
from v015_testlib import contract, make_store


class Round19(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r19-"))
        self.root = make_store(Path(temp).resolve(), commit=False)
        self.schema = contract(self.root)
        (self.root / "notes/alias.md").symlink_to("alpha.md")

    def test_content_digest_matches_projection_with_a_page_alias(self):
        expected = projection.project_store(self.root, self.schema)["corpus_digest"]
        self.assertEqual(projection.content_digest(self.root, self.schema), expected)
        paths = projection.eligible_paths(self.root, self.schema)
        self.assertEqual(projection.content_digest(self.root, self.schema, paths[::-1]), expected)

    def test_ensure_fresh_reuses_generation_with_a_page_alias(self):
        first = recall_index.ensure_fresh(self.root, self.schema)
        self.assertTrue(first.rebuilt)

        with patch.object(recall_index, "project_store", wraps=projection.project_store) as project:
            second = recall_index.ensure_fresh(self.root, self.schema)

        self.assertFalse(second.rebuilt)
        self.assertEqual(second.generation, first.generation)
        project.assert_not_called()

    def test_fast_path_finds_generation_with_a_page_alias(self):
        published = recall_index.ensure_fresh(self.root, self.schema).generation
        found = recall_index.find_generation(self.root, schema=self.schema, fast_path=True)
        self.assertEqual(found, published)


if __name__ == "__main__":
    unittest.main(verbosity=2)

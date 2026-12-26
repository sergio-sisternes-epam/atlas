"""Focused regression for the twenty-first PR 84 implementation pass."""

import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.core import paths, xref


class Round21(unittest.TestCase):
    def test_raw_inode_inventory_does_not_access_forbidden_receipts(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r21-"))
        root = Path(temp).resolve()
        receipts = root / ".atlas" / "receipts"
        receipts.mkdir(parents=True)
        receipt = receipts / "capture.receipt.json"
        receipt.write_text("{}", encoding="utf-8")
        st = receipt.stat()
        receipt_inode = (st.st_dev, st.st_ino)

        self.assertEqual(xref._raw_inodes([root], include_typed=False), {receipt_inode})

        for forbidden in (receipts, receipts.parent):
            with self.subTest(forbidden=forbidden):
                with (
                    patch.object(paths, "has_symlink_component", wraps=paths.has_symlink_component) as symlinks,
                    patch.object(os.path, "lexists", wraps=os.path.lexists) as lexists,
                    patch.object(os, "walk", wraps=os.walk) as walk,
                    patch.object(os, "stat", wraps=os.stat) as stat,
                    patch.object(os, "lstat", wraps=os.lstat) as lstat,
                ):
                    ids = xref._raw_inodes([root], include_typed=False, forbidden_roots=[forbidden])

                symlinks.assert_not_called()
                for probe in (lexists, walk, stat, lstat):
                    self.assertFalse(
                        any(Path(call.args[0]).is_relative_to(receipts) for call in probe.call_args_list),
                        probe.call_args_list,
                    )
                self.assertEqual(ids, set())


if __name__ == "__main__":
    unittest.main(verbosity=2)

"""Focused regressions for the eighteenth PR 84 implementation pass."""

import tempfile
import unittest
from pathlib import Path

from atlas_cli.commands.mv import _rewrite_text
from atlas_cli.core.recall import SNIPPET_WIDTH, RecallGate
from v015_testlib import atlas_json, commit_all, make_store, page, write


class Round18(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r18-"))
        self.base = Path(temp).resolve()

    def test_move_rewrites_store_root_links_and_compiles(self):
        root = make_store(self.base)
        links = (
            "[Alpha](/notes/alpha.md)\n"
            "[Section](/notes/%61lpha.md#heading)\n"
            "[Local](#heading)\n"
            "[External](https://example.org/notes/alpha.md)\n"
            "[Network](//notes/index.md)\n"
            "[Alpha reference][alpha]\n"
            "[Section reference][section]\n\n"
            "[alpha]: /notes/alpha.md\n"
            "[section]: </notes/alpha.md#heading>\n"
        )
        index = write(root, "index.md", f"# Store\n\n{links}")
        commit_all(root, "add store-root links")
        code, result = atlas_json("compile", "--root", str(root))
        self.assertEqual(code, 0, result)

        code, result = atlas_json("mv", "notes/alpha.md", "notes/beta.md", "--root", str(root))
        self.assertEqual(code, 0, result)
        self.assertEqual(index.read_text(), "# Store\n\n" + links.replace(
            "(/notes/alpha.md)", "(/notes/beta.md)",
        ).replace(
            "/notes/%61lpha.md#heading", "/notes/beta.md#heading",
        ).replace(
            "[alpha]: /notes/alpha.md", "[alpha]: /notes/beta.md",
        ).replace(
            "</notes/alpha.md#heading>", "</notes/beta.md#heading>",
        ))
        self.assertTrue((root / "notes/beta.md").is_file())
        code, result = atlas_json("compile", "--root", str(root))
        self.assertEqual(code, 0, result)

    def test_folder_relink_does_not_rewrite_protocol_relative_destinations(self):
        text = "[Page](/notes/alpha.md) [Network](//notes/alpha.md)\n\n[net]: //notes/alpha.md\n"
        rewritten, count = _rewrite_text(
            text, "index.md", "index.md", lambda path: path.replace("notes/", "archive/", 1), {"notes/alpha.md"},
        )
        self.assertEqual(count, 1)
        self.assertEqual(rewritten, text.replace("(/notes/alpha.md)", "(/archive/alpha.md)"))

    def test_recall_redacts_long_alias_before_cutting_snippet(self):
        root = make_store(self.base)
        raw = write(root, "notes/evidence.md", page("Evidence", type_="raw"))
        segment = "private directory " + "a" * 190
        alias = "/".join(["notes", *([segment] * 12), "attachment.md"])
        link = root / alias
        link.parent.mkdir(parents=True)
        link.symlink_to(raw)
        source = "notes/alpha.md"
        text = f"excerptneedle `{alias}` after the alias."
        write(root, source, page("Alpha", body=text + "\n"))

        code, result = atlas_json("recall", "run", "excerptneedle", "--root", str(root), "--engine", "grep")
        self.assertEqual(code, 0, result)
        snippets = {hit["path"]: hit["snippet"] for hit in result["hits"]}
        self.assertEqual(snippets[source], "# Alpha excerptneedle `[redacted]` after the alias.")

        gate = RecallGate(root, {source}, {source})
        self.assertEqual(
            gate.excerpt(source, text, 1300, SNIPPET_WIDTH),
            "[redacted]` after the alias.",
        )


if __name__ == "__main__":
    unittest.main(verbosity=2)

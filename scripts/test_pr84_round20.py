"""Focused regressions for the twentieth PR 84 implementation pass."""

import tempfile
import unittest
from pathlib import Path

from atlas_cli.core import eligibility, frontmatter, markdown_links
from v015_testlib import MEMORY_BODY, atlas_json, commit_all, contract, make_store, page, write


class Round20(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r20-"))
        self.base = Path(temp).resolve()

    def test_thematic_break_index_is_eligible_for_recall_and_compile(self):
        root = make_store(self.base)
        index = write(root, "notes/index.md", "----\n\n# Notes\n\n- [Alpha](alpha.md)\n")
        self.assertEqual(frontmatter.read_header(index), {})

        manifest, source = eligibility.for_recall(root, contract(root))
        self.assertEqual(source, "computed")
        self.assertIn("notes/index.md", manifest["default"])

        code, result = atlas_json("compile", "--root", str(root))
        self.assertEqual(code, 0, result)
        published, source = eligibility.for_recall(root, contract(root))
        self.assertEqual(source, "manifest")
        self.assertIn("notes/index.md", published["default"])

    def test_opening_delimiter_requires_an_exact_line(self):
        path = self.base / "header.md"
        for version, split in (("1.0", frontmatter.split_fm), ("2.0", frontmatter.split_fm_v2)):
            for opening in ("----", "---text", "--- \t", "---"):
                with self.subTest(version=version, opening=opening):
                    text = opening if opening == "---" else f"{opening}\ntitle: Not a header\n---\n"
                    path.write_text(text, encoding="utf-8")
                    self.assertEqual(frontmatter.read_header(path, version), {})
                    self.assertEqual(split(text), ({}, text))
            for ending in (b"\n", b"\r\n", b"\r"):
                with self.subTest(version=version, ending=ending):
                    path.write_bytes(ending.join((b"---", b"title: Header", b"---", b"Body")))
                    self.assertEqual(frontmatter.read_header(path, version), {"title": "Header"})

    def test_multiline_reference_label_spans_and_normalization(self):
        for newline in ("\n", "\r\n", "\r"):
            with self.subTest(newline=newline):
                lines = (
                    "[outer [inner][REF LABEL]](literal.md)",
                    "",
                    "  [ref",
                    " label]:",
                    "   <notes/alpha.md>",
                    "",
                    "[inline](after.md)",
                )
                text = newline.join(lines)
                start = text.index("<notes/alpha.md>")
                destination = "<notes/alpha.md>"
                self.assertEqual(
                    list(markdown_links.reference_destinations(text)),
                    [(start, start + len(destination), destination)],
                )
                self.assertEqual([dest for _, _, dest in markdown_links.inline_destinations(text)], ["after.md"])

    def test_multiline_reference_does_not_cross_blank_lines_or_fences(self):
        cases = (
            "[ref\n \t\n label]: ignored.md",
            "```\n[ref\n label]: ignored.md\n```",
            "[ref\n```\n label]: ignored.md\n```",
            "[ref\n label]:\n```\n[inside]: ignored.md\n```",
        )
        for text in cases:
            with self.subTest(text=text):
                self.assertEqual(list(markdown_links.reference_destinations(text)), [])

    def test_multiline_reference_label_length_counts_crlf_as_one_character(self):
        for length, expected in ((999, ["alpha.md"]), (1000, [])):
            with self.subTest(length=length):
                label = "a" * (length - 3) + "\r\n b"
                link = f"[outer [inner][{label}]](literal.md)"
                text = f"{link}\r\n\r\n[{label}]: alpha.md\r\n"
                self.assertEqual([dest for _, _, dest in markdown_links.reference_destinations(text)], expected)
                self.assertEqual(
                    [dest for _, _, dest in markdown_links.inline_destinations(text)],
                    [] if expected else ["literal.md"],
                )

    def test_compile_reports_and_move_rewrites_multiline_reference(self):
        root = make_store(self.base)
        cli = ("--root", str(root))
        body = f"{MEMORY_BODY}\n[Source][REF LABEL]\n\n[ref\n label]: alpha.md\n"
        original = page("Source", body=body)
        source = write(root, "notes/source.md", original.replace("alpha.md", "missing.md"))
        code, result = atlas_json("compile", "--dry-run", *cli)
        self.assertEqual(code, 2, result)
        self.assertEqual(
            result["critical"],
            [{"id": "internal_links", "path": "notes/source.md", "msg": "broken link: missing.md"}],
        )

        source.write_text(original, encoding="utf-8")
        commit_all(root, "add multiline reference")
        code, result = atlas_json("mv", "notes/alpha.md", "notes/renamed.md", *cli)
        self.assertEqual(code, 0, result)
        self.assertFalse((root / "notes/alpha.md").exists())
        self.assertTrue((root / "notes/renamed.md").is_file())
        self.assertEqual(source.read_text(encoding="utf-8"), original.replace("alpha.md", "renamed.md"))
        code, result = atlas_json("compile", "--dry-run", *cli)
        self.assertEqual(code, 0, result)


if __name__ == "__main__":
    unittest.main(verbosity=2)

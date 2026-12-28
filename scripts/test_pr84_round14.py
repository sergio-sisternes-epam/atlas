"""Focused regressions for the fourteenth PR 84 review pass."""

import tempfile
import unittest
from pathlib import Path

from atlas_cli.core import markdown_links
from v015_testlib import MEMORY_BODY, atlas_json, commit_all, make_store, page, write


class ReferenceLinkOpeners(unittest.TestCase):
    def test_compile_and_move_resolved_and_unresolved_references(self):
        resolved = (
            "[outer [inner][ref]](missing.md)",
            "[outer [ref][]](missing.md)",
            "[outer [ref]](missing.md)",
        )
        unresolved = (
            "[outer [inner][nope]](missing.md)",
            "[outer [nope][]](missing.md)",
            "[outer [nope]](missing.md)",
        )
        definitions = ("[ref]: existing.md", "[inner]: existing.md")
        images = (
            "[![alt][ref]](target.md)",
            "[text ![alt][ref]](target.md)",
            "[text ![ref][]](target.md)",
            "[text ![ref]](target.md)",
        )
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r14-") as directory:
            root = make_store(Path(directory))
            cli = ("--root", str(root))
            write(root, "notes/existing.md", page("Existing"))
            literal = write(root, "notes/literal.md", page(
                "Literal", body="\n\n".join((MEMORY_BODY, *resolved, *definitions)) + "\n",
            ))
            image = write(root, "notes/image.md", page(
                "Image", body="\n\n".join((MEMORY_BODY, *images, *definitions)) + "\n",
            ))
            code, result = atlas_json("compile", "--dry-run", *cli)
            self.assertNotEqual(code, 0, result)
            self.assertEqual(
                result["critical"],
                [{"id": "internal_links", "path": "notes/image.md", "msg": "broken link: target.md"}]
                * len(images),
            )

            write(root, "notes/target.md", page("Image link target"))
            for index, link in enumerate(unresolved):
                write(root, f"notes/unresolved-{index}.md", page(
                    f"Unresolved {index}", body="\n\n".join((MEMORY_BODY, link, *definitions)) + "\n",
                ))
            code, result = atlas_json("compile", "--dry-run", *cli)
            self.assertNotEqual(code, 0, result)
            self.assertEqual(
                sorted((item["id"], item["path"], item["msg"]) for item in result["critical"]),
                [("internal_links", f"notes/unresolved-{i}.md", "broken link: missing.md")
                 for i in range(len(unresolved))],
            )

            write(root, "notes/missing.md", page("Move target"))
            commit_all(root, "add reference link fixtures")
            code, result = atlas_json("mv", "notes/missing.md", "notes/renamed.md", *cli)
            self.assertEqual(code, 0, result)
            self.assertTrue((root / "notes/renamed.md").is_file())
            for link in resolved:
                self.assertIn(link, literal.read_text(encoding="utf-8"))
            for index, link in enumerate(unresolved):
                content = (root / f"notes/unresolved-{index}.md").read_text(encoding="utf-8")
                self.assertIn(link.replace("(missing.md)", "(renamed.md)"), content)

            code, result = atlas_json("mv", "notes/target.md", "notes/image-target.md", *cli)
            self.assertEqual(code, 0, result)
            content = image.read_text(encoding="utf-8")
            for link in images:
                self.assertIn(link.replace("(target.md)", "(image-target.md)"), content)

    def test_reference_label_matching_and_inline_precedence(self):
        cases = (
            (r"[outer [inner][MIXED &amp; \] LABEL]](literal.md)", r"[Mixed   & \] Label]", []),
            ("[outer [mixed\n  case][]](literal.md)", "[Mixed Case]", []),
            ("[outer [REF]](literal.md)", "[ref]", []),
            ("[ref](inline.md)[ref]", "[ref]", ["inline.md"]),
            ("[outer [ref](not an inline destination)](literal.md)", "[ref]", []),
            ("[outer [inner][nope]](active.md)", "[inner]", ["active.md"]),
            ("[outer [ref]](active.md)", None, ["active.md"]),
        )
        for link, label, expected in cases:
            with self.subTest(link=link, label=label):
                definition = f"{label}: existing.md\n" if label is not None else "```\n[ref]: existing.md\n```\n"
                text = f"{link}\n\n{definition}"
                self.assertEqual([dest for _, _, dest in markdown_links.inline_destinations(text)], expected)
                self.assertEqual(
                    [dest for _, _, dest in markdown_links.reference_destinations(text)],
                    ["existing.md"] if label is not None else [],
                )

    def test_oversized_definition_is_not_used_for_reference_matching(self):
        text = "[outer [ref]](active.md)\n\n[&#" + "0" * 999 + "114;ef]: existing.md\n"
        self.assertEqual([dest for _, _, dest in markdown_links.inline_destinations(text)], ["active.md"])
        self.assertEqual([dest for _, _, dest in markdown_links.reference_destinations(text)], ["existing.md"])


if __name__ == "__main__":
    unittest.main(verbosity=2)

"""Focused regressions for the sixteenth PR 84 review pass."""

import builtins
import io
import json
import os
import tempfile
import unittest
from contextlib import ExitStack, redirect_stderr
from pathlib import Path
from unittest.mock import patch

import atlas_optimise
from atlas_cli.core import markdown_links, mesh_scope
from v015_testlib import MEMORY_BODY, atlas_json, commit_all, make_store, page, write


class OptimiserInventory(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r16-"))
        self.base = Path(temp).resolve()
        self.root = make_store(self.base, commit=False)
        self.index = write(self.root, "index.md", "# Store\n\n- [Missing](missing.md)\n")
        self.log = write(self.root, "log.md", "# Store log\n")
        self.navigation = write(self.root, "templates/navigation.md", "# Template navigation\n")

    def _guard(self, *forbidden, unopened=()):
        stack = ExitStack()

        def guard(original, *, allow_root=False, reading=False):
            def check(value, *args, **kwargs):
                if value is not None and not isinstance(value, int):
                    path = Path(os.path.abspath(os.fsdecode(value)))
                    if reading:
                        self.assertNotIn(path, unopened)
                    no_follow = allow_root or kwargs.get("follow_symlinks") is False
                    for root in forbidden:
                        self.assertFalse(
                            path.is_relative_to(root) and not (no_follow and path == root),
                            (original.__name__, path),
                        )
                return original(value, *args, **kwargs)

            return check

        for module, name in (
            (builtins, "open"), (io, "open"), (os, "scandir"), (os, "listdir"),
            (os, "stat"), (os, "lstat"), (os, "readlink"),
            (atlas_optimise, "read_header"),
        ):
            stack.enter_context(patch.object(
                module, name, guard(
                    getattr(module, name), allow_root=name == "lstat", reading=name in ("open", "read_header"),
                ),
            ))
        return stack

    def test_prunes_excluded_and_invalid_members_before_access(self):
        private = write(self.root, "templates/private/secret.md", page("Private"))
        invalid = write(self.root, "invalid/secret.md", page("Invalid ID"))
        overlapping = write(self.root, "overlap/secret.md", page("Overlapping"))
        outside = write(self.base, "outside/secret.md", page("Outside"))
        alias = self.root / "alias"
        alias.symlink_to(outside.parent, target_is_directory=True)
        alias_page = self.root / "notes/alias.md"
        alias_page.symlink_to(private)
        hardlink = self.root / "notes/hardlink.md"
        hardlink.hardlink_to(private)
        write(self.root, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": "example.org/test/private", "path": "templates/private", "mesh_member": False},
            {"id": " example.org/test/invalid", "path": "invalid"},
            {"id": "example.org/test/alias", "path": "alias"},
            {"id": "example.org/test/overlap", "path": "overlap"},
            {"id": " example.org/test/nested", "path": "overlap/nested"},
            {"id": "example.org/test/outside", "path": "../outside"},
        ]}))
        with self._guard(
            private.parent, invalid.parent, overlapping.parent, outside.parent, alias, alias_page,
            unopened=(hardlink,),
        ):
            members = mesh_scope.members(mesh_scope.discover(self.root, lexical_only=True))
            self.assertEqual(members[1].reason, mesh_scope.MEMBER_INVALID_ID)
            self.assertEqual(members[3].reason, mesh_scope.MEMBER_OVERLAPPING)
            store = atlas_optimise.Store(self.root)
            plan = atlas_optimise.plan_store(self.root, ".", [], tidy_only=True)
        self.assertNotIn(hardlink, store.md_files)
        self.assertTrue({self.index, self.log, self.navigation, self.root / "notes/index.md"} <= set(store.md_files))
        self.assertIn("notes/alpha.md", store.pages)
        self.assertTrue(any(task["kind"] == "dead-index-cue" for task in plan["folders"]["."]))
        self.assertTrue({"invalid", "overlap", "alias"}.isdisjoint(plan["folders"]))

    def test_bad_listing_keeps_root_markdown_without_entering_nested_paths(self):
        self.assertIn(self.navigation, atlas_optimise._all_md(self.root))
        write(self.root, "atlas-mesh.json", "{")
        stderr = io.StringIO()
        with self._guard(self.root / "notes", self.root / "templates"), redirect_stderr(stderr):
            store = atlas_optimise.Store(self.root)
        self.assertEqual(set(store.md_files), {self.index, self.log})
        self.assertIn("skipping nested paths", stderr.getvalue())


class MultilineInlineLinks(unittest.TestCase):
    def test_compile_and_move_multiline_destinations(self):
        links = ('[doc](\n missing.md\n)', '[title](missing.md\n "A title"\n)')
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r16-") as directory:
            root = make_store(Path(directory))
            cli = ("--root", str(root))
            source = write(root, "notes/source.md", page(
                "Source", body="\n\n".join((MEMORY_BODY, *links)) + "\n",
            ))
            code, result = atlas_json("compile", "--dry-run", *cli)
            self.assertNotEqual(code, 0, result)
            self.assertEqual(result["critical"], [
                {"id": "internal_links", "path": "notes/source.md", "msg": "broken link: missing.md"}
            ] * len(links))

            write(root, "notes/missing.md", page("Move target"))
            commit_all(root, "add multiline link fixtures")
            code, result = atlas_json("mv", "notes/missing.md", "notes/renamed.md", *cli)
            self.assertEqual(code, 0, result)
            self.assertTrue((root / "notes/renamed.md").is_file())
            for link in links:
                self.assertIn(link.replace("missing.md", "renamed.md"), source.read_text(encoding="utf-8"))

    def test_line_endings_and_blank_lines_in_each_position(self):
        for newline in ("\n", "\r\n", "\r"):
            link = f'[doc]( {newline}\tmissing.md {newline} "title" {newline})'
            start = link.index("missing.md")
            self.assertEqual(list(markdown_links.inline_destinations(link)), [
                (start, start + len("missing.md"), "missing.md"),
            ])
            blank = f"{newline}\t{newline} "
            for invalid in (
                f"[doc]({blank}missing.md)",
                f"[doc](missing.md{blank})",
                f'[doc](missing.md{blank}"title")',
                f'[doc](missing.md "title"{blank})',
                f'[doc](missing.md "first{blank}second")',
            ):
                with self.subTest(invalid=invalid):
                    self.assertEqual(list(markdown_links.inline_destinations(invalid)), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)

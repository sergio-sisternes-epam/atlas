"""Focused regressions for the seventeenth PR 84 review pass."""

import builtins
import io
import json
import os
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

import atlas_optimise
from atlas_cli.core import eligibility, frontmatter, mesh_scope, xref
from v015_testlib import (
    NOW,
    atlas_json,
    commit_all,
    contract,
    make_store,
    page,
    registry_text,
    write,
)


class Round17(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r17-"))
        self.base = Path(temp).resolve()

    def test_universal_newlines_in_recall_and_optimiser(self):
        root = make_store(self.base, schema_version="2.0")
        paths = {}
        for name, ending in (("cr", b"\r"), ("lf", b"\n"), ("crlf", b"\r\n")):
            key = f"notes/{name}.md"
            paths[key] = write(root, key, page(name).encode().replace(b"\n", ending))
            for version in ("1.0", "2.0"):
                with self.subTest(name=name, version=version):
                    self.assertEqual(frontmatter.read_header(paths[key], version)["title"], name)
        manifest, _ = eligibility.for_recall(root, contract(root))
        self.assertLessEqual(paths.keys(), eligibility.allowed_paths(manifest)[0])
        store = atlas_optimise.Store(root)
        self.assertLessEqual(paths.keys(), store.pages.keys())
        self.assertLessEqual(set(paths.values()), set(store.md_files))

    def test_header_stops_at_closing_cr_and_preserves_the_limit(self):
        header = b"---\rtitle: Sample\r---\r"
        data = io.BytesIO(header + b"\xff" * 4096)
        with patch.object(Path, "open", return_value=data), patch.object(data, "close"):
            self.assertEqual(frontmatter.read_header(Path("sample.md"))["title"], "Sample")
            self.assertEqual(data.tell(), len(header))
        eof = write(self.base, "eof.md", b"---\r\ntitle: Sample\r---")
        self.assertEqual(frontmatter.read_header(eof, "2.0")["title"], "Sample")
        long_header = write(self.base, "long.md", b"---\r\ntitle: oversized\r---\r")
        with (
            patch.object(frontmatter, "MAX_FRONTMATTER_BYTES", 8),
            self.assertRaisesRegex(frontmatter.FrontmatterError, "exceeds size limit"),
        ):
            frontmatter.read_header(long_header)

    def test_empty_ancestor_does_not_block_move_or_jdex(self):
        project = self.base / "project"
        root = make_store(project)
        write(project, "atlas-mesh.json", '{"version": 1, "stores": []}')
        with self.assertRaises(mesh_scope.NoMesh):
            mesh_scope.discover(root, strict=True, lexical_only=True)
        self.assertEqual(xref._mesh_roots(root), ([], []))

        code, result = atlas_json("mv", "notes/alpha.md", "notes/renamed.md", "--root", str(root))
        self.assertEqual(code, 0, result)
        self.assertTrue((root / "notes/renamed.md").is_file())
        commit_all(root, "rename the source page")
        draft = write(self.base, "draft.md", registry_text(closed=False))
        mapping = write(self.base, "mapping.jsonl", '{"src": "notes", "id": "10.11", "legacy": true}\n')
        args = (
            "jdex", "migrate", "--dry-run", "--root", str(root), "--jdex", str(draft),
            "--mapping", str(mapping), "--out", str(self.base / "plans"), "--now", NOW,
        )
        code, result = atlas_json(*args)
        self.assertEqual(code, 0, result)
        self.assertFalse(result["blockers"])

        write(self.base, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": "example.org/test/unmatched", "path": "unmatched"},
        ]}))
        with self.assertRaisesRegex(mesh_scope.MeshScopeError, "cannot establish lexical mesh membership"):
            mesh_scope.discover(root, strict=True, lexical_only=True)
        with self.assertRaisesRegex(xref.IncompleteScan, "consumer discovery failed"):
            xref._mesh_roots(root)
        code, result = atlas_json(*args)
        self.assertNotEqual(code, 0, result)

    def test_optimiser_enforces_scope_even_for_implicit_navigation(self):
        root = make_store(self.base)
        secret = write(root, "templates/private/secret.md", "# Private\n")
        excluded = secret.parent
        private_index = write(root, "templates/private/index.md", "# Private index\n")
        hardlink = root / "notes/link.md"
        hardlink.hardlink_to(secret)
        index_alias = root / "notes/index.md"
        index_alias.unlink()
        index_alias.symlink_to(private_index)
        write(root, "notes/local.schema.md", page("Local", type_="schema"))
        navigation = write(root, "templates/navigation.md", "# Navigation\n\n[Alpha](../notes/alpha.md)\n")
        index = write(root, "index.md", "# Store\n\n- [Missing](missing.md)\n")
        log = write(root, "log.md", "# Log\n")
        write(root, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": "example.org/test/private", "path": "templates/private", "mesh_member": False},
        ]}))
        opened = set()

        def guard(original):
            def check(path, *args, **kwargs):
                if not isinstance(path, int):
                    absolute = Path(os.path.abspath(os.fsdecode(path)))
                    self.assertFalse(absolute.is_relative_to(excluded), absolute)
                    self.assertNotIn(absolute, (index_alias, hardlink))
                    if absolute.is_relative_to(root):
                        opened.add(absolute)
                return original(path, *args, **kwargs)

            return check

        with (
            patch.object(builtins, "open", guard(builtins.open)),
            patch.object(io, "open", guard(io.open)),
            patch.object(os, "scandir", guard(os.scandir)),
        ):
            self.assertLessEqual({navigation, index, log}, set(atlas_optimise._all_md(root)))
            plan = atlas_optimise.plan_store(root, ".", [], tidy_only=True)
            tasks = [task for group in plan["folders"].values() for task in group]
            self.assertTrue(any(task["kind"] == "dead-index-cue" for task in tasks))
            self.assertFalse(any(task["kind"] == "schema-index-cue" for task in tasks))
            self.assertLessEqual({navigation, index, log}, opened)

            # A candidate reaching the loop must still be rejected before raw_alias or read_header.
            scope = atlas_optimise._InventoryScope(root)
            with patch.object(scope, "markdown", return_value=iter([secret, navigation])), patch.object(
                atlas_optimise, "raw_alias", wraps=atlas_optimise.raw_alias,
            ) as raw_alias:
                self.assertEqual(atlas_optimise._all_md(root, scope=scope), [navigation])
                self.assertEqual([call.args[1] for call in raw_alias.call_args_list], [navigation])

            with redirect_stdout(io.StringIO()) as output, redirect_stderr(io.StringIO()):
                code = atlas_optimise.main([
                    "apply", "--root", str(root), "--target", ".", "--plan", str(private_index),
                ])
            self.assertEqual(code, 2)
            self.assertIn("plan file is outside the permitted optimiser inventory", output.getvalue())


if __name__ == "__main__":
    unittest.main(verbosity=2)

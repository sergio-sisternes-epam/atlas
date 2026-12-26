"""Focused regressions for the twenty-fifth PR 84 implementation pass."""

import json
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.core import frontmatter, gitcmd, raw, xref
from atlas_cli.core.compile_v015 import link_findings, mesh_context
from atlas_cli.core.schema import load_schema
from v015_testlib import atlas_json, commit_all, contract, make_store, page, synthetic_host, write
from ws1_evidence_testlib import synthetic_capture


class Round25(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r25-"))
        self.base = Path(temp).resolve()

    def test_mv_refuses_staged_rename_into_ignored_index_directory(self):
        root = make_store(self.base, "rename")
        write(root, "notes/other.md", page("Other"))
        commit_all(root, "add other page")
        (root / ".atlas" / "indexes").mkdir(parents=True, exist_ok=True)
        gitcmd.git(root, "mv", "notes/alpha.md", ".atlas/indexes/hidden.md")
        base = gitcmd.head_commit(root)

        self.assertCountEqual(
            gitcmd.dirty_paths(root),
            [".atlas/indexes/hidden.md", "notes/alpha.md"],
        )
        code, result = atlas_json(
            "mv",
            "notes/other.md",
            "notes/renamed.md",
            "--root",
            str(root),
        )

        self.assertEqual(code, 5, result)
        self.assertEqual(gitcmd.head_commit(root), base)
        self.assertTrue((root / "notes/other.md").is_file())

    def test_dirty_paths_preserves_unusual_and_untracked_names(self):
        root = make_store(self.base, "unusual")
        source = "notes/draft\tname\n.md"
        destination = ".atlas/indexes/hidden\tname\n.md"
        untracked = "notes/untracked\tname\n.md"
        write(root, source, page("Unusual"))
        commit_all(root, "add unusual page")
        write(root, untracked, "untracked\n")
        (root / ".atlas" / "indexes").mkdir(parents=True, exist_ok=True)
        gitcmd.git(root, "mv", source, destination)

        self.assertCountEqual(
            gitcmd.dirty_paths(root),
            [destination, source, untracked],
        )

    def test_compile_detects_raw_mutation_introduced_by_merge(self):
        root = make_store(self.base, "raw-merge", raw=True)
        cap = synthetic_capture(root, "notes", "merge", b"published body\n")
        commit_all(root, "publish raw capture")

        gitcmd.git(root, "checkout", "-b", "e25-side")
        write(root, "notes/side.md", page("Side"))
        commit_all(root, "side page")
        gitcmd.git(root, "checkout", "atlas")
        write(root, "notes/main.md", page("Main"))
        commit_all(root, "main page")
        gitcmd.git(root, "merge", "--no-ff", "--no-commit", "e25-side")

        envelope = root / cap["envelope"]
        before = envelope.read_text(encoding="utf-8")
        envelope.write_text(
            before.replace("title: Synthetic capture merge", "title: Merge-only title change"),
            encoding="utf-8",
        )
        commit_all(root, "merge title edit")
        merge_commit = gitcmd.head_commit(root)

        mutations = raw.mutation_problems(root)
        self.assertTrue(
            any(path == cap["envelope"] and f"commit {merge_commit[:10]}" in message for path, message in mutations),
            mutations,
        )
        with synthetic_host():
            report = raw.validate_store(root, contract(root))
        self.assertTrue(any(f["code"] == "RAW-MUTATED" for f in report.critical), report.critical)
        self.assertFalse(
            any(f.get("code") == "ADM-RECEIPT-INVALID" for f in report.critical),
            report.critical,
        )
        code, result = atlas_json("compile", "--root", str(root))
        self.assertEqual(code, 2, result)
        self.assertTrue(
            any(f["code"] == "RAW-MUTATED" and f["path"] == cap["envelope"] for f in result["critical"]),
            result["critical"],
        )

    def test_clean_merge_and_identical_blob_relocation_are_not_raw_mutations(self):
        clean = make_store(self.base, "raw-clean-merge", raw=True)
        synthetic_capture(clean, "notes", "clean", b"published body\n")
        commit_all(clean, "publish raw capture")
        gitcmd.git(clean, "checkout", "-b", "clean-side")
        write(clean, "notes/side.md", page("Side"))
        commit_all(clean, "side page")
        gitcmd.git(clean, "checkout", "atlas")
        write(clean, "notes/main.md", page("Main"))
        commit_all(clean, "main page")
        gitcmd.git(clean, "merge", "--no-ff", "-m", "clean merge", "clean-side")
        self.assertEqual(raw.mutation_problems(clean), [])

        relocated = make_store(self.base, "raw-relocation", raw=True)
        cap = synthetic_capture(relocated, "notes", "relocated", b"published body\n")
        commit_all(relocated, "publish raw capture")
        source = cap["envelope"]
        destination = source.removesuffix(".raw.md") + "-relocated.raw.md"
        gitcmd.git(relocated, "checkout", "-b", "relocation-side")
        gitcmd.git(relocated, "mv", source, destination)
        commit_all(relocated, "identical raw relocation")
        gitcmd.git(relocated, "checkout", "atlas")
        write(relocated, "notes/main.md", page("Main"))
        commit_all(relocated, "main page")
        gitcmd.git(relocated, "merge", "--no-ff", "-m", "relocation merge", "relocation-side")
        self.assertEqual(raw.mutation_problems(relocated), [])

    def test_refs_and_link_findings_prune_excluded_roots_in_live_and_detached_stores(self):
        root = make_store(self.base, "xref")
        private = root / "notes/private/leak.md"
        write(
            root,
            "notes/private/leak.md",
            page(
                "Private",
                body="References atlas://example.org/other/store/00.01/secret.md.\n",
                type_="reference",
            ),
        )
        write(
            root,
            "atlas-mesh.json",
            json.dumps(
                {
                    "version": 1,
                    "stores": [
                        {
                            "id": "example.org/test-owner/private",
                            "path": "notes/private",
                            "mesh_member": False,
                        }
                    ],
                }
            ),
        )
        schema, error = load_schema(root)
        self.assertIsNone(error)
        detached = self.base / "detached"
        detached_private = detached / "notes/private/leak.md"
        forbidden_pages = {private, detached_private}

        original_header = frontmatter.read_header
        original_read_text = Path.read_text

        def guarded_header(path, *args, **kwargs):
            self.assertNotIn(Path(path), forbidden_pages)
            return original_header(path, *args, **kwargs)

        def guarded_read_text(path, *args, **kwargs):
            self.assertNotIn(Path(path), forbidden_pages)
            return original_read_text(path, *args, **kwargs)

        with patch.object(frontmatter, "read_header", side_effect=guarded_header), patch.object(
            Path, "read_text", guarded_read_text
        ):
            self.assertEqual(xref.refs_in(root, contract(root)["atlas_id"]), [])
            self.assertEqual(link_findings(root, schema, False), [])

        shutil.copytree(root, detached)
        (detached / "atlas-mesh.json").unlink()
        detached_schema, error = load_schema(detached)
        self.assertIsNone(error)
        with patch.object(frontmatter, "read_header", side_effect=guarded_header), patch.object(
            Path, "read_text", guarded_read_text
        ):
            self.assertEqual(
                xref.refs_in(detached, contract(root)["atlas_id"], mesh_root=root),
                [],
            )
            with mesh_context(detached, root):
                self.assertEqual(link_findings(detached, detached_schema, False), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)

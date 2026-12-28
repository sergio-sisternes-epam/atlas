"""Focused regressions for the fifteenth PR 84 review pass."""

import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.core import meshfile
from atlas_cli.core.paths import mesh_walks
from atlas_cli.core.recall import RecallGate, run_recall
from v015_testlib import STORE_ID, make_store, page, write

HIT = "notes/hit.md"
LOCAL = "notes/alpha.md"
PRIVATE = "atlas://private/notes/secret.md"
EMPTY = '{"version": 1, "stores": []}'


class RecallMeshDiscovery(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r15-"))
        self.project = Path(temp).resolve() / "project"
        self.root = make_store(self.project, schema_version="2.0", commit=False)
        self.private = self.project / "private"
        self.secret = write(self.private, "notes/secret.md", page("Evidence", type_="raw"))
        self.listing = self.project / "atlas-mesh.json"
        self.alias = self.project / "store-alias"
        write(self.root, HIT, page(
            "Recall fixture",
            extra_fm=f"relates_to:\n- path: {PRIVATE}\n  kind: cites\n- path: {LOCAL}\n  kind: cites\n",
            body=f"Review evidence: {PRIVATE}\n",
        ))

    def _guard_root_access(self):
        def guard(original, *, listing=False):
            def check(value, *args, **kwargs):
                if value is not None and not isinstance(value, int):
                    path = Path(os.path.abspath(os.fsdecode(value)))
                    for forbidden in (self.private, self.alias):
                        self.assertFalse(path.is_relative_to(forbidden), (original.__name__, path))
                    if listing:
                        self.assertNotIn(path, self.root.parents, (original.__name__, path))
                return original(value, *args, **kwargs)

            return check

        for name in ("stat", "lstat", "readlink", "scandir", "listdir"):
            self.enterContext(patch.object(os, name, guard(
                getattr(os, name), listing=name in {"scandir", "listdir"},
            )))
        self.enterContext(patch.object(os.path, "realpath", guard(os.path.realpath)))

    def _hit(self, gate):
        result, code = run_recall(self.root, f"path:{HIT}", profile="atlas:scan", gate=gate)
        self.assertEqual(code, 0, result)
        hit, = result["hits"]
        self.assertEqual(hit["relates_to"], [{"path": LOCAL, "kind": "cites"}])
        return hit

    def _assert_closed(self):
        link = self.root / "notes/ordinary-alias.md"
        link.hardlink_to(self.secret)
        symlink = self.root / "notes/symlink.md"
        link_info = link.stat()
        allowed = {HIT, LOCAL, "notes/ordinary-alias.md", "notes/symlink.md"}
        gate = RecallGate(self.root, allowed, allowed)
        self._guard_root_access()

        hit = self._hit(gate)
        self.assertIn("Review evidence: [redacted]", hit["snippet"])
        self.assertNotIn(PRIVATE, json.dumps(hit))
        self.assertIsNone(gate.target(HIT, PRIVATE))
        symlink.symlink_to(self.secret)
        for path in (
            str(self.secret), "../../private/notes/secret.md", "private/notes/secret.md",
            "notes/ordinary-alias.md", "notes/symlink.md",
        ):
            with self.subTest(path=path):
                preview = {"path": HIT, "snippet": f"[evidence]({path})"}
                self.assertTrue(gate.redact(preview))
                self.assertEqual(preview["snippet"], "[evidence]([redacted])")
                self.assertIsNone(gate.target(HIT, path))

        preview = {"path": HIT, "snippet": str(self.secret)}
        self.assertTrue(gate.redact(preview))
        self.assertEqual(preview["snippet"], "[redacted]")

        with mesh_walks():
            pinned_gate = RecallGate(self.root, allowed, allowed)
            self.assertTrue(pinned_gate.raw_captures.aliased_by(link_info))

    def test_unreadable_listing(self):
        self.listing.write_text(EMPTY, encoding="utf-8")
        read = Path.read_text

        def denied(path, *args, **kwargs):
            if path == self.listing:
                raise PermissionError("unreadable mesh listing")
            return read(path, *args, **kwargs)

        with patch.object(Path, "read_text", denied):
            self._assert_closed()

    def test_malformed_listing(self):
        self.listing.write_text("{", encoding="utf-8")
        self._assert_closed()

    def test_symlink_listing(self):
        self.listing.symlink_to(write(self.private, self.listing.name, EMPTY))
        read = Path.read_text

        def no_follow(path, *args, **kwargs):
            self.assertNotEqual(path, self.listing)
            return read(path, *args, **kwargs)

        with patch.object(Path, "read_text", no_follow):
            self._assert_closed()

    def test_lexically_unmatched_listing(self):
        self.alias.symlink_to(self.root, target_is_directory=True)
        self.listing.write_text(json.dumps({"version": 1, "stores": [
            {"id": STORE_ID, "path": self.alias.name},
            {"id": "example.org/test-owner/private", "path": self.private.name, "mesh_member": False},
        ]}), encoding="utf-8")
        meshfile.load(self.project, required=True)
        # An empty ancestor cannot mask a nonempty unmatched listing.
        (self.project.parent / self.listing.name).write_text(EMPTY, encoding="utf-8")
        self._assert_closed()

    def _assert_normal(self):
        gate = RecallGate(self.root, {HIT, LOCAL}, {HIT, LOCAL})
        self.assertIn(f"Review evidence: {PRIVATE}", self._hit(gate)["snippet"])

    def test_no_mesh_keeps_normal_previews(self):
        self._assert_normal()

    def test_empty_store_listing_keeps_normal_previews(self):
        (self.root / self.listing.name).write_text(EMPTY, encoding="utf-8")
        meshfile.load(self.root, required=True)
        self._assert_normal()

    def test_empty_project_listing_keeps_normal_previews(self):
        self.listing.write_text(EMPTY, encoding="utf-8")
        meshfile.load(self.project, required=True)
        self._assert_normal()


if __name__ == "__main__":
    unittest.main(verbosity=2)

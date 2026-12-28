"""Focused regressions for the thirteenth PR 84 review pass."""

import json
import os
import tempfile
import unittest
from contextlib import ExitStack, contextmanager
from functools import wraps
from pathlib import Path
from unittest.mock import patch

from atlas_cli.core import fleet_policy, markdown_links, mesh_scope, xref
from test_jdex_capability import entry, policy_doc
from v015_testlib import (
    MEMORY_BODY,
    STORE_ID,
    atlas_json,
    commit_all,
    make_store,
    page,
    write,
)


def destinations(text: str) -> list[str]:
    return [destination for _, _, destination in markdown_links.inline_destinations(text)]


def test_inactive_outer_link_is_literal_in_compile_and_move(tmp_path: Path):
    link = "[outer [inner](existing.md)](missing.md)"
    root = make_store(tmp_path)
    write(root, "notes/existing.md", page("Existing"))
    consumer = write(root, "notes/consumer.md", page("Consumer", body=f"{MEMORY_BODY}\n{link}\n"))
    cli = ("--root", str(root))
    code, result = atlas_json("compile", "--dry-run", *cli)
    assert code == 0, result

    write(root, "notes/missing.md", page("Move target"))
    commit_all(root, "add nested link fixtures")
    code, result = atlas_json("mv", "notes/missing.md", "notes/renamed.md", *cli)
    assert code == 0, result
    assert (root / "notes/renamed.md").is_file()
    assert link in consumer.read_text(encoding="utf-8")

    code, result = atlas_json("mv", "notes/existing.md", "notes/inner.md", *cli)
    assert code == 0, result
    assert "[outer [inner](inner.md)](missing.md)" in consumer.read_text(encoding="utf-8")


def test_inline_link_and_image_openers(tmp_path: Path):
    for text, expected in (
        ("[outer [inner](existing.md)](missing.md)", ["existing.md"]),
        ("[![alt](img.png)](target.md)", ["img.png", "target.md"]),
        ("[text ![alt](img.png)](target.md)", ["img.png", "target.md"]),
        ("![alt [inner](existing.md)](img.png)", ["existing.md", "img.png"]),
        (r"\![outer [inner](existing.md)](missing.md)", ["existing.md"]),
        ("[outer [plain]](target.md)", ["target.md"]),
        ("[a](x.md) [b](y.md)", ["x.md", "y.md"]),
    ):
        assert destinations(text) == expected, text


def write_mesh(project: Path, *rows: dict) -> Path:
    return write(project, "atlas-mesh.json", json.dumps({"version": 1, "stores": rows}))


@contextmanager
def no_follow(link: Path, target: Path, *, target_is_private: bool):
    def spy(operation, original):
        @wraps(original)
        def guarded(value, *args, **kwargs):
            if not isinstance(value, int) and value is not None:
                path = Path(os.path.abspath(os.fsdecode(value)))
                nofollow = operation == "lstat" or (
                    operation == "stat" and kwargs.get("follow_symlinks") is False
                )
                assert (path == link and nofollow) or not path.is_relative_to(link), (operation, path)
                if target_is_private:
                    assert not path.is_relative_to(target), (operation, path)
            return original(value, *args, **kwargs)

        return guarded

    with ExitStack() as stack:
        for module, names in (
            (os, ("stat", "lstat", "readlink")),
            (os.path, ("realpath",)),
            (Path, ("resolve",)),
        ):
            for name in names:
                stack.enter_context(patch.object(module, name, spy(name, getattr(module, name))))
        yield


def test_discovery_skips_earlier_excluded_symlink(tmp_path: Path):
    project = tmp_path.resolve() / "project"
    root = make_store(project)
    outside = tmp_path.resolve() / "outside"
    write(outside, "private.md", page("Outside"))
    forbidden = project / "forbidden"
    forbidden.symlink_to(outside, target_is_directory=True)
    other_id = "example.org/test-owner/other"
    other = make_store(project, name="other", atlas_id=other_id)
    policy = policy_doc([entry()])
    write(other, "policy.json", json.dumps(policy))
    write_mesh(project,
               {"id": "example.org/test-owner/forbidden", "path": forbidden.name, "mesh_member": False},
               {"id": STORE_ID, "path": root.name},
               {"id": other_id, "path": other.name})

    with no_follow(forbidden, outside, target_is_private=True):
        assert xref._mesh_roots(root) == ([(other_id, other)], [forbidden])
        assert fleet_policy._load_source(f"atlas://{other_id}/policy.json", root)[1] == policy


def test_unmatched_listing_is_not_an_absent_mesh(tmp_path: Path):
    root = make_store(tmp_path.resolve() / "project")
    hardlink = root / "alias.md"
    hardlink.hardlink_to(root / "notes/alpha.md")
    info = hardlink.stat()
    checks = unittest.TestCase()
    with checks.assertRaises(mesh_scope.NoMesh):
        mesh_scope.discover(root, strict=True, lexical_only=True)
    assert xref._mesh_roots(root) == ([], [])
    assert not xref.RawCaptures(lambda: [root]).aliased_by(info)

    alias = root.parent / "store-alias"
    alias.symlink_to(root, target_is_directory=True)
    write_mesh(root.parent, {"id": STORE_ID, "path": alias.name})
    for start in (root, alias, alias / "notes"):
        message = "cannot establish lexical mesh membership" if start == root else "is a symlink"
        with no_follow(alias, root, target_is_private=start != root):
            with checks.assertRaisesRegex(mesh_scope.MeshScopeError, message) as error:
                mesh_scope.discover(start, strict=True, lexical_only=True)
            assert not isinstance(error.exception, mesh_scope.NoMesh)
            with checks.assertRaises(xref.IncompleteScan):
                xref._mesh_roots(start)
            assert xref.RawCaptures(lambda start=start: [start]).aliased_by(info)
            with checks.assertRaises(fleet_policy.PolicyError) as error:
                fleet_policy._load_source(f"atlas://{STORE_ID}/policy.json", start)
            assert isinstance(error.exception.__cause__, mesh_scope.MeshScopeError)
            assert not isinstance(error.exception.__cause__, mesh_scope.NoMesh)


if __name__ == "__main__":
    def run_case(fn):
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r13-") as directory:
            fn(Path(directory))

    suite = unittest.TestSuite(
        unittest.FunctionTestCase(lambda fn=fn: run_case(fn), description=name)
        for name, fn in sorted(globals().copy().items())
        if name.startswith("test_") and callable(fn)
    )
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

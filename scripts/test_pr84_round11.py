"""Focused regressions for the eleventh PR 84 review pass."""

import json
import os
import tempfile
import unittest
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import patch

from atlas_cli.core import markdown_links, mesh_scope, recall
from v015_testlib import STORE_ID, atlas_json, commit_all, make_store, page, write


def test_compile_and_mv_ignore_literal_and_reference_title(tmp_path: Path):
    root = make_store(tmp_path)
    write(root, "notes/existing.md", page("Existing"))
    body = (
        "The delimiter is ](missing.md), which is literal text rather than a link.\n\n"
        '[ref]: existing.md "example ](missing.md) and [not a link](missing.md)"\n'
    )
    original = page("Alpha", body=body)
    consumer = write(root, "notes/alpha.md", original)
    code, result = atlas_json("compile", "--dry-run", "--root", str(root))
    assert code == 0, result

    write(root, "notes/alpha.md", page("Alpha", body=body + "\nUse [x](missing.md) here.\n"))
    code, result = atlas_json("compile", "--dry-run", "--root", str(root))
    assert code != 0 and result["critical"] == [
        {"id": "internal_links", "path": "notes/alpha.md", "msg": "broken link: missing.md"},
    ], result

    write(root, "notes/alpha.md", original)
    write(root, "notes/missing.md", page("Move target"))
    commit_all(root, "literal link fixtures")
    code, result = atlas_json("mv", "notes/missing.md", "notes/renamed.md", "--root", str(root))
    assert code == 0, result
    assert (root / "notes/renamed.md").is_file()
    assert consumer.read_text(encoding="utf-8") == original


def test_inline_labels_respect_brackets_and_escapes(tmp_path: Path):
    text = (
        r"\[literal](missing.md) [escaped close\](missing.md)] "
        r"[nested [label] and \[escape\]](<real file.md>) "
        r"![alt](image.md) \\[label](even-escape.md)" "\n\n"
        "[ref]: real.md\n"
        '  "continuation title with\n'
        "  [fake]: missing.md\n"
        '  [not a link](missing.md)"\n\n'
        "[after](after.md)\n"
    )
    assert [destination for _, _, destination in markdown_links.inline_destinations(text)] == [
        "<real file.md>", "image.md", "even-escape.md", "after.md",
    ]
    assert [destination for _, _, destination in markdown_links.reference_destinations(text)] == ["real.md"]


def test_recall_redacts_symlinked_member_without_inspecting_target(tmp_path: Path):
    root = make_store(tmp_path / "project")
    outside = tmp_path / "outside"
    write(outside, "private.md", page("Outside fixture"))
    forbidden = root.parent / "forbidden"
    forbidden.symlink_to(outside, target_is_directory=True)
    write(root.parent, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
        {"id": "example.org/test-owner/forbidden", "path": forbidden.name},
        {"id": STORE_ID, "path": root.name},
    ]}))

    concept = "notes/alpha.md"
    gate = recall.RecallGate(root, {concept}, {concept})
    hit = {"path": concept, "snippet": (
        "[local](alpha.md), [sibling](../../forbidden/private.md), "
        "[mesh](atlas://forbidden/private.md)."
    )}
    with ExitStack() as stack:
        spies = {
            (module.__name__, name): stack.enter_context(patch.object(module, name, wraps=getattr(module, name)))
            for module, names in ((os, ("lstat", "stat", "scandir", "listdir")), (os.path, ("realpath",)))
            for name in names
        }
        assert gate.redact(hit)

    assert gate.members[0].reason == mesh_scope.MEMBER_SYMLINKED_ROOT
    assert hit["snippet"] == "[local](alpha.md), [sibling]([redacted]), [mesh]([redacted])."
    for operation, spy in spies.items():
        for call in spy.call_args_list:
            path = Path(os.path.abspath(call.args[0]))
            assert not path.is_relative_to(outside), (operation, path)
            no_follow = operation == ("os", "lstat") or (
                operation == ("os", "stat") and call.kwargs.get("follow_symlinks") is False
            )
            assert (no_follow and path == forbidden) or not path.is_relative_to(forbidden), (operation, path)


if __name__ == "__main__":
    def run_case(fn):
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r11-") as directory:
            fn(Path(directory))

    suite = unittest.TestSuite(
        unittest.FunctionTestCase(lambda fn=fn: run_case(fn), description=name)
        for name, fn in sorted(globals().copy().items())
        if name.startswith("test_") and callable(fn)
    )
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

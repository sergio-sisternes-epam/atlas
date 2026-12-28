"""Focused regressions for the tenth PR 84 review pass."""

import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.core import recall
from v015_testlib import STORE_ID, atlas_json, commit_all, make_store, page, write

OTHER_ID = "example.org/test-owner/other-store"
PRIVATE_ID = "example.org/test-owner/private-store"


def write_mesh(root: Path, other: Path | None = None) -> None:
    stores = [
        {"id": STORE_ID, "path": root.name},
        {"id": PRIVATE_ID, "path": f"{root.name}/templates/private", "mesh_member": False},
    ]
    if other is not None:
        stores.append({"id": OTHER_ID, "path": other.name})
    write(root.parent, "atlas-mesh.json", json.dumps({"version": 1, "stores": stores}))


def test_recall_redacts_nested_excluded_member_without_inspecting_page(tmp_path: Path):
    root = make_store(tmp_path)
    private_page = write(root, "templates/private/secret.md", page("Private fixture"))
    concept_path = "notes/alpha.md"
    body = "Boundaryneedle [private](templates/private/secret.md)."
    write(root, concept_path, page("Alpha", body=body))
    write_mesh(root)

    gate = recall.RecallGate(root, {concept_path}, {concept_path})
    hit = {"path": concept_path, "snippet": body}
    with (
        patch.object(recall, "read_header", wraps=recall.read_header) as read_header,
        patch.object(os, "lstat", wraps=os.lstat) as lstat,
        patch.object(os, "stat", wraps=os.stat) as stat,
    ):
        assert gate.redact(hit)
    assert hit["snippet"] == "Boundaryneedle [private]([redacted])."
    for spy in (read_header, lstat, stat):
        assert not any(Path(call.args[0]) == private_page for call in spy.call_args_list)

    code, result = atlas_json("recall", "run", "Boundaryneedle", "--root", str(root), "--engine", "grep")
    assert code == 0, result
    assert "[private]([redacted])" in result["hits"][0]["snippet"], result
    assert "templates/private/secret.md" not in json.dumps(result["hits"]), result


def test_recall_decodes_inline_and_reference_destinations(tmp_path: Path):
    root = make_store(tmp_path, raw=True)
    write(root, "notes/secret.md", page("Raw fixture", type_="raw"))
    write(root, "notes/cost&tax.md", page("Escaped raw fixture", type_="raw"))
    write(
        root,
        "notes/alpha.md",
        page("Alpha", body=(
            "Decodeneedle [inline](se&#99;ret.md) [escaped](cost\\&tax.md) [ref].\n\n"
            "[ref]: <se&#x63;%72et.md> \"Kept title\"\n"
        )),
    )
    code, result = atlas_json("recall", "run", "Decodeneedle", "--root", str(root), "--engine", "bm25")
    assert code == 0, result
    snippet = result["hits"][0]["snippet"]
    assert "[inline]([redacted]) [escaped]([redacted])" in snippet, snippet
    assert '[ref]: <[redacted]> "Kept title"' in snippet, snippet


def test_compile_migration_scan_skips_nested_excluded_member(tmp_path: Path):
    root = make_store(tmp_path)
    other = make_store(tmp_path, name="other", atlas_id=OTHER_ID)
    write_mesh(root, other)
    write(
        root,
        "templates/private/hidden-source.md",
        page("Private fixture", body=f"atlas://{OTHER_ID}/notes/hidden-target.md\n"),
    )
    write(
        root,
        "notes/alpha.md",
        page("Alpha", body=f"atlas://{OTHER_ID}/notes/public-missing.md\n"),
    )
    code, result = atlas_json("compile", "--dry-run", "--migration-check", "--root", str(root))
    assert code != 0, result
    output = json.dumps(result)
    assert "JDEX-LINK-UNRESOLVED" in output and "public-missing.md" in output, result
    assert "hidden-source.md" not in output and "hidden-target.md" not in output, result


def test_mv_encodes_generated_index_destination(tmp_path: Path):
    root = make_store(tmp_path)
    destination = "new-folder/cost&amp;tax.md"
    code, result = atlas_json("mv", "notes/alpha.md", destination, "--root", str(root))
    assert code == 0, result
    assert (root / destination).is_file()
    index = (root / "new-folder/index.md").read_text(encoding="utf-8")
    assert r"(cost\&amp;tax.md)" in index, index
    code, result = atlas_json("compile", "--dry-run", "--root", str(root))
    assert code == 0, result


def test_compile_and_mv_ignore_link_syntax_in_titles(tmp_path: Path):
    root = make_store(tmp_path)
    write(root, "notes/existing.md", page("Existing"))
    link = '[doc](existing.md "example ](missing.md)")'
    consumer = write(root, "notes/alpha.md", page("Alpha", body=(
        "This concept has enough prose to stand on its own before the example link.\n\n" + link + "\n"
    )))
    code, result = atlas_json("compile", "--dry-run", "--root", str(root))
    assert code == 0, result

    write(root, "notes/missing.md", page("Move target"))
    commit_all(root, "link title fixtures")
    code, result = atlas_json("mv", "notes/missing.md", "notes/renamed.md", "--root", str(root))
    assert code == 0, result
    assert (root / "notes/renamed.md").is_file()
    assert link in consumer.read_text(encoding="utf-8")


if __name__ == "__main__":
    def run_case(fn):
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r10-") as directory:
            fn(Path(directory))

    suite = unittest.TestSuite(
        unittest.FunctionTestCase(lambda fn=fn: run_case(fn), description=name)
        for name, fn in sorted(globals().copy().items())
        if name.startswith("test_") and callable(fn)
    )
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

"""Focused regressions for the ninth PR 84 review pass."""

import contextlib
import io
import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.commands import ingest
from atlas_cli.commands.validate import _check_internal_links
from atlas_cli.core import frontmatter, xref
from v015_testlib import atlas_json, commit_all, make_store, page, synthetic_host, write
from ws1_evidence_testlib import configure_admission


def _ingest_options(source_uri: str | None) -> dict:
    return {
        "folder": "notes",
        "slug": "denied",
        "date": "2026-12-20",
        "title": None,
        "origin": None,
        "description": None,
        "sensitivity": "internal",
        "media_type": None,
        "source_uri": source_uri,
        "bundle": None,
        "lfs_objects": None,
        "admission_cmd": "unused",
        "policy": "policy",
        "signing_key": "signing",
        "public_key": "public",
        "audit_log": "audit",
        "quota_approvals": None,
        "policy_version": None,
        "approval_ref": None,
        "allowed_signers": None,
        "link": None,
        "no_commit": True,
    }


def test_admission_rejections_never_echo_external_secrets(tmp_path: Path):
    configure_admission()
    cases = (
        (
            f"https://user:URI_SECRET_SYNTHETIC@example.invalid/doc?token=URI_SECRET_SYNTHETIC",
            "ADM-INTERNAL-SYNTHETIC",
            "URI_SECRET_SYNTHETIC",
        ),
        (None, "ADM-POLICY-UNKNOWN", "CONTENT_SECRET_SYNTHETIC"),
    )
    real_run = subprocess.run

    for index, (source_uri, diagnostic, secret) in enumerate(cases):
        root = make_store(tmp_path / f"case-{index}", raw=True)
        source = write(tmp_path, f"source-{index}.txt", f"source has {secret}\n")
        echoed = source_uri or source.read_text(encoding="utf-8")

        def reject(args, **kwargs):
            if args and args[0] == "synthetic-admit":
                return subprocess.CompletedProcess(
                    args,
                    4,
                    stdout=json.dumps(
                        {"verdict": "DENY", "code": diagnostic, "message": echoed}
                    ),
                    stderr=f"rejected {echoed}",
                )
            return real_run(args, **kwargs)

        for as_json in (True, False):
            stdout, stderr = io.StringIO(), io.StringIO()
            with (
                patch.object(ingest, "admission_command", return_value=["synthetic-admit"]),
                patch.object(ingest.subprocess, "run", side_effect=reject),
                contextlib.redirect_stdout(stdout),
                contextlib.redirect_stderr(stderr),
            ):
                with synthetic_host():
                    code = ingest.run(
                        str(source),
                        str(root),
                        as_json=as_json,
                        **_ingest_options(source_uri),
                    )
            output = stdout.getvalue() + stderr.getvalue()
            assert code == 4, output
            assert secret not in output, output
            assert echoed not in output, output
            if as_json:
                result = json.loads(stdout.getvalue())
                assert result["error"] == "admission denied", result
                assert result["code"] == (
                    "ADM-INTERNAL" if diagnostic == "ADM-INTERNAL-SYNTHETIC" else diagnostic
                ), result
            else:
                assert "admission denied" in output, output


def test_compile_decodes_commonmark_character_references_once(tmp_path: Path):
    root = make_store(tmp_path)
    for name in ("café.md", "cost&tax.md", "cost&amp;tax.md"):
        write(root, f"notes/{name}", page("Reference target"))
    body = (
        "[named]: caf&eacute;.md\n"
        "[decimal]: &#99;ost&amp;tax.md\n"
        "[hex]: &#x63;ost&amp;tax.md\n"
        r"[literal]: cost\&amp;tax.md" "\n"
    )
    write(root, "notes/alpha.md", page("Alpha", body=body))
    code, result = atlas_json("compile", "--dry-run", "--root", str(root))
    assert code == 0, result


def test_mv_and_compile_roundtrip_inline_parentheses_and_entities(tmp_path: Path):
    root = make_store(tmp_path)
    write(root, "notes/source(2025).md", page("Report"))
    write(root, "notes/cost&tax.md", page("Cost"))
    consumer = write(
        root,
        "notes/consumer.md",
        page(
            "Consumer",
            body=(
                "A report and cost reference.\n\n"
                "[Report](source(2025).md)\n\n"
                "[cost-named]: cost&amp;tax.md\n"
                "[cost-decimal]: &#99;ost&amp;tax.md\n"
                "[cost-hex]: &#x63;ost&amp;tax.md\n"
                r"[cost-escaped]: cost\&tax.md" "\n"
            ),
        ),
    )
    commit_all(root, "inline link fixtures")
    code, result = atlas_json(
        "mv", "notes/source(2025).md", "notes/report(2026).md", "--root", str(root)
    )
    assert code == 0, result
    assert (root / "notes/report(2026).md").is_file()
    code, result = atlas_json(
        "mv", "notes/cost&tax.md", "notes/cost&price.md", "--root", str(root)
    )
    assert code == 0, result
    rewritten = consumer.read_text(encoding="utf-8")
    assert r"[Report](report\(2026\).md)" in rewritten, rewritten
    assert rewritten.count(r"cost\&price.md") == 4, rewritten
    code, result = atlas_json("compile", "--dry-run", "--root", str(root))
    assert code == 0, result

    assert _check_internal_links(
        root,
        consumer,
        "[Balanced](report(2026).md) and [escaped](report\\(2026\\).md)",
    ) == []
    issues = _check_internal_links(root, consumer, "[Broken](missing(2026).md)")
    assert [(issue["id"], issue["msg"]) for issue in issues] == [
        ("internal_links", "broken link: missing(2026).md")
    ]


def test_recall_excludes_aliases_of_nested_excluded_mesh_members(tmp_path: Path):
    root = make_store(tmp_path)
    project = root.parent
    private_root = root / "templates/private"
    private_page = write(
        root,
        "templates/private/secret.md",
        page("PRIVATE_MESH_CANARY", body="PRIVATE_MESH_CANARY hidden content"),
    )
    alias = write(
        root,
        "notes/ordinary-alias.md",
        page("Ordinary alias", body="PRIVATE_MESH_CANARY copied through a hard link"),
    )
    alias.unlink()
    alias.hardlink_to(private_page)
    write(
        project,
        "atlas-mesh.json",
        json.dumps(
            {
                "version": 1,
                "stores": [
                    {"id": "example.org/test-owner/test-store", "path": root.name},
                    {
                        "id": "example.org/test-owner/private",
                        "path": f"{root.name}/templates/private",
                        "mesh_member": False,
                    },
                ],
            }
        ),
    )

    real_read_header = frontmatter.read_header
    headers_read: list[Path] = []

    def track_header(path, *args, **kwargs):
        headers_read.append(Path(path))
        return real_read_header(path, *args, **kwargs)

    captures = xref.RawCaptures(lambda: [root])
    with patch.object(frontmatter, "read_header", side_effect=track_header):
        assert captures.aliased_by(alias.stat())
    assert not any(path.is_relative_to(private_root) for path in headers_read), headers_read

    code, result = atlas_json(
        "recall", "run", "PRIVATE_MESH_CANARY", "--root", str(root), "--engine", "grep"
    )
    assert code == 0, result
    assert result.get("hits") == [], result
    assert "PRIVATE_MESH_CANARY" not in json.dumps(result.get("hits", [])), result


if __name__ == "__main__":
    def run_case(fn):
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r9-") as directory:
            fn(Path(directory))

    suite = unittest.TestSuite(
        unittest.FunctionTestCase(lambda fn=fn: run_case(fn), description=name)
        for name, fn in sorted(globals().copy().items())
        if name.startswith("test_") and callable(fn)
    )
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

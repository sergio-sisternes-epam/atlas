"""Focused regressions for the eighth PR 84 review pass."""

import json
import tempfile
import unittest
from pathlib import Path

from atlas_cli.commands import mv
from atlas_cli.commands.validate import _check_internal_links
from v015_testlib import MEMORY_BODY, atlas_json, make_store, page, write


def test_evidence_verify_rejects_hardlinked_deployment_and_signers(tmp_path: Path):
    root = make_store(tmp_path, raw=True)
    config_home = tmp_path / "config"
    signers = write(config_home, "atlas/allowed-signers", "synthetic signers fixture\n")
    config = write(
        config_home, "atlas/deployment.json", json.dumps({"admission_allowed_signers": str(signers)})
    )
    args = ("evidence", "verify", "--root", str(root))
    env = {"XDG_CONFIG_HOME": str(config_home)}

    code, result = atlas_json(*args, env=env)
    assert code == 0 and result["ok"], result

    for trust_input in (config, signers):
        alias = trust_input.with_suffix(".alias")
        alias.hardlink_to(trust_input)
        code, result = atlas_json(*args, env=env)
        assert code == 4 and not result["ok"], result
        assert [f["code"] for f in result["critical"]] == ["ADM-SIGNER-UNTRUSTED"], result
        alias.unlink()


def test_compile_decodes_reference_destination_escapes(tmp_path: Path):
    root = make_store(tmp_path)
    for name in ("report(2026).md", "cost $5 > 2026.md", r"notes\q.md"):
        write(root, f"notes/{name}", page("Reference target"))
    body = MEMORY_BODY + "\n" + (
        r'[report]: report\(2026\).md#summary "Annual report"' "\n"
        r"[cost]: <cost \$5 \> 2026.md>" "\n"
        r"[literal]: notes\q.md" "\n"
    )
    write(root, "notes/alpha.md", page("Alpha", body=body))
    args = ("compile", "--dry-run", "--root", str(root))
    code, result = atlas_json(*args)
    assert code == 0, result

    body += r"[missing]: not\-here\(2026\).md" "\n"
    write(root, "notes/alpha.md", page("Alpha", body=body))
    code, result = atlas_json(*args)
    assert code == 2, result
    assert [(f["id"], f["msg"]) for f in result["critical"]] == [
        ("internal_links", "broken link: not-here(2026).md")
    ], result


def test_move_rewrites_escaped_reference_destinations(tmp_path: Path):
    source = "notes/report(2026).md"
    dest = "notes/updated>report)2026.md"
    consumer = "notes/alpha.md"
    text = (
        r'[bare]: report\(2026\).md#summary "Bare title"' "\n"
        "[angle]:\n"
        r"  <report\(2026\).md#summary> 'Angle title'" "\n"
    )
    mapping = mv._mapper({source: dest}, source, dest)
    rewritten, count = mv._rewrite_text(text, consumer, consumer, mapping, {source, consumer})
    assert count == 2
    assert rewritten == (
        r'[bare]: updated\>report\)2026.md#summary "Bare title"' "\n"
        "[angle]:\n"
        r"  <updated\>report)2026.md#summary> 'Angle title'" "\n"
    )
    write(tmp_path, dest, page("Reference target"))
    assert _check_internal_links(tmp_path, tmp_path / consumer, rewritten) == []


if __name__ == "__main__":
    def run_case(fn):
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r8-") as directory:
            fn(Path(directory))

    suite = unittest.TestSuite(
        unittest.FunctionTestCase(lambda fn=fn: run_case(fn), description=name)
        for name, fn in sorted(globals().copy().items()) if name.startswith("test_") and callable(fn)
    )
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

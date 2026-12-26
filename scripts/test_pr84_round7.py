"""Focused regressions for the seventh PR 84 review pass."""

import contextlib
import io
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from atlas_cli.commands import ingest
from v015_testlib import (
    JDEX_CAP,
    NOW,
    REGISTRY_REL,
    atlas_json,
    commit_all,
    git,
    jdex_tree,
    make_store,
    page,
    status,
    synthetic_host,
    write,
)
from ws1_evidence_testlib import configure_admission

SECRET = "tok_SYNTHETIC_DO_NOT_LEAK"


def test_admission_timeout_never_echoes_command_arguments(tmp_path):
    configure_admission()
    root = make_store(tmp_path, raw=True)
    source = tmp_path / "source.bin"
    source.write_bytes(b"synthetic source\n")
    opts = {
        "folder": "notes", "slug": "timeout", "date": "2026-12-20",
        "title": None, "origin": None, "description": None, "sensitivity": "internal",
        "media_type": None, "source_uri": f"https://user:{SECRET}@example.invalid/doc?token={SECRET}",
        "bundle": None, "lfs_objects": None,
        "admission_cmd": "unused", "policy": "policy", "signing_key": "signing",
        "public_key": "public", "audit_log": "audit", "quota_approvals": None,
        "policy_version": None, "approval_ref": None, "allowed_signers": None,
        "link": None, "no_commit": True,
    }

    real_run = subprocess.run

    def timeout(args, **kw):
        if args and args[0] == "synthetic-admit":
            raise subprocess.TimeoutExpired(args, 300)
        return real_run(args, **kw)

    for as_json in (True, False):
        out, err = io.StringIO(), io.StringIO()
        with synthetic_host(), patch.object(ingest, "admission_command", return_value=["synthetic-admit"]), \
                patch.object(ingest.subprocess, "run", side_effect=timeout), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = ingest.run(str(source), str(root), as_json=as_json, **opts)
        assert code == 5, out.getvalue() + err.getvalue()
        text = out.getvalue() + err.getvalue()
        assert "admission command timed out" in text
        for leaked in (SECRET, "example.invalid", "--source-uri", "synthetic-admit", "--signing-key"):
            assert leaked not in text, text


def _open_store(tmp_path: Path) -> tuple[Path, str, str]:
    root = make_store(tmp_path, jdex=dict(JDEX_CAP))
    jdex_tree(root, closed=False)
    write(root, "10 Projects/10.12 Beta/old.md", page("Beta old"))
    commit_all(root, "open ids")
    return root, git(root, "rev-parse", "HEAD"), (root / REGISTRY_REL).read_text()


def _assert_untouched(root: Path, head: str, registry: str) -> None:
    assert (root / REGISTRY_REL).read_text() == registry
    assert git(root, "rev-parse", "HEAD") == head
    assert status(root) == ""


def test_close_commit_failure_restores_registry_and_allows_retry(tmp_path):
    root, head, registry = _open_store(tmp_path)
    hook = root / ".git/hooks/pre-commit"
    hook.parent.mkdir(parents=True, exist_ok=True)
    hook.write_text("#!/bin/sh\nexit 1\n")
    hook.chmod(0o755)
    code, data = atlas_json("jdex", "archive", "--close", "10.12", "--root", str(root), "--now", NOW)
    assert code == 3 and not data["ok"], data
    _assert_untouched(root, head, registry)
    hook.unlink()
    code, data = atlas_json("jdex", "archive", "--close", "10.12", "--root", str(root), "--now", NOW)
    assert code == 0 and data["commit"], data
    assert git(root, "show", "--name-only", "--format=", "HEAD") == REGISTRY_REL


def test_close_runs_staged_gate_and_restores_on_failure(tmp_path):
    root, head, registry = _open_store(tmp_path)
    missing = {"ATLAS_JDEX_CHECKER": str(tmp_path / "missing-checker.py")}
    for extra in ((), ("--no-commit",)):
        code, data = atlas_json("jdex", "archive", "--close", "10.12", *extra, "--root", str(root), "--now", NOW, env=missing)
        assert code == 4 and "compile --migration-check failed" in data["error"], data
        _assert_untouched(root, head, registry)
    # A blocking finding in the store (an unregistered ID folder) also fails the gate.
    write(root, "10 Projects/10.13 Rogue/note.md", page("Rogue"))
    commit_all(root, "unregistered id")
    head = git(root, "rev-parse", "HEAD")
    for extra in ((), ("--no-commit",)):
        code, data = atlas_json("jdex", "archive", "--close", "10.12", *extra, "--root", str(root), "--now", NOW)
        assert code == 4 and "compile --migration-check failed" in data["error"], data
        _assert_untouched(root, head, registry)


if __name__ == "__main__":
    def run_case(fn):
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r7-") as directory:
            fn(Path(directory))

    suite = unittest.TestSuite(
        unittest.FunctionTestCase(lambda fn=fn: run_case(fn), description=name)
        for name, fn in sorted(globals().copy().items()) if name.startswith("test_") and callable(fn)
    )
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

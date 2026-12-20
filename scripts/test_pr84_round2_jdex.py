#!/usr/bin/env python3
"""Regression tests for the second round of PR 84 JDex review fixes."""

from __future__ import annotations

import copy
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import yaml  # noqa: E402

from atlas_cli.core import compile_v015, xref  # noqa: E402
from atlas_cli.core.compile_v015 import link_findings  # noqa: E402
from atlas_cli.core.mesh_scope import node_id  # noqa: E402
from atlas_cli.core.schema_upgrade import LOCK_NAME  # noqa: E402
from test_jdex_capability import entry, policy_doc  # noqa: E402
from v015_testlib import (  # noqa: E402
    JDEX_CAP,
    NOW,
    REGISTRY_REL,
    STORE_ID,
    TmpCase,
    atlas_json,
    commit_all,
    contract,
    git,
    jdex_tree,
    make_store,
    page,
    registry_text,
    status,
    synthetic_capture,
    write,
)

OTHER_ID = "example.org/test-owner/other"


class FleetInventoryValidation(TmpCase):
    def compliance(self, inv: object) -> tuple[int, dict]:
        checkouts = self.tmp / "checkouts"
        if not checkouts.exists():
            make_store(checkouts, "store")
        inv_path = self.tmp / "inventory.yaml"
        inv_path.write_text(yaml.safe_dump(inv), encoding="utf-8")
        return atlas_json("jdex", "compliance", "--fleet", str(inv_path), "--checkouts", str(checkouts), "--now", NOW)

    def test_malformed_inventory_fails_closed(self) -> None:
        good = {k: v for k, v in policy_doc([entry()]).items() if k not in ("policy_version", "issued_at", "issuer")}
        for inv in ({}, [], {"stores": "nope"}, {**good, "stores": [*good["stores"], {"management_classification": "managed"}]}, {**good, "stores": [*good["stores"], "x"]}):
            with self.subTest(inv=inv):
                code, rep = self.compliance(inv)
                self.assertEqual(code, 3, rep)
                self.assertFalse(rep["ok"])
                self.assertIn("error", rep)


class ArchiveClosureLock(TmpCase):
    def test_closure_respects_writer_lock(self) -> None:
        root = make_store(self.tmp, jdex=dict(JDEX_CAP))
        jdex_tree(root, closed=False)
        commit_all(root, "open ids")
        head = git(root, "rev-parse", "HEAD")
        registry = (root / REGISTRY_REL).read_text()
        (root / LOCK_NAME).write_text("mv someone-else\n")
        code, data = atlas_json("jdex", "archive", "--close", "10.12", "--root", str(root), "--now", NOW)
        self.assertEqual(code, 5, data)
        self.assertIn("lock is busy", data["error"])
        self.assertEqual((root / REGISTRY_REL).read_text(), registry)
        self.assertEqual(git(root, "rev-parse", "HEAD"), head)
        self.assertEqual((root / LOCK_NAME).read_text(), "mv someone-else\n")
        (root / LOCK_NAME).unlink()
        code, data = atlas_json("jdex", "archive", "--close", "10.12", "--root", str(root), "--now", NOW)
        self.assertEqual(code, 0, data)
        self.assertFalse((root / LOCK_NAME).exists())
        self.assertEqual(status(root), "")


class PublishRetry(TmpCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp)
        commit_all(self.root, "legacy layout")
        draft = self.tmp / "draft-jdex.md"
        draft.write_text(registry_text(closed=False), encoding="utf-8")
        mapping = self.tmp / "mapping.jsonl"
        mapping.write_text(json.dumps({"src": "notes", "id": "10.11", "legacy": True}) + "\n")
        self.args = ("--jdex", str(draft), "--mapping", str(mapping), "--out", str(self.tmp / "plans"), "--now", NOW)

    def plan(self) -> tuple[int, dict]:
        return atlas_json("jdex", "migrate", "--dry-run", "--root", str(self.root), *self.args)

    def apply(self, plan_path: str) -> tuple[int, dict]:
        return atlas_json("jdex", "migrate", "--apply", plan_path, "--root", str(self.root), "--approved-by", "test-steward", "--staging", str(self.tmp / "staging"), "--now", NOW)

    def test_failed_push_restores_branch_and_retry_succeeds(self) -> None:
        _, plan = self.plan()
        code, applied = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, applied)
        base = git(self.root, "rev-parse", "HEAD")
        git(self.root, "remote", "add", "origin", str(self.tmp / "missing-remote.git"))
        code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root))
        self.assertEqual(code, 4, result)
        self.assertIn("push failed", result["error"])
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), base)
        self.assertEqual(status(self.root), "")
        remote = self.tmp / "remote.git"
        git(self.tmp, "init", "-q", "--bare", str(remote))
        git(self.root, "remote", "set-url", "origin", str(remote))
        code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root))
        self.assertEqual(code, 0, result)
        self.assertTrue(result["pushed"])
        self.assertEqual(git(self.root, "ls-remote", "origin", "refs/heads/atlas").split()[0], git(self.root, "rev-parse", "HEAD"))


class MigrationCheckUnavailableTarget(TmpCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp)
        ref = node_id(OTHER_ID, "notes/alpha.md")
        write(self.root, "moved/alpha.md", page("Moved", body=f"See {ref} for the dependency.\n"))
        write(self.root, "notes/stay.md", page("Stay", body=f"See {ref} for the dependency.\n"))
        write(self.root, ".atlas/redirects.yaml", yaml.safe_dump({"version": 1, "entries": [
            {"from": "old/alpha.md", "to": "moved/alpha.md", "moved_at": "2026-12-20", "reason": "renamed"},
        ]}))

    def test_unavailable_target_from_moved_page_is_unresolved(self) -> None:
        with patch.object(xref, "members", return_value=[]):
            findings = link_findings(self.root, {"atlas_id": STORE_ID}, migration_check=True)
            self.assertEqual(link_findings(self.root, {"atlas_id": STORE_ID}, migration_check=False), [])
        self.assertEqual([(f["code"], f["path"]) for f in findings], [("JDEX-LINK-UNRESOLVED", "moved/alpha.md")])

    def test_detached_checkout_uses_live_mesh_context(self) -> None:
        from atlas_cli.core.compile_v015 import mesh_context

        other = make_store(self.tmp, "other", atlas_id=OTHER_ID)
        live = self.tmp / "live"

        def members(root: Path) -> list:
            return [(OTHER_ID, other)] if Path(root) == live else []

        with patch.object(xref, "members", side_effect=members):
            self.assertEqual(len(link_findings(self.root, {"atlas_id": STORE_ID}, migration_check=True)), 1)
            with mesh_context(self.root, live):
                self.assertEqual(link_findings(self.root, {"atlas_id": STORE_ID}, migration_check=True), [])
            self.assertEqual(len(link_findings(self.root, {"atlas_id": STORE_ID}, migration_check=True)), 1)


class EffectiveCapabilityValidation(TmpCase):
    def test_overlay_capabilities_are_validated_before_raw_checks(self) -> None:
        root = make_store(self.tmp, raw=True)
        synthetic_capture(root, "notes", "cap", b"evidence line\n")
        core = contract(root)
        merged = copy.deepcopy(core)
        merged["capabilities"]["raw"]["inline_max_bytes"] = "abc"
        res = compile_v015.run(root, merged, core, "CONTRACT.json", now=None)
        self.assertTrue(any(f.get("id") == "schema_v2" and "inline_max_bytes" in f.get("msg", "") for f in res.critical), res.critical)
        self.assertNotIn("raw", res.extras)
        json.dumps(res.critical)


if __name__ == "__main__":
    unittest.main()

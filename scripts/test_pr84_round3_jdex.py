#!/usr/bin/env python3
"""Regression tests for the third round of PR 84 JDex review fixes."""

from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import yaml  # noqa: E402

from atlas_cli.core import jdex  # noqa: E402
from test_jdex_capability import entry, policy_doc  # noqa: E402
from v015_testlib import (  # noqa: E402
    JDEX_CAP,
    NOW,
    REGISTRY_REL,
    TmpCase,
    atlas_json,
    commit_all,
    git,
    make_store,
    migration_origin,
    page,
    registry_text,
    status,
    write,
)


class LegacyMappingMarksRegistry(TmpCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp)
        write(self.root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Misc](misc/index.md)\n")
        write(self.root, "notes/misc/index.md", "# Misc\n\n- [Old](old.md)\n")
        write(self.root, "notes/misc/old.md", page("Old misc"))
        commit_all(self.root, "legacy layout with an undated subfolder")
        migration_origin(self.root)
        self.draft = self.tmp / "draft-jdex.md"
        self.draft.write_text(registry_text(closed=False), encoding="utf-8")
        mapping = self.tmp / "mapping.jsonl"
        mapping.write_text(json.dumps({"src": "notes", "id": "10.11", "legacy": True}) + "\n")
        self.args = ("--jdex", str(self.draft), "--mapping", str(mapping), "--out", str(self.tmp / "plans"), "--now", NOW)

    def test_legacy_allocation_is_recorded_in_planned_registry_and_applied(self) -> None:
        code, plan = atlas_json("jdex", "migrate", "--dry-run", "--root", str(self.root), *self.args)
        self.assertEqual(code, 0, plan)
        planned = jdex.parse_registry_text(plan["jdex_registry"])
        self.assertTrue(planned.find("10.11").legacy)
        self.assertFalse(planned.find("10.12").legacy)
        self.assertNotEqual(plan["jdex_registry"], self.draft.read_text(encoding="utf-8"))
        code, applied = atlas_json(
            "jdex", "migrate", "--apply", plan["plan_path"], "--root", str(self.root), "--approved-by", "test-steward",
            "--staging", str(self.tmp / "staging"), "--now", NOW,
        )
        self.assertEqual(code, 0, applied)
        written = git(self.root, "show", f"{applied['branch']}:{REGISTRY_REL}")
        self.assertEqual(written.rstrip("\n"), plan["jdex_registry"].rstrip("\n"))
        self.assertTrue(jdex.parse_registry_text(written).find("10.11").legacy)
        self.assertEqual(status(self.root), "")


class FleetRowRequiredFields(TmpCase):
    def test_missing_checkout_row_without_classification_fails_closed(self) -> None:
        checkouts = self.tmp / "checkouts"
        checkouts.mkdir()
        inv = {k: v for k, v in policy_doc([]).items() if k not in ("policy_version", "issued_at", "issuer")}
        missing = entry(store_key="example.org/test-owner/absent")
        bad_class = entry(store_key="example.org/test-owner/absent2", management_classification="bogus")
        for row in ({k: v for k, v in missing.items() if k != "management_classification"}, bad_class):
            with self.subTest(row=row):
                inv["stores"] = [row]
                inv_path = self.tmp / "inventory.yaml"
                inv_path.write_text(yaml.safe_dump(inv), encoding="utf-8")
                code, rep = atlas_json("jdex", "compliance", "--fleet", str(inv_path), "--checkouts", str(checkouts), "--now", NOW)
                self.assertEqual(code, 3, rep)
                self.assertFalse(rep["ok"])
                self.assertEqual(rep["invalid_rows"], [0])
                self.assertNotIn("stores", rep)


def _two_system_registry() -> str:
    return (
        "---\ntype: document\ntitle: JDex\ncreated: 2026-12-01\n---\n\n# JDex\n\nSynthetic two-system registry.\n\n## Index\n\n```yaml\n"
        "jdex: 1\nstore: example.org/test-owner/store\ninbox_stale_days: 7\nsystems:\n"
        "  - sys: A01\n    name: Alpha\n    categories:\n"
        '      - ac: "00"\n        name: System\n        ids:\n          - id: "00.00"\n            name: JDex\n'
        '      - ac: "10"\n        name: Projects\n        ids:\n          - id: "10.11"\n            name: First\n'
        "  - sys: B02\n    name: Beta\n    categories:\n"
        '      - ac: "10"\n        name: Projects\n        ids:\n          - id: "10.11"\n            name: Second\n'
        "```\n"
    )


class ArchiveCloseScopedToSystem(TmpCase):
    def setUp(self) -> None:
        super().setUp()
        self.reg = "A01/00 System/00.00 JDex/jdex.md"
        self.root = make_store(self.tmp, jdex={**JDEX_CAP, "registry": self.reg})
        write(self.root, self.reg, _two_system_registry().replace(
            "Synthetic two-system registry.", "Synthetic two-system registry for deterministic archive closure tests."))
        # A compliant tree: whole-ID closure runs the staged compile gate.
        for folder in ("A01/10 Projects/10.11 First", "B02/10 Projects/10.11 Second"):
            write(self.root, f"{folder}/index.md", "# Index\n")
        write(self.root, "A01/00 System/00.00 JDex/index.md", "# JDex\n\n- [Registry](jdex.md)\n")
        commit_all(self.root, "two systems")

    def states(self) -> dict[str, str]:
        reg = jdex.parse_registry_text((self.root / self.reg).read_text(encoding="utf-8"))
        return {f"{i.sys}.{i.id}": i.status for i in reg.ids()}

    def test_close_qualified_id_only_touches_selected_system(self) -> None:
        code, data = atlas_json("jdex", "archive", "--close", "B02.10.11", "--root", str(self.root), "--now", NOW)
        self.assertEqual(code, 0, data)
        self.assertEqual(self.states(), {"A01.00.00": "open", "A01.10.11": "open", "B02.10.11": "closed"})

    def test_ambiguous_bare_id_is_rejected_without_writing(self) -> None:
        before = (self.root / self.reg).read_text(encoding="utf-8")
        head = git(self.root, "rev-parse", "HEAD")
        code, data = atlas_json("jdex", "archive", "--close", "10.11", "--root", str(self.root), "--now", NOW)
        self.assertEqual(code, 3, data)
        self.assertFalse(data["ok"])
        self.assertEqual((self.root / self.reg).read_text(encoding="utf-8"), before)
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), head)


if __name__ == "__main__":
    unittest.main()

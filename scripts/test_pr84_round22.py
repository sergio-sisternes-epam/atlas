"""Focused regression for the twenty-second PR 84 implementation pass."""

import tempfile
import unittest
from pathlib import Path

from atlas_cli.core.schema_upgrade import UpgradeError, apply as apply_upgrade, preview
from v015_testlib import contract, make_store, set_contract


class Round22(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory(prefix="atlas-pr84-r22-"))
        self.base = Path(temp).resolve()

    def test_empty_capabilities_are_preserved_by_upgrade(self):
        root = make_store(self.base, "empty")
        expected = contract(root)["capabilities"]

        self.assertEqual(expected, {})
        self.assertTrue(preview(root)["ok"])
        self.assertTrue(apply_upgrade(root)["ok"])
        self.assertEqual(contract(root)["capabilities"], expected)
        self.assertEqual(contract(root)["schema_version"], "2.0")

    def test_raw_and_jdex_settings_are_preserved_by_upgrade(self):
        root = make_store(self.base, "raw-jdex")
        schema = contract(root)
        expected = {
            "raw": {
                "enabled": True,
                "security_domain": "test-domain",
                "activated_at": "2026-12-01",
                "inline_max_bytes": 8192,
                "frontmatter_max_bytes": 2048,
                "approval_threshold_bytes": 1048576,
            },
            "jdex": {
                "enabled": True,
                "profile": "0.1.1",
                "registry": "notes/jdex.md",
                "inbox_stale_days": 12,
                "redirects": ".atlas/redirects.yaml",
            },
        }
        schema["capabilities"] = expected
        set_contract(root, schema)

        self.assertTrue(preview(root)["ok"])
        self.assertTrue(apply_upgrade(root)["ok"])
        self.assertEqual(contract(root)["capabilities"], expected)

    def test_malformed_capabilities_block_upgrade_without_writes(self):
        cases = (
            ("non-object", None, "0.14.0"),
            ("unknown-capability", {"unknown": {}}, "0.14.0"),
            ("wrong-type", {"raw": {"enabled": "yes"}}, "0.14.0"),
            ("out-of-range", {"raw": {"inline_max_bytes": 262145}}, "0.14.0"),
            ("wrong-release-stamp", {}, "0.13.0"),
        )
        for name, capabilities, release in cases:
            with self.subTest(case=name):
                root = make_store(self.base, name)
                schema = contract(root)
                schema["capabilities"] = capabilities
                schema["atlas_release"] = release
                set_contract(root, schema)
                contract_path = root / "CONTRACT.json"
                original = contract_path.read_bytes()

                result = preview(root)
                self.assertFalse(result["ok"])
                if name == "wrong-release-stamp":
                    self.assertTrue(any("stamp_shape:" in error for error in result["target_errors"]))
                with self.assertRaises(UpgradeError):
                    apply_upgrade(root)

                self.assertEqual(contract_path.read_bytes(), original)
                self.assertFalse((root / "schema.d" / "atlas-compat-v1.json").exists())

    def test_unknown_root_key_still_blocks_upgrade_without_writes(self):
        root = make_store(self.base, "unknown-root")
        schema = contract(root)
        schema["genuinely_unknown_round22"] = True
        set_contract(root, schema)
        contract_path = root / "CONTRACT.json"
        original = contract_path.read_bytes()

        result = preview(root)
        self.assertFalse(result["ok"])
        self.assertEqual(result["unknown_keys"], ["genuinely_unknown_round22"])
        with self.assertRaises(UpgradeError):
            apply_upgrade(root)

        self.assertEqual(contract_path.read_bytes(), original)
        self.assertFalse((root / "schema.d" / "atlas-compat-v1.json").exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)

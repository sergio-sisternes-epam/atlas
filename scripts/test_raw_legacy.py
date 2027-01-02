#!/usr/bin/env python3
"""Legacy ``*.raw.md`` pages (stores that predate the reserved suffix) are ordinary pages.

Synthetic stores only. The cut-off is Git ancestry (first commit enabling raw
capture), never dates; real evidence and anything that cannot be proven
pre-capture stays protected.
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from v015_testlib import (  # noqa: E402
    ENV,
    RAW_ATTRS,
    TmpCase,
    atlas_json,
    commit_all,
    contract,
    derived_page,
    git,
    make_store,
    page,
    set_contract,
    synthetic_capture,
    write,
)

LEGACY = "notes/old.raw.md"
INDEX = "# Notes\n\n- [Alpha](alpha.md)\n- [Old](old.raw.md)\n"


def codes(data: dict, bucket: str = "critical") -> list[str]:
    return [f.get("code") or f.get("id") for f in data.get(bucket) or []]


def legacy_paths(data: dict) -> list[str]:
    return [f["path"] for f in data.get("warnings") or [] if f.get("code") == "RAW-LEGACY-PAGE"]


def enable_raw(root: Path) -> None:
    c = contract(root)
    c["atlas_release"] = "0.14.0"
    c["capabilities"] = {"raw": {"enabled": True, "security_domain": "test-domain", "activated_at": "2026-12-01"}}
    set_contract(root, c)
    write(root, ".gitattributes", RAW_ATTRS)


class LegacyCase(TmpCase):
    def compile(self, root: Path) -> tuple[int, dict]:
        return atlas_json("compile", "--root", str(root))

    def legacy_store(self) -> Path:
        root = make_store(self.tmp, capabilities=False)
        write(root, LEGACY, page("Old memory"))
        write(root, "notes/index.md", INDEX)
        commit_all(root, "pre-v0.15 page named .raw.md")
        return root

    def assert_clean(self, data: dict) -> None:
        self.assertEqual(data["critical"], [])


class LegacyPages(LegacyCase):
    def test_raw_capture_off_reports_legacy_finding(self) -> None:
        root = self.legacy_store()
        code, data = self.compile(root)
        self.assertEqual(code, 0, data["critical"])
        self.assert_clean(data)
        self.assertEqual(legacy_paths(data), [LEGACY])

    def test_still_legacy_after_raw_enabled_in_later_commit(self) -> None:
        root = self.legacy_store()
        enable_raw(root)
        commit_all(root, "enable raw")
        code, data = self.compile(root)
        self.assertEqual(code, 0, data["critical"])
        self.assertEqual(legacy_paths(data), [LEGACY])

    def test_still_legacy_after_raw_disabled_again(self) -> None:
        root = self.legacy_store()
        enable_raw(root)
        commit_all(root, "enable raw")
        c = contract(root)
        c["capabilities"]["raw"]["enabled"] = False
        set_contract(root, c)
        commit_all(root, "disable raw")
        code, data = self.compile(root)
        self.assertEqual(code, 0, data["critical"])
        self.assertEqual(legacy_paths(data), [LEGACY])

    def test_rename_after_cutoff_is_not_raw_mutated(self) -> None:
        root = self.legacy_store()
        enable_raw(root)
        commit_all(root, "enable raw")
        git(root, "mv", LEGACY, "notes/old.memory.md")
        write(root, "notes/index.md", INDEX.replace("old.raw.md", "old.memory.md"))
        commit_all(root, "rename legacy page")
        code, data = self.compile(root)
        self.assertEqual(code, 0, data["critical"])
        self.assertNotIn("RAW-MUTATED", codes(data))
        self.assertEqual(legacy_paths(data), [])

    def test_staged_rename_and_delete_are_not_raw_mutated(self) -> None:
        root = self.legacy_store()
        enable_raw(root)
        commit_all(root, "enable raw")
        git(root, "mv", LEGACY, "notes/old.memory.md")
        write(root, "notes/index.md", INDEX.replace("old.raw.md", "old.memory.md"))
        code, data = self.compile(root)
        self.assertNotIn("RAW-MUTATED", codes(data), data["critical"])

    def test_history_mutations_of_legacy_page_clear(self) -> None:
        root = self.legacy_store()
        write(root, LEGACY, page("Old memory", body="Edited before raw capture existed in this store.\n"))
        commit_all(root, "edit legacy before cutoff")
        enable_raw(root)
        commit_all(root, "enable raw")
        write(root, LEGACY, page("Old memory", body="Edited after the cut-off, still an ordinary page.\n"))
        commit_all(root, "edit legacy after cutoff")
        git(root, "mv", LEGACY, "notes/old.memory.md")
        write(root, "notes/index.md", INDEX.replace("old.raw.md", "old.memory.md"))
        commit_all(root, "rename")
        code, data = self.compile(root)
        self.assertEqual(code, 0, data["critical"])
        self.assertNotIn("RAW-MUTATED", codes(data))

    def test_relates_to_legacy_page_is_an_ordinary_reference(self) -> None:
        root = self.legacy_store()
        enable_raw(root)
        write(root, "notes/ref.md", page("Ref", "relates_to:\n  - path: notes/old.raw.md\n    role: related\n"))
        write(root, "notes/index.md", INDEX + "- [Ref](ref.md)\n")
        commit_all(root, "reference legacy page")
        code, data = self.compile(root)
        self.assertEqual(code, 0, data["critical"])
        self.assertNotIn("SELECTOR-INVALID", codes(data))


    def test_derived_from_legacy_page_has_no_selector_requirement(self) -> None:
        root = self.legacy_store()
        write(root, "notes/ref.md", page("Ref", "relates_to:\n  - path: notes/old.raw.md\n    role: derived_from\n"))
        write(root, "notes/index.md", INDEX + "- [Ref](ref.md)\n")
        commit_all(root, "derived_from a legacy page")
        code, data = self.compile(root)
        self.assertEqual(code, 0, data["critical"])
        self.assertNotIn("SELECTOR-INVALID", codes(data))
        enable_raw(root)
        commit_all(root, "enable raw")
        code, data = self.compile(root)
        self.assertEqual(code, 0, data["critical"])
        self.assertNotIn("SELECTOR-INVALID", codes(data))


class RealEvidenceStaysProtected(LegacyCase):
    def raw_store(self) -> tuple[Path, dict]:
        root = make_store(self.tmp, raw=True)
        rels = synthetic_capture(root, "notes", "cap", b"immutable\n")
        derived_page(root, "notes/derived.md", rels["envelope"], rels["content_hash"])
        write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
        commit_all(root, "cap")
        return root, rels

    def test_modified_admitted_raw_file_is_mutated(self) -> None:
        root = self.legacy_store()
        enable_raw(root)
        rels = synthetic_capture(root, "notes", "cap", b"immutable\n")
        derived_page(root, "notes/derived.md", rels["envelope"], rels["content_hash"])
        write(root, "notes/index.md", INDEX + "- [Derived](derived.md)\n")
        commit_all(root, "enable raw and capture")
        env = root / rels["envelope"]
        env.write_bytes(env.read_bytes() + b"tampered\n")
        commit_all(root, "tamper")
        code, data = self.compile(root)
        mutated = [f["path"] for f in data["critical"] if f.get("code") == "RAW-MUTATED"]
        self.assertEqual(mutated, [rels["envelope"]])
        self.assertEqual(legacy_paths(data), [LEGACY])

    def test_backdated_real_raw_file_is_not_exempt(self) -> None:
        root = make_store(self.tmp, raw=True)
        rels = synthetic_capture(root, "notes", "cap", b"immutable\n")
        derived_page(root, "notes/derived.md", rels["envelope"], rels["content_hash"])
        write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
        with patch.dict(ENV, {"GIT_AUTHOR_DATE": "2000-01-01T00:00:00Z", "GIT_COMMITTER_DATE": "2000-01-01T00:00:00Z"}):
            commit_all(root, "backdated capture")
        env = root / rels["envelope"]
        env.write_bytes(env.read_bytes() + b"tampered\n")
        commit_all(root, "tamper")
        code, data = self.compile(root)
        self.assertIn("RAW-MUTATED", codes(data))
        self.assertEqual(legacy_paths(data), [])

    def test_raw_md_added_after_cutoff_is_not_legacy(self) -> None:
        root = self.legacy_store()
        enable_raw(root)
        commit_all(root, "enable raw")
        write(root, "notes/late.raw.md", page("Late"))
        commit_all(root, "late raw.md without receipt")
        code, data = self.compile(root)
        self.assertEqual(legacy_paths(data), [LEGACY])
        self.assertTrue([f for f in data["critical"] if f.get("path") == "notes/late.raw.md"], data["critical"])

    def test_reused_legacy_path_is_not_legacy(self) -> None:
        root = self.legacy_store()
        enable_raw(root)
        commit_all(root, "enable raw")
        git(root, "rm", "-q", LEGACY)
        commit_all(root, "delete legacy page")
        write(root, LEGACY, page("Reused"))
        commit_all(root, "reuse the path after the cut-off")
        code, data = self.compile(root)
        self.assertEqual(legacy_paths(data), [])
        self.assertTrue([f for f in data["critical"] if f.get("path") == LEGACY], data["critical"])

    def test_typed_raw_or_receipt_named_file_is_never_legacy(self) -> None:
        root = self.legacy_store()
        write(root, LEGACY, page("Old memory", type_="raw"))
        commit_all(root, "typed raw")
        code, data = self.compile(root)
        self.assertEqual(legacy_paths(data), [])
        self.assertTrue([f for f in data["critical"] if f.get("path") == LEGACY], data["critical"])

    def test_receipt_named_file_is_never_legacy(self) -> None:
        root = self.legacy_store()
        enable_raw(root)
        rels = synthetic_capture(root, "notes", "cap", b"x\n", extra_receipt={"artifact_path": LEGACY})
        commit_all(root, "receipt naming a legacy-looking path")
        code, data = self.compile(root)
        self.assertEqual(legacy_paths(data), [])
        del rels

    def test_shallow_history_fails_closed(self) -> None:
        root = self.legacy_store()
        clone = self.tmp / "shallow"
        git(self.tmp, "clone", "-q", "--depth", "1", f"file://{root}", str(clone))
        code, data = self.compile(clone)
        self.assertEqual(legacy_paths(data), [])
        self.assertTrue([f for f in data["critical"] if f.get("path") == LEGACY], data["critical"])

    def test_cutoff_in_merged_side_branch_is_first_parent_merge(self) -> None:
        root = self.legacy_store()
        git(root, "checkout", "-q", "-b", "side")
        enable_raw(root)
        rels = synthetic_capture(root, "notes", "cap", b"immutable\n")
        commit_all(root, "side enables raw and captures")
        git(root, "checkout", "-q", "atlas" if git(root, "branch", "--list", "atlas") else "main")
        git(root, "merge", "-q", "--no-ff", "-m", "merge side", "side")
        env = root / rels["envelope"]
        env.write_bytes(env.read_bytes() + b"tampered\n")
        commit_all(root, "tamper")
        code, data = self.compile(root)
        self.assertIn("RAW-MUTATED", codes(data))
        self.assertEqual(legacy_paths(data), [LEGACY])


if __name__ == "__main__":
    unittest.main()

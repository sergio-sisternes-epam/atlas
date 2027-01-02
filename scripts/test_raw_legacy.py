#!/usr/bin/env python3
"""Legacy ``*.raw.md`` pages (stores that predate the reserved suffix) are ordinary pages.

Synthetic stores only. The cut-off is Git ancestry (first commit enabling raw
capture), never dates; real evidence and anything that cannot be proven
pre-capture stays protected.
"""

from __future__ import annotations

import os
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atlas_cli.core import legacy_raw  # noqa: E402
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

    def legacy_store(self, base: Path | None = None) -> Path:
        root = make_store(base or self.tmp, capabilities=False)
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


class ClassificationAndPathSafety(LegacyCase):
    def test_supported_raw_header_spellings_are_not_legacy(self) -> None:
        headers = {
            "crlf": "---\r\ntype: raw\r\ntitle: T\r\n---\r\nbody\r\n",
            "flow": "---\n{type: raw, title: T}\n---\nbody\n",
            "block": "---\ntype: |\n  raw\ntitle: T\n---\nbody\n",
            "unterminated": "---\ntype: memory\n",
        }
        for label, text in headers.items():
            with self.subTest(label):
                base = self.tmp / label
                base.mkdir()
                root = self.legacy_store(base)
                write(root, LEGACY, text.encode())
                commit_all(root, label)
                self.assertNotIn(LEGACY, legacy_raw.legacy_pages(root))
                self.assertNotIn(LEGACY, legacy_raw.analyse(root).exempt_paths)

    def test_ordinary_header_and_deleted_page_stay_exempt(self) -> None:
        root = self.legacy_store()
        self.assertEqual(legacy_raw.legacy_pages(root), {LEGACY})
        git(root, "rm", "-q", LEGACY)
        commit_all(root, "delete")
        self.assertIn(LEGACY, legacy_raw.analyse(root).exempt_paths)

    def test_symlinked_candidate_is_not_read_or_exempt(self) -> None:
        root = self.legacy_store()
        outside = self.tmp / "outside.md"
        outside.write_text(page("Outside"))
        (root / LEGACY).unlink()
        (root / LEGACY).symlink_to(outside)
        with patch("atlas_cli.core.frontmatter.read_header", side_effect=AssertionError("read through symlink")):
            analysis = legacy_raw.analyse(root)
        self.assertNotIn(LEGACY, analysis.pages)
        self.assertNotIn(LEGACY, analysis.exempt_paths)

    def test_symlinked_parent_is_not_read_or_exempt(self) -> None:
        root = self.legacy_store()
        outside = self.tmp / "outside-dir"
        outside.mkdir()
        write(outside, "old.raw.md", page("Outside"))
        for child in (root / "notes").iterdir():
            child.unlink()
        (root / "notes").rmdir()
        (root / "notes").symlink_to(outside)
        with patch("atlas_cli.core.frontmatter.read_header", side_effect=AssertionError("read through symlink")):
            analysis = legacy_raw.analyse(root)
        self.assertNotIn(LEGACY, analysis.pages)
        self.assertNotIn(LEGACY, analysis.exempt_paths)

    def test_symlinked_atlas_dir_is_not_traversed(self) -> None:
        root = self.legacy_store()
        outside = self.tmp / "outside-atlas"
        write(outside, "receipts/x.receipt.json", '{"artifact_path": "notes/old.raw.md"}')
        atlas_dir = root / ".atlas"
        if atlas_dir.exists():
            import shutil

            shutil.rmtree(atlas_dir)
        atlas_dir.symlink_to(outside)
        self.assertEqual(legacy_raw._receipt_files(root), [])
        self.assertEqual(legacy_raw._receipt_named(root), set())

    def test_excluded_member_pages_are_not_opened(self) -> None:
        root = self.legacy_store()
        write(root, "member/notes/old.raw.md", page("Member"))
        commit_all(root, "member page")
        member = root / "member"
        calls: list[str] = []
        real = legacy_raw.typed_raw

        def spy(path: Path, version: str = "1.0") -> bool:
            calls.append(os.fspath(path))
            return real(path, version)

        with patch.object(legacy_raw, "typed_raw", spy):
            pages = legacy_raw.legacy_pages(root, [member])
        self.assertEqual(pages, {LEGACY})
        self.assertFalse([c for c in calls if "/member/" in c], calls)
        self.assertIn("member/notes/old.raw.md", legacy_raw.legacy_pages(root))

    def excluded_member_store(self) -> Path:
        import json

        root = self.legacy_store()
        write(root, "member/notes/old.raw.md", page("Member"))
        write(
            root,
            "atlas-mesh.json",
            json.dumps({"version": 1, "stores": [{"id": "example.org/test-owner/member", "path": "member", "mesh_member": False}]}),
        )
        commit_all(root, "excluded member")
        return root

    def spy_typed_raw(self):
        calls: list[str] = []
        real = legacy_raw.typed_raw

        def spy(path: Path, version: str = "1.0") -> bool:
            calls.append(os.fspath(path))
            return real(path, version)

        return calls, patch.object(legacy_raw, "typed_raw", spy)

    def test_page_lookups_derive_mesh_exclusions(self) -> None:
        from atlas_cli.core.paths import raw_alias

        root = self.excluded_member_store()
        calls, spy = self.spy_typed_raw()
        with spy:
            self.assertEqual(legacy_raw.legacy_rel(root, root / LEGACY), LEGACY)
            self.assertFalse(raw_alias(root, root / LEGACY))
            self.assertTrue(legacy_raw.is_legacy(root, LEGACY))
            self.assertFalse(legacy_raw.is_legacy(root, "member/notes/old.raw.md"))
            self.assertEqual(legacy_raw.legacy_pages(root), {LEGACY})
        self.assertFalse([c for c in calls if "/member/" in c], calls)

    def test_explicit_mapping_overrides_derived_exclusions(self) -> None:
        root = self.excluded_member_store()
        self.assertIn("member/notes/old.raw.md", legacy_raw.legacy_pages(root, []))

    def test_failed_exclusion_discovery_reads_nothing_and_exempts_nothing(self) -> None:
        from atlas_cli.core import xref

        root = self.excluded_member_store()
        calls, spy = self.spy_typed_raw()
        with spy, patch.object(xref, "_mesh_roots", side_effect=xref.IncompleteScan("boom")):
            self.assertEqual(legacy_raw.legacy_pages(root), frozenset())
            self.assertIsNone(legacy_raw.legacy_rel(root, root / LEGACY))
        self.assertEqual(calls, [])

    def test_focused_subfolder_walk_keeps_legacy_pages_with_store_root(self) -> None:
        from atlas_cli.core.paths import iter_concept_md

        root = self.legacy_store()
        folder = root / "notes"
        # A subfolder is itself a valid embedded store: its history is scoped to the folder.
        self.assertIn(folder / "old.raw.md", list(iter_concept_md(folder)))
        self.assertIn(folder / "old.raw.md", list(iter_concept_md(folder, store=root)))


class GraftsEmbeddedAndDeleted(LegacyCase):
    def graft_store(self) -> tuple[Path, str]:
        root = self.legacy_store()
        enable_raw(root)
        commit_all(root, "enable raw")
        c = contract(root)
        c["capabilities"]["raw"]["enabled"] = False
        set_contract(root, c)
        write(root, "notes/new.raw.md", page("New memory"))
        head = commit_all(root, "disable raw and add a post-cut-off page")
        self.assertEqual(legacy_raw.legacy_pages(root), {LEGACY})
        return root, head

    def test_info_grafts_cannot_erase_the_cutoff(self) -> None:
        root, head = self.graft_store()
        first = git(root, "rev-list", "--max-parents=0", "HEAD")
        write(root, ".git/info/grafts", f"{head} {first}\n")
        self.assertEqual(len(git(root, "rev-list", "--first-parent", "HEAD").split()), 2)
        legacy_raw._SCANS.clear()
        self.assertEqual(legacy_raw.legacy_pages(root), {LEGACY})
        self.assertNotIn("notes/new.raw.md", legacy_raw.analyse(root).exempt_paths)

    def test_inherited_graft_file_cannot_erase_the_cutoff(self) -> None:
        root, head = self.graft_store()
        first = git(root, "rev-list", "--max-parents=0", "HEAD")
        graft = write(self.tmp, "grafts", f"{head} {first}\n")
        legacy_raw._SCANS.clear()
        with patch.dict(os.environ, {"GIT_GRAFT_FILE": str(graft)}):
            self.assertEqual(legacy_raw.legacy_pages(root), {LEGACY})

    def test_embedded_store_keeps_legacy_exemptions_store_relative(self) -> None:
        import shutil

        project = self.tmp / "project"
        project.mkdir()
        git(project, "init", "-q", "-b", "main")
        write(project, "README.md", "# Project\n")
        store = make_store(project, "docs", capabilities=False, commit=False)
        shutil.rmtree(store / ".git")
        write(store, LEGACY, page("Old memory"))
        write(project, "src/other.raw.md", page("Outside the store"))
        commit_all(project, "pre-v0.15 project")
        self.assertEqual(legacy_raw.legacy_pages(store), {LEGACY})
        enable_raw(store)
        write(store, "notes/new.raw.md", page("New memory"))
        commit_all(project, "enable raw in the embedded store")
        legacy_raw._SCANS.clear()
        analysis = legacy_raw.analyse(store)
        self.assertEqual(analysis.pages, {LEGACY})
        self.assertIsNotNone(analysis.scan.cutoff)
        self.assertNotIn("notes/new.raw.md", analysis.exempt_paths)

    def converted_then_deleted(self, base: Path, *, commit_delete: bool) -> Path:
        root = self.legacy_store(base)
        enable_raw(root)
        commit_all(root, "enable raw")
        write(root, LEGACY, "---\ntype: raw\ntitle: Evidence\n---\nbody\n")
        commit_all(root, "convert to raw")
        git(root, "rm", "-q", "-f", LEGACY)
        if commit_delete:
            commit_all(root, "delete without receipt")
        return root

    def test_deleted_page_converted_to_raw_after_cutoff_is_not_exempt(self) -> None:
        from atlas_cli.core import raw

        for commit_delete in (True, False):
            with self.subTest(commit_delete=commit_delete):
                base = self.tmp / f"deleted-{commit_delete}"
                base.mkdir()
                root = self.converted_then_deleted(base, commit_delete=commit_delete)
                self.assertNotIn(LEGACY, legacy_raw.analyse(root).exempt_paths)
                self.assertTrue([p for p, _ in raw.mutation_problems(root) if p == LEGACY])

    def test_deleted_page_converted_to_raw_in_last_version_is_not_exempt(self) -> None:
        root = self.legacy_store()
        write(root, LEGACY, "---\ntype: raw\ntitle: Evidence\n---\nbody\n")
        commit_all(root, "convert before any cut-off")
        git(root, "rm", "-q", "-f", LEGACY)
        commit_all(root, "delete")
        self.assertNotIn(LEGACY, legacy_raw.analyse(root).exempt_paths)

    def test_one_inventory_per_walk(self) -> None:
        from atlas_cli.core.paths import iter_concept_md

        root = self.legacy_store()
        for n in range(4):
            write(root, f"notes/old{n}.raw.md", page(f"Old {n}"))
        commit_all(root, "more legacy pages")
        calls = []
        real = legacy_raw._signature
        with patch.object(legacy_raw, "_signature", lambda *a: calls.append(1) or real(*a)):
            found = list(iter_concept_md(root))
        self.assertEqual(len([p for p in found if p.name.endswith(".raw.md")]), 5)
        self.assertEqual(len(calls), 1)
        write(root, "notes/old0.raw.md", "---\ntype: raw\n---\n")
        self.assertNotIn("notes/old0.raw.md", legacy_raw.legacy_pages(root))


if __name__ == "__main__":
    unittest.main()

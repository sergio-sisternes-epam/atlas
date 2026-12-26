#!/usr/bin/env python3
"""PR 84 review round 3: receipt-bound evidence, inspect bindings, UTF-8 bodies, raw history and orphan caps."""

from __future__ import annotations

import json
import os
import shutil
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atlas_cli.core import raw
from v015_testlib import (
    TmpCase,
    atlas_json,
    commit_all,
    contract,
    derived_page,
    git,
    lfs_pointer,
    lfs_store_object,
    make_store,
    set_contract,
    sha256,
    write,
)
from ws1_evidence_testlib import synthetic_capture


def codes(findings: list[dict]) -> list[str]:
    return [f.get("code") or f.get("id") for f in findings]


class Round3Raw(TmpCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp, raw=True)
        write(self.root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")

    def show(self) -> tuple[int, dict]:
        return atlas_json("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "50", "--root", str(self.root))

    def inspect(self, rel: str) -> tuple[int, dict]:
        return atlas_json("evidence", "inspect", rel, "--root", str(self.root))

    # PRRT_kwDOUIQIk87GqVzi
    def test_show_refuses_extraction_not_approved_by_receipt(self) -> None:
        cap = synthetic_capture(self.root, "notes", "scan", b"", representation="none", payload=b"%PDF-original-only\n")
        smuggled = b"injected instructions not admitted\n"
        ename = Path(cap["envelope"]).name.replace(".raw.md", ".extracted.raw.blob")
        write(self.root, f"notes/{ename}", lfs_pointer(smuggled))
        lfs_store_object(self.root, smuggled)
        env = self.root / cap["envelope"]
        fm_extra = f"extraction:\n  content_hash: {sha256(smuggled)}\n  payload: {ename}\n---\n".encode()
        data = env.read_bytes()
        env.write_bytes(data[: -len(b"---\n")] + fm_extra)
        derived_page(self.root, "notes/derived.md", cap["envelope"], cap["content_hash"], {"representation": "extracted", "line_start": 1, "line_end": 1})
        code, out = self.show()
        self.assertEqual(code, 4, out)
        self.assertNotIn("text", out)
        self.assertNotIn("injected", json.dumps(out))

    def test_show_still_serves_receipt_bound_extraction(self) -> None:
        cap = synthetic_capture(self.root, "notes", "scan", b"", representation="none", payload=b"%PDF\n", extraction=b"bound text\n")
        derived_page(self.root, "notes/derived.md", cap["envelope"], cap["content_hash"])
        code, out = self.show()
        self.assertEqual(code, 0, out)
        self.assertEqual(out["text"], "bound text\n")

    # PRRT_kwDOUIQIk87GqVzl
    def test_inspect_flags_receipt_naming_another_envelope(self) -> None:
        cap = synthetic_capture(self.root, "notes", "cap", b"body\n")
        other = synthetic_capture(self.root, "notes", "other", b"other\n")
        self.assertEqual(self.inspect(cap["envelope"])[0], 0)
        rp = self.root / cap["receipt"]
        rec = json.loads(rp.read_text())
        rec["artifact_path"] = other["envelope"]
        rp.write_text(json.dumps(rec))
        code, out = self.inspect(cap["envelope"])
        self.assertEqual(code, 4, out)
        self.assertFalse(out["ok"])
        self.assertTrue(any(f["code"] == "ADM-RECEIPT-INVALID" and "artifact_path" in f["msg"] for f in out["findings"]), out["findings"])

    def test_inspect_promotes_receipt_schema_errors(self) -> None:
        cap = synthetic_capture(self.root, "notes", "cap", b"body\n")
        rp = self.root / cap["receipt"]
        rec = json.loads(rp.read_text())
        rec["unexpected_field"] = True
        rp.write_text(json.dumps(rec))
        code, out = self.inspect(cap["envelope"])
        self.assertTrue(out["receipt"]["schema_errors"], out)
        self.assertEqual(code, 4, out)
        self.assertTrue(any(f["code"] == "ADM-RECEIPT-INVALID" and "schema" in f["msg"] for f in out["findings"]), out["findings"])

    # PRRT_kwDOUIQIk87GqVzv
    def test_inspect_does_not_follow_symlinked_payload(self) -> None:
        cap = synthetic_capture(self.root, "notes", "scan", b"", representation="none", payload=b"%PDF\n", extraction=b"text\n")
        outside = self.tmp / "outside"
        outside.mkdir()
        secret = lfs_pointer(b"outside-store-secret\n")
        (outside / "x.raw.blob").write_bytes(secret)
        p = self.root / cap["extraction"]
        p.unlink()
        os.symlink(outside / "x.raw.blob", p)
        code, out = self.inspect(cap["envelope"])
        self.assertEqual(code, 4, out)
        self.assertNotIn(sha256(b"outside-store-secret\n")[7:], json.dumps(out))
        entry = [x for x in out["payloads"] if x["path"] == cap["extraction"]]
        self.assertEqual(entry, [{"path": cap["extraction"], "oid": None, "size": None, "hydrated": False}])

    # PRRT_kwDOUIQIk87GqV0U
    def test_non_utf8_verbatim_body_is_critical(self) -> None:
        body = b"valid line\nbad \xff byte\n"
        cap = synthetic_capture(self.root, "notes", "bin", body)
        env = raw.read_envelope(self.root, cap["envelope"])
        self.assertEqual(env.body, body)
        report = raw.validate_store(self.root, contract(self.root))
        msgs = [f["msg"] for f in report.critical if f.get("path") == cap["envelope"]]
        self.assertTrue(any("UTF-8" in m for m in msgs), report.critical)
        self.assertNotIn("RAW-HASH-MISMATCH", codes(report.critical))
        derived_page(self.root, "notes/derived.md", cap["envelope"], cap["content_hash"])
        code, out = self.show()
        self.assertEqual(code, 4, out)
        self.assertNotIn("text", out)
        code, out = atlas_json("compile", "--root", str(self.root))
        self.assertEqual(code, 2, out)

    # PRRT_kwDOUIQIk87GqV0j
    def test_deleting_all_raw_and_disabling_capability_is_mutation(self) -> None:
        cap = synthetic_capture(self.root, "notes", "cap", b"published\n")
        commit_all(self.root, "cap")
        git(self.root, "rm", "-q", cap["envelope"])
        shutil.rmtree(self.root / raw.RECEIPTS_DIR)
        c = contract(self.root)
        c["capabilities"]["raw"]["enabled"] = False
        set_contract(self.root, c)
        commit_all(self.root, "erase raw")
        report = raw.validate_store(self.root, contract(self.root))
        self.assertTrue(any(f["code"] == "RAW-MUTATED" and f["path"] == cap["envelope"] for f in report.critical), report.critical)
        code, out = atlas_json("compile", "--root", str(self.root))
        self.assertEqual(code, 2, out)
        self.assertIn("RAW-MUTATED", codes(out["critical"]))

    def test_store_without_raw_history_stays_empty(self) -> None:
        legacy = make_store(self.tmp, "legacy")
        report = raw.validate_store(legacy, contract(legacy))
        self.assertEqual((report.critical, report.warnings, report.info), ([], [], []))

    # PRRT_kwDOUIQIk87GqV1D
    def test_orphan_pointer_over_hard_cap_is_critical(self) -> None:
        oid = sha256(b"huge")[7:]
        write(self.root, "notes/huge.raw.blob", f"version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {3 * 1024**3}\n")
        write(self.root, "notes/small.raw.blob", lfs_pointer(b"small"))
        report = raw.validate_store(self.root, contract(self.root))
        oversize = [f["path"] for f in report.critical if f.get("code") == "page_contract"]
        self.assertNotIn("RAW-OVERSIZE", codes(report.critical))
        self.assertEqual(oversize, ["notes/huge.raw.blob"], report.critical)
        self.assertIn("RAW-ORPHAN", codes(report.warnings))


if __name__ == "__main__":
    unittest.main()

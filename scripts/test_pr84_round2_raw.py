#!/usr/bin/env python3
"""PR 84 review round 2: raw path containment, malformed receipts and deferred extraction checks."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atlas_cli.core import gitcmd, provenance, raw
from v015_testlib import (
    TmpCase,
    atlas_json,
    contract,
    derived_page,
    make_store,
    synthetic_capture,
    write,
)

SECRET = "outside-store-secret-7f3a"


def ids(findings: list[dict]) -> list[str]:
    return [f.get("code") or f.get("id") for f in findings]


class Round2Raw(TmpCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp, raw=True)
        self.outside = self.tmp / "outside"
        self.outside.mkdir()

    def link(self, rel: str, target: Path) -> None:
        p = self.root / rel
        if p.exists() or p.is_symlink():
            p.unlink()
        p.parent.mkdir(parents=True, exist_ok=True)
        os.symlink(target, p)

    def unsafe(self, findings: list[dict], path: str, code: str) -> bool:
        return any(f.get("path") == path and ids([f]) == [code] and raw.UNSAFE_PATH in f.get("msg", "") for f in findings)

    # PRRT_kwDOUIQIk87GqFQq
    def test_symlinked_envelope_is_rejected_before_reading(self) -> None:
        target = self.outside / "secret.raw.md"
        target.write_text(f"---\n{SECRET}: [\n---\n")
        rel = "notes/2026-12-01-linked-0123abcd.raw.md"
        self.link(rel, target)
        env = raw.read_envelope(self.root, rel)
        self.assertEqual(env.data, b"")
        self.assertIn(raw.UNSAFE_PATH, env.error or "")
        report = raw.validate_store(self.root, contract(self.root))
        self.assertTrue(self.unsafe(report.critical, rel, "frontmatter"), report.critical)
        code, data = atlas_json("compile", "--root", str(self.root))
        self.assertEqual(code, 2)
        self.assertNotIn(SECRET, json.dumps(data))

    # PRRT_kwDOUIQIk87GqFQz
    def test_symlinked_payload_pointers_are_rejected_before_reading(self) -> None:
        cap = synthetic_capture(self.root, "notes", "scan", b"", representation="none", payload=b"%PDF\n", extraction=b"text\n")
        for key in ("payload", "extraction"):
            copy = self.outside / Path(cap[key]).name
            shutil.copyfile(self.root / cap[key], copy)
            self.link(cap[key], copy)
        orphan = self.outside / "orphan.raw.blob"
        orphan.write_text(SECRET)
        self.link("notes/orphan.raw.blob", orphan)
        report = raw.validate_store(self.root, contract(self.root))
        envelope_msgs = [f["msg"] for f in report.critical if f.get("path") == cap["envelope"] and f.get("code") == "RAW-PAYLOAD-MISSING"]
        self.assertEqual(sum(raw.UNSAFE_PATH in m for m in envelope_msgs), 2, report.critical)
        self.assertTrue(self.unsafe(report.critical, "notes/orphan.raw.blob", "RAW-PAYLOAD-MISSING"), report.critical)
        self.assertEqual(report.payload_pointers, 0)
        text, why = raw.representation_text(self.root, raw.read_envelope(self.root, cap["envelope"]))
        self.assertIsNone(text)
        self.assertIn(raw.UNSAFE_PATH, why or "")

    # PRRT_kwDOUIQIk87GqFQ2
    def test_symlinked_receipt_file_is_rejected(self) -> None:
        cap = synthetic_capture(self.root, "notes", "cap", b"body\n")
        copy = self.outside / "r.receipt.json"
        shutil.copyfile(self.root / cap["receipt"], copy)
        self.link(cap["receipt"], copy)
        receipts, problems = raw.load_receipts(self.root)
        self.assertEqual(receipts, {})
        self.assertTrue(any(p["path"] == cap["receipt"] and raw.UNSAFE_PATH in p["msg"] for p in problems), problems)
        report = raw.validate_store(self.root, contract(self.root))
        self.assertTrue(self.unsafe(report.critical, cap["receipt"], "RAW-RECEIPT-MISSING"), report.critical)

    def test_symlinked_receipts_directory_is_rejected(self) -> None:
        synthetic_capture(self.root, "notes", "cap", b"body\n")
        moved = self.outside / "receipts"
        shutil.move(str(self.root / raw.RECEIPTS_DIR), moved)
        self.link(raw.RECEIPTS_DIR, moved)
        receipts, problems = raw.load_receipts(self.root)
        self.assertEqual(receipts, {})
        self.assertEqual(problems, [{"path": raw.RECEIPTS_DIR, "msg": f"receipts directory {raw.UNSAFE_PATH}"}])

    # PRRT_kwDOUIQIk87GqFRw
    def test_malformed_receipt_collections_fail_closed(self) -> None:
        verbatim = synthetic_capture(self.root, "notes", "cap", b"body\n")
        pointer = synthetic_capture(self.root, "docs", "scan", b"", representation="none", payload=b"%PDF\n", extraction=b"text\n")
        for bad in (7, "abc", {"role": "original"}, [1], ["x"], [None]):
            with self.subTest(payloads=bad):
                for cap in (verbatim, pointer):
                    rp = self.root / cap["receipt"]
                    data = json.loads(rp.read_text())
                    data["payloads"] = bad
                    rp.write_text(json.dumps(data))
                report = raw.validate_store(self.root, contract(self.root))
                for cap in (verbatim, pointer):
                    self.assertTrue(
                        any(f.get("path") == cap["envelope"] and f.get("code") == "RAW-RECEIPT-MISSING" and "payloads" in f["msg"] for f in report.critical),
                        report.critical,
                    )
                self.assertIn(
                    "pointer size or path does not match receipt payload",
                    " ".join(f["msg"] for f in report.critical if f.get("path") == pointer["envelope"]),
                )
        _, data = atlas_json("evidence", "inspect", pointer["envelope"], "--root", str(self.root))
        self.assertIn("RAW-RECEIPT-MISSING", [f["code"] for f in data["findings"]], data)
        code, data = atlas_json("evidence", "verify", "--root", str(self.root))
        self.assertNotEqual(code, 0, data)
        self.assertFalse(data["ok"])

    # PRRT_kwDOUIQIk87GqFRt
    def test_extraction_selector_object_check_is_deferred_without_verify(self) -> None:
        extraction = b"line one\nline two\n"
        cap = synthetic_capture(self.root, "notes", "scan", b"", representation="none", payload=b"%PDF\n", extraction=extraction)
        obj = gitcmd.lfs_object_path(self.root, hashlib.sha256(extraction).hexdigest())
        assert obj is not None
        obj.write_bytes(b"corrupt\n")
        sel = {"representation": "extracted", "line_start": 2, "line_end": 2}
        derived_page(self.root, "notes/derived.md", cap["envelope"], cap["content_hash"], sel)
        pages = [self.root / "notes/derived.md"]
        crit, _, _ = provenance.check_store(self.root, pages, {})
        self.assertEqual(crit, [])
        crit, _, _ = provenance.check_store(self.root, pages, {}, verify_payloads=True)
        self.assertEqual(ids(crit), ["SELECTOR-INVALID"])
        self.assertIn("corrupt", crit[0]["msg"])
        write(self.root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
        _, data = atlas_json("compile", "--root", str(self.root))
        self.assertNotIn("SELECTOR-INVALID", ids(data["critical"]), data["critical"])
        _, data = atlas_json("compile", "--root", str(self.root), "--verify-payloads")
        self.assertIn("SELECTOR-INVALID", ids(data["critical"]), data["critical"])
        _, data = atlas_json("evidence", "verify", "--root", str(self.root), "--verify-payloads")
        self.assertIn("SELECTOR-INVALID", ids(data["critical"]), data)


if __name__ == "__main__":
    unittest.main()

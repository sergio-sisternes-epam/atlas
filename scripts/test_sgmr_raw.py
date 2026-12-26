#!/usr/bin/env python3
"""SGM(R) raw primitive conformance (contract 0.14.0; receipt-and-storage-contract section 12).

storage_boundary, evidence_integrity, recovery, receipt bindings, immutability,
capabilities/stamp validation, backwards compatibility and the shipped contract copy.
"""

from __future__ import annotations

import hashlib
import json
import shutil
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atlas_cli.core import raw  # noqa: E402
from v015_testlib import (  # noqa: E402
    DOMAIN,
    REPO,
    TmpCase,
    atlas,
    atlas_json,
    commit_all,
    contract,
    derived_page,
    git,
    lfs_pointer,
    locked_contracts_dir,
    make_store,
    set_contract,
    sha256,
    status,
    synthetic_capture,
    tree,
    write,
)

LOCKED_SHA256 = "a59f330de2e18b8db37b9c3d0fb1d075d616e592d275b2f64f1e966b6f230fd4"


def codes(data: dict, bucket: str = "critical") -> list[str]:
    return [f.get("code") or f.get("id") for f in data.get(bucket) or []]


class RawCase(TmpCase):
    def store(self, **kw) -> Path:
        return make_store(self.tmp, raw=True, **kw)

    def compile(self, root: Path, *extra: str) -> tuple[int, dict]:
        return atlas_json("compile", "--root", str(root), *extra)

    def capture_with_page(self, root: Path, body: bytes, **kw) -> dict:
        rels = synthetic_capture(root, "notes", kw.pop("slug", "cap"), body, **kw)
        derived_page(root, "notes/derived.md", rels["envelope"], rels["content_hash"])
        write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
        return rels


class StorageBoundary(RawCase):
    def test_inline_limit_is_exactly_256_kib(self) -> None:
        root = self.store()
        ok_body = b"a" * 262143 + b"\n"
        rels = self.capture_with_page(root, ok_body, slug="at-limit")
        commit_all(root, "at limit")
        code, data = self.compile(root, "--verify-payloads")
        self.assertEqual(code, 0, data["critical"])
        self.assertEqual(data["raw"]["envelopes"], 1)
        over = b"b" * 262144 + b"\n"
        synthetic_capture(root, "notes", "over-limit", over)
        code, data = self.compile(root)
        self.assertEqual(code, 2)
        self.assertIn("RAW-OVERSIZE", codes(data))
        self.assertTrue(rels["envelope"].endswith(".raw.md"))

    def test_large_and_binary_sources_use_lfs_payloads(self) -> None:
        root = self.store()
        binary = bytes(range(256)) * 8
        rels = self.capture_with_page(root, b"", representation="none", payload=binary)
        commit_all(root, "binary")
        code, data = self.compile(root, "--verify-payloads")
        self.assertEqual(code, 0, data["critical"])
        self.assertEqual(data["raw"], {"envelopes": 1, "payload_pointers": 1, "verified_payloads": 1})
        pointer = (root / rels["payload"]).read_bytes()
        self.assertTrue(pointer.startswith(b"version https://git-lfs.github.com/spec/v1\n"))
        self.assertLess(len(pointer), 200)

    def test_frontmatter_limit(self) -> None:
        root = self.store()
        rels = synthetic_capture(root, "notes", "fm", b"body\n")
        p = root / rels["envelope"]
        data = p.read_bytes()
        pad = b"description: '" + b"x" * 16400 + b"'\n"
        p.write_bytes(data.replace(b"type: raw\n", b"type: raw\n" + pad, 1))
        code, out = self.compile(root)
        self.assertEqual(code, 2)
        self.assertIn("RAW-FRONTMATTER-OVERSIZE", codes(out))

    def test_gitattributes_boundary_uses_git_check_attr(self) -> None:
        root = self.store()
        commit_all(root, "seed attrs")
        self.assertEqual(git(root, "check-attr", "filter", "text", "--", "x.raw.md"), "x.raw.md: filter: unset\nx.raw.md: text: unset")
        self.assertEqual(git(root, "check-attr", "filter", "--", "x.raw.blob"), "x.raw.blob: filter: lfs")
        # A later rule that re-enables text conversion breaks the boundary.
        write(root, ".gitattributes", (root / ".gitattributes").read_text() + "*.md text eol=lf\n")
        code, data = self.compile(root)
        self.assertEqual(code, 2)
        self.assertIn("RAW-ATTRIBUTES", codes(data))
        # Missing lines are critical once raw is enabled.
        write(root, ".gitattributes", "")
        code, data = self.compile(root)
        self.assertIn("RAW-ATTRIBUTES", codes(data))

    def test_payload_over_100_mib_needs_large_object_approval(self) -> None:
        root = self.store()
        size = 104857601
        oid = hashlib.sha256(b"synthetic-large").hexdigest()
        rels = synthetic_capture(root, "notes", "large", b"", representation="none", payload=b"placeholder", hydrate=False)
        # Rewrite the pointer and bindings to claim a 100 MiB + 1 byte object (pointer-only check).
        env_p = root / rels["envelope"]
        old_hash = rels["content_hash"]
        new_hash = "sha256:" + oid
        new_env_rel = rels["envelope"].replace(old_hash[7:15], oid[:8])
        text = env_p.read_bytes().replace(old_hash.encode(), new_hash.encode()).replace(b"content_bytes: 11", f"content_bytes: {size}".encode())
        text = text.replace(old_hash[7:15].encode(), oid[:8].encode())
        env_p.unlink()
        write(root, new_env_rel, text)
        (root / rels["payload"]).unlink()
        write(root, rels["payload"].replace(old_hash[7:15], oid[:8]), f"version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n")
        rec_p = root / rels["receipt"]
        rec = json.loads(rec_p.read_text())
        rec.update(content_hash=new_hash, byte_size=size, artifact_path=new_env_rel)
        rec["payloads"][0].update(lfs_oid=oid, byte_size=size, path=Path(rels["payload"].replace(old_hash[7:15], oid[:8])).name)
        rec_p.write_text(json.dumps(rec))
        code, data = self.compile(root)
        self.assertEqual(code, 2)
        self.assertIn("ADM-RECEIPT-INVALID", codes(data))
        self.assertNotIn("RAW-OVERSIZE", codes(data))
        self.assertNotIn("RAW-RECEIPT-MISSING", codes(data))
        self.assertTrue(any(f.get("blocking") and "large_object_approval.ref_id" in f["msg"] for f in data["critical"]))
        rec["large_object_approval"] = {"ref_id": "synthetic-approval-1"}
        rec_p.write_text(json.dumps(rec))
        code, data = self.compile(root)
        self.assertNotIn("RAW-OVERSIZE", codes(data), data["critical"])
        self.assertNotIn("ADM-RECEIPT-INVALID", codes(data), data["critical"])

    def test_absolute_object_cap_boundary_uses_invalid_receipt_code(self) -> None:
        root = self.store()
        rels = synthetic_capture(root, "notes", "cap-boundary", b"", representation="none", payload=b"payload")
        envelope = root / rels["envelope"]
        receipt_path = root / rels["receipt"]
        receipt = json.loads(receipt_path.read_text())
        payload_path = root / rels["payload"]
        oid = hashlib.sha256(b"payload").hexdigest()

        def set_size(size: int, approved: bool) -> None:
            data = envelope.read_bytes().replace(b"content_bytes: 7", f"content_bytes: {size}".encode())
            envelope.write_bytes(data)
            payload_path.write_text(f"version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n")
            receipt["byte_size"] = size
            receipt["payloads"][0]["byte_size"] = size
            if approved:
                receipt["large_object_approval"] = {"ref_id": "synthetic-approval-1"}
            else:
                receipt.pop("large_object_approval", None)
            receipt_path.write_text(json.dumps(receipt))

        set_size(raw.MAX_OBJECT_BYTES, True)
        code, report = self.compile(root)
        self.assertEqual(code, 0, report["critical"])

        set_size(raw.MAX_OBJECT_BYTES, False)
        code, report = self.compile(root)
        self.assertEqual(code, 2)
        self.assertTrue(any("large_object_approval.ref_id" in f["msg"] for f in report["critical"]))
        self.assertNotIn("RAW-RECEIPT-MISSING", codes(report))

        for approved in (False, True):
            set_size(raw.MAX_OBJECT_BYTES + 1, approved)
            code, report = self.compile(root)
            self.assertEqual(code, 2)
            self.assertIn("ADM-RECEIPT-INVALID", codes(report))
            self.assertTrue(any("absolute cap" in f["msg"] for f in report["critical"]))
            self.assertNotIn("RAW-RECEIPT-MISSING", codes(report))


class EvidenceIntegrity(RawCase):
    def test_pointer_only_compile_never_reads_objects(self) -> None:
        root = self.store()
        self.capture_with_page(root, b"", representation="none", payload=b"payload bytes\n", hydrate=False)
        commit_all(root, "unhydrated")
        code, data = self.compile(root)
        self.assertEqual(code, 0, data["critical"])
        self.assertEqual(data["raw"]["verified_payloads"], 0)
        lfs = Path(git(root, "rev-parse", "--absolute-git-dir")) / "lfs"
        self.assertFalse(lfs.exists(), "pointer-only compile must not create or download LFS objects")
        code, data = self.compile(root, "--verify-payloads")
        self.assertEqual(code, 2)
        self.assertIn("RAW-PAYLOAD-MISSING", codes(data))

    def test_corrupted_lfs_object_fails_verify_payloads(self) -> None:
        root = self.store()
        payload = b"original payload bytes\n"
        self.capture_with_page(root, b"", representation="none", payload=payload)
        commit_all(root, "payload")
        self.assertEqual(self.compile(root, "--verify-payloads")[0], 0)
        oid = hashlib.sha256(payload).hexdigest()
        obj = Path(git(root, "rev-parse", "--absolute-git-dir")) / "lfs" / "objects" / oid[:2] / oid[2:4] / oid
        obj.write_bytes(b"tampered payload bytes\n")
        code, data = self.compile(root, "--verify-payloads")
        self.assertNotEqual(code, 0)
        self.assertIn("RAW-HASH-MISMATCH", codes(data))
        self.assertEqual(self.compile(root)[0], 0, "pointer-only compile does not read objects")

    def test_corrupted_inline_body_fails(self) -> None:
        root = self.store()
        rels = self.capture_with_page(root, b"inline evidence line\n")
        commit_all(root, "inline")
        p = root / rels["envelope"]
        p.write_bytes(p.read_bytes().replace(b"inline evidence", b"INLINE evidence"))
        code, data = self.compile(root, "--verify-payloads")
        self.assertNotEqual(code, 0)
        self.assertIn("RAW-HASH-MISMATCH", codes(data))
        self.assertIn("RAW-MUTATED", codes(data))


class ReceiptsAndBindings(RawCase):
    def test_missing_receipt(self) -> None:
        root = self.store()
        rels = self.capture_with_page(root, b"x\n")
        (root / rels["receipt"]).unlink()
        code, data = self.compile(root)
        self.assertEqual(code, 2)
        self.assertIn("RAW-RECEIPT-MISSING", codes(data))

    def test_detached_signatures_are_invalid(self) -> None:
        root = self.store()
        rels = self.capture_with_page(root, b"x\n")
        write(root, rels["receipt"] + ".sig", "sig")
        code, data = self.compile(root)
        self.assertIn("ADM-RECEIPT-INVALID", codes(data))
        self.assertNotIn("RAW-RECEIPT-MISSING", codes(data))
        (root / (rels["receipt"] + ".sig")).unlink()
        rec = json.loads((root / rels["receipt"]).read_text())
        rec["signature"]["mode"] = "detached"
        (root / rels["receipt"]).write_text(json.dumps(rec))
        code, data = self.compile(root)
        self.assertIn("ADM-RECEIPT-INVALID", codes(data))
        self.assertNotIn("RAW-RECEIPT-MISSING", codes(data))

    def test_mismatched_hash_and_domain(self) -> None:
        root = self.store()
        rels = self.capture_with_page(root, b"x\n")
        rec_p = root / rels["receipt"]
        rec = json.loads(rec_p.read_text())
        rec["security_domain"] = "other-domain"
        rec_p.write_text(json.dumps(rec))
        code, data = self.compile(root)
        self.assertIn("ADM-RECEIPT-INVALID", codes(data))
        self.assertNotIn("RAW-RECEIPT-MISSING", codes(data))
        self.assertIn("security_domain", json.dumps(data["critical"]))

    def test_duplicate_receipt_json_keys_are_invalid_not_missing(self) -> None:
        root = self.store()
        rels = self.capture_with_page(root, b"x\n")
        receipt = root / rels["receipt"]
        receipt.write_text(receipt.read_text().replace(
            '"verdict": "approved"',
            '"verdict": "approved", "verdict": "approved"',
        ))
        code, report = self.compile(root)
        self.assertEqual(code, 2)
        self.assertIn("ADM-RECEIPT-INVALID", codes(report))
        self.assertNotIn("RAW-RECEIPT-MISSING", codes(report))
        code, inspected = atlas_json("evidence", "inspect", rels["envelope"], "--root", str(root))
        self.assertEqual(code, 4, inspected)
        self.assertIn("ADM-RECEIPT-INVALID", [finding["code"] for finding in inspected["findings"]])
        self.assertNotIn("RAW-RECEIPT-MISSING", [finding["code"] for finding in inspected["findings"]])

    def test_transformed_without_disclosure(self) -> None:
        root = self.store()
        rels = self.capture_with_page(root, b"x\n", extra_receipt={"verdict": "transformed", "transformation": {"policy": "p", "classes": ["pii-email"]}})
        code, data = self.compile(root)
        self.assertIn("RAW-REDACTION-UNDISCLOSED", codes(data))
        self.assertTrue(rels)

    def test_source_uri_credentials(self) -> None:
        root = self.store()
        rels = self.capture_with_page(root, b"x\n")
        p = root / rels["envelope"]
        p.write_bytes(p.read_bytes().replace(b"redaction: none\n", b"redaction: none\nsource:\n  uri: https://example.invalid/doc?sig=abc&token=def\n"))
        code, data = self.compile(root)
        self.assertIn("RAW-SOURCE-CREDENTIAL", codes(data))

    def test_filename_syntax_is_a_page_contract_failure(self) -> None:
        root = self.store()
        rels = synthetic_capture(root, "notes", "cap", b"x\n")
        (root / rels["envelope"]).rename(root / "notes/bad.raw.md")
        receipt = root / rels["receipt"]
        receipt.write_text(json.dumps({**json.loads(receipt.read_text()), "artifact_path": "notes/bad.raw.md"}))
        code, data = self.compile(root)
        self.assertEqual(code, 2, data)
        self.assertNotIn("RAW-HASH-MISMATCH", codes(data))
        self.assertTrue(any(f.get("code") == "page_contract" and f["blocking"] and "filename" in f["msg"] for f in data["critical"]))

    def test_filename_hash8_binding(self) -> None:
        root = self.store()
        rels = self.capture_with_page(root, b"x\n")
        bad = rels["envelope"].replace(rels["content_hash"][7:15], "00000000")
        (root / rels["envelope"]).rename(root / bad)
        code, data = self.compile(root)
        self.assertIn("RAW-HASH-MISMATCH", codes(data))

    def test_raw_requires_capability(self) -> None:
        root = make_store(self.tmp, raw=False)
        synthetic_capture(root, "notes", "cap", b"x\n")
        code, data = self.compile(root)
        self.assertEqual(code, 2)
        self.assertIn("RAW-CAPABILITY-DISABLED", codes(data))

    def test_orphan_is_non_blocking(self) -> None:
        root = self.store()
        synthetic_capture(root, "notes", "lonely", b"x\n")
        commit_all(root, "orphan")
        code, data = self.compile(root)
        self.assertEqual(code, 0, data)
        self.assertIn("RAW-ORPHAN", codes(data, "warnings"))


class Immutability(RawCase):
    def test_identical_blob_relocation_is_not_mutation(self) -> None:
        root = self.store()
        rels = self.capture_with_page(root, b"immutable\n")
        commit_all(root, "cap")
        git(root, "mv", "notes", "kept")
        write(root, "kept/derived.md", (root / "kept/derived.md").read_text().replace("notes/", "kept/"))
        commit_all(root, "relocate")
        code, data = self.compile(root)
        self.assertNotIn("RAW-MUTATED", codes(data), data["critical"])
        self.assertTrue(rels)

    def test_deleting_published_raw_is_mutation(self) -> None:
        root = self.store()
        rels = self.capture_with_page(root, b"immutable\n")
        commit_all(root, "cap")
        git(root, "rm", "-q", rels["envelope"])
        commit_all(root, "delete")
        code, data = self.compile(root)
        self.assertIn("RAW-MUTATED", codes(data))


class Recovery(RawCase):
    def test_restore_generation_into_clean_destination(self) -> None:
        root = self.store()
        self.capture_with_page(root, b"", representation="none", payload=b"recoverable payload\n")
        commit_all(root, "cap")
        dest = self.tmp / "restored"
        git(self.tmp, "clone", "-q", str(root), str(dest))
        src_lfs = Path(git(root, "rev-parse", "--absolute-git-dir")) / "lfs"
        shutil.copytree(src_lfs, Path(git(dest, "rev-parse", "--absolute-git-dir")) / "lfs")
        code, data = self.compile(dest, "--verify-payloads")
        self.assertEqual(code, 0, data["critical"])
        self.assertEqual(data["raw"]["verified_payloads"], 1)


class CapabilitiesAndCompat(RawCase):
    def test_v013_store_has_additive_json_fields_without_new_findings(self) -> None:
        root = make_store(self.tmp, capabilities=False)
        code, data = self.compile(root)
        self.assertEqual(code, 0)
        for key in ("capabilities", "policy", "jdex", "raw", "eligibility"):
            self.assertIn(key, data)
        self.assertFalse(data["critical"] or data["warnings"])
        self.assertTrue(Path(data["eligibility"]["path"]).is_file())
        self.assertFalse((root / ".atlas" / "indexes" / "eligibility").exists())

    def test_capabilities_block_requires_restamp(self) -> None:
        root = self.store()
        c = contract(root)
        c["atlas_release"] = "0.13.0"
        set_contract(root, c)
        code, data = self.compile(root)
        self.assertEqual(code, 2)
        self.assertIn("stamp_shape", codes(data))

    def test_unknown_or_looser_capability_values_are_critical(self) -> None:
        root = self.store()
        c = contract(root)
        c["capabilities"]["raw"]["inline_max_bytes"] = 262145
        set_contract(root, c)
        self.assertIn("schema_v2", codes(self.compile(root)[1]))
        c["capabilities"]["raw"]["inline_max_bytes"] = 1024
        c["capabilities"]["unknown"] = {}
        set_contract(root, c)
        self.assertIn("schema_v2", codes(self.compile(root)[1]))
        del c["capabilities"]["unknown"]
        del c["capabilities"]["raw"]["security_domain"]
        set_contract(root, c)
        self.assertIn("schema_v2", codes(self.compile(root)[1]))

    def test_stricter_inline_limit_applies(self) -> None:
        root = self.store()
        c = contract(root)
        c["capabilities"]["raw"]["inline_max_bytes"] = 8
        set_contract(root, c)
        self.capture_with_page(root, b"more than eight bytes\n")
        self.assertIn("RAW-OVERSIZE", codes(self.compile(root)[1]))

    def test_compile_json_and_manifest_outside_store(self) -> None:
        root = self.store()
        self.capture_with_page(root, b"x\n")
        commit_all(root, "cap")
        code, data = self.compile(root)
        self.assertEqual(code, 0, data["critical"])
        self.assertEqual(data["capabilities"]["raw"]["security_domain"], DOMAIN)
        self.assertIsNone(data["policy"])
        self.assertEqual(data["jdex"], {
            "enabled": False, "registry": data["capabilities"]["jdex"]["registry"],
            "ids": 0, "closed_ids": 0, "inbox_stale": 0,
        })
        elig = data["eligibility"]
        self.assertEqual(Path(elig["path"]), self.tmp / ".atlas/indexes/eligibility" / contract(root)["atlas_id"] / "eligibility.json")
        manifest = json.loads(Path(elig["path"]).read_text())
        self.assertEqual(manifest["store_revision"], tree(root))
        self.assertEqual(manifest["rules_version"], "0.14.0")
        self.assertEqual(manifest["excluded_counts"]["raw"], 1)
        self.assertFalse(any(p.endswith((".raw.md", ".raw.blob")) for p in manifest["default"] + manifest["historical_extra"]))
        self.assertEqual(status(root), "", "compile must not dirty the store")

    def test_dry_run_writes_no_manifest(self) -> None:
        root = self.store()
        code, data = self.compile(root, "--dry-run")
        self.assertIsNone(data["eligibility"])


class ShippedContract(unittest.TestCase):
    def test_contract_copy_matches_locked_revision(self) -> None:
        shipped = REPO / "references" / "contracts" / "0.14.0" / "CONTRACT.json"
        data = json.loads(shipped.read_text(encoding="utf-8"))
        self.assertEqual((data["version"], data["revision"]), ("0.14.0", "ws1-r2"))
        self.assertIn("2027-06-01T00:00:00+02:00", shipped.read_text(encoding="utf-8"))
        self.assertTrue(data["reference_store_contract"]["atlas_id"].startswith("atlas.example.net/"))
        locked = locked_contracts_dir()
        if locked is None:
            raise unittest.SkipTest("locked ws1 contracts not present")
        raw_locked = (locked / "CONTRACT.json").read_bytes()
        if hashlib.sha256(raw_locked).hexdigest() != LOCKED_SHA256:
            raise unittest.SkipTest("local locked contract differs from ws1-r2")
        host = json.loads(raw_locked)["reference_store_contract"]["atlas_id"].split("/")[0]
        from atlas_cli.core.receipts import FLEET_HOST_SHA256
        self.assertEqual(hashlib.sha256(host.encode()).hexdigest(), FLEET_HOST_SHA256)
        self.assertEqual(raw_locked.decode("utf-8").replace(host, "atlas.example.net"), shipped.read_text(encoding="utf-8"))

    def test_lfs_pointer_helper(self) -> None:
        from atlas_cli.core.raw import parse_lfs_pointer

        self.assertEqual(parse_lfs_pointer(lfs_pointer(b"abc")), (hashlib.sha256(b"abc").hexdigest(), 3))
        self.assertIsNone(parse_lfs_pointer(b"version https://git-lfs.github.com/spec/v1\noid sha256:XYZ\nsize 3\n"))
        self.assertEqual(sha256(b""), "sha256:" + hashlib.sha256(b"").hexdigest())


if __name__ == "__main__":
    unittest.main()

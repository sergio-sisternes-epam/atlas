#!/usr/bin/env python3
"""End-to-end cross-verification: Atlas v0.15.0 x King's Guard atlas-raw-admission v0.1.0.

Runs only where the staged admission package is present (default
``/home/box/atlas-raw-primitive/ws2-admission``, override ``ATLAS_WS2_ADMISSION``);
skips cleanly elsewhere (for example GitHub Actions). Everything is synthetic:
an ephemeral Ed25519 key, a throwaway policy and a disposable Git store in a
temporary directory. The store host is read from the admission package's own
receipt schema at runtime.
"""

from __future__ import annotations

import hashlib
import json
import re
import subprocess
import sys
import unittest
from functools import partial
from unittest.mock import patch
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from v015_testlib import (  # noqa: E402
    TmpCase,
    admission_src,
    atlas,
    atlas_json,
    commit_all,
    git,
    make_store,
    page,
    write,
)

atlas = partial(atlas, fleet_host=True)
atlas_json = partial(atlas_json, fleet_host=True)
SRC = admission_src()
if SRC is not None and str(SRC) not in sys.path:
    sys.path.insert(0, str(SRC))

SOURCE_TEXT = (
    "Synthetic meeting notes for a cross-verification test.\n"
    "Decision: adopt the deterministic evidence budget.\n"
    "Owner: test steward.\n"
    "XVERIFY-SENTINEL kumquat orbital lattice\n"
)


def _synthetic_zip() -> bytes:
    """A deterministic binary (ZIP) source that admission can scan."""
    import io
    import zipfile

    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        info = zipfile.ZipInfo("notes.txt", date_time=(2026, 12, 20, 0, 0, 0))
        zf.writestr(info, "Synthetic archived notes for the storage boundary test.\n")
    return buf.getvalue()


def _store_key() -> str:
    from atlas_raw_admission.constants import RECEIPT_SCHEMA

    pattern = RECEIPT_SCHEMA["properties"]["store_key"]["pattern"]
    m = re.match(r"^\^atlas\\\.([a-z0-9-]+)\\\.net/", pattern)
    if not m:
        raise unittest.SkipTest("admission receipt schema has an unexpected store_key pattern")
    return f"atlas.{m.group(1)}.net/test-owner/test-store"


@unittest.skipIf(SRC is None, "ws2-admission package not present (cross-verification runs on the box only)")
class AdmissionCrossVerify(TmpCase):
    fleet_host = True

    def setUp(self) -> None:
        super().setUp()
        from atlas_raw_admission.constants import SIGNATURE_PRINCIPAL

        self.store_key = _store_key()
        keys = self.tmp / "keys"
        keys.mkdir()
        self.private = keys / "ephemeral-ed25519"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "ephemeral-test", "-f", str(self.private)], check=True, capture_output=True)
        self.public = Path(str(self.private) + ".pub")
        fields = self.public.read_text(encoding="utf-8").split()
        self.allowed = keys / "allowed_signers"
        self.allowed.write_text(f"{SIGNATURE_PRINCIPAL} {fields[0]} {fields[1]}\n", encoding="utf-8")
        self.policy = keys / "raw-admission-policy.json"
        accepted = [{"policy_version": "2026.2", "not_before": "2026-01-01T00:00:00Z", "not_after": "2032-01-01T00:00:00Z"}]
        self.policy.write_text(
            json.dumps(
                {
                    "store_key": self.store_key,
                    "store_id": self.store_key,
                    "security_domain": "test-domain",
                    "raw_enabled": True,
                    "confidentiality_boundary": "standard",
                    "server_min_policy_version": "2026.2",
                    "contract_min_policy_version": "2026.2",
                    "active_policy_version": "2026.2",
                    "accepted_policies": accepted,
                }
            ),
            encoding="utf-8",
        )
        self.quota = keys / "raw-quota-approvals.json"
        self.quota.write_text("{}", encoding="utf-8")
        self.audit = keys / "audit.jsonl"
        self.root = make_store(self.tmp, atlas_id=self.store_key, raw=True)
        self.source = self.tmp / "inbox" / "meeting-notes.txt"
        write(self.tmp, "inbox/meeting-notes.txt", SOURCE_TEXT)
        executable = write(self.tmp, "admission", f"#!{sys.executable}\nimport runpy\nrunpy.run_module('atlas_raw_admission.cli', run_name='__main__')\n")
        executable.chmod(0o700)
        self.admission_cmd = str(executable)
        write(self.tmp, "atlas/deployment.json", json.dumps({
            "receipt_host": self.store_key.split("/")[0],
            "raw_ingest_stores": {self.store_key: "test-domain"},
            "raw_admission": {"path": str(executable), "sha256": hashlib.sha256(executable.read_bytes()).hexdigest()},
            "admission_allowed_signers": str(self.allowed),
        }))
        self.env = {"PYTHONPATH": str(SRC), "XDG_CONFIG_HOME": str(self.tmp)}

    def _ingest(self, *extra: str) -> tuple[int, dict]:
        return atlas_json(
            "ingest",
            str(self.source),
            "--root", str(self.root),
            "--dir", "notes",
            "--slug", "meeting-notes",
            "--date", "2026-12-20",
            "--admission-cmd", self.admission_cmd,
            "--policy", str(self.policy),
            "--signing-key", str(self.private),
            "--public-key", str(self.public),
            "--audit-log", str(self.audit),
            "--quota-approvals", str(self.quota),
            "--allowed-signers", str(self.allowed),
            *extra,
            env=self.env,
        )

    def test_real_receipt_ingest_evidence_and_compile(self) -> None:
        from atlas_raw_admission.canonical import signed_receipt_bytes
        from atlas_raw_admission.constants import RECEIPT_SCHEMA, SIGNATURE_NAMESPACE, SIGNATURE_PRINCIPAL
        from atlas_raw_admission.verifier import verify_bundle, verify_receipt

        from atlas_cli.core import receipts as atlas_receipts

        # 1. atlas ingest drives the real admission gate (real receipt issuance).
        write(self.root, "notes/summary.md", page("Summary"))
        write(self.root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Summary](summary.md)\n")
        commit_all(self.root, "summary page")
        code, out = self._ingest("--link", "notes/summary.md")
        self.assertEqual(code, 0, out)
        self.assertTrue(out["ok"])
        self.assertTrue(out["signature_verified"])
        self.assertIn(out["verdict"], ("approved", "transformed"))
        env_rel, rec_rel = out["envelope"], out["receipt"]
        self.assertRegex(env_rel, r"^notes/2026-12-20-meeting-notes-[0-9a-f]{8}\.raw\.md$")
        self.assertRegex(rec_rel, r"^\.atlas/receipts/[0-9]{4}/[0-9A-HJKMNP-TV-Z]{26}\.receipt\.json$")
        self.assertEqual(git(self.root, "status", "--porcelain"), "")
        self.assertEqual(git(self.root, "show", "--name-only", "--format=", "HEAD").splitlines(),
                         sorted([env_rel, rec_rel, "notes/summary.md", "notes/summary.gist.md", "notes/summary.schema.md", "notes/index.md"]))
        receipt = json.loads((self.root / rec_rel).read_text(encoding="utf-8"))

        # 2. Schema match: the admission schema and Atlas's shipped schema agree on the receipt.
        import jsonschema

        jsonschema.Draft202012Validator(RECEIPT_SCHEMA, format_checker=jsonschema.FormatChecker()).validate(receipt)
        with patch.dict("os.environ", self.env):
            self.assertEqual(atlas_receipts.schema_errors(receipt, self.root), [])
        self.assertEqual(set(RECEIPT_SCHEMA["required"]), set(atlas_receipts.schema()["required"]))
        self.assertEqual(set(RECEIPT_SCHEMA["properties"]), set(atlas_receipts.schema()["properties"]))
        from atlas_cli.core.capabilities import locked_contract

        contract = locked_contract()
        self.assertEqual(contract["version"], "0.14.0")
        rc, sc = contract["admission"]["receipt"], contract["admission"]["signature"]
        self.assertEqual(set(rc["required_fields"]), set(RECEIPT_SCHEMA["required"]))
        self.assertTrue(set(rc["required_fields"]) <= set(receipt))
        self.assertIn(receipt["verdict"], rc["verdict_enum"])
        self.assertEqual(receipt["receipt_version"], rc["receipt_version"])
        year = atlas_receipts.timestamp(receipt["issued_at"]).year
        self.assertEqual(rec_rel, f".atlas/receipts/{year:04d}/{receipt['receipt_id']}.receipt.json")
        self.assertLessEqual(len((self.root / rec_rel).read_bytes()), rc["max_bytes"])
        self.assertEqual((sc["namespace"], sc["principal"], sc["algorithm"]), (SIGNATURE_NAMESPACE, SIGNATURE_PRINCIPAL, receipt["signer"]["algorithm"]))
        self.assertEqual(receipt["signer"]["namespace"], sc["namespace"])
        self.assertEqual(atlas_receipts.signed_bytes(receipt), signed_receipt_bytes(receipt))

        # 3. ssh-keygen -Y verify on the exact JCS bytes.
        sig = self.tmp / "receipt.sig"
        sig.write_text(receipt["signature"]["value"], encoding="ascii")
        proc = subprocess.run(
            ["ssh-keygen", "-Y", "verify", "-f", str(self.allowed), "-I", SIGNATURE_PRINCIPAL, "-n", SIGNATURE_NAMESPACE, "-s", str(sig)],
            input=signed_receipt_bytes(receipt),
            capture_output=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        tampered = dict(receipt, sensitivity="restricted")
        ok, code_, _ = atlas_receipts.verify_signature(tampered, self.allowed)
        self.assertFalse(ok)
        self.assertEqual(code_, "ADM-SIGNATURE-INVALID")

        # 4. The admission verifier accepts the published store bundle unchanged.
        result = verify_receipt(self.root / rec_rel, policy_path=self.policy, allowed_signers_path=self.allowed, quota_approvals_path=self.quota)
        self.assertTrue(result.valid, result.message)
        files = {
            p.relative_to(self.root).as_posix(): p.read_bytes()
            for p in self.root.rglob("*")
            if p.is_file() and ".git" not in p.relative_to(self.root).parts and "indexes" not in p.parts
        }
        bundle = verify_bundle(files, policy_path=self.policy, allowed_signers_path=self.allowed, quota_approvals_path=self.quota)
        self.assertTrue(bundle.valid, f"{bundle.code}: {bundle.message}")

        # 5. atlas evidence: inspect (receipt + signature + backlink) and a bounded passage.
        code, insp = atlas_json("evidence", "inspect", env_rel, "--root", str(self.root), "--allowed-signers", str(self.allowed), env=self.env)
        self.assertEqual(code, 0, insp)
        self.assertTrue(insp["receipt"]["signature"]["verified"])
        self.assertEqual(insp["backlinks"][0]["page"], "notes/summary.md")
        code, ev = atlas_json("evidence", "notes/summary.md", "--edge", "1", "--max-tokens", "2000", "--root", str(self.root), env=self.env)
        self.assertEqual(code, 0, ev)
        self.assertTrue(ev["untrusted_content"])
        self.assertIn("XVERIFY-SENTINEL", ev["text"])
        code, ver = atlas_json("evidence", "verify", "--root", str(self.root), "--verify-payloads", "--allowed-signers", str(self.allowed), env=self.env)
        self.assertEqual(code, 0, ver)
        self.assertEqual(ver["signatures"], {"checked": 1, "verified": 1})

        # 6. atlas compile --verify-payloads exits 0 and raw never leaks into recall.
        proc = atlas("compile", "--root", str(self.root), "--verify-payloads", env=self.env)
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        for engine in ("grep", "bm25"):
            code, rec = atlas_json("recall", "run", "XVERIFY-SENTINEL", "--root", str(self.root), "--engine", engine)
            self.assertEqual(code, 0, rec)
            self.assertEqual(rec["count"], 0, rec)

        # 7. Dedup: the same bytes again append provenance only; the capture is not duplicated.
        before = git(self.root, "rev-parse", "HEAD")
        code, again = self._ingest()
        self.assertEqual(code, 0, again)
        self.assertTrue(again["deduplicated"])
        self.assertEqual(again["envelope"], env_rel)
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), before)

    def test_storage_boundary_through_real_admission(self) -> None:
        cases = (
            ("at-limit", ("a" * 262143 + "\n").encode(), "verbatim", False),
            ("over-limit", ("b" * 262144 + "\n").encode(), None, True),
            ("binary", _synthetic_zip(), None, True),
        )
        for slug, data, representation, wants_blob in cases:
            with self.subTest(slug=slug):
                src = self.tmp / "inbox" / f"{slug}.bin"
                src.write_bytes(data)
                code, out = atlas_json(
                    "ingest", str(src), "--root", str(self.root), "--dir", "notes", "--slug", slug, "--date", "2026-12-20",
                    "--admission-cmd", self.admission_cmd, "--policy", str(self.policy), "--signing-key", str(self.private),
                    "--public-key", str(self.public), "--audit-log", str(self.audit), "--quota-approvals", str(self.quota),
                    "--allowed-signers", str(self.allowed), "--media-type", "application/zip" if slug == "binary" else "text/plain",
                    env=self.env,
                )
                self.assertEqual(code, 0, out)
                if representation:
                    self.assertEqual(out["representation"], representation)
                self.assertEqual(bool(out["payloads"]), wants_blob, out)
                for p in out["payloads"]:
                    self.assertTrue(p.endswith(".raw.blob"))
                    self.assertEqual(git(self.root, "check-attr", "filter", "--", p), f"{p}: filter: lfs")
                self.assertEqual(git(self.root, "check-attr", "filter", "--", out["envelope"]), f"{out['envelope']}: filter: unset")
        proc = atlas("compile", "--root", str(self.root), "--verify-payloads", env=self.env)
        self.assertEqual(proc.returncode, 0, proc.stdout)

    def test_transformed_verdict_is_disclosed(self) -> None:
        write(self.tmp, "inbox/meeting-notes.txt", "Contact the synthetic attendee at attendee@example.com about the decision.\n")
        code, out = self._ingest()
        self.assertEqual(code, 0, out)
        if out["verdict"] != "transformed":
            raise unittest.SkipTest(f"admission returned {out['verdict']} for synthetic PII; transformation path not exercised")
        env = (self.root / out["envelope"]).read_text(encoding="utf-8")
        self.assertIn("redaction: transformed", env)
        self.assertNotIn("attendee@example.com", env)
        self.assertIn(out["content_hash"][7:15], out["envelope"], "filename hash8 binds the admitted (transformed) bytes")
        proc = atlas("compile", "--root", str(self.root), "--verify-payloads", env=self.env)
        self.assertEqual(proc.returncode, 0, proc.stdout)

    def test_admission_denial_fails_closed(self) -> None:
        secret = "aws_secret_access_key = " + "Q" * 8 + "EXAMPLE" + "z" * 25 + "\nAKIA" + "ABCDEFGHIJKLMNOP" + "\n"
        write(self.tmp, "inbox/meeting-notes.txt", secret)
        head = git(self.root, "rev-parse", "HEAD")
        code, out = self._ingest()
        self.assertEqual(code, 4, out)
        self.assertFalse(out["ok"])
        self.assertTrue(str(out["code"]).startswith("ADM-"), out)
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), head)
        self.assertEqual(git(self.root, "status", "--porcelain"), "")
        self.assertFalse((self.root / ".atlas" / "receipts").exists())

    def test_untrusted_signer_is_refused(self) -> None:
        other = self.tmp / "keys" / "other-ed25519"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "other", "-f", str(other)], check=True, capture_output=True)
        fields = Path(str(other) + ".pub").read_text(encoding="utf-8").split()
        self.allowed.write_text(f"kings-guard-admission {fields[0]} {fields[1]}\n", encoding="utf-8")
        head = git(self.root, "rev-parse", "HEAD")
        code, out = self._ingest()
        self.assertEqual(code, 4, out)
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), head)
        self.assertEqual(list((self.root / "notes").glob("*.raw.md")), [])


if __name__ == "__main__":
    unittest.main()

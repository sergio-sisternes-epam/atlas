"""WS1 raw storage, admission trust and pointer-only regression checks."""

import io
import json
import os
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

from atlas_cli.commands import evidence, ingest, validate
from atlas_cli.core import ingest_workspace, provenance, raw, receipts
from v015_testlib import (
    DOMAIN, ENV, STORE_ID, TmpCase, atlas_json, commit_all, contract, derived_page,
    git, make_store, page, set_contract, status, write,
)
from ws1_evidence_testlib import configure_admission, synthetic_capture


class EvidenceTrust(TmpCase):
    def setUp(self):
        super().setUp()
        self.root = make_store(self.tmp, raw=True)
        configure_admission()
        self.config = json.loads((Path(ENV["XDG_CONFIG_HOME"]) / "atlas/deployment.json").read_text())

    def host(self, **settings):
        write(self.tmp, "config/atlas/deployment.json", json.dumps({**self.config, **settings}))
        return {"XDG_CONFIG_HOME": str(self.tmp / "config")}

    def test_legacy_colon_title_keeps_provenance_hashes_and_selectors(self):
        cap = synthetic_capture(self.root, "notes", "legacy", b"line one\nline two\n")
        rel = "notes/derived.md"
        path = self.root / rel
        selector = {
            "representation": "verbatim", "line_start": 2, "line_end": 2,
            "quote_hash": raw.sha256_tag(b"line two\n"),
        }
        write(self.root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
        for title, marker in (("Retry: policy", ""), ("Demo: plain", "... # end\n")):
            with self.subTest(title=title, marker=marker):
                derived_page(self.root, rel, cap["envelope"], cap["content_hash"], selector, title)
                valid = path.read_text(encoding="utf-8").replace("relates_to:", marker + "relates_to:")
                path.write_text(valid, encoding="utf-8")
                code, data = atlas_json("evidence", "show", rel, "--edge", "1", "--max-tokens", "10", "--root", str(self.root))
                self.assertEqual(code, 0, data)
                self.assertEqual(data["target_hash"], cap["content_hash"])
                self.assertEqual((data["selector"]["line_start"], data["selector"]["line_end"], data["text"]),
                                 (2, 2, "line two\n"))
                code, data = atlas_json("compile", "--root", str(self.root), "--dry-run")
                self.assertEqual(code, 0, data)
                self.assertNotIn("RAW-ORPHAN", [f["id"] for f in data["warnings"]])

                for broken, message in (
                    (valid.replace(cap["content_hash"], raw.sha256_tag(b"other")), "target_hash does not match"),
                    (valid.replace("line_end: 2", "line_end: 3"), "line_end 3 > line count 2"),
                    (valid.replace(selector["quote_hash"], raw.sha256_tag(b"other")), "quote_hash does not match"),
                ):
                    path.write_text(broken, encoding="utf-8")
                    code, data = atlas_json("compile", "--root", str(self.root), "--dry-run")
                    self.assertNotEqual(code, 0, data)
                    self.assertTrue(any(f["id"] == "SELECTOR-INVALID" and f["path"] == rel and message in f["msg"]
                                        for f in data["critical"]), data)

    def test_authorisation_is_bound_to_principal_and_signed_store(self):
        cap = synthetic_capture(self.root, "notes", "private", b"sensitive\n", sensitivity="restricted")
        derived_page(self.root, "notes/derived.md", cap["envelope"], cap["content_hash"])
        uid = os.geteuid()
        for grants, expected in [({"other": [uid]}, 3), ({STORE_ID: [uid + 1]}, 3), ({STORE_ID: [uid]}, 0)]:
            env = self.host(restricted_evidence=grants)
            env["ATLAS_EVIDENCE_AUTHORISED"] = "1"
            for args in (("notes/derived.md", "--edge", "1", "--max-tokens", "10"), ("selector", cap["envelope"], "--lines", "1")):
                code, data = atlas_json("evidence", *args, "--root", str(self.root), env=env)
                self.assertEqual(code, expected, data)
                if code:
                    self.assertNotIn("text", data)

    def test_no_signer_is_not_verified_admission(self):
        cap = synthetic_capture(self.root, "notes", "original", b"one\n")
        commit_all(self.root, "original")
        bundle = self.tmp / "bundle"
        synthetic_capture(bundle, "notes", "new", b"two\n")
        env = self.host(admission_allowed_signers=None)
        self.assertFalse(raw.validate_store(self.root, contract(self.root)).critical)
        code, data = atlas_json("evidence", "verify", "--root", str(self.root), env=env)
        self.assertEqual(code, 4, data)
        self.assertFalse(data["ok"])
        self.assertEqual(data["signatures"]["verified"], 0)
        self.assertTrue(data["critical"][0]["blocking"])
        self.assertEqual(data["critical"][0]["store_key"], STORE_ID)
        code, data = atlas_json("ingest", "--root", str(self.root), "--bundle", str(bundle), env=env)
        self.assertEqual(code, 4, data)
        self.assertEqual(data["code"], "ADM-SIGNER-UNTRUSTED")
        self.assertEqual(status(self.root), "")
        # A structurally valid receipt on the existing duplicate must also verify.
        path = self.root / cap["receipt"]
        path.write_text(path.read_text().replace("synthetic-admission", "changed-admission"))
        with self.assertRaisesRegex(ingest.IngestError, "signature"):
            ingest._dedup(self.root, contract(self.root), cap["envelope"], cap["content_hash"], {"allowed_signers": None}, True)

    def test_store_identity_cannot_override_pinned_receipt_host(self):
        cap = synthetic_capture(self.root, "notes", "original", b"one\n")
        derived_page(self.root, "notes/derived.md", cap["envelope"], cap["content_hash"])
        commit_all(self.root, "capture")
        bundle = self.tmp / "bundle"
        synthetic_capture(bundle, "notes", "incoming", b"one\n")
        for host, fleet_host in ((None, False), ("other.example", False), (STORE_ID.partition("/")[0], True)):
            env = self.host(receipt_host=host)
            code, result = atlas_json("compile", "--root", str(self.root), env=env, fleet_host=fleet_host)
            self.assertEqual(code, 2)
            self.assertTrue(any("receipt host" in f["msg"] for f in result["critical"]))
            for args in (("evidence", "inspect", cap["envelope"]), ("evidence", "verify"),
                         ("evidence", "selector", cap["envelope"], "--lines", "1"),
                         ("evidence", "notes/derived.md", "--edge", "1", "--max-tokens", "10"),
                         ("ingest", "--bundle", str(bundle))):
                code, result = atlas_json(*args, "--root", str(self.root), env=env, fleet_host=fleet_host)
                self.assertEqual(code, 4, result)
                self.assertNotIn("text", result)
                self.assertFalse(result.get("signatures", {}).get("verified"))
            if not fleet_host:
                with patch.dict(os.environ, env), self.assertRaisesRegex(ingest.IngestError, "existing duplicate"):
                    ingest._dedup(self.root, contract(self.root), cap["envelope"], cap["content_hash"], {"allowed_signers": None}, True)

    def test_strict_preflight_and_pinned_command(self):
        source = write(self.tmp, "source", "synthetic")
        command = write(self.tmp, "command", "#!/bin/sh\nexit 0\n")
        pin = {"path": str(command), "sha256": raw.sha256_hex(command.read_bytes())}
        with patch.dict(os.environ, self.host(raw_admission=pin)):
            self.assertEqual(ingest.admission_command(self.root, str(command)), [str(command)])
            with patch.dict(os.environ, {"ATLAS_RAW_ADMISSION_CMD": str(source)}), self.assertRaises(ingest.IngestError):
                ingest.admission_command(self.root, None)
            command.write_text("changed")
            with self.assertRaises(ingest.IngestError):
                ingest.admission_command(self.root, None)
        for grants in ({}, {STORE_ID: DOMAIN + "-other"}):
            with patch.dict(os.environ, self.host(raw_ingest_stores=grants)), self.assertRaises(ingest.IngestError):
                ingest._preflight(self.root)
        schema = contract(self.root)
        schema["capabilities"]["raw"]["inline_max_bytes"] = 262145
        set_contract(self.root, schema)
        with self.assertRaisesRegex(ingest.IngestError, "inline_max_bytes"):
            ingest._preflight(self.root)

    def test_verified_workspace_resumes_after_graph_failure(self):
        source = write(self.tmp, "input", b"synthetic\n")

        def admit(_cmd, src, _artifact, workspace, _opts):
            synthetic_capture(workspace, "notes", "input", src.read_bytes())

        opts = dict(bundle=None, link="notes/alpha.md", no_commit=False, as_json=True, folder="notes", slug="input",
                    policy="policy", signing_key="key", public_key="public", audit_log="audit", date="2026-12-01",
                    sensitivity="internal", source_uri=None, quota_approvals=None, approval_ref=None, policy_version=None,
                    admission_cmd=None, title=None, origin=None, description=None, allowed_signers=None, media_type=None)
        before = git(self.root, "rev-parse", "HEAD")
        with patch.object(ingest, "admission_command", return_value=["synthetic"]), patch.object(ingest, "_run_admission", side_effect=admit), \
                patch.object(validate, "run", return_value=1), self.assertRaisesRegex(ingest.IngestError, "resume"):
            ingest._run(self.root, str(source), **opts)
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), before)
        self.assertEqual(status(self.root), "")
        workspace, = self.tmp.glob(".atlas-ingest-*")
        self.assertEqual(workspace.stat().st_mode & 0o777, 0o700)
        staged, = json.loads((workspace / "manifest.json").read_text())["findings"]
        self.assertEqual((staged["code"], staged["severity"], staged["blocking"]), ("RAW-STAGED", "info", False))
        code, data = atlas_json("ingest", "--root", str(self.root), "--bundle", str(workspace), "--link", "notes/alpha.md")
        self.assertEqual(code, 0, data)
        self.assertTrue(data["signature_verified"])
        self.assertNotIn("manifest.json", git(self.root, "ls-files"))
        self.assertIn(data["envelope"], (self.root / "notes/alpha.md").read_text())

    def test_ingest_cannot_publish_a_mesh_raw_hard_link_as_a_concept(self):
        member_id = "example.org/test-owner/permitted"
        member = make_store(self.tmp, "permitted", atlas_id=member_id)
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": STORE_ID, "path": self.root.name},
            {"id": member_id, "path": member.name},
        ]}))
        original = page("Raw payload", body="The aliasneedle hidden evidence text must remain outside concept recall.\n").encode()
        payload = write(member, "templates/capture.raw.blob", original)
        alias = self.root / "notes/payload.md"
        os.link(payload, alias)
        write(self.root, "notes/alpha.md", page("Alpha", body="The aliasneedle ordinary text comes from a real memory page.\n"))
        head = commit_all(self.root, "mesh payload hard link")
        bundle = self.tmp / "bundle"
        capture = synthetic_capture(bundle, "notes", "input", b"admitted source\n")
        os.link(payload, bundle / "notes/payload.md")
        args = ("--root", str(self.root))

        def assert_safe_recall():
            code, data = atlas_json("recall", "run", "aliasneedle", *args, "--scope", "store")
            self.assertEqual(code, 0, data)
            self.assertEqual([hit["path"] for hit in data["hits"]], ["notes/alpha.md"])
            self.assertNotIn("hidden evidence text", json.dumps(data))

        assert_safe_recall()
        code, data = atlas_json("ingest", "--bundle", str(bundle), *args, "--link", "notes/payload.md")
        self.assertEqual((code, data["code"]), (2, "usage"), data)
        for flags in ((), ("--no-commit",)):
            with self.subTest(flags=flags):
                code, data = atlas_json("ingest", "--bundle", str(bundle), *args, *flags)
                assert_safe_recall()
                self.assertEqual((code, data["code"]), (4, "ADM-INTERNAL"), data)
                self.assertIn("Markdown hard link to raw evidence", data["error"])
                self.assertEqual(git(self.root, "rev-parse", "HEAD"), head)
                self.assertEqual(status(self.root), "")
                self.assertFalse((self.root / capture["envelope"]).exists())
                self.assertTrue(alias.samefile(payload))

        git(self.root, "rm", "--", "notes/payload.md")
        commit_all(self.root, "remove unsupported hard link")
        code, data = atlas_json("ingest", "--bundle", str(bundle), *args)
        self.assertEqual(code, 0, data)
        self.assertEqual(data["handoff"]["state"], "awaiting_trusted_publisher")
        self.assertTrue((self.root / capture["envelope"]).is_file())
        self.assertFalse(alias.exists())
        assert_safe_recall()
        self.assertEqual(payload.read_bytes(), original)

    def test_hard_stop_at_each_ingest_checkpoint_and_atomic_handoff(self):
        from atlas_cli.cli import main

        bundle = self.tmp / "bundle"
        bundle.mkdir()
        git(bundle, "init", "-q")
        cap = synthetic_capture(bundle, "notes", "scan", b"", representation="none", payload=b"binary", extraction=b"first\n")
        args = ["ingest", "--root", str(self.root), "--bundle", str(bundle)]
        baseline = git(self.root, "rev-parse", "HEAD")
        checkpoint = ingest_workspace.checkpoint
        phases = ("verified", "raw", "memory", "gist", "schema", "index", "validated", "prepared", "installed")
        for phase in phases:
            def interrupt(workspace, store, envelope, current):
                checkpoint(workspace, store, envelope, current)
                if current == phase:
                    os._exit(77)

            pid = os.fork()
            if not pid:
                try:
                    with patch.object(ingest_workspace, "checkpoint", interrupt):
                        main([*args, "--json"], standalone_mode=False)
                finally:
                    os._exit(1)
            self.assertEqual(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), 77, phase)
            workspace, = self.tmp.glob(".atlas-ingest-*")
            self.assertEqual(json.loads((workspace / "manifest.json").read_text())["phase"], phase)
            self.assertEqual(status(self.root), "")
            if phase != "installed":
                self.assertEqual(git(self.root, "rev-parse", "HEAD"), baseline)
                self.assertFalse((self.root / cap["envelope"]).exists())
                self.assertFalse(list(self.root.rglob("*.gist.md")))
                self.assertFalse(list(self.root.rglob("*.schema.md")))
                self.assertFalse(list(self.root.rglob("*.receipt.json")))
        publication = git(self.root, "rev-parse", "HEAD")
        self.assertEqual(git(self.root, "rev-parse", "HEAD^"), baseline)
        code, data = atlas_json(*args)
        self.assertEqual(code, 0, data)
        self.assertTrue(data["deduplicated"])
        self.assertEqual(data["handoff"]["state"], "awaiting_trusted_publisher")
        self.assertEqual(data["handoff"]["revision"], publication)
        self.assertEqual(len(data["handoff"]["lfs_oids"]), 2)
        self.assertFalse(data["handoff"]["remote_published"])
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), publication)
        self.assertFalse((self.root / ".atlas-upgrade.lock").exists())
        self.assertEqual(len(list(self.root.rglob("*.raw.md"))), 1)
        chain = data["chain"]
        for layer, target in (("schema", "gist"), ("gist", "memory"), ("memory", "raw")):
            meta = provenance.page_meta(self.root / chain[layer])
            self.assertEqual(meta["type"], layer)
            self.assertEqual(meta["relates_to"][0]["path"], chain[target])
        self.assertEqual(chain["raw"], cap["envelope"])

    def test_no_commit_requires_complete_chain_and_rejects_orphans(self):
        bundle = self.tmp / "bundle"
        cap = synthetic_capture(bundle, "notes", "input", b"source\n")
        orphan = synthetic_capture(self.root, "notes", "other", b"other\n")
        baseline = commit_all(self.root, "unrelated orphan")
        args = ("ingest", "--root", str(self.root), "--bundle", str(bundle), "--no-commit")
        code, data = atlas_json(*args)
        self.assertEqual((code, data["code"]), (4, "RAW-ORPHAN"), data)
        self.assertFalse((self.root / cap["envelope"]).exists())
        self.assertEqual(status(self.root), "")
        derived_page(self.root, "notes/other.md", orphan["envelope"], orphan["content_hash"])
        git(self.root, "add", "--", "notes/other.md")
        code, data = atlas_json(*args)
        self.assertEqual(code, 0, data)
        self.assertEqual(data["handoff"]["state"], "staged")
        self.assertFalse(data["handoff"]["remote_published"])
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), baseline)
        staged = git(self.root, "diff", "--cached", "--name-only").splitlines()
        self.assertTrue(set(data["chain"].values()).issubset(staged))
        self.assertIn(cap["receipt"], staged)

    def test_hydrated_stream_only_selected_once_and_verifies_tail(self):
        text = b"first\r\n" + b"x" * (65535 - 7) + b"\r\nlast"
        cap = synthetic_capture(self.root, "notes", "scan", b"", representation="none", payload=b"binary", extraction=text)
        selector = {"representation": "extracted", "line_start": 1, "line_end": 3, "quote_hash": raw.sha256_tag(text)}
        derived_page(self.root, "notes/derived.md", cap["envelope"], cap["content_hash"], selector)
        commit_all(self.root, "pointers")
        original, extraction = self.root / cap["payload"], self.root / cap["extraction"]
        original.write_bytes(b"binary")
        extraction.write_bytes(text)
        opened = []
        real_open = Path.open

        def counted(path, *args, **kwargs):
            if path in (original, extraction) or "objects" in path.parts:
                opened.append(path)
            return real_open(path, *args, **kwargs)

        with patch.object(Path, "open", counted):
            self.assertFalse(raw.validate_store(self.root, contract(self.root)).critical)
            self.assertFalse(opened)
            output = io.StringIO()
            with redirect_stdout(output):
                self.assertEqual(evidence.show("notes/derived.md", str(self.root), 1, 2, False, True), 0)
            self.assertEqual(opened, [extraction])
        data = json.loads(output.getvalue())
        self.assertEqual(data["text"], "first\r\n")
        self.assertTrue(data["budget"]["truncated"])
        extraction.write_bytes(text[:-1] + b"!")
        code, data = atlas_json("evidence", "notes/derived.md", "--root", str(self.root), "--edge", "1", "--max-tokens", "2")
        self.assertEqual(code, 4, data)
        self.assertNotIn("text", data)

    def test_pointer_length_original_is_not_probed_for_extraction(self):
        original = b"x" * 128
        cap = synthetic_capture(self.root, "notes", "scan", b"", representation="none", payload=original, extraction=b"first\n")
        derived_page(self.root, "notes/derived.md", cap["envelope"], cap["content_hash"])
        commit_all(self.root, "pointers")
        path = self.root / cap["payload"]
        self.assertEqual(path.stat().st_size, len(original))
        self.assertFalse(raw.validate_store(self.root, contract(self.root), verify_payloads=True).critical)
        path.write_bytes(original)
        opened = Path.open

        def selected_only(p, *args, **kwargs):
            self.assertNotEqual(p, path)
            return opened(p, *args, **kwargs)

        with patch.object(Path, "open", selected_only), redirect_stdout(io.StringIO()):
            self.assertFalse(raw.validate_store(self.root, contract(self.root)).critical)
            self.assertEqual(evidence.show("notes/derived.md", str(self.root), 1, 10, False, True), 0)


class Storage(TmpCase):
    def setUp(self):
        super().setUp()
        self.root = make_store(self.tmp, raw=True)
        self.cap = synthetic_capture(self.root, "notes", "scan", b"", representation="none", payload=b"binary", extraction=b"line\n", hydrate=False)

    def test_receipt_year_is_utc_and_invalid_timestamps_are_rejected(self):
        path = self.root / self.cap["receipt"]
        data = json.loads(path.read_text())
        data["issued_at"] = "2027-01-01T00:30:00+01:00"
        path.write_text(json.dumps(data))
        self.assertEqual(raw.receipt_path_for(data), self.cap["receipt"])
        self.assertEqual(raw.load_receipts(self.root)[1], [])
        for invalid in ["2027-invalid", "2027-02-29T00:00:00Z", "2027-01-01T00:30:00+01:60", "2027-01-01T00:30:00"]:
            data["issued_at"] = invalid
            self.assertTrue(receipts.schema_errors(data))
            path.write_text(json.dumps(data))
            self.assertTrue(raw.load_receipts(self.root)[1])

    def test_committed_receipt_change_is_not_hidden_by_restore(self):
        path = self.root / self.cap["receipt"]
        original = path.read_bytes()
        commit_all(self.root, "receipt")
        path.write_bytes(original + b"\n")
        commit_all(self.root, "change receipt bytes")
        path.write_bytes(original)
        commit_all(self.root, "restore")
        report = raw.validate_store(self.root, contract(self.root))
        self.assertIn(("RAW-MUTATED", self.cap["receipt"]), [(f["id"], f["path"]) for f in report.critical])

    def test_typed_raw_wrong_payload_and_nested_attributes(self):
        write(self.root, "notes/not-an-envelope.md", page("Raw", type_="raw"))
        write(self.root, "empty/.gitattributes", "*.raw.blob -diff -merge\n")
        env = self.root / self.cap["envelope"]
        blob = self.root / self.cap["extraction"]
        env.write_text(env.read_text().replace(blob.name, "other.raw.blob"))
        blob.rename(blob.with_name("other.raw.blob"))
        report = raw.validate_store(self.root, contract(self.root))
        self.assertTrue({"RAW-ATTRIBUTES", "page_contract", "RAW-PAYLOAD-MISSING"} <= {f["id"] for f in report.critical})
        self.assertIn("notes/not-an-envelope.md", report.envelopes)

    def test_pointer_only_compile_checks_selector_structure(self):
        for selector in [
            {"representation": "extracted", "line_start": 2, "line_end": 1},
            {"representation": "verbatim", "line_start": 1, "line_end": 2},
            {"representation": "extracted", "page_start": 1, "page_end": 2},
            {"quote_hash": "invalid"},
        ]:
            derived_page(self.root, "notes/derived.md", self.cap["envelope"], self.cap["content_hash"], selector)
            problems, _, _ = provenance.check_store(self.root, [self.root / "notes/derived.md"], {})
            self.assertEqual([x["id"] for x in problems], ["SELECTOR-INVALID"], selector)


if __name__ == "__main__":
    unittest.main()

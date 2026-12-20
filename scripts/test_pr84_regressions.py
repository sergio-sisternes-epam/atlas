"""Regression tests for PR 84 review fixes."""

import datetime as dt
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atlas_cli.commands import evidence, ingest, jdex_cmd, validate
from atlas_cli.core import eligibility, fleet_policy, gitcmd, jdex, raw, receipts, redirects, xref
from v015_testlib import JDEX_CAP, NOW, TmpCase, atlas_json, commit_all, contract, derived_page, git, jdex_tree, make_store, page, set_contract, synthetic_capture, write


class ReviewRegressions(TmpCase):
    def test_evidence_requires_consistent_receipt(self):
        root = make_store(self.tmp, raw=True)
        capture = synthetic_capture(root, "notes", "restricted", b"private\n", sensitivity="restricted")
        derived_page(root, "notes/derived.md", capture["envelope"], capture["content_hash"])
        p = root / capture["envelope"]
        p.write_bytes(p.read_bytes().replace(b"sensitivity: restricted", b"sensitivity: internal"))
        code, result = atlas_json("evidence", "notes/derived.md", "--root", str(root), "--edge", "1", "--max-tokens", "10")
        self.assertEqual(code, 4)
        self.assertNotIn("text", result)
        p.write_bytes(p.read_bytes().replace(b"sensitivity: internal", b"sensitivity: restricted"))
        (root / capture["receipt"]).unlink()
        code, result = atlas_json("evidence", "notes/derived.md", "--root", str(root), "--edge", "1", "--max-tokens", "10")
        self.assertEqual(code, 4)
        self.assertNotIn("text", result)

    def test_inspect_rejects_wrong_backlink_hash(self):
        root = make_store(self.tmp, raw=True)
        capture = synthetic_capture(root, "notes", "capture", b"body\n")
        derived_page(root, "notes/derived.md", capture["envelope"], "sha256:" + "0" * 64)
        self.assertFalse(evidence.backlinks(root, capture["envelope"])[0]["target_hash_ok"])

    def test_indentless_frontmatter_append(self):
        root = make_store(self.tmp)
        p = write(root, "notes/link.md", page("Link", "relates_to:\n- path: alpha.md\n  kind: related\n"))
        self.assertTrue(ingest.append_derived_from(p, "notes/example.raw.md", "sha256:" + "1" * 64))
        meta = yaml.safe_load(p.read_text().split("---", 2)[1])
        self.assertEqual(len(meta["relates_to"]), 2)
        self.assertFalse(ingest.append_derived_from(p, "notes/example.raw.md", "sha256:" + "1" * 64))

    def test_duplicate_requires_intact_capture(self):
        root = make_store(self.tmp, raw=True)
        capture = synthetic_capture(root, "notes", "capture", b"body\n")
        (root / capture["envelope"]).write_bytes((root / capture["envelope"]).read_bytes().replace(b"body\n", b"changed\n"))
        with self.assertRaises(ingest.IngestError):
            ingest._dedup(root, contract(root), capture["envelope"], capture["content_hash"], {"link": None, "allowed_signers": None}, True)

    def test_ingest_refuses_symlink_and_existing_receipt(self):
        root = make_store(self.tmp, raw=True)
        bundle = self.tmp / "bundle"
        capture = synthetic_capture(bundle, "unsafe", "capture", b"body\n")
        outside = self.tmp / "outside"
        outside.mkdir()
        (root / "unsafe").symlink_to(outside, target_is_directory=True)
        code, _ = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--no-commit")
        self.assertEqual(code, 4)
        self.assertEqual(list(outside.iterdir()), [])
        (root / "unsafe").unlink()
        existing = write(root, capture["receipt"], "original receipt")
        code, _ = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--no-commit")
        self.assertEqual(code, 4)
        self.assertEqual(existing.read_text(), "original receipt")

    def test_ingest_restores_link_and_index_on_failure(self):
        root = make_store(self.tmp, raw=True)
        bundle = self.tmp / "bundle"
        capture = synthetic_capture(bundle, "notes", "capture", b"body\n")
        link = root / "notes/alpha.md"
        link.write_text(page("Staged"))
        git(root, "add", "--", "notes/alpha.md")
        index_before = git(root, "show", ":notes/alpha.md")
        link.write_text(page("Unstaged"))
        before = link.read_bytes()
        real_git = gitcmd.git

        def fail_after_add(path, *args, **kwargs):
            result = real_git(path, *args, **kwargs)
            if args and args[0] == "add":
                raise gitcmd.GitError("synthetic add failure")
            return result

        opts = dict(bundle=str(bundle), link="notes/alpha.md", no_commit=True, as_json=True,
                    lfs_objects=None, title=None, origin=None, description=None, allowed_signers=None)
        with patch.object(gitcmd, "git", side_effect=fail_after_add) as mocked_git, self.assertRaises(gitcmd.GitError):
            ingest._run(root, None, **opts)
        self.assertTrue(any(call.args[1] == "add" for call in mocked_git.call_args_list if len(call.args) > 1))
        self.assertEqual(link.read_bytes(), before)
        self.assertEqual(git(root, "show", ":notes/alpha.md"), index_before)
        self.assertFalse((root / capture["envelope"]).exists())
        self.assertFalse((root / capture["receipt"]).exists())

    def test_raw_type_and_exit_manifest(self):
        root = make_store(self.tmp)
        schema = contract(root)
        write(root, "notes/raw.md", page("Raw", type_="raw"))
        manifest = eligibility.compute(root, schema)
        self.assertNotIn("notes/raw.md", eligibility.allowed_paths(manifest)[0])
        eligibility.write(root, manifest)
        write(root, "notes/exit.md", page("Exit", "status: terminated\n"))
        fresh, source = eligibility.for_recall(root, schema)
        self.assertEqual(source, "computed")
        self.assertIn("notes/exit.md", eligibility.allowed_paths(fresh)[0])

    def test_receipt_signature_non_ascii(self):
        p = write(self.tmp, "signers", "")
        receipt = {"signature": {"mode": "embedded", "value": "é"}, "signer": {"namespace": receipts.NAMESPACE, "algorithm": "ssh-ed25519"}}
        self.assertEqual(receipts.verify_signature(receipt, p)[1], "ADM-RECEIPT-INVALID")

    def test_redirects_refuse_escape_and_symlink(self):
        root = make_store(self.tmp)
        outside = write(self.tmp, "outside.md", "outside")
        (root / "link.md").symlink_to(outside)
        red = redirects.Redirects(1, [{"from": "old.md", "to": "../outside.md"}])
        self.assertIsNone(redirects.resolve(red, root, "old.md")[0])
        self.assertIsNone(redirects.resolve_path(root, "../outside.md"))
        self.assertIsNone(redirects.resolve_path(root, "link.md"))

    def test_registry_rejects_escape_and_symlinks(self):
        root = make_store(self.tmp)
        outside = write(self.tmp, "outside.md", "secret")
        (root / "registry.md").symlink_to(outside)
        for path in ("../outside.md", str(outside), "registry.md"):
            schema = {"capabilities": {"jdex": {"enabled": True, "registry": path}}}
            self.assertIsNone(jdex.load_registry(root, schema)[0])
            findings, _ = jdex.run_rules(root, schema, now=dt.datetime.now(dt.timezone.utc))
            self.assertEqual(findings[0]["severity"], "critical")

    def test_unrelated_policy_cache_is_not_used(self):
        root = make_store(self.tmp)
        from test_jdex_capability import entry, policy_doc

        source = write(self.tmp, "policy.json", json.dumps(policy_doc([entry("unmanaged")])))
        now = dt.datetime.now(dt.timezone.utc)
        self.assertEqual(fleet_policy.load_state("example.org/test-owner/test-store", str(source), root, now).classification, "unmanaged")
        state = fleet_policy.load_state("example.org/test-owner/test-store", str(self.tmp / "missing.json"), root, now)
        self.assertIsNone(state.policy)
        self.assertIsNotNone(state.unknown_reason)

    def test_regression_without_policy(self):
        root = make_store(self.tmp)
        write(root, ".atlas/jdex-migration/01JFR2V3K0A1B2C3D4E5F6G7H8.json", "{}")
        state = fleet_policy.PolicyState(None)
        decision = fleet_policy.decide(root, contract(root), state, dt.datetime.now(dt.timezone.utc), store_key="test")
        self.assertEqual(decision["code"], "JDEX-REGRESSION")

    def test_invalid_capability_returns_diagnostics(self):
        root = make_store(self.tmp, raw=True)
        synthetic_capture(root, "notes", "capture", b"body\n")
        schema = contract(root)
        schema["capabilities"]["raw"]["inline_max_bytes"] = "abc"
        set_contract(root, schema)
        code, data = atlas_json("compile", "--root", str(root))
        self.assertEqual(code, 2)
        self.assertTrue(any(f["id"] == "schema_v2" for f in data["critical"]))

    def test_orphan_blob_must_be_pointer(self):
        root = make_store(self.tmp, raw=True)
        write(root, "notes/orphan.raw.blob", b"not a pointer")
        report = raw.validate_store(root, contract(root))
        self.assertTrue(any(f["id"] == "RAW-PAYLOAD-MISSING" for f in report.critical))

    def test_extraction_pointer_size_is_bound_and_limited(self):
        root = make_store(self.tmp, raw=True)
        capture = synthetic_capture(root, "notes", "capture", b"", representation="none", payload=b"source", extraction=b"text", hydrate=False)
        p = root / capture["extraction"]
        p.write_bytes(p.read_bytes().replace(b"size 4\n", b"size 104857601\n"))
        report = raw.validate_store(root, contract(root))
        codes = {f["id"] for f in report.critical}
        self.assertIn("RAW-OVERSIZE", codes)
        self.assertIn("RAW-HASH-MISMATCH", codes)

    def test_excluded_mesh_members_not_read(self):
        root = make_store(self.tmp, "store")
        excluded = make_store(self.tmp, "excluded", atlas_id="example.org/test-owner/excluded")
        write(excluded, "notes/alpha.md", page("Excluded", body="atlas://example.org/test-owner/test-store/notes/alpha.md"))
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": "example.org/test-owner/test-store", "path": "store"},
            {"id": "example.org/test-owner/excluded", "path": "excluded", "mesh_member": False},
        ]}))
        self.assertEqual(xref.inbound(root, "example.org/test-owner/test-store"), [])
        with self.assertRaises(fleet_policy.PolicyError):
            fleet_policy._load_document("atlas://example.org/test-owner/excluded/notes/alpha.md", self.tmp)

    def test_external_angle_link(self):
        root = make_store(self.tmp)
        self.assertEqual(validate._check_internal_links(root, root / "notes/alpha.md", "[site](<https://example.org>)"), [])

    def test_critical_jdex_rules_fail_compliance(self):
        self.assertEqual(jdex_cmd._exit_for(["JDEX-RULE"]), 2)

    def test_partial_archive_preserves_raw_filename(self):
        root = make_store(self.tmp, raw=True, jdex=dict(JDEX_CAP))
        jdex_tree(root, closed=False)
        capture = synthetic_capture(root, "10 Projects/10.11 Alpha", "capture", b"body\n")
        commit_all(root, "raw capture")
        code, result = atlas_json("jdex", "archive", capture["envelope"], "--year", "2026", "--root", str(root), "--now", NOW)
        self.assertEqual(code, 0, result)
        self.assertEqual(Path(result["moves"][0]["to"]).name, Path(capture["envelope"]).name)
        redirects_data = yaml.safe_load((root / ".atlas/redirects.yaml").read_text())
        self.assertEqual(redirects_data["entries"][-1]["from"], capture["envelope"])


if __name__ == "__main__":
    unittest.main()

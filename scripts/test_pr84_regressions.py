"""Regression tests for PR 84 review fixes."""

import datetime as dt
import io
import json
import os
import sys
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atlas_cli.commands import evidence, ingest, jdex_cmd, mv, validate
from atlas_cli.core import eligibility, fleet_policy, gitcmd, jdex, provenance, raw, receipts, redirects, xref
from atlas_cli.core.compile_v015 import link_findings
from atlas_cli.core.mesh_scope import node_id
from v015_testlib import (
    JDEX_CAP,
    NOW,
    STORE_ID,
    TmpCase,
    atlas_json,
    commit_all,
    contract,
    derived_page,
    git,
    jdex_tree,
    make_store,
    page,
    registry_text,
    set_contract,
    sha256,
    status,
    write,
)
from ws1_evidence_testlib import synthetic_capture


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

    def test_planner_guards_store_registry_even_with_external_draft(self):
        root = make_store(self.tmp)
        draft = write(self.tmp, "draft.md", registry_text())
        (root / "registry.md").symlink_to(draft)
        for path in ("../draft.md", str(draft), "registry.md"):
            schema = contract(root)
            schema["capabilities"]["jdex"] = {"registry": path}
            for source in (None, str(draft)):
                with self.subTest(path=path, draft=source), self.assertRaisesRegex(jdex_cmd.JdexCmdError, "non-symlink"):
                    jdex_cmd.build_plan(root, schema, draft=source, mapping_path=None,
                                        now=fleet_policy.parse_now(NOW), local_only=True, fleet_policy_src=None)

    def test_apply_refuses_unsafe_registry_and_generated_index_paths(self):
        root = make_store(self.tmp)
        (root / "registry.md").symlink_to("missing.md")
        for path in ("../draft.md", str(self.tmp / "draft.md"), "registry.md"):
            with self.subTest(path=path), self.assertRaisesRegex(jdex_cmd.JdexCmdError, "non-symlink"):
                jdex_cmd._stage_migration(root, {"migration_id": "test", "registry_path": path},
                                          "steward", fleet_policy.parse_now(NOW), [], "tag", "branch")

        (root / "registry.md").unlink()
        reg = write(root, "registry.md", registry_text().replace("name: Projects", "name: Linked"))
        write(root, "00 System/00.00 JDex/index.md", "# JDex\n")
        write(root, "00 System/index.md", "# System\n")
        linked = self.tmp / "linked"
        linked.mkdir()
        (root / "10 Linked").symlink_to(linked, target_is_directory=True)
        with self.assertRaisesRegex(jdex_cmd.JdexCmdError, "JDex ID index.*symlink"):
            jdex_cmd._stage_migration(root, {"migration_id": "test", "registry_path": reg.name, "jdex_registry_digest": sha256(reg.read_bytes())},
                                      "steward", fleet_policy.parse_now(NOW), [], "tag", "branch")
        self.assertEqual(list(linked.iterdir()), [])

    def test_id_discovery_does_not_enumerate_linked_systems_or_categories(self):
        root = make_store(self.tmp)
        text = registry_text().replace("- name: Store", '- name: Store\n    sys: A01')
        reg = jdex.parse_registry_text(text)
        ident = reg.find("10.11")
        outside = self.tmp / "outside"
        (outside / "10 Projects/10.11 Alpha").mkdir(parents=True)
        (root / "A01").symlink_to(outside, target_is_directory=True)
        self.assertIsNone(jdex.id_folder(root, reg, ident))
        (root / "A01").unlink()
        (root / "A01").mkdir()
        (root / "A01/10 Projects").symlink_to(outside / "10 Projects", target_is_directory=True)
        self.assertIsNone(jdex.id_folder(root, reg, ident))
        with self.assertRaisesRegex(jdex.JdexError, "system 'sys'"):
            jdex.parse_registry_text(text.replace("A01", "../outside"))

    def test_checker_failures_are_critical_for_each_command(self):
        root = make_store(self.tmp, jdex=dict(JDEX_CAP))
        jdex_tree(root)
        commit_all(root, "tracked JDex")
        for command, output, exit_code in (
            ("check-index", "", 1), ("check-index", "{}", 0),
            ("check-tree", "not-json", 0), ("check-tree", '{"findings":[null]}', 0),
            ("inbox-age", "", 2), ("inbox-age", '{"stale":"invalid"}', 0),
        ):
            with self.subTest(command=command, output=output):
                checker = write(self.tmp, "checker.py", "import sys\n"
                                f"if sys.argv[1] == {command!r}:\n"
                                f"    print({output!r})\n    sys.exit({exit_code})\n"
                                "print('{\"stale\":[]}' if sys.argv[1] == 'inbox-age' else '{\"findings\":[]}')\n")
                with patch.object(jdex, "find_checker", return_value=checker):
                    findings, _ = jdex.run_rules(root, contract(root), now=fleet_policy.parse_now(NOW))
                self.assertEqual([(f["code"], f["severity"]) for f in findings], [("JDEX-RULE", "critical")])
                self.assertIn(command, findings[0]["msg"])

    def test_page_only_selector_refuses_invalid_page_maps(self):
        root = make_store(self.tmp, raw=True)
        capture = synthetic_capture(root, "notes", "pages", b"", representation="extracted", payload=b"pdf", extraction=b"one\ntwo\n")
        env = raw.read_envelope(root, capture["envelope"])
        selector = {"representation": "extracted", "page_start": 1, "page_end": 1}
        row = {"page": 1, "line_start": 1, "line_end": 1}
        for rows in ([dict(row, page=True)], [dict(row, line_start=-1)], [dict(row, line_end=3)],
                     [dict(row, line_start=2)], [dict(row, line_end="1")], [row, row]):
            with self.subTest(rows=rows), self.assertRaises(provenance.SelectorError):
                env.meta["extraction"]["page_map"] = rows
                provenance.line_range(env, b"one\ntwo\n", selector)

    def test_compile_rejects_receipt_bound_to_a_different_artifact(self):
        root = make_store(self.tmp, raw=True)
        capture = synthetic_capture(root, "notes", "binding", b"body\n",
                                    extra_receipt={"artifact_path": "notes/unrelated.raw.md"})
        commit_all(root, "capture with mismatched receipt")
        code, result = atlas_json("compile", "--root", str(root))
        self.assertEqual(code, 2, result)
        self.assertTrue(any(f["path"] == capture["envelope"] and "artifact_path" in f["msg"] for f in result["critical"]))

    def test_ingest_refuses_configured_staging_in_both_modes(self):
        root = make_store(self.tmp, raw=True)
        schema = contract(root)
        schema.setdefault("structure", {})["staging_dir"] = "pending"
        set_contract(root, schema)
        commit_all(root, "configure staging")
        bundle = self.tmp / "bundle"
        capture = synthetic_capture(bundle, "pending/nested", "capture", b"body\n")
        code, result = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle))
        self.assertEqual(code, 4, result)
        self.assertIn("staging destination", result["error"])
        source = write(self.tmp, "source.txt", "body\n")
        code, result = atlas_json("ingest", str(source), "--root", str(root), "--dir", "pending/nested", "--slug", "capture")
        self.assertEqual(code, 2, result)
        self.assertIn("configured staging directory", result["error"])
        self.assertFalse((root / capture["envelope"]).exists())
        self.assertEqual(status(root), "")

    def test_move_excludes_linked_rewrite_inputs(self):
        root = make_store(self.tmp)
        original = "See [Alpha](alpha.md) for a local reference.\n"
        linked = write(self.tmp, "link.md", original)
        (root / "notes/link.md").symlink_to(linked)
        commit_all(root, "tracked link")
        plan, red = mv.plan_move(root, contract(root), "notes/alpha.md", "notes/moved.md", restore=False, reason="renamed", moved_at="2026-12-20")
        self.assertNotIn("notes/link.md", plan.rewrites)
        mv.execute(root, contract(root), plan, red, no_commit=False, message="move page", validate=False)
        self.assertEqual(linked.read_text(), original)
        self.assertTrue((root / "notes/link.md").is_symlink())

    def test_move_rewrites_wikilink_destinations_without_touching_labels_or_code(self):
        root = make_store(self.tmp)
        body = (
            "These pages track the documents cited by the current working notes.\n\n"
            "See [[alpha.md]], [[ alpha.md#part | alpha.md ]] and [[notes/alpha.md|Root link]].\n\n"
            "Also `[[alpha.md]]` or [[`alpha.md`]].\n\n"
            "```markdown\n[[alpha.md#part|Example]]\n```\n"
        )
        path = write(root, "notes/consumer.md", page("Consumer", body=body))
        commit_all(root, "wikilink references")
        code, data = atlas_json("mv", "notes/alpha.md", "notes/beta guide.md", "--root", str(root))
        self.assertEqual(code, 0, data)
        self.assertEqual(path.read_text(), page("Consumer", body=body.replace(
            "[[alpha.md]], [[ alpha.md#part | alpha.md ]] and [[notes/alpha.md|Root link]]",
            "[[beta guide.md]], [[ beta guide.md#part | alpha.md ]] and [[beta guide.md|Root link]]",
        )))

    def test_move_updates_wikilink_only_schema_cue_before_compile(self):
        root = make_store(self.tmp)
        write(root, "notes/topics.schema.md", page("Topics", type_="schema"))
        index = write(root, "notes/index.md", "# Notes\n\n- [[alpha.md]]\n- [[topics.schema.md#topics|Schema]]\n")
        commit_all(root, "wikilink-only schema cue")
        code, data = atlas_json("compile", "--root", str(root))
        self.assertEqual(code, 0, data)
        code, data = atlas_json("mv", "notes/topics.schema.md", "notes/records.schema.md", "--root", str(root))
        self.assertEqual(code, 0, data)
        self.assertEqual(index.read_text(), "# Notes\n\n- [[alpha.md]]\n- [[records.schema.md#topics|Schema]]\n")

    def test_move_never_opens_local_or_mesh_raw_aliases(self):
        root = make_store(self.tmp)
        member_id = "example.org/test-owner/permitted"
        member = make_store(self.tmp, "permitted", atlas_id=member_id)
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": STORE_ID, "path": root.name},
            {"id": member_id, "path": member.name},
        ]}))
        with (root / ".gitignore").open("a", encoding="utf-8") as ignores:
            ignores.write("/templates/capture.raw.blob\n")
        original = page("Raw payload", body="See [Alpha](alpha.md) and [[alpha.md]] in the captured text.\n").encode()
        payloads, aliases = [], []
        for store in (root, member):
            payload = write(store, "templates/capture.raw.blob", original)
            hard = root / "notes" / f"{store.name}-hard.md"
            sym = root / "notes" / f"{store.name}-sym.md"
            os.link(payload, hard)
            sym.symlink_to(payload)
            payloads.append(payload)
            aliases.extend((hard, sym))
        commit_all(root, "raw payload aliases")
        original_open = Path.open

        def without_evidence(path, *args, **kwargs):
            self.assertNotIn(path, payloads + aliases)
            return original_open(path, *args, **kwargs)

        output = io.StringIO()
        with patch.object(Path, "open", without_evidence), redirect_stdout(output):
            code = mv.run("notes/alpha.md", "notes/moved.md", str(root), dry_run=False,
                          reason="renamed", restore=False, no_commit=False, fleet_policy=None, now=NOW, as_json=True)
        self.assertEqual(code, 0, output.getvalue())
        self.assertEqual(json.loads(output.getvalue())["rewrites"], [{"page": "notes/index.md", "count": 1}])
        for path in payloads + aliases:
            self.assertEqual(path.read_bytes(), original)
        self.assertEqual(status(root), "")

    def test_move_refuses_linked_redirect_metadata(self):
        root = make_store(self.tmp)
        target = write(self.tmp, "redirects.yaml", "version: 1\nentries: []\n")
        path = root / redirects.REDIRECTS_FILE
        path.parent.mkdir(exist_ok=True)
        path.symlink_to(target)
        commit_all(root, "linked metadata")
        self.assertIn("symlink", redirects.load(root)[1])
        with self.assertRaisesRegex(redirects.RedirectError, "symlink"):
            redirects.save(root, redirects.Redirects(1, []))
        code, result = atlas_json("mv", "notes/alpha.md", "notes/moved.md", "--root", str(root))
        self.assertEqual(code, 3, result)
        self.assertEqual(result["code"], "REDIRECT-MALFORMED")
        self.assertEqual(target.read_text(), "version: 1\nentries: []\n")
        self.assertEqual(status(root), "")

    def test_failed_move_removes_generated_index(self):
        root = make_store(self.tmp)
        plan, red = mv.plan_move(root, contract(root), "notes/alpha.md", "new/alpha.md", restore=False, reason="renamed", moved_at="2026-12-20")

        def refuse_save(*args):
            self.assertTrue((root / "new/index.md").is_file())
            raise redirects.RedirectError("simulated metadata refusal")

        with patch.object(redirects, "save", side_effect=refuse_save), self.assertRaisesRegex(mv.MvError, "simulated"):
            mv.execute(root, contract(root), plan, red, no_commit=False, message="move page", validate=False)
        self.assertFalse((root / "new").exists())
        self.assertEqual(status(root), "")

    def test_xref_decodes_paths_once_before_inbox_and_resolution_checks(self):
        root = make_store(self.tmp)
        other = make_store(self.tmp, "other", atlas_id="example.org/test-owner/other")
        dest = "10 Projects/100%23 Plan.md"
        write(other, dest, page("Plan"))
        write(root, "notes/alpha.md", page("Links", body="\n".join((
            node_id("example.org/test-owner/other", dest) + "#heading",
            node_id("example.org/test-owner/other", "10 Projects/10.01 Inbox/item.md"),
        ))))
        with patch.object(xref, "members", return_value=[("example.org/test-owner/other", other)]):
            findings = link_findings(root, {"atlas_id": STORE_ID}, migration_check=True)
        self.assertEqual([f["code"] for f in findings], ["LINK-INTO-INBOX", "JDEX-LINK-UNRESOLVED"])
        self.assertIn("Inbox/item.md", findings[1]["msg"])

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
        self.assertIn("ADM-RECEIPT-INVALID", codes)
        self.assertNotIn("RAW-OVERSIZE", codes)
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

    def test_raw_inode_inventory_includes_templates_and_permitted_mesh_members(self):
        root = make_store(self.tmp, "store")
        member_id = "example.org/test-owner/permitted"
        member = make_store(self.tmp, "permitted", atlas_id=member_id)
        uri = f"atlas://{contract(root)['atlas_id']}/notes/alpha.md"
        raw_body = page("Payload alias", body=f"This evidence mentions {uri}.", type_="memory")
        local_raw = write(root, "templates/local.raw.blob", raw_body)
        os.link(local_raw, root / "notes/local-leak.md")
        member_raw = write(member, "templates/member.raw.blob", raw_body)
        os.link(member_raw, member / "notes/member-leak.md")
        write(member, "notes/valid.md", page("Valid", body=f"See {uri}."))
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": contract(root)["atlas_id"], "path": "store"},
            {"id": member_id, "path": "permitted"},
        ]}))
        refs = xref.inbound(root, contract(root)["atlas_id"])
        self.assertEqual([(ref.store, ref.page, ref.target_path) for ref in refs], [
            (member_id, "notes/valid.md", "notes/alpha.md"),
        ])

    def test_unmounted_atlas_uri_warnings_never_read_raw_evidence_aliases(self):
        root = make_store(self.tmp, "store")

        def uri(name: str) -> str:
            return f"atlas://example.org/test-owner/{name}/notes/x.md"

        blob = write(root, "notes/capture.raw.blob", f"evidence {uri('hard-blob')}\n")
        os.link(blob, root / "notes/hard.md")
        template = write(root, "templates/payload.raw.blob", f"evidence {uri('template-blob')}\n")
        os.link(template, root / "notes/template.md")
        envelope = write(root, "notes/capture.raw.md", f"evidence {uri('symlinked-envelope')}\n")
        (root / "notes/alias.md").symlink_to(envelope)
        typed = write(root, "notes/typed.md", page("Typed", body=f"evidence {uri('typed-raw')}\n", type_="raw"))
        (root / "notes/typed-alias.md").symlink_to(typed)
        write(root, "notes/ordinary.md", page("Ordinary", body=f"See {uri('ordinary')}.\n"))
        evidence = {root / name for name in (
            "notes/hard.md", "notes/template.md", "notes/alias.md", "notes/typed.md", "notes/typed-alias.md",
        )}
        opened = []
        real_open = Path.open

        def spy(path, mode="r", *args, **kwargs):
            if path in evidence:
                opened.append((path.name, mode))
            return real_open(path, mode, *args, **kwargs)

        with patch.object(Path, "open", spy):
            issues = validate._unknown_atlas_uri_warnings(root)
        self.assertEqual(
            [(issue["path"], issue["msg"]) for issue in issues],
            [("notes/ordinary.md", "atlas:// id not in atlas-mesh.json: example.org/test-owner/ordinary")],
        )
        self.assertTrue(all(mode == "rb" for _, mode in opened), opened)
        self.assertFalse({"hard.md", "template.md", "alias.md"} & {name for name, _ in opened}, opened)
        code, data = atlas_json("validate", "--root", str(root))
        unmounted = [w["msg"] for w in data.get("warnings", []) if w.get("id") == "atlas_uri_unmounted"]
        self.assertEqual(unmounted, ["atlas:// id not in atlas-mesh.json: example.org/test-owner/ordinary"], data)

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

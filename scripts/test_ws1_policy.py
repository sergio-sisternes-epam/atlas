"""WS1: the approved JDex schedule, rollback evidence and checker boundary."""

import datetime as dt
import json
import os
import unittest
from pathlib import Path
from unittest.mock import patch

import yaml

from atlas_cli.commands import jdex_cmd
from atlas_cli.core import fleet_policy as policy, jdex
from test_jdex_capability import AT_ENFORCEMENT, entry, policy_doc
from v015_testlib import (
    JDEX_CAP, REGISTRY_REL, STORE_ID, TmpCase, atlas_json, commit_all, contract,
    git, jdex_tree, make_store, set_contract, sha256, write,
)

NOW = dt.datetime(2027, 3, 1, tzinfo=dt.timezone.utc)
MID = "01JFR2V3K0A1B2C3D4E5F6G7H8"


def document(**kwargs):
    row = entry(**kwargs)
    row.pop("provisioned_on", None)
    doc = policy_doc([row])
    doc["enforcement"]["status"] = doc["new_store_rule"]["status"] = "published"
    return doc


class ApprovedPolicy(TmpCase):
    def setUp(self):
        super().setUp()
        self.root = make_store(self.tmp)
        self.source = write(self.tmp, "policy.json", json.dumps(document(provisioned_at="2026-12-20")))

    def test_schedule_is_not_self_authorising(self):
        for section, field, value in (
            ("enforcement", "enforcement_at", "2027-07-01T00:00:00+02:00"),
            ("new_store_rule", "effective_from", "2027-03-01"),
        ):
            with self.subTest(section=section):
                doc = document()
                doc[section][field] = value
                self.source.write_text(json.dumps(doc))
                result = policy.load_state(STORE_ID, str(self.source), self.root, NOW)
                self.assertIsNone(result.policy)
                self.assertIn("approved", result.unknown_reason)
        doc = document()
        doc["enforcement"]["enforcement_at"] = "2027-05-31T22:00:00Z"
        self.assertIsNone(policy.validate_document(doc))

    def test_clock_and_policy_timestamps_require_rfc3339(self):
        for invalid in ("2027-01-01", "20270101T00:00:00Z", "2027-01-01T00:00Z",
                        "2027-01-01T00:00:00", "2027-01-01T00:00:00+01:60"):
            with self.subTest(invalid=invalid), self.assertRaises(policy.PolicyError):
                policy.parse_now(invalid)
            doc = document()
            doc["issued_at"] = invalid
            self.assertIn("issued_at", policy.validate_document(doc))

    def test_b18_madrid_midnight_and_missing_provisioning(self):
        for provisioned, expected in (
            ("2027-02-11T22:59:59Z", "JDEX-MIGRATION-PENDING"),
            ("2027-02-11T23:00:00Z", "JDEX-REQUIRED"),
            ("2027-02-11T23:30:00Z", "JDEX-REQUIRED"),
            ("2027-02-12T00:30:00+01:00", "JDEX-REQUIRED"),
            ("2027-02-12T00:30:00+02:00", "JDEX-MIGRATION-PENDING"),
            ("2027-02-12T00:30:00", "JDEX-POLICY-UNKNOWN"),
            (None, "JDEX-POLICY-UNKNOWN"),
        ):
            with self.subTest(provisioned=provisioned):
                doc = document(provisioned_at=provisioned)
                if provisioned is None:
                    del doc["stores"][0]["provisioned_at"]
                self.source.write_text(json.dumps(doc))
                state = policy.load_state(STORE_ID, str(self.source), self.root, NOW, write_cache=False)
                result = policy.decide(self.root, contract(self.root), state, NOW, store_key=STORE_ID, fleet_compliance=True)
                self.assertEqual(result["code"], expected)
                self.assertEqual(result["blocking"], expected != "JDEX-MIGRATION-PENDING")

    def test_fleet_inventory_enrolment_survives_missing_or_conflicting_policy(self):
        inventory = write(self.tmp, "inventory.yaml", json.dumps(policy_doc([entry()])))
        args = ("jdex", "compliance", "--fleet", str(inventory), "--checkouts", str(self.tmp),
                "--fleet-policy", str(self.source))
        for doc in (None, policy_doc([]), policy_doc([], complete=True), policy_doc([entry("unmanaged")]),
                    policy_doc([entry("retired")]), policy_doc([entry(), entry("archived")])):
            if doc is None:
                self.source.unlink()
            else:
                self.source.write_text(json.dumps(doc))
            for when, expected in ((NOW.isoformat(), "JDEX-POLICY-UNKNOWN"), (AT_ENFORCEMENT, "JDEX-REQUIRED")):
                with self.subTest(policy=doc, when=when):
                    code, report = atlas_json(*args, "--now", when)
                    row, = report["stores"]
                    self.assertEqual((code, row["management_classification"], row["findings"]), (2, "managed", [expected]))
        code, report = atlas_json(*args, "--now", AT_ENFORCEMENT, "--attest")
        row, = report["stores"]
        self.assertEqual((code, row["classification"], row["codes"]), (2, "managed", ["JDEX-REQUIRED"]))

    def test_fleet_inventory_and_policy_must_agree_on_madrid_provisioning_day(self):
        inventory = write(
            self.tmp, "inventory.yaml",
            yaml.safe_dump(policy_doc([entry(provisioned_on=dt.date(2027, 2, 12))])),
        )
        for instant, expected in (("2027-02-11T23:00:00Z", "JDEX-REQUIRED"),
                                  ("2027-02-11T22:59:59Z", "JDEX-POLICY-UNKNOWN")):
            with self.subTest(instant=instant):
                self.source.write_text(json.dumps(document(provisioned_at=instant)))
                code, report = atlas_json("jdex", "compliance", "--fleet", str(inventory), "--checkouts", str(self.tmp),
                                          "--fleet-policy", str(self.source), "--now", NOW.isoformat())
                self.assertEqual((code, report["stores"][0]["findings"]), (2, [expected]))

    def test_only_outages_can_use_the_pinned_cache(self):
        digest = sha256(self.source.read_bytes())
        xdg = self.tmp / "xdg"
        write(xdg, f"atlas/{policy.BINDING_NAME}", json.dumps({"source": str(self.source), "digest": digest}))
        with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(xdg), "XDG_STATE_HOME": str(self.tmp / "state")}):
            self.assertEqual(policy.load_state(STORE_ID, None, self.root, NOW).source, "live")
            cache = policy._cache_path(self.root, "test-issuer")
            self.assertFalse(cache.is_relative_to(self.root))
            before = cache.read_bytes()
            for invalid in ('{"invalid":', json.dumps(document(provisioned_at="2027-03-01"))):
                self.source.write_text(invalid)
                state = policy.load_state(STORE_ID, None, self.root, NOW)
                self.assertIsNone(state.source)
                self.assertIsNotNone(state.unknown_reason)
                self.assertEqual(cache.read_bytes(), before)
            self.source.unlink()
            limit = NOW + dt.timedelta(days=14)
            self.assertEqual(policy.load_state(STORE_ID, None, self.root, limit).source, "cache")
            self.assertIsNone(policy.load_state(STORE_ID, None, self.root, limit + dt.timedelta(seconds=1)).policy)

    def test_read_only_and_test_clock_do_not_prime_caches(self):
        state = policy.load_state(STORE_ID, str(self.source), self.root, NOW, write_cache=False)
        self.assertEqual(state.source, "live")
        cache = policy._cache_path(self.root, "test-issuer")
        self.assertFalse(cache.exists())
        for flags in (("--dry-run",), ("--now", NOW.isoformat())):
            code, result = atlas_json("compile", "--root", str(self.root), "--fleet-policy", str(self.source), *flags)
            self.assertEqual(code, 0, result)
            self.assertEqual(result["policy"]["source"], "live")
            self.assertFalse(cache.exists())

    def test_policy_lookup_never_opens_raw_paths_or_aliases(self):
        raw = write(self.root, "notes/secret.raw.md", "excluded")
        payload = write(self.root, "notes/secret.raw.blob", b"excluded")
        page = write(self.root, "notes/synthetic.md", "---\ntype: raw\n---\nexcluded")
        link = self.root / "link.json"
        link.symlink_to(payload)
        hard_link = self.root / "hard-link.json"
        os.link(raw, hard_link)
        for path in (raw, payload, page, link, hard_link):
            with self.subTest(path=path), patch.object(Path, "read_bytes") as read:
                result = policy.load_state(STORE_ID, str(path), self.root, NOW, write_cache=False)
                self.assertIsNotNone(result.unknown_reason)
                read.assert_not_called()

    def test_rollback_must_be_validated_before_it_supersedes_fleet_state(self):
        for suffix in (".json", ".rollback.json"):
            write(self.root, f".atlas/jdex-migration/{MID}{suffix}", json.dumps({"rollback_of": MID}))
        commit_all(self.root, "unsupported rollback assertion")
        self.source.write_text(json.dumps(document(provisioned_at="2026-12-20", compliance_state="validated", migration_id=MID)))
        state = policy.load_state(STORE_ID, str(self.source), self.root, NOW, write_cache=False)
        args = self.root, contract(self.root), state, NOW
        self.assertEqual(policy.decide(*args, store_key=STORE_ID)["code"], "JDEX-REGRESSION")
        with patch.object(policy, "validated_rollbacks", return_value={MID}) as validate:
            self.assertEqual(policy.decide(*args, store_key=STORE_ID)["code"], "JDEX-MIGRATION-PENDING")
            validate.assert_called_once_with(self.root, STORE_ID)
            self.assertEqual(state.entry["compliance_state"], "backed-up")
            self.assertEqual(state.policy["stores"][0]["compliance_state"], "validated")
            write(self.root, f".atlas/jdex-migration/{MID[:-1]}9.json", "{}")
            self.assertEqual(policy.decide(*args, store_key=STORE_ID)["code"], "JDEX-REGRESSION")

    def test_rollback_does_not_discount_unbound_or_different_fleet_assertions(self):
        bound = entry(compliance_state="validated", migration_id=MID)
        with patch.object(policy, "validated_rollbacks", return_value={MID}):
            for other in (entry(compliance_state="validated"), entry(compliance_state="validated", migration_id=MID[:-1] + "9")):
                for published, inventory in ((other, None), (other, bound), (bound, other)):
                    with self.subTest(published=published, inventory=inventory):
                        state = policy.PolicyState(policy.Binding("flag", "policy"), entry=published)
                        if inventory:
                            state.reconcile_inventory(inventory)
                        result = policy.decide(self.root, contract(self.root), state, NOW, store_key=STORE_ID)
                        self.assertEqual(result["code"], "JDEX-REGRESSION")
                        self.assertEqual(state.entry["compliance_state"], "validated")

    def test_exempt_and_offline_stores_keep_independent_regression_evidence(self):
        write(self.root, f".atlas/jdex-migration/{MID}.json", json.dumps({"migration_id": MID}))
        for classification in ("unmanaged", "archived", "retired", None):
            with self.subTest(classification=classification):
                if classification:
                    self.source.write_text(json.dumps(policy_doc([entry(classification)])))
                else:
                    self.source.unlink()
                state = policy.load_state(STORE_ID, str(self.source), self.root, NOW, write_cache=False)
                result = policy.decide(self.root, contract(self.root), state, NOW, store_key=STORE_ID)
                self.assertEqual((result["code"], result["severity"]), ("JDEX-REGRESSION", "critical"))

    def test_committed_disable_cannot_retain_registry_or_dependent_redirects(self):
        schema = contract(self.root)
        jdex_tree(self.root)
        self.assertFalse(policy.migration_evidence(self.root, schema, None), "draft registry is not a downgrade")
        set_contract(self.root, {**schema, "capabilities": {"jdex": JDEX_CAP}})
        commit_all(self.root, "enable JDex")
        set_contract(self.root, schema)
        commit_all(self.root, "disable JDex")
        self.assertTrue(policy.migration_evidence(self.root, schema, None))
        (self.root / REGISTRY_REL).unlink()
        rel = ".atlas/redirects.yaml"
        redirect = {"from": "old.md", "to": "notes/alpha.md", "reason": "renamed", "moved_at": "2026-12-20"}
        write(self.root, rel, json.dumps({"version": 1, "entries": [redirect]}))
        self.assertFalse(policy.migration_evidence(self.root, schema, None))
        redirect["from"] = "10 Projects/10.11 Alpha/old.md"
        write(self.root, rel, json.dumps({"version": 1, "entries": [redirect]}))
        self.assertTrue(policy.migration_evidence(self.root, schema, None))


class OfficialChecker(TmpCase):
    def setUp(self):
        super().setUp()
        self.root = make_store(self.tmp, jdex=dict(JDEX_CAP))
        jdex_tree(self.root)
        commit_all(self.root, "tracked JDex")

    def test_index_membership_not_a_worktree_walk(self):
        staged = "10 Projects/10.13 Added/index.md"
        write(self.root, staged, "# Staged\n")
        git(self.root, "add", "--", staged)
        write(self.root, "10 Projects/10.14 Untracked/note.md", "not in the listing")
        paths = {item["path"] for item in jdex.listing(self.root)}
        self.assertIn("/" + staged, paths)
        self.assertIn("/10 Projects/10.13 Added", paths)
        self.assertFalse(any("Untracked" in p for p in paths))
        self.assertFalse(paths & {"/index.md", "/CONTRACT.json", "/.gitignore"})

    def test_missing_or_untrusted_checker_blocks_rules_and_planning(self):
        xdg = self.tmp / "xdg"
        checker = write(xdg, "checker.py", "raise AssertionError('must not execute')")
        spec = {"path": str(checker), "sha256": sha256(checker.read_bytes()), "version": "0.1.0"}
        with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(xdg), "ATLAS_JDEX_CHECKER": str(checker)}):
            for deployment in ({}, {"jdex_checker": spec}, {"jdex_checker": {**spec, "version": "0.1.1", "sha256": "wrong"}}):
                write(xdg, "atlas/deployment.json", json.dumps(deployment))
                with patch.object(jdex, "_run_checker") as run:
                    findings, info = jdex.run_rules(self.root, contract(self.root), now=NOW)
                    self.assertEqual(info["checker"], "none")
                    self.assertEqual((findings[0]["code"], findings[0]["severity"]), ("JDEX-RULE", "critical"))
                    with self.assertRaises(jdex_cmd.JdexCmdError):
                        jdex_cmd.build_plan(self.root, contract(self.root), now=NOW, draft=None, mapping_path=None,
                                            local_only=True, fleet_policy_src=None)
                    run.assert_not_called()


if __name__ == "__main__":
    unittest.main()

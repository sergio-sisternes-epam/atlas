#!/usr/bin/env python3
"""JDex capability (contract 0.14.0): decision table and Wave 3 dates, JDEX-RULE,
redirects, transactional ``atlas mv``, migration tooling, compliance and archival.

Approved Wave 3 dates: enforcement 2027-06-01T00:00:00+02:00 (= 2027-05-31T22:00:00Z);
new-store JDex rule (B18) effective 2027-02-12.
"""

from __future__ import annotations

import datetime as dt
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import ExitStack, redirect_stdout
from functools import partial
from io import StringIO
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import yaml  # noqa: E402

from v015_testlib import (  # noqa: E402
    JDEX_CAP,
    NOW,
    REGISTRY_REL,
    STORE_ID,
    TEST_HOST_SHA256,
    TmpCase,
    atlas,
    atlas_json,
    commit_all,
    contract,
    derived_page,
    git,
    jdex_tree,
    make_store,
    migration_origin,
    page,
    registry_text,
    set_contract,
    status,
    synthetic_capture,
    tree,
    write,
)
from atlas_cli.commands import jdex_cmd, mv  # noqa: E402
from atlas_cli.core import fleet_policy, gitcmd, ingest_workspace, migration_refs  # noqa: E402

ENFORCEMENT = "2027-06-01T00:00:00+02:00"
JUST_BEFORE = "2027-05-31T21:59:59Z"
AT_ENFORCEMENT = "2027-05-31T22:00:00Z"


def policy_doc(entries: list[dict], *, complete: bool = False, enforcement_at: str = ENFORCEMENT, effective_from: str = "2027-02-12") -> dict:
    return {
        "policy_version": "2027.1",
        "issued_at": "2026-12-20T00:00:00Z",
        "issuer": "test-issuer",
        "namespaces": [{"prefix": "example.org/", "complete": complete}],
        "enforcement": {"enforcement_at": enforcement_at, "status": "published"},
        "new_store_rule": {"effective_from": effective_from, "status": "published"},
        "stores": entries,
    }


def entry(classification: str = "managed", **kw) -> dict:
    e = {
        "store_key": STORE_ID,
        "steward": "test-steward",
        "management_classification": classification,
        "confidentiality_boundary": "standard",
        "migration_wave": 1,
        "compliance_state": "inventoried",
    }
    if "provisioned_at" not in kw:
        e["provisioned_on"] = "2026-12-01"
    e.update(kw)
    return e


class PolicyCase(TmpCase):
    def policy(self, doc: dict, name: str = "fleet-policy.json") -> str:
        p = self.tmp / "policy" / name
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(doc), encoding="utf-8")
        return str(p)

    def decide(self, root: Path, pol: str | None, now: str, *extra: str, env: dict | None = None) -> tuple[int, list[str], dict]:
        args = ["compile", "--root", str(root), "--now", now, *extra]
        if pol:
            args += ["--fleet-policy", pol]
        code, data = atlas_json(*args, env=env)
        jd = [f.get("code") for f in data["critical"] + data["warnings"] if str(f.get("code", "")).startswith("JDEX-") and f.get("code") != "JDEX-RULE"]
        return code, jd, data


class DecisionTable(PolicyCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp)

    def test_product_default_without_binding(self) -> None:
        code, jd, data = self.decide(self.root, None, AT_ENFORCEMENT)
        self.assertEqual((code, jd), (0, []))
        self.assertIsNone(data["policy"])

    def test_enforcement_boundary_is_2027_06_01_cest(self) -> None:
        pol = self.policy(policy_doc([entry()]))
        code, jd, data = self.decide(self.root, pol, JUST_BEFORE)
        self.assertEqual((code, jd), (0, ["JDEX-MIGRATION-PENDING"]))
        self.assertEqual(data["policy"]["enforcement_at"], ENFORCEMENT)
        self.assertEqual(data["policy"]["classification"], "managed")
        code, jd, _ = self.decide(self.root, pol, AT_ENFORCEMENT)
        self.assertEqual((code, jd), (2, ["JDEX-REQUIRED"]))

    def test_default_enforcement_instant_is_the_approved_date(self) -> None:
        from atlas_cli.core import capabilities, fleet_policy

        self.assertEqual(capabilities.WAVE3_ENFORCEMENT_AT, ENFORCEMENT)
        self.assertEqual(capabilities.B18_NEW_STORE_EFFECTIVE_FROM, "2027-02-12")
        self.assertEqual(fleet_policy.enforcement_instant(None).isoformat(), "2027-06-01T00:00:00+02:00")
        doc = policy_doc([entry()])
        del doc["enforcement"]["status"]
        self.assertEqual(fleet_policy.enforcement_instant(doc), fleet_policy.parse_instant(AT_ENFORCEMENT))

    def test_new_store_rule_b18(self) -> None:
        for provisioned, want in (("2027-02-12", "JDEX-REQUIRED"), ("2027-02-11", "JDEX-MIGRATION-PENDING")):
            with self.subTest(provisioned=provisioned):
                pol = self.policy(policy_doc([entry(provisioned_on=provisioned)]), f"p-{provisioned}.json")
                code, jd, _ = self.decide(self.root, pol, "2027-03-01T00:00:00Z")
                self.assertEqual(jd, [want])
                self.assertEqual(code, 2 if want == "JDEX-REQUIRED" else 0)

    def test_unmanaged_classes_get_nothing(self) -> None:
        for cls in ("unmanaged", "retired", "archived"):
            pol = self.policy(policy_doc([entry(cls)]), f"p-{cls}.json")
            self.assertEqual(self.decide(self.root, pol, AT_ENFORCEMENT)[:2], (0, []))

    def test_policy_unknown_and_fleet_compliance(self) -> None:
        missing = str(self.tmp / "absent-policy.json")
        code, jd, data = self.decide(self.root, missing, JUST_BEFORE)
        self.assertEqual((code, jd), (0, ["JDEX-POLICY-UNKNOWN"]))
        code, jd, _ = self.decide(self.root, missing, JUST_BEFORE, "--fleet-compliance")
        self.assertEqual((code, jd), (2, ["JDEX-POLICY-UNKNOWN"]))
        # Missing from a complete namespace is unknown, never "unmanaged".
        pol = self.policy(policy_doc([], complete=True), "complete.json")
        self.assertEqual(self.decide(self.root, pol, JUST_BEFORE)[1], ["JDEX-POLICY-UNKNOWN"])
        # Contradictory entries.
        pol = self.policy(policy_doc([entry("managed"), entry("unmanaged")]), "contradict.json")
        self.assertEqual(self.decide(self.root, pol, JUST_BEFORE)[1], ["JDEX-POLICY-UNKNOWN"])

    def test_last_known_good_cache_within_14_days(self) -> None:
        pol = self.policy(policy_doc([entry()]))
        xdg = self.tmp / "xdg"
        digest = "sha256:" + hashlib.sha256(Path(pol).read_bytes()).hexdigest()
        write(xdg, "atlas/fleet-policy.binding.json", json.dumps({"source": pol, "digest": digest}))
        env = {"XDG_CONFIG_HOME": str(xdg), "XDG_STATE_HOME": str(self.tmp / "state")}
        before = fleet_policy.parse_instant(NOW)
        with patch.dict(os.environ, env):
            state = fleet_policy.load_state(STORE_ID, None, self.root, before)
            self.assertEqual(state.source, "live")
        Path(pol).unlink()
        self.assertEqual(self.decide(self.root, None, (before + dt.timedelta(days=13)).isoformat(), env=env)[1], ["JDEX-MIGRATION-PENDING"])
        self.assertEqual(self.decide(self.root, None, (before + dt.timedelta(days=15)).isoformat(), env=env)[1], ["JDEX-POLICY-UNKNOWN"])
        self.assertEqual(status(self.root), "", "the policy cache must stay out of commits")

    def test_binding_precedence_env_and_host(self) -> None:
        pol = self.policy(policy_doc([entry()]))
        code, jd, _ = self.decide(self.root, None, JUST_BEFORE, env={"ATLAS_FLEET_POLICY": pol})
        self.assertEqual(jd, ["JDEX-MIGRATION-PENDING"])
        xdg = self.tmp / "xdg"
        write(xdg, "atlas/fleet-policy.binding.json", json.dumps({"source": pol}))
        code, jd, _ = self.decide(self.root, None, AT_ENFORCEMENT, env={"XDG_CONFIG_HOME": str(xdg)})
        self.assertEqual(jd, ["JDEX-REQUIRED"])
        write(xdg, "atlas/fleet-policy.binding.json", json.dumps({"source": pol, "digest": "sha256:" + "0" * 64}))
        self.assertEqual(self.decide(self.root, None, JUST_BEFORE, env={"XDG_CONFIG_HOME": str(xdg)})[1], ["JDEX-POLICY-UNKNOWN"])

    def test_unsafe_host_bindings_are_policy_unknown(self) -> None:
        policy = self.policy(policy_doc([entry("unmanaged")]))
        digest = "sha256:" + hashlib.sha256(Path(policy).read_bytes()).hexdigest()
        contents = json.dumps({"source": policy, "digest": digest})
        xdg = self.tmp / "xdg"
        host = xdg / "atlas" / fleet_policy.BINDING_NAME
        host.parent.mkdir(parents=True)
        env = {"XDG_CONFIG_HOME": str(xdg)}
        args = (self.root, None, AT_ENFORCEMENT, "--fleet-compliance")

        local = write(self.root, "binding.json", contents)
        host.symlink_to(local)
        for case in ("symlink", "dangling", "group writable", "world writable", "hard link"):
            with self.subTest(case=case):
                if case == "dangling":
                    local.unlink()
                elif case == "group writable":
                    host.unlink()
                    host.write_text(contents)
                    host.chmod(0o664)
                elif case == "world writable":
                    host.chmod(0o646)
                elif case == "hard link":
                    host.chmod(0o600)
                    os.link(host, local)
                code, findings, data = self.decide(*args, env=env)
                self.assertEqual((code, findings), (2, ["JDEX-POLICY-UNKNOWN"]))
                self.assertEqual(data["policy"]["classification"], "unknown")

        local.unlink()
        self.assertEqual(self.decide(*args, env=env)[2]["policy"]["classification"], "unmanaged")
        info = host.lstat()
        foreign = SimpleNamespace(st_uid=os.geteuid() + 1, st_mode=info.st_mode, st_nlink=info.st_nlink)
        lstat = Path.lstat
        with patch.dict(os.environ, env), patch.object(
            Path, "lstat", lambda path: foreign if path == host else lstat(path)
        ), patch.object(fleet_policy, "_load_source", side_effect=AssertionError("unsafe binding was used")):
            state = fleet_policy.load_state(STORE_ID, None, self.root, fleet_policy.parse_instant(AT_ENFORCEMENT))
        self.assertIsNotNone(state.unknown_reason)
        self.assertEqual(state.block()["classification"], "unknown")

    def test_regression_and_rollback_neutralisation(self) -> None:
        mid = "01JFR2V3K0A1B2C3D4E5F6G7H8"
        write(self.root, f".atlas/jdex-migration/{mid}.json", json.dumps({"migration_id": mid}))
        commit_all(self.root, "evidence")
        pol = self.policy(policy_doc([entry()]))
        self.assertEqual(self.decide(self.root, pol, JUST_BEFORE)[:2], (2, ["JDEX-REGRESSION"]))
        self.assertEqual(self.decide(self.root, str(self.tmp / "nope.json"), JUST_BEFORE)[1], ["JDEX-REGRESSION"])
        write(self.root, f".atlas/jdex-migration/{mid}.rollback.json", json.dumps({"rollback_of": mid}))
        self.assertEqual(self.decide(self.root, pol, JUST_BEFORE)[:2], (2, ["JDEX-REGRESSION"]))

    def test_managed_with_jdex_enabled_runs_rules_only(self) -> None:
        c = contract(self.root)
        c["capabilities"] = {"jdex": dict(JDEX_CAP)}
        set_contract(self.root, c)
        jdex_tree(self.root)
        commit_all(self.root, "jdex")
        pol = self.policy(policy_doc([entry()]))
        code, jd, data = self.decide(self.root, pol, AT_ENFORCEMENT)
        self.assertEqual((code, jd), (0, []), data["critical"])
        self.assertEqual(data["jdex"]["closed_ids"], 1)


class JdexRules(PolicyCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp, jdex=dict(JDEX_CAP))
        jdex_tree(self.root)
        commit_all(self.root, "jdex")

    def rule_codes(self, now: str = NOW) -> tuple[int, list[str]]:
        code, data = atlas_json("compile", "--root", str(self.root), "--now", now)
        return code, sorted(f.get("jd_code") for f in data["critical"] + data["warnings"] if f.get("code") == "JDEX-RULE")

    def test_clean_tree(self) -> None:
        self.assertEqual(self.rule_codes(), (0, []))

    def test_unstaged_listing_fails_closed(self) -> None:
        """Without a temporary listing nothing is checked: a blocking JD018, never a clean result."""
        from atlas_cli.core import jdex

        staging = self.tmp / "staging"
        staging.mkdir()
        full = OSError(28, "No space left on device")
        cases = {
            "mkdtemp": (patch("atlas_cli.core.jdex.tempfile.TemporaryDirectory", side_effect=full),),
            "write": (
                patch("atlas_cli.core.jdex.tempfile.TemporaryDirectory", partial(tempfile.TemporaryDirectory, dir=staging)),
                patch.object(Path, "write_text", side_effect=full),
            ),
        }
        for step, patches in cases.items():
            with self.subTest(step=step), ExitStack() as stack:
                for p in patches:
                    stack.enter_context(p)
                findings, info = jdex.run_rules(self.root, contract(self.root), now=fleet_policy.parse_now(NOW))
            self.assertEqual([(f["jd_code"], f["blocking"], f["msg"]) for f in findings],
                             [("JD018", True, "JD018: cannot stage the checker listing: No space left on device")])
            self.assertEqual(list(staging.iterdir()), [])
        self.assertEqual(self.rule_codes(), (0, []))

    def test_missing_registry_and_unregistered_folders(self) -> None:
        write(self.root, "10 Projects/10.13 Gamma/index.md", "# Gamma\n")
        git(self.root, "add", "10 Projects/10.13 Gamma")
        self.assertIn("JD009B", self.rule_codes()[1])
        write(self.root, "10 Projects/10.07 Bad/index.md", "# Bad\n")
        git(self.root, "add", "10 Projects/10.07 Bad")
        self.assertIn("JD006", self.rule_codes()[1])
        (self.root / REGISTRY_REL).unlink()
        code, jd = self.rule_codes()
        self.assertEqual(code, 2)
        self.assertIn("JD018", jd)

    def test_dated_level_and_inbox_age(self) -> None:
        write(self.root, "10 Projects/10.11 Alpha/misc/index.md", "# Misc\n")
        git(self.root, "add", "10 Projects/10.11 Alpha/misc")
        self.assertIn("JD008", self.rule_codes()[1])
        (self.root / "10 Projects/10.11 Alpha/misc/index.md").unlink()
        (self.root / "10 Projects/10.11 Alpha/misc").rmdir()
        write(self.root, "10 Projects/10.01 Inbox/note.txt", "triage me\n")
        (self.root / "10 Projects/10.01 Inbox/.keep").unlink()
        commit_all(self.root, "inbox")
        self.assertEqual(self.rule_codes("2026-12-21T00:00:00Z")[1], [])
        code, jd = self.rule_codes("2099-01-01T00:00:00Z")
        self.assertEqual((code, jd), (0, ["JD013"]))

    def test_capability_validation(self) -> None:
        c = contract(self.root)
        c["capabilities"]["jdex"]["profile"] = "0.2.0"
        set_contract(self.root, c)
        code, data = atlas_json("compile", "--root", str(self.root))
        self.assertIn("schema_v2", [f["id"] for f in data["critical"]])
        c["capabilities"]["jdex"]["profile"] = "0.1.1"
        c["capabilities"]["jdex"]["migrated_at"] = "2026-12-20"
        set_contract(self.root, c)
        code, data = atlas_json("compile", "--root", str(self.root))
        self.assertIn("schema_v2", [f["id"] for f in data["critical"]])


class Redirects(PolicyCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp)

    def red(self, entries: list[dict]) -> list[str]:
        write(self.root, ".atlas/redirects.yaml", yaml.safe_dump({"version": 1, "entries": entries}))
        code, data = atlas_json("compile", "--root", str(self.root), "--migration-check")
        return sorted({f.get("code") or f["id"] for f in data["critical"] + data["warnings"] if str(f.get("code", "")).startswith(("REDIRECT", "LINK"))})

    def e(self, src: str, dst: str, **kw) -> dict:
        return {"from": src, "to": dst, "moved_at": "2026-12-20", "reason": "renamed", **kw}

    def test_diagnostics(self) -> None:
        self.assertEqual(self.red([self.e("old/a.md", "notes/alpha.md")]), [])
        self.assertEqual(self.red([self.e("notes/alpha.md", "x/y.md")]), ["REDIRECT-ADDRESS-REUSE", "REDIRECT-DANGLING"])
        self.assertEqual(self.red([self.e("../a.md", "notes/alpha.md")]), ["REDIRECT-ESCAPE"])
        self.assertEqual(self.red([self.e("a.md", "b.md"), self.e("b.md", "a.md")]), ["REDIRECT-CYCLE"])
        chain = [self.e("c0.md", "c1.md"), self.e("c1.md", "notes/alpha.md")]
        self.assertEqual(self.red(chain), ["REDIRECT-CHAIN"])
        self.assertEqual(self.red([self.e("a.md", "10 Projects/10.01 Inbox/a.md")]), ["REDIRECT-DANGLING"])
        write(self.root, ".atlas/redirects.yaml", "version: [unclosed\n")
        code, data = atlas_json("compile", "--root", str(self.root))
        self.assertIn("REDIRECT-MALFORMED", [f.get("code") for f in data["critical"]])

    def test_resolution_follows_restore_and_hops(self) -> None:
        from atlas_cli.core import redirects

        write(self.root, ".atlas/redirects.yaml", yaml.safe_dump({"version": 1, "entries": [self.e("old", "notes"), self.e("older/a.md", "old/alpha.md")]}))
        self.assertEqual(redirects.resolve_path(self.root, "older/a.md"), "notes/alpha.md")
        self.assertEqual(redirects.resolve_path(self.root, "notes/alpha.md"), "notes/alpha.md")
        self.assertIsNone(redirects.resolve_path(self.root, "never/was.md"))

    def test_committed_redirect_identity_is_append_only(self) -> None:
        self.assertEqual(self.red([self.e("old", "notes")]), [])
        commit_all(self.root, "record redirect")
        self.assertEqual(self.red([self.e("old", "notes", reason="archived")]), ["REDIRECT-MALFORMED"])
        commit_all(self.root, "replace committed reason")
        self.assertEqual(self.red([self.e("old", "notes", reason="archived"), self.e("former", "notes")]), ["REDIRECT-MALFORMED"])
        commit_all(self.root, "append another redirect")
        self.assertEqual(self.red([self.e("old", "notes", reason="archived"), self.e("former", "notes")]), ["REDIRECT-MALFORMED"])
        self.assertEqual(self.red([]), ["REDIRECT-MALFORMED"])


class AtlasMv(PolicyCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp, raw=True, jdex=dict(JDEX_CAP))
        jdex_tree(self.root)
        rels = synthetic_capture(self.root, "10 Projects/10.11 Alpha", "cap", b"", representation="none", payload=b"payload\n")
        self.rels = rels
        derived_page(self.root, "10 Projects/10.11 Alpha/derived.md", rels["envelope"], rels["content_hash"])
        write(self.root, "10 Projects/10.11 Alpha/index.md", "# Alpha\n\n- [Plan](plan.md)\n- [Derived](derived.md)\n")
        write(self.root, "notes/alpha.md", page("Alpha", body="Links to [the plan](<../10 Projects/10.11 Alpha/plan.md>) for deterministic tests.\n"))
        commit_all(self.root, "fixture")
        self.assertEqual(atlas("compile", "--root", str(self.root), "--now", NOW).returncode, 0)

    def mv(self, *args: str) -> tuple[int, dict]:
        return atlas_json("mv", *args, "--root", str(self.root), "--now", NOW)

    def test_dry_run_leaves_tree_identical(self) -> None:
        before = tree(self.root)
        code, data = self.mv("10 Projects/10.11 Alpha/plan.md", "10 Projects/10.11 Alpha/2026-12 Plans/plan.md", "--dry-run")
        self.assertEqual(code, 0, data)
        self.assertEqual(tree(self.root), before)
        self.assertEqual(status(self.root), "")
        self.assertFalse((self.root / ".atlas/redirects.yaml").exists())

    def test_move_rewrites_links_and_redirects(self) -> None:
        code, data = self.mv("10 Projects/10.11 Alpha/plan.md", "10 Projects/10.11 Alpha/2026-12 Plans/plan.md")
        self.assertEqual(code, 0, data)
        self.assertIn("2026-12 Plans/plan.md", (self.root / "10 Projects/10.11 Alpha/index.md").read_text())
        self.assertIn("(<../10 Projects/10.11 Alpha/2026-12 Plans/plan.md>)", (self.root / "notes/alpha.md").read_text())
        red = yaml.safe_load((self.root / ".atlas/redirects.yaml").read_text())
        self.assertEqual(red["entries"][0]["from"], "10 Projects/10.11 Alpha/plan.md")
        self.assertEqual(git(self.root, "rev-list", "--count", "HEAD"), "3")
        self.assertEqual(status(self.root), "")
        self.assertEqual(atlas("compile", "--root", str(self.root), "--migration-check", "--now", NOW).returncode, 0)

    def test_raw_moves_as_identical_blobs_with_exclusive_payload(self) -> None:
        env_oid = git(self.root, "rev-parse", f"HEAD:{self.rels['envelope']}")
        dst = "10 Projects/10.12 Beta/" + Path(self.rels["envelope"]).name
        c = registry_text(closed=False)
        write(self.root, REGISTRY_REL, c)
        commit_all(self.root, "reopen beta")
        code, data = self.mv(self.rels["envelope"], dst)
        self.assertEqual(code, 0, data)
        self.assertEqual(git(self.root, "rev-parse", f"HEAD:{dst}"), env_oid)
        self.assertEqual({m["raw"] for m in data["moves"]}, {True})
        self.assertEqual(len(data["moves"]), 2, "the exclusive payload travels with its envelope")
        self.assertIn(dst, (self.root / "10 Projects/10.11 Alpha/derived.md").read_text())
        code, out = atlas_json("compile", "--root", str(self.root), "--verify-payloads", "--now", NOW)
        self.assertEqual(code, 0, out["critical"])

    def test_raw_rename_cannot_break_immutable_payload_stem(self) -> None:
        src = self.rels["envelope"]
        dst = src.replace("-cap-", "-renamed-")
        payload = self.rels["payload"]
        oid = git(self.root, "rev-parse", f"HEAD:{payload}")
        code, data = self.mv(src, dst)
        self.assertEqual(code, 3, data)
        self.assertIn("immutable payload stem", data["error"])
        self.assertTrue((self.root / src).is_file())
        self.assertFalse((self.root / dst).exists())
        self.assertEqual(git(self.root, "rev-parse", f"HEAD:{payload}"), oid)
        code, result = atlas_json("compile", "--root", str(self.root), "--verify-payloads")
        self.assertEqual(code, 0, result["critical"])

    def test_refusals(self) -> None:
        cases = [
            (("notes/alpha.md", "../escape.md"), 3),
            (("notes/alpha.md", "10 Projects/10.13 Gamma/alpha.md"), 3),
            (("notes/alpha.md", "10 Projects/10.07 Bad/alpha.md"), 3),
            (("notes/alpha.md", "10 Projects/10.11 Alpha/misc/deep/alpha.md"), 3),
            (("notes/alpha.md", "notes/index.md"), 3),
            (("notes/missing.md", "notes/x.md"), 3),
            (("CONTRACT.json", "x/CONTRACT.json"), 3),
        ]
        for args, want in cases:
            with self.subTest(args=args):
                before = tree(self.root)
                self.assertEqual(self.mv(*args)[0], want)
                self.assertEqual(tree(self.root), before)
                self.assertEqual(status(self.root), "")
        self.assertEqual(atlas("mv", "notes/alpha.md", "x.md", "--reason", "bogus", "--root", str(self.root)).returncode, 2)

    def test_dirty_tree_and_lock_busy(self) -> None:
        write(self.root, "notes/alpha.md", page("Alpha changed"))
        self.assertEqual(self.mv("notes/alpha.md", "10 Projects/10.11 Alpha/alpha.md")[0], 5)
        git(self.root, "checkout", "--", "notes/alpha.md")
        write(self.root, ".atlas-upgrade.lock", "other-writer token\n")
        self.assertEqual(self.mv("notes/alpha.md", "10 Projects/10.11 Alpha/alpha.md")[0], 5)

    def test_failed_validation_restores_base(self) -> None:
        c = contract(self.root)
        c["capabilities"]["jdex"]["enabled"] = False
        set_contract(self.root, c)
        commit_all(self.root, "jdex off for this case")
        before = tree(self.root)
        # Leaving notes/ with concept pages but no index.md is a blocking compile warning (exit 1 > 0).
        code, data = self.mv("notes/index.md", "loose/index.md")
        self.assertEqual(code, 4, data)
        self.assertIn("compile --migration-check failed", data["error"])
        self.assertEqual(tree(self.root), before)
        self.assertEqual(status(self.root), "")
        self.assertTrue((self.root / "notes/index.md").is_file())
        self.assertFalse((self.root / "loose").exists())
        self.assertFalse((self.root / ".atlas/redirects.yaml").exists())

    def test_preexisting_warning_does_not_waive_staged_gate(self) -> None:
        write(self.root, "unlisted/note.md", page("No index"))
        commit_all(self.root, "blocking warning")
        self.assertEqual(atlas("compile", "--root", str(self.root), "--now", NOW).returncode, 1)
        before = git(self.root, "rev-parse", "HEAD")
        code, result = self.mv("10 Projects/10.11 Alpha/plan.md", "10 Projects/10.11 Alpha/renamed.md")
        self.assertEqual(code, 4, result)
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), before)
        self.assertEqual(status(self.root), "")

    def test_shared_capture_cannot_leave_its_consumers(self) -> None:
        derived_page(self.root, "notes/other.md", self.rels["envelope"], self.rels["content_hash"])
        commit_all(self.root, "second consumer")
        code, data = self.mv(self.rels["envelope"], "10 Projects/10.11 Alpha/2026 Docs/" + Path(self.rels["envelope"]).name)
        self.assertEqual(code, 3, data)
        self.assertIn("canonical home", data["error"])

    def test_address_reuse_and_restore(self) -> None:
        original = "10 Projects/10.11 Alpha/plan.md"
        renamed = "10 Projects/10.11 Alpha/alpha.md"
        self.assertEqual(self.mv(original, renamed)[0], 0)
        write(self.root, original, page("Impostor"))
        commit_all(self.root, "reuse")
        code, data = atlas_json("compile", "--root", str(self.root), "--now", NOW)
        self.assertIn("REDIRECT-ADDRESS-REUSE", [f.get("code") for f in data["critical"]])
        git(self.root, "rm", "-q", original)
        commit_all(self.root, "undo reuse")
        self.assertEqual(self.mv(renamed, original)[0], 3)
        code, data = self.mv(renamed, original, "--restore")
        self.assertEqual(code, 0, data)
        red = yaml.safe_load((self.root / ".atlas/redirects.yaml").read_text())["entries"]
        self.assertEqual(red[0]["restored_at"], "2026-12-20")
        self.assertEqual(red[-1]["reason"], "restored")

    def test_move_refuses_unreadable_consumer(self) -> None:
        consumer_id = "example.org/test-owner/consumer"
        consumer = make_store(self.tmp, "consumer", atlas_id=consumer_id)
        write(consumer, "notes/alpha.md", b"invalid \xff")
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": STORE_ID, "path": "store", "ref": "atlas"},
            {"id": consumer_id, "path": "consumer", "ref": "atlas"},
        ]}))
        code, result = self.mv("notes/alpha.md", "10 Projects/10.11 Alpha/alpha.md")
        self.assertEqual((code, result["code"]), (3, "JDEX-LINK-UNRESOLVED"))
        self.assertEqual(status(self.root), "")

    def test_inbound_reference_blocks_inbox(self) -> None:
        proj = self.tmp
        consumer = make_store(proj, "consumer", atlas_id="example.org/test-owner/consumer")
        write(consumer, "notes/alpha.md", page("Consumer", body=f"See atlas://{STORE_ID}/notes/alpha.md for the producer page in tests.\n"))
        commit_all(consumer, "ref")
        (proj / "atlas-mesh.json").write_text(json.dumps({"version": 1, "stores": [{"id": STORE_ID, "path": "store", "ref": "atlas"}, {"id": "example.org/test-owner/consumer", "path": "consumer", "ref": "atlas"}]}))
        code, data = self.mv("notes/alpha.md", "10 Projects/10.01 Inbox/alpha.md")
        self.assertEqual(code, 3, data)
        self.assertEqual(data["code"], "LINK-INTO-INBOX")
        code, data = self.mv("notes/alpha.md", "10 Projects/10.11 Alpha/alpha.md")
        self.assertEqual(code, 0, data)
        self.assertEqual(data["unresolved"], [])


class Migration(PolicyCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp, raw=True)
        rels = synthetic_capture(self.root, "notes", "cap", b"migration evidence line\n")
        derived_page(self.root, "notes/derived.md", rels["envelope"], rels["content_hash"])
        write(self.root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
        write(self.root, "inbox-item.md", page("Loose", body="A loose page that the steward could not place yet in tests.\n"))
        write(self.root, "index.md", "# Store\n\n- [Notes](notes/index.md)\n- [Loose](inbox-item.md)\n")
        commit_all(self.root, "legacy layout")
        self.remote = migration_origin(self.root)
        self.raw_oids = sorted(git(self.root, "rev-parse", f"HEAD:{p}") for p in (rels["envelope"], rels["receipt"]))
        self.raw_name = Path(rels["envelope"]).name
        self.draft = self.tmp / "draft-jdex.md"
        self.draft.write_text(registry_text(closed=False), encoding="utf-8")
        self.mapping = self.tmp / "mapping.jsonl"
        self.mapping.write_text(json.dumps({"src": "notes", "id": "10.11", "legacy": True}) + "\n" + json.dumps({"src": "inbox-item.md", "inbox": "10"}) + "\n")
        self.out = self.tmp / "plans"

    def plan(self, *extra: str) -> tuple[int, dict]:
        return atlas_json("jdex", "migrate", "--dry-run", "--root", str(self.root), "--jdex", str(self.draft), "--mapping", str(self.mapping), "--out", str(self.out), "--now", NOW, *extra)

    def apply(self, plan_path: str, *extra: str) -> tuple[int, dict]:
        return atlas_json("jdex", "migrate", "--apply", plan_path, "--root", str(self.root), "--approved-by", "test-steward", "--staging", str(self.tmp / "staging"), "--now", NOW, *extra)

    def _plan_and_apply(self) -> tuple[str, str]:
        code, plan = self.plan()
        self.assertEqual(code, 0, plan)
        code, applied = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, applied)
        return plan["migration_id"], plan["base_revision"]

    def _reset_migration_store(self, name: str) -> None:
        self.root = make_store(self.tmp, name, raw=True)
        rels = synthetic_capture(self.root, "notes", "cap", b"migration evidence line\n")
        derived_page(self.root, "notes/derived.md", rels["envelope"], rels["content_hash"])
        write(self.root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
        write(self.root, "inbox-item.md", page("Loose"))
        write(self.root, "index.md", "# Store\n\n- [Notes](notes/index.md)\n- [Loose](inbox-item.md)\n")
        commit_all(self.root, "legacy layout")
        self.remote = migration_origin(self.root)
        self.draft = self.tmp / f"{name}-draft-jdex.md"
        self.draft.write_text(registry_text(closed=False), encoding="utf-8")
        self.mapping = self.tmp / f"{name}-mapping.jsonl"
        self.mapping.write_text(
            json.dumps({"src": "notes", "id": "10.11", "legacy": True}) + "\n"
            + json.dumps({"src": "inbox-item.md", "inbox": "10"}) + "\n"
        )
        self.out = self.tmp / f"{name}-plans"

    def _kill_publish_after(self, mid: str, point: str) -> None:
        import textwrap

        marker = self.tmp / f"{point}.ready"
        script = textwrap.dedent(
            """
            import os
            import time
            from pathlib import Path
            from atlas_cli.commands import jdex_cmd
            from atlas_cli.core import gitcmd, receipts
            receipts.FLEET_HOST_SHA256 = os.environ["TEST_HOST_SHA256"]
            real = gitcmd.git
            point = os.environ["STOP_POINT"]
            marker = Path(os.environ["STOP_MARKER"])
            def stop_after(root, *args, **kwargs):
                result = real(root, *args, **kwargs)
                hit = (point == "p-wt" and args[:2] == ("worktree", "add")) or (
                    point == "p-merge" and args and args[0] == "merge" and "--ff-only" in args
                )
                if hit:
                    marker.write_text("ready")
                    while True:
                        time.sleep(1)
                return result
            gitcmd.git = stop_after
            result = jdex_cmd.migrate_publish(
                os.environ["MIGRATION_ID"], os.environ["STORE_ROOT"], False, True, now=os.environ["TEST_NOW"]
            )
            print("publish exit", result, flush=True)
            """
        )
        env = {
            **os.environ,
            "PYTHONPATH": str(Path(__file__).resolve().parent),
            "STOP_POINT": point,
            "STOP_MARKER": str(marker),
            "MIGRATION_ID": mid,
            "STORE_ROOT": str(self.root),
            "TEST_NOW": NOW,
            "TEST_HOST_SHA256": TEST_HOST_SHA256,
        }
        process = subprocess.Popen([sys.executable, "-c", script], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        try:
            deadline = dt.datetime.now().timestamp() + 30
            while not marker.exists() and process.poll() is None and dt.datetime.now().timestamp() < deadline:
                time.sleep(0.02)
            if not marker.exists() and process.poll() is not None:
                stdout, stderr = process.communicate()
                self.fail(f"child did not reach {point}; exit={process.returncode}; stdout={stdout!r}; stderr={stderr!r}")
            self.assertTrue(marker.exists(), f"child did not reach {point}; exit={process.poll()}")
        finally:
            if process.poll() is None:
                process.kill()
            process.wait(timeout=10)

    def _kill_apply_after_worktree_add(self, plan_file: str) -> None:
        import textwrap

        marker = self.tmp / "apply-worktree.ready"
        script = textwrap.dedent(
            """
            import os
            import time
            from pathlib import Path
            from atlas_cli.commands import jdex_cmd
            from atlas_cli.core import gitcmd, receipts
            receipts.FLEET_HOST_SHA256 = os.environ["TEST_HOST_SHA256"]
            real = gitcmd.git
            def stop_after(root, *args, **kwargs):
                result = real(root, *args, **kwargs)
                if args[:2] == ("worktree", "add"):
                    Path(os.environ["STOP_MARKER"]).write_text("ready")
                    while True:
                        time.sleep(1)
                return result
            gitcmd.git = stop_after
            jdex_cmd.migrate_apply(
                os.environ["PLAN_FILE"], os.environ["STORE_ROOT"], "test-steward",
                os.environ["STAGING"], False, os.environ["TEST_NOW"], True,
            )
            """
        )
        env = {
            **os.environ,
            "PYTHONPATH": str(Path(__file__).resolve().parent),
            "STOP_MARKER": str(marker),
            "PLAN_FILE": plan_file,
            "STORE_ROOT": str(self.root),
            "STAGING": str(self.tmp / "staging"),
            "TEST_NOW": NOW,
            "TEST_HOST_SHA256": TEST_HOST_SHA256,
        }
        process = subprocess.Popen([sys.executable, "-c", script], env=env)
        try:
            deadline = dt.datetime.now().timestamp() + 30
            while not marker.exists() and process.poll() is None and dt.datetime.now().timestamp() < deadline:
                time.sleep(0.02)
            self.assertTrue(marker.exists(), f"apply child did not reach worktree add; exit={process.poll()}")
        finally:
            if process.poll() is None:
                process.kill()
            process.wait(timeout=10)

    def test_plan_shape_and_rules(self) -> None:
        code, plan = self.plan()
        self.assertEqual(code, 0, plan)
        for key in ("plan_version", "migration_id", "store_key", "base_revision", "generated_at", "tool_version", "confidentiality_boundary", "jdex_registry_digest", "allocation", "legacy_units", "moves", "inbox", "triage", "link_impact", "blockers", "expected_redirects", "digest"):
            self.assertIn(key, plan)
        self.assertRegex(plan["migration_id"], r"^[0-9A-HJKMNP-TV-Z]{26}$")
        self.assertEqual(plan["moves"][0], {"from": "notes", "to": "10 Projects/10.11 Alpha", "kind": "folder", "raw": False, "blob_oid": git(self.root, "rev-parse", "HEAD:notes")})
        self.assertEqual(plan["moves"][1]["to"], "10 Projects/10.01 Inbox/inbox-item.md")
        self.assertEqual(plan["legacy_units"], [{"src": "notes", "id": "10.11", "legacy": True}])
        self.assertEqual(plan["expected_redirects"], 2, "a local Inbox move preserves its former address")
        from atlas_cli.commands.jdex_cmd import plan_digest

        saved = json.loads(Path(plan["plan_path"]).read_text())
        self.assertEqual(saved["digest"], plan_digest(saved))
        self.assertEqual(status(self.root), "", "planning never writes inside the store")
        self.assertEqual(atlas_json("jdex", "migrate", "--dry-run", "--root", str(self.root), "--jdex", str(self.draft), "--out", str(self.root / "plans"))[0], 2)

    def test_blockers_and_triage(self) -> None:
        self.mapping.write_text(
            "\n".join(
                json.dumps(r)
                for r in (
                    {"src": "notes", "id": "10.99"},
                    {"src": "CONTRACT.json", "id": "10.11"},
                    {"src": "notes", "triage": "unplaceable legacy folder"},
                    {"src": "notes/alpha.md", "id": "10.12"},
                    {"src": "notes/derived.md", "id": "10.12", "to": "10 Projects/10.12 Beta/alpha.md"},
                )
            )
        )
        code, plan = self.plan()
        self.assertEqual(code, 1)
        got = sorted(b["code"] for b in plan["blockers"])
        self.assertEqual(got, ["PLAN-COLLISION", "PLAN-RESERVED-ADDRESS", "PLAN-UNVERIFIED-DEPENDENCY"])
        self.assertEqual(plan["triage"][0]["src"], "notes")

    def test_missing_and_partial_placements_are_not_ready_to_apply(self) -> None:
        for mapping, expected in (("", {"notes", "inbox-item.md"}), (self.mapping.read_text().splitlines()[0], {"inbox-item.md"})):
            self.mapping.write_text(mapping)
            code, plan = self.plan()
            self.assertEqual(code, 1, plan)
            self.assertEqual({item["src"] for item in plan["triage"]}, expected)
            self.assertEqual(self.apply(plan["plan_path"])[0], 3)

    def test_apply_publish_verify_and_idempotence(self) -> None:
        code, plan = self.plan()
        base = git(self.root, "rev-parse", "HEAD")
        code, applied = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, applied)
        mid = plan["migration_id"]
        self.assertEqual(applied["compliance_state"], "migrated")
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), base, "--apply never touches the atlas branch")
        self.assertEqual(git(self.root, "rev-parse", f"atlas-migration/pre-jdex-{mid}^{{commit}}"), base)
        self.assertTrue(git(self.root, "rev-parse", f"refs/heads/atlas-migration/{mid}"))
        self.assertEqual(status(self.root), "")
        code, pub = atlas_json("jdex", "migrate", "--publish", f".atlas/jdex-migration/{mid}.json", "--root", str(self.root))
        self.assertEqual(code, 0, pub)
        self.assertTrue(pub["pushed"])
        self.assertEqual(git(self.root, "ls-remote", "origin", "refs/heads/atlas").split()[0], pub["commit"])
        self.assertEqual(git(self.root, "ls-remote", "origin", f"refs/tags/{applied['baseline_tag']}").split()[0], base)
        self.assertEqual(git(self.root, "ls-remote", "origin", "refs/atlas-lock/migration"), "")
        c = contract(self.root)
        self.assertEqual(c["atlas_release"], "0.14.0")
        self.assertEqual(c["capabilities"]["jdex"]["migration_receipt"], f".atlas/jdex-migration/{mid}.json")
        self.assertEqual(c["capabilities"]["jdex"]["migrated_at"], "2026-12-20")
        receipt = json.loads((self.root / f".atlas/jdex-migration/{mid}.json").read_text())
        self.assertEqual(receipt["approved_by"], "test-steward")
        self.assertEqual(receipt["published_revision"], git(self.root, "rev-parse", "HEAD~1"))
        red = yaml.safe_load((self.root / ".atlas/redirects.yaml").read_text())["entries"]
        self.assertEqual({(e["from"], e["reason"], e["migration_id"]) for e in red},
                         {("notes", "jdex-migration", mid), ("inbox-item.md", "jdex-migration", mid)})
        moved = sorted(git(self.root, "rev-parse", f"HEAD:{p}") for p in git(self.root, "ls-files", "*.raw.md", ".atlas/receipts").splitlines())
        self.assertEqual(moved, self.raw_oids, "raw blobs are byte-identical after migration")
        self.assertIn("10 Projects/10.11 Alpha/", (self.root / "index.md").read_text())
        code, data = atlas_json("compile", "--root", str(self.root), "--migration-check", "--verify-payloads", "--now", NOW)
        self.assertEqual(code, 0, data["critical"] + data["warnings"])
        code, ver = atlas_json("jdex", "verify", mid, "--root", str(self.root))
        self.assertEqual(code, 0, ver)
        code, again = self.plan()
        self.assertEqual((code, again["moves"], again["inbox"], again["triage"]), (0, [], [], []))
        code, again = atlas_json("jdex", "migrate", "--dry-run", "--root", str(self.root), "--now", NOW)
        self.assertEqual((code, again["moves"]), (0, []))

    def test_verify_binds_baseline_and_original_migration_receipt(self) -> None:
        mid, base = self._plan_and_apply()
        code, published = atlas_json(
            "jdex", "migrate", "--publish", mid, "--root", str(self.root), "--now", NOW,
        )
        self.assertEqual(code, 0, published)
        data = json.loads((self.root / f".atlas/jdex-migration/{mid}.json").read_text())
        tampered = {**data, "approved_by": "other-steward"}
        invalid = jdex_cmd._verify_migration(self.root, mid, tampered)
        self.assertFalse(invalid["ok"])
        self.assertIn("migration receipt differs from its original committed receipt", invalid["problems"])
        tag = f"atlas-migration/pre-jdex-{mid}"
        git(self.root, "tag", "-d", tag)
        code, result = atlas_json("jdex", "verify", mid, "--root", str(self.root))
        self.assertEqual(code, 4)
        self.assertTrue(any("baseline tag is missing" in problem for problem in result["problems"]), result)
        git(self.root, "tag", tag, base)
        self.assertEqual(atlas_json("jdex", "verify", mid, "--root", str(self.root))[0], 0)

    def test_publish_recovers_p_release_and_p_unlock_interruption(self) -> None:
        mid, _ = self._plan_and_apply()
        real_release = migration_refs.release

        def stop_after_release(root: Path, migration_id: str, digest: str, *, local_deleted: bool) -> None:
            oid = migration_refs.owned_lock(root, migration_id, digest)
            gitcmd.git(root, "push", "-q", f"--force-with-lease={migration_refs.LOCK}:{oid}",
                       "origin", f":{migration_refs.LOCK}")
            if local_deleted:
                gitcmd.git(root, "update-ref", "-d", f"refs/atlas-client-lock/{migration_id}", oid)
            raise SystemExit("injected restart")

        for local_deleted in (False, True):
            if local_deleted:
                self._reset_migration_store("unlock-store")
                mid, _ = self._plan_and_apply()
            if local_deleted:
                def interrupt(root: Path, migration_id: str, digest: str) -> None:
                    real_release(root, migration_id, digest)
                    raise SystemExit("injected restart")
            else:
                def interrupt(root: Path, migration_id: str, digest: str) -> None:
                    stop_after_release(root, migration_id, digest, local_deleted=False)
            with self.subTest(local_deleted=local_deleted):
                with patch.object(migration_refs, "release", side_effect=interrupt):
                    with self.assertRaises(SystemExit):
                        jdex_cmd.migrate_publish(mid, str(self.root), False, True, now=NOW)
                code, recovered = atlas_json(
                    "jdex", "migrate", "--publish", mid, "--root", str(self.root), "--now", NOW,
                )
                self.assertEqual(code, 0, recovered)
                self.assertTrue(recovered.get("recovered"), recovered)
                code, rollback = atlas_json(
                    "jdex", "migrate", "--rollback", mid, "--root", str(self.root), "--now", NOW,
                )
                self.assertEqual(code, 0, rollback)

    def test_publish_retry_removes_worktrees_after_p_wt_and_p_merge(self) -> None:
        import shutil

        mid, _ = self._plan_and_apply()
        for point in ("p-wt", "p-merge"):
            with self.subTest(point=point):
                self._kill_publish_after(mid, point)
                marker = jdex_cmd._publish_worktree_marker(self.root, mid)
                self.assertEqual(
                    json.loads(marker.read_text()),
                    {
                        "store": str(self.root.resolve()),
                        "migration_id": mid,
                        "worktree": str(jdex_cmd._publish_worktree_path(self.root, mid)),
                    },
                )
                code, result = atlas_json(
                    "jdex", "migrate", "--publish", mid, "--root", str(self.root), "--now", NOW,
                )
                self.assertEqual(code, 0, result)
                worktrees = git(self.root, "worktree", "list", "--porcelain").split("worktree ")
                self.assertEqual(len([line for line in worktrees if line.strip()]), 1)
                common = Path(git(self.root, "rev-parse", "--absolute-git-dir"))
                records = list((common / "worktrees").glob("*")) if (common / "worktrees").is_dir() else []
                self.assertEqual(records, [])
                candidate = ingest_workspace.checkout(self.root, self.tmp)
                shutil.rmtree(candidate)
                if point == "p-wt":
                    self._reset_migration_store("merge-store")
                    mid, _ = self._plan_and_apply()

    def test_publish_requires_a_private_worktree_parent(self) -> None:
        import stat

        mid, _ = self._plan_and_apply()
        parent = jdex_cmd._publish_worktree_path(self.root, mid).parent
        marker = jdex_cmd._publish_worktree_marker(self.root, mid)
        decoy = self.tmp / "decoy"
        decoy.mkdir(mode=0o700)
        head = git(self.root, "rev-parse", "HEAD")
        remote = git(self.root, "ls-remote", "origin", "refs/heads/atlas")

        def publish() -> tuple[int, dict]:
            out = StringIO()
            with redirect_stdout(out):
                code = jdex_cmd.migrate_publish(mid, str(self.root), False, True, now=NOW)
            return code, json.loads(out.getvalue())

        def refused(code: int, result: dict) -> None:
            self.assertEqual(code, 4, result)
            self.assertIn("not a private directory owned by this user", result["error"])
            self.assertIsNone(result.get("code"))
            self.assertFalse(marker.exists() or marker.is_symlink())
            self.assertEqual(git(self.root, "rev-parse", "HEAD"), head)
            self.assertEqual(git(self.root, "ls-remote", "origin", "refs/heads/atlas"), remote)

        parent.symlink_to(decoy, target_is_directory=True)
        try:
            refused(*publish())
            self.assertEqual(list(decoy.iterdir()), [])
        finally:
            parent.unlink()
        for mode in (0o755, 0o777):
            with self.subTest(mode=oct(mode)):
                parent.mkdir()
                try:
                    parent.chmod(mode)
                    refused(*publish())
                    self.assertEqual(list(parent.iterdir()), [])
                    self.assertEqual(stat.S_IMODE(parent.stat().st_mode), mode)
                finally:
                    parent.rmdir()
        umask = os.umask(0o277)
        try:
            with patch.object(jdex_cmd.os, "getuid", return_value=os.getuid() + 1):
                refused(*publish())
        finally:
            os.umask(umask)
        # The refused run still created the parent for this user, 0700 whatever the umask; a retry reuses it.
        self.assertEqual(stat.S_IMODE(os.lstat(parent).st_mode), 0o700)
        modes = []
        real_git = gitcmd.git

        def spy(root, *args, **kwargs):
            if args[:2] == ("worktree", "add"):
                modes.append(stat.S_IMODE(os.lstat(parent).st_mode))
            return real_git(root, *args, **kwargs)

        with patch.object(gitcmd, "git", spy):
            code, result = publish()
        self.assertEqual(code, 0, result)
        self.assertEqual(modes, [0o700])
        self.assertFalse(parent.exists())
        self.assertFalse(marker.exists())

    def test_apply_resume_removes_abandoned_staging_worktree(self) -> None:
        code, plan = self.plan()
        self.assertEqual(code, 0, plan)
        self._kill_apply_after_worktree_add(plan["plan_path"])
        code, result = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, result)
        worktrees = git(self.root, "worktree", "list", "--porcelain").split("worktree ")
        self.assertEqual(len([line for line in worktrees if line.strip()]), 1)
        common = Path(git(self.root, "rev-parse", "--absolute-git-dir"))
        records = list((common / "worktrees").glob("*")) if (common / "worktrees").is_dir() else []
        self.assertEqual(records, [])

    def test_migration_gates_require_zero_and_forward_policy_and_clock(self) -> None:
        _, plan = self.plan()
        mid = plan["migration_id"]
        root = str(self.root)
        policy = self.policy(policy_doc([entry()]))

        def refuse(operation, *args):
            before = git(self.root, "rev-parse", "HEAD")
            remote = git(self.root, "ls-remote", "origin", "refs/heads/atlas")
            for code in (1, 2):
                with self.subTest(operation=operation.__name__, code=code), redirect_stdout(StringIO()), \
                        patch.object(mv, "_compile_exit", return_value=(code, [])) as gate, \
                        patch.object(gitcmd, "git", wraps=gitcmd.git) as calls:
                    self.assertEqual(operation(*args, fleet_policy_src=policy, now=NOW, as_json=True), 4)
                    self.assertEqual(gate.call_args.args[1:], (policy, NOW))
                    self.assertFalse(any(c.args[1] == "commit" for c in calls.call_args_list))
                    self.assertEqual(git(self.root, "rev-parse", "HEAD"), before)
                    self.assertEqual(git(self.root, "ls-remote", "origin", "refs/heads/atlas"), remote)
                    self.assertEqual(status(self.root), "")

        refuse(jdex_cmd.migrate_apply, plan["plan_path"], root, "test-steward", None, False)
        self.assertEqual(self.apply(plan["plan_path"])[0], 0)
        refuse(jdex_cmd.migrate_publish, mid, root, False)
        self.assertEqual(atlas_json("jdex", "migrate", "--publish", mid, "--root", root, "--now", NOW)[0], 0)
        refuse(jdex_cmd.migrate_rollback, mid, root, False, False)

    def test_publish_requires_origin_and_atlas_checkout(self) -> None:
        _, plan = self.plan()
        self.assertEqual(self.apply(plan["plan_path"])[0], 0)
        base = git(self.root, "rev-parse", "HEAD")
        git(self.root, "switch", "-q", "-c", "other")
        args = ("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root))
        code, result = atlas_json(*args)
        self.assertEqual(code, 4, result)
        self.assertEqual(git(self.root, "ls-remote", "origin", "refs/heads/other"), "")
        git(self.root, "switch", "-q", "atlas")
        git(self.root, "remote", "remove", "origin")
        code, result = atlas_json(*args)
        self.assertEqual(code, 4, result)
        self.assertNotIn("published_revision", result)
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), base)

    def test_cutover_excludes_another_checkout_and_requires_lfs_coverage(self) -> None:
        _, plan = self.plan()
        self.assertEqual(self.apply(plan["plan_path"])[0], 0)
        other = self.tmp / "other"
        git(self.root, "clone", "-qb", "atlas", str(self.remote), str(other))
        held = migration_refs.remote_oid(self.root, migration_refs.LOCK)
        for migration_id in (jdex_cmd.ulid(), plan["migration_id"]):
            with self.assertRaises(gitcmd.GitError):
                migration_refs.acquire(other, migration_id, plan["digest"])
        self.assertEqual(migration_refs.remote_oid(other, migration_refs.LOCK), held)
        write(other, "legacy.bin", b"version https://git-lfs.github.com/spec/v1\noid sha256:" + b"a" * 64 + b"\nsize 5\n")
        revision = commit_all(other, "existing LFS")
        with self.assertRaisesRegex(gitcmd.GitError, "LFS backup"):
            migration_refs.confirm_coverage(other, STORE_ID, revision)

    def test_hard_stop_apply_resumes_only_the_same_plan(self) -> None:
        _, plan = self.plan()
        mid = plan["migration_id"]
        script = """
import os, sys
from atlas_cli.commands import jdex_cmd
from atlas_cli.core import gitcmd, receipts

point, plan, root, staging, now, receipts.FLEET_HOST_SHA256 = sys.argv[1:]
run = gitcmd.git
def stop(path, *args, **kw):
    result = run(path, *args, **kw)
    if (args[0] == point and args[1] != 'list') or (args[0] == 'update-ref' and args[1].startswith(point)):
        os._exit(81)
    return result
gitcmd.git = stop
sys.exit(jdex_cmd.migrate_apply(plan, root, 'test-steward', staging, False, now, True))
"""
        lock = self.root / ".atlas-upgrade.lock"
        for point in ("refs/atlas-client-lock/", "push", "worktree", "commit", "refs/heads/atlas-migration/"):
            with self.subTest(point=point):
                proc = subprocess.run([sys.executable, "-c", script, point, plan["plan_path"], str(self.root),
                                       str(self.tmp / "staging"), NOW, TEST_HOST_SHA256], cwd=Path(__file__).parent,
                                      capture_output=True, text=True, timeout=60)
                self.assertEqual(proc.returncode, 81, proc.stdout + proc.stderr)
                self.assertEqual(git(self.root, "rev-parse", "HEAD"), plan["base_revision"])
                self.assertTrue(lock.exists())
                if point == "commit":
                    interrupted_tree = tree(next((self.tmp / "staging").iterdir()))
        owner = lock.read_bytes()
        held = migration_refs.remote_oid(self.root, migration_refs.LOCK)
        other = json.loads(Path(plan["plan_path"]).read_text())
        other["generated_at"] = JUST_BEFORE
        other["digest"] = jdex_cmd.plan_digest(other)
        other_path = write(self.tmp, "other-plan.json", json.dumps(other))
        self.assertEqual(self.apply(str(other_path))[0], 5)
        self.assertEqual(lock.read_bytes(), owner)
        staged = git(self.root, "rev-parse", f"refs/heads/atlas-migration/{mid}")
        self.assertEqual(git(self.root, "rev-parse", f"{staged}^{{tree}}"), interrupted_tree)
        code, applied = self.apply(plan["plan_path"])
        self.assertEqual((code, applied.get("commit")), (0, staged), applied)
        self.assertEqual(migration_refs.remote_oid(self.root, migration_refs.LOCK), held)
        self.assertFalse(lock.exists())
        self.assertEqual(list((self.tmp / "staging").iterdir()), [])
        self.assertEqual(git(self.root, "worktree", "list", "--porcelain").count("worktree "), 1)
        self.assertEqual(self.apply(str(other_path))[0], 4)
        self.assertEqual(git(self.root, "rev-parse", f"refs/heads/atlas-migration/{mid}"), staged)
        self.assertEqual(migration_refs.remote_oid(self.root, migration_refs.LOCK), held)
        self.assertEqual(atlas_json("jdex", "migrate", "--publish", mid, "--root", str(self.root), "--now", NOW)[0], 0)

    def test_apply_cannot_reclaim_live_writer_even_for_same_plan(self) -> None:
        from atlas_cli.core import schema_upgrade

        _, plan = self.plan()
        acquire = schema_upgrade.acquire_store_lock

        def competing(path, tag, **kwargs):
            lock = acquire(path, tag, **kwargs)
            self.assertEqual(self.apply(plan["plan_path"])[0], 5)
            self.assertEqual(lock.path.read_text(), lock.content)
            return lock

        with patch.object(schema_upgrade, "acquire_store_lock", side_effect=competing), redirect_stdout(StringIO()):
            code = jdex_cmd.migrate_apply(plan["plan_path"], str(self.root), "test-steward", None, False, NOW, True)
        self.assertEqual(code, 0)

    def test_fetched_tip_and_post_push_consumers_gate_validation(self) -> None:
        for failure in ("tip", "consumer", "fetch"):
            with self.subTest(failure=failure):
                self.root = make_store(self.tmp, failure)
                migration_origin(self.root)
                self.mapping.write_text(json.dumps({"src": "notes", "id": "10.11", "legacy": True}) + "\n")
                _, plan = self.plan()
                self.assertEqual(self.apply(plan["plan_path"])[0], 0)
                read = gitcmd.out
                run = gitcmd.git

                def fetch(path, *args, **kwargs):
                    if failure == "fetch" and args[0] == "fetch":
                        raise gitcmd.GitError("fetch interrupted")
                    return run(path, *args, **kwargs)

                def fetched(path, *args, **kwargs):
                    if failure == "tip" and args == ("rev-parse", "FETCH_HEAD"):
                        return plan["base_revision"]
                    return read(path, *args, **kwargs)

                output = StringIO()
                with redirect_stdout(output), patch.object(gitcmd, "out", side_effect=fetched), \
                        patch.object(gitcmd, "git", side_effect=fetch), \
                        patch.object(jdex_cmd, "_consumer_problems", side_effect=[[], ["JDEX-LINK-UNRESOLVED"]]):
                    code = jdex_cmd.migrate_publish(plan["migration_id"], str(self.root), False, True, now=NOW)
                self.assertEqual(code, 3 if failure == "consumer" else 4, output.getvalue())
                self.assertNotIn("validated", output.getvalue())
                self.assertIn("retry --publish", output.getvalue())
                self.assertTrue(migration_refs.remote_oid(self.root, migration_refs.LOCK))
                publication = migration_refs.remote_oid(self.root, migration_refs.ATLAS)
                self.assertEqual(git(self.root, "rev-parse", "HEAD"), publication)
                with patch.object(gitcmd, "git", wraps=run) as calls, redirect_stdout(StringIO()):
                    code = jdex_cmd.migrate_publish(plan["migration_id"], str(self.root), False, True, now=NOW)
                self.assertEqual(code, 0)
                self.assertFalse(any(c.args[1] == "push" and c.args[-1].endswith(":refs/heads/atlas") for c in calls.call_args_list))
                self.assertEqual(migration_refs.remote_oid(self.root, migration_refs.ATLAS), publication)
                self.assertIsNone(migration_refs.remote_oid(self.root, migration_refs.LOCK))

    def test_publish_retry_retains_foreign_lock_or_unexpected_tip(self) -> None:
        _, plan = self.plan()
        mid = plan["migration_id"]
        self.assertEqual(self.apply(plan["plan_path"])[0], 0)
        with redirect_stdout(StringIO()), patch.object(jdex_cmd, "_consumer_problems", side_effect=[[], ["unavailable"]]):
            self.assertEqual(jdex_cmd.migrate_publish(mid, str(self.root), False, True, now=NOW), 3)
        publication = git(self.root, "rev-parse", "HEAD")
        lock = migration_refs.LOCK

        def remote(*args):
            return git(self.root, f"--git-dir={self.remote}", *args)

        owned = remote("rev-parse", lock)
        foreign = remote("rev-parse", f"{publication}:index.md")
        remote("update-ref", lock, foreign, owned)
        args = ("jdex", "migrate", "--publish", mid, "--root", str(self.root), "--now", NOW)
        code, result = atlas_json(*args)
        self.assertEqual(code, 4, result)
        self.assertEqual(remote("rev-parse", lock), foreign)
        remote("update-ref", lock, owned, foreign)
        later = remote("commit-tree", f"{publication}^{{tree}}", "-p", publication, "-m", "later")
        remote("update-ref", migration_refs.ATLAS, later, publication)
        code, result = atlas_json(*args)
        self.assertEqual(code, 4, result)
        self.assertIn("uncertain", result["error"])
        self.assertEqual(remote("rev-parse", lock), owned)
        self.assertEqual(remote("rev-parse", migration_refs.ATLAS), later)
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), publication)

    def test_stale_and_tampered_plans(self) -> None:
        code, plan = self.plan()
        p = Path(plan["plan_path"])
        doc = json.loads(p.read_text())
        doc["moves"][0]["to"] = "10 Projects/10.11 Alpha/elsewhere"
        tampered = self.tmp / "tampered.json"
        tampered.write_text(json.dumps(doc))
        self.assertEqual(self.apply(str(tampered))[0], 3)
        write(self.root, "notes/new.md", page("New"))
        commit_all(self.root, "moves on")
        code, out = self.apply(str(p))
        self.assertEqual(code, 3)
        self.assertIn("base_revision", out["error"])
        self.assertEqual(git(self.root, "tag", "-l"), "")

    def test_publish_rechecks_current_fleet_boundary(self) -> None:
        _, plan = self.plan()
        code, applied = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, applied)
        base = git(self.root, "rev-parse", "HEAD")
        policy = self.policy(policy_doc([entry(confidentiality_boundary="confidential_local_only")]))
        code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root), "--fleet-policy", policy, "--now", NOW)
        self.assertEqual(code, 6, result)
        self.assertIn("confidential_local_only", result["error"])
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), base)
        code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root), "--fleet-policy", str(self.tmp / "missing-policy"), "--now", NOW)
        self.assertEqual(code, 6, result)
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), base)
        policy = self.policy(policy_doc([entry()]))
        xdg = self.tmp / "xdg"
        digest = "sha256:" + hashlib.sha256(Path(policy).read_bytes()).hexdigest()
        write(xdg, "atlas/fleet-policy.binding.json", json.dumps({"source": policy, "digest": digest}))
        env = {"XDG_CONFIG_HOME": str(xdg)}
        atlas_json("compile", "--root", str(self.root), env=env)
        Path(policy).unlink()
        code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root), env=env)
        self.assertEqual(code, 6, result)
        self.assertIn("current authoritative policy", result["error"])
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), base)

    def test_publish_refuses_edited_revision_without_redirects(self) -> None:
        _, plan = self.plan()
        code, applied = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, applied)
        base = git(self.root, "rev-parse", "HEAD")
        staging = self.tmp / "edit-migration"
        git(self.root, "worktree", "add", "-q", str(staging), applied["branch"])
        git(staging, "rm", ".atlas/redirects.yaml")
        commit_all(staging, "remove migration redirects")
        git(self.root, "worktree", "remove", str(staging))
        code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root))
        self.assertEqual(code, 4, result)
        self.assertIn("former address notes", result["error"])
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), base)
        self.assertEqual(status(self.root), "")

    def test_publish_checks_current_mesh_consumers_before_fast_forward(self) -> None:
        _, plan = self.plan()
        code, applied = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, applied)
        base = git(self.root, "rev-parse", "HEAD")
        consumer_id = "example.org/test-owner/consumer"
        consumer = make_store(self.tmp, "consumer", atlas_id=consumer_id)
        write(consumer, "notes/alpha.md", page("Consumer", body=f"See atlas://{STORE_ID}/notes/missing.md for the newly referenced item."))
        commit_all(consumer, "new consumer")
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": STORE_ID, "path": "store", "ref": "atlas"},
            {"id": consumer_id, "path": "consumer", "ref": "atlas"},
        ]}))
        code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root))
        self.assertEqual(code, 3, result)
        self.assertIn("JDEX-LINK-UNRESOLVED", result["error"])
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), base)
        self.assertEqual(status(self.root), "")

    def test_unreadable_consumer_blocks_apply_and_publish(self) -> None:
        consumer_id = "example.org/test-owner/consumer"
        consumer = make_store(self.tmp, "consumer", atlas_id=consumer_id)
        content = page("Consumer", body=f"See atlas://{STORE_ID}/notes/alpha.md for the producer.\n")
        path = write(consumer, "notes/alpha.md", content)
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": STORE_ID, "path": "store", "ref": "atlas"},
            {"id": consumer_id, "path": "consumer", "ref": "atlas"},
        ]}))
        code, plan = self.plan()
        self.assertEqual(code, 0, plan)
        path.write_bytes(b"invalid \xff")
        code, blocked = self.plan()
        self.assertEqual(code, 1, blocked)
        code, result = self.apply(blocked["plan_path"])
        self.assertEqual((code, result["code"]), (3, "JDEX-LINK-UNRESOLVED"))
        code, result = self.apply(plan["plan_path"])
        self.assertEqual(code, 3, result)
        self.assertIn("JDEX-LINK-UNRESOLVED", json.dumps(result))
        path.write_text(content)
        code, result = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, result)
        path.write_bytes(b"invalid \xff")
        code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root), "--now", NOW)
        self.assertEqual(code, 3, result)
        self.assertIn("JDEX-LINK-UNRESOLVED", json.dumps(result))
        self.assertEqual(git(self.root, "ls-remote", "origin", "refs/heads/atlas").split()[0], plan["base_revision"])

    def test_recorded_consumer_must_remain_mounted_for_apply_and_publish(self) -> None:
        consumer_id = "example.org/test-owner/consumer"
        consumer = make_store(self.tmp, "consumer", atlas_id=consumer_id)
        write(consumer, "notes/alpha.md", page("Consumer", body=f"See atlas://{STORE_ID}/notes/alpha.md for the producer.\n"))
        commit_all(consumer, "reference producer")
        mesh = self.tmp / "atlas-mesh.json"
        producer = {"id": STORE_ID, "path": "store", "ref": "atlas"}
        member = {"id": consumer_id, "path": "consumer", "ref": "atlas"}
        mesh.write_text(json.dumps({"version": 1, "stores": [producer, member]}))
        code, plan = self.plan()
        self.assertEqual(code, 0, plan)
        self.assertEqual(plan["link_impact"]["inbound"], [{"consumer": consumer_id, "references": 1}])
        mesh.write_text(json.dumps({"version": 1, "stores": [producer]}))
        code, result = self.apply(plan["plan_path"])
        self.assertEqual(code, 3, result)
        self.assertEqual(result["code"], "JDEX-LINK-UNRESOLVED")
        mesh.write_text(json.dumps({"version": 1, "stores": [producer, {**member, "mesh_member": False}]}))
        code, result = self.apply(plan["plan_path"])
        self.assertEqual(code, 3, result)
        self.assertEqual(result["code"], "JDEX-LINK-UNRESOLVED")
        mesh.write_text(json.dumps({"version": 1, "stores": [producer, member]}))
        code, applied = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, applied)
        receipt = json.loads(git(self.root, "show", f"{applied['branch']}:{applied['receipt']}"))
        self.assertEqual(receipt["link_impact"], plan["link_impact"])
        base = git(self.root, "rev-parse", "HEAD")
        mesh.write_text(json.dumps({"version": 1, "stores": [producer]}))
        code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root))
        self.assertEqual(code, 3, result)
        self.assertIn("JDEX-LINK-UNRESOLVED", result["error"])
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), base)
        mesh.write_text(json.dumps({"version": 1, "stores": [producer, member]}))
        code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root))
        self.assertEqual(code, 0, result)

    def test_publish_refuses_conflicting_fleet_rows_in_either_order(self) -> None:
        _, plan = self.plan()
        code, applied = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, applied)
        standard = entry()
        restricted = entry(confidentiality_boundary="confidential_local_only")
        base = git(self.root, "rev-parse", "HEAD")
        for rows in ([standard, restricted], [restricted, standard]):
            policy = self.policy(policy_doc(rows))
            code, result = atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root), "--fleet-policy", policy)
            self.assertEqual(code, 6, result)
            self.assertIn("contradictory", result["error"])
            self.assertEqual(git(self.root, "rev-parse", "HEAD"), base)

    def test_verify_requires_redirects_for_concept_only_migration(self) -> None:
        self.root = make_store(self.tmp, "concept-store")
        migration_origin(self.root)
        self.mapping.write_text(json.dumps({"src": "notes", "id": "10.11", "legacy": True}) + "\n")
        _, plan = self.plan()
        code, applied = self.apply(plan["plan_path"])
        self.assertEqual(code, 0, applied)
        mid = plan["migration_id"]
        code, pub = atlas_json("jdex", "migrate", "--publish", mid, "--root", str(self.root))
        self.assertEqual(code, 0, pub)
        git(self.root, "rm", ".atlas/redirects.yaml")
        commit_all(self.root, "remove redirect metadata")
        code, result = atlas_json("jdex", "verify", mid, "--root", str(self.root))
        self.assertEqual(code, 4, result)
        self.assertIn("former address notes cannot resolve without .atlas/redirects.yaml", result["problems"])

    def test_rollback_restores_previous_migration_capability(self) -> None:
        for _ in range(2):
            code, plan = self.plan()
            self.assertEqual(code, 0, plan)
            code, applied = self.apply(plan["plan_path"])
            self.assertEqual(code, 0, applied)
            mid = plan["migration_id"]
            code, pub = atlas_json("jdex", "migrate", "--publish", mid, "--root", str(self.root))
            self.assertEqual(code, 0, pub)
            if plan["moves"]:
                original_jdex = contract(self.root)["capabilities"]["jdex"]
        changed = contract(self.root)
        changed["description"] = "A later unrelated store description"
        set_contract(self.root, changed)
        commit_all(self.root, "update description")
        code, rb = atlas_json("jdex", "migrate", "--rollback", mid, "--root", str(self.root))
        self.assertEqual(code, 0, rb)
        self.assertEqual(contract(self.root)["capabilities"]["jdex"], original_jdex)
        self.assertEqual(contract(self.root)["description"], changed["description"])

    def test_rollback_before_and_after_publication(self) -> None:
        code, plan = self.plan()
        mid = plan["migration_id"]
        self.assertEqual(self.apply(plan["plan_path"])[0], 0)
        code, rb = atlas_json("jdex", "migrate", "--rollback", mid, "--root", str(self.root))
        self.assertEqual(code, 0, rb)
        self.assertFalse(rb["published"])
        self.assertEqual(git(self.root, "branch", "--list", f"atlas-migration/{mid}"), "")
        # Re-plan, apply, publish, then edit and add content, then forward-revert.
        code, plan = self.plan()
        mid = plan["migration_id"]
        self.assertEqual(self.apply(plan["plan_path"])[0], 0)
        self.assertEqual(atlas_json("jdex", "migrate", "--publish", mid, "--root", str(self.root))[0], 0)
        write(self.root, "10 Projects/10.11 Alpha/alpha.md", page("Alpha", body="Edited after migration; the edit must survive rollback in tests.\n"))
        write(self.root, "10 Projects/10.11 Alpha/2026-12-21 later.md", page("Later", body="Created after migration; stays where it is after rollback.\n"))
        write(self.root, "10 Projects/10.11 Alpha/index.md", (self.root / "10 Projects/10.11 Alpha/index.md").read_text() + "- [Later](2026-12-21 later.md)\n")
        commit_all(self.root, "post-migration edits")
        self.assertEqual(atlas_json("jdex", "migrate", "--rollback", mid, "--root", str(self.root), "--dry-run")[0], 0)
        code, rb = atlas_json("jdex", "migrate", "--rollback", mid, "--root", str(self.root), "--now", NOW)
        self.assertEqual(code, 0, rb)
        self.assertIn("Edited after migration", (self.root / "notes/alpha.md").read_text())
        self.assertTrue((self.root / "10 Projects/10.11 Alpha/2026-12-21 later.md").is_file())
        self.assertFalse((self.root / "notes/2026-12-21 later.md").exists())
        self.assertNotIn("jdex", contract(self.root).get("capabilities", {}))
        self.assertTrue((self.root / f".atlas/jdex-migration/{mid}.rollback.json").is_file())
        self.assertTrue((self.root / f".atlas/jdex-migration/{mid}.json").is_file(), "evidence is never deleted")
        red = yaml.safe_load((self.root / ".atlas/redirects.yaml").read_text())["entries"]
        mig = [e for e in red if e.get("migration_id") == mid and e["reason"] == "jdex-migration"]
        self.assertTrue(all(e.get("restored_at") for e in mig))
        self.assertEqual({e["from"] for e in red if e["reason"] == "migration-rollback"},
                         {"10 Projects/10.11 Alpha/alpha.md", "10 Projects/10.11 Alpha/derived.md",
                          "10 Projects/10.01 Inbox/inbox-item.md", "10 Projects/10.11 Alpha/" + self.raw_name})
        self.assertEqual(status(self.root), "")
        code, data = atlas_json("compile", "--root", str(self.root), "--migration-check", "--now", NOW)
        self.assertEqual(code, 0, data["critical"] + data["warnings"])
        pol = self.policy(policy_doc([entry(compliance_state="validated", migration_id=mid)]))
        _, data = atlas_json("compile", "--root", str(self.root), "--fleet-policy", pol, "--now", JUST_BEFORE)
        self.assertNotIn("JDEX-REGRESSION", [f.get("code") for f in data["critical"]])
        self.assertEqual(data["policy"]["compliance_state"], "backed-up")
        rollback = self.root / rb["rollback_receipt"]
        original = json.loads(rollback.read_text())
        for invalid in ({"store_key": "other"}, {"base_revision": "0" * 40}, {"moves_reverted": 0}):
            rollback.write_text(json.dumps({**original, **invalid}))
            self.assertEqual(self.decide(self.root, pol, JUST_BEFORE)[:2], (2, ["JDEX-REGRESSION"]))

    def test_rollback_blocks_deleted_and_recreated_migrated_path(self) -> None:
        _, plan = self.plan()
        mid = plan["migration_id"]
        self.assertEqual(self.apply(plan["plan_path"])[0], 0)
        self.assertEqual(atlas_json("jdex", "migrate", "--publish", mid, "--root", str(self.root), "--now", NOW)[0], 0)
        rel = "10 Projects/10.11 Alpha/alpha.md"
        git(self.root, "rm", rel)
        commit_all(self.root, "delete migrated page")
        write(self.root, rel, page("Replacement"))
        replacement = commit_all(self.root, "reuse migrated address")
        for flags in (("--dry-run",), ()):
            code, result = atlas_json("jdex", "migrate", "--rollback", mid, "--root", str(self.root), *flags)
            self.assertEqual(code, 3, result)
            self.assertIn("steward resolution", result["error"])
            self.assertEqual(git(self.root, "rev-parse", "HEAD"), replacement)
            self.assertEqual((self.root / rel).read_text(), page("Replacement"))

    def test_local_only(self) -> None:
        pol = self.policy(policy_doc([entry(confidentiality_boundary="confidential_local_only")]))
        code, _ = self.plan("--fleet-policy", pol)
        self.assertEqual(code, 6)
        code, plan = self.plan("--fleet-policy", pol, "--local-only")
        self.assertEqual(code, 0, plan)
        self.assertEqual(plan["confidentiality_boundary"], "confidential_local_only")
        self.assertEqual(self.apply(plan["plan_path"])[0], 6)
        self.assertEqual(self.apply(plan["plan_path"], "--local-only")[0], 0)
        self.assertEqual(atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root), "--local-only")[0], 6)
        self.assertEqual(atlas_json("jdex", "migrate", "--publish", plan["migration_id"], "--root", str(self.root))[0], 6)
        self.assertEqual(git(self.root, "ls-remote", "origin", "refs/atlas-lock/*", "refs/tags/*"), "")
        args = ("jdex", "migrate", "--rollback", plan["migration_id"], "--root", str(self.root))
        self.assertEqual(atlas_json(*args)[0], 6)
        self.assertEqual(atlas_json(*args, "--local-only")[0], 0)


class ComplianceAndArchive(PolicyCase):
    def test_compliance_exit_codes_and_attestation(self) -> None:
        root = make_store(self.tmp)
        pol = self.policy(policy_doc([entry()]))
        self.assertEqual(atlas_json("jdex", "compliance", "--root", str(root), "--now", NOW)[0], 0)
        code, rep = atlas_json("jdex", "compliance", "--root", str(root), "--fleet-policy", pol, "--now", JUST_BEFORE)
        self.assertEqual((code, rep["findings"]), (1, ["JDEX-MIGRATION-PENDING"]))
        self.assertEqual(rep["enforcement_at"], ENFORCEMENT)
        code, rep = atlas_json("jdex", "compliance", "--root", str(root), "--fleet-policy", pol, "--now", AT_ENFORCEMENT, "--attest")
        self.assertEqual(code, 2)
        self.assertEqual(rep["codes"], ["JDEX-REQUIRED"])
        blob = json.dumps(rep)
        self.assertNotIn(str(root), blob)
        self.assertNotIn("notes", blob)
        self.assertEqual(atlas_json("jdex", "compliance", "--now", "not-a-time", "--root", str(root))[0], 3)

    def test_fleet_inventory_cannot_drop_a_store(self) -> None:
        checkouts = self.tmp / "checkouts"
        make_store(checkouts, "store")
        inv = policy_doc([entry(), entry(store_key="example.org/test-owner/missing")])
        for k in ("policy_version", "issued_at", "issuer"):
            inv.pop(k)
        inv_path = self.tmp / "inventory.yaml"
        inv_path.write_text(yaml.safe_dump(inv))
        code, rep = atlas_json("jdex", "compliance", "--fleet", str(inv_path), "--checkouts", str(checkouts), "--now", JUST_BEFORE)
        self.assertEqual(code, 2)
        by = {s["store_key"]: s for s in rep["stores"]}
        self.assertEqual(by[STORE_ID]["findings"], ["JDEX-MIGRATION-PENDING"])
        self.assertEqual(by["example.org/test-owner/missing"]["findings"], ["JDEX-POLICY-UNKNOWN"])

    def test_two_scope_archival(self) -> None:
        root = make_store(self.tmp, jdex=dict(JDEX_CAP))
        jdex_tree(root, closed=False)
        write(root, "10 Projects/10.11 Alpha/plan.md", page("Alpha plan", body="PLANSENTINEL lives in the alpha plan page for archival tests.\n"))
        write(root, "10 Projects/10.12 Beta/old.md", page("Beta old", body="BETASENTINEL lives in the beta page for whole-ID closure tests.\n"))
        commit_all(root, "open ids")
        # Partial archival: one item into XX.09 Archive/YYYY/ prefixed with its ID.
        code, data = atlas_json("jdex", "archive", "10 Projects/10.11 Alpha/plan.md", "--year", "2026", "--root", str(root), "--now", NOW)
        self.assertEqual(code, 0, data)
        dst = "10 Projects/10.09 Archive/2026/10.11 plan.md"
        self.assertEqual(data["moves"][0]["to"], dst)
        red = yaml.safe_load((root / ".atlas/redirects.yaml").read_text())["entries"]
        self.assertEqual(red[-1]["reason"], "archived")
        # Whole-ID closure: zero path churn, registry only.
        before = set(git(root, "ls-files").splitlines())
        code, data = atlas_json("jdex", "archive", "--close", "10.12", "--root", str(root), "--now", NOW)
        self.assertEqual((code, data["path_churn"]), (0, 0))
        self.assertEqual(set(git(root, "ls-files").splitlines()), before)
        self.assertEqual(git(root, "show", "--name-only", "--format=", "HEAD"), REGISTRY_REL)
        self.assertEqual(atlas("compile", "--root", str(root), "--now", NOW).returncode, 0)
        for sentinel, path in (("PLANSENTINEL", dst), ("BETASENTINEL", "10 Projects/10.12 Beta/old.md")):
            code, hits = atlas_json("recall", "run", sentinel, "--root", str(root), "--engine", "bm25")
            self.assertEqual(hits["hits"], [])
            code, hits = atlas_json("recall", "run", sentinel, "--root", str(root), "--engine", "bm25", "--include-archived")
            self.assertEqual([h["path"] for h in hits["hits"]], [path])
            self.assertTrue(hits["hits"][0]["historical"])
        self.assertEqual(atlas_json("jdex", "archive", "--close", "10.12", "--root", str(root))[0], 3)


if __name__ == "__main__":
    unittest.main()

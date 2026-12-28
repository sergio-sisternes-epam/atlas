#!/usr/bin/env python3
"""Regression tests for PR 84 review round 3 (fleet-policy shape validation, cache authentication)."""

from __future__ import annotations

import base64
import datetime as dt
import hashlib
import json
import os
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atlas_cli.core import fleet_policy  # noqa: E402
from test_jdex_capability import JUST_BEFORE, PolicyCase, entry, policy_doc  # noqa: E402
from v015_testlib import STORE_ID, git, make_store, write  # noqa: E402

NOW_DT = dt.datetime(2027, 1, 1, tzinfo=dt.timezone.utc)
LATER_DT = NOW_DT + dt.timedelta(days=2)


class PolicyShapeValidation(PolicyCase):
    BAD = (
        ("namespaces", 7),
        ("namespaces", ["example.org/"]),
        ("namespaces", [{"prefix": 7, "complete": True}]),
        ("namespaces", [{"prefix": "example.org/", "complete": "yes"}]),
        ("new_store_rule", 7),
        ("new_store_rule", ["2027-02-12"]),
        ("new_store_rule", {"effective_from": "soon"}),
    )

    def test_malformed_shapes_are_rejected_not_crashing(self):
        root = make_store(self.tmp)
        for key, value in self.BAD:
            with self.subTest(key=key, value=value):
                doc = policy_doc([entry()])
                doc[key] = value
                self.assertIsNotNone(fleet_policy.validate_document(doc))
                pol = self.policy(doc, f"bad-{key}.json")
                state = fleet_policy.load_state(STORE_ID, pol, root, NOW_DT)
                self.assertIsNone(state.policy)
                self.assertIn("policy unavailable", state.unknown_reason)
                self.assertFalse((root / ".atlas/policy").exists(), "a malformed policy must never be cached")

    def test_malformed_namespaces_reports_policy_unknown_in_compile_json(self):
        root = make_store(self.tmp)
        doc = policy_doc([entry()])
        doc["namespaces"] = 7
        code, jd, data = self.decide(root, self.policy(doc), JUST_BEFORE)
        self.assertEqual((code, jd), (0, ["JDEX-POLICY-UNKNOWN"]))
        self.assertEqual(data["policy"]["classification"], "unknown")


class CacheAuthentication(PolicyCase):
    def setUp(self) -> None:
        super().setUp()
        self.root = make_store(self.tmp)
        self.source = Path(self.policy(policy_doc([entry("managed")])))
        self.digest = "sha256:" + hashlib.sha256(self.source.read_bytes()).hexdigest()
        self.xdg = self.tmp / "xdg"
        self._env = patch.dict(os.environ, {"XDG_CONFIG_HOME": str(self.xdg), "XDG_STATE_HOME": str(self.tmp / "state")})
        self._env.start()
        os.environ.pop(fleet_policy.ENV_VAR, None)

    def tearDown(self) -> None:
        self._env.stop()
        super().tearDown()

    def _bind(self, digest: str | None) -> None:
        body = {"source": str(self.source)}
        if digest:
            body["digest"] = digest
        write(self.xdg, f"atlas/{fleet_policy.BINDING_NAME}", json.dumps(body))

    def _prime_then_outage(self, flag: str | None = None) -> Path:
        state = fleet_policy.load_state(STORE_ID, flag, self.root, NOW_DT)
        self.assertEqual((state.source, state.classification), ("live", "managed"))
        self.source.unlink()
        return fleet_policy._cache_path(self.root, "test-issuer")

    def _edit(self, cache: Path, **changes) -> None:
        data = json.loads(cache.read_text(encoding="utf-8"))
        data.update(changes)
        cache.write_text(json.dumps(data), encoding="utf-8")

    def _unmanaged(self, cache: Path) -> dict:
        data = json.loads(cache.read_text(encoding="utf-8"))
        data["policy"]["stores"][0]["management_classification"] = "unmanaged"
        return data["policy"]

    def test_valid_cache_still_serves_outage_with_pinned_digest(self):
        self._bind(self.digest)
        self._prime_then_outage()
        state = fleet_policy.load_state(STORE_ID, None, self.root, LATER_DT)
        self.assertEqual((state.source, state.digest, state.classification), ("cache", self.digest, "managed"))

    def test_checkout_timestamp_cannot_extend_host_freshness(self):
        self._bind(self.digest)
        cache = self._prime_then_outage()
        self._edit(cache, cached_at=(NOW_DT + dt.timedelta(days=15)).isoformat())
        state = fleet_policy.load_state(STORE_ID, None, self.root, NOW_DT + dt.timedelta(days=15))
        self.assertIsNone(state.policy)
        self.assertIsNotNone(state.unknown_reason)

    def test_future_checkout_timestamp_is_rejected(self):
        self._bind(self.digest)
        cache = self._prime_then_outage()
        self._edit(cache, cached_at=(LATER_DT + dt.timedelta(days=1)).isoformat())
        state = fleet_policy.load_state(STORE_ID, None, self.root, LATER_DT)
        self.assertIsNone(state.policy)

    def test_future_or_missing_host_freshness_fails_closed(self):
        self._bind(self.digest)
        self._prime_then_outage()
        state = fleet_policy.load_state(STORE_ID, None, self.root, NOW_DT - dt.timedelta(seconds=1))
        self.assertIsNone(state.policy)
        freshness = fleet_policy._freshness_path(self.root, fleet_policy._cache_source(str(self.source)), self.digest)
        freshness.unlink()
        state = fleet_policy.load_state(STORE_ID, None, self.root, LATER_DT)
        self.assertIsNone(state.policy)

    def test_checkout_cannot_supply_freshness_state(self):
        self._bind(self.digest)
        with patch.dict(os.environ, {"XDG_STATE_HOME": str(self.root / ".atlas" / "state")}):
            self._prime_then_outage()
            state = fleet_policy.load_state(STORE_ID, None, self.root, LATER_DT)
            self.assertIsNone(state.policy)

    def test_tampered_policy_field_cannot_exempt_pinned_store(self):
        self._bind(self.digest)
        cache = self._prime_then_outage()
        self._edit(cache, policy=self._unmanaged(cache))
        state = fleet_policy.load_state(STORE_ID, None, self.root, LATER_DT)
        self.assertNotEqual(state.classification, "unmanaged")
        self.assertEqual(state.classification, "managed", "the classification is re-derived from the authenticated bytes")

    def test_tampered_document_bytes_fail_closed(self):
        self._bind(self.digest)
        cache = self._prime_then_outage()
        forged = json.dumps(policy_doc([entry("unmanaged")])).encode()
        self._edit(cache, document=base64.b64encode(forged).decode())
        state = fleet_policy.load_state(STORE_ID, None, self.root, LATER_DT)
        self.assertIsNone(state.policy)
        self.assertIsNotNone(state.unknown_reason)

    def test_self_consistent_forgery_fails_pinned_digest(self):
        self._bind(self.digest)
        cache = self._prime_then_outage()
        forged = json.dumps(policy_doc([entry("unmanaged")])).encode()
        self._edit(cache, document=base64.b64encode(forged).decode(), digest="sha256:" + hashlib.sha256(forged).hexdigest())
        state = fleet_policy.load_state(STORE_ID, None, self.root, LATER_DT)
        self.assertIsNone(state.policy)
        self.assertIsNotNone(state.unknown_reason)

    def test_unpinned_binding_rejects_self_consistent_forgery(self):
        cache = self._prime_then_outage(str(self.source))
        forged = json.dumps(self._unmanaged(cache)).encode()
        self._edit(cache, document=base64.b64encode(forged).decode(), digest="sha256:" + hashlib.sha256(forged).hexdigest())
        state = fleet_policy.load_state(STORE_ID, str(self.source), self.root, LATER_DT)
        self.assertIsNone(state.policy)
        self.assertIsNotNone(state.unknown_reason)

    def test_old_format_cache_degrades_to_policy_unknown(self):
        self._bind(self.digest)
        cache = self._prime_then_outage()
        data = json.loads(cache.read_text(encoding="utf-8"))
        old = {k: data[k] for k in ("cached_at", "digest", "source", "policy")}
        old["policy"]["namespaces"] = 7
        cache.write_text(json.dumps(old), encoding="utf-8")
        state = fleet_policy.load_state(STORE_ID, None, self.root, LATER_DT)
        self.assertIsNone(state.policy)
        self.assertIn("no last-known-good cache", state.unknown_reason)

    def test_committed_cache_is_never_trusted(self):
        self._bind(self.digest)
        cache = self._prime_then_outage()
        self.assertFalse(cache.is_relative_to(self.root))
        local = self.root / ".atlas/policy/test-issuer/fleet-policy.json"
        local.parent.mkdir(parents=True, exist_ok=True)
        cache.replace(local)
        git(self.root, "add", "-f", str(local.relative_to(self.root)))
        git(self.root, "commit", "-q", "-m", "commit a policy cache")
        state = fleet_policy.load_state(STORE_ID, None, self.root, LATER_DT)
        self.assertIsNone(state.policy)
        self.assertIsNotNone(state.unknown_reason)

    def test_yaml_source_round_trips_through_cache(self):
        ysrc = self.tmp / "policy" / "fleet-policy.yaml"
        ysrc.write_text(yaml.safe_dump(policy_doc([entry("managed")])), encoding="utf-8")
        self.source = ysrc
        self._bind("sha256:" + hashlib.sha256(ysrc.read_bytes()).hexdigest())
        self.assertEqual(fleet_policy.load_state(STORE_ID, None, self.root, NOW_DT).source, "live")
        ysrc.unlink()
        state = fleet_policy.load_state(STORE_ID, None, self.root, LATER_DT)
        self.assertEqual((state.source, state.classification), ("cache", "managed"))


if __name__ == "__main__":
    unittest.main()

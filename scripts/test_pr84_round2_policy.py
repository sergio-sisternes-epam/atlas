"""Regression tests for PR 84 review round 2 (policy cache, eligibility gate, mesh historical, ingest link)."""

import datetime as dt
import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atlas_cli.core import eligibility, fleet_policy, mesh_recall
from v015_testlib import (
    JDEX_CAP,
    STORE_ID,
    TmpCase,
    atlas_json,
    commit_all,
    contract,
    git,
    jdex_tree,
    make_store,
    page,
    status,
    write,
)
from ws1_evidence_testlib import synthetic_capture

NOW_DT = dt.datetime(2026, 12, 20, 10, tzinfo=dt.timezone.utc)
ARCHIVED = "10 Projects/10.09 Archive/2026/10.11 retired.md"


def _policy(classification: str = "unmanaged") -> dict:
    from test_jdex_capability import entry, policy_doc

    return policy_doc([entry(classification)])


class PolicyCacheSymlinks(TmpCase):
    def _source(self) -> Path:
        return write(self.tmp, "policy.json", json.dumps(_policy()))

    def test_cache_write_refuses_linked_policy_dir(self):
        root = make_store(self.tmp)
        outside = self.tmp / "outside"
        outside.mkdir()
        (root / ".atlas").mkdir(exist_ok=True)
        (root / ".atlas/policy").symlink_to(outside, target_is_directory=True)
        state = fleet_policy.load_state(STORE_ID, str(self._source()), root, NOW_DT)
        self.assertEqual(state.classification, "unmanaged")
        self.assertEqual(list(outside.iterdir()), [])

    def test_cache_write_refuses_linked_issuer_dir_and_file(self):
        root = make_store(self.tmp)
        doc = _policy()
        issuer = fleet_policy._cache_path(root, str(doc["issuer"])).parent
        issuer.parent.mkdir(parents=True)
        victim = write(self.tmp, "victim.txt", "keep")
        outside = self.tmp / "outside"
        outside.mkdir()
        issuer.symlink_to(outside, target_is_directory=True)
        fleet_policy.load_state(STORE_ID, str(self._source()), root, NOW_DT)
        self.assertEqual(list(outside.iterdir()), [])
        issuer.unlink()
        issuer.mkdir()
        (issuer / fleet_policy.CACHE_FILE).symlink_to(victim)
        fleet_policy.load_state(STORE_ID, str(self._source()), root, NOW_DT)
        self.assertEqual(victim.read_text(), "keep")

    def _foreign_cache(self) -> Path:
        other = self.tmp / "other-checkout"
        cached = {"cached_at": NOW_DT.isoformat(), "digest": "sha256:x", "source": "x", "policy": _policy()}
        write(other, "policy/issuer/fleet-policy.json", json.dumps(cached))
        return other

    def test_cache_read_ignores_linked_components(self):
        other = self._foreign_cache()
        for case in ("policy", "issuer", "file"):
            with self.subTest(case=case):
                root = make_store(self.tmp, f"store-{case}")
                (root / ".atlas").mkdir(exist_ok=True)
                if case == "policy":
                    (root / ".atlas/policy").symlink_to(other / "policy", target_is_directory=True)
                elif case == "issuer":
                    (root / ".atlas/policy").mkdir()
                    (root / ".atlas/policy/issuer").symlink_to(other / "policy/issuer", target_is_directory=True)
                else:
                    (root / ".atlas/policy/issuer").mkdir(parents=True)
                    (root / ".atlas/policy/issuer/fleet-policy.json").symlink_to(other / "policy/issuer/fleet-policy.json")
                self.assertEqual(fleet_policy._read_caches(root), [])

    def test_percent_encoded_policy_pointer_is_decoded(self):
        root = make_store(self.tmp, "store")
        write(root, "00 System/policy.json", json.dumps(_policy()))
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [{"id": STORE_ID, "path": "store"}]}))
        _data, doc = fleet_policy._load_document(f"atlas://{STORE_ID}/00%20System/policy.json", self.tmp)
        self.assertEqual(doc["stores"][0]["management_classification"], "unmanaged")


class LegacyArchiveEligibility(TmpCase):
    def test_archive_folder_is_historical_without_jdex(self):
        root = make_store(self.tmp, capabilities=False)
        write(root, ARCHIVED, page("Retired", body="LEGACYARCHIVE appears in a legacy archive-shaped folder of this store.\n"))
        commit_all(root, "legacy archive folder")
        manifest = eligibility.compute(root, contract(root))
        self.assertNotIn(ARCHIVED, manifest["default"])
        self.assertEqual(manifest["historical_extra"], [ARCHIVED])
        self.assertEqual(manifest["excluded_counts"]["archive"], 1)
        code, data = atlas_json("recall", "run", "LEGACYARCHIVE", "--root", str(root), "--engine", "grep")
        self.assertEqual(code, 0, data)
        self.assertEqual(data["hits"], [])
        self.assertEqual(data["eligibility"]["mode"], "default")
        code, data = atlas_json("recall", "run", "LEGACYARCHIVE", "--include-archived", "--root", str(root), "--engine", "grep")
        self.assertEqual(code, 0, data)
        self.assertEqual([h["path"] for h in data["hits"] if h.get("historical")], [ARCHIVED])

    def test_archive_folder_is_historical_with_jdex(self):
        root = make_store(self.tmp, jdex=dict(JDEX_CAP))
        jdex_tree(root)
        commit_all(root, "jdex")
        manifest = eligibility.compute(root, contract(root))
        self.assertIn(ARCHIVED, manifest["historical_extra"])
        self.assertNotIn(ARCHIVED, manifest["default"])


class MeshHistoricalMarker(TmpCase):
    def test_fuse_preserves_historical(self):
        lists = [mesh_recall.RankedList(0, STORE_ID, 1, "grep", [{"path": ARCHIVED, "historical": True}, {"path": "notes/alpha.md"}])]
        hits = {h["path"]: h for h in mesh_recall.fuse(lists, 60, 0)}
        self.assertIs(hits[ARCHIVED].get("historical"), True)
        self.assertNotIn("historical", hits["notes/alpha.md"])

    def test_mesh_recall_include_archived_marks_historical(self):
        root = make_store(self.tmp, "store", jdex=dict(JDEX_CAP))
        jdex_tree(root)
        commit_all(root, "jdex")
        make_store(self.tmp, "other", atlas_id="example.org/test-owner/other")
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": STORE_ID, "path": "store"},
            {"id": "example.org/test-owner/other", "path": "other"},
        ]}))
        code, data = atlas_json("recall", "run", "ARCHIVESENTINEL", "--root", str(root), "--scope", "mesh", "--engine", "grep", "--include-archived")
        self.assertEqual(code, 0, data)
        hits = {h["path"]: h for h in data.get("hits") or []}
        self.assertIn(ARCHIVED, hits, data)
        self.assertIs(hits[ARCHIVED].get("historical"), True)


class IngestSymlinkedLink(TmpCase):
    def test_symlinked_link_page_is_refused(self):
        root = make_store(self.tmp, raw=True)
        (root / "notes/link.md").symlink_to("alpha.md")
        commit_all(root, "link")
        before = (root / "notes/alpha.md").read_bytes()
        bundle = self.tmp / "bundle"
        capture = synthetic_capture(bundle, "notes", "capture", b"body\n")
        code, data = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--link", "notes/link.md")
        self.assertEqual(code, 2, data)
        self.assertIn("symlink", data["error"])
        self.assertEqual((root / "notes/alpha.md").read_bytes(), before)
        self.assertFalse((root / capture["envelope"]).exists())
        self.assertEqual(status(root), "")

    def test_link_path_is_canonicalised(self):
        root = make_store(self.tmp, raw=True)
        bundle = self.tmp / "bundle"
        synthetic_capture(bundle, "notes", "capture", b"body\n")
        code, data = atlas_json("ingest", "--root", str(root), "--bundle", str(bundle), "--link", "notes/../notes/alpha.md")
        self.assertEqual(code, 0, data)
        self.assertEqual(data["linked"], "notes/alpha.md")
        self.assertEqual(status(root), "")
        self.assertIn("derived_from", git(root, "show", "HEAD:notes/alpha.md"))


if __name__ == "__main__":
    unittest.main()

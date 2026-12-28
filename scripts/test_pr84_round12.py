"""Focused regressions for the twelfth PR 84 review pass."""

import datetime as dt
import json
import os
import tempfile
import unittest
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import patch

from atlas_cli.core import fleet_policy, mesh_scope, redirects, xref
from test_jdex_capability import entry, policy_doc
from v015_testlib import (
    NOW,
    STORE_ID,
    atlas_json,
    commit_all,
    make_store,
    migration_origin,
    page,
    registry_text,
    sha256,
    write,
)


def test_verify_follows_later_moves_without_relaxing_lineage(tmp_path: Path):
    root = make_store(tmp_path)
    source = "loose.md"
    write(root, source, page("Loose"))
    commit_all(root, "add a file to migrate separately")
    migration_origin(root)
    draft = write(tmp_path, "jdex.md", registry_text(closed=False))
    mapping = write(tmp_path, "mapping.jsonl", (
        '{"src": "notes", "id": "10.11", "legacy": true}\n'
        '{"src": "loose.md", "id": "10.11"}\n'
    ))
    cli = ("--root", str(root))
    migrate = ("jdex", "migrate", *cli, "--now", NOW)
    code, plan = atlas_json(*migrate, "--dry-run", "--jdex", str(draft), "--mapping", str(mapping),
                            "--out", str(tmp_path / "plans"))
    assert code == 0, plan
    mid = plan["migration_id"]
    code, result = atlas_json(*migrate, "--apply", plan["plan_path"], "--approved-by", "test-steward",
                              "--staging", str(tmp_path / "staging"))
    assert code == 0, result
    code, result = atlas_json(*migrate, "--publish", mid)
    assert code == 0, result

    verify = ("jdex", "verify", mid, *cli)
    receipt = root / f".atlas/jdex-migration/{mid}.json"
    original = receipt.read_text(encoding="utf-8")
    data = json.loads(original)
    historical = next(move["to"] for move in data["moves"] if move["from"] == source)
    folder = Path(historical).parent
    latest = (folder / "latest.md").as_posix()
    other = (folder / "other.md").as_posix()
    write(root, other, page("Other"))
    commit_all(root, "add an unrelated live page")
    intermediate = (folder / "intermediate.md").as_posix()
    for before, after in ((historical, intermediate), (intermediate, latest)):
        code, result = atlas_json("mv", before, after, *cli)
        assert code == 0, result
    assert not (root / historical).exists()
    code, result = atlas_json(*verify)
    assert code == 0 and result["ok"], result

    live = root / latest
    contents = live.read_bytes()
    live.unlink()
    code, result = atlas_json(*verify)
    assert code == 4 and f"{historical} does not resolve to a live artifact" in result["problems"], result
    live.write_bytes(contents)

    red, error = redirects.load(root)
    assert red is not None and error is None
    source_row = next(row for row in red.active() if row["from"] == source)
    source_row["to"] = other
    redirects.save(root, red)
    code, result = atlas_json(*verify)
    assert code == 4 and result["compile_exit"] == 0, result
    assert f"former address {source} does not resolve to {latest}" in result["problems"], result
    source_row["to"] = latest
    historical_row = next(row for row in red.active() if row["from"] == historical)
    historical_row["to"] = historical
    redirects.save(root, red)
    code, result = atlas_json(*verify)
    assert code == 4 and f"redirect cycle at {historical}" in result["problems"], result
    historical_row["to"] = latest
    redirects.save(root, red)

    receipt.write_text(json.dumps({**data, "approved_by": "different-steward"}), encoding="utf-8")
    code, result = atlas_json(*verify)
    assert code == 4 and "migration receipt differs from its original committed receipt" in result["problems"], result
    receipt.write_text(original, encoding="utf-8")
    write(root, f".atlas/jdex-migration/{mid}.rollback.json", "{}")
    code, result = atlas_json(*verify)
    assert code == 4 and not result["rolled_back"], result
    assert "rollback receipt does not prove a completed reversal" in result["problems"], result


def test_mv_round_trips_uri_filename_and_keeps_fragment(tmp_path: Path):
    root = make_store(tmp_path)
    source = "notes/alpha.md"
    consumer = write(root, "notes/consumer.md", page("Consumer", body=(
        "These links reference a specific section of the moving page.\n\n"
        "[Inline](alpha.md#section%20one)\n\n"
        "[reference]: alpha.md#section%20one\n"
    )))
    commit_all(root, "add fragment links")
    cli = ("--root", str(root))
    first = "new-folder/report#2026.md"
    code, result = atlas_json("mv", source, first, *cli)
    assert code == 0, result
    assert "(report%232026.md)" in (root / "new-folder/index.md").read_text(encoding="utf-8")
    assert consumer.read_text(encoding="utf-8").count("../new-folder/report%232026.md#section%20one") == 2
    code, result = atlas_json("compile", "--dry-run", *cli)
    assert code == 0, result

    latest = "another-folder/report #?%23.md"
    code, result = atlas_json("mv", first, latest, *cli)
    assert code == 0, result
    assert (root / latest).is_file()
    assert "(report%20%23%3F%2523.md)" in (root / "another-folder/index.md").read_text(encoding="utf-8")
    assert consumer.read_text(encoding="utf-8").count("report %23%3F%2523.md#section%20one") == 2
    code, result = atlas_json("compile", "--dry-run", *cli)
    assert code == 0, result


def test_pinned_cache_rejects_untrusted_host_freshness(tmp_path: Path):
    root = make_store(tmp_path)
    source = write(tmp_path, "policy.json", json.dumps(policy_doc([entry()])))
    digest = sha256(source.read_bytes())
    now = fleet_policy.parse_now(NOW)
    expired = now + dt.timedelta(days=15)
    config = tmp_path / "config"
    write(config, f"atlas/{fleet_policy.BINDING_NAME}", json.dumps({"source": str(source), "digest": digest}))
    with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(config), "XDG_STATE_HOME": str(tmp_path / "state")}):
        assert fleet_policy.load_state(STORE_ID, None, root, now).source == "live"
        source.unlink()
        assert fleet_policy.load_state(STORE_ID, None, root, now).source == "cache"
        assert fleet_policy.load_state(STORE_ID, None, root, expired).policy is None

        cache = fleet_policy._cache_path(tmp_path, "test-issuer")
        record = json.loads(cache.read_text(encoding="utf-8"))
        record["cached_at"] = expired.isoformat()
        cache.write_text(json.dumps(record), encoding="utf-8")
        freshness = fleet_policy._freshness_path(root, str(source), digest)
        freshness.write_text(json.dumps({"cached_at": record["cached_at"]}), encoding="utf-8")
        alias = root / "freshness-alias.json"
        alias.hardlink_to(freshness)
        state = fleet_policy.load_state(STORE_ID, None, root, expired)
        assert state.policy is None and "no last-known-good cache" in state.unknown_reason
        alias.unlink()
        for mode in (0o620, 0o602):
            freshness.chmod(mode)
            assert fleet_policy.load_state(STORE_ID, None, root, expired).policy is None
        freshness.chmod(0o600)
        assert fleet_policy.load_state(STORE_ID, None, root, expired).source == "cache"


def test_xref_and_policy_discover_without_following_excluded_row(tmp_path: Path):
    root = make_store(tmp_path / "project")
    outside = tmp_path / "outside"
    write(outside, "private.md", page("Outside"))
    forbidden = root.parent / "forbidden"
    forbidden.symlink_to(outside, target_is_directory=True)
    other_id = "example.org/test-owner/other"
    other = make_store(root.parent, name="other", atlas_id=other_id)
    write(root.parent, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
        {"id": "example.org/test-owner/forbidden", "path": forbidden.name, "mesh_member": False},
        {"id": STORE_ID, "path": root.name},
        {"id": other_id, "path": other.name},
    ]}))
    policy = policy_doc([entry()])
    write(other, "policy.json", json.dumps(policy))
    alias = root / "alias.md"
    alias.hardlink_to(root / "notes/alpha.md")
    with ExitStack() as stack:
        spies = {
            (module.__name__, name): stack.enter_context(patch.object(module, name, wraps=getattr(module, name)))
            for module, names in ((os, ("lstat", "stat", "scandir")), (os.path, ("realpath",)))
            for name in names
        }
        assert xref.members(root) == [(other_id, other)]
        assert xref.RawCaptures(lambda: [root]).aliased_by(alias.stat())
        assert fleet_policy._load_document(f"atlas://{other_id}/policy.json", root)[1] == policy

    for operation, spy in spies.items():
        for call in spy.call_args_list:
            path = Path(os.path.abspath(call.args[0]))
            assert not path.is_relative_to(outside), (operation, path)
            no_follow = operation == ("os", "lstat") or (
                operation == ("os", "stat") and call.kwargs.get("follow_symlinks") is False
            )
            assert (no_follow and path == forbidden) or not path.is_relative_to(forbidden), (operation, path)


def test_unverifiable_mesh_is_not_treated_as_absent(tmp_path: Path):
    root = make_store(tmp_path / "project")
    listing = root.parent / "atlas-mesh.json"
    alias = root / "alias.md"
    alias.hardlink_to(root / "notes/alpha.md")
    test = unittest.TestCase()
    assert xref.members(root) == []
    assert not xref.RawCaptures(lambda: [root]).aliased_by(alias.stat())

    outside = write(tmp_path, "external-listing.json", '{"version": 1, "stores": []}')
    listing.symlink_to(outside)
    for kind in ("symlink", "invalid JSON", "directory"):
        with test.assertRaises(mesh_scope.MeshScopeError) as error:
            mesh_scope.discover(root, strict=True, lexical_only=True)
        assert not isinstance(error.exception, mesh_scope.NoMesh), kind
        with test.assertRaises(xref.IncompleteScan):
            xref.members(root)
        assert xref.RawCaptures(lambda: [root]).aliased_by(alias.stat())
        with test.assertRaises(fleet_policy.PolicyError) as error:
            fleet_policy._load_document(f"atlas://{STORE_ID}/policy.json", root)
        assert not isinstance(error.exception, fleet_policy.PolicyUnavailable), kind
        if kind == "symlink":
            listing.unlink()
            listing.write_text("{", encoding="utf-8")
        elif kind == "invalid JSON":
            listing.unlink()
            listing.mkdir()


if __name__ == "__main__":
    def run_case(fn):
        with tempfile.TemporaryDirectory(prefix="atlas-pr84-r12-") as directory:
            fn(Path(directory))

    suite = unittest.TestSuite(
        unittest.FunctionTestCase(lambda fn=fn: run_case(fn), description=name)
        for name, fn in sorted(globals().copy().items())
        if name.startswith("test_") and callable(fn)
    )
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

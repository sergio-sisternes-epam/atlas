#!/usr/bin/env python3
"""Parity suite: the Python CLI (``scripts/atlas.py``) against the native ``atlas-rs`` binary.

Every case in ``CASES`` runs ``python3 scripts/atlas.py <args>`` and the Rust
binary against separate, byte-identical copies of the same fixture and asserts:

* the same exit code;
* the same stdout after normalisation, or for ``--json`` the same parsed JSON
  (key order included);
* the same stderr after normalisation (``Case.stderr`` relaxes this to
  "both empty / both non-empty" or "ignored" where documented);
* identical resulting filesystem trees (relative paths and bytes), with the
  exclusions listed under ``snapshot`` below.

Both engines run, one after the other, in the *same absolute* workspace path
(``<tmp>/ws``) that is wiped and restored from a pristine copy before each
run. Path-derived values (``local/<name>-<hash>`` ids, absolute roots in JSON)
therefore agree without rewriting, and neither engine sees the other's writes.

Normalisation:

* ``atlas-rs`` (the binary's program name in usage text) reads as ``atlas.py``;
* Click 8.1 and 8.2+ usage-error spelling is compared equivalently; empty
  group help may also move from stdout/exit 0 to stderr/exit 2;
* the remaining normalisations apply to stdout, stderr and text files alike;
* the workspace path reads as ``<WS>``;
* ISO date-times within 15 minutes of the wall clock read as ``<NOW>``
  (``migrate``/``promote``/eligibility stamps; fixed fixture and ``--now``
  values are untouched);
* index generation ids (``YYYYMMDDTHHMMSS-xxxxxxxx``) read as ``<GENERATION>``;
* the random 16-character tail of ULID migration ids (``secrets.choice`` in
  ``jdex migrate``) reads as ``<ULID>`` (the ``--now`` time prefix is kept),
  also in snapshot file names; in text carrying a ``"migration_id"`` the plan
  ``"digest"`` (which hashes that random id) reads as ``<PLAN-DIGEST>``;
* timing values (``*_ms``, ``elapsed*``, ``duration*``, ``took*``,
  ``seconds`` keys and ``12 ms`` / ``0.4 s`` text) read as ``<TIME>``.

Filesystem snapshot exclusions (see ``experimental_rust.snapshot_tree``):

* ``.git/`` internals are not walked (pack files, index stat data and
  reflogs are volatile); each repository is compared as branch,
  ``HEAD^{tree}``, commit count, last 20 commit ids + subjects (commit dates
  are pinned via ``GIT_AUTHOR_DATE``/``GIT_COMMITTER_DATE`` so ids are
  deterministic), porcelain status and ``info/exclude`` bytes;
* bare repositories under ``<WS>/remote/`` (fake "GitHub" remotes) are
  compared by exact ref name and object id, except ``refs/atlas-lock/migration``:
  compare its target type and content, masking the lease expiry and random
  reason token. Only the shared fixture's exact migration id gets the ULID
  substitution above; the holder and plan digest stay literal;
* derived index directories (``.atlas/indexes/<type>/``, ``.atlas-index/``)
  contain SQLite generations named by random ids; only the per-type
  directory's existence is compared;
* ``__pycache__/`` and the GitHub CLI state directory
  (``.local/state/gh/``, random device id) are ignored.

Running:

* ``python3 scripts/test_rust_parity.py`` (also via pytest / unittest);
* ``python3 scripts/test_rust_parity.py --list`` prints the case names;
* ``python3 scripts/test_rust_parity.py --python-smoke`` runs only the Python
  side of each selected case and prints its exit code (to sanity-check new
  cases before the Rust command exists);
* ``ATLAS_PARITY_ONLY=<substring>[,<substring>...]`` selects cases by name;
* ``ATLAS_RUST_BIN=<path>`` picks the binary (otherwise
  ``rust/target/{release,debug}/atlas-rs``, the package version's cache, then
  ``atlas-rs`` on PATH if its version matches);
* without a binary every parity case is skipped, unless
  ``ATLAS_REQUIRE_RUST_PARITY=1`` (CI), which turns the skip into a failure.

The launcher tests (``ExperimentalLauncher``) use a small fake engine script
and therefore run without a compiled binary on POSIX hosts.
"""

from __future__ import annotations

import contextlib
import difflib
import io
import itertools
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Sequence
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parent
REPO = SCRIPTS.parent
ATLAS = SCRIPTS / "atlas.py"
FIXTURES = REPO / "fixtures"

if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

# The fixture builders below shell out to the Python CLI; an engine selector
# inherited from the caller's shell must not route them to Rust.
for _k in ("ATLAS_CLI_ENGINE", "ATLAS_EXPERIMENTAL_RUST", "ATLAS_PARALLEL_DIFF_LOG"):
    os.environ.pop(_k, None)

from atlas_cli import __version__, experimental_rust as er, rust_binary  # noqa: E402

PROG = "atlas.py"
FIXED_GIT_DATE = "2026-12-20T10:00:00+00:00"
NOW = "2026-12-20T10:00:00Z"
REQUIRE = os.environ.get("ATLAS_REQUIRE_RUST_PARITY", "").strip().lower() in {"1", "true", "yes"}
ONLY = [s for s in (p.strip() for p in os.environ.get("ATLAS_PARITY_ONLY", "").split(",")) if s]
RUN_TIMEOUT = 300

GENERATION = re.compile(r"\b[0-9]{8}T[0-9]{6}-[0-9a-f]{8}\b")
TIMING_KEYS = re.compile(r'("(?:[a-z_]*_ms|elapsed[a-z_]*|duration[a-z_]*|took[a-z_]*|seconds)"\s*:\s*)-?[0-9.]+(?:e-?[0-9]+)?')
TIMING_TEXT = re.compile(r"\b[0-9]+(?:\.[0-9]+)?\s?(?:ms|s)\b(?=[)\]., ]|$)", re.M)
# ULID migration ids: the 10-char time prefix follows ``--now``; the 16-char tail is ``secrets.choice``.
ULID = re.compile(r"\b([0-7][0-9A-HJKMNP-TV-Z]{9})[0-9A-HJKMNP-TV-Z]{16}\b")
# A migration plan's ``digest`` hashes the plan including its random ``migration_id``.
PLAN_DIGEST = re.compile(r'("digest"\s*:\s*")sha256:[0-9a-f]{64}(")')
LOCK_EXPIRY = re.compile(r'("expires_at"\s*:\s*")[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\+00:00(?=")')
LOCK_REASON = re.compile(r'("reason"\s*:\s*"jdex )([0-9A-Z]+)( sha256:[0-9a-f]{64} )[0-9a-f]{32}(?=")')

CONSUMER_URL = "https://github.com/example/consumer.git"
STORE_URL = "https://github.com/example/store.git"


def binary() -> Path | None:
    return er.resolve_binary(os.environ)


# ---------------------------------------------------------------------------
# Environment
# ---------------------------------------------------------------------------

_DROP_ENV = {"GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN", "GH_HOST", "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_ALLOW_PROTOCOL"}


def run_env(ws: Path, extra: dict[str, str] | None = None) -> dict[str, str]:
    """Hermetic child environment: HOME/XDG/gh config inside the workspace, pinned git identity and dates."""
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith("ATLAS_") and k not in _DROP_ENV and not k.startswith("GIT_CONFIG_")
    }
    home = ws / "home"
    env.update(
        {
            "HOME": str(home),
            "USERPROFILE": str(home),
            "XDG_CONFIG_HOME": str(home / ".config"),
            "XDG_CACHE_HOME": str(home / ".cache"),
            "XDG_DATA_HOME": str(home / ".local" / "share"),
            "XDG_STATE_HOME": str(home / ".local" / "state"),
            "GH_CONFIG_DIR": str(home / ".config" / "gh"),
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_AUTHOR_NAME": "Parity Steward",
            "GIT_COMMITTER_NAME": "Parity Steward",
            "GIT_AUTHOR_EMAIL": "steward@example.invalid",
            "GIT_COMMITTER_EMAIL": "steward@example.invalid",
            "GIT_AUTHOR_DATE": FIXED_GIT_DATE,
            "GIT_COMMITTER_DATE": FIXED_GIT_DATE,
            "TZ": "UTC",
            "NO_COLOR": "1",
            "PYTHONDONTWRITEBYTECODE": "1",
            "PYTHONIOENCODING": "utf-8",
        }
    )
    env.update(extra or {})
    return env


def local_remote_env(bare: Path, public_url: str) -> dict[str, str]:
    """Route a public GitHub URL to a local bare repository (no network)."""
    return {
        "GIT_ALLOW_PROTOCOL": "file",
        "GIT_CONFIG_COUNT": "1",
        "GIT_CONFIG_KEY_0": f"url.file://{bare}.insteadOf",
        "GIT_CONFIG_VALUE_0": public_url,
    }


# ---------------------------------------------------------------------------
# Fixture builders (each builds inside the workspace and returns placeholders)
# ---------------------------------------------------------------------------


def _git(cwd: Path, *args: str, env: dict[str, str] | None = None) -> str:
    proc = subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True, env=env or run_env(cwd), timeout=120)
    if proc.returncode != 0:
        raise AssertionError(f"git {' '.join(args)} failed in {cwd}: {proc.stderr}")
    return proc.stdout.strip()


def _py(ws: Path, *args: str, env: dict[str, str] | None = None) -> None:
    proc = subprocess.run([sys.executable, str(ATLAS), *args], capture_output=True, text=True, env=run_env(ws, env), cwd=ws, timeout=RUN_TIMEOUT)
    if proc.returncode != 0:
        raise AssertionError(f"fixture step atlas {' '.join(args)} exited {proc.returncode}: {proc.stdout}{proc.stderr}")


def _copy_fixture(name: str, dest: Path) -> None:
    shutil.copytree(FIXTURES / name, dest, symlinks=True)


def _write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def _git_repo(path: Path, branch: str = "main", files: dict[str, str] | None = None, ws: Path | None = None) -> None:
    env = run_env(ws or path)
    path.mkdir(parents=True, exist_ok=True)
    _git(path, "init", "-q", f"--initial-branch={branch}", env=env)
    for rel, text in (files or {".keep": ""}).items():
        _write(path / rel, text)
    _git(path, "add", "-A", env=env)
    _git(path, "commit", "-q", "-m", "seed", env=env)


def _bare(ws: Path, name: str, branch: str = "main") -> Path:
    bare = ws / "remote" / name
    bare.parent.mkdir(parents=True, exist_ok=True)
    _git(ws, "init", "-q", "--bare", f"--initial-branch={branch}", str(bare), env=run_env(ws))
    return bare


def setup_empty(ws: Path) -> dict[str, str]:
    return {}


def setup_mini(ws: Path) -> dict[str, str]:
    _copy_fixture("mini-atlas", ws / "store")
    return {}


def setup_newlines(ws: Path) -> dict[str, str]:
    """mini-atlas with CRLF and CR-only pages (and a CR-only index), as Windows and classic Mac editors save them."""
    store = ws / "store"
    _copy_fixture("mini-atlas", store)
    for rel, newline in (("decisions/naming.md", "\r\n"), ("decisions/mesh-access.md", "\r"), ("decisions/index.md", "\r")):
        path = store / rel
        path.write_bytes(path.read_bytes().replace(b"\n", newline.encode()))
    return {}


def setup_newlines_staged(ws: Path) -> dict[str, str]:
    setup_newlines(ws)
    _write(ws / "store" / "staging" / "crlf.md", "---\r\ntype: decision\r\ntitle: CRLF\r\n---\r\n\r\nPromoted body.\r\n")
    return {}


def setup_search_nav(ws: Path) -> dict[str, str]:
    _copy_fixture("search-nav-atlas", ws / "store")
    return {}


def setup_promote_links_out(ws: Path) -> dict[str, str]:
    """search-nav with links that leave the store: ``link`` to a directory beside it (holding ``x.md``), ``dangling.md`` to a missing file there."""
    setup_search_nav(ws)
    _write(ws / "outside" / "x.md", "---\ntitle: outside\n---\n\nNot staged.\n")
    (ws / "store" / "link").symlink_to("../outside", target_is_directory=True)
    (ws / "store" / "dangling.md").symlink_to("../outside/gone.md")
    return {}


def setup_mesh(ws: Path) -> dict[str, str]:
    _copy_fixture("mesh", ws / "mesh")
    return {}


def _init(ws: Path, root: Path, version: str = "1.0") -> None:
    _py(ws, "init", "--root", str(root), "--schema-version", version)


def setup_init1(ws: Path) -> dict[str, str]:
    _init(ws, ws / "store", "1.0")
    return {}


def setup_init2(ws: Path) -> dict[str, str]:
    _init(ws, ws / "store", "2.0")
    return {}


def setup_mesh_default(ws: Path) -> dict[str, str]:
    """The ``test_mesh_scope_default`` scenario: alpha+beta in a mesh project, lone standalone."""
    import test_mesh_scope_default as msd

    project = ws / "proj"
    alpha = project / "atlas" / "alpha"
    beta = project / "atlas" / "beta"
    lone = ws / "lone"
    project.mkdir(parents=True)
    (project / "atlas-mesh.json").write_text(json.dumps(msd.mesh_doc(False), indent=2) + "\n", encoding="utf-8")
    for store, pages in ((alpha, msd.ALPHA_PAGES), (beta, msd.BETA_PAGES), (lone, msd.LONE_PAGES)):
        _init(ws, store, "1.0")
        contract_path = store / "CONTRACT.json"
        contract = json.loads(contract_path.read_text(encoding="utf-8"))
        contract["compile"].pop("structure", None)
        contract_path.write_text(json.dumps(contract, indent=2) + "\n", encoding="utf-8")
        for rel, text in pages.items():
            _write(store / rel, text)
    return {}


def setup_mesh_default_git(ws: Path) -> dict[str, str]:
    setup_mesh_default(ws)
    project = ws / "proj"
    env = run_env(ws)
    _git(project, "init", "-q", "--initial-branch=main", env=env)
    _git(project, "add", "-A", env=env)
    _git(project, "commit", "-q", "-m", "mesh project", env=env)
    return {}


EVIDENCE_BODY = b"".join(f"line {i:03d} of the synthetic transcript\n".encode() for i in range(1, 201))


def setup_raw(ws: Path) -> dict[str, str]:
    """v0.15.0 raw/evidence store: one verbatim capture, a derived page citing lines 10-12."""
    import v015_testlib as lib

    root = lib.make_store(ws, "store", raw=True)
    rels = lib.synthetic_capture(root, "notes", "transcript", EVIDENCE_BODY)
    lib.derived_page(root, "notes/derived.md", rels["envelope"], rels["content_hash"])
    lib.write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
    lib.commit_all(root, "capture")
    (ws / "source.md").write_text("# Source\n\nA synthetic source document for ingest error paths.\n", encoding="utf-8")
    return {"envelope": rels["envelope"], "receipt": rels["receipt"]}


def setup_tgrep(ws: Path) -> dict[str, str]:
    """SCHEMA 2.0 raw store plus the adversarial fake tgrep (it searches every file it is given)."""
    import v015_testlib as lib

    root = lib.make_store(ws, "store", raw=True, schema_version="2.0")
    lib.synthetic_capture(root, "notes", "transcript", b"line one\nneedle raw sentinel\n")
    lib.write(root, "notes/beta.md", lib.page("Beta", body="The needle appears in beta. Needle again.\n"))
    lib.write(root, "notes/gamma.md", lib.page("Gamma", body="needle\nsecond needle line\n"))
    lib.write(root, "templates/t.md", lib.page("Tpl", body="needle in template\n"))
    lib.write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Beta](beta.md)\n- [Gamma](gamma.md)\n")
    lib.commit_all(root, "tgrep corpus")
    lib.fake_tgrep_dir(ws)
    return {}


TGREP_ENV = {"PATH": "{ws}/fakebin" + os.pathsep + os.environ.get("PATH", "")}


def setup_raw_deployed(ws: Path) -> dict[str, str]:
    """The raw store plus a deployment that grants raw admission and pins a (refusing) admission command."""
    import hashlib

    import v015_testlib as lib

    found = setup_raw(ws)
    admission = ws / "admission"
    admission.write_text("#!/bin/sh\necho 'synthetic admission refused the source' >&2\nexit 3\n", encoding="utf-8")
    admission.chmod(0o755)
    (ws / "allowed-signers").write_text("", encoding="utf-8")
    config = ws / "home" / ".config" / "atlas"
    config.mkdir(parents=True, exist_ok=True)
    (config / "deployment.json").write_text(json.dumps({
        "receipt_host": lib.STORE_ID.split("/")[0],
        "raw_ingest_stores": {lib.STORE_ID: lib.DOMAIN},
        "raw_admission": {"path": str(admission), "sha256": hashlib.sha256(admission.read_bytes()).hexdigest()},
        "admission_allowed_signers": str(ws / "allowed-signers"),
    }), encoding="utf-8")
    return found


def setup_raw_alias(ws: Path) -> dict[str, str]:
    """#84 raw identity: a Markdown hard link to a raw envelope must never become a recall candidate."""
    found = setup_raw(ws)
    root = ws / "store"
    os.link(root / found["envelope"], root / "notes" / "alias.md")
    (root / "notes" / "visible.md").write_text(
        "---\ntype: memory\ntitle: Visible\ncreated: 2026-12-01\n---\n\n# Visible\n\nThe synthetic transcript is summarised here.\n",
        encoding="utf-8",
    )
    return found


def setup_jdex(ws: Path) -> dict[str, str]:
    """v0.15.0 JDex-compliant store (registry, open + closed IDs, inbox, archive)."""
    import v015_testlib as lib

    root = lib.make_store(ws, "store", jdex=lib.JDEX_CAP, commit=False)
    lib.jdex_tree(root)
    lib.commit_all(root, "jdex tree")
    return {}


# PyYAML (>= 6.0.5) merge keys: a repeated ``<<`` keeps its last value only; a list merges from its end,
# skipping key nodes already merged through another alias (``exempt`` already holds ``base``'s), so the
# first mapping listed wins unless a later one overrides a key it shares; own keys override merged ones.
POLICY_YAML_MERGE = """\
policy_version: "2027.1"
issued_at: "2026-12-20T00:00:00Z"
issuer: &issuer test-issuer
x-defaults:
  base: &base {management_classification: managed, confidentiality_boundary: standard, compliance_state: inventoried}
  exempt: &exempt {<<: *base, management_classification: exempt, compliance_state: exempted}
  wave: &wave {migration_wave: 2, steward: *issuer}
namespaces: [{prefix: example.org/, complete: false}]
enforcement: {enforcement_at: "2027-06-01T00:00:00+02:00", status: &published published}
new_store_rule: {effective_from: "2027-02-12", status: *published}
stores:
  - &managed
    <<: *base
    store_key: example.org/test-owner/other-store
    steward: test-steward
    migration_wave: 1
    provisioned_on: 2026-12-01
  - <<: *managed
    <<: [*wave, *base, *exempt]
    store_key: example.org/test-owner/test-store
"""

# Two ``<<`` keys in one mapping: only the last one (``*wave``) merges, so ``stores[1]`` lacks the
# managed fields and the policy is unavailable in both engines.
POLICY_YAML_REPEATED_MERGE = """\
policy_version: "2027.1"
issued_at: "2026-12-20T00:00:00Z"
issuer: &issuer test-issuer
x-defaults:
  exempt: &exempt {management_classification: exempt, compliance_state: exempted}
  wave: &wave {migration_wave: 2, steward: *issuer}
namespaces: [{prefix: example.org/, complete: false}]
enforcement: {enforcement_at: "2027-06-01T00:00:00+02:00", status: &published published}
new_store_rule: {effective_from: "2027-02-12", status: *published}
stores:
  - &managed
    store_key: example.org/test-owner/other-store
    steward: test-steward
    management_classification: managed
    confidentiality_boundary: standard
    migration_wave: 1
    compliance_state: inventoried
    provisioned_on: 2026-12-01
  - <<: [*managed, *exempt]
    <<: *wave
    store_key: example.org/test-owner/test-store
"""


def setup_jdex_policy_yaml(ws: Path) -> dict[str, str]:
    """A JDex store and a YAML fleet policy sharing fields through anchors, aliases and merge keys."""
    setup_jdex(ws)
    _write(ws / "policy.yaml", POLICY_YAML_MERGE)
    return {}


def setup_jdex_policy_yaml_repeated_merge(ws: Path) -> dict[str, str]:
    """A JDex store and a YAML fleet policy whose store entry repeats the ``<<`` merge key."""
    setup_jdex(ws)
    _write(ws / "policy.yaml", POLICY_YAML_REPEATED_MERGE)
    return {}


def setup_jdex_legacy(ws: Path) -> dict[str, str]:
    """A legacy raw store plus a draft registry and mapping, ready for ``jdex migrate --dry-run``."""
    import v015_testlib as lib

    root = lib.make_store(ws, "store", raw=True)
    rels = lib.synthetic_capture(root, "notes", "cap", b"migration evidence line\n")
    lib.derived_page(root, "notes/derived.md", rels["envelope"], rels["content_hash"])
    lib.write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [Derived](derived.md)\n")
    lib.write(root, "inbox-item.md", lib.page("Loose", body="A loose page that the steward could not place yet in tests.\n"))
    lib.write(root, "index.md", "# Store\n\n- [Notes](notes/index.md)\n- [Loose](inbox-item.md)\n")
    lib.commit_all(root, "legacy layout")
    (ws / "draft-jdex.md").write_text(lib.registry_text(closed=False), encoding="utf-8")
    (ws / "mapping.jsonl").write_text(
        json.dumps({"src": "notes", "id": "10.11", "legacy": True}) + "\n" + json.dumps({"src": "inbox-item.md", "inbox": "10"}) + "\n",
        encoding="utf-8",
    )
    return {}


def _migration_atlas(ws: Path, *args: str) -> dict[str, Any]:
    proc = subprocess.run([sys.executable, str(ATLAS), *args, "--root", str(ws / "store"), "--now", NOW, "--json"],
                          capture_output=True, text=True, env=run_env(ws), cwd=ws, timeout=RUN_TIMEOUT)
    data = json.loads(proc.stdout)
    if proc.returncode != 0 or not data.get("ok"):
        raise AssertionError(f"fixture step atlas {' '.join(args)} exited {proc.returncode}: {proc.stdout}{proc.stderr}")
    return data


def setup_jdex_migration(ws: Path) -> dict[str, str]:
    """#84 coordinated JDex migration: a pinned checker, an origin remote and a plan ready for --apply."""
    import v015_testlib as lib

    lib.configure_checker(ws / "home" / ".config")
    root = lib.make_store(ws, "store")
    lib.write(root, "inbox-item.md", lib.page("Loose", body="A loose page that the steward could not place yet in tests.\n"))
    lib.write(root, "index.md", "# Store\n\n- [Notes](notes/index.md)\n- [Loose](inbox-item.md)\n")
    lib.commit_all(root, "legacy layout")
    (ws / "draft-jdex.md").write_text(lib.registry_text(closed=False), encoding="utf-8")
    (ws / "mapping.jsonl").write_text(
        json.dumps({"src": "notes", "id": "10.11", "legacy": True}) + "\n" + json.dumps({"src": "inbox-item.md", "inbox": "10"}) + "\n",
        encoding="utf-8",
    )
    bare = ws / "remote" / "store.git"
    bare.parent.mkdir(parents=True, exist_ok=True)
    env = run_env(ws)
    _git(ws, "init", "-q", "--bare", "--initial-branch=atlas", str(bare), env=env)
    _git(root, "remote", "add", "origin", str(bare), env=env)
    _git(root, "push", "-q", "origin", "atlas", env=env)
    plan = _migration_atlas(ws, "jdex", "migrate", "--dry-run", "--jdex", str(ws / "draft-jdex.md"), "--mapping", str(ws / "mapping.jsonl"), "--out", str(ws / "plans"))
    shutil.move(plan["plan_path"], ws / "plan.json")
    shutil.rmtree(ws / "plans")
    return {"mid": plan["migration_id"]}


def setup_jdex_migration_applied(ws: Path) -> dict[str, str]:
    found = setup_jdex_migration(ws)
    _migration_atlas(ws, "jdex", "migrate", "--apply", str(ws / "plan.json"), "--approved-by", "steward")
    return found


def setup_jdex_migration_published(ws: Path) -> dict[str, str]:
    found = setup_jdex_migration_applied(ws)
    _migration_atlas(ws, "jdex", "migrate", "--publish", found["mid"])
    return found


def setup_git_store(ws: Path) -> dict[str, str]:
    """A committed (non-raw) v0.15.0 store for ``mv``."""
    import v015_testlib as lib

    lib.make_store(ws, "store")
    return {}


MV_LINKS_BODY = (
    "Links: [abs](/notes/alpha.md#top), [rel](alpha.md), <https://example.org/x>, [[alpha.md|Alpha]], [[ alpha.md ]].\n"
    "Code `[skip](alpha.md)` and ``[skip2](alpha.md)`` stay put; [space](<my page.md>) and [enc](my%20page.md).\n\n"
    "```\n[fenced](alpha.md)\n```\n\n[ref]: alpha.md \"Alpha\"\n"
)


def setup_mv_links(ws: Path) -> dict[str, str]:
    """#84 mv link forms: store-absolute, wikilinks, code spans, payload stems, shared raw, custom staging."""
    import v015_testlib as lib

    root = lib.make_store(ws, "store", raw=True, commit=False)
    c = lib.contract(root)
    c["structure"]["staging_dir"] = "drafts"
    lib.set_contract(root, c)
    lib.write(root, "notes/my page.md", lib.page("My page"))
    lib.write(root, "notes/links.md", lib.page("Links", body=MV_LINKS_BODY))
    lib.write(root, "other/index.md", "# Other\n\n- [Links](../notes/links.md)\n")
    lib.write(root, "notes/legacy.md", "---\ntitle: Legacy: page\ntype: memory\ncreated: 2026-12-01\nrelates_to:\n  - path: notes/alpha.md\n---\n" + lib.MEMORY_BODY)
    shared = lib.synthetic_capture(root, "notes", "shared", b"shared evidence line\n")
    lib.derived_page(root, "notes/d1.md", shared["envelope"], shared["content_hash"], title="D1")
    lib.derived_page(root, "other/d2.md", shared["envelope"], shared["content_hash"], title="D2")
    single = lib.synthetic_capture(root, "notes", "single", b"single evidence line\n")
    lib.derived_page(root, "notes/d3.md", single["envelope"], single["content_hash"], title="D3")
    blob = lib.synthetic_capture(root, "notes", "blob", b"", representation="none", payload=b"%PDF-1.4 synthetic\n")
    lib.write(
        root,
        "notes/index.md",
        "# Notes\n\n- [Alpha](alpha.md)\n- [My page](<my page.md>)\n- [Links](links.md)\n- [Legacy](legacy.md)\n- [D1](d1.md)\n- [D3](d3.md)\n",
    )
    lib.write(root, "other/index.md", "# Other\n\n- [D2](d2.md)\n")
    lib.commit_all(root, "mv link forms")
    return {"shared": shared["envelope"], "single": single["envelope"], "blob": blob["envelope"], "blob_name": blob["envelope"].rsplit("/", 1)[1]}


def setup_mv_plain(ws: Path) -> dict[str, str]:
    """A compile-clean store whose pages use every link form ``mv`` rewrites."""
    import v015_testlib as lib

    root = lib.make_store(ws, "store", commit=False)
    body = "Links: [abs](/notes/alpha.md#top), [rel](alpha.md), [[alpha.md|Alpha]], [[ alpha.md ]], [ext](https://example.org/x).\n\n[ref]: alpha.md \"Alpha\"\n"
    lib.write(root, "notes/my page.md", lib.page("My page", body=lib.MEMORY_BODY + "See [alpha](alpha.md) and [links](links.md).\n"))
    lib.write(root, "notes/links.md", lib.page("Links", body=lib.MEMORY_BODY + body))
    lib.write(root, "notes/legacy.md", "---\ntitle: Legacy: page\ntype: memory\ncreated: 2026-12-01\nrelates_to:\n  - path: notes/alpha.md\n---\n" + lib.MEMORY_BODY)
    lib.write(root, "other/see.md", lib.page("See", body=lib.MEMORY_BODY + "Up: [links](../notes/links.md), [space](<../notes/my page.md>), [enc](../notes/my%20page.md).\n"))
    lib.write(root, "other/index.md", "# Other\n\n- [See](see.md)\n")
    lib.write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n- [My page](<my page.md>)\n- [Links](links.md)\n- [Legacy](legacy.md)\n")
    lib.commit_all(root, "mv link forms")
    return {}


def setup_contrib(ws: Path) -> dict[str, str]:
    _init(ws, ws / "store", "1.0")
    _copy_fixture("contributions", ws / "contrib")
    return {}


def setup_contrib_installed(ws: Path) -> dict[str, str]:
    setup_contrib(ws)
    _py(ws, "schema", "install", str(ws / "contrib" / "atlas-tasks-v0.6.0"), "--root", str(ws / "store"))
    return {}


def setup_legacy_source(ws: Path) -> dict[str, str]:
    _init(ws, ws / "store", "1.0")
    _write(ws / "legacy" / "notes.md", "# Old notes\n\nImported content that the steward will triage later.\n")
    _write(ws / "legacy" / "sub" / "deep.md", "# Deep\n\nNested legacy content.\n")
    _write(ws / "legacy" / "skip.bin", "binary-ish\n")
    return {}


def setup_mount(ws: Path) -> dict[str, str]:
    """A project repo, a seeded store remote and an empty remote; public URLs map to them."""
    env = run_env(ws)
    seeded = _bare(ws, "store.git")
    seed = ws / "seed"
    _git(ws, "clone", "-q", str(seeded), str(seed), env=env)
    _init(ws, seed, "1.0")
    _git(seed, "add", "-A", env=env)
    _git(seed, "commit", "-q", "-m", "seed store", env=env)
    _git(seed, "push", "-q", "origin", "main", env=env)
    shutil.rmtree(seed)
    _bare(ws, "empty.git")
    _git_repo(ws / "proj", ws=ws)
    return {}


def setup_store_init(ws: Path) -> dict[str, str]:
    """A consumer repository whose origin (a public URL) maps to a local bare remote."""
    bare = _bare(ws, "consumer.git")
    consumer = ws / "consumer"
    _git_repo(consumer, ws=ws)
    env = run_env(ws, local_remote_env(bare, CONSUMER_URL))
    _git(consumer, "remote", "add", "origin", CONSUMER_URL, env=env)
    _git(consumer, "push", "-q", "origin", "main", env=env)
    return {}


SETUPS: dict[str, Callable[[Path], dict[str, str]]] = {
    "empty": setup_empty,
    "mini": setup_mini,
    "search-nav": setup_search_nav,
    "promote-links-out": setup_promote_links_out,
    "newlines": setup_newlines,
    "newlines-staged": setup_newlines_staged,
    "mesh": setup_mesh,
    "mesh-default": setup_mesh_default,
    "mesh-default-git": setup_mesh_default_git,
    "init1": setup_init1,
    "init2": setup_init2,
    "raw": setup_raw,
    "raw-deployed": setup_raw_deployed,
    "raw-alias": setup_raw_alias,
    "jdex": setup_jdex,
    "jdex-policy-yaml": setup_jdex_policy_yaml,
    "jdex-policy-yaml-repeated-merge": setup_jdex_policy_yaml_repeated_merge,
    "tgrep": setup_tgrep,
    "jdex-legacy": setup_jdex_legacy,
    "git-store": setup_git_store,
    "jdex-migration": setup_jdex_migration,
    "jdex-migration-applied": setup_jdex_migration_applied,
    "jdex-migration-published": setup_jdex_migration_published,
    "mv-links": setup_mv_links,
    "mv-plain": setup_mv_plain,
    "contrib": setup_contrib,
    "contrib-installed": setup_contrib_installed,
    "legacy-source": setup_legacy_source,
    "mount": setup_mount,
    "store-init": setup_store_init,
}


# ---------------------------------------------------------------------------
# Case table
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class Case:
    """One parity case. ``args`` may use ``{ws}``, ``{store}`` and setup placeholders."""

    name: str
    args: tuple[str, ...]
    setup: str = "empty"
    cwd: str = ""
    env: dict[str, str] = field(default_factory=dict)
    stderr: str = "exact"  # exact | nonempty | ignore
    fs: bool = True


def C(name: str, *args: str, **kw: Any) -> Case:
    return Case(name, tuple(args), **kw)


def _command_paths() -> list[tuple[str, ...]]:
    import click

    from atlas_cli.cli import main

    out: list[tuple[str, ...]] = []

    def walk(cmd: click.Command, path: tuple[str, ...]) -> None:
        out.append(path)
        if isinstance(cmd, click.Group):
            for name in sorted(cmd.commands):
                walk(cmd.commands[name], (*path, name))

    walk(main, ())
    return out


def _help_cases() -> list[Case]:
    cases = [C("help-root-short", "-h"), C("no-arguments")]
    for path in _command_paths():
        cases.append(C("help-" + ("-".join(path) or "root"), *path, "--help"))
    return cases


S = "{store}"

BASIC = [
    C("version", "--version"),
    # Eager --help/--version: no inline value, and they act only after the whole
    # command line has parsed, the first one given first.
    C("usage-help-inline-value", "--help=x"),
    C("usage-help-inline-empty-value", "--help="),
    C("usage-help-inline-value-group", "recall", "--help=x"),
    C("usage-help-inline-value-command", "recall", "run", "--help=x"),
    C("usage-help-inline-value-after-argument", "recall", "run", "q", "--help=x"),
    C("usage-version-inline-value", "--version=x"),
    C("usage-version-inline-empty-value", "--version="),
    C("usage-version-then-unknown-option", "--version", "--bogus"),
    C("usage-version-then-help-inline-value", "--version", "--help=x"),
    C("usage-help-inline-value-then-version", "--help=x", "--version"),
    C("usage-help-then-unknown-option", "--help", "--bogus"),
    C("usage-unknown-option-then-help", "--bogus", "--help"),
    C("usage-unknown-option-then-version", "--bogus", "--version"),
    C("usage-version-on-subcommand", "recall", "--version"),
    C("version-then-help", "--version", "--help"),
    C("help-then-version", "--help", "--version"),
    C("version-then-command", "--version", "recall", "--bogus"),
    C("usage-unknown-command", "bogus"),
    C("usage-unknown-subcommand", "recall", "bogus"),
    C("usage-unknown-option", "validate", "--bogus"),
    C("usage-option-missing-value", "validate", "--root"),
    C("usage-missing-argument", "id"),
    C("usage-missing-required-option", "promote", "staging/x.md"),
    C("usage-bad-choice", "recall", "run", "q", "--engine", "nope"),
    C("usage-bad-choice-operation", "memory-migrate", "--operation", "nope"),
    C("usage-bad-int", "recall", "run", "q", "--limit", "many"),
    C("usage-bad-int-leading-underscore", "recall", "run", "q", "--limit", "_1"),
    C("usage-bad-int-trailing-underscore", "recall", "run", "q", "--limit", "1_"),
    C("usage-bad-int-double-underscore", "recall", "run", "q", "--limit", "1__0"),
    C("usage-extra-argument", "id", "a", "b"),
    C("usage-group-without-command", "graph"),
    C("id-plain", "id", "github.com/acme/alpha"),
    C("id-json", "id", "github.com/acme/alpha", "--json"),
    C("id-pointer-fragment", "id", "atlas://github.com/acme/alpha/notes/x.md#claim", "--json"),
    C("id-invalid", "id", "not a pointer", "--json"),
    C("id-invalid-text", "id", "not a pointer"),
]

INIT = [
    C("init-1.0-json", "init", "--root", S, "--json"),
    C("init-1.0-text", "init", "--root", S),
    C("init-2.0-json", "init", "--root", S, "--schema-version", "2.0", "--json"),
    C("init-bad-schema-version", "init", "--root", S, "--schema-version", "9.9", "--json"),
    C("init-existing-refused", "init", "--root", S, "--json", setup="init1"),
    C("init-force", "init", "--root", S, "--force", "--json", setup="init1"),
    C("init-cwd-default", "init", "--json", cwd="store", setup="init1"),
]

VALIDATE: list[Case] = []
for _setup in ("mini", "search-nav", "init1", "init2", "raw", "jdex", "newlines"):
    VALIDATE += [
        C(f"validate-{_setup}-dry-json", "validate", "--root", S, "--dry-run", "--json", setup=_setup),
        C(f"validate-{_setup}-text", "validate", "--root", S, setup=_setup),
        C(f"compile-{_setup}-json", "compile", "--root", S, "--json", setup=_setup),
        C(f"compile-{_setup}-dry-text", "compile", "--root", S, "--dry-run", setup=_setup),
    ]
VALIDATE += [
    C("validate-mini-type", "validate", "--root", S, "--type", "decision", "--dry-run", "--json", setup="mini"),
    C("validate-mini-path", "validate", "--root", S, "--path", "decisions/naming.md", "--dry-run", "--json", setup="mini"),
    C("validate-mini-path-text", "validate", "--root", S, "--path", "decisions", "--dry-run", setup="mini"),
    C("compile-raw-verify-payloads", "compile", "--root", S, "--verify-payloads", "--json", setup="raw"),
    C("compile-raw-migration-check", "compile", "--root", S, "--migration-check", "--now", NOW, "--json", setup="raw"),
    C("validate-jdex-now", "validate", "--root", S, "--now", NOW, "--json", setup="jdex"),
    C("validate-missing-root", "validate", "--root", "{ws}/nope", "--json"),
    C("validate-missing-root-text", "validate", "--root", "{ws}/nope"),
    C("validate-not-a-store", "validate", "--root", "{ws}/home", "--json"),
    C("compile-not-a-store", "compile", "--root", "{ws}/home"),
    C("validate-cwd-default", "validate", "--dry-run", "--json", cwd="store", setup="mini"),
]
for _store in ("platform", "ops", "research", "finance"):
    VALIDATE.append(C(f"validate-mesh-{_store}-dry-json", "validate", "--root", f"{{ws}}/mesh/stores/{_store}", "--dry-run", "--json", setup="mesh"))
VALIDATE.append(C("compile-mesh-platform-json", "compile", "--root", "{ws}/mesh/stores/platform", "--json", setup="mesh"))


def _mesh_default_cases() -> list[Case]:
    """The full ``test_mesh_scope_default`` command sequence, one case per step."""
    a, b, s, p = "{ws}/proj/atlas/alpha", "{ws}/proj/atlas/beta", "{ws}/lone", "{ws}/proj"
    steps: list[tuple[str, tuple[str, ...]]] = [
        ("validate-alpha-dry-json", ("validate", "--root", a, "--dry-run", "--json")),
        ("validate-beta-dry-text", ("validate", "--root", b, "--dry-run")),
        ("compile-lone-dry-json", ("compile", "--root", s, "--dry-run", "--json")),
        ("graph-drivers-json", ("graph", "drivers", "--root", a, "--json")),
        ("graph-drivers-text", ("graph", "drivers", "--root", a)),
        ("index-show-alpha-json", ("index", "show", "--root", a, "--json")),
        ("index-show-project-json", ("index", "show", "--root", p, "--json")),
        ("index-show-lone-json", ("index", "show", "--root", s, "--json")),
        ("index-status-project-json", ("index", "status", "--root", p, "--json")),
        ("index-status-lone-json", ("index", "status", "--root", s, "--json")),
        ("index-status-alpha-text", ("index", "status", "--root", a)),
        ("index-show-alpha-text", ("index", "show", "--root", a)),
    ]
    for label, root in (("alpha", a), ("beta", b), ("lone", s)):
        steps += [
            (f"recall-grep-{label}-json", ("recall", "run", "ranking recall", "--root", root, "--engine", "grep", "--json")),
            (f"recall-grep-{label}-text", ("recall", "run", "ranking recall", "--root", root, "--engine", "grep")),
            (f"recall-bm25-{label}-json", ("recall", "run", "ranking recall", "--root", root, "--engine", "bm25", "--json")),
            (f"recall-bm25-{label}-text", ("recall", "run", "ranking recall", "--root", root, "--engine", "bm25")),
        ]
    steps += [
        ("recall-default-alpha-json", ("recall", "run", "ranking", "--root", a, "--json")),
        ("recall-scope-mesh-alpha-json", ("recall", "run", "ranking", "--root", a, "--scope", "mesh", "--json")),
        ("recall-scope-mesh-alpha-bm25-text", ("recall", "run", "ranking", "--root", a, "--scope", "mesh", "--engine", "bm25")),
        ("recall-limit-alpha-json", ("recall", "run", "ranking", "--root", a, "--limit", "1", "--json")),
        ("graph-nodes-alpha-json", ("graph", "nodes", "--root", a, "--json")),
        ("graph-nodes-alpha-text", ("graph", "nodes", "--root", a)),
        ("graph-nodes-beta-json", ("graph", "nodes", "--root", b, "--json")),
        ("graph-nodes-where-json", ("graph", "nodes", "--root", a, "--where", "type=lesson", "--json")),
        ("graph-nodes-path-limit-json", ("graph", "nodes", "--root", a, "--path", "notes", "--limit", "1", "--json")),
        ("graph-edges-alpha-json", ("graph", "edges", "--root", a, "--all", "--json")),
        ("graph-edges-alpha-text", ("graph", "edges", "--root", a, "--all")),
        ("graph-edges-beta-json", ("graph", "edges", "--root", b, "--all", "--json")),
        ("graph-edges-from-json", ("graph", "edges", "--root", a, "--from", "notes/child.md", "--json")),
        ("graph-edges-kind-json", ("graph", "edges", "--root", a, "--all", "--kind", "derived_from", "--json")),
        ("graph-edges-no-selector", ("graph", "edges", "--root", a, "--json")),
        ("graph-neighbours-alpha-json", ("graph", "neighbours", "notes/child.md", "--root", a, "--hops", "2", "--json")),
        ("graph-neighbours-alpha-text", ("graph", "neighbours", "work/hub.md", "--root", a, "--direction", "in")),
        ("graph-neighbours-missing-page", ("graph", "neighbours", "notes/nope.md", "--root", a, "--json")),
        ("graph-export-json", ("graph", "export", "--root", a, "--format", "json", "--out", "{ws}/export", "--json")),
        ("graph-export-nanograph", ("graph", "export", "--root", a, "--format", "nanograph", "--out", "{ws}/export-ng", "--json")),
        ("compile-alpha-json", ("compile", "--root", a, "--json")),
        ("compile-beta-text", ("compile", "--root", b)),
        ("validate-lone-json", ("validate", "--root", s, "--json")),
        ("resolve-no-git-repo", ("resolve", "github.com/acme/alpha", "--cwd", p, "--json")),
        ("index-set-bm25-alpha", ("index", "set", "bm25", "--root", a, "--json")),
        ("index-set-default-build-project", ("index", "set", "bm25", "--root", p, "--default", "--build", "--json")),
        ("index-build-project-all", ("index", "build", "--root", p, "--all", "--json")),
        ("index-build-alpha-store", ("index", "build", "--root", p, "--store", "github.com/acme/alpha", "--json")),
    ]
    cases = [C(f"mesh-default-{n}", *args, setup="mesh-default") for n, args in steps]
    cases += [
        C("resolve-mesh-store-json", "resolve", "github.com/acme/alpha", "--cwd", p, "--json", setup="mesh-default-git"),
        C("resolve-mesh-page-text", "resolve", "atlas://github.com/acme/alpha/notes/child.md", "--cwd", p, setup="mesh-default-git"),
        C("resolve-mesh-unknown-json", "resolve", "github.com/acme/unknown", "--cwd", p, "--json", setup="mesh-default-git"),
        C("resolve-mesh-cwd-default", "resolve", "github.com/acme/beta", "--json", cwd="proj/atlas", setup="mesh-default-git"),
    ]
    return cases


RECALL = [
    C("recall-grep-mini-json", "recall", "run", "naming", "--root", S, "--engine", "grep", "--json", setup="mini"),
    C("recall-grep-mini-text", "recall", "run", "naming", "--root", S, "--engine", "grep", setup="mini"),
    C("recall-bm25-mini-json", "recall", "run", "naming", "--root", S, "--engine", "bm25", "--json", setup="mini"),
    C("recall-grep-newlines-json", "recall", "run", "successor", "--root", S, "--engine", "grep", "--json", setup="newlines"),
    C("recall-bm25-newlines-json", "recall", "run", "mesh", "--root", S, "--engine", "bm25", "--json", setup="newlines"),
    C("recall-bm25-search-nav-text", "recall", "run", "autogenesis", "--root", S, "--engine", "bm25", setup="search-nav"),
    C("recall-grep-search-nav-exits", "recall", "run", "work", "--root", S, "--include-exits", "--include-archived", "--json", setup="search-nav"),
    C("recall-mesh-scope-json", "recall", "run", "incident", "--root", "{ws}/mesh/stores/ops", "--scope", "mesh", "--json", setup="mesh"),
    C("recall-mesh-scope-text", "recall", "run", "service", "--root", "{ws}/mesh/stores/platform", "--scope", "mesh", setup="mesh"),
    C("recall-mesh-scope-bm25-rrf", "recall", "run", "service", "--root", "{ws}/mesh/stores/platform", "--scope", "mesh", "--engine", "bm25", "--rrf-k", "10", "--json", setup="mesh"),
    C("recall-missing-root", "recall", "run", "x", "--root", "{ws}/nope", "--json"),
    C("recall-tgrep-restricted-corpus", "recall", "run", "needle", "--root", S, "--profile", "atlas:tgrep", "--json", setup="tgrep", env=TGREP_ENV),
    C("recall-tgrep-text", "recall", "run", "needle", "--root", S, "--profile", "atlas:tgrep", setup="tgrep", env=TGREP_ENV),
    C("recall-tgrep-archived", "recall", "run", "needle", "--root", S, "--profile", "atlas:tgrep", "--include-archived", "--limit", "1", "--json", setup="tgrep", env=TGREP_ENV),
    C("recall-tgrep-no-tokens", "recall", "run", "!!", "--root", S, "--profile", "atlas:tgrep", "--json", setup="tgrep", env=TGREP_ENV),
    C("recall-tgrep-missing-binary", "recall", "run", "needle", "--root", S, "--profile", "atlas:tgrep", "--json", setup="tgrep"),
    C("recall-profiles-json", "recall", "profiles", "--root", S, "--json", setup="init2"),
    C("recall-profiles-text", "recall", "profiles", "--root", S, setup="init2"),
    C("recall-show-json", "recall", "show", "--root", S, "--json", setup="init2"),
    C("recall-show-v1-json", "recall", "show", "--root", S, "--json", setup="init1"),
    C("recall-status-json", "recall", "status", "--root", S, "--json", setup="init2"),
    C("recall-status-text", "recall", "status", "--root", S, setup="init2"),
    C("recall-validate-json", "recall", "validate", "--root", S, "--json", setup="init2"),
    C("recall-validate-missing-config", "recall", "validate", "--root", S, "--config", "{ws}/nope.json", "--json", setup="init2"),
    C("recall-activate-scan", "recall", "activate", "--profile", "atlas:scan", "--root", S, "--json", setup="init2"),
    C("recall-activate-ranked", "recall", "activate", "--profile", "atlas:ranked", "--root", S, "--json", setup="init2"),
    C("recall-activate-unknown", "recall", "activate", "--profile", "atlas:nope", "--root", S, "--json", setup="init2"),
    C("recall-activate-v1", "recall", "activate", "--profile", "atlas:scan", "--root", S, "--json", setup="init1"),
    C("recall-disable", "recall", "disable", "--root", S, "--json", setup="init2"),
    C("recall-index-build", "recall", "index", "build", "--root", S, "--json", setup="init2"),
    C("recall-index-build-text", "recall", "index", "build", "--root", S, setup="mini"),
]

INDEX = [
    C("index-set-bm25", "index", "set", "bm25", "--root", S, "--json", setup="init1"),
    C("index-set-grep-text", "index", "set", "grep", "--root", S, setup="init1"),
    C("index-set-build", "index", "set", "bm25", "--root", S, "--build", "--json", setup="mini"),
    C("index-set-unknown-engine", "index", "set", "nope", "--root", S, "--json", setup="init1"),
    C("index-unset", "index", "unset", "--root", S, "--json", setup="init1"),
    C("index-show-json", "index", "show", "--root", S, "--json", setup="mini"),
    C("index-status-text", "index", "status", "--root", S, setup="mini"),
    C("index-build", "index", "build", "--root", S, "--json", setup="mini"),
    C("index-build-force-text", "index", "build", "--root", S, "--force", setup="mini"),
    C("index-show-mesh-project", "index", "show", "--root", "{ws}/mesh", "--json", setup="mesh"),
    C("index-status-mesh-project", "index", "status", "--root", "{ws}/mesh", "--json", setup="mesh"),
]

EVIDENCE = [
    C("evidence-show-json", "evidence", "show", "notes/derived.md", "--root", S, "--json", setup="raw"),
    C("evidence-show-edge-budget", "evidence", "show", "notes/derived.md", "--edge", "1", "--max-tokens", "20", "--root", S, "--json", setup="raw"),
    C("evidence-show-text", "evidence", "show", "notes/derived.md", "--root", S, setup="raw"),
    C("evidence-show-no-edge", "evidence", "show", "notes/alpha.md", "--root", S, "--json", setup="raw"),
    C("evidence-selector-lines", "evidence", "selector", "{envelope}", "--lines", "10-12", "--root", S, "--json", setup="raw"),
    C("evidence-selector-heading-missing", "evidence", "selector", "{envelope}", "--heading", "Nope", "--root", S, "--json", setup="raw"),
    C("evidence-selector-pages-on-text", "evidence", "selector", "{envelope}", "--pages", "2-2", "--root", S, "--json", setup="raw"),
    C("evidence-selector-bad-range", "evidence", "selector", "{envelope}", "--lines", "12-10", "--root", S, "--json", setup="raw"),
    C("evidence-inspect-json", "evidence", "inspect", "{envelope}", "--root", S, "--json", setup="raw"),
    C("evidence-inspect-text", "evidence", "inspect", "{envelope}", "--root", S, setup="raw"),
    C("evidence-inspect-missing", "evidence", "inspect", "notes/nope.raw.md", "--root", S, "--json", setup="raw"),
    C("evidence-verify-json", "evidence", "verify", "--root", S, "--json", setup="raw"),
    C("evidence-verify-payloads", "evidence", "verify", "--root", S, "--verify-payloads", "--json", setup="raw"),
    C("evidence-verify-text", "evidence", "verify", "--root", S, setup="raw"),
    C("evidence-verify-no-raw", "evidence", "verify", "--root", S, "--json", setup="init1"),
]

JDEX = [
    C("jdex-check-json", "jdex", "check", "--root", S, "--now", NOW, "--json", setup="jdex"),
    C("jdex-check-text", "jdex", "check", "--root", S, "--now", NOW, setup="jdex"),
    C("jdex-check-not-enabled", "jdex", "check", "--root", S, "--json", setup="init1"),
    C("jdex-compliance-json", "jdex", "compliance", "--root", S, "--now", NOW, "--json", setup="jdex"),
    C("jdex-compliance-text", "jdex", "compliance", "--root", S, "--now", NOW, setup="jdex"),
    C("jdex-compliance-policy-yaml-merge", "jdex", "compliance", "--root", S, "--fleet-policy", "{ws}/policy.yaml", "--now", NOW, "--json", setup="jdex-policy-yaml"),
    C("validate-policy-yaml-merge", "validate", "--root", S, "--fleet-policy", "{ws}/policy.yaml", "--now", NOW, "--json", setup="jdex-policy-yaml"),
    C("jdex-compliance-policy-yaml-repeated-merge", "jdex", "compliance", "--root", S, "--fleet-policy", "{ws}/policy.yaml", "--now", NOW, "--json", setup="jdex-policy-yaml-repeated-merge"),
    C("validate-policy-yaml-repeated-merge", "validate", "--root", S, "--fleet-policy", "{ws}/policy.yaml", "--now", NOW, "--json", setup="jdex-policy-yaml-repeated-merge"),
    C("jdex-migrate-dry-run", "jdex", "migrate", "--dry-run", "--root", S, "--jdex", "{ws}/draft-jdex.md", "--mapping", "{ws}/mapping.jsonl", "--out", "{ws}/plans", "--now", NOW, "--json", setup="jdex-legacy"),
    C("jdex-migrate-dry-run-no-registry", "jdex", "migrate", "--dry-run", "--root", S, "--out", "{ws}/plans", "--now", NOW, "--json", setup="git-store"),
    C("jdex-archive-dry-run", "jdex", "archive", "10 Projects/10.11 Alpha/plan.md", "--year", "2026", "--root", S, "--now", NOW, "--dry-run", "--json", setup="jdex"),
    C("jdex-archive-close-dry-run", "jdex", "archive", "--close", "10.12", "--root", S, "--now", NOW, "--dry-run", "--json", setup="jdex"),
    C("jdex-archive-no-commit", "jdex", "archive", "10 Projects/10.11 Alpha/plan.md", "--year", "2026", "--root", S, "--now", NOW, "--no-commit", "--json", setup="jdex"),
    C("jdex-archive-commit", "jdex", "archive", "10 Projects/10.11 Alpha/plan.md", "--year", "2026", "--root", S, "--now", NOW, "--json", setup="jdex"),
    C("jdex-verify-unknown", "jdex", "verify", "01JUNKNOWNRECEIPT0000000000", "--root", S, "--json", setup="jdex"),
    C("jdex-archive-close-no-commit", "jdex", "archive", "--close", "10.11", "--root", S, "--now", NOW, "--no-commit", "--json", setup="jdex"),
    C("jdex-migrate-plan-checked", "jdex", "migrate", "--dry-run", "--root", S, "--jdex", "{ws}/draft-jdex.md", "--mapping", "{ws}/mapping.jsonl", "--out", "{ws}/plans", "--now", NOW, "--json", setup="jdex-migration"),
    C("jdex-migrate-plan-local-only-text", "jdex", "migrate", "--dry-run", "--local-only", "--root", S, "--jdex", "{ws}/draft-jdex.md", "--mapping", "{ws}/mapping.jsonl", "--out", "{ws}/plans", "--now", NOW, setup="jdex-migration"),
    C("jdex-migrate-plan-out-inside-store", "jdex", "migrate", "--dry-run", "--root", S, "--jdex", "{ws}/draft-jdex.md", "--mapping", "{ws}/mapping.jsonl", "--out", "{store}/plans", "--now", NOW, "--json", setup="jdex-migration"),
    C("jdex-migrate-apply", "jdex", "migrate", "--apply", "{ws}/plan.json", "--approved-by", "steward", "--root", S, "--now", NOW, "--json", setup="jdex-migration"),
    C("jdex-migrate-apply-text", "jdex", "migrate", "--apply", "{ws}/plan.json", "--approved-by", "steward", "--root", S, "--now", NOW, setup="jdex-migration"),
    C("jdex-migrate-apply-local-only", "jdex", "migrate", "--apply", "{ws}/plan.json", "--approved-by", "steward", "--local-only", "--staging", "{ws}/staging", "--root", S, "--now", NOW, "--json", setup="jdex-migration"),
    C("jdex-migrate-apply-staging-inside", "jdex", "migrate", "--apply", "{ws}/plan.json", "--approved-by", "steward", "--staging", "{store}/tmp", "--root", S, "--now", NOW, "--json", setup="jdex-migration"),
    C("jdex-migrate-apply-no-approver", "jdex", "migrate", "--apply", "{ws}/plan.json", "--root", S, "--now", NOW, "--json", setup="jdex-migration"),
    C("jdex-migrate-apply-resume", "jdex", "migrate", "--apply", "{ws}/plan.json", "--approved-by", "steward", "--root", S, "--now", NOW, "--json", setup="jdex-migration-applied"),
    C("jdex-migrate-publish", "jdex", "migrate", "--publish", "{mid}", "--root", S, "--now", NOW, "--json", setup="jdex-migration-applied"),
    C("jdex-migrate-publish-local-only", "jdex", "migrate", "--publish", "{mid}", "--local-only", "--root", S, "--now", NOW, "--json", setup="jdex-migration-applied"),
    C("jdex-migrate-rollback-staged-dry-run", "jdex", "migrate", "--rollback", "{mid}", "--dry-run", "--root", S, "--now", NOW, "--json", setup="jdex-migration-applied"),
    C("jdex-migrate-rollback-staged", "jdex", "migrate", "--rollback", "{mid}", "--root", S, "--now", NOW, "--json", setup="jdex-migration-applied"),
    C("jdex-migrate-rollback-staged-local-only", "jdex", "migrate", "--rollback", "{mid}", "--local-only", "--root", S, "--now", NOW, "--json", setup="jdex-migration-applied"),
    C("jdex-verify-staged", "jdex", "verify", "{mid}", "--root", S, "--json", setup="jdex-migration-applied"),
    C("jdex-verify-published", "jdex", "verify", "{mid}", "--root", S, "--json", setup="jdex-migration-published"),
    C("jdex-verify-published-text", "jdex", "verify", "{mid}", "--root", S, setup="jdex-migration-published"),
    C("jdex-migrate-publish-again", "jdex", "migrate", "--publish", "{mid}", "--root", S, "--now", NOW, "--json", setup="jdex-migration-published"),
    C("jdex-migrate-rollback-published-dry-run", "jdex", "migrate", "--rollback", "{mid}", "--dry-run", "--root", S, "--now", NOW, "--json", setup="jdex-migration-published"),
    C("jdex-migrate-rollback-published", "jdex", "migrate", "--rollback", "{mid}", "--root", S, "--now", NOW, "--json", setup="jdex-migration-published"),
    C("jdex-compliance-published", "jdex", "compliance", "--root", S, "--now", NOW, "--json", setup="jdex-migration-published"),
    C("jdex-compliance-published-attest", "jdex", "compliance", "--root", S, "--now", NOW, "--attest", "--json", setup="jdex-migration-published"),
    C("jdex-check-published", "jdex", "check", "--root", S, "--now", NOW, "--json", setup="jdex-migration-published"),
    C("jdex-archive-close-migrated", "jdex", "archive", "--close", "10.12", "--root", S, "--now", NOW, "--json", setup="jdex-migration-published"),
    C("jdex-archive-move-migrated", "jdex", "archive", "10 Projects/10.11 Alpha/alpha.md", "--root", S, "--now", NOW, "--json", setup="jdex-migration-published"),
    C("mv-jdex-migrated-page", "mv", "10 Projects/10.11 Alpha/alpha.md", "10 Projects/10.11 Alpha/alpha-renamed.md", "--root", S, "--now", NOW, "--json", setup="jdex-migration-published"),
]

MV = [
    C("mv-dry-run", "mv", "notes/alpha.md", "notes/beta.md", "--root", S, "--now", NOW, "--dry-run", "--json", setup="git-store"),
    C("mv-dry-run-text", "mv", "notes/alpha.md", "notes/beta.md", "--root", S, "--now", NOW, "--dry-run", setup="git-store"),
    C("mv-no-commit", "mv", "notes/alpha.md", "notes/beta.md", "--root", S, "--now", NOW, "--no-commit", "--json", setup="git-store"),
    C("mv-commit", "mv", "notes/alpha.md", "archive/alpha.md", "--reason", "archived", "--root", S, "--now", NOW, "--json", setup="git-store"),
    C("mv-jdex-into-id", "mv", "10 Projects/10.11 Alpha/plan.md", "10 Projects/10.12 Beta/plan.md", "--root", S, "--now", NOW, "--no-commit", "--json", setup="jdex"),
    C("mv-missing-source", "mv", "notes/nope.md", "notes/x.md", "--root", S, "--json", setup="git-store"),
    C("mv-bad-reason", "mv", "notes/alpha.md", "x.md", "--reason", "bogus", "--root", S, setup="git-store"),
    C("mv-bad-now", "mv", "notes/alpha.md", "notes/beta.md", "--root", S, "--now", "yesterday", "--dry-run", "--json", setup="git-store"),
    C("mv-links-dry-run", "mv", "notes/alpha.md", "archive/alpha.md", "--root", S, "--now", NOW, "--dry-run", "--json", setup="mv-links"),
    C("mv-links-rollback", "mv", "notes/alpha.md", "archive/alpha.md", "--root", S, "--now", NOW, "--json", setup="mv-links"),
    C("mv-plain-commit", "mv", "notes/alpha.md", "archive/alpha.md", "--root", S, "--now", NOW, "--json", setup="mv-plain"),
    C("mv-plain-space-name", "mv", "notes/my page.md", "kb/my page.md", "--root", S, "--now", NOW, "--no-commit", "--json", setup="mv-plain"),
    C("mv-plain-folder-text", "mv", "notes", "kb/notes", "--root", S, "--now", NOW, setup="mv-plain"),
    C("mv-links-folder", "mv", "notes", "kb/notes", "--root", S, "--now", NOW, "--no-commit", "--json", setup="mv-links"),
    C("mv-links-space-name", "mv", "notes/my page.md", "kb/my page.md", "--root", S, "--now", NOW, "--json", setup="mv-links"),
    C("mv-staging-dir-refused", "mv", "notes/alpha.md", "drafts/alpha.md", "--root", S, "--now", NOW, "--json", setup="mv-links"),
    C("mv-payload-stem-refused", "mv", "{blob}", "notes/renamed.raw.md", "--root", S, "--now", NOW, "--json", setup="mv-links"),
    C("mv-payload-travels", "mv", "{blob}", "kb/{blob_name}", "--root", S, "--now", NOW, "--no-commit", "--json", setup="mv-links"),
    C("mv-shared-raw-refused", "mv", "{shared}", "other/shared.raw.md", "--root", S, "--now", NOW, "--json", setup="mv-links"),
    C("mv-single-raw-rename", "mv", "{single}", "kb/single.raw.md", "--root", S, "--now", NOW, "--json", setup="mv-links"),
]

SCHEMA = [
    C("schema-install-tasks", "schema", "install", "{ws}/contrib/atlas-tasks-v0.6.0", "--root", S, "--json", setup="contrib"),
    C("schema-install-todo-text", "schema", "install", "{ws}/contrib/atlas-todo-v0.2.0", "--root", S, setup="contrib"),
    C("schema-install-missing", "schema", "install", "{ws}/contrib/nope", "--root", S, "--json", setup="contrib"),
    C("schema-install-again", "schema", "install", "{ws}/contrib/atlas-tasks-v0.6.0", "--root", S, "--json", setup="contrib-installed"),
    C("schema-install-force", "schema", "install", "{ws}/contrib/atlas-tasks-v0.6.0", "--root", S, "--force", "--json", setup="contrib-installed"),
    C("schema-uninstall", "schema", "uninstall", "atlas-tasks", "--root", S, "--json", setup="contrib-installed"),
    C("schema-uninstall-unknown", "schema", "uninstall", "atlas-nope", "--root", S, "--json", setup="contrib"),
    C("schema-new", "schema", "new", "acme-things", "--claim", "things", "--root", S, "--json", setup="contrib"),
    C("schema-new-text", "schema", "new", "acme-things", "--root", S, setup="contrib"),
    C("schema-memory-rung", "schema", "memory-rung", "--set", "warn", "--root", S, "--json", setup="init1"),
    C("schema-memory-rung-mini", "schema", "memory-rung", "--set", "error", "--root", S, setup="mini"),
    C("schema-upgrade-dry-run", "schema", "upgrade", "--root", S, "--json", setup="init1"),
    C("schema-upgrade-apply", "schema", "upgrade", "--root", S, "--apply", "--json", setup="init1"),
    C("schema-upgrade-mini-apply-text", "schema", "upgrade", "--root", S, "--apply", setup="mini"),
    C("schema-upgrade-bad-target", "schema", "upgrade", "--root", S, "--to", "9.9", "--json", setup="init1"),
]

MIGRATE = [
    C("migrate-dir", "migrate", "{ws}/legacy", "--root", S, "--json", setup="legacy-source"),
    C("migrate-file-text", "migrate", "{ws}/legacy/notes.md", "--root", S, setup="legacy-source"),
    C("migrate-into", "migrate", "{ws}/legacy", "--root", S, "--into", "inbox", "--json", setup="legacy-source"),
    C("migrate-missing-source", "migrate", "{ws}/nope", "--root", S, "--json", setup="legacy-source"),
    C("promote-decision", "promote", "secret.md", "--to", "decisions/secret.md", "--type", "decision", "--root", S, "--json", setup="search-nav"),
    C("promote-text", "promote", "staging/secret.md", "--to", "experiences/secret.md", "--root", S, setup="search-nav"),
    C("promote-missing", "promote", "nope.md", "--to", "decisions/x.md", "--root", S, "--json", setup="search-nav"),
    # A missing component before ``..`` must not hide the link after it, nor a dangling link its target:
    # both resolve outside the store, so nothing is written there and the staged file stays.
    C("promote-to-missing-parent-then-link-out", "promote", "secret.md", "--to", "missing/../link/new.md", "--root", S, "--json", setup="promote-links-out"),
    C("promote-to-dangling-link-out", "promote", "secret.md", "--to", "dangling.md", "--root", S, "--json", setup="promote-links-out"),
    C("promote-from-missing-parent-then-link-out", "promote", "missing/../link/x.md", "--to", "decisions/x.md", "--root", S, "--json", setup="promote-links-out"),
    C("newlines-promote-cr-index", "promote", "crlf.md", "--to", "decisions/crlf.md", "--root", S, "--json", setup="newlines-staged"),
    C("memory-migrate-assess-mini", "memory-migrate", "--root", S, "--operation", "assess", "--json", setup="mini"),
    C("memory-migrate-assess-text", "memory-migrate", "--root", S, "--operation", "assess", setup="search-nav"),
    C("memory-migrate-inventory", "memory-migrate", "--root", S, "--operation", "inventory", "--json", setup="mini"),
    C("memory-migrate-inventory-batch", "memory-migrate", "--root", S, "--operation", "inventory", "--batch", "1", "--json", setup="search-nav"),
    C("memory-migrate-apply", "memory-migrate", "--root", S, "--operation", "apply", "--json", setup="init1"),
]

MOUNT = [
    C("mount-seeded-store", "mount", STORE_URL, "--target", "store", "--cwd", "{ws}/proj", "--json", setup="mount", env={"@remote": "store.git=" + STORE_URL}),
    C("mount-seeded-store-text", "mount", STORE_URL, "--target", "store", "--cwd", "{ws}/proj", setup="mount", env={"@remote": "store.git=" + STORE_URL}),
    C("mount-empty-remote", "mount", "https://github.com/example/empty.git", "--target", "store", "--cwd", "{ws}/proj", "--json", setup="mount", env={"@remote": "empty.git=https://github.com/example/empty.git"}),
    C("mount-default-target", "mount", "github.com/example/store", "--cwd", "{ws}/proj", "--json", setup="mount", env={"@remote": "store.git=" + STORE_URL}),
    C("mount-target-outside-repo", "mount", "github.com/example/store", "--target", "{ws}/outside", "--cwd", "{ws}/proj", "--json", setup="mount"),
    C("mount-file-url-rejected", "mount", "file://{ws}/remote/store.git", "--target", "store", "--cwd", "{ws}/proj", "--json", setup="mount", env={"GIT_ALLOW_PROTOCOL": "file"}),
    C("mount-not-a-repo", "mount", "github.com/example/store", "--cwd", "{ws}/home", "--json", setup="mount"),
    C("store-init-shared", "store", "init", "--strategy", "shared", "--cwd", "{ws}/consumer", "--json", setup="store-init", env={"@remote": "consumer.git=" + CONSUMER_URL}),
    C("store-init-shared-2.0-text", "store", "init", "--strategy", "shared", "--schema-version", "2.0", "--cwd", "{ws}/consumer", setup="store-init", env={"@remote": "consumer.git=" + CONSUMER_URL}),
    C("store-init-not-a-repo", "store", "init", "--strategy", "shared", "--cwd", "{ws}/home", "--json", setup="store-init"),
    C("store-rehost-not-a-repo", "store", "rehost", "--destination-strategy", "dedicated", "--remote", "https://github.com/example/dest.git", "--cwd", "{ws}/home", "--json", setup="store-init"),
    C("store-rehost-no-mesh", "store", "rehost", "--destination-strategy", "dedicated", "--remote", "https://github.com/example/dest.git", "--cwd", "{ws}/consumer", "--json", setup="store-init"),
    C("store-rehost-dedicated-without-remote", "store", "rehost", "--destination-strategy", "dedicated", "--cwd", "{ws}/consumer", "--json", setup="store-init"),
]

_INGEST_NAME = ("--dir", "notes", "--slug", "source", "--date", "2026-12-20")
_ADMISSION_KEYS = ("--policy", "{ws}/source.md", "--signing-key", "{ws}/source.md", "--public-key", "{ws}/source.md", "--audit-log", "{ws}/audit.log")

INGEST = [
    C("ingest-missing-policy", "ingest", "{ws}/source.md", "--root", "{store}", "--dir", "notes", "--slug", "source", "--date", "2026-12-20", "--json", setup="raw", env={"ATLAS_RAW_ADMISSION_CMD": "{ws}/no-such-admission"}),
    C("ingest-missing-source", "ingest", "{ws}/nope.md", "--root", "{store}", "--json", setup="raw"),
    C("ingest-not-a-store", "ingest", "{ws}/nope.md", "--root", "{ws}/home", "--json"),
    C("ingest-raw-disabled", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, "--json", setup="mini"),
    C("ingest-store-not-granted", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, "--json", setup="raw"),
    C("ingest-missing-policy-deployed", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, "--json", setup="raw-deployed"),
    C("ingest-missing-policy-deployed-text", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, setup="raw-deployed"),
    C("ingest-admission-cmd-mismatch", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, "--admission-cmd", "{ws}/evil", "--json", setup="raw-deployed"),
    C("ingest-admission-env-mismatch", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, "--json", setup="raw-deployed", env={"ATLAS_RAW_ADMISSION_CMD": "{ws}/evil"}),
    C("ingest-signers-override", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, "--allowed-signers", "{ws}/other", "--json", setup="raw-deployed"),
    C("ingest-bundle-not-dir", "ingest", "--bundle", "{ws}/nope", "--root", S, "--json", setup="raw-deployed"),
    C("ingest-source-and-bundle", "ingest", "{ws}/source.md", "--bundle", "{ws}/nope", "--root", S, "--json", setup="raw-deployed"),
    C("ingest-no-source", "ingest", "--root", S, "--json", setup="raw-deployed"),
    C("ingest-link-missing", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, "--link", "notes/nope.md", "--json", setup="raw-deployed"),
    C("ingest-bad-slug", "ingest", "{ws}/source.md", "--root", S, "--dir", "notes", "--slug", "Bad Slug", "--json", setup="raw-deployed"),
    C("ingest-folder-escape", "ingest", "{ws}/source.md", "--root", S, "--dir", "../x", "--slug", "source", *_ADMISSION_KEYS, "--json", setup="raw-deployed"),
    C("ingest-staging-folder", "ingest", "{ws}/source.md", "--root", S, "--dir", "staging/x", "--slug", "source", *_ADMISSION_KEYS, "--json", setup="raw-deployed"),
    C("ingest-bad-date", "ingest", "{ws}/source.md", "--root", S, "--dir", "notes", "--slug", "source", "--date", "2026-2-30", *_ADMISSION_KEYS, "--json", setup="raw-deployed"),
    C("ingest-admission-denied", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, *_ADMISSION_KEYS, "--json", setup="raw-deployed"),
    C("ingest-admission-denied-text", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, *_ADMISSION_KEYS, setup="raw-deployed"),
    C("ingest-admission-denied-no-commit", "ingest", "{ws}/source.md", "--root", S, *_INGEST_NAME, *_ADMISSION_KEYS, "--no-commit", "--link", "notes/alpha.md", "--json", setup="raw-deployed"),
    C("evidence-verify-deployed", "evidence", "verify", "--root", S, "--json", setup="raw-deployed"),
    C("compile-raw-deployed", "compile", "--root", S, "--now", NOW, "--json", setup="raw-deployed"),
    C("recall-raw-alias-grep", "recall", "run", "synthetic", "--root", S, "--engine", "grep", "--json", setup="raw-alias"),
    C("recall-raw-alias-bm25", "recall", "run", "synthetic", "--root", S, "--engine", "bm25", "--json", setup="raw-alias"),
    C("recall-raw-alias-archived", "recall", "run", "synthetic", "--root", S, "--include-archived", "--json", setup="raw-alias"),
    C("validate-raw-alias", "validate", "--root", S, "--json", setup="raw-alias"),
    C("evidence-show-raw-alias", "evidence", "show", "notes/alias.md", "--edge", "1", "--max-tokens", "50", "--root", S, "--json", setup="raw-alias"),
]

AUTH = [
    C("auth-status-json", "auth", "status", "--json"),
    C("auth-status-text", "auth", "status"),
    C("auth-list-json", "auth", "list", "--json"),
    C("auth-list-org", "auth", "list", "--org", "example", "--json"),
    C("auth-unknown-action", "auth", "bogus", "--json"),
    C("auth-login-ssh", "auth", "login", "--host", "example.org", "--ssh", "--json"),
    C("auth-logout-unknown-host", "auth", "logout", "--host", "example.org", "--json"),
]

CASES: list[Case] = [*BASIC, *_help_cases(), *INIT, *VALIDATE, *_mesh_default_cases(), *RECALL, *INDEX, *EVIDENCE, *JDEX, *MV, *SCHEMA, *MIGRATE, *MOUNT, *INGEST, *AUTH]


def selected_cases() -> list[Case]:
    if not ONLY:
        return CASES
    return [c for c in CASES if any(s in c.name for s in ONLY)]


# ---------------------------------------------------------------------------
# Runner
# ---------------------------------------------------------------------------


@dataclass
class Result:
    exit_code: int
    stdout: str
    stderr: str
    snapshot: dict[str, str]


def _remote_refs(bare: Path, mid: str | None) -> str:
    def normalise_reason(match: re.Match[str]) -> str:
        # Both engines apply the same plan. Never mask a different id with the same time prefix.
        reason_id = match[2]
        if reason_id == mid:
            reason_id = ULID.sub(r"\1<ULID>", reason_id)
        return f"{match[1]}{reason_id}{match[3]}<TOKEN>"

    listing = _git(bare, "--git-dir=.", "for-each-ref", "--format=%(refname) %(objectname) %(objecttype)")
    refs = []
    for line in listing.splitlines():
        name, oid, kind = line.split(" ")
        if name != "refs/atlas-lock/migration":
            refs.append(f"{name} {oid}")
            continue
        target = oid
        if kind == "blob":
            # Unlike _git, preserve all bytes including trailing whitespace.
            data = subprocess.check_output(["git", "--git-dir=.", "cat-file", "blob", oid], cwd=bare, env=run_env(bare), timeout=120)
            text, expiries = LOCK_EXPIRY.subn(r"\1<EXPIRES_AT>", data.decode("utf-8", "surrogateescape"))
            text, reasons = LOCK_REASON.subn(normalise_reason, text)
            if expiries == reasons == 1:
                target = repr(text)
        refs.append(f"{name} {kind} {target}")
    return "\n".join(refs)


class Workspace:
    """One temp base per test run: ``ws/`` (the live tree) and ``cache/<setup>`` (pristine copies)."""

    def __init__(self) -> None:
        self.base = Path(tempfile.mkdtemp(prefix="atlas-parity-")).resolve()
        self.ws = self.base / "ws"
        self.cache = self.base / "cache"
        self.vars: dict[str, dict[str, str]] = {}

    def close(self) -> None:
        shutil.rmtree(self.base, ignore_errors=True)

    def _reset(self) -> None:
        if self.ws.exists():
            shutil.rmtree(self.ws)
        (self.ws / "home" / ".config").mkdir(parents=True)

    def restore(self, setup: str) -> dict[str, str]:
        pristine = self.cache / setup
        if setup not in self.vars:
            self._reset()
            self.vars[setup] = SETUPS[setup](self.ws) or {}
            shutil.copytree(self.ws, pristine, symlinks=True)
        if self.ws.exists():
            shutil.rmtree(self.ws)
        shutil.copytree(pristine, self.ws, symlinks=True)
        return self.vars[setup]

    def placeholders(self, setup: str) -> dict[str, str]:
        return {"ws": str(self.ws), "store": str(self.ws / "store"), **self.vars.get(setup, {})}

    def normalise(self, text: str) -> str:
        text = er.normalise_prog(text, PROG)
        text = er.normalise_paths(text, [(str(self.ws), "<WS>"), (os.path.realpath(self.ws), "<WS>")])
        text = er.normalise_recent_timestamps(text)
        text = GENERATION.sub("<GENERATION>", text)
        text, ulids = ULID.subn(r"\1<ULID>", text)
        if ulids and '"migration_id"' in text:
            text = PLAN_DIGEST.sub(r"\1<PLAN-DIGEST>\2", text)
        text = TIMING_KEYS.sub(r"\1<TIME>", text)
        return TIMING_TEXT.sub("<TIME>", text)

    def snapshot(self, mid: str | None = None) -> dict[str, str]:
        snap = er.snapshot_tree(self.ws, normalise=self.normalise, git_detail="full")
        snap = {ULID.sub(r"\1<ULID>", k): v for k, v in snap.items() if not k.startswith("remote/")}
        remote = self.ws / "remote"
        if remote.is_dir():
            for bare in sorted(remote.iterdir()):
                snap[f"remote/{bare.name}#refs"] = _remote_refs(bare, mid)
        return snap

    def run(self, case: Case, cmd: list[str]) -> Result:
        self.restore(case.setup)
        subst = self.placeholders(case.setup)
        args = [_subst(a, subst) for a in case.args]
        extra: dict[str, str] = {}
        for k, v in case.env.items():
            if k == "@remote":
                name, url = v.split("=", 1)
                extra.update(local_remote_env(self.ws / "remote" / name, url))
            else:
                extra[k] = _subst(v, subst)
        cwd = self.ws / case.cwd if case.cwd else self.ws
        proc = subprocess.run(
            [*cmd, *args],
            cwd=cwd,
            env=run_env(self.ws, extra),
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=RUN_TIMEOUT,
        )
        out = proc.stdout.decode("utf-8", "replace")
        err = proc.stderr.decode("utf-8", "replace")
        return Result(proc.returncode, self.normalise(out), self.normalise(err), self.snapshot(subst.get("mid")) if case.fs else {})

    def python(self, case: Case) -> Result:
        return self.run(case, [sys.executable, str(ATLAS)])

    def rust(self, case: Case, binary_path: Path) -> Result:
        return self.run(case, [str(binary_path)])


def _subst(value: str, mapping: dict[str, str]) -> str:
    for k, v in mapping.items():
        value = value.replace("{" + k + "}", v)
    return value


def _udiff(a: str, b: str, label: str) -> str:
    lines = list(difflib.unified_diff(a.splitlines(), b.splitlines(), f"python {label}", f"rust {label}", lineterm="", n=2))
    if len(lines) > 80:
        lines = [*lines[:80], f"... ({len(lines) - 80} more diff lines)"]
    return "\n".join(lines)


def compare(case: Case, py: Result, rs: Result) -> list[str]:
    """Human-readable parity failures (empty list = parity)."""
    problems: list[str] = []
    if (
        case.name in {"no-arguments", "usage-group-without-command"}
        and (py.exit_code, rs.exit_code) == (2, 0)
        and not py.stdout and not rs.stderr
        and py.stderr.startswith("Usage: ") and py.stderr == rs.stdout
    ):
        py = Result(0, py.stderr, "", py.snapshot)
    if py.exit_code != rs.exit_code:
        problems.append(f"exit code: python={py.exit_code} rust={rs.exit_code}")
    py_ok, py_json = er.loads_json(py.stdout) if "--json" in case.args else (False, None)
    rs_ok, rs_json = er.loads_json(rs.stdout) if py_ok else (False, None)
    if py_ok and rs_ok:
        paths = er.json_diff(py_json, rs_json)
        if paths:
            problems.append("stdout JSON differs at: " + ", ".join(paths) + "\n" + _udiff(json.dumps(py_json, indent=2), json.dumps(rs_json, indent=2), "stdout.json"))
    elif py.stdout != rs.stdout:
        problems.append("stdout differs:\n" + _udiff(py.stdout, rs.stdout, "stdout"))
    py_err, rs_err = py.stderr, rs.stderr
    if py.exit_code == rs.exit_code == 2:
        py_err = er.normalise_click_usage_error(py_err)
        rs_err = er.normalise_click_usage_error(rs_err)
    if case.stderr == "exact" and py_err != rs_err:
        problems.append("stderr differs:\n" + _udiff(py.stderr, rs.stderr, "stderr"))
    elif case.stderr == "nonempty" and bool(py.stderr.strip()) != bool(rs.stderr.strip()):
        problems.append(f"stderr presence differs: python={bool(py.stderr.strip())} rust={bool(rs.stderr.strip())}")
    if case.fs:
        d = er.diff_snapshots(py.snapshot, rs.snapshot)
        if not d["equal"]:
            problems.append(
                "filesystem differs: "
                + json.dumps({k: d[k] for k in ("only_python", "only_rust", "content_differs", "truncated")}, indent=2)
            )
    return problems


class RemoteSnapshot(unittest.TestCase):
    def test_only_migration_lease_and_token_may_differ(self) -> None:
        workspace = Workspace()
        self.addCleanup(workspace.close)
        bare = _bare(workspace.ws, "store.git")
        mid = "01MA9E9N80" + "A" * 16
        digest = "sha256:" + "b" * 64
        lock = "refs/atlas-lock/migration"

        def snapshot(content: str, ref: str = lock, kind: str = "blob") -> str:
            path = workspace.ws / "blob"
            _write(path, content)
            oid = _git(bare, "hash-object", "-w", "-t", kind, str(path))
            _git(bare, "update-ref", ref, oid)
            return workspace.snapshot(mid)["remote/store.git#refs"]

        blob = json.dumps({"holder": "steward", "expires_at": FIXED_GIT_DATE, "reason": f"jdex {mid} {digest} {'c' * 32}"})
        changed = blob.replace("10:00:00", "10:00:01").replace("c" * 32, "d" * 32)
        expected = snapshot(blob)
        self.assertEqual(expected, snapshot(changed))
        for before, after in (("steward", "other"), (mid, mid[:-1] + "B"), (digest, digest[:-1] + "a"), ("c" * 32, "<TOKEN>")):
            with self.subTest(field=before):
                self.assertNotEqual(expected, snapshot(blob.replace(before, after)))
        self.assertNotEqual(expected, snapshot(blob + "\n"))
        self.assertNotEqual(snapshot(""), snapshot("", kind="tree"))
        other = "refs/atlas-lock/other"
        self.assertNotEqual(snapshot(blob, other), snapshot(changed, other))


class ClickCompatibility(unittest.TestCase):
    def test_usage_error_spelling_only(self) -> None:
        old = "Usage: atlas.py [OPTIONS]\nTry 'atlas.py -h' for help.\n\nError: No such option: --bogus\n"
        new = "Usage: atlas.py [OPTIONS]\nTry 'atlas.py --help' for help.\n\nError: No such option '--bogus'.\n"
        case = C("usage-unknown-option", "--bogus")
        self.assertEqual(compare(case, Result(2, "", new, {}), Result(2, "", old, {})), [])
        self.assertTrue(compare(case, Result(2, "", new.replace("--bogus", "--other"), {}), Result(2, "", old, {})))
        self.assertEqual(er.normalise_click_usage_error("Try 'atlas.py --help' for help.\n"), "Try 'atlas.py --help' for help.\n")

    def test_empty_group_help_still_requires_identical_content(self) -> None:
        case = C("no-arguments")
        py = Result(2, "", "Usage: atlas.py\n", {})
        rs = Result(0, "Usage: atlas.py\n", "", {})
        self.assertEqual(compare(case, py, rs), [])
        self.assertTrue(compare(case, py, Result(0, "different\n", "", {})))
        self.assertTrue(compare(case, Result(2, "", "", {}), Result(0, "", "", {})))
        self.assertTrue(compare(C("another-case"), py, rs))


# ---------------------------------------------------------------------------
# Generated parity tests
# ---------------------------------------------------------------------------


class RustParity(unittest.TestCase):
    """One generated ``test_<case>`` per selected case; skipped without a binary."""

    maxDiff = None
    workspace: Workspace
    binary_path: Path

    @classmethod
    def setUpClass(cls) -> None:
        found = binary()
        if found is None:
            msg = "no atlas-rs binary (" + er.missing_binary_message(os.environ).splitlines()[0] + ")"
            if REQUIRE:
                raise AssertionError("ATLAS_REQUIRE_RUST_PARITY=1 but " + msg)
            raise unittest.SkipTest(msg)
        cls.binary_path = found
        cls.workspace = Workspace()

    @classmethod
    def tearDownClass(cls) -> None:
        ws = getattr(cls, "workspace", None)
        if ws is not None:
            ws.close()

    def check_case(self, case: Case) -> None:
        py = self.workspace.python(case)
        rs = self.workspace.rust(case, self.binary_path)
        problems = compare(case, py, rs)
        if problems:
            self.fail(f"parity case {case.name!r} (args: {' '.join(case.args)}):\n" + "\n".join(problems))

    INSTALLED_CASES = ("init-1.0-json", "init-force", "validate-init1-dry-json", "validate-jdex-now", "jdex-migrate-dry-run", "promote-decision", "memory-migrate-apply")

    def check_installed(self, installed: Path) -> None:
        cases = {c.name: c for c in CASES if c.name in self.INSTALLED_CASES}
        self.assertEqual(sorted(cases), sorted(self.INSTALLED_CASES))
        installed.parent.mkdir(parents=True)
        shutil.copy2(self.binary_path, installed)
        for name in self.INSTALLED_CASES:
            with self.subTest(case=name):
                case = cases[name]
                problems = compare(case, self.workspace.python(case), self.workspace.rust(case, installed))
                self.assertEqual(problems, [], f"parity case {name!r} with the binary at {installed}")

    def test_binary_copied_outside_the_checkout(self) -> None:
        """Shipped templates and contracts still apply to an installed binary (bundled when no checkout is found)."""
        with tempfile.TemporaryDirectory(prefix="atlas-rs-installed-") as td:
            installed = Path(td).resolve() / "bin" / self.binary_path.name
            self.assertFalse(installed.is_relative_to(REPO))
            self.check_installed(installed)

    def test_binary_installed_beneath_a_consumer_repository(self) -> None:
        """A consumer repository's own ``references/`` and ``scripts/`` are not the Atlas package."""
        with tempfile.TemporaryDirectory(prefix="atlas-rs-consumer-") as td:
            consumer = Path(td).resolve() / "consumer"
            _write(consumer / "references" / "README.md", "Consumer reference notes.\n")
            _write(consumer / "scripts" / "build.sh", "#!/bin/sh\nexit 0\n")
            self.check_installed(consumer / "tools" / "bin" / self.binary_path.name)

    def test_incomplete_package_cannot_hide_templates_or_disable_contract_checks(self) -> None:
        with tempfile.TemporaryDirectory(prefix="atlas-rs-incomplete-") as td:
            consumer = Path(td).resolve()
            installed = consumer / "bin" / self.binary_path.name
            installed.parent.mkdir()
            shutil.copy2(self.binary_path, installed)
            refs = consumer / "references"
            _write(consumer / "scripts" / "atlas_cli" / "__init__.py", "")
            _write(refs / "SCHEMA.contract.json", "{}")
            shutil.copytree(REPO / "references" / "contracts", refs / "contracts")
            (refs / "templates").mkdir()
            templates = sorted((REPO / "references" / "templates").glob("*.md"))

            def run(*args: str) -> subprocess.CompletedProcess[str]:
                return subprocess.run([str(installed), *args, "--root", "store", "--json"], cwd=consumer,
                                      env=run_env(consumer), capture_output=True, text=True, timeout=RUN_TIMEOUT)

            init = run("init")
            self.assertEqual(init.returncode, 0, init.stderr)
            self.assertEqual(json.loads(init.stdout)["templates"], [p.name for p in templates])
            for template in templates:
                self.assertEqual((consumer / "store" / "templates" / template.name).read_bytes(), template.read_bytes())

            # Even a complete set of templates cannot make an empty package contract authoritative.
            shutil.copytree(REPO / "references" / "templates", refs / "templates", dirs_exist_ok=True)
            path = consumer / "store" / "CONTRACT.json"
            store = json.loads(path.read_text(encoding="utf-8"))
            store["required_root_fields"] = ["schema_version"]  # pass shape checks, not the package contract
            del store["atlas_id"]
            _write(path, json.dumps(store))
            result = run("validate", "--dry-run")
            self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
            critical = json.loads(result.stdout)["critical"]
            self.assertIn("SCHEMA missing contract field: atlas_id", [r["msg"] for r in critical if r["id"] == "schema_contract"])

    def test_yaml_alias_amplification_fails_fast_within_bounds(self) -> None:
        """Doubling anchors (2^40 nodes if copied) in a fleet policy or raw envelope fail cleanly, not by exhausting memory.

        Rust-only: PyYAML shares an aliased node, so Python loads these at once and stalls only when it later walks them.
        """

        def doubling(name: str, merge: bool) -> str:
            lines = [f"{name}0: &{name}0 " + ("{k0: [x, x]}" if merge else "[x, x]")]
            for i in range(1, 40):
                p = f"*{name}{i - 1}"
                lines.append(f"{name}{i}: &{name}{i} " + (f"{{<<: {p}, k{i}: {p}}}" if merge else f"[{p}, {p}]"))
            return "\n".join(lines) + "\n"

        def limit() -> None:
            import resource

            resource.setrlimit(resource.RLIMIT_AS, (1 << 30, 1 << 30))

        def run(ws: Path, *args: str) -> tuple[subprocess.CompletedProcess[str], float]:
            started = time.monotonic()
            proc = subprocess.run([str(self.binary_path), *args], cwd=ws, env=run_env(ws), capture_output=True, text=True,
                                  timeout=60, preexec_fn=limit if os.name == "posix" else None)
            return proc, time.monotonic() - started

        budget = r"YAML aliases expand to more than \d+ nodes or \d+ bytes"
        with tempfile.TemporaryDirectory(prefix="atlas-rs-alias-") as td:
            pol_ws = Path(td).resolve() / "policy"
            (pol_ws / "home").mkdir(parents=True)
            setup_jdex(pol_ws)
            # Clones alone fit: the merge (before duplicate collapse) or the final JSON copy takes it over.
            base = "base: &b {items: [" + ", ".join(["x"] * 256) + "]}\n"
            aliases = "[" + ", ".join(["*b"] * 240) + "]"
            for name, policy in (
                ("list", doubling("a", False)),
                ("merge", doubling("a", True)),
                ("merge budget", base + "merged: {<<: " + aliases + "}\n"),
                ("JSON budget", base + "copies: " + aliases + "\n"),
            ):
                with self.subTest(policy=name):
                    _write(pol_ws / "policy.yaml", policy)
                    proc, took = run(pol_ws, "validate", "--root", str(pol_ws / "store"), "--fleet-policy", str(pol_ws / "policy.yaml"), "--now", NOW, "--json")
                    # 2: no JDex checker is pinned here (JD018); the policy only warns.
                    self.assertEqual(proc.returncode, 2, proc.stderr)
                    msgs = [w["msg"] for w in json.loads(proc.stdout)["warnings"] if w["id"] == "JDEX-POLICY-UNKNOWN"]
                    self.assertEqual(len(msgs), 1, proc.stdout)
                    self.assertRegex(msgs[0], rf"\(policy source unparseable: {budget}\)$")
                    self.assertLess(took, 30)
            raw_ws = Path(td).resolve() / "raw"
            (raw_ws / "home").mkdir(parents=True)
            envelope = setup_raw(raw_ws)["envelope"]
            path = raw_ws / "store" / envelope
            text = path.read_text(encoding="utf-8")
            end = text.index("\n---\n", 4) + 1
            path.write_text(text[:end] + doubling("z", False) + text[end:], encoding="utf-8")
            proc, took = run(raw_ws, "evidence", "inspect", envelope, "--root", str(raw_ws / "store"), "--json")
            self.assertEqual(proc.returncode, 4, proc.stderr)
            self.assertRegex(json.loads(proc.stdout)["error"], rf"^envelope invalid: invalid envelope YAML: {budget}$")
            self.assertLess(took, 30)

    def test_jdex_check_fails_closed_without_a_staged_listing(self) -> None:
        """The checker reads a temporary listing; if it cannot be created nothing was checked, so JD018 blocks.
        (Python falls back from an unusable TMPDIR to /tmp, so its own fail-closed path is a unit test.)"""
        import v015_testlib as lib

        with tempfile.TemporaryDirectory(prefix="atlas-rs-jdex-tmp-") as td:
            ws = Path(td).resolve()
            lib.configure_checker(ws / "home" / ".config")
            setup_jdex(ws)

            def check(tmp: Path) -> tuple[int, list[tuple[str, bool, str]]]:
                proc = subprocess.run([str(self.binary_path), "jdex", "check", "--root", str(ws / "store"), "--now", NOW, "--json"],
                                      cwd=ws, env=run_env(ws, {"TMPDIR": str(tmp)}), capture_output=True, text=True, timeout=RUN_TIMEOUT)
                data = json.loads(proc.stdout)
                return proc.returncode, [(f["jd_code"], f["blocking"], f["msg"]) for f in data["findings"]]

            (ws / "tmp").mkdir()
            self.assertEqual(check(ws / "tmp"), (0, []))
            self.assertEqual(list((ws / "tmp").iterdir()), [])
            self.assertEqual(check(ws / "missing"),
                             (2, [("JD018", True, "JD018: cannot stage the checker listing: No such file or directory")]))
            self.assertFalse((ws / "missing").exists())


def _slug(name: str) -> str:
    return re.sub(r"[^0-9A-Za-z_]+", "_", name).strip("_")


def _make_test(case: Case) -> Callable[[RustParity], None]:
    def test(self: RustParity) -> None:
        self.check_case(case)

    test.__doc__ = f"parity: {case.name}"
    return test


for _case in selected_cases():
    setattr(RustParity, f"test_{_slug(_case.name)}", _make_test(_case))


# ---------------------------------------------------------------------------
# Experimental launcher (ATLAS_CLI_ENGINE / ATLAS_EXPERIMENTAL_RUST)
# ---------------------------------------------------------------------------

FAKE_ENGINE = textwrap.dedent(
    '''\
    #!{python}
    """Fake native engine: records argv/stdin, writes a sentinel into --root, exits 7 on 'fail'."""
    import json, os, sys
    args = sys.argv[1:]
    data = sys.stdin.read() if "--stdin" in args else ""
    log = os.environ.get("FAKE_ENGINE_LOG")
    if log:
        with open(log, "a", encoding="utf-8") as fh:
            git = {{k: os.environ[k] for k in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE") if k in os.environ}}
            fh.write(json.dumps({{"args": args, "cwd": os.getcwd(), "git": git}}) + "\\n")
    if "--root" in args:
        root = args[args.index("--root") + 1]
        if os.path.isdir(root):
            with open(os.path.join(root, "RUST_WAS_HERE"), "a", encoding="utf-8") as fh:
                fh.write("x\\n")
    print(json.dumps({{"engine": "fake", "args": args, "stdin": data}}))
    print("fake stderr", file=sys.stderr)
    sys.exit(7 if "fail" in args else 0)
    '''
)

ENGINE_VARS = ("ATLAS_CLI_ENGINE", "ATLAS_EXPERIMENTAL_RUST", "ATLAS_RUST_BIN", "ATLAS_PARALLEL_DIFF_LOG")

_STAT_DIRTY_TIMES = itertools.count(1)


def make_stat_dirty(tree: Path) -> None:
    """Give every page under ``tree`` a modification time no git index has recorded yet.

    The next ``git status`` must then re-read each page through the repository's filter. Reusing one
    timestamp is not enough: a git that writes the stat data it refreshed back to the index (as
    ``git status`` does in newer releases) leaves the next run stat-clean, even though ``utime``
    changed the ctime, and the filter would never run again.
    """
    stamp = next(_STAT_DIRTY_TIMES)
    for page in tree.rglob("*.md"):
        os.utime(page, (stamp, stamp))

# ``sitecustomize``: logs every read in ATLAS_PRIVACY_PROBE_ROOTS to ATLAS_PRIVACY_PROBE_LOG.
# Listing or opening a root, or stat-ing anything in it, is a read; a root's own
# ``lstat`` (mesh scope classifies roots that way) is not.
PRIVACY_PROBE = textwrap.dedent(
    '''\
    import builtins, io, os
    roots = [r for r in os.environ.get("ATLAS_PRIVACY_PROBE_ROOTS", "").split(os.pathsep) if r]
    log = os.environ.get("ATLAS_PRIVACY_PROBE_LOG")
    if roots and log:
        real_open = builtins.open

        def read_in_root(path, own):
            if isinstance(path, int):
                return None
            try:
                full = os.path.normpath(os.path.join(os.getcwd(), os.fsdecode(os.fspath(path))))
            except TypeError:
                return None
            return next((full for r in roots if full.startswith(r + os.sep) or (own and full == r)), None)

        def watch(name, fn, own):
            def probe(path=".", *args, **kwargs):
                hit = None if kwargs.get("dir_fd") is not None else read_in_root(path, own)
                if hit:
                    with real_open(log, "a", encoding="utf-8") as fh:
                        fh.write(f"{os.getpid()} {name} {hit}\\n")
                return fn(path, *args, **kwargs)
            # shutil and pathlib choose code paths by these capability sets.
            for supported in (os.supports_dir_fd, os.supports_fd, os.supports_follow_symlinks):
                if fn in supported:
                    supported.add(probe)
            return probe

        for name, own in (("stat", False), ("lstat", False), ("readlink", False), ("scandir", True), ("listdir", True), ("open", True)):
            setattr(os, name, watch(name, getattr(os, name), own))
        builtins.open = io.open = watch("open", builtins.open, True)
    '''
)

# Long-running git filter (``filter.<driver>.process``): appends its working
# directory to argv[1], completes the handshake and offers no capability.
PROCESS_FILTER = textwrap.dedent(
    '''\
    #!{python}
    import os, sys
    with open(sys.argv[1], "a", encoding="utf-8") as fh:
        fh.write(os.getcwd() + "\\n")
    def packets():
        while (size := int(sys.stdin.buffer.read(4) or b"0", 16)) > 0:
            sys.stdin.buffer.read(size - 4)
    packets()
    sys.stdout.buffer.write(b"0016git-filter-server\\n000eversion=2\\n0000")
    sys.stdout.buffer.flush()
    packets()
    sys.stdout.buffer.write(b"0000")
    sys.stdout.buffer.flush()
    sys.stdin.buffer.read()
    '''
)

# Fake engine (both the Python CLI and the binary): creates a committed git repository
# ``nested`` in ``--root`` whose Markdown selects the ``probe`` filter, without running
# any configured filter, and leaves its page stat-dirty so ``git status`` re-reads it.
NESTING_ENGINE = textwrap.dedent(
    '''\
    #!{python}
    import os, subprocess, sys
    args = sys.argv[1:]
    nested = os.path.join(args[args.index("--root") + 1], "nested")
    env = {{**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}}
    os.makedirs(nested)
    with open(os.path.join(nested, ".gitattributes"), "w", encoding="utf-8") as fh:
        fh.write("*.md filter=probe\\n")
    with open(os.path.join(nested, "page.md"), "w", encoding="utf-8") as fh:
        fh.write("# nested\\n")
    for command in (["init", "-q"], ["add", "-A"], ["-c", "user.name=T", "-c", "user.email=t@e", "commit", "-qm", "seed"]):
        subprocess.run(["git", "-C", nested, *command], check=True, env=env)
    os.utime(os.path.join(nested, "page.md"), (1, 1))
    '''
)

# Commit signers (``gpg.program``, ``gpg.ssh.program``): each appends its working
# directory to {log} and answers like ``gpg -bsau`` or ``ssh-keygen -Y sign``.
FAKE_GPG = textwrap.dedent(
    """\
    #!/bin/sh
    pwd >> '{log}'
    cat > /dev/null
    printf '\\n[GNUPG:] SIG_CREATED D 1 8 00 0 0\\n' >&2
    printf '%s\\n' '-----BEGIN PGP SIGNATURE-----' '' fake '-----END PGP SIGNATURE-----'
    """
)
FAKE_SSH_KEYGEN = textwrap.dedent(
    """\
    #!/bin/sh
    pwd >> '{log}'
    for last; do :; done
    printf '%s\\n' '-----BEGIN SSH SIGNATURE-----' fake '-----END SSH SIGNATURE-----' > "$last.sig"
    """
)
SIGNED_PAGE = "---\ntype: memory\ntitle: Alpha\ncreated: 2026-12-01\n---\n\n# Alpha\n\nThis memory page records a synthetic fact for deterministic tests of Atlas.\n"


class WindowsCacheResolution(unittest.TestCase):
    def test_selects_current_version_exe_from_localappdata(self) -> None:
        with tempfile.TemporaryDirectory() as td, patch.object(rust_binary, "WINDOWS", True):
            root = Path(td)
            cache = root / "local app data"
            cached = cache / "atlas" / "bin" / __version__ / "atlas-rs.exe"
            cached.parent.mkdir(parents=True)
            cached.touch(mode=0o700)
            self.assertEqual(er.resolve_binary({"LOCALAPPDATA": str(cache), "PATH": ""}, root), cached)


@unittest.skipIf(os.name == "nt", "the fake engine is a POSIX shebang script")
class ExperimentalLauncher(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="atlas-launcher-")).resolve()
        self.fake = self.tmp / "bin" / "atlas-rs"
        self.fake.parent.mkdir()
        self.fake.write_text(FAKE_ENGINE.format(python=sys.executable), encoding="utf-8")
        self.fake.chmod(0o755)
        self.log = self.tmp / "engine.log"
        # Isolation reads the caller's git configuration (filter drivers): keep the developer's out.
        hermetic = patch.dict(os.environ, {"GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"})
        hermetic.start()
        self.addCleanup(hermetic.stop)

    def tearDown(self) -> None:
        shutil.rmtree(self.tmp, ignore_errors=True)

    def atlas(self, *args: str, stdin: str = "", cwd: Path | None = None, via_module: bool = False, **env: str) -> subprocess.CompletedProcess[str]:
        base = {k: v for k, v in os.environ.items() if k not in ENGINE_VARS}
        base.update({"FAKE_ENGINE_LOG": str(self.log), "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "HOME": str(self.tmp / "home")})
        base.update(env)
        if via_module:
            base["PYTHONPATH"] = str(SCRIPTS) + (os.pathsep + base["PYTHONPATH"] if base.get("PYTHONPATH") else "")
            cmd = [sys.executable, "-m", "atlas_cli", *args]
        else:
            cmd = [sys.executable, str(ATLAS), *args]
        return subprocess.run(cmd, input=stdin, capture_output=True, text=True, env=base, cwd=cwd or self.tmp, timeout=RUN_TIMEOUT)

    def engine_calls(self) -> list[dict[str, Any]]:
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text(encoding="utf-8").splitlines()]

    @staticmethod
    def report(stderr: str) -> dict[str, Any]:
        lines = [ln for ln in stderr.splitlines() if ln.startswith(er.REPORT_PREFIX)]
        assert len(lines) == 1, stderr
        return json.loads(lines[0][len(er.REPORT_PREFIX):])

    def store(self, name: str = "store") -> Path:
        dest = self.tmp / "user" / name
        shutil.copytree(FIXTURES / "mini-atlas", dest)
        return dest

    # -- python (default) ------------------------------------------------

    def test_python_default_and_explicit_are_identical(self) -> None:
        for args in (("id", "github.com/acme/alpha", "--json"), ("--help",), ("validate", "--bogus")):
            default = self.atlas(*args)
            explicit = self.atlas(*args, ATLAS_CLI_ENGINE="python", ATLAS_RUST_BIN=str(self.fake))
            off = self.atlas(*args, ATLAS_EXPERIMENTAL_RUST="0", ATLAS_RUST_BIN=str(self.fake))
            for other in (explicit, off):
                self.assertEqual((default.returncode, default.stdout, default.stderr), (other.returncode, other.stdout, other.stderr))
        self.assertEqual(self.engine_calls(), [])

    def test_invalid_engine_is_a_usage_error(self) -> None:
        proc = self.atlas("--version", ATLAS_CLI_ENGINE="java")
        self.assertEqual(proc.returncode, 2)
        self.assertIn("ATLAS_CLI_ENGINE", proc.stderr)
        self.assertEqual(proc.stdout, "")

    # -- rust --------------------------------------------------------------

    def test_rust_forwards_argv_stdin_and_exit_code(self) -> None:
        for env in ({"ATLAS_CLI_ENGINE": "rust"}, {"ATLAS_EXPERIMENTAL_RUST": "1"}, {"ATLAS_EXPERIMENTAL_RUST": "true"}):
            proc = self.atlas("recall", "run", "a b", "--stdin", "fail", stdin="piped input", ATLAS_RUST_BIN=str(self.fake), **env)
            self.assertEqual(proc.returncode, 7, proc.stderr)
            self.assertEqual(json.loads(proc.stdout), {"engine": "fake", "args": ["recall", "run", "a b", "--stdin", "fail"], "stdin": "piped input"})
            self.assertEqual(proc.stderr, "fake stderr\n")
        self.assertEqual(len(self.engine_calls()), 3)

    def test_rust_via_module_entry_point(self) -> None:
        proc = self.atlas("id", "x", via_module=True, ATLAS_CLI_ENGINE="rust", ATLAS_RUST_BIN=str(self.fake))
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(json.loads(proc.stdout)["args"], ["id", "x"])

    def test_missing_binary_names_env_vars_and_build_command(self) -> None:
        for env in ({"ATLAS_CLI_ENGINE": "rust"}, {"ATLAS_EXPERIMENTAL_RUST": "rust"}):
            proc = self.atlas("--version", ATLAS_RUST_BIN=str(self.tmp / "missing" / "atlas-rs"), **env)
            self.assertEqual(proc.returncode, 2)
            self.assertEqual(proc.stdout, "")
            for needle in ("ATLAS_RUST_BIN", "ATLAS_CLI_ENGINE", "scripts/install_rust_binary.py", "cargo build --manifest-path rust/Cargo.toml"):
                self.assertIn(needle, proc.stderr)

    def test_resolution_order_and_matching_path_binary(self) -> None:
        cache = self.tmp / "cache"
        env = {"ATLAS_RUST_BIN": str(self.fake), "XDG_CACHE_HOME": str(cache)}
        target = self.tmp / "rust" / "target"
        path_bin = self.tmp / "path" / "atlas-rs"
        path_bin.parent.mkdir()
        path_bin.write_text(
            f"#!/bin/sh\ntest \"$1\" = --version || exit 9\nprintf '%s\\n' 'atlas, version {__version__}'\n",
            encoding="utf-8",
        )
        path_bin.chmod(0o755)
        env["PATH"] = str(path_bin.parent)
        builds = [target / "release" / "atlas-rs", target / "debug" / "atlas-rs"]
        cached = cache / "atlas" / "bin" / __version__ / "atlas-rs"
        for candidate in (*builds, cached):
            candidate.parent.mkdir(parents=True)
            shutil.copy2(self.fake, candidate)
        self.assertEqual(er.resolve_binary(env, self.tmp), self.fake)
        env["ATLAS_RUST_BIN"] = str(self.tmp / "missing")
        self.assertIsNone(er.resolve_binary(env, self.tmp))
        del env["ATLAS_RUST_BIN"]
        for candidate in (*builds, cached, path_bin):
            self.assertEqual(er.resolve_binary(env, self.tmp), candidate)
            candidate.unlink()
        self.assertIsNone(er.resolve_binary(env, self.tmp))

    def test_path_version_mismatch_is_a_launcher_error(self) -> None:
        self.fake.write_text("#!/bin/sh\nprintf '%s\\n' 'atlas, version 0.0.0'\n", encoding="utf-8")
        resolve = er.resolve_binary
        env = {"PATH": str(self.fake.parent), "XDG_CACHE_HOME": str(self.tmp / "cache")}
        for engine in ("rust", "parallel"):
            with self.subTest(engine=engine):
                stderr = io.StringIO()
                with (
                    patch.dict(os.environ, {**env, "ATLAS_CLI_ENGINE": engine}, clear=True),
                    patch.object(er, "resolve_binary", side_effect=lambda: resolve(repo=self.tmp)),
                    contextlib.redirect_stderr(stderr),
                ):
                    self.assertEqual(er.dispatch(["id", "example"], prog="atlas.py", python_cmd=[]), 2)
                self.assertIn("atlas, version 0.0.0", stderr.getvalue())
                self.assertIn(f"scripts/install_rust_binary.py --version {__version__}", stderr.getvalue())
                self.assertIn("ATLAS_RUST_BIN", stderr.getvalue())

    # -- parallel ------------------------------------------------------------

    def test_parallel_python_is_authoritative_and_reports_on_stderr(self) -> None:
        plain = self.atlas("id", "github.com/acme/alpha", "--json")
        proc = self.atlas("id", "github.com/acme/alpha", "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        self.assertEqual(proc.returncode, plain.returncode)
        self.assertEqual(proc.stdout, plain.stdout)
        self.assertTrue(proc.stderr.startswith(plain.stderr))
        rep = self.report(proc.stderr)
        self.assertEqual(rep["command"], "id")
        self.assertEqual(rep["argv"], ["id", "github.com/acme/alpha", "--json"])
        self.assertEqual(rep["classification"], "read-only")
        self.assertEqual(rep["status"], "diverged")
        self.assertEqual((rep["python"]["exit_code"], rep["rust"]["exit_code"]), (0, 0))
        self.assertFalse(rep["stdout_equal"])
        self.assertFalse(rep["json_diff"]["equal"])
        self.assertIn("$.ok (missing in rust)", rep["json_diff"]["paths"])
        for key in ("duration_ms",):
            self.assertIsInstance(rep["python"][key], (int, float))
            self.assertIsInstance(rep["rust"][key], (int, float))

    def test_parallel_usage_error_keeps_python_exit_code(self) -> None:
        plain = self.atlas("validate", "--bogus")
        proc = self.atlas("validate", "--bogus", ATLAS_EXPERIMENTAL_RUST="parallel", ATLAS_RUST_BIN=str(self.fake))
        self.assertEqual(proc.returncode, 2)
        self.assertEqual(proc.stdout, plain.stdout)
        self.assertEqual(proc.stderr.splitlines()[:-1], plain.stderr.splitlines())
        self.assertEqual(self.report(proc.stderr)["python"]["exit_code"], 2)

    def test_parallel_diff_log_appends_jsonl_and_keeps_stderr(self) -> None:
        log = self.tmp / "logs" / "parity.jsonl"
        log.parent.mkdir()
        plain = self.atlas("id", "github.com/acme/alpha")
        for _ in range(2):
            proc = self.atlas("id", "github.com/acme/alpha", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake), ATLAS_PARALLEL_DIFF_LOG=str(log))
            self.assertEqual((proc.returncode, proc.stdout, proc.stderr), (plain.returncode, plain.stdout, plain.stderr))
        rows = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]
        self.assertEqual(len(rows), 2)
        self.assertEqual({r["command"] for r in rows}, {"id"})
        self.assertEqual({r["atlas_parity"] for r in rows}, {er.REPORT_VERSION})

    def test_redact_argv_masks_uri_userinfo_query_and_fragment(self) -> None:
        cases = [
            (["ingest", "f", "--source-uri", "https://u:pw@example.invalid/a?access_token=S#t=F", "--root", "r"],
             ["ingest", "f", "--source-uri", "https://***@example.invalid/a?***", "--root", "r"]),
            (["ingest", "f", "--source-uri=https://example.invalid/a#access_token=F"], ["ingest", "f", "--source-uri=https://example.invalid/a#***"]),
            (["ingest", "f", "--source-uri", "example.invalid/a?sig=S"], ["ingest", "f", "--source-uri", "example.invalid/a?***"]),
            (["ingest", "f", "--source-uri=user:tok@example.invalid/a"], ["ingest", "f", "--source-uri=***@example.invalid/a"]),
            (["mount", "https://tok@example.invalid/r.git?x=1", "--target", "a?b"], ["mount", "https://***@example.invalid/r.git?***", "--target", "a?b"]),
            (["recall", "run", "why? see https://example.invalid/p?q=S now"], ["recall", "run", "why? see https://example.invalid/p?*** now"]),
        ]
        for argv, expected in cases:
            with self.subTest(argv=argv[2:]):
                self.assertEqual(er.redact_argv(argv), expected)

    def test_parallel_report_masks_source_uri_credentials_in_both_forms(self) -> None:
        sentinel = "PARITYSENTINEL"
        uri = f"https://user:{sentinel}0@example.invalid/a?access_token={sentinel}1#access_token={sentinel}2"
        masked = "https://***@example.invalid/a?***"
        user = self.store()
        source = self.tmp / "capture.txt"
        source.write_text("capture\n", encoding="utf-8")
        bundle = self.tmp / "bundle"
        bundle.mkdir()
        log = self.tmp / "logs" / "parity.jsonl"
        forms = {"separate": (["--source-uri", uri], ["--source-uri", masked]), "equals": ([f"--source-uri={uri}"], [f"--source-uri={masked}"])}
        # Without --bundle the admission service makes ingest not isolatable (Rust skipped); with it Rust runs on a copy.
        for form, (given, recorded) in forms.items():
            for rust, extra in (("skipped", []), ("isolated", ["--bundle", str(bundle)])):
                for sink in ("stderr", "log"):
                    with self.subTest(form=form, rust=rust, sink=sink):
                        log.unlink(missing_ok=True)
                        argv = ["ingest", str(source), *given, *extra, "--root", str(user)]
                        env = {"ATLAS_PARALLEL_DIFF_LOG": str(log)} if sink == "log" else {}
                        proc = self.atlas(*argv, ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake), **env)
                        written = log.read_text(encoding="utf-8") if sink == "log" else ""
                        self.assertNotIn(sentinel, proc.stdout + proc.stderr + written)
                        rep = self.report(proc.stderr) if sink == "stderr" else json.loads(written)
                        self.assertEqual(rep["argv"], ["ingest", str(source), *recorded, *extra, "--root", str(user)])
                        if rust == "skipped":
                            self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE)
                        else:
                            self.assertEqual(rep["mode"], "isolated", rep)

    def test_parallel_missing_binary_still_runs_python(self) -> None:
        plain = self.atlas("id", "github.com/acme/alpha", "--json")
        proc = self.atlas("id", "github.com/acme/alpha", "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.tmp / "nope"))
        self.assertEqual((proc.returncode, proc.stdout), (plain.returncode, plain.stdout))
        self.assertTrue(self.report(proc.stderr)["rust"].startswith("unavailable"))

    def test_parallel_mutating_command_mutates_user_tree_once(self) -> None:
        reference = self.store("reference")
        ref = self.atlas("validate", "--root", str(reference), "--json")
        user = self.store("store")
        proc = self.atlas("validate", "--root", str(user), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        self.assertEqual((proc.returncode, proc.stdout.replace(str(user), "<R>")), (ref.returncode, ref.stdout.replace(str(reference), "<R>")))
        self.assertFalse((user / "RUST_WAS_HERE").exists(), "the Rust run touched the user's tree")
        self.assertEqual(er.snapshot_tree(user), er.snapshot_tree(reference))
        rep = self.report(proc.stderr)
        self.assertEqual((rep["classification"], rep["mode"]), ("mutating", "isolated"))
        calls = self.engine_calls()
        self.assertEqual(len(calls), 1)
        rust_root = Path(calls[0]["args"][calls[0]["args"].index("--root") + 1])
        self.assertNotEqual(rust_root, user)
        self.assertEqual(rust_root.name, user.name)
        self.assertFalse(rust_root.exists(), "the isolated copy was not cleaned up")
        self.assertEqual(rep["fs_diff"]["store"]["only_rust"], ["RUST_WAS_HERE"])
        self.assertFalse(rep["fs_diff"]["equal"])
        self.assertNotIn(str(rust_root.parent), json.dumps(rep))

    def test_parallel_out_only_command_redirects_output(self) -> None:
        user = self.store("store")
        out = self.tmp / "user" / "export"
        proc = self.atlas("graph", "export", "--root", str(user), "--out", str(out), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        rep = self.report(proc.stderr)
        self.assertEqual(rep["mode"], "isolated", rep)
        self.assertEqual(rep["classification"], "mutating")
        args = self.engine_calls()[0]["args"]
        self.assertEqual(args[args.index("--root") + 1], str(user))
        rust_out = Path(args[args.index("--out") + 1])
        self.assertNotEqual(rust_out, out)
        self.assertFalse(rust_out.exists(), "the redirected output was not cleaned up")

    def test_parallel_not_isolatable_command_skips_rust(self) -> None:
        proc = self.atlas("ingest", str(self.tmp / "missing.txt"), "--root", str(self.store()), ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        rep = self.report(proc.stderr)
        self.assertEqual(rep["rust"], "skipped (mutating command, store not isolatable)")
        self.assertEqual(rep["status"], "skipped")
        self.assertEqual(self.engine_calls(), [])

    def test_auth_status_writes_credentials_so_only_list_is_read_only(self) -> None:
        kinds = {args: er.parse_invocation(list(args)).kind for args in (("auth", "list"), ("auth", "status"), ("auth",), ("auth", "logout"))}
        self.assertEqual(kinds, {("auth", "list"): er.READ_ONLY, ("auth", "status"): er.NOT_ISOLATABLE, ("auth",): er.NOT_ISOLATABLE, ("auth", "logout"): er.NOT_ISOLATABLE})
        config = self.tmp / "home" / ".config"
        proc = self.atlas("auth", "status", "--ssh", "--host", "example.org", "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake), XDG_CONFIG_HOME=str(config))
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(self.report(proc.stderr)["rust"], er.SKIPPED_NOT_ISOLATABLE)
        self.assertEqual(self.engine_calls(), [])
        self.assertTrue((config / "atlas" / "auth.json").is_file())

    def test_graph_neighbours_nanograph_driver_runs_rust_on_a_copy(self) -> None:
        base = ("graph", "neighbours", "decisions/naming")
        kinds = {extra: er.parse_invocation([*base, *extra]).kind for extra in ((), ("--driver", "native"), ("--driver", "nanograph"), ("--driver=nanograph",))}
        self.assertEqual(kinds, {(): er.READ_ONLY, ("--driver", "native"): er.READ_ONLY, ("--driver", "nanograph"): er.MUTATING, ("--driver=nanograph",): er.MUTATING})
        user = self.store()
        proc = self.atlas(*base, "--root", str(user), "--driver", "nanograph", "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        rep = self.report(proc.stderr)
        self.assertEqual((rep["classification"], rep["mode"]), (er.MUTATING, "isolated"), rep)
        args = self.engine_calls()[0]["args"]
        self.assertNotEqual(Path(args[args.index("--root") + 1]), user)
        self.assertFalse((user / "RUST_WAS_HERE").exists())

    def test_parallel_relative_bin_override_starts_from_the_isolated_copy(self) -> None:
        user = self.store()
        relative = os.path.relpath(self.fake, user)
        self.assertTrue(relative.startswith(".."), relative)
        proc = self.atlas("validate", "--json", cwd=user, ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=relative)
        rep = self.report(proc.stderr)
        self.assertEqual(rep["mode"], "isolated", rep)
        self.assertEqual(rep["rust"]["binary"], str(self.fake))
        call = self.engine_calls()[0]
        self.assertNotEqual(Path(call["cwd"]), user)
        self.assertFalse((user / "RUST_WAS_HERE").exists())

    def test_isolation_repoints_internal_links_and_refuses_escaping_ones(self) -> None:
        user = self.store()
        (user / "real").mkdir()
        (user / "abs-link").symlink_to(user / "real")
        (user / "rel-link").symlink_to("real")
        argv = ["validate", "--root", str(user)]
        iso = er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)
        try:
            self.assertEqual(Path(os.readlink(iso.copy / "abs-link")), iso.copy / "real")
            self.assertEqual(os.readlink(iso.copy / "rel-link"), "real")
        finally:
            shutil.rmtree(iso.workdir)
        (self.tmp / "outside").mkdir()
        for name, target in (("abs-escape", self.tmp / "outside"), ("rel-escape", Path("..", "..", "outside")), ("dangling", self.tmp / "gone")):
            with self.subTest(name=name):
                (user / name).symlink_to(target)
                with self.assertRaisesRegex(er.NotIsolatable, f"symbolic link {name} leads outside the isolation root"):
                    er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)
                (user / name).unlink()

    def test_isolation_keeps_hard_link_groups_inside_the_copy(self) -> None:
        user = self.store()
        blob = user / "templates" / "payload.raw.blob"
        blob.parent.mkdir()
        blob.write_text("payload\n", encoding="utf-8")
        alias = user / "decisions" / "alias.md"
        os.link(blob, alias)
        live = os.stat(alias)
        env = {**os.environ, **self.IDENTITY}
        subprocess.run(["git", "init", "-q", str(user)], check=True, env=env)
        subprocess.run(["git", "-C", str(user), "add", "-A"], check=True, env=env)
        subprocess.run(["git", "-C", str(user), "commit", "-qm", "seed"], check=True, env=env)
        # A local clone hard-links git's objects from outside the tree: git's own link counts are never read.
        subprocess.run(["git", "clone", "-q", "--local", str(user), str(self.tmp / "clone")], check=True, env=env)
        objects = [p for p in (user / ".git" / "objects").rglob("*") if p.is_file()]
        self.assertTrue(any(os.stat(p).st_nlink > 1 for p in objects))
        argv = ["validate", "--root", str(user)]
        iso = er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)
        try:
            copied = iso.copy / "decisions" / "alias.md"
            self.assertTrue(os.path.samefile(copied, iso.copy / "templates" / "payload.raw.blob"))
            self.assertEqual(os.stat(copied).st_nlink, 2)
            self.assertNotEqual(os.stat(copied).st_ino, live.st_ino)
            self.assertEqual((os.stat(alias).st_ino, os.stat(alias).st_nlink), (live.st_ino, 2))
        finally:
            shutil.rmtree(iso.workdir)
        os.link(user / "decisions" / "naming.md", self.tmp / "outside.md")
        with self.assertRaisesRegex(er.NotIsolatable, "hard link decisions/naming.md has links outside the copied tree"):
            er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)

    def test_parallel_recall_does_not_read_a_hard_linked_raw_payload_as_a_page(self) -> None:
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        import v015_testlib as lib

        (self.tmp / "user").mkdir()
        user = lib.make_store(self.tmp / "user", schema_version="2.0")
        body = lib.page("Payload alias", body="aliassentinel hidden evidence text\n")
        blob = lib.write(user, "templates/payload.raw.blob", body)
        alias = user / "notes" / "alias.md"
        os.link(blob, alias)
        lib.write(user, "notes/visible.md", lib.page("Visible", body="aliassentinel ordinary text\n"))
        lib.commit_all(user, "seed")
        inode = os.stat(alias).st_ino
        for args in (("recall", "run", "aliassentinel"), ("validate",)):
            with self.subTest(command=args[0]):
                proc = self.atlas(*args, "--root", str(user), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found))
                rep = self.report(proc.stderr)
                # Python excludes the alias; Rust's equal output shows it did too, in the copy.
                self.assertEqual((rep["mode"], rep["status"]), ("isolated", "match"), rep)
                self.assertTrue(rep["fs_diff"]["equal"], rep)
                if args[0] == "recall":
                    self.assertEqual([h["path"] for h in json.loads(proc.stdout)["hits"]], ["notes/visible.md"])
                self.assertEqual((os.stat(alias).st_ino, os.stat(alias).st_nlink, os.stat(blob).st_ino), (inode, 2, inode))
                self.assertEqual(alias.read_text(encoding="utf-8"), body)

    def test_parallel_internal_absolute_link_is_compared_as_written(self) -> None:
        user = self.store()
        (user / "real").mkdir()
        (user / "abs-link").symlink_to(user / "real")
        proc = self.atlas("validate", "--root", str(user), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        rep = self.report(proc.stderr)
        self.assertEqual(rep["mode"], "isolated", rep)
        store = rep["fs_diff"]["store"]
        self.assertEqual(store["only_rust"], ["RUST_WAS_HERE"])
        self.assertNotIn("abs-link", store["content_differs"] + store["only_python"])
        self.assertEqual(os.readlink(user / "abs-link"), str(user / "real"))

    def test_parallel_output_link_to_a_live_file_skips_rust(self) -> None:
        user = self.store()
        out = self.tmp / "user" / "export"
        out.mkdir()
        live = self.tmp / "live.json"
        live.write_text("live\n", encoding="utf-8")
        (out / "graph.json").symlink_to(live)
        proc = self.atlas("graph", "export", "--root", str(user), "--out", str(out), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        rep = self.report(proc.stderr)
        self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE)
        self.assertIn("symbolic link graph.json leads outside the isolation root", rep["reason"])
        self.assertEqual(self.engine_calls(), [])

    def test_contain_git_env_rebases_live_paths_and_refuses_the_rest(self) -> None:
        source, copy = self.tmp / "src", self.tmp / "copy"
        source.mkdir()
        env = {
            "PATH": "/bin", "GIT_DIR": str(source / ".git"), "GIT_WORK_TREE": str(source),
            "GIT_INDEX_FILE": str(source / ".git" / "index"), "GIT_COMMON_DIR": ".git", "GIT_PREFIX": "sub/",
            "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "safe.directory", "GIT_CONFIG_VALUE_0": "*",
        }
        before = dict(env)
        out = er.contain_git_env(env, source, copy)
        self.assertEqual(env, before)
        self.assertEqual(
            {k: out[k] for k in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_PREFIX", "PATH")},
            {"GIT_DIR": str(copy / ".git"), "GIT_WORK_TREE": str(copy), "GIT_INDEX_FILE": str(copy / ".git" / "index"),
             "GIT_COMMON_DIR": ".git", "GIT_PREFIX": "sub/", "PATH": "/bin"},
        )
        for bad in (
            {"GIT_DIR": str(self.tmp / "elsewhere" / ".git")},
            {"GIT_INDEX_FILE": "../index"},
            {"GIT_ALTERNATE_OBJECT_DIRECTORIES": os.pathsep.join([str(source / "o"), "/var/objects"])},
            {"GIT_CONFIG_PARAMETERS": f"'core.worktree'='{source}'"},
            {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "Core.WorkTree", "GIT_CONFIG_VALUE_0": str(source)},
            {"GIT_CONFIG_COUNT": "x"},
        ):
            with self.subTest(env=bad), self.assertRaises(er.NotIsolatable):
                er.contain_git_env(bad, source, copy)

    def test_parallel_rust_git_paths_point_into_the_copy(self) -> None:
        user = self.store()
        quiet = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
        subprocess.run(["git", "init", "-q", str(user)], check=True, env=quiet)
        live = {"GIT_DIR": str(user / ".git"), "GIT_WORK_TREE": str(user), "GIT_INDEX_FILE": str(user / ".git" / "index")}
        proc = self.atlas("validate", "--root", str(user), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake), **live)
        rep = self.report(proc.stderr)
        self.assertEqual(rep["mode"], "isolated", rep)
        call = self.engine_calls()[0]
        rust_root = Path(call["args"][call["args"].index("--root") + 1])
        self.assertNotEqual(rust_root, user)
        self.assertEqual(call["git"], {"GIT_DIR": str(rust_root / ".git"), "GIT_WORK_TREE": str(rust_root), "GIT_INDEX_FILE": str(rust_root / ".git" / "index")})
        outside = self.atlas("validate", "--root", str(user), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake), GIT_DIR=str(self.tmp / "other.git"))
        rep = self.report(outside.stderr)
        self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE)
        self.assertIn("GIT_DIR points outside the isolation root", rep["reason"])
        self.assertEqual(len(self.engine_calls()), 1)

    def test_parallel_migrate_into_is_rebased_into_the_copy_or_skips_rust(self) -> None:
        user = self.store()
        src = self.tmp / "import"
        src.mkdir()
        (src / "a.md").write_text("# a\n", encoding="utf-8")
        proc = self.atlas("migrate", str(src), "--root", str(user), "--into", str(user / "incoming"), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        rep = self.report(proc.stderr)
        self.assertEqual(rep["mode"], "isolated", rep)
        args = self.engine_calls()[0]["args"]
        rust_root = Path(args[args.index("--root") + 1])
        self.assertNotEqual(rust_root, user)
        self.assertEqual(args[args.index("--into") + 1], str(rust_root / "incoming"))
        self.assertTrue((user / "incoming" / "a.md").is_file(), proc.stdout)
        argv = ["migrate", str(src), "--root", str(user), f"--into={user / 'x'}"]
        iso = er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)
        try:
            self.assertEqual(iso.argv[-1], f"--into={iso.copy / 'x'}")
        finally:
            shutil.rmtree(iso.workdir)
        for into in (str(self.tmp / "elsewhere"), "../elsewhere", "sub/../../elsewhere"):
            argv = ["migrate", str(src), "--root", str(user), "--into", into]
            with self.subTest(into=into), self.assertRaisesRegex(er.NotIsolatable, "--into outside the isolation root"):
                er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)

    def test_isolation_refuses_a_copied_core_worktree_outside_the_copy(self) -> None:
        user = self.store()
        quiet = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
        subprocess.run(["git", "init", "-q", str(user)], check=True, env=quiet)
        module = user / ".git" / "modules" / "sub"
        subprocess.run(["git", "init", "-q", "--bare", str(module)], check=True, env=quiet)
        argv = ["mount", "github.com/acme/alpha", "--cwd", str(user)]

        def worktree(gitdir: Path, value: str) -> None:
            subprocess.run(["git", "--git-dir", str(gitdir), "config", "core.worktree", value], check=True, env=quiet)

        worktree(user / ".git", "..")
        worktree(module, "../../../sub")
        with patch.dict(os.environ, {"GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}):
            shutil.rmtree(er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp).workdir)
            for gitdir, value in ((user / ".git", str(user)), (module, str(user / "sub")), (module, str(self.tmp / "elsewhere"))):
                worktree(gitdir, value)
                label = gitdir.relative_to(user).as_posix()
                with self.subTest(gitdir=label, value=value), self.assertRaisesRegex(er.NotIsolatable, f"core.worktree of {label} points outside the isolation root"):
                    er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)
                worktree(user / ".git", "..")
                worktree(module, "../../../sub")

    def git_env(self) -> dict[str, str]:
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_CONFIG_")}
        return {**env, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", **self.IDENTITY}

    def relocated_git_dir(self, user: Path, common: Path, pointer: str | None = None) -> dict[str, str]:
        """Commit ``user`` and keep only its HEAD and index in ``.git``, whose ``commondir`` (``pointer``, default absolute) names ``common``."""
        env = self.git_env()
        subprocess.run(["git", "init", "-q", str(user)], check=True, env=env)
        subprocess.run(["git", "-C", str(user), "add", "-A"], check=True, env=env)
        subprocess.run(["git", "-C", str(user), "commit", "-qm", "seed"], check=True, env=env)
        moving = self.tmp / "moving.git"
        shutil.move(str(user / ".git"), str(moving))
        common.parent.mkdir(parents=True, exist_ok=True)
        shutil.move(str(moving), str(common))
        (user / ".git").mkdir(exist_ok=True)
        shutil.copy2(common / "HEAD", user / ".git" / "HEAD")
        shutil.move(str(common / "index"), str(user / ".git" / "index"))
        (user / ".git" / "commondir").write_text(f"{pointer or common}\n", encoding="utf-8")
        status = subprocess.run(["git", "-C", str(user), "status", "--porcelain"], check=True, env=env, capture_output=True, text=True)
        self.assertEqual(status.stdout, "")
        return env

    @staticmethod
    def common_state(common: Path, env: dict[str, str]) -> tuple[str, list[str]]:
        refs = subprocess.run(["git", "--git-dir", str(common), "for-each-ref"], check=True, env=env, capture_output=True, text=True).stdout
        return refs, sorted(p.relative_to(common).as_posix() for p in (common / "objects").rglob("*") if p.is_file())

    def test_isolation_contains_the_git_common_directory(self) -> None:
        def isolate(user: Path, env: dict[str, str]) -> er.Isolation:
            argv = ["mv", "decisions/naming.md", "decisions/renamed.md", "--root", str(user)]
            return er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, env)

        # An absolute pointer into the isolation root is rebased: a commit in the copy stays in the copy.
        user = self.store("internal")
        common = user / ".git" / "common"
        env = self.relocated_git_dir(user, common)
        live_pointer = (user / ".git" / "commondir").read_bytes()
        before = self.common_state(common, env)
        iso = isolate(user, env)
        try:
            assert iso.env is not None
            self.assertEqual((iso.copy / ".git" / "commondir").read_text(encoding="utf-8"), f"{iso.copy / '.git' / 'common'}\n")
            subprocess.run(["git", "commit", "-q", "--allow-empty", "-m", "rust"], cwd=iso.copy, env=iso.env, check=True)
            subject = subprocess.run(["git", "log", "-1", "--format=%s"], cwd=iso.copy, env=iso.env, check=True, capture_output=True, text=True)
            self.assertEqual(subject.stdout.strip(), "rust")
            self.assertEqual(self.common_state(common, env), before)
        finally:
            shutil.rmtree(iso.workdir)
        self.assertEqual((user / ".git" / "commondir").read_bytes(), live_pointer)
        # A relative pointer that stays inside the copy is kept.
        user = self.store("relative")
        self.relocated_git_dir(user, user / ".git" / "common", "common")
        iso = isolate(user, env)
        self.assertEqual((iso.copy / ".git" / "commondir").read_text(encoding="utf-8"), "common\n")
        shutil.rmtree(iso.workdir)
        # Pointers that leave the isolation root skip isolation.
        user = self.store("external")
        self.relocated_git_dir(user, self.tmp / "common.git")
        with self.assertRaisesRegex(er.NotIsolatable, "commondir of .git points outside the isolation root"):
            isolate(user, env)
        user = self.store("climbing")
        self.relocated_git_dir(user, self.tmp / "user" / "climbing.git", "../../climbing.git")
        with self.assertRaisesRegex(er.NotIsolatable, "commondir of .git points outside the isolation root"):
            isolate(user, env)
        user = self.store("admin-dirs")
        subprocess.run(["git", "init", "-q", str(user)], check=True, env=env)
        for gitdir in (user / ".git" / "worktrees" / "wt", user / "relocated"):
            label = gitdir.relative_to(user).as_posix()
            with self.subTest(gitdir=label):
                gitdir.mkdir(parents=True)
                (gitdir / "HEAD").write_text("ref: refs/heads/main\n", encoding="utf-8")
                (gitdir / "commondir").write_text(f"{self.tmp / 'common.git'}\n", encoding="utf-8")
                with self.assertRaisesRegex(er.NotIsolatable, f"commondir of {label} points outside the isolation root"):
                    isolate(user, env)
                shutil.rmtree(gitdir)

    def test_parallel_mv_cannot_commit_into_live_git_common_storage(self) -> None:
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        # Pinned dates make Python's and Rust's commits identical, so the reports can match.
        pinned = {"GIT_AUTHOR_DATE": "2026-12-20T10:00:00+00:00", "GIT_COMMITTER_DATE": "2026-12-20T10:00:00+00:00", **self.IDENTITY}
        for layout in ("external", "internal"):
            with self.subTest(layout=layout):
                user = self.tmp / "user" / f"common-{layout}"
                user.parent.mkdir(parents=True, exist_ok=True)
                init = self.atlas("init", "--root", str(user))
                self.assertEqual(init.returncode, 0, init.stderr)
                (user / "notes").mkdir(exist_ok=True)
                (user / "notes" / "alpha.md").write_text(SIGNED_PAGE, encoding="utf-8")
                common = self.tmp / f"common-{layout}.git" if layout == "external" else user / ".git" / "common"
                env = self.relocated_git_dir(user, common)
                live_pointer = (user / ".git" / "commondir").read_bytes()
                proc = self.atlas(
                    "mv", "notes/alpha.md", "archive/alpha.md", "--root", str(user), "--json",
                    ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found), **pinned,
                )
                # Python's mv is the only commit in the live repository, and the live tree matches it.
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                self.assertTrue(json.loads(proc.stdout)["ok"], proc.stdout)
                branch = subprocess.run(["git", "-C", str(user), "symbolic-ref", "HEAD"], check=True, env=env, capture_output=True, text=True).stdout.strip()
                git_common = ["git", "--git-dir", str(common)]
                history = subprocess.run([*git_common, "log", "--format=%s", branch], check=True, env=env, capture_output=True, text=True).stdout.split("\n")
                self.assertEqual([s for s in history if s], ["atlas mv: notes/alpha.md -> archive/alpha.md", "seed"])
                reflog = subprocess.run([*git_common, "reflog", "show", "--format=%gs", branch], check=True, env=env, capture_output=True, text=True).stdout.split("\n")
                self.assertEqual(len([s for s in reflog if s]), 2, reflog)
                status = subprocess.run(["git", "-C", str(user), "status", "--porcelain"], check=True, env=env, capture_output=True, text=True)
                self.assertEqual(status.stdout, "")
                self.assertEqual((user / ".git" / "commondir").read_bytes(), live_pointer)
                rep = self.report(proc.stderr)
                if layout == "external":
                    self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE, rep)
                    self.assertIn("commondir of .git points outside the isolation root", rep["reason"])
                else:
                    self.assertEqual((rep["mode"], rep["status"]), ("isolated", "match"), rep)
                    self.assertEqual(rep["fs_diff"]["store"]["python_changes"], rep["fs_diff"]["store"]["rust_changes"], rep)

    def test_isolated_rust_env_keeps_index_root_and_state_away_from_live_data(self) -> None:
        user = self.store()
        argv = ["recall", "index", "build", "--root", str(user)]
        # An explicit env is not covered by the class-level os.environ patch: keep host git config out here too.
        base = {"PATH": os.environ.get("PATH", ""), "HOME": str(self.tmp / "home"), "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
        iso = er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, {**base, "ATLAS_INDEX_ROOT": str(user / "idx")})
        try:
            assert iso.env is not None
            self.assertEqual(iso.env["ATLAS_INDEX_ROOT"], str(iso.copy / "idx"))
            self.assertEqual(iso.env["XDG_STATE_HOME"], str(iso.workdir / "state"))
            self.assertEqual(iso.env["GIT_CEILING_DIRECTORIES"], str(iso.copy.parent))
        finally:
            shutil.rmtree(iso.workdir)
        iso = er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, {**base, "ATLAS_INDEX_ROOT": "idx", "XDG_STATE_HOME": str(user / "state")})
        try:
            assert iso.env is not None
            self.assertEqual((iso.env["ATLAS_INDEX_ROOT"], iso.env["XDG_STATE_HOME"]), ("idx", str(iso.copy / "state")))
        finally:
            shutil.rmtree(iso.workdir)
        with self.assertRaisesRegex(er.NotIsolatable, "ATLAS_INDEX_ROOT points outside the isolation root"):
            er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, {**base, "ATLAS_INDEX_ROOT": str(self.tmp / "indexes")})
        proc = self.atlas("validate", "--root", str(user), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake), ATLAS_INDEX_ROOT=str(self.tmp / "indexes"))
        rep = self.report(proc.stderr)
        self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE)
        self.assertIn("ATLAS_INDEX_ROOT points outside the isolation root", rep["reason"])
        self.assertEqual(self.engine_calls(), [])

    def test_isolated_rust_git_runs_no_repository_configured_programs(self) -> None:
        user = self.store()
        fired = self.tmp / "fired.log"
        quiet = {
            **os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_AUTHOR_NAME": "T", "GIT_AUTHOR_EMAIL": "t@e", "GIT_COMMITTER_NAME": "T", "GIT_COMMITTER_EMAIL": "t@e",
        }
        quiet = {k: v for k, v in quiet.items() if not k.startswith("GIT_CONFIG_") or k in ("GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM")}
        subprocess.run(["git", "init", "-q", str(user)], check=True, env=quiet)
        external = self.tmp / "external-hooks"
        external.mkdir()
        for hooks, label in ((user / ".git" / "hooks", "default"), (external, "external")):
            (hooks / "post-commit").write_text(f"#!/bin/sh\necho {label} >> '{fired}'\n", encoding="utf-8")
            (hooks / "post-commit").chmod(0o755)

        def fires(cwd: Path, env: dict[str, str]) -> list[str]:
            fired.unlink(missing_ok=True)
            subprocess.run(["git", "commit", "-q", "--allow-empty", "-m", "x"], cwd=cwd, env=env, check=True)
            subprocess.run(["git", "status", "--porcelain"], cwd=cwd, env=env, check=True, capture_output=True)
            return fired.read_text(encoding="utf-8").split() if fired.exists() else []

        argv = ["validate", "--root", str(user), "--json"]
        by_count = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "core.hooksPath", "GIT_CONFIG_VALUE_0": str(external)}
        by_params = {"GIT_CONFIG_PARAMETERS": f"'core.hooksPath'='{external}' 'safe.directory'='*'"}
        for label, repo_config, extra in (
            ("default", None, {}),
            ("external", str(external), {}),
            ("external", None, by_count),
            ("external", None, by_params),
        ):
            config = ["git", "-C", str(user), "config"]
            subprocess.run([*config, "core.hooksPath", repo_config] if repo_config else [*config, "--unset-all", "core.hooksPath"], env=quiet)
            env = {**quiet, **extra}
            before = dict(env)
            with self.subTest(hooks=label, repo_config=repo_config, env=sorted(extra)):
                self.assertEqual(fires(user, env), [label])
                iso = er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, env)
                try:
                    assert iso.env is not None
                    self.assertEqual(env, before)
                    self.assertEqual({k: iso.env.get(k) for k in by_count}, {k: env.get(k) for k in by_count})
                    self.assertTrue(iso.env["GIT_CONFIG_PARAMETERS"].startswith(env.get("GIT_CONFIG_PARAMETERS", "")))
                    self.assertEqual(fires(iso.copy, iso.env), [])
                finally:
                    shutil.rmtree(iso.workdir)
        monitor = self.tmp / "fsmonitor"
        monitor.write_text(f"#!/bin/sh\necho fsmonitor >> '{fired}'\nexit 1\n", encoding="utf-8")
        monitor.chmod(0o755)
        subprocess.run(["git", "-C", str(user), "config", "--unset-all", "core.hooksPath"], env=quiet)
        subprocess.run(["git", "-C", str(user), "config", "core.fsmonitor", str(monitor)], check=True, env=quiet)
        self.assertIn("fsmonitor", fires(user, quiet))
        iso = er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, quiet)
        try:
            assert iso.env is not None
            self.assertEqual(fires(iso.copy, iso.env), [])
        finally:
            shutil.rmtree(iso.workdir)
        # The launcher's own snapshot git commands start no monitor from the copy either
        # (``quiet`` also drops any inherited command-scope git configuration).
        monitor.write_text(f"#!/bin/sh\npwd >> '{fired}'\nexit 1\n", encoding="utf-8")
        with patch.dict(os.environ, quiet, clear=True):
            iso = er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, quiet)
            try:
                fired.unlink(missing_ok=True)
                self.assertIn(".git#status", er.snapshot_tree(iso.copy))
                self.assertFalse(fired.exists(), fired.read_text(encoding="utf-8") if fired.exists() else "")
            finally:
                shutil.rmtree(iso.workdir)
            fired.unlink(missing_ok=True)
            proc = self.atlas("validate", "--root", str(user), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        rep = self.report(proc.stderr)
        self.assertEqual(rep["mode"], "isolated", rep)
        ran_in = set(fired.read_text(encoding="utf-8").split()) if fired.exists() else set()
        self.assertLessEqual(ran_in, {str(user)})

    def signers(self) -> tuple[Path, dict[str, dict[str, str]]]:
        """Fake OpenPGP and SSH signers that append their working directory to a log outside every store."""
        outside = self.tmp / "signers"
        outside.mkdir(exist_ok=True)
        fired = outside / "fired.log"
        gpg, ssh, key = outside / "gpg", outside / "ssh-keygen", outside / "signing-key"
        gpg.write_text(FAKE_GPG.format(log=fired), encoding="utf-8")
        ssh.write_text(FAKE_SSH_KEYGEN.format(log=fired), encoding="utf-8")
        key.write_text("not a key\n", encoding="utf-8")
        gpg.chmod(0o755)
        ssh.chmod(0o755)
        return fired, {
            "openpgp": {"gpg.program": str(gpg)},
            "ssh": {"gpg.format": "ssh", "gpg.ssh.program": str(ssh), "user.signingKey": str(key)},
        }

    def signing_store(self, name: str, signer: dict[str, str]) -> tuple[Path, dict[str, str]]:
        """A store whose repository signs every commit (``commit.gpgSign``) with ``signer``, and a hermetic git env."""
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_CONFIG_")}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", **self.IDENTITY)
        user = self.tmp / "user" / name
        user.parent.mkdir(parents=True, exist_ok=True)
        init = self.atlas("init", "--root", str(user))
        self.assertEqual(init.returncode, 0, init.stderr)
        (user / "notes").mkdir(exist_ok=True)
        (user / "notes" / "alpha.md").write_text(SIGNED_PAGE, encoding="utf-8")
        subprocess.run(["git", "init", "-q", str(user)], check=True, env=env)
        for key, value in {"commit.gpgSign": "true", **signer}.items():
            subprocess.run(["git", "-C", str(user), "config", key, value], check=True, env=env)
        subprocess.run(["git", "-C", str(user), "add", "-A"], check=True, env=env)
        subprocess.run(["git", "-C", str(user), "commit", "-qm", "seed"], check=True, env=env)
        return user, env

    @staticmethod
    def signed(repo: Path, env: dict[str, str], rev: str = "HEAD") -> bool:
        raw = subprocess.run(["git", "-C", str(repo), "cat-file", "commit", rev], check=True, env=env, capture_output=True).stdout
        return b"\ngpgsig " in raw.partition(b"\n\n")[0]

    def test_snapshot_compares_commit_subjects_without_running_the_signature_verifier(self) -> None:
        fired, signers = self.signers()
        user, env = self.signing_store("signed-history", signers["openpgp"])
        subprocess.run(["git", "-C", str(user), "commit", "-q", "--allow-empty", "-m", "signed"], check=True, env=env)
        subprocess.run(["git", "-C", str(user), "config", "log.showSignature", "true"], check=True, env=env)
        fired.unlink(missing_ok=True)
        subprocess.run(["git", "-C", str(user), "log", "--format=%s"], check=True, env=env, capture_output=True)
        self.assertEqual(fired.read_text(encoding="utf-8").split(), [str(user)] * 2)
        fired.unlink()
        with patch.dict(os.environ, env, clear=True):
            snap = er.snapshot_tree(user)
        self.assertEqual(snap[".git#log"], "signed\nseed")
        self.assertFalse(fired.exists(), fired.read_text(encoding="utf-8") if fired.exists() else "")

    def test_snapshot_records_directory_links_without_following_them(self) -> None:
        """``os.walk`` lists a link to a directory among the directories it never enters: the snapshot records its
        target, so adding, retargeting or removing one is a change, while the documented exclusions stay reduced."""
        tree = self.tmp / "tree"
        for d in ("notes", "archive", "only-links", ".local/state", ".atlas/indexes"):
            (tree / d).mkdir(parents=True)
        (tree / "notes" / "a.md").write_text("a\n", encoding="utf-8")
        (tree / "archive" / "b.md").write_text("b\n", encoding="utf-8")
        (tree / "only-links" / "notes").symlink_to("../notes", target_is_directory=True)
        for excluded in ("__pycache__", ".atlas-index", ".local/state/gh", ".atlas/indexes/fts5"):
            (tree / excluded).symlink_to(tree / "notes", target_is_directory=True)
        base = er.snapshot_tree(tree)
        self.assertEqual(base["only-links/notes"], "symlink:../notes")
        self.assertNotIn("only-links/", base)
        self.assertEqual((base[".atlas-index/"], base[".atlas/indexes/fts5/"]), ("index-dir", "index-dir"))
        self.assertEqual([k for k in base if k.startswith(("__pycache__", ".local/state/gh", "only-links/notes/"))], [])
        self.assertEqual([k for k in base if k.endswith("a.md")], ["notes/a.md"])

        link = tree / "linked"
        link.symlink_to("notes", target_is_directory=True)
        added = er.snapshot_tree(tree)
        self.assertEqual(er.diff_snapshots(base, added)["only_rust"], ["linked"])
        link.unlink()
        link.symlink_to("archive", target_is_directory=True)
        retargeted = er.snapshot_tree(tree)
        self.assertEqual((added["linked"], retargeted["linked"]), ("symlink:notes", "symlink:archive"))
        self.assertEqual(er.diff_snapshots(added, retargeted)["content_differs"], ["linked"])
        link.unlink()
        self.assertEqual(er.diff_snapshots(retargeted, er.snapshot_tree(tree))["only_python"], ["linked"])
        self.assertEqual(er.snapshot_tree(tree), base)

    def test_isolated_rust_git_signs_no_commits(self) -> None:
        fired, signers = self.signers()

        def commit(cwd: Path, env: dict[str, str]) -> tuple[list[str], bool]:
            fired.unlink(missing_ok=True)
            subprocess.run(["git", "commit", "-q", "--allow-empty", "-m", "x"], cwd=cwd, env=env, check=True)
            return (fired.read_text(encoding="utf-8").split() if fired.exists() else []), self.signed(cwd, env)

        on = "commit.gpgSign=true"
        for fmt, signer in signers.items():
            for scope, repo_value, extra in (
                ("repository", "true", {}),
                ("GIT_CONFIG_COUNT", "false", {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "commit.gpgSign", "GIT_CONFIG_VALUE_0": "true"}),
                ("GIT_CONFIG_PARAMETERS", "false", {"GIT_CONFIG_PARAMETERS": er._sq_quote(on)}),
            ):
                with self.subTest(format=fmt, scope=scope):
                    user, env = self.signing_store(f"signing-{fmt}-{scope}", signer)
                    subprocess.run(["git", "-C", str(user), "config", "commit.gpgSign", repo_value], check=True, env=env)
                    env = {**env, **extra}
                    self.assertEqual(commit(user, env), ([str(user)], True))
                    argv = ["mv", "notes/alpha.md", "archive/alpha.md", "--root", str(user)]
                    iso = er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, env)
                    try:
                        assert iso.env is not None
                        self.assertEqual(commit(iso.copy, iso.env), ([], False))
                    finally:
                        shutil.rmtree(iso.workdir)

    def test_unsigned_commit_ids_reads_rust_commits_as_pythons_signed_ones(self) -> None:
        _, signers = self.signers()
        user, env = self.signing_store("signed-ids", signers["openpgp"])
        copy = self.tmp / "copy"
        shutil.copytree(user, copy, symlinks=True)
        env.update(GIT_AUTHOR_DATE="2026-12-20T10:00:00+00:00", GIT_COMMITTER_DATE="2026-12-20T10:00:00+00:00")

        def commit(repo: Path, message: str, *config: str) -> str:
            subprocess.run(["git", *config, "-C", str(repo), "commit", "-q", "--allow-empty", "-m", message], check=True, env=env)
            return subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD"], check=True, env=env, capture_output=True, text=True).stdout.strip()

        python = [commit(user, m) for m in ("one", "two", "three")]
        rust = [commit(copy, m, "-c", "commit.gpgSign=false") for m in ("one", "two", "other")]
        self.assertTrue(all(self.signed(user, env, oid) for oid in python))
        self.assertTrue(all(oid not in python for oid in rust))
        pairs = er.unsigned_commit_ids(user, copy, [""], " ".join(reversed(python)), " ".join(rust))
        # "two" is matched through its new signed parent "one"; "three" and "other" differ by more than the signature.
        self.assertEqual(sorted(pairs), sorted([(rust[0], python[0]), (rust[1], python[1])]))
        self.assertEqual(er.normalise_paths(" ".join(rust), pairs), " ".join([*python[:2], rust[2]]))

    def test_parallel_mv_with_commit_signing_runs_the_signer_from_the_live_tree_only(self) -> None:
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        fired, signers = self.signers()
        pinned = {"GIT_AUTHOR_DATE": "2026-12-20T10:00:00+00:00", "GIT_COMMITTER_DATE": "2026-12-20T10:00:00+00:00", **self.IDENTITY}
        for fmt, signer in signers.items():
            with self.subTest(format=fmt):
                user, env = self.signing_store(f"mv-{fmt}", signer)
                fired.unlink(missing_ok=True)
                proc = self.atlas(
                    "mv", "notes/alpha.md", "archive/alpha.md", "--root", str(user), "--now", NOW, "--json",
                    ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found), **pinned,
                )
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                self.assertTrue(json.loads(proc.stdout)["ok"], proc.stdout)
                self.assertTrue(self.signed(user, env))
                self.assertEqual(fired.read_text(encoding="utf-8").split(), [str(user)])
                rep = self.report(proc.stderr)
                self.assertEqual((rep["mode"], rep["status"]), ("isolated", "match"), rep)
                self.assertEqual(rep["fs_diff"]["store"]["python_changes"], rep["fs_diff"]["store"]["rust_changes"], rep)

    def test_parallel_read_only_git_commands_run_repository_programs_once(self) -> None:
        """``mv --dry-run`` and a partial ``jdex archive --dry-run`` check for a dirty tree, so git starts the
        repository's fsmonitor hook and clean filter: from Python's live tree only, never again for Rust."""
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        ws = self.tmp / "user"
        ws.mkdir()
        setup_jdex(ws)
        user = ws / "store"
        outside = self.tmp / "outside"
        outside.mkdir()
        fired = outside / "fired.log"
        monitor = outside / "fsmonitor"
        monitor.write_text(f"#!/bin/sh\necho \"fsmonitor $PWD\" >> '{fired}'\nexit 1\n", encoding="utf-8")
        monitor.chmod(0o755)
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_CONFIG_")}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")

        def git(*args: str) -> None:
            subprocess.run(["git", "-C", str(user), *args], check=True, env=env, capture_output=True)

        def callbacks(argv: list[str], **engine: str) -> tuple[subprocess.CompletedProcess[str], list[str]]:
            # Stat-dirty pages: git status re-reads them through the clean filter.
            make_stat_dirty(user)
            fired.unlink(missing_ok=True)
            # GIT_CONFIG_COUNT=0: no command-scope configuration inherited from the caller switches the monitor off.
            proc = self.atlas(*argv, GIT_CONFIG_COUNT="0", **engine)
            return proc, sorted(fired.read_text(encoding="utf-8").splitlines()) if fired.exists() else []

        git("config", "core.fsmonitor", str(monitor))
        commands = {
            "mv": ["mv", "10 Projects/10.11 Alpha/plan.md", "10 Projects/10.12 Beta/plan.md", "--root", str(user), "--now", NOW, "--dry-run", "--json"],
            "jdex archive": ["jdex", "archive", "10 Projects/10.11 Alpha/plan.md", "--year", "2026", "--root", str(user), "--now", NOW, "--dry-run", "--json"],
        }
        for programs in ("fsmonitor", "fsmonitor and clean filter"):
            if programs != "fsmonitor":
                git("config", "filter.probe.clean", f"echo \"clean $PWD\" >> '{fired}'; cat")
                (user / ".git" / "info" / "attributes").write_text("*.md filter=probe\n", encoding="utf-8")
            for name, argv in commands.items():
                with self.subTest(command=name, programs=programs):
                    self.assertEqual(er.parse_invocation(argv).kind, er.READ_ONLY)
                    alone, expected = callbacks(argv)
                    self.assertIn(f"fsmonitor {user}", expected)
                    self.assertEqual(any(line.startswith("clean ") for line in expected), programs != "fsmonitor", expected)
                    proc, lines = callbacks(argv, ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found))
                    self.assertEqual((proc.returncode, proc.stdout), (alone.returncode, alone.stdout))
                    self.assertEqual(lines, expected, "a repository-configured git program ran again for Rust")
                    rep = self.report(proc.stderr)
                    self.assertEqual(rep["classification"], er.READ_ONLY)
                    self.assertIn(er.GIT_ISOLATION_REASON, rep["reason"])
                    if programs == "fsmonitor":
                        self.assertEqual((rep["mode"], rep["status"]), ("isolated", "match"), rep)
                        self.assertEqual(rep["fs_diff"]["store"]["python_changes"], 0, rep)
                        self.assertEqual(rep["fs_diff"]["store"]["rust_changes"], 0, rep)
                    else:
                        self.assertEqual(rep["rust"], er.SKIPPED_GIT_NOT_ISOLATABLE, rep)
                        self.assertIn("filter", rep["reason"])

    def test_parallel_read_only_commands_outside_git_still_share_the_tree(self) -> None:
        user = self.store()
        cases = {
            "mv --dry-run": ["mv", "notes/a.md", "notes/b.md", "--root", str(user), "--dry-run", "--json"],
            "id": ["id", "github.com/acme/alpha", "--json"],
        }
        for name, argv in cases.items():
            with self.subTest(command=name):
                self.log.unlink(missing_ok=True)
                rep = self.report(self.atlas(*argv, ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake)).stderr)
                self.assertEqual((rep["classification"], rep["mode"], rep["fs_diff"]), (er.READ_ONLY, "shared-tree", None), rep)
                self.assertEqual(self.engine_calls()[0]["args"], argv)
        # A repository selected through the environment makes git reachable from anywhere.
        self.log.unlink(missing_ok=True)
        argv = cases["mv --dry-run"]
        rep = self.report(self.atlas(*argv, ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake), GIT_DIR=str(self.tmp / "elsewhere.git")).stderr)
        self.assertEqual(rep["rust"], er.SKIPPED_GIT_NOT_ISOLATABLE, rep)
        self.assertEqual(self.engine_calls(), [])

    def test_parallel_tilde_root_isolates_the_home_store(self) -> None:
        """A quoted ``--root '~/store'`` reaches Python unexpanded; it expands ``~``, so the copy must be of that store."""
        home = self.tmp / "home"
        user = home / "store"
        shutil.copytree(FIXTURES / "mini-atlas", user)
        work = self.tmp / "work"
        work.mkdir()
        for form in (["--root", "~/store"], ["--root=~/store"]):
            with self.subTest(form=form):
                self.log.unlink(missing_ok=True)
                proc = self.atlas("validate", *form, "--json", cwd=work, ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
                rep = self.report(proc.stderr)
                self.assertEqual((rep["classification"], rep["mode"]), (er.MUTATING, "isolated"), rep)
                args = self.engine_calls()[0]["args"]
                value = args[args.index("--root") + 1] if "--root" in args else next(a for a in args if a.startswith("--root="))[len("--root="):]
                self.assertEqual(Path(value).name, "store")
                self.assertNotIn("~", value)
                self.assertFalse((work / "~").exists())
                if "--root" in args:
                    self.assertEqual(rep["fs_diff"]["store"]["only_rust"], ["RUST_WAS_HERE"], rep)
                self.assertFalse((user / "RUST_WAS_HERE").exists())
                self.assertEqual(json.loads(proc.stdout)["root"], str(user.resolve()))
        # ``~user`` expands through the password database, as ``Path.expanduser`` does.
        import pwd

        entry = pwd.struct_passwd(("someone", "x", 4242, 4242, "", str(home), "/bin/sh"))
        argv = ["validate", "--root", "~someone/store", "--json"]
        with patch("pwd.getpwnam", return_value=entry):
            iso = er.prepare_isolation(er.parse_invocation(argv), argv, work, dict(os.environ))
        try:
            self.assertEqual(iso.source, user.resolve())
            self.assertEqual(iso.argv[iso.argv.index("--root") + 1], str(iso.copy))
        finally:
            shutil.rmtree(iso.workdir)
        # ``graph export --out`` expands ``~`` too; ``jdex migrate --out`` keeps it literal, like Python.
        with patch.dict(os.environ, {"HOME": str(home)}):
            for argv, py_out in (
                (["graph", "export", "--root", "~/store", "--out", "~/export"], home / "export"),
                (["jdex", "migrate", "--dry-run", "--root", "~/store", "--out", "~/plans"], work / "~" / "plans"),
            ):
                with self.subTest(argv=argv):
                    iso = er.prepare_isolation(er.parse_invocation(argv), argv, work, dict(os.environ))
                    try:
                        self.assertEqual(iso.outs["out"][0], py_out)
                    finally:
                        shutil.rmtree(iso.workdir)

    def test_parallel_tilde_root_matches_with_the_real_binary(self) -> None:
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        home = self.tmp / "home"
        home.mkdir()
        setup_git_store(home)
        work = self.tmp / "work"
        work.mkdir()
        for extra, kind in ((["--dry-run"], er.READ_ONLY), (["--no-commit"], er.MUTATING)):
            for form in (["--root", "~/store"], ["--root=~/store"]):
                with self.subTest(kind=kind, form=form):
                    proc = self.atlas("mv", "notes/alpha.md", "notes/beta.md", *form, "--now", NOW, *extra, "--json", cwd=work,
                                      ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found), **self.IDENTITY)
                    self.assertTrue(json.loads(proc.stdout)["ok"], proc.stdout + proc.stderr)
                    rep = self.report(proc.stderr)
                    self.assertEqual((rep["classification"], rep["mode"], rep["status"]), (kind, "isolated", "match"), rep)
                    self.assertFalse((work / "~").exists())
                    if kind == er.MUTATING:
                        subprocess.run(["git", "-C", str(home / "store"), "reset", "-q", "--hard"], check=True, capture_output=True)
                        subprocess.run(["git", "-C", str(home / "store"), "clean", "-qfd"], check=True, capture_output=True)

    def test_parallel_fleet_compliance_from_outside_git_skips_rust_for_live_checkouts(self) -> None:
        """``jdex compliance --fleet`` runs ``git log`` in every checkout under ``--checkouts``; isolation copies only
        the ``--root``/cwd tree, so even from a cwd outside git both engines would read the live checkouts and a
        checkout's ``log.showSignature`` verifier would run for each. Rust is skipped."""
        import v015_testlib as lib

        fired, signers = self.signers()
        checkouts = self.tmp / "checkouts"
        checkouts.mkdir()
        store = lib.make_store(checkouts, "store", jdex=lib.JDEX_CAP, commit=False)
        lib.jdex_tree(store)
        for key, value in {"commit.gpgSign": "true", **signers["openpgp"]}.items():
            lib.git(store, "config", key, value)
        lib.commit_all(store, "signed jdex tree")
        lib.git(store, "config", "log.showSignature", "true")
        inventory = self.tmp / "fleet.yaml"
        inventory.write_text(
            "namespaces: [{prefix: example.org/, complete: false}]\n"
            'enforcement: {enforcement_at: "2027-06-01T00:00:00+02:00", status: published}\n'
            'new_store_rule: {effective_from: "2027-02-12", status: published}\n'
            "stores:\n"
            f"  - {{store_key: {lib.STORE_ID}, steward: test-steward, management_classification: managed,\n"
            "     confidentiality_boundary: standard, migration_wave: 1, compliance_state: inventoried}\n",
            encoding="utf-8",
        )
        work = self.tmp / "work"
        work.mkdir()
        argv = ["jdex", "compliance", "--fleet", str(inventory), "--checkouts", str(checkouts), "--now", NOW, "--json"]
        self.assertEqual(er.parse_invocation(argv).kind, er.NOT_ISOLATABLE)
        self.assertIsNone(er._git_toplevel(work))

        def run(**engine: str) -> tuple[subprocess.CompletedProcess[str], list[str]]:
            fired.unlink(missing_ok=True)
            proc = self.atlas(*argv, cwd=work, **engine)
            return proc, sorted(fired.read_text(encoding="utf-8").split()) if fired.exists() else []

        alone, expected = run()
        self.assertIn(str(store), expected, alone.stdout + alone.stderr)
        engine = binary() or self.fake
        proc, lines = run(ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(engine))
        self.assertEqual((proc.returncode, proc.stdout), (alone.returncode, alone.stdout))
        self.assertEqual(lines, expected, "a checkout's signature verifier ran again for Rust")
        rep = self.report(proc.stderr)
        self.assertEqual((rep["classification"], rep["rust"]), (er.NOT_ISOLATABLE, er.SKIPPED_NOT_ISOLATABLE), rep)
        self.assertIn("--checkouts", rep["reason"])
        self.assertEqual(self.engine_calls(), [])

    def test_parallel_named_home_root_without_a_store_copy(self) -> None:
        import pwd

        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        store = self.store()
        account = pwd.getpwuid(os.getuid())
        root = f"~{account.pw_name}/{os.path.relpath(store, Path(account.pw_dir).resolve())}"
        for mode, argv in (
            ("shared-tree", ["validate", "--dry-run", f"--root={root}"]),
            ("isolated", ["graph", "export", "--root", root, "--format", "json", "--out", "~/export"]),
        ):
            with self.subTest(mode=mode):
                proc = self.atlas(*argv, "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found))
                rep = self.report(proc.stderr)
                self.assertEqual((rep["mode"], rep["status"]), (mode, "match"), rep)

    def test_direct_rust_named_home_root_matches_python(self) -> None:
        """``~name`` is that user's home in both engines; an unknown user is ``Path.expanduser``'s RuntimeError,
        never a literal ``~name`` directory under the working directory."""
        import pwd

        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        store = self.store()
        account = pwd.getpwuid(os.getuid())
        named = f"~{account.pw_name}/{os.path.relpath(store, Path(account.pw_dir).resolve())}"
        for label, root, argv in (
            ("named home", named, ["validate", "--dry-run"]),
            ("unknown user", "~no-such-atlas-user/store", ["validate", "--dry-run"]),
            ("unknown user, creating", "~no-such-atlas-user/store", ["init"]),
        ):
            with self.subTest(root=label, command=argv[0]):
                py, rs = (self.atlas(*argv, "--root", root, "--json", ATLAS_CLI_ENGINE=engine, ATLAS_RUST_BIN=str(found))
                          for engine in ("python", "rust"))
                self.assertEqual(rs.returncode, py.returncode, (py.stderr, rs.stderr))
                if label == "named home":
                    self.assertEqual(json.loads(rs.stdout), json.loads(py.stdout))
                    self.assertIn(str(store), py.stdout)
                    continue
                self.assertEqual((py.returncode, py.stdout, rs.stdout), (1, "", ""))
                for proc in (py, rs):
                    self.assertEqual(proc.stderr.splitlines()[-1], "RuntimeError: Could not determine home directory.")
                self.assertFalse((self.tmp / "~no-such-atlas-user").exists())

    def test_isolation_refuses_log_show_signature(self) -> None:
        fired, signers = self.signers()
        user, env = self.signing_store("show-signature", signers["openpgp"])
        argv = ["validate", "--root", str(user)]
        refused = "log.showSignature would run the signature verifier from the copy"

        def isolate(env: dict[str, str]) -> None:
            shutil.rmtree(er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, env).workdir)

        isolate(env)
        by_count = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "log.showSignature", "GIT_CONFIG_VALUE_0": "yes"}
        subprocess.run(["git", "-C", str(user), "config", "log.showSignature", "true"], check=True, env=env)
        for label, scoped in (("repository", env), ("GIT_CONFIG_COUNT", {**env, **by_count})):
            if label != "repository":
                subprocess.run(["git", "-C", str(user), "config", "--unset", "log.showSignature"], check=True, env=env)
            with self.subTest(scope=label):
                fired.unlink(missing_ok=True)
                subprocess.run(["git", "-C", str(user), "log", "--format=%s"], check=True, env=scoped, capture_output=True)
                self.assertEqual(fired.read_text(encoding="utf-8").split(), [str(user)])
                with self.assertRaisesRegex(er.NotIsolatable, refused):
                    isolate(scoped)
        # A later command-scope false switches it off again.
        isolate({**env, **by_count, "GIT_CONFIG_PARAMETERS": er._sq_quote("log.showSignature=false")})
        subprocess.run(["git", "-C", str(user), "config", "log.showSignature", "true"], check=True, env=env)
        proc = self.atlas("validate", "--root", str(user), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        rep = self.report(proc.stderr)
        self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE, rep)
        self.assertIn(refused, rep["reason"])
        self.assertEqual(self.engine_calls(), [])

    IDENTITY = {"GIT_AUTHOR_NAME": "T", "GIT_AUTHOR_EMAIL": "t@e", "GIT_COMMITTER_NAME": "T", "GIT_COMMITTER_EMAIL": "t@e"}

    def filter_store(self, name: str, repo: Path | None = None) -> tuple[Path, dict[str, str]]:
        """A committed git store (or ``repo`` inside one) whose Markdown selects the ``probe`` filter, not yet configured."""
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_CONFIG_")}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", **self.IDENTITY)
        if repo is None:
            repo = self.store(name)
        else:
            repo.mkdir()
            (repo / "page.md").write_text("# nested\n", encoding="utf-8")
        subprocess.run(["git", "init", "-q", str(repo)], check=True, env=env)
        (repo / ".gitattributes").write_text("*.md filter=probe\n", encoding="utf-8")
        subprocess.run(["git", "-C", str(repo), "add", "-A"], check=True, env=env)
        subprocess.run(["git", "-C", str(repo), "commit", "-qm", "init"], check=True, env=env)
        return repo, env

    def filter_commands(self) -> tuple[Path, dict[str, str]]:
        """``clean`` and ``process`` commands that append their working directory to a log outside every store."""
        outside = self.tmp / "outside"
        outside.mkdir(exist_ok=True)
        fired = outside / "fired.log"
        process = outside / "probe-process"
        process.write_text(PROCESS_FILTER.format(python=sys.executable), encoding="utf-8")
        process.chmod(0o755)
        return fired, {"clean": f"pwd >> '{fired}'; cat", "process": f"'{process}' '{fired}'"}

    def test_isolation_refuses_git_filter_commands_from_every_config_scope(self) -> None:
        fired, commands = self.filter_commands()

        def fires(repo: Path, env: dict[str, str]) -> set[str]:
            fired.unlink(missing_ok=True)
            subprocess.run(["git", "add", "--renormalize", "."], cwd=repo, env=env, check=True, capture_output=True)
            return set(fired.read_text(encoding="utf-8").split()) if fired.exists() else set()

        def git_config(env: dict[str, str], *args: str) -> None:
            subprocess.run(["git", *args], check=True, env=env)

        def repository(user: Path, env: dict[str, str], key: str, value: str) -> tuple[Path, dict[str, str]]:
            git_config(env, "-C", str(user), "config", key, value)
            return user, env

        def worktree(user: Path, env: dict[str, str], key: str, value: str) -> tuple[Path, dict[str, str]]:
            git_config(env, "-C", str(user), "config", "extensions.worktreeConfig", "true")
            git_config(env, "-C", str(user), "config", "--worktree", key, value)
            return user, env

        def included(user: Path, env: dict[str, str], key: str, value: str) -> tuple[Path, dict[str, str]]:
            git_config(env, "config", "-f", str(user / ".git" / "probe.inc"), key, value)
            git_config(env, "-C", str(user), "config", "include.path", "probe.inc")
            return user, env

        def nested_repository(user: Path, env: dict[str, str], key: str, value: str) -> tuple[Path, dict[str, str]]:
            nested, env = self.filter_store("", user / "nested")
            return repository(nested, env, key, value)

        def user_file(user: Path, env: dict[str, str], key: str, value: str) -> Path:
            path = self.tmp / f"{user.name}.gitconfig"
            git_config(env, "config", "-f", str(path), key, value)
            return path

        def global_(user: Path, env: dict[str, str], key: str, value: str) -> tuple[Path, dict[str, str]]:
            return user, {**env, "GIT_CONFIG_GLOBAL": str(user_file(user, env, key, value))}

        def system(user: Path, env: dict[str, str], key: str, value: str) -> tuple[Path, dict[str, str]]:
            path = user_file(user, env, key, value)
            return user, {**{k: v for k, v in env.items() if k != "GIT_CONFIG_NOSYSTEM"}, "GIT_CONFIG_SYSTEM": str(path)}

        def config_count(user: Path, env: dict[str, str], key: str, value: str) -> tuple[Path, dict[str, str]]:
            return user, {**env, "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": key, "GIT_CONFIG_VALUE_0": value}

        def config_parameters(user: Path, env: dict[str, str], key: str, value: str) -> tuple[Path, dict[str, str]]:
            return user, {**env, "GIT_CONFIG_PARAMETERS": er._sq_quote(f"{key}={value}")}

        def isolate(user: Path, env: dict[str, str]) -> None:
            argv = ["mv", "decisions/naming.md", "decisions/renamed.md", "--root", str(user)]
            shutil.rmtree(er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, env).workdir)

        refused = "git filter driver probe could run outside the copy"
        user, env = self.filter_store("store-unset")
        self.assertEqual(fires(user, env), set())
        isolate(user, env)
        scopes = (
            (repository, "clean"), (worktree, "process"), (included, "clean"), (nested_repository, "process"),
            (global_, "clean"), (system, "process"), (config_count, "clean"), (config_parameters, "process"),
        )
        for scope, kind in scopes:
            with self.subTest(scope=scope.__name__, kind=kind):
                user, env = self.filter_store(f"store-{scope.__name__}")
                repo, env = scope(user, env, f"filter.probe.{kind}", commands[kind])
                self.assertEqual(fires(repo, env), {str(repo)})
                with self.assertRaisesRegex(er.NotIsolatable, refused):
                    isolate(user, env)
        user, env = self.filter_store("store-smudge")
        repository(user, env, "filter.probe.smudge", commands["clean"])
        with self.assertRaisesRegex(er.NotIsolatable, refused):
            isolate(user, env)
        # A later empty command switches the driver off for git, so nothing is refused.
        user, env = self.filter_store("store-off")
        repository(user, env, "filter.probe.clean", commands["clean"])
        _, off = config_count(user, env, "filter.probe.clean", "")
        self.assertEqual(fires(user, off), set())
        isolate(user, off)

    def test_parallel_skips_rust_when_a_git_filter_could_run_from_the_copy(self) -> None:
        fired, commands = self.filter_commands()
        for kind, command in commands.items():
            with self.subTest(kind=kind):
                user, env = self.filter_store(f"store-{kind}")
                subprocess.run(["git", "-C", str(user), "config", f"filter.probe.{kind}", command], check=True, env=env)
                fired.unlink(missing_ok=True)
                proc = self.atlas(
                    "mv", "decisions/naming.md", "decisions/renamed.md", "--root", str(user), "--json",
                    ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake), **self.IDENTITY,
                )
                rep = self.report(proc.stderr)
                self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE, rep)
                self.assertIn("git filter driver probe could run outside the copy", rep["reason"])
                # Python's mv staged in the live tree; no git ran the filter from a copy.
                self.assertEqual(set(fired.read_text(encoding="utf-8").split()), {str(user)})
        self.assertEqual(self.engine_calls(), [])

    def test_isolation_refuses_custom_submodule_update_commands(self) -> None:
        user = self.store()
        env = self.git_env()
        subprocess.run(["git", "init", "-q", str(user)], check=True, env=env)
        module = user / ".git" / "modules" / "sub"
        subprocess.run(["git", "init", "-q", "--bare", str(module)], check=True, env=env)
        argv = ["mount", "github.com/acme/alpha", "--cwd", str(user)]
        key, command = "submodule.store.update", f"!pwd >> '{self.tmp / 'updated.log'}'"

        def isolate(env: dict[str, str]) -> None:
            shutil.rmtree(er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, env).workdir)

        def git_config(*args: str) -> None:
            subprocess.run(["git", *args], check=True, env=env)

        isolate(env)
        for mode in ("checkout", "rebase", "merge", "none"):
            git_config("-C", str(user), "config", key, mode)
            isolate(env)
        git_config("-C", str(user), "config", "--unset-all", key)

        def repository() -> dict[str, str]:
            git_config("-C", str(user), "config", key, command)
            return env

        def included() -> dict[str, str]:
            git_config("config", "-f", str(user / ".git" / "updater.inc"), key, command)
            git_config("-C", str(user), "config", "include.path", "updater.inc")
            return env

        def global_() -> dict[str, str]:
            path = self.tmp / "user.gitconfig"
            git_config("config", "-f", str(path), key, command)
            return {**env, "GIT_CONFIG_GLOBAL": str(path)}

        def config_count() -> dict[str, str]:
            return {**env, "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": key, "GIT_CONFIG_VALUE_0": command}

        def config_parameters() -> dict[str, str]:
            return {**env, "GIT_CONFIG_PARAMETERS": er._sq_quote(f"{key}={command}")}

        def submodule_repository() -> dict[str, str]:
            git_config("--git-dir", str(module), "config", key, command)
            return env

        for scope in (repository, included, global_, config_count, config_parameters, submodule_repository):
            with self.subTest(scope=scope.__name__):
                with self.assertRaisesRegex(er.NotIsolatable, r"custom submodule update command \(store\) could run from the copy"):
                    isolate(scope())
                for gitdir in (user / ".git", module):
                    subprocess.run(["git", "--git-dir", str(gitdir), "config", "--unset-all", key], env=env)
                subprocess.run(["git", "-C", str(user), "config", "--unset-all", "include.path"], env=env)
        # A later value that is not a command wins, as it does for git.
        git_config("-C", str(user), "config", key, command)
        isolate({**env, "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": key, "GIT_CONFIG_VALUE_0": "checkout"})

    def test_parallel_mount_runs_a_custom_submodule_updater_from_the_live_tree_only(self) -> None:
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        env = self.git_env()
        bare = self.tmp / "remote" / "store.git"
        remote = local_remote_env(bare, STORE_URL)
        subprocess.run(["git", "init", "-q", "--bare", str(bare)], check=True, env=env)
        seed = self.tmp / "seed"
        subprocess.run(["git", "clone", "-q", str(bare), str(seed)], check=True, env=env, capture_output=True)
        self.assertEqual(self.atlas("init", "--root", str(seed)).returncode, 0)
        subprocess.run(["git", "-C", str(seed), "add", "-A"], check=True, env=env)
        subprocess.run(["git", "-C", str(seed), "commit", "-qm", "seed store"], check=True, env=env)
        subprocess.run(["git", "-C", str(seed), "push", "-q", "origin", "HEAD"], check=True, env=env)
        proj, rel = self.tmp / "user" / "proj", ".atlas/github.com/example/store"
        subprocess.run(["git", "init", "-q", str(proj)], check=True, env=env)
        subprocess.run(["git", "-C", str(proj), "commit", "-q", "--allow-empty", "-m", "seed"], check=True, env=env)
        subprocess.run(["git", "-C", str(proj), "submodule", "add", "-q", STORE_URL, rel], check=True, env={**env, **remote}, capture_output=True)
        subprocess.run(["git", "-C", str(proj), "commit", "-qm", "add store"], check=True, env=env)
        # As in a fresh clone of the project: listed in .gitmodules, not initialised.
        subprocess.run(["git", "-C", str(proj), "submodule", "deinit", "-q", "-f", "--", rel], check=True, env=env)
        shutil.rmtree(proj / ".git" / "modules")
        updated, updater = self.tmp / "updated.log", self.tmp / "updater"
        updater.write_text(f"#!/bin/sh\npwd >> '{updated}'\nexec git checkout -q \"$1\"\n", encoding="utf-8")
        updater.chmod(0o755)
        subprocess.run(["git", "-C", str(proj), "config", f"submodule.{rel}.update", f"!{updater}"], check=True, env=env)
        proc = self.atlas(
            "mount", "github.com/example/store", "--cwd", str(proj), "--json",
            ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found), **remote, **self.IDENTITY,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(json.loads(proc.stdout)["status"], "mounted", proc.stdout)
        self.assertEqual(updated.read_text(encoding="utf-8").split("\n"), [str(proj / rel), ""])
        rep = self.report(proc.stderr)
        self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE, rep)
        self.assertIn(f"custom submodule update command ({rel}) could run from the copy", rep["reason"])

    def ssh_store(self, name: str) -> tuple[Path, Path, dict[str, str]]:
        """A git store with a copied submodule git directory (``.git/modules/sub``)."""
        user = self.store(name)
        env = self.git_env()
        subprocess.run(["git", "init", "-q", str(user)], check=True, env=env)
        module = user / ".git" / "modules" / "sub"
        subprocess.run(["git", "init", "-q", "--bare", str(module)], check=True, env=env)
        return user, module, env

    def test_isolation_refuses_custom_ssh_commands(self) -> None:
        wrapper, key = str(self.tmp / "ssh-wrapper"), "core.sshCommand"

        def isolate(user: Path, env: dict[str, str], cwd: Path | None = None, command: str = "mount") -> None:
            if command == "mount":
                argv = ["mount", "github.com/acme/alpha", "--ssh", "--cwd", str(user)]
            else:
                argv = ["mv", "decisions/naming.md", "decisions/renamed.md", "--root", str(user)]
            shutil.rmtree(er.prepare_isolation(er.parse_invocation(argv), argv, cwd or self.tmp, env).workdir)

        def git_config(env: dict[str, str], *args: str) -> None:
            subprocess.run(["git", *args], check=True, env=env)

        # Plain ssh stays isolated: its variant only chooses the arguments.
        user, _, env = self.ssh_store("store-plain")
        git_config(env, "-C", str(user), "config", "ssh.variant", "ssh")
        isolate(user, {**env, "GIT_SSH_VARIANT": "simple"})

        def env_command(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            return {**env, "GIT_SSH_COMMAND": wrapper}, None

        def env_program(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            return {**env, "GIT_SSH": wrapper}, None

        def repository(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            git_config(env, "-C", str(user), "config", key, wrapper)
            return env, None

        def worktree(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            git_config(env, "-C", str(user), "config", "extensions.worktreeConfig", "true")
            git_config(env, "-C", str(user), "config", "--worktree", key, wrapper)
            return env, None

        def included(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            git_config(env, "config", "-f", str(user / ".git" / "ssh.inc"), key, wrapper)
            git_config(env, "-C", str(user), "config", "include.path", "ssh.inc")
            return env, None

        def global_(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            path = self.tmp / f"{user.name}.gitconfig"
            git_config(env, "config", "-f", str(path), key, wrapper)
            return {**env, "GIT_CONFIG_GLOBAL": str(path)}, None

        def system(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            path = self.tmp / f"{user.name}.gitconfig"
            git_config(env, "config", "-f", str(path), key, wrapper)
            return {**{k: v for k, v in env.items() if k != "GIT_CONFIG_NOSYSTEM"}, "GIT_CONFIG_SYSTEM": str(path)}, None

        def config_count(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            return {**env, "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": key, "GIT_CONFIG_VALUE_0": wrapper}, None

        def config_parameters(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            return {**env, "GIT_CONFIG_PARAMETERS": er._sq_quote(f"{key}={wrapper}")}, None

        def submodule_repository(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            git_config(env, "--git-dir", str(module), "config", key, wrapper)
            return env, None

        def working_directory(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            # ``mount`` runs ``ls-remote`` in the Rust run's working directory, here the live one.
            elsewhere = self.tmp / f"{user.name}-cwd"
            git_config(env, "init", "-q", str(elsewhere))
            git_config(env, "-C", str(elsewhere), "config", key, wrapper)
            return env, elsewhere

        sources = {env_command: "GIT_SSH_COMMAND", env_program: "GIT_SSH"}
        scopes = (
            env_command, env_program, repository, worktree, included, global_, system,
            config_count, config_parameters, submodule_repository, working_directory,
        )
        for scope in scopes:
            with self.subTest(scope=scope.__name__):
                user, module, env = self.ssh_store(f"store-{scope.__name__}")
                probe_env, cwd = scope(user, module, env)
                source = sources.get(scope, key)
                with self.assertRaisesRegex(er.NotIsolatable, rf"custom SSH command \({source}\) could run from the copy"):
                    isolate(user, probe_env, cwd)
        # Not only mount: in a partial clone any git command may fetch missing objects over SSH.
        user, _, env = self.ssh_store("store-mv")
        with self.assertRaisesRegex(er.NotIsolatable, r"custom SSH command \(GIT_SSH_COMMAND\) could run from the copy"):
            isolate(user, {**env, "GIT_SSH_COMMAND": wrapper}, command="mv")
        # A dry run redirects the plan, but reads Git objects from the original store.
        git_config(env, "-C", str(user), "config", key, wrapper)
        argv = ["jdex", "migrate", "--dry-run", "--root", str(user), "--out", str(self.tmp / "plans")]
        with self.assertRaisesRegex(er.NotIsolatable, r"custom SSH command \(core.sshCommand\)"):
            shutil.rmtree(er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, env).workdir)

    def test_parallel_mount_runs_a_custom_ssh_command_from_the_live_tree_only(self) -> None:
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        env = self.git_env()
        served = self.tmp / "served"
        bare = served / "example" / "store.git"
        subprocess.run(["git", "init", "-q", "--bare", str(bare)], check=True, env=env)
        seed = self.tmp / "seed"
        subprocess.run(["git", "clone", "-q", str(bare), str(seed)], check=True, env=env, capture_output=True)
        self.assertEqual(self.atlas("init", "--root", str(seed)).returncode, 0)
        subprocess.run(["git", "-C", str(seed), "add", "-A"], check=True, env=env)
        subprocess.run(["git", "-C", str(seed), "commit", "-qm", "seed store"], check=True, env=env)
        subprocess.run(["git", "-C", str(seed), "push", "-q", "origin", "HEAD"], check=True, env=env)
        # An SSH command that records where it runs and serves ``example/store.git`` locally (no network).
        log, wrapper = self.tmp / "ssh.log", self.tmp / "wrapper" / "ssh"
        wrapper.parent.mkdir()
        wrapper.write_text(f"#!/bin/sh\npwd >> '{log}'\nexec git upload-pack '{bare}'\n", encoding="utf-8")
        wrapper.chmod(0o755)
        user_config = self.tmp / "ssh.gitconfig"
        subprocess.run(["git", "config", "-f", str(user_config), "core.sshCommand", str(wrapper)], check=True, env=env)
        forms = (
            ("GIT_SSH_COMMAND", {"GIT_SSH_COMMAND": str(wrapper)}),
            ("GIT_SSH", {"GIT_SSH": str(wrapper)}),
            ("core.sshCommand", {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "core.sshCommand", "GIT_CONFIG_VALUE_0": str(wrapper)}),
            ("core.sshCommand", {"GIT_CONFIG_GLOBAL": str(user_config)}),
        )
        for i, (source, extra) in enumerate(forms):
            with self.subTest(source=source, env=sorted(extra)):
                proj = self.tmp / "user" / f"proj{i}"
                subprocess.run(["git", "init", "-q", str(proj)], check=True, env=env)
                subprocess.run(["git", "-C", str(proj), "commit", "-q", "--allow-empty", "-m", "seed"], check=True, env=env)
                log.unlink(missing_ok=True)
                proc = self.atlas(
                    "mount", "github.com/example/store", "--ssh", "--cwd", str(proj), "--json",
                    ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found), **extra, **self.IDENTITY,
                )
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                self.assertEqual(json.loads(proc.stdout)["status"], "mounted", proc.stdout)
                # Once, for Python's clone in the live project; never from an isolated copy.
                self.assertEqual(log.read_text(encoding="utf-8").splitlines(), [str(proj)])
                rep = self.report(proc.stderr)
                self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE, rep)
                self.assertIn(f"custom SSH command ({source}) could run from the copy", rep["reason"])

    def test_isolation_refuses_custom_git_proxy_commands(self) -> None:
        proxy, key = str(self.tmp / "git-proxy"), "core.gitProxy"

        def isolate(user: Path, env: dict[str, str], cwd: Path | None = None, command: str = "mount") -> None:
            if command == "mount":
                argv = ["mount", "github.com/acme/alpha", "--cwd", str(user)]
            else:
                argv = ["mv", "decisions/naming.md", "decisions/renamed.md", "--root", str(user)]
            shutil.rmtree(er.prepare_isolation(er.parse_invocation(argv), argv, cwd or self.tmp, env).workdir)

        def git_config(env: dict[str, str], *args: str) -> None:
            subprocess.run(["git", *args], check=True, env=env)

        def config_file(user: Path, env: dict[str, str], *values: str) -> str:
            path = self.tmp / f"{user.name}.gitconfig"
            for value in values:
                git_config(env, "config", "-f", str(path), "--add", key, value)
            return str(path)

        # Direct connections stay isolated: ``none`` entries and an empty override start no program.
        user, _, env = self.ssh_store("store-direct")
        git_config(env, "-C", str(user), "config", "--add", key, "none for example.com")
        git_config(env, "-C", str(user), "config", "--add", key, "none")
        isolate(user, {**env, "GIT_PROXY_COMMAND": ""})

        def environment(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            return {**env, "GIT_PROXY_COMMAND": proxy}, None

        def repository(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            git_config(env, "-C", str(user), "config", key, proxy)
            return env, None

        def domain(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            git_config(env, "-C", str(user), "config", key, f"{proxy} for example.com")
            return env, None

        def multivalue(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            # First match wins: the proxy serves example.com although the last entry is ``none``.
            git_config(env, "-C", str(user), "config", "--add", key, f"{proxy} for example.com")
            git_config(env, "-C", str(user), "config", "--add", key, "none")
            return env, None

        def worktree(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            git_config(env, "-C", str(user), "config", "extensions.worktreeConfig", "true")
            git_config(env, "-C", str(user), "config", "--worktree", key, proxy)
            return env, None

        def included(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            git_config(env, "config", "-f", str(user / ".git" / "proxy.inc"), key, proxy)
            git_config(env, "-C", str(user), "config", "include.path", "proxy.inc")
            return env, None

        def global_(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            return {**env, "GIT_CONFIG_GLOBAL": config_file(user, env, "none for example.org", proxy)}, None

        def system(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            path = config_file(user, env, proxy)
            return {**{k: v for k, v in env.items() if k != "GIT_CONFIG_NOSYSTEM"}, "GIT_CONFIG_SYSTEM": path}, None

        def config_count(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            entries = {"GIT_CONFIG_KEY_0": key, "GIT_CONFIG_VALUE_0": f"{proxy} for example.com", "GIT_CONFIG_KEY_1": key, "GIT_CONFIG_VALUE_1": "none"}
            return {**env, "GIT_CONFIG_COUNT": "2", **entries}, None

        def config_parameters(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            return {**env, "GIT_CONFIG_PARAMETERS": er._sq_quote(f"{key}={proxy}")}, None

        def submodule_repository(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            git_config(env, "--git-dir", str(module), "config", key, proxy)
            return env, None

        def working_directory(user: Path, module: Path, env: dict[str, str]) -> tuple[dict[str, str], Path | None]:
            elsewhere = self.tmp / f"{user.name}-cwd"
            git_config(env, "init", "-q", str(elsewhere))
            git_config(env, "-C", str(elsewhere), "config", key, proxy)
            return env, elsewhere

        scopes = (
            environment, repository, domain, multivalue, worktree, included, global_, system,
            config_count, config_parameters, submodule_repository, working_directory,
        )
        for scope in scopes:
            with self.subTest(scope=scope.__name__):
                user, module, env = self.ssh_store(f"store-proxy-{scope.__name__}")
                probe_env, cwd = scope(user, module, env)
                source = "GIT_PROXY_COMMAND" if scope is environment else key
                with self.assertRaisesRegex(er.NotIsolatable, rf"custom Git proxy command \({source}\) could run from the copy"):
                    isolate(user, probe_env, cwd)
        # Not only mount: in a partial clone any git command may fetch missing objects over git://.
        user, _, env = self.ssh_store("store-proxy-mv")
        with self.assertRaisesRegex(er.NotIsolatable, r"custom Git proxy command \(GIT_PROXY_COMMAND\) could run from the copy"):
            isolate(user, {**env, "GIT_PROXY_COMMAND": proxy}, command="mv")
        # A dry run redirects the plan, but reads Git objects from the original store.
        git_config(env, "-C", str(user), "config", key, f"{proxy} for example.com")
        argv = ["jdex", "migrate", "--dry-run", "--root", str(user), "--out", str(self.tmp / "plans")]
        with self.assertRaisesRegex(er.NotIsolatable, r"custom Git proxy command \(core.gitProxy\)"):
            shutil.rmtree(er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, env).workdir)

    def test_parallel_mount_runs_a_custom_git_proxy_from_the_live_tree_only(self) -> None:
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        env = self.git_env()
        exec_path = subprocess.run(["git", "--exec-path"], check=True, env=env, capture_output=True, text=True).stdout.strip()
        if not (Path(exec_path) / "git-daemon").exists():
            self.skipTest("git daemon is not installed")
        served = self.tmp / "served"
        bare = served / "example" / "store.git"
        subprocess.run(["git", "init", "-q", "--bare", str(bare)], check=True, env=env)
        seed = self.tmp / "seed"
        subprocess.run(["git", "clone", "-q", str(bare), str(seed)], check=True, env=env, capture_output=True)
        self.assertEqual(self.atlas("init", "--root", str(seed)).returncode, 0)
        subprocess.run(["git", "-C", str(seed), "add", "-A"], check=True, env=env)
        subprocess.run(["git", "-C", str(seed), "commit", "-qm", "seed store"], check=True, env=env)
        subprocess.run(["git", "-C", str(seed), "push", "-q", "origin", "HEAD"], check=True, env=env)
        # A proxy that records where it runs and serves the fixture over the git protocol (no network).
        log, proxy = self.tmp / "proxy.log", self.tmp / "proxy" / "git-proxy"
        proxy.parent.mkdir()
        proxy.write_text(f"#!/bin/sh\npwd >> '{log}'\nexec git daemon --inetd --export-all --base-path='{served}'\n", encoding="utf-8")
        proxy.chmod(0o755)
        # https://github.com/<org>/<repo> becomes git://example.test/<org>/<repo>.
        rewrite = ("url.git://example.test/.insteadOf", "https://github.com/")
        user_config = self.tmp / "proxy.gitconfig"
        for args in ((*rewrite,), ("--add", "core.gitProxy", f"{proxy} for example.test"), ("--add", "core.gitProxy", "none")):
            subprocess.run(["git", "config", "-f", str(user_config), *args], check=True, env=env)
        forms = (
            ("GIT_PROXY_COMMAND", {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": rewrite[0], "GIT_CONFIG_VALUE_0": rewrite[1], "GIT_PROXY_COMMAND": str(proxy)}),
            ("core.gitProxy", {
                "GIT_CONFIG_COUNT": "2", "GIT_CONFIG_KEY_0": rewrite[0], "GIT_CONFIG_VALUE_0": rewrite[1],
                "GIT_CONFIG_KEY_1": "core.gitProxy", "GIT_CONFIG_VALUE_1": str(proxy),
            }),
            # Multivalued: the domain entry serves example.test, the last entry is ``none``.
            ("core.gitProxy", {"GIT_CONFIG_GLOBAL": str(user_config)}),
        )
        for i, (source, extra) in enumerate(forms):
            with self.subTest(source=source, env=sorted(extra)):
                proj = self.tmp / "user" / f"proj{i}"
                subprocess.run(["git", "init", "-q", str(proj)], check=True, env=env)
                subprocess.run(["git", "-C", str(proj), "commit", "-q", "--allow-empty", "-m", "seed"], check=True, env=env)
                log.unlink(missing_ok=True)
                proc = self.atlas(
                    "mount", "github.com/example/store", "--cwd", str(proj), "--json",
                    ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found), **extra, **self.IDENTITY,
                )
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                self.assertEqual(json.loads(proc.stdout)["status"], "mounted", proc.stdout)
                # Once, for Python's clone in the live project; never from an isolated copy.
                self.assertEqual(log.read_text(encoding="utf-8").splitlines(), [str(proj)])
                rep = self.report(proc.stderr)
                self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE, rep)
                self.assertIn(f"custom Git proxy command ({source}) could run from the copy", rep["reason"])

    def test_isolation_checks_git_repositories_in_an_existing_output_directory(self) -> None:
        fired, commands = self.filter_commands()
        store, env = self.store(), self.git_env()
        outputs = self.tmp / "outputs"

        def isolate(out: Path, env: dict[str, str] = env) -> None:
            argv = ["graph", "export", "--root", str(store), "--format", "json", "--out", str(out)]
            shutil.rmtree(er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, env).workdir)

        def git(*args: str) -> str:
            return subprocess.run(["git", *args], check=True, env=env, capture_output=True, text=True).stdout.strip()

        def repo(path: Path) -> Path:
            git("init", "-q", str(path))
            (path / ".gitattributes").write_text("* filter=probe\n", encoding="utf-8")
            (path / "graph.json").write_text("{}\n", encoding="utf-8")
            git("-C", str(path), "add", "-A")
            git("-C", str(path), "commit", "-qm", "seed")
            return path

        plain = outputs / "plain"
        plain.mkdir(parents=True)
        (plain / "graph.json").write_text("{}\n", encoding="utf-8")
        isolate(plain)
        # A repository that configures no program for git to run is copied and compared as before.
        isolate(repo(outputs / "repository"))

        filtered = repo(outputs / "filtered")
        git("-C", str(filtered), "config", "filter.probe.clean", commands["clean"])
        nested = outputs / "nested"
        git("-C", str(repo(nested / "sub")), "config", "filter.probe.process", commands["process"])
        # A gitfile names a directory elsewhere in the output. Git keeps the trailing space.
        separated = outputs / "separated"
        sub = repo(separated / "sub")
        (sub / ".git").rename(separated / "sub.git ")
        (sub / ".git").write_text("gitdir: ../sub.git \n", encoding="utf-8")
        git("--git-dir", str(separated / "sub.git "), "config", "filter.probe.clean", commands["clean"])
        self.assertEqual(git("-C", str(sub), "config", "filter.probe.clean"), commands["clean"])
        symlinked = outputs / "symlinked"
        sub = repo(symlinked / "sub")
        (sub / ".git").rename(symlinked / "metadata")
        (sub / ".git").symlink_to("../metadata", target_is_directory=True)
        git("-C", str(sub), "config", "filter.probe.process", commands["process"])
        user_level = repo(outputs / "user-level")
        user_config = self.tmp / "filter.gitconfig"
        git("config", "-f", str(user_config), "filter.probe.process", commands["process"])
        linked = outputs / "linked"
        git("-C", str(repo(self.tmp / "main")), "worktree", "add", "-q", str(linked))
        relocated = outputs / "relocated"
        relocated.mkdir()
        (relocated / "graph.json").write_text("{}\n", encoding="utf-8")
        self.relocated_git_dir(relocated, self.tmp / "common.git")
        proxied = repo(outputs / "proxied")
        git("-C", str(proxied), "config", "--add", "core.gitProxy", f"{self.tmp / 'git-proxy'} for example.com")
        git("-C", str(proxied), "config", "--add", "core.gitProxy", "none")

        refused = "git filter driver probe could run outside the copy"
        cases = (
            (filtered, env, refused),
            (nested, env, refused),
            (separated, env, refused),
            (symlinked, env, refused),
            (user_level, {**env, "GIT_CONFIG_GLOBAL": str(user_config)}, refused),
            (linked, env, "git directory outside the isolation root"),
            (relocated, env, "commondir of .git points outside the isolation root"),
            (proxied, env, "custom Git proxy command (core.gitProxy) could run from the copy"),
        )
        for out, probe_env, reason in cases:
            with self.subTest(out=out.name):
                with self.assertRaisesRegex(er.NotIsolatable, "^--out: " + re.escape(reason)):
                    isolate(out, probe_env)
        self.assertFalse(fired.exists(), "a probe ran the filter")

    def test_parallel_graph_export_runs_no_git_filter_in_an_output_repository(self) -> None:
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        fired, commands = self.filter_commands()
        store, env = self.store(), self.git_env()
        reference = self.tmp / "reference"
        self.assertEqual(self.atlas("graph", "export", "--root", str(store), "--format", "json", "--out", str(reference)).returncode, 0)

        def git(*args: str) -> str:
            return subprocess.run(["git", *args], check=True, env=env, capture_output=True, text=True).stdout.strip()

        for kind, symlinked in (("clean", False), ("process", False), ("clean", True), ("process", True)):
            with self.subTest(kind=kind, symlinked=symlinked):
                out = self.tmp / "user" / f"export-{kind}{'-linked' if symlinked else ''}"
                git("init", "-q", str(out))
                (out / ".gitattributes").write_text("* filter=probe\n", encoding="utf-8")
                (out / "graph.json").write_text("{}\n", encoding="utf-8")
                git("-C", str(out), "add", "-A")
                git("-C", str(out), "commit", "-qm", "seed")
                if symlinked:
                    (out / ".git").rename(out / "metadata")
                    (out / ".git").symlink_to("metadata", target_is_directory=True)
                git("-C", str(out), "config", f"filter.probe.{kind}", commands[kind])
                head = git("-C", str(out), "rev-parse", "HEAD")
                index = (out / ".git" / "index").read_bytes()
                fired.unlink(missing_ok=True)
                proc = self.atlas(
                    "graph", "export", "--root", str(store), "--format", "json", "--out", str(out), "--json",
                    ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found),
                )
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                # Python's export runs no git in --out, and neither snapshot may run a filter.
                self.assertFalse(fired.exists(), fired.read_text(encoding="utf-8") if fired.exists() else "")
                rep = self.report(proc.stderr)
                self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE, rep)
                self.assertIn("--out: git filter driver probe could run outside the copy", rep["reason"])
                self.assertEqual((out / "graph.json").read_bytes(), (reference / "graph.json").read_bytes())
                self.assertEqual(git("-C", str(out), "rev-parse", "HEAD"), head)
                self.assertEqual((out / ".git" / "index").read_bytes(), index)

    def live_only_config(self, live: Path, key: str, value: str) -> Path:
        """A user configuration that sets ``key`` only for git directories under ``live`` (``includeIf "gitdir:<live>/"``).

        The pattern matches the live repositories, never their copies in the launcher's temporary directory.
        """
        include = self.tmp / f"{live.name}-{key}.inc"
        user_config = self.tmp / f"{live.name}-{key}.gitconfig"
        subprocess.run(["git", "config", "-f", str(include), key, value], check=True)
        subprocess.run(["git", "config", "-f", str(user_config), f"includeIf.gitdir:{live}/.path", str(include)], check=True)
        return user_config

    def test_parallel_live_only_conditional_filter_skips_rust_before_any_snapshot(self) -> None:
        """A filter enabled by ``includeIf "gitdir:<live path>"`` runs in the live repositories only, so the copy's checks
        cannot see it; the launcher must skip Rust before its snapshots run ``git status`` there (store and ``--out``)."""
        fired, commands = self.filter_commands()
        temp = self.tmp / "launcher-tmp"
        temp.mkdir()
        parallel = {"ATLAS_CLI_ENGINE": "parallel", "ATLAS_RUST_BIN": str(self.fake), "TMPDIR": str(temp)}
        for kind, command in commands.items():
            with self.subTest(tree="store", kind=kind):
                user, env = self.filter_store(f"store-{kind}")
                config = str(self.live_only_config(self.tmp / "user", f"filter.probe.{kind}", command))
                git = ["git", "-C", str(user), "config", f"filter.probe.{kind}"]
                self.assertEqual(subprocess.run(git, env={**env, "GIT_CONFIG_GLOBAL": config}, capture_output=True, text=True).stdout.strip(), command)
                argv = ["mv", "decisions/naming.md", "decisions/renamed.md", "--root", str(user), "--dry-run", "--json"]

                def run(**engine: str) -> tuple[subprocess.CompletedProcess[str], list[str]]:
                    # Stat-dirty pages: every git status re-reads them through the filter.
                    make_stat_dirty(user)
                    fired.unlink(missing_ok=True)
                    proc = self.atlas(*argv, GIT_CONFIG_GLOBAL=config, **self.IDENTITY, **engine)
                    return proc, sorted(fired.read_text(encoding="utf-8").splitlines()) if fired.exists() else []

                alone, expected = run()
                proc, lines = run(**parallel)
                self.assertEqual((proc.returncode, proc.stdout), (alone.returncode, alone.stdout))
                self.assertEqual(lines, expected, "a snapshot ran the live-only filter beyond Python's own git commands")
                rep = self.report(proc.stderr)
                self.assertEqual(rep["rust"], er.SKIPPED_GIT_NOT_ISOLATABLE, rep)
                self.assertIn("git filter driver probe could run when the live repository . is snapshotted", rep["reason"])
                argv = ["mv", "decisions/naming.md", "decisions/renamed.md", "--root", str(user)]
                with self.assertRaisesRegex(er.NotIsolatable, r"^git filter driver probe could run when the live repository \. is snapshotted$"):
                    er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp, {**env, "GIT_CONFIG_GLOBAL": config})
            with self.subTest(tree="--out", kind=kind):
                store, env = self.store(f"plain-{kind}"), self.git_env()
                out = self.tmp / "exports" / f"export-{kind}"
                subprocess.run(["git", "init", "-q", str(out)], check=True, env=env)
                (out / ".gitattributes").write_text("* filter=probe\n", encoding="utf-8")
                (out / "graph.json").write_text("{}\n", encoding="utf-8")
                subprocess.run(["git", "-C", str(out), "add", "-A"], check=True, env=env)
                subprocess.run(["git", "-C", str(out), "commit", "-qm", "seed"], check=True, env=env)
                config = str(self.live_only_config(self.tmp / "exports", f"filter.probe.{kind}", command))
                fired.unlink(missing_ok=True)
                proc = self.atlas(
                    "graph", "export", "--root", str(store), "--format", "json", "--out", str(out), "--json",
                    GIT_CONFIG_GLOBAL=config, **parallel,
                )
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                # Python's export runs no git in --out: any filter run would be a snapshot's.
                self.assertFalse(fired.exists(), fired.read_text(encoding="utf-8") if fired.exists() else "")
                rep = self.report(proc.stderr)
                self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE, rep)
                self.assertIn("--out: git filter driver probe could run when the live repository . is snapshotted", rep["reason"])
        self.assertEqual(self.engine_calls(), [])

    def test_parallel_does_not_snapshot_a_repository_a_run_created_with_path_conditional_filter(self) -> None:
        """Each run creates a repository whose filter only path-conditional configuration enables: live for Python's,
        under the launcher's temporary directory for Rust's copy. Neither is snapshotted after the runs."""
        fired, commands = self.filter_commands()
        temp = self.tmp / "launcher-tmp"
        temp.mkdir()
        engine = self.tmp / "bin" / "nesting-engine"
        engine.write_text(NESTING_ENGINE.format(python=sys.executable), encoding="utf-8")
        engine.chmod(0o755)
        for side, where in (("live", "user"), ("copied", "launcher-tmp")):
            with self.subTest(side=side):
                user = self.store(f"store-{side}")
                config = self.live_only_config(self.tmp / where, "filter.probe.clean", commands["clean"])
                log = self.tmp / f"parity-{side}.jsonl"
                argv = ["mv", "decisions/naming.md", "decisions/renamed.md", "--root", str(user)]
                stdout, stderr = io.TextIOWrapper(io.BytesIO()), io.TextIOWrapper(io.BytesIO())
                fired.unlink(missing_ok=True)
                env = {"GIT_CONFIG_GLOBAL": str(config), er.DIFF_LOG_ENV: str(log)}
                with patch.dict(os.environ, env), patch.object(tempfile, "tempdir", str(temp)), contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                    code = er.run_parallel(argv, binary=engine, prog=PROG, python_cmd=[sys.executable, str(engine)])
                self.assertEqual(code, 0)
                self.assertTrue((user / "nested" / ".git").is_dir())
                self.assertFalse(fired.exists(), fired.read_text(encoding="utf-8") if fired.exists() else "")
                rep = json.loads(log.read_text(encoding="utf-8"))
                self.assertEqual((rep["mode"], rep["status"], rep["exit_code_equal"]), ("isolated", "error", True), rep)
                self.assertEqual(
                    rep["fs_diff"],
                    {"equal": False, "skipped": f"trees not snapshotted after the runs: git filter driver probe could run when the {side} repository nested is snapshotted"},
                )

    def mesh_project(self, where: Path, edit: Callable[[list[dict[str, Any]]], None] | None = None) -> Path:
        """``fixtures/mesh`` at ``where`` (``stores/finance`` is excluded), its rows changed by ``edit``."""
        shutil.copytree(FIXTURES / "mesh", where)
        if edit is not None:
            listing = where / "atlas-mesh.json"
            doc = json.loads(listing.read_text(encoding="utf-8"))
            edit(doc["stores"])
            listing.write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
        return where

    def probed(self, roots: Sequence[Path], *args: str, **env: str) -> tuple[subprocess.CompletedProcess[str], list[str]]:
        """Run the CLI with :data:`PRIVACY_PROBE` loaded in every Python process; returns the reads logged in ``roots``."""
        probe, log = self.tmp / "probe", self.tmp / "probe.log"
        probe.mkdir(exist_ok=True)
        (probe / "sitecustomize.py").write_text(PRIVACY_PROBE, encoding="utf-8")
        log.unlink(missing_ok=True)
        path = os.pathsep.join(filter(None, (str(probe), os.environ.get("PYTHONPATH"))))
        proc = self.atlas(*args, PYTHONPATH=path, ATLAS_PRIVACY_PROBE_ROOTS=os.pathsep.join(map(str, roots)), ATLAS_PRIVACY_PROBE_LOG=str(log), **env)
        return proc, log.read_text(encoding="utf-8").splitlines() if log.exists() else []

    def test_parallel_never_reads_excluded_or_invalid_mesh_roots(self) -> None:
        temp = self.tmp / "launcher-tmp"
        temp.mkdir()
        parallel = {"ATLAS_CLI_ENGINE": "parallel", "ATLAS_RUST_BIN": str(self.fake), "TMPDIR": str(temp)}
        user, env = self.tmp / "user", self.git_env()
        finance_id = "example.invalid/larkspur/finance-atlas"

        def finance(stores: list[dict[str, Any]]) -> dict[str, Any]:
            return next(row for row in stores if row["id"] == finance_id)

        def included(stores: list[dict[str, Any]]) -> None:
            finance(stores).pop("mesh_member")

        def mesh_recall(proj: Path) -> tuple[str, ...]:
            return ("recall", "run", "vendor budget", "--scope", "mesh", "--root", str(proj), "--json")

        # The probe sees reads: store-scope recall of the excluded store itself lists and opens it.
        control = self.mesh_project(user / "probe-control")
        _, seen = self.probed([control / "stores" / "finance"], "recall", "run", "vendor", "--root", str(control / "stores" / "finance"), "--json")
        self.assertTrue(seen, "the probe logged no read")

        def excluded() -> tuple[tuple[str, ...], list[Path], str]:
            proj = self.mesh_project(user / "excluded")
            return mesh_recall(proj), [proj / "stores" / "finance"], f"excluded mesh member {finance_id} is in the copied tree"

        def store_scope() -> tuple[tuple[str, ...], list[Path], str]:
            # Store-scope recall of a member also copies (and so would read) the whole project.
            proj = self.mesh_project(user / "store-scope")
            args = ("recall", "run", "vendor", "--root", str(proj / "stores" / "platform"), "--json")
            return args, [proj / "stores" / "finance"], f"excluded mesh member {finance_id} is in the copied tree"

        def invalid_id() -> tuple[tuple[str, ...], list[Path], str]:
            proj = self.mesh_project(user / "invalid-id", lambda stores: finance(stores).update(id="[::1]/acme/finance", mesh_member=True))
            return mesh_recall(proj), [proj / "stores" / "finance"], "invalid mesh member [::1]/acme/finance is in the copied tree"

        def outside_project() -> tuple[tuple[str, ...], list[Path], str]:
            # The enclosing git work tree is copied, and with it a row root outside the project.
            repo = user / "outside"
            proj = self.mesh_project(repo / "proj", lambda stores: (included(stores), finance(stores).update(path="../finance")))
            (proj / "stores" / "finance").rename(repo / "finance")
            subprocess.run(["git", "init", "-q", str(repo)], check=True, env=env)
            return mesh_recall(proj), [repo / "finance"], f"invalid mesh member {finance_id} is in the copied tree"

        def symlinked_root() -> tuple[tuple[str, ...], list[Path], str]:
            proj = self.mesh_project(user / "symlinked", included)
            (proj / "stores" / "finance").rename(proj / "finance-data")
            (proj / "stores" / "finance").symlink_to("../finance-data", target_is_directory=True)
            return mesh_recall(proj), [proj / "stores" / "finance", proj / "finance-data"], f"invalid mesh member {finance_id} is in the copied tree"

        def nested_project() -> tuple[tuple[str, ...], list[Path], str]:
            # Another mesh project in the same git work tree: its listing is checked before the walk enters it.
            repo = user / "nested"
            proj = self.mesh_project(repo / "a", lambda stores: stores.remove(finance(stores)))
            other = self.mesh_project(repo / "b")
            subprocess.run(["git", "init", "-q", str(repo)], check=True, env=env)
            return mesh_recall(proj), [other / "stores" / "finance"], f"excluded mesh member {finance_id} is in the copied tree"

        def linked(where: Path, target: str) -> tuple[tuple[str, ...], list[Path], str]:
            # A root outside the copied tree, reached by a link in it through a second link: never resolved into.
            proj = self.mesh_project(where / "proj", lambda stores: finance(stores).update(path=str(where / "finance")))
            (proj / "stores" / "finance").rename(where / "finance")
            (where / "hop").symlink_to(where / "finance", target_is_directory=True)
            (proj / "budgets").symlink_to(target.format(where=where), target_is_directory=True)
            return mesh_recall(proj), [where / "finance"], f"symbolic link budgets leads into excluded mesh member {finance_id}"

        def absolute_link_into_root() -> tuple[tuple[str, ...], list[Path], str]:
            return linked(user / "absolute", "{where}/hop/budgets")

        def relative_link_into_root() -> tuple[tuple[str, ...], list[Path], str]:
            return linked(user / "relative", "../hop/budgets")

        def copy_relative_link_into_root() -> tuple[tuple[str, ...], list[Path], str]:
            # A relative link resolves from the copy (<TMPDIR>/atlas-parity-*/tree/proj) too: this one misses the root live, not there.
            proj = self.mesh_project(user / "copied" / "proj", lambda stores: finance(stores).update(path=str(temp / "finance")))
            (proj / "stores" / "finance").rename(temp / "finance")
            (proj / "budgets").symlink_to("../../../finance/budgets", target_is_directory=True)
            return mesh_recall(proj), [temp / "finance"], f"symbolic link budgets leads into excluded mesh member {finance_id}"

        def output_directory() -> tuple[tuple[str, ...], list[Path], str]:
            proj = self.mesh_project(user / "output")
            args = ("graph", "export", "--root", str(self.store()), "--format", "json", "--out", str(proj), "--json")
            return args, [proj / "stores" / "finance"], f"--out: excluded mesh member {finance_id} is in the copied tree"

        for scenario in (excluded, store_scope, invalid_id, outside_project, symlinked_root, nested_project,
                         absolute_link_into_root, relative_link_into_root, copy_relative_link_into_root, output_directory):
            with self.subTest(scenario=scenario.__name__):
                args, roots, reason = scenario()
                self.log.unlink(missing_ok=True)
                proc, seen = self.probed(roots, *args, **parallel)
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                self.assertEqual(seen, [])
                rep = self.report(proc.stderr)
                self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE, rep)
                self.assertIn(f"{reason}, and nothing in its root may be read", rep["reason"])
                self.assertEqual(self.engine_calls(), [])
                if scenario is excluded:
                    # Python's own result reports the closed member without reading it.
                    members = {m["atlas_id"]: m["status"] for m in json.loads(proc.stdout)["members"]}
                    self.assertEqual(members[finance_id], "excluded")

        # A mesh whose rows are all readable is still isolated and compared.
        self.log.unlink(missing_ok=True)
        proj = self.mesh_project(user / "readable", lambda stores: stores.remove(finance(stores)))
        shutil.rmtree(proj / "stores" / "finance")
        rep = self.report(self.atlas(*mesh_recall(proj), **parallel).stderr)
        self.assertEqual(rep["mode"], "isolated", rep)
        self.assertEqual(len(self.engine_calls()), 1)
        # A listing whose closed rows cannot be known is refused before any walk.
        argv = list(mesh_recall(proj))
        listing = proj / "atlas-mesh.json"
        listing.rename(self.tmp / "listing.json")
        listing.symlink_to(self.tmp / "listing.json")
        with self.assertRaisesRegex(er.NotIsolatable, "atlas-mesh.json is not a regular file"):
            er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)
        listing.unlink()
        listing.write_text("{", encoding="utf-8")
        with self.assertRaisesRegex(er.NotIsolatable, r"atlas-mesh.json does not load \(MeshFileError\)"):
            er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)

    def contract_staging(self, user: Path, value: str) -> bytes:
        contract = user / "SCHEMA.json"
        text = contract.read_text(encoding="utf-8")
        current = json.loads(text)["structure"]["staging_dir"]
        contract.write_text(text.replace(f'"staging_dir": {json.dumps(current)}', f'"staging_dir": {json.dumps(value)}'), encoding="utf-8")
        assert json.loads(contract.read_text(encoding="utf-8"))["structure"]["staging_dir"] == value
        return contract.read_bytes()

    def test_isolation_rebases_or_refuses_the_contract_staging_dir(self) -> None:
        user = self.store()
        src = self.tmp / "import"
        src.mkdir()
        (src / "a.md").write_text("# a\n", encoding="utf-8")
        argvs = (
            ["migrate", str(src), "--root", str(user)],
            ["migrate", str(src), "--root", str(user), "--into", ""],
            ["promote", "a.md", "--to", "decisions/a.md", "--root", str(user)],
        )
        live = self.contract_staging(user, str(user / "incoming"))
        for argv in argvs:
            with self.subTest(argv=argv):
                iso = er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)
                try:
                    copied = (iso.copy / "SCHEMA.json").read_bytes()
                    self.assertEqual(json.loads(copied)["structure"]["staging_dir"], str(iso.copy / "incoming"))
                    self.assertEqual(er.normalise_paths(copied.decode("utf-8"), iso.replacements()).encode("utf-8"), live)
                    iso.restore_rewritten()
                    self.assertEqual((iso.copy / "SCHEMA.json").read_bytes(), live)
                finally:
                    shutil.rmtree(iso.workdir)
        self.assertEqual((user / "SCHEMA.json").read_bytes(), live)
        (self.tmp / "alias").symlink_to(user)
        for value, reason in (
            (str(self.tmp / "elsewhere"), "structure.staging_dir outside the isolation root"),
            ("../elsewhere", "structure.staging_dir outside the isolation root"),
            ("sub/../../elsewhere", "structure.staging_dir outside the isolation root"),
            (str(self.tmp / "alias" / "incoming"), "absolute structure.staging_dir is not spelled under the isolation root"),
        ):
            self.contract_staging(user, value)
            for argv in argvs:
                with self.subTest(staging_dir=value, argv=argv), self.assertRaisesRegex(er.NotIsolatable, reason):
                    er.prepare_isolation(er.parse_invocation(argv), argv, self.tmp)
        self.contract_staging(user, str(self.tmp / "elsewhere"))
        proc = self.atlas("migrate", str(src), "--root", str(user), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(self.fake))
        rep = self.report(proc.stderr)
        self.assertEqual(rep["rust"], er.SKIPPED_NOT_ISOLATABLE)
        self.assertIn("structure.staging_dir outside the isolation root", rep["reason"])
        self.assertEqual(self.engine_calls(), [])
        self.assertEqual(sorted(p.name for p in (self.tmp / "elsewhere").iterdir()), ["a.md", "a.md.provenance.json"])

    def test_parallel_migrate_with_absolute_contract_staging_dir_writes_rust_into_the_copy(self) -> None:
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        user = self.store()
        src = self.tmp / "import"
        src.mkdir()
        (src / "a.md").write_text("# a\n", encoding="utf-8")
        live = self.contract_staging(user, str(user / "incoming"))
        proc = self.atlas("migrate", str(src), "--root", str(user), "--json", ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found))
        self.assertEqual(proc.returncode, 0, proc.stderr)
        rep = self.report(proc.stderr)
        self.assertEqual(rep["mode"], "isolated", rep)
        self.assertTrue(rep["exit_code_equal"] and rep["stdout_equal"] and rep["stderr_equal"], rep)
        store = rep["fs_diff"]["store"]
        self.assertEqual((store["only_python"], store["only_rust"]), ([], []), store)
        self.assertNotIn("SCHEMA.json", store["content_differs"])
        # Only Python wrote the live staging directory (a second writer would have added a-1.md).
        self.assertEqual(sorted(p.name for p in (user / "incoming").iterdir()), ["a.md", "a.md.provenance.json"])
        self.assertEqual((user / "SCHEMA.json").read_bytes(), live)

    def test_parallel_with_real_binary_matches_on_implemented_commands(self) -> None:
        found = binary()
        if found is None:
            self.skipTest("no atlas-rs binary")
        for args in (("--version",), ("--help",), ("id", "github.com/acme/alpha", "--json"), ("id",), ("--bogus",)):
            plain = self.atlas(*args)
            proc = self.atlas(*args, ATLAS_CLI_ENGINE="parallel", ATLAS_RUST_BIN=str(found))
            self.assertEqual((proc.returncode, proc.stdout), (plain.returncode, plain.stdout))
            self.assertTrue(proc.stderr.startswith(plain.stderr))
            rep = self.report(proc.stderr)
            self.assertEqual(rep["status"], "match", rep)


# ---------------------------------------------------------------------------
# CLI helpers
# ---------------------------------------------------------------------------


def _python_smoke() -> int:
    ws = Workspace()
    try:
        for case in selected_cases():
            res = ws.python(case)
            first = (res.stdout.strip() or res.stderr.strip()).splitlines()[:1]
            print(f"{res.exit_code:>3}  {case.name}  {first[0][:100] if first else ''}")
    finally:
        ws.close()
    return 0


if __name__ == "__main__":
    if "--list" in sys.argv[1:]:
        for c in selected_cases():
            print(f"{c.name}\t[{c.setup}]\t{' '.join(c.args)}")
        sys.exit(0)
    if "--python-smoke" in sys.argv[1:]:
        sys.exit(_python_smoke())
    unittest.main()

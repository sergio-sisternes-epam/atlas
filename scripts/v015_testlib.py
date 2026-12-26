"""Shared deterministic fixtures for the v0.15.0 (contract 0.14.0) tests.

Synthetic identities only: every store, key and policy is created in a
disposable temporary directory. Nothing here reaches the network.
"""

from __future__ import annotations

import atexit
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from contextlib import contextmanager
from pathlib import Path
from typing import Any

SCRIPTS = Path(__file__).resolve().parent
REPO = SCRIPTS.parent
ATLAS = SCRIPTS / "atlas.py"
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

RAW_ATTRS = "*.raw.md   -filter -text\n*.raw.blob filter=lfs diff=lfs merge=lfs -text\n"
STORE_ID = "example.org/test-owner/test-store"
TEST_HOST_SHA256 = hashlib.sha256(STORE_ID.partition("/")[0].encode()).hexdigest()
DOMAIN = "test-domain"
NOW = "2026-12-20T10:00:00Z"

MEMORY_BODY = "This memory page records a synthetic fact for deterministic tests of Atlas.\n"


def configure_checker(config: Path) -> None:
    """Exercise the pinned subprocess adapter without a deployed JDex package."""
    directory = config / "atlas"
    directory.mkdir(parents=True, exist_ok=True)
    checker = directory / "synthetic_checker.py"
    checker.write_text(f"import sys\nsys.path.insert(0, {str(SCRIPTS)!r})\n" + """
import datetime as dt
import json
from pathlib import Path
from atlas_cli.core import jdex

command, source, *args = sys.argv[1:]
if command == "check-index":
    jdex.parse_registry_text(Path(source).read_text())
    print(json.dumps({"findings": []}))
else:
    rows = [json.loads(line) for line in Path(source).read_text().splitlines()]
    registry = Path(args[args.index("--jdex") + 1])
    if command == "inbox-age":
        now = dt.datetime.fromisoformat(args[args.index("--now") + 1].replace("Z", "+00:00"))
        paths = jdex.inbox_age(rows, int(args[args.index("--days") + 1]), now)
        print(json.dumps({"stale": [{"path": p} for p in paths]}))
    elif command == "check-tree":
        reg = jdex.parse_registry_text(registry.read_text())
        root = next((p for p in registry.parents if (p / ".git").exists()), registry.parents[2])
        issues = jdex.builtin_check(root, reg, rows, registry.name, None)
        print(json.dumps({"findings": [{"code": i["jd_code"], "severity": "error",
                                        "message": i["msg"], "path": i["path"]} for i in issues]}))
        sys.exit(int(bool(issues)))
""", encoding="utf-8")
    (directory / "deployment.json").write_text(json.dumps({
        "receipt_host": STORE_ID.split("/")[0],
        "jdex_checker": {"path": str(checker), "version": "0.1.1", "sha256": hashlib.sha256(checker.read_bytes()).hexdigest()},
        "migration_holder": "test-steward",
    }), encoding="utf-8")


def env_clean() -> dict[str, str]:
    env = dict(os.environ)
    for key in ("ATLAS_FLEET_POLICY", "ATLAS_RAW_ADMISSION_CMD", "ATLAS_ADMISSION_ALLOWED_SIGNERS", "ATLAS_JDEX_CHECKER", "TMPDIR"):
        env.pop(key, None)
    env["XDG_CONFIG_HOME"] = env.get("ATLAS_TEST_XDG") or tempfile.mkdtemp(prefix="atlas-xdg-")
    if not env.get("ATLAS_TEST_XDG"):
        atexit.register(shutil.rmtree, env["XDG_CONFIG_HOME"])
        configure_checker(Path(env["XDG_CONFIG_HOME"]))
    env["GIT_AUTHOR_NAME"] = env["GIT_COMMITTER_NAME"] = "Test Steward"
    env["GIT_AUTHOR_EMAIL"] = env["GIT_COMMITTER_EMAIL"] = "steward@example.invalid"
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_TERMINAL_PROMPT"] = "0"
    return env


ENV = env_clean()
os.environ.update({k: v for k, v in ENV.items() if k.startswith("GIT_") or k == "XDG_CONFIG_HOME"})
for _k in ("ATLAS_FLEET_POLICY", "ATLAS_RAW_ADMISSION_CMD", "ATLAS_ADMISSION_ALLOWED_SIGNERS", "ATLAS_JDEX_CHECKER"):
    os.environ.pop(_k, None)


def synthetic_host():
    return patch("atlas_cli.core.receipts.FLEET_HOST_SHA256", TEST_HOST_SHA256)


def atlas(*args: str, cwd: Path | None = None, env: dict[str, str] | None = None, check: int | None = None,
          fleet_host: bool = False) -> subprocess.CompletedProcess[str]:
    command = [sys.executable, str(ATLAS)]
    if not fleet_host:
        # Substitute the fixture pin in the test process only, never via a CLI switch or environment override.
        command = [sys.executable, "-c", (
            f"import sys; sys.path.insert(0, {str(SCRIPTS)!r}); "
            f"from atlas_cli.core import receipts; receipts.FLEET_HOST_SHA256 = {TEST_HOST_SHA256!r}; "
            "from atlas_cli.cli import main; main()"
        )]
    proc = subprocess.run(
        [*command, *args],
        capture_output=True,
        text=True,
        cwd=str(cwd) if cwd else None,
        env={**ENV, **(env or {})},
        timeout=300,
    )
    if check is not None and proc.returncode != check:
        raise AssertionError(f"atlas {' '.join(args)} exited {proc.returncode} (want {check})\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}")
    return proc


def atlas_json(*args: str, **kw: Any) -> tuple[int, dict[str, Any]]:
    proc = atlas(*args, "--json", **kw)
    try:
        data = json.loads(proc.stdout)
    except json.JSONDecodeError as e:
        raise AssertionError(f"non-JSON output from atlas {' '.join(args)} (exit {proc.returncode}):\n{proc.stdout}\n{proc.stderr}") from e
    return proc.returncode, data


def git(root: Path, *args: str, check: bool = True) -> str:
    proc = subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True, env={**ENV, "GIT_LFS_SKIP_SMUDGE": "1"})
    if check and proc.returncode != 0:
        raise AssertionError(f"git {' '.join(args)} failed: {proc.stderr}")
    return proc.stdout.strip()


def write(root: Path, rel: str, text: str | bytes) -> Path:
    p = root / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(text, bytes):
        p.write_bytes(text)
    else:
        p.write_text(text, encoding="utf-8")
    return p


def page(title: str, extra_fm: str = "", body: str = MEMORY_BODY, type_: str = "memory") -> str:
    return f"---\ntype: {type_}\ntitle: {title}\ncreated: 2026-12-01\n{extra_fm}---\n\n# {title}\n\n{body}"


def contract(root: Path) -> dict[str, Any]:
    return json.loads((root / "CONTRACT.json").read_text(encoding="utf-8"))


def set_contract(root: Path, data: dict[str, Any]) -> None:
    (root / "CONTRACT.json").write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def make_store(
    base: Path,
    name: str = "store",
    *,
    atlas_id: str = STORE_ID,
    raw: bool = False,
    jdex: dict[str, Any] | None = None,
    capabilities: bool = True,
    commit: bool = True,
    schema_version: str = "1.0",
) -> Path:
    root = base / name
    atlas("init", "--root", str(root), "--schema-version", schema_version, check=0)
    c = contract(root)
    c["atlas_id"] = atlas_id
    if capabilities or raw or jdex:
        c["atlas_release"] = "0.14.0"
        caps: dict[str, Any] = {}
        if raw:
            caps["raw"] = {"enabled": True, "security_domain": DOMAIN, "activated_at": "2026-12-01"}
        if jdex is not None:
            caps["jdex"] = jdex
        c["capabilities"] = caps
    set_contract(root, c)
    if raw:
        write(root, ".gitattributes", RAW_ATTRS)
    write(root, ".gitignore", ".atlas/indexes/\n.atlas/policy/\n.atlas-upgrade.lock\n")
    write(root, "notes/index.md", "# Notes\n\n- [Alpha](alpha.md)\n")
    write(root, "notes/alpha.md", page("Alpha"))
    git(root, "init", "-q", "-b", "atlas")
    if commit:
        commit_all(root, "seed")
    return root


def commit_all(root: Path, msg: str) -> str:
    git(root, "add", "-A")
    git(root, "commit", "-q", "--allow-empty", "-m", msg)
    return git(root, "rev-parse", "HEAD")


def migration_origin(root: Path) -> Path:
    remote = root.with_name(root.name + ".git")
    git(root, "init", "-q", "--bare", str(remote))
    git(root, "remote", "add", "origin", str(remote))
    git(root, "push", "-q", "origin", "refs/heads/atlas")
    return remote


def tree(root: Path) -> str:
    return git(root, "rev-parse", "HEAD^{tree}")


def status(root: Path) -> str:
    return git(root, "status", "--porcelain")


def sha256(data: bytes) -> str:
    return "sha256:" + hashlib.sha256(data).hexdigest()


def lfs_store_object(root: Path, data: bytes) -> str:
    oid = hashlib.sha256(data).hexdigest()
    git_dir = Path(git(root, "rev-parse", "--absolute-git-dir"))
    p = git_dir / "lfs" / "objects" / oid[:2] / oid[2:4] / oid
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_bytes(data)
    return oid


def lfs_pointer(data: bytes) -> bytes:
    return f"version https://git-lfs.github.com/spec/v1\noid sha256:{hashlib.sha256(data).hexdigest()}\nsize {len(data)}\n".encode()


def ulid_like(n: int) -> str:
    alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
    s = ""
    for _ in range(26):
        s = alphabet[n % 32] + s
        n //= 32
    return ("01J" + s)[:26]


def synthetic_capture(
    root: Path,
    folder: str,
    slug: str,
    body: bytes,
    *,
    receipt_id: str | None = None,
    representation: str = "verbatim",
    payload: bytes | None = None,
    extraction: bytes | None = None,
    sensitivity: str = "internal",
    store_key: str = STORE_ID,
    extra_receipt: dict[str, Any] | None = None,
    hydrate: bool = True,
) -> dict[str, str]:
    """Write a well-formed envelope (+ optional payloads) and an UNSIGNED-but-shaped receipt.

    Compile checks receipt bindings and shape; signature verification is the
    admission gate's job (exercised by the ws2 cross-verification test).
    """
    receipt_id = receipt_id or ulid_like(abs(hash((folder, slug))) % (32**20))
    if representation == "verbatim":
        content = body
    elif representation == "extracted":
        assert payload is not None
        content = payload
    else:
        assert payload is not None
        content = payload
    content_hash = sha256(content)
    name = f"2026-12-01-{slug}-{content_hash[7:15]}.raw.md"
    env_rel = f"{folder}/{name}"
    fm: list[str] = [
        "type: raw",
        f"title: Synthetic capture {slug}",
        "origin: user",
        f"sensitivity: {sensitivity}",
        "captured_at: '2026-12-01T09:00:00Z'",
        f"representation: {representation}",
        f"content_hash: {content_hash}",
        f"content_bytes: {len(content)}",
        "redaction: none",
        "admission:",
        f"  receipt_id: {receipt_id}",
        f"  security_domain: {DOMAIN}",
        "  policy_version: '2026.2'",
    ]
    payloads = []
    rels = {"envelope": env_rel}
    if payload is not None:
        pname = f"2026-12-01-{slug}-{content_hash[7:15]}.raw.blob"
        fm.append(f"payload: {pname}")
        write(root, f"{folder}/{pname}", lfs_pointer(payload))
        if hydrate:
            lfs_store_object(root, payload)
        payloads.append({"path": pname, "role": "original", "lfs_oid": hashlib.sha256(payload).hexdigest(), "byte_size": len(payload)})
        rels["payload"] = f"{folder}/{pname}"
    receipt_extraction = None
    if representation in ("extracted", "none") and extraction is not None:
        ehash = sha256(extraction)
        fm.append("extraction:")
        fm.append(f"  content_hash: {ehash}")
        fm.append("  tool: synthetic-extractor/1")
        receipt_extraction = {"content_hash": ehash, "byte_size": len(extraction), "method": "synthetic-extractor", "version": "1"}
        if representation == "none":
            ename = f"2026-12-01-{slug}-{content_hash[7:15]}.extracted.raw.blob"
            fm.append(f"  payload: {ename}")
            write(root, f"{folder}/{ename}", lfs_pointer(extraction))
            if hydrate:
                lfs_store_object(root, extraction)
            payloads.append({"path": ename, "role": "extraction", "lfs_oid": hashlib.sha256(extraction).hexdigest(), "byte_size": len(extraction)})
            rels["extraction"] = f"{folder}/{ename}"
    inline = body if representation == "verbatim" else (extraction if representation == "extracted" else b"")
    write(root, env_rel, b"---\n" + ("\n".join(fm) + "\n").encode() + b"---\n" + (inline or b""))
    receipt: dict[str, Any] = {
        "receipt_version": 1,
        "receipt_id": receipt_id,
        "store_key": store_key,
        "security_domain": DOMAIN,
        "artifact_path": env_rel,
        "content_hash": content_hash,
        "byte_size": len(content),
        "sensitivity": sensitivity,
        "representation": representation,
        "verdict": "approved",
        "policy_version": "2026.2",
        "scanner_id": "synthetic-admission/0.0.0",
        "ruleset_hash": "sha256:" + "a" * 64,
        "issued_at": "2026-12-01T09:00:00Z",
        "signer": {"key_fingerprint": "SHA256:" + "A" * 43, "algorithm": "ssh-ed25519", "namespace": "atlas-admission-receipt-v1"},
        "signature": {"mode": "embedded", "value": "-----BEGIN SSH SIGNATURE-----\nU1NIU0lH\n-----END SSH SIGNATURE-----\n"},
    }
    if payloads:
        receipt["payloads"] = payloads
    if receipt_extraction:
        receipt["extraction"] = receipt_extraction
    receipt.update(extra_receipt or {})
    rrel = f".atlas/receipts/2026/{receipt_id}.receipt.json"
    write(root, rrel, json.dumps(receipt, indent=2) + "\n")
    rels["receipt"] = rrel
    rels["content_hash"] = content_hash
    return rels


def derived_page(root: Path, rel: str, target: str, target_hash: str, selector: dict[str, Any] | None = None, title: str = "Derived") -> None:
    import yaml

    edge: dict[str, Any] = {"path": target, "kind": "derived_from", "target_hash": target_hash}
    if selector:
        edge["selector"] = selector
    fm = yaml.safe_dump({"relates_to": [edge]}, sort_keys=False)
    write(root, rel, page(title, fm))


def admission_src() -> Path | None:
    p = Path(os.environ.get("ATLAS_WS2_ADMISSION", "/home/box/atlas-raw-primitive/ws2-admission"))
    return p / "src" if (p / "src" / "atlas_raw_admission").is_dir() else None


def locked_contracts_dir() -> Path | None:
    p = Path(os.environ.get("ATLAS_WS1_CONTRACTS", "/home/box/atlas-raw-primitive/ws1-contracts"))
    return p if (p / "CONTRACT.json").is_file() else None


class TmpCase(unittest.TestCase):
    """unittest base with a per-test temp dir (``self.tmp``); works under pytest and plain python."""

    fleet_host = False

    def setUp(self) -> None:
        if not self.fleet_host:
            pin = synthetic_host()
            pin.start()
            self.addCleanup(pin.stop)
        self._td = tempfile.mkdtemp(prefix="atlas-v015-")
        self.tmp = Path(self._td)

    def tearDown(self) -> None:
        shutil.rmtree(self._td, ignore_errors=True)


@contextmanager
def chdir(path: Path):
    old = os.getcwd()
    os.chdir(path)
    try:
        yield
    finally:
        os.chdir(old)


REGISTRY_REL = "00 System/00.00 JDex/jdex.md"


def registry_text(store_key: str = STORE_ID, closed: bool = True, extra_ids: str = "") -> str:
    beta = '          - id: "10.12"\n            name: Beta\n' + ('            status: closed\n            closed: "2026-11-30"\n' if closed else "")
    return (
        "---\ntype: document\ntitle: JDex\ncreated: 2026-12-01\n---\n\n# JDex\n\nSynthetic registry for deterministic tests of the JDex capability.\n\n## Index\n\n```yaml\n"
        f"jdex: 1\nstore: {store_key}\ninbox_stale_days: 7\nsystems:\n"
        "  - name: Store\n    categories:\n"
        '      - ac: "00"\n        name: System\n        ids:\n          - id: "00.00"\n            name: JDex\n'
        '      - ac: "10"\n        name: Projects\n        zeros: [".01", ".09"]\n        ids:\n'
        '          - id: "10.11"\n            name: Alpha\n' + beta + extra_ids + "```\n"
    )


def jdex_tree(root: Path, closed: bool = True) -> None:
    """A JDex-compliant tree: registry, one open ID, one (closed) ID, inbox and archive zeros."""
    write(root, REGISTRY_REL, registry_text(closed=closed))
    write(root, "00 System/index.md", "# System\n")
    write(root, "00 System/00.00 JDex/index.md", "# JDex\n\n- [Registry](jdex.md)\n")
    write(root, "10 Projects/index.md", "# Projects\n")
    write(root, "10 Projects/10.11 Alpha/index.md", "# Alpha\n\n- [Plan](plan.md)\n")
    write(root, "10 Projects/10.11 Alpha/plan.md", page("Alpha plan"))
    write(root, "10 Projects/10.12 Beta/index.md", "# Beta\n\n- [Old](old.md)\n")
    write(root, "10 Projects/10.12 Beta/old.md", page("Beta old", body="CLOSEDSENTINEL appears only in closed content of this synthetic store.\n"))
    write(root, "10 Projects/10.01 Inbox/.keep", "")
    write(root, "10 Projects/10.09 Archive/2026/index.md", "# Archive 2026\n\n- [Gone](10.11 retired.md)\n")
    write(root, "10 Projects/10.09 Archive/2026/10.11 retired.md", page("Retired", body="ARCHIVESENTINEL appears only in archived content of this synthetic store.\n"))
    write(root, "10 Projects/10.09 Archive/index.md", "# Archive\n")


JDEX_CAP = {"enabled": True, "profile": "0.1.1", "registry": REGISTRY_REL, "redirects": ".atlas/redirects.yaml"}


FAKE_TGREP = r'''#!{python}
"""Adversarial fake tgrep: indexes nothing, searches EVERY file (raw included)."""
import json, os, re, sys
args = sys.argv[1:]
if args and args[0] == "index":
    sys.exit(0)
if args and args[0] == "search":
    i = args.index("--")
    pattern, store = args[i + 1], args[i + 2]
    rx = re.compile(pattern, re.I)
    for d, dirs, files in os.walk(store):
        dirs[:] = [x for x in dirs if x != ".git"]
        for f in files:
            p = os.path.join(d, f)
            try:
                text = open(p, encoding="utf-8", errors="replace").read()
            except OSError:
                continue
            for line in text.splitlines():
                if rx.search(line):
                    print(json.dumps({{"type": "match", "data": {{"path": {{"text": p}}, "lines": {{"text": line}}}}}}))
    sys.exit(0)
sys.exit(2)
'''


def fake_tgrep_dir(base: Path) -> Path:
    d = base / "fakebin"
    d.mkdir(parents=True, exist_ok=True)
    p = d / "tgrep"
    p.write_text(FAKE_TGREP.format(python=sys.executable), encoding="utf-8")
    p.chmod(0o755)
    return d

"""Coordinate the protected baseline and writer lock across checkouts."""

from __future__ import annotations

import datetime as dt
import json
import re
import secrets
from pathlib import Path

from . import gitcmd
from .deployment import deployment

LOCK = "refs/atlas-lock/migration"
ATLAS = "refs/heads/atlas"


def remote_oid(root: Path, ref: str) -> str | None:
    rows = gitcmd.out(root, "ls-remote", "--refs", "origin", ref)
    return next((row.split("\t")[0] for row in rows.splitlines() if row.endswith("\t" + ref)), None)


def confirm_coverage(root: Path, key: str, base: str) -> None:
    # A local object cache does not establish coordinated off-host LFS coverage.
    pointers = gitcmd.git(root, "grep", "-lz", "-F", "-e", "version https://git-lfs.github.com/spec/v1",
                          base, "--", check=False)
    if pointers.returncode == 1:
        return
    if pointers.returncode:
        raise gitcmd.GitError("cannot inventory baseline LFS pointers")
    for name in pointers.stdout.decode("utf-8", "surrogateescape").split("\0"):
        if not name or int(gitcmd.out(root, "cat-file", "-s", name)) > 1024:
            continue
        if not gitcmd.git(root, "cat-file", "blob", name).stdout.startswith(b"version https://git-lfs.github.com/spec/v1"):
            continue
        coverage = deployment(root).get("lfs_backups")
        if not isinstance(coverage, dict) or coverage.get(key) != base:
            raise gitcmd.GitError("LFS backup coverage is not confirmed for this store and baseline revision")
        return


def acquire(root: Path, mid: str) -> None:
    holder = deployment(root).get("migration_holder")
    if not isinstance(holder, str) or not re.fullmatch("[a-z0-9][a-z0-9-]*", holder):
        raise gitcmd.GitError("deployment must identify the authenticated migration_holder")
    expires = dt.datetime.now(dt.timezone.utc) + dt.timedelta(hours=24)
    blob = json.dumps({"holder": holder, "expires_at": expires.isoformat(timespec="seconds"),
                       "reason": f"jdex {mid} {secrets.token_hex(16)}"}).encode()
    oid = gitcmd.git(root, "hash-object", "-w", "--stdin", input_bytes=blob).stdout.decode().strip()
    local = f"refs/atlas-client-lock/{mid}"
    gitcmd.git(root, "update-ref", local, oid, "")
    try:
        # A remote blob cannot be fast-forwarded; a concurrent creator loses.
        gitcmd.git(root, "push", "-q", "origin", f"{oid}:{LOCK}")
    except gitcmd.GitError:
        gitcmd.git(root, "update-ref", "-d", local, oid)
        raise


def owned_lock(root: Path, mid: str) -> str:
    oid = gitcmd.out(root, "rev-parse", "--verify", f"refs/atlas-client-lock/{mid}")
    if remote_oid(root, LOCK) != oid:
        raise gitcmd.GitError("migration lock lost or held by another checkout")
    return oid


def release(root: Path, mid: str) -> None:
    oid = owned_lock(root, mid)
    # Compare-and-delete only our own control blob, never a branch or tag.
    gitcmd.git(root, "push", "-q", f"--force-with-lease={LOCK}:{oid}", "origin", f":{LOCK}")
    gitcmd.git(root, "update-ref", "-d", f"refs/atlas-client-lock/{mid}", oid)


def check_cutover(root: Path, mid: str, base: str) -> None:
    oid = owned_lock(root, mid)
    expiry = json.loads(gitcmd.out(root, "cat-file", "blob", oid))["expires_at"]
    if dt.datetime.fromisoformat(expiry) <= dt.datetime.now(dt.timezone.utc):
        raise gitcmd.GitError("migration lock expired; discard and re-plan")
    if remote_oid(root, f"refs/tags/atlas-migration/pre-jdex-{mid}") != base:
        raise gitcmd.GitError("remote protected migration baseline is missing or changed")
    if remote_oid(root, ATLAS) != base:
        raise gitcmd.GitError("remote atlas tip is not the planned baseline")


def secure_baseline(root: Path, mid: str, base: str, local_only: bool) -> None:
    tag = f"refs/tags/atlas-migration/pre-jdex-{mid}"
    existing = gitcmd.out(root, "rev-parse", "-q", "--verify", tag, check=False)
    if not existing:
        gitcmd.git(root, "update-ref", tag, base, "")
    elif existing != base:
        raise gitcmd.GitError("local baseline tag does not match the planned revision")
    if not local_only:
        if remote_oid(root, ATLAS) != base:
            raise gitcmd.GitError("remote atlas tip is not the planned baseline")
        gitcmd.git(root, "push", "-q", "origin", f"{tag}:{tag}")
        check_cutover(root, mid, base)

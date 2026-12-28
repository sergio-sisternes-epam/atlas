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


def _holder(root: Path) -> str:
    holder = deployment(root).get("migration_holder")
    if not isinstance(holder, str) or not re.fullmatch("[a-z0-9][a-z0-9-]*", holder):
        raise gitcmd.GitError("deployment must identify the authenticated migration_holder")
    return holder


def _check_blob(root: Path, oid: str, mid: str, digest: str) -> dt.datetime:
    blob = json.loads(gitcmd.out(root, "cat-file", "blob", oid))
    if (not isinstance(blob, dict) or blob.get("holder") != _holder(root)
            or not re.fullmatch(re.escape(f"jdex {mid} {digest} ") + "[0-9a-f]{32}", str(blob.get("reason")))
            or not isinstance(blob.get("expires_at"), str)):
        raise gitcmd.GitError("migration lock is not owned by this holder and plan")
    expiry = dt.datetime.fromisoformat(blob["expires_at"])
    if expiry.tzinfo is None:
        raise gitcmd.GitError("invalid migration lock expiry")
    return expiry


def acquire(root: Path, mid: str, digest: str) -> None:
    local = f"refs/atlas-client-lock/{mid}"
    existing = gitcmd.out(root, "rev-parse", "-q", "--verify", local, check=False)
    remote = remote_oid(root, LOCK)
    if remote and remote != existing:
        raise gitcmd.GitError("migration lock held by another checkout")
    if existing:
        expiry = _check_blob(root, existing, mid, digest)
        if expiry > dt.datetime.now(dt.timezone.utc):
            if not remote:
                # Interrupted after writing the local ref, before the server accepted it.
                gitcmd.git(root, "push", "-q", "origin", f"{existing}:{LOCK}")
            return
        if remote:
            release(root, mid, digest)
        else:
            gitcmd.git(root, "update-ref", "-d", local, existing)
    expires = dt.datetime.now(dt.timezone.utc) + dt.timedelta(hours=24)
    blob = json.dumps({"holder": _holder(root), "expires_at": expires.isoformat(timespec="seconds"),
                       "reason": f"jdex {mid} {digest} {secrets.token_hex(16)}"}).encode()
    oid = gitcmd.git(root, "hash-object", "-w", "--stdin", input_bytes=blob).stdout.decode().strip()
    gitcmd.git(root, "update-ref", local, oid, "")
    # Keep local ownership proof if the server accepted a push but its reply was lost.
    gitcmd.git(root, "push", "-q", "origin", f"{oid}:{LOCK}")


def owned_lock(root: Path, mid: str, digest: str, *, require_live: bool = False) -> str:
    oid = gitcmd.out(root, "rev-parse", "--verify", f"refs/atlas-client-lock/{mid}")
    expiry = _check_blob(root, oid, mid, digest)
    if remote_oid(root, LOCK) != oid:
        raise gitcmd.GitError("migration lock lost or held by another checkout")
    if require_live and expiry <= dt.datetime.now(dt.timezone.utc):
        raise gitcmd.GitError("migration lock expired; discard and re-plan")
    return oid


def release(root: Path, mid: str, digest: str) -> None:
    oid = owned_lock(root, mid, digest)
    # Compare-and-delete only our own control blob, never a branch or tag.
    gitcmd.git(root, "push", "-q", f"--force-with-lease={LOCK}:{oid}", "origin", f":{LOCK}")
    gitcmd.git(root, "update-ref", "-d", f"refs/atlas-client-lock/{mid}", oid)


def check_cutover(root: Path, mid: str, base: str, digest: str, *, publication: str | None = None) -> None:
    owned_lock(root, mid, digest, require_live=publication is None)
    tag = f"refs/tags/atlas-migration/pre-jdex-{mid}"
    if gitcmd.out(root, "rev-parse", "--verify", tag) != base or remote_oid(root, tag) != base:
        raise gitcmd.GitError("protected migration baseline is missing or changed")
    if remote_oid(root, ATLAS) != (publication or base):
        raise gitcmd.GitError("unexpected remote atlas tip; publication uncertain, migration lock retained")


def secure_baseline(root: Path, mid: str, base: str, local_only: bool, digest: str) -> None:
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
        check_cutover(root, mid, base, digest)

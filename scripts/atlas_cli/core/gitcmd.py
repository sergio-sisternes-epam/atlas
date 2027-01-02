"""Small local Git plumbing helpers (no network) for raw, mv and jdex tooling."""

from __future__ import annotations

import os
import subprocess
from pathlib import Path


class GitError(RuntimeError):
    pass


# Replace refs (--no-replace-objects) are not the only history rewrite: grafts
# (.git/info/grafts, inherited GIT_GRAFT_FILE) change parents too.
NO_GRAFTS = {"GIT_GRAFT_FILE": os.devnull}


def _env(extra: dict[str, str] | None = None) -> dict[str, str]:
    env = dict(os.environ)
    env.update(extra or {})
    # Never let an LFS smudge download anything during plumbing reads.
    env["GIT_LFS_SKIP_SMUDGE"] = "1"
    env.setdefault("GIT_TERMINAL_PROMPT", "0")
    return env


def git(
    root: Path,
    *args: str,
    check: bool = True,
    input_bytes: bytes | None = None,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[bytes]:
    try:
        proc = subprocess.run(
            ["git", "-C", str(root), *args],
            capture_output=True,
            input=input_bytes,
            env=_env(env),
            timeout=120,
        )
    except (OSError, subprocess.TimeoutExpired) as e:
        raise GitError(f"git {' '.join(args[:2])} failed: {e}") from e
    if check and proc.returncode != 0:
        raise GitError(
            f"git {' '.join(args)} exited {proc.returncode}: "
            f"{proc.stderr.decode('utf-8', 'replace').strip()[:300]}"
        )
    return proc


def out(root: Path, *args: str, check: bool = True, env: dict[str, str] | None = None) -> str:
    return git(root, *args, check=check, env=env).stdout.decode("utf-8", "surrogateescape").strip()


def is_repo(root: Path) -> bool:
    try:
        proc = git(root, "rev-parse", "--show-toplevel", check=False)
    except GitError:
        return False
    if proc.returncode != 0:
        return False
    top = Path(proc.stdout.decode().strip())
    try:
        return top.resolve() == Path(root).resolve()
    except OSError:
        return False


def head_commit(root: Path) -> str | None:
    if not is_repo(root):
        return None
    proc = git(root, "rev-parse", "--verify", "-q", "HEAD", check=False)
    return proc.stdout.decode().strip() or None if proc.returncode == 0 else None


def head_tree(root: Path) -> str | None:
    if not is_repo(root):
        return None
    proc = git(root, "rev-parse", "--verify", "-q", "HEAD^{tree}", check=False)
    return proc.stdout.decode().strip() or None if proc.returncode == 0 else None


def git_dir(root: Path) -> Path | None:
    if not is_repo(root):
        return None
    raw = out(root, "rev-parse", "--git-common-dir")
    p = Path(raw)
    return (Path(root) / p).resolve() if not p.is_absolute() else p


def lfs_object_path(root: Path, oid: str) -> Path | None:
    gd = git_dir(root)
    if gd is None or len(oid) != 64:
        return None
    return gd / "lfs" / "objects" / oid[:2] / oid[2:4] / oid


def tracked_files(root: Path) -> list[str]:
    if not is_repo(root):
        return []
    raw = git(root, "ls-files", "-z").stdout.decode("utf-8", "surrogateescape")
    return [p for p in raw.split("\0") if p]


def blob_oid_head(root: Path, rel_path: str) -> str | None:
    proc = git(root, "rev-parse", "-q", "--verify", f"HEAD:{rel_path}", check=False)
    return proc.stdout.decode().strip() or None if proc.returncode == 0 else None


def hash_object(path: Path) -> str:
    """Git blob oid of the file bytes (no filters applied)."""
    import hashlib

    data = Path(path).read_bytes()
    h = hashlib.sha1()
    h.update(f"blob {len(data)}\0".encode())
    h.update(data)
    return h.hexdigest()


def dirty_paths(root: Path) -> list[str]:
    raw = git(root, "status", "--porcelain=v1", "-z", "--untracked-files=all").stdout.decode("utf-8", "surrogateescape")
    items = [p for p in raw.split("\0") if p]
    paths: list[str] = []
    i = 0
    while i < len(items):
        item = items[i]
        code, path = item[:2], item[3:]
        paths.append(path)
        i += 1
        if any(flag in code for flag in "RC") and i < len(items):
            paths.append(items[i])
            i += 1
    return paths


def check_attr(root: Path, paths: list[str], attrs: tuple[str, ...] = ("filter", "text")) -> dict[str, dict[str, str]]:
    """``git check-attr -z`` results: {path: {attr: value}} (unspecified/unset/set/<value>)."""
    if not paths:
        return {}
    proc = git(root, "check-attr", "-z", *attrs, "--", *paths)
    parts = proc.stdout.decode("utf-8", "surrogateescape").split("\0")
    result: dict[str, dict[str, str]] = {}
    for i in range(0, len(parts) - 2, 3):
        path, attr, value = parts[i], parts[i + 1], parts[i + 2]
        result.setdefault(path, {})[attr] = value
    return result

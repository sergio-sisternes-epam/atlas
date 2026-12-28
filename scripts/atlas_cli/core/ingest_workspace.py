"""Private admission checkpoints and atomic local checkout publication."""

from __future__ import annotations

import ctypes
import json
import os
import shutil
import stat
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

from . import gitcmd
from .capabilities import finding
from .paths import INGEST_WORKSPACE_PREFIX, has_contract_file, store_raw_captures
from .schema_upgrade import LOCK_NAME


def workspace_for(root: Path, request: str) -> Path:
    if any(has_contract_file(parent) for parent in root.parents):
        raise ValueError("cannot stage ingest inside another store")
    workspace = root.parent / (INGEST_WORKSPACE_PREFIX + request)
    if os.path.lexists(workspace):
        st = workspace.lstat()
        owner = workspace / "request"
        if (not stat.S_ISDIR(st.st_mode) or st.st_uid != os.geteuid() or stat.S_IMODE(st.st_mode) != 0o700
                or owner.is_symlink() or not owner.is_file() or owner.read_text() != request):
            raise ValueError("unsafe ingest workspace")
    else:
        new = Path(tempfile.mkdtemp(prefix=INGEST_WORKSPACE_PREFIX, dir=root.parent))
        (new / "request").write_text(request, encoding="ascii")
        new.rename(workspace)
    return workspace


def checkpoint(workspace: Path, store: str, envelope: str, phase: str) -> None:
    staged = finding("RAW-STAGED", "info", envelope, "verified capture pending local publication", store, blocking=False)
    with tempfile.NamedTemporaryFile("w", dir=workspace, delete=False, encoding="utf-8") as output:
        json.dump({"phase": phase, "findings": [staged]}, output)
        output.flush()
        os.fsync(output.fileno())
    os.replace(output.name, workspace / "manifest.json")


def snapshot(root: Path) -> dict[Path, tuple[int, int, int, int]]:
    """Detect edits, including untracked files and Git refs, during validation."""
    def failed(error: OSError) -> None:
        raise error

    state = {}
    for folder, dirs, files in os.walk(root, onerror=failed):
        for name in dirs + files:
            path = Path(folder) / name
            if path == root / LOCK_NAME:
                continue
            st = path.lstat()
            state[path] = st.st_ino, st.st_mode, st.st_size, st.st_ctime_ns
    return state


def checkout(root: Path, workspace: Path) -> Path:
    if (gitcmd.git_dir(root) != root / ".git" or (root / ".git").is_symlink()
            or (root / ".git/worktrees").exists()):
        raise ValueError("atomic ingest requires a self-contained Git checkout")
    candidate = Path(tempfile.mkdtemp(prefix="candidate-", dir=workspace))
    links: dict[tuple[int, int], Path] = {}
    captures = store_raw_captures(root)

    def copy(src: str, dst: str) -> None:
        path = Path(src)
        st = path.lstat()
        key = st.st_dev, st.st_ino
        # A detached checkout or its index can lose the raw identity of this inode.
        if stat.S_ISREG(st.st_mode) and path.suffix == ".md" and not path.name.endswith(".raw.md") and captures.aliased_by(st):
            raise ValueError("atomic ingest cannot publish a Markdown hard link to raw evidence; remove the alias before retrying")
        if path == root / LOCK_NAME:
            # Keep the writer lease on the same inode across the exchange.
            os.link(src, dst)
        elif st.st_nlink > 1 and key in links:
            os.link(links[key], dst)
        else:
            shutil.copy2(src, dst)
            if st.st_nlink > 1:
                links[key] = Path(dst)

    shutil.copytree(root, candidate, symlinks=True, dirs_exist_ok=True, copy_function=copy)
    if gitcmd.git_dir(candidate) != candidate / ".git":
        raise ValueError("private ingest checkout is not isolated")
    return candidate


@contextmanager
def index_checkout(candidate: Path, workspace: Path) -> Iterator[Path]:
    """Check out only the proposed tree while retaining Git history and LFS objects."""
    tree = gitcmd.out(candidate, "write-tree")
    with tempfile.TemporaryDirectory(prefix="index-", dir=workspace) as directory:
        root = Path(directory)
        (root / ".git").write_text(f"gitdir: {candidate / '.git'}\n", encoding="utf-8")
        gitcmd.git(root, "restore", "--worktree", f"--source={tree}", "--ignore-skip-worktree-bits",
                   "--no-recurse-submodules", "--", ".")
        yield root


def exchange(root: Path, candidate: Path) -> None:
    """One filesystem operation or fail closed; never fall back to a file loop."""
    libc = ctypes.CDLL(None, use_errno=True)
    if not hasattr(libc, "renameat2"):
        raise OSError("atomic directory exchange unavailable on this platform")
    at_fdcwd, rename_exchange = -100, 2
    if libc.renameat2(at_fdcwd, os.fsencode(root), at_fdcwd, os.fsencode(candidate), rename_exchange):
        error = ctypes.get_errno()
        raise OSError(error, f"atomic ingest exchange failed: {os.strerror(error)}")

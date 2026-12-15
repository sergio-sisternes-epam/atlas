"""Keep derived indexes out of git via the repository's local exclude file.

Primary guard: ``/.atlas/indexes/`` in the project root's repository
(:func:`ensure_indexes_ignored`). Legacy guard: ``.atlas-index/`` in the
store's repository (:func:`ensure_index_ignored`), kept for 0.14.x while the
deprecated in-store location is still read. Only ``info/exclude`` is ever
edited; committed ``.gitignore`` files are never touched.
"""

from __future__ import annotations

import errno
import os
import re
import shutil
import stat
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import Any

INDEX_DIR = ".atlas-index"
MESH_LOCK_CODE = "atlas_mesh_lock_ignore_failed"
INDEXES_DIR = ".atlas/indexes"
_GLOB_SPECIAL = re.compile(r"([*?\[\]\\])")

IGNORED_ADDED = "ignored_added"
ALREADY_IGNORED = "already_ignored"
NOT_GIT = "not_git"
NOT_A_STORE = "not_a_store"
FAILED = "failed"


@dataclass(frozen=True)
class GuardResult:
    """Outcome of an ignore guard: ``status`` is one of the module constants.

    ``failed`` is never treated as already ignored: callers surface
    :meth:`item` as a warning and carry on (the command's exit code is unchanged).
    """

    status: str
    code: str
    pattern: str
    path: str | None = None
    line: str | None = None
    reason: str | None = None
    note: str = ""

    def item(self) -> dict[str, Any] | None:
        """Info item when a line was added, warning item on failure, else ``None``."""
        if self.status == IGNORED_ADDED:
            return {
                "id": self.code.replace("_ignore_failed", "_ignored"),
                "path": self.path,
                "msg": f"added '{self.line}' to git info/exclude so {self.note} untracked",
                "line": self.line,
            }
        if self.status == FAILED and self.code == MESH_LOCK_CODE:
            return {
                "code": self.code,
                "level": "warning",
                "message": (
                    f"could not add atlas-mesh.json.lock* and temp-file rules to {self.path or 'info/exclude'}: "
                    f"{self.reason}; add them to .gitignore or info/exclude yourself"
                ),
            }
        if self.status == FAILED:
            target = self.path or "info/exclude"
            message = (
                f"could not add {self.line or self.pattern} to {target}: {self.reason}; "
                "add it to .gitignore or info/exclude yourself to keep derived indexes out of commits"
            )
            return {
                "code": self.code,
                "id": self.code,
                "level": "warning",
                "path": target,
                "reason": self.reason,
                "message": message,
                "msg": message,
            }
        return None


def is_warning(item: dict[str, Any] | None) -> bool:
    return bool(item) and item.get("level") == "warning"


def _run_git(cwd: Path, *args: str) -> subprocess.CompletedProcess[str] | None:
    try:
        return subprocess.run(
            ["git", *args],
            cwd=str(cwd),
            capture_output=True,
            text=True,
            timeout=15,
        )
    except (OSError, subprocess.SubprocessError):
        return None


def _git(store: Path, *args: str) -> str | None:
    proc = _run_git(store, *args)
    if proc is None or proc.returncode != 0:
        return None
    return proc.stdout.strip()


def _git_error(proc: subprocess.CompletedProcess[str] | None, what: str) -> str:
    if proc is None:
        return f"{what} could not run"
    detail = (proc.stderr or proc.stdout or "").strip().splitlines()
    return f"{what} failed (exit {proc.returncode}{': ' + detail[-1] if detail else ''})"


def _os_reason(e: OSError) -> str:
    return e.strerror or str(e)


def _normalise(line: str) -> str:
    text = line.strip()
    if text.startswith("**/"):
        text = text[3:]
    return text.rstrip("/")


def _covered(lines: list[str], rel_posix: str) -> bool:
    """True when an existing exclude line already ignores the store's index dir."""
    target = f"{rel_posix}/{INDEX_DIR}" if rel_posix else INDEX_DIR
    for raw in lines:
        line = raw.strip()
        if not line or line.startswith("#") or line.startswith("!"):
            continue
        norm = _normalise(line)
        if norm == INDEX_DIR:
            return True
        if norm.lstrip("/") == target:
            return True
    return False


def _covers_indexes(lines: list[str], rel_posix: str) -> bool:
    """True when an existing exclude line already ignores ``<rel>/.atlas/indexes/``."""
    names = (".atlas", INDEXES_DIR)
    targets = {f"{rel_posix}/{n}" if rel_posix else n for n in names}
    for raw in lines:
        line = raw.strip()
        if not line or line.startswith("#") or line.startswith("!"):
            continue
        anywhere = line.startswith("**/")
        norm = _normalise(line)
        bare = norm.lstrip("/")
        if (anywhere or "/" not in norm) and bare in names:
            return True
        if bare in targets:
            return True
    return False


def _check_ignored(cwd: Path, probe: Path) -> int | None:
    """``git check-ignore -q`` exit code for ``probe`` (0 ignored, 1 not, other error); argv only."""
    proc = _run_git(cwd, "check-ignore", "-q", "--", str(probe))
    return None if proc is None else proc.returncode


def _guard(
    anchor: Path,
    *,
    subdir: str,
    code: str,
    note: str,
    covered: Any,
) -> GuardResult:
    pattern = f"/{subdir}/"

    def failed(reason: str, path: Path | None = None, line: str | None = None) -> GuardResult:
        return GuardResult(FAILED, code, pattern, str(path) if path else None, line, reason, note)

    if shutil.which("git") is None or not anchor.is_dir():
        return GuardResult(NOT_GIT, code, pattern, note=note)
    if _git(anchor, "rev-parse", "--is-inside-work-tree") != "true":
        return GuardResult(NOT_GIT, code, pattern, note=note)
    top_proc = _run_git(anchor, "rev-parse", "--show-toplevel")
    if top_proc is None or top_proc.returncode != 0 or not top_proc.stdout.strip():
        return failed(_git_error(top_proc, "git rev-parse --show-toplevel"))
    path_proc = _run_git(anchor, "rev-parse", "--git-path", "info/exclude")
    if path_proc is None or path_proc.returncode != 0 or not path_proc.stdout.strip():
        return failed(_git_error(path_proc, "git rev-parse --git-path info/exclude"))
    try:
        rel_path = anchor.resolve().relative_to(Path(top_proc.stdout.strip()).resolve())
    except ValueError:
        return failed("the directory is outside the git work tree reported by git")
    rel_posix = rel_path.as_posix()
    if rel_posix == ".":
        rel_posix = ""
    exclude = Path(path_proc.stdout.strip())
    if not exclude.is_absolute():
        exclude = (anchor / exclude).resolve()
    escaped = _GLOB_SPECIAL.sub(r"\\\1", rel_posix)
    line = f"/{escaped}/{subdir}/" if escaped else pattern
    existing = ""
    try:
        if exclude.exists() or exclude.is_symlink():
            existing = exclude.read_text(encoding="utf-8", errors="replace")
    except OSError as e:
        return failed(f"cannot read it ({_os_reason(e)})", exclude, line)
    if covered(existing.splitlines(), rel_posix):
        return GuardResult(ALREADY_IGNORED, code, pattern, str(exclude), line, note=note)
    prefix = "" if not existing or existing.endswith("\n") else "\n"
    try:
        exclude.parent.mkdir(parents=True, exist_ok=True)
        with exclude.open("a", encoding="utf-8") as fh:
            fh.write(f"{prefix}{line}\n")
    except OSError as e:
        # Unwritable exclude: fine only when git already ignores the directory another way.
        if _check_ignored(anchor, anchor / subdir / ".atlas-probe") == 0:
            return GuardResult(ALREADY_IGNORED, code, pattern, str(exclude), line, note=note)
        return failed(f"cannot write it ({_os_reason(e)})", exclude, line)
    return GuardResult(IGNORED_ADDED, code, pattern, str(exclude), line, note=note)


def guard_index(store: Path) -> GuardResult:
    """Legacy guard: ``.atlas-index/`` in the store's repository. Never raises."""
    try:
        return _guard(
            store,
            subdir=INDEX_DIR,
            code="atlas_index_ignore_failed",
            note="the recall index stays",
            covered=_covered,
        )
    except Exception as e:  # noqa: BLE001 - a guard never fails the command
        return GuardResult(FAILED, "atlas_index_ignore_failed", f"/{INDEX_DIR}/", reason=str(e) or type(e).__name__)


def guard_indexes(store: Path) -> GuardResult:
    """Primary guard: ``/.atlas/indexes/`` (anchored at the work-tree top) in ``info/exclude``.

    Uses the repository that contains the store's index project root (see
    core/index_location.py); a project root outside git is ``not_git`` and a
    directory that is not a store is ``not_a_store``. Never raises.
    """
    try:
        from .index_location import NotAStoreError, resolve

        try:
            project = resolve(store).project_root
        except NotAStoreError:
            # Not a store: it has no indexes to guard (and no atlas id).
            return GuardResult(NOT_A_STORE, "atlas_indexes_ignore_failed", f"/{INDEXES_DIR}/")
        return _guard(
            project,
            subdir=INDEXES_DIR,
            code="atlas_indexes_ignore_failed",
            note="derived indexes stay",
            covered=_covers_indexes,
        )
    except Exception as e:  # noqa: BLE001 - a guard never fails the command
        return GuardResult(FAILED, "atlas_indexes_ignore_failed", f"/{INDEXES_DIR}/", reason=str(e) or type(e).__name__)


MESH_PATTERNS = ("atlas-mesh.json.lock*", ".atlas-mesh.json.*.tmp")
PRUNE_LOCK_NAME = ".atlas-ref-prune.lock"
PRUNE_LOCK_CODE = "atlas_ref_prune_lock_ignore_failed"


def _require_nofollow() -> int:
    flag = getattr(os, "O_NOFOLLOW", 0)
    if not flag:
        raise OSError(errno.ENOTSUP, "refusing to update info/exclude without O_NOFOLLOW")
    return flag


def _require_nonblock() -> int:
    flag = getattr(os, "O_NONBLOCK", 0)
    if not flag:
        raise OSError(errno.ENOTSUP, "refusing to update info/exclude without O_NONBLOCK")
    return flag


def _directory_flag() -> int:
    flag = getattr(os, "O_DIRECTORY", 0)
    if not flag:
        raise OSError(errno.ENOTSUP, "refusing to update info/exclude without O_DIRECTORY")
    return flag


def _git_leaf(store: Path, raw: str | None) -> str | None:
    """Path git printed, without resolving symlinks. Relative paths stay under the store."""
    if not raw:
        return None
    if os.path.isabs(raw):
        return raw
    return os.path.join(str(store), raw)


def _open_exclude_dir(store: Path) -> tuple[int, str]:
    """Open the ``info`` directory that holds ``info/exclude``.

    A linked worktree keeps that file in the common git dir, not under
    ``--absolute-git-dir``. Accept only a git-reported path that is
    ``info/exclude`` in the absolute git dir or the absolute common dir.
    """
    nofollow = _require_nofollow()
    directory = _directory_flag()
    git_dir_rel = _git(store, "rev-parse", "--git-dir")
    git_dir = _git(store, "rev-parse", "--absolute-git-dir")
    if not git_dir_rel or not git_dir or not os.path.isabs(git_dir):
        raise OSError(errno.EINVAL, "git rev-parse failed")
    git_dir_leaf = _git_leaf(store, git_dir_rel)
    if git_dir_leaf and os.path.islink(git_dir_leaf):
        raise OSError(errno.ELOOP, "refusing to follow symlink git dir")
    common_rel = _git(store, "--git-dir", git_dir, "rev-parse", "--git-common-dir")
    common_leaf = _git_leaf(store, common_rel)
    if common_leaf and os.path.islink(common_leaf):
        raise OSError(errno.ELOOP, "refusing to follow symlink git dir")
    common_dir = _git(
        store,
        "--git-dir",
        git_dir,
        "rev-parse",
        "--path-format=absolute",
        "--git-common-dir",
    )
    exclude_raw = _git(store, "--git-dir", git_dir, "rev-parse", "--git-path", "info/exclude")
    allowed = [os.path.normpath(os.path.join(git_dir, "info", "exclude"))]
    if common_dir and os.path.isabs(common_dir):
        allowed.append(os.path.normpath(os.path.join(common_dir, "info", "exclude")))
    exclude_norm = os.path.normpath(exclude_raw) if exclude_raw else ""
    if exclude_norm not in allowed:
        raise OSError(errno.EINVAL, "refusing info/exclude outside the git directory")
    opened = os.path.dirname(os.path.dirname(exclude_norm))
    if os.path.basename(exclude_norm) != "exclude" or os.path.basename(os.path.dirname(exclude_norm)) != "info":
        raise OSError(errno.EINVAL, "refusing info/exclude outside the git directory")
    if os.path.islink(opened):
        raise OSError(errno.ELOOP, "refusing to follow symlink git dir")
    try:
        gitfd = os.open(opened, os.O_RDONLY | directory | nofollow)
    except OSError as e:
        if e.errno == errno.ELOOP:
            raise OSError(errno.ELOOP, "refusing to follow symlink git dir") from e
        raise
    try:
        try:
            infofd = os.open("info", os.O_RDONLY | directory | nofollow, dir_fd=gitfd)
        except FileNotFoundError:
            os.mkdir("info", dir_fd=gitfd)
            infofd = os.open("info", os.O_RDONLY | directory | nofollow, dir_fd=gitfd)
        except OSError as e:
            if e.errno == errno.ELOOP:
                raise OSError(errno.ELOOP, "refusing to follow symlink info") from e
            raise
    finally:
        os.close(gitfd)
    return infofd, "exclude"


def _read_regular_exclude(dirfd: int, name: str) -> str:
    """Read ``info/exclude`` through a directory fd. A symlink is not followed."""
    nofollow = _require_nofollow()
    try:
        fd = os.open(name, os.O_RDONLY | nofollow | _require_nonblock(), dir_fd=dirfd)
    except FileNotFoundError:
        try:
            info = os.lstat(name, dir_fd=dirfd)
        except FileNotFoundError:
            return ""
        if stat.S_ISLNK(info.st_mode):
            raise OSError(errno.ELOOP, "refusing to follow symlink info/exclude")
        raise
    except OSError as e:
        if e.errno == errno.ELOOP:
            raise OSError(errno.ELOOP, "refusing to follow symlink info/exclude") from e
        raise
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise OSError(errno.EINVAL, "refusing non-regular info/exclude")
        chunks: list[bytes] = []
        while True:
            data = os.read(fd, 65536)
            if not data:
                break
            chunks.append(data)
        return b"".join(chunks).decode("utf-8", errors="replace")
    finally:
        os.close(fd)


def _write_all(fd: int, payload: bytes) -> None:
    """Write every byte. A zero-length result is a failure, not success."""
    view = memoryview(payload)
    while len(view):
        written = os.write(fd, view)
        if written <= 0:
            raise OSError(errno.EIO, "short write to info/exclude")
        view = view[written:]


def _append_regular_exclude(dirfd: int, name: str, text: str) -> None:
    """Append through a directory fd. A symlink is not followed or created through."""
    nofollow = _require_nofollow()
    flags = os.O_WRONLY | os.O_APPEND | nofollow | _require_nonblock()
    try:
        fd = os.open(name, flags, dir_fd=dirfd)
    except FileNotFoundError:
        fd = os.open(name, flags | os.O_CREAT, 0o644, dir_fd=dirfd)
    except OSError as e:
        if e.errno == errno.ELOOP:
            raise OSError(errno.ELOOP, "refusing to follow symlink info/exclude") from e
        raise
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise OSError(errno.EINVAL, "refusing non-regular info/exclude")
        _write_all(fd, text.encode("utf-8"))
    finally:
        os.close(fd)


def ensure_mesh_lock_ignored(project: Path) -> GuardResult:
    """Append the mesh write lock and temp-file patterns to ``info/exclude``.

    ``atlas-mesh.json.lock`` (and its ``.takeover`` / ``.stale-*`` siblings)
    and ``.atlas-mesh.json.*.tmp`` are short-lived, but a crash can leave
    one behind; this keeps them out of commits. Anchored at the project
    directory. Never raises; callers surface ``failed`` as the
    ``atlas_mesh_lock_ignore_failed`` warning (:meth:`GuardResult.item`).
    """
    code = MESH_LOCK_CODE
    pattern = "/" + MESH_PATTERNS[0]
    exclude: Path | None = None
    try:
        if shutil.which("git") is None or not project.is_dir():
            return GuardResult(NOT_GIT, code, pattern)
        if _git(project, "rev-parse", "--is-inside-work-tree") != "true":
            return GuardResult(NOT_GIT, code, pattern)
        top = _git(project, "rev-parse", "--show-toplevel")
        exclude_raw = _git(project, "rev-parse", "--git-path", "info/exclude")
        if not top or not exclude_raw:
            return GuardResult(FAILED, code, pattern, reason="git rev-parse failed")
        rel_posix = project.resolve().relative_to(Path(top).resolve()).as_posix()
        rel_posix = "" if rel_posix == "." else rel_posix
        exclude = Path(exclude_raw)
        if not exclude.is_absolute():
            exclude = (project / exclude).resolve()
        escaped = _GLOB_SPECIAL.sub(r"\\\1", rel_posix)
        prefix_dir = f"/{escaped}/" if escaped else "/"
        wanted = [prefix_dir + name for name in MESH_PATTERNS]
        existing = exclude.read_text(encoding="utf-8", errors="replace") if exclude.exists() else ""
        have = {line.strip() for line in existing.splitlines()}
        missing = [line for line in wanted if line not in have]
        if not missing:
            return GuardResult(ALREADY_IGNORED, code, pattern, str(exclude))
        exclude.parent.mkdir(parents=True, exist_ok=True)
        lead = "" if not existing or existing.endswith("\n") else "\n"
        with exclude.open("a", encoding="utf-8") as fh:
            fh.write(lead + "".join(f"{line}\n" for line in missing))
        return GuardResult(IGNORED_ADDED, code, pattern, str(exclude), missing[0])
    except OSError as e:
        return GuardResult(FAILED, code, pattern, str(exclude) if exclude else None, reason=_os_reason(e))
    except Exception as e:  # noqa: BLE001 - a guard never fails the command
        return GuardResult(FAILED, code, pattern, str(exclude) if exclude else None, reason=str(e) or type(e).__name__)


def ensure_prune_lock_ignored(store: Path) -> GuardResult:
    """Append the exact prune lock path to ``info/exclude``. Never raises.

    The lock stays in the store so cooperating prunes share one inode. A
    store that is itself a worktree must not be able to commit that file.
    """
    code = PRUNE_LOCK_CODE
    pattern = "/" + PRUNE_LOCK_NAME
    exclude: Path | None = None
    try:
        if shutil.which("git") is None or not store.is_dir():
            return GuardResult(NOT_GIT, code, pattern)
        if _git(store, "rev-parse", "--is-inside-work-tree") != "true":
            return GuardResult(NOT_GIT, code, pattern)
        top = _git(store, "rev-parse", "--show-toplevel")
        exclude_raw = _git(store, "rev-parse", "--git-path", "info/exclude")
        if not top or not exclude_raw:
            return GuardResult(FAILED, code, pattern, reason="git rev-parse failed")
        rel_posix = store.resolve().relative_to(Path(top).resolve()).as_posix()
        rel_posix = "" if rel_posix == "." else rel_posix
        exclude = Path(exclude_raw)
        if not exclude.is_absolute():
            exclude = store / exclude
        escaped = _GLOB_SPECIAL.sub(r"\\\1", rel_posix)
        prefix = f"/{escaped}/" if escaped else "/"
        line = prefix + PRUNE_LOCK_NAME
        # Ignore rules do not apply to a path already in the index.
        if _git(store, "ls-files", "--error-unmatch", "--", PRUNE_LOCK_NAME) is not None:
            return GuardResult(
                FAILED,
                code,
                pattern,
                str(exclude),
                reason="prune lock is already tracked",
            )
        dirfd, name = _open_exclude_dir(store)
        try:
            existing = _read_regular_exclude(dirfd, name)
            have = {item.strip() for item in existing.splitlines()}
            if line in have:
                return GuardResult(ALREADY_IGNORED, code, pattern, str(exclude), line)
            lead = "" if not existing or existing.endswith("\n") else "\n"
            _append_regular_exclude(dirfd, name, f"{lead}{line}\n")
        finally:
            os.close(dirfd)
        return GuardResult(IGNORED_ADDED, code, pattern, str(exclude), line, note="the prune lock stays")
    except OSError as e:
        return GuardResult(FAILED, code, pattern, str(exclude) if exclude else None, reason=_os_reason(e))
    except Exception as e:  # noqa: BLE001 - a guard never fails the command
        return GuardResult(FAILED, code, pattern, str(exclude) if exclude else None, reason=str(e) or type(e).__name__)


def ensure_index_ignored(store: Path) -> dict[str, Any] | None:
    """Append ``.atlas-index/`` to ``info/exclude`` when needed.

    Returns an info item when a line was added, a warning item
    (``atlas_index_ignore_failed``) when the guard failed, else ``None``.
    """
    return guard_index(store).item()


def ensure_indexes_ignored(store: Path) -> dict[str, Any] | None:
    """Append ``/.atlas/indexes/`` to ``info/exclude`` when needed.

    Returns an info item when a line was added, a warning item
    (``atlas_indexes_ignore_failed``) when the guard failed, else ``None``.
    """
    return guard_indexes(store).item()


def indexes_ignore_status(store: Path | None, project: Path | None = None) -> dict[str, Any]:
    """Read-only: is ``.atlas/indexes/`` actually ignored? ``status`` ok | missing | failed | n/a.

    Asks git itself (``git check-ignore -q`` on a path under the project's
    ``.atlas/indexes/``), so ``.gitignore`` and global excludes count too.
    """
    if project is None:
        try:
            from .index_location import resolve

            project = resolve(store).project_root
        except Exception as e:  # noqa: BLE001 - status is advisory
            return {"status": FAILED, "reason": str(e) or type(e).__name__}
    if shutil.which("git") is None or not project.is_dir():
        return {"status": "n/a", "reason": "not in a git work tree"}
    if _git(project, "rev-parse", "--is-inside-work-tree") != "true":
        return {"status": "n/a", "reason": "not in a git work tree"}
    probe = project / INDEXES_DIR / ".atlas-probe"
    proc = _run_git(project, "check-ignore", "-q", "--", str(probe))
    if proc is not None and proc.returncode == 0:
        return {"status": "ok", "reason": None}
    if proc is not None and proc.returncode == 1:
        return {"status": "missing", "reason": f"{INDEXES_DIR}/ is not ignored by .gitignore or info/exclude"}
    return {"status": FAILED, "reason": _git_error(proc, "git check-ignore")}

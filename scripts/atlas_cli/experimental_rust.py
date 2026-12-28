"""Experimental engine selector: run the native ``atlas-rs`` binary instead of, or beside, Python.

Python stays the default CLI. The launchers (``scripts/atlas.py`` and
``python3 -m atlas_cli``) import this module only when ``ATLAS_CLI_ENGINE`` or
``ATLAS_EXPERIMENTAL_RUST`` is set, so the default path costs one environment
lookup.

Engines:

``python`` (default)
    :func:`dispatch` returns ``None`` and the caller runs the Click CLI.
``rust`` (also ``ATLAS_EXPERIMENTAL_RUST=1|true|rust``)
    Resolve the binary (``ATLAS_RUST_BIN``, ``rust/target/release/atlas-rs``,
    ``rust/target/debug/atlas-rs``, the versioned user cache, or a matching
    ``atlas-rs`` on ``PATH``) and hand the
    process over to it: argv, stdin, stdout, stderr and the exit code are
    forwarded unchanged. No binary: a message on stderr and exit 2.
``parallel`` (also ``ATLAS_EXPERIMENTAL_RUST=parallel``)
    Run the Python CLI and the binary concurrently. Python's stdout, stderr
    and exit code are the result. One JSON parity report goes to stderr as a
    single ``atlas-parity: {...}`` line, or is appended to
    ``ATLAS_PARALLEL_DIFF_LOG`` (JSON Lines) when that is set, leaving stderr
    exactly Python's. Its ``argv`` masks the user information, query and
    fragment of URLs and of the ``--source-uri`` value (:func:`redact_argv`).
    Click-version-specific usage-error punctuation is normalised in the
    comparison, but not in the forwarded output.

Parallel mode never lets both engines mutate the same tree. The command line is
parsed with the Python CLI's own Click definitions (``resilient_parsing``) and
classified:

* read-only commands run both engines on the same tree, unless git may run
  there: they still start git (``mv --dry-run`` and ``jdex archive
  --dry-run`` check for a dirty tree, ``validate --dry-run``, ``evidence
  verify`` and ``jdex verify|check|compliance`` read status and history),
  and git runs a repository's ``core.fsmonitor`` hook and ``clean`` or
  ``process`` filters from the tree it works in. A read-only command whose
  store (``--root``, or ``--cwd``) lies in a git work tree or an
  ``atlas-mesh.json`` project, or that runs with a git location variable
  such as ``GIT_DIR``, therefore gets the same isolation as a mutating
  command (below), so those programs run only for Python; when that store
  is not isolatable, Python runs alone and the report says
  ``"rust": "skipped (read-only command may run git, store not isolatable)"``;
* mutating commands run Rust against a temporary copy of the isolation root
  (the outermost of the target store, its ``atlas-mesh.json`` project and its
  git work tree), which keeps the tree's hard-link groups (each inode is
  copied once and its other names are linked to that private copy, so a
  page hard-linked to a raw payload stays a ``raw_alias``), with
  ``--root``/``--cwd`` rewritten into the copy (``--root ~/store`` and
  ``--root ~user/store`` expanded as Python expands them), absolute
  in-store paths (``mount --target``, ``migrate --into``, and the contract's
  ``structure.staging_dir`` that ``migrate`` without ``--into`` and
  ``promote`` act on, rewritten in the copied contract for the run and
  restored before the comparison) and ``ATLAS_INDEX_ROOT`` rebased into it,
  a copied git directory's absolute ``commondir`` (where git keeps refs,
  objects and configuration) pointing inside it rewritten into the copy,
  git discovery stopped at it, git hooks (``.git/hooks`` and any
  ``core.hooksPath``), ``core.fsmonitor`` and commit signing
  (``commit.gpgSign``) disabled for the Rust run (and ``core.fsmonitor`` and
  ``log.showSignature`` for the launcher's own snapshot git commands), and
  output directories (``--out``, ``--staging``) and the fleet-policy
  freshness state redirected; the resulting file trees are compared as well
  as the outputs (a hook that changes what Python commits therefore shows up
  as a divergence, while a Rust commit id that differs from Python's only by
  Python's signature reads as Python's);
* commands with effects outside any copyable tree (remote pushes, the user's
  credential configuration, including ``auth status``, external admission
  services), ``jdex compliance --fleet`` (it runs git in every store checkout
  under ``--checkouts``, which isolation never copies, so a repository's
  signature verifier or filters would run for both engines) or whose
  isolation cannot be established (for example a symbolic
  link, a repository-local git variable such as ``GIT_DIR``, a copied
  repository's ``core.worktree`` or ``commondir``, a hard-linked file outside
  git directories with a link outside the copied tree, an
  ``ATLAS_INDEX_ROOT``, a ``--into`` or a ``structure.staging_dir`` that
  leads out of the copy, or a git content filter driver with a ``clean``,
  ``smudge`` or ``process`` command in any configuration git reads for the
  copy, Git LFS included: it is a program that git would run from the copy,
  and switching it off would change what Rust stages; a custom submodule
  update command (``submodule.<name>.update=!...``), for the same reason:
  ``git submodule update`` (``mount``) would run it from the copy too; a
  custom SSH command (``GIT_SSH_COMMAND``, ``GIT_SSH`` or
  ``core.sshCommand``), for the same reason: git's SSH transport (``mount``,
  ``evidence show --fetch``, a partial clone's lazy fetch) would run it from
  the copy too; a custom Git proxy command (a non-empty
  ``GIT_PROXY_COMMAND``, or any ``core.gitProxy`` entry other than
  ``none``), for the same reason: git's ``git://`` transport would run it
  from the copy too; or
  ``log.showSignature``, for the same reason: ``git log`` and
  ``git show`` would run the signature verifier from the copy and print its
  output; or a tree to copy (the isolation root, an output directory) that
  holds or lies in the root of an excluded (``mesh_member: false``) or
  invalid row of an ``atlas-mesh.json`` at or above the target, or of one
  met in the tree before the walk enters it, or that has a symbolic link
  whose resolution would enter such a root: mesh scope never stats, opens
  or lists anything in such a root, and the size check, copy and snapshots
  would) run Python only and report
  ``"rust": "skipped (mutating command, store not isolatable)"``. Git
  repositories in a copied output directory (an existing ``--out`` or
  ``--staging``) get the same repository checks: the comparison's snapshots
  run ``git status`` and ``git log`` in each of them. The snapshots also run
  them in the live store and the live output directories, where git reads
  configuration the copy never sees (``includeIf "gitdir:..."`` matches the
  live path only), so before the first snapshot each live repository is
  checked as the snapshot's git reads it: a filter driver with a non-empty
  command, a custom SSH command or a custom Git proxy command there skips
  Rust the same way. A repository either run created is checked right before
  the post-run snapshots; when one fails, no tree is snapshotted, the report's
  ``status`` is ``"error"`` and ``fs_diff.skipped`` says why.
"""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Iterator, Mapping, Sequence

from . import __version__
from .rust_binary import BINARY_NAME, cache_dir, native_binary_name

ENGINE_ENV = "ATLAS_CLI_ENGINE"
EXPERIMENTAL_ENV = "ATLAS_EXPERIMENTAL_RUST"
BIN_ENV = "ATLAS_RUST_BIN"
DIFF_LOG_ENV = "ATLAS_PARALLEL_DIFF_LOG"
SELECTOR_ENVS = (ENGINE_ENV, EXPERIMENTAL_ENV)

REPO_ROOT = Path(__file__).resolve().parents[2]
REPORT_PREFIX = "atlas-parity: "
REPORT_VERSION = 1
BUILD_HINT = "cargo build --manifest-path rust/Cargo.toml --release"
INSTALL_HINT = f"python3 scripts/install_rust_binary.py --version {__version__}"

SKIPPED_NOT_ISOLATABLE = "skipped (mutating command, store not isolatable)"
SKIPPED_GIT_NOT_ISOLATABLE = "skipped (read-only command may run git, store not isolatable)"
GIT_ISOLATION_REASON = "git may run the repository's fsmonitor or filters"
MESH_LISTING = "atlas-mesh.json"

# Copy budget for isolating a mutating command (files and bytes, .git included).
MAX_COPY_FILES = 20000
MAX_COPY_BYTES = 512 * 1024 * 1024
MAX_REPORTED_PATHS = 50
MAX_NORMALISED_FILE_BYTES = 8 * 1024 * 1024


class EngineSelectionError(ValueError):
    """An engine variable holds a value this launcher does not understand."""


class BinaryVersionError(ValueError):
    """The PATH binary did not report this package's version."""


# ---------------------------------------------------------------------------
# Engine selection and binary resolution
# ---------------------------------------------------------------------------


def selected_engine(environ: Mapping[str, str] | None = None) -> str:
    """Return ``python``, ``rust`` or ``parallel``. ``ATLAS_CLI_ENGINE`` wins when set."""
    env = os.environ if environ is None else environ
    engine = env.get(ENGINE_ENV, "").strip().lower()
    if engine:
        if engine in ("python", "rust", "parallel"):
            return engine
        raise EngineSelectionError(
            f"{ENGINE_ENV}={env.get(ENGINE_ENV)!r} is not one of python, rust, parallel"
        )
    flag = env.get(EXPERIMENTAL_ENV, "").strip().lower()
    if flag in ("", "0", "false", "no", "off", "python"):
        return "python"
    if flag in ("1", "true", "yes", "on", "rust"):
        return "rust"
    if flag == "parallel":
        return "parallel"
    raise EngineSelectionError(
        f"{EXPERIMENTAL_ENV}={env.get(EXPERIMENTAL_ENV)!r} is not one of 1, true, rust, parallel"
    )


def _is_executable(path: Path) -> bool:
    return path.is_file() and os.access(path, os.X_OK)


def _check_path_version(binary: Path, env: Mapping[str, str]) -> None:
    expected = f"atlas, version {__version__}"
    try:
        result = subprocess.run(
            [str(binary), "--version"], env=child_env(env), stdin=subprocess.DEVNULL,
            capture_output=True, encoding="utf-8", errors="replace", timeout=5,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        detail = f"could not run --version: {exc}"
    else:
        if result.returncode == 0 and result.stdout.strip() == expected:
            return
        detail = (f"--version exited {result.returncode}" if result.returncode else
                  f"--version reported {result.stdout.strip()[:200]!r}")
    raise BinaryVersionError(
        f"{binary} on PATH does not match Atlas package version {__version__} ({detail}).\n"
        f"Install the matching binary with `{INSTALL_HINT}` or set {BIN_ENV} to override the check."
    )


def resolve_binary(environ: Mapping[str, str] | None = None, repo: Path = REPO_ROOT) -> Path | None:
    """Resolve the override, local builds, versioned cache, then a version-checked PATH binary."""
    env = os.environ if environ is None else environ
    override = env.get(BIN_ENV, "").strip()
    if override:
        # Absolute: an isolated parallel run starts the binary from another working directory.
        binary = Path(os.path.abspath(Path(override).expanduser()))
        return binary if _is_executable(binary) else None
    exe = native_binary_name()
    target = repo / "rust" / "target"
    for candidate in (target / "release" / exe, target / "debug" / exe):
        if _is_executable(candidate):
            return candidate
    cached = cache_dir(__version__, env) / exe
    if _is_executable(cached):
        return cached
    found = shutil.which(exe, path=env.get("PATH", os.defpath))
    if found:
        binary = Path(found).absolute()
        _check_path_version(binary, env)
        return binary
    return None


def missing_binary_message(environ: Mapping[str, str] | None = None) -> str:
    env = os.environ if environ is None else environ
    override = env.get(BIN_ENV, "").strip()
    if override:
        head = f"atlas: {BIN_ENV}={override} is not an executable file"
    else:
        head = f"atlas: the native {BINARY_NAME} binary was not found"
    return (
        f"{head} (experimental engine selected via {ENGINE_ENV} / {EXPERIMENTAL_ENV}).\n"
        f"Install it with `{INSTALL_HINT}` or build from source with `{BUILD_HINT}`.\n"
        f"Point {BIN_ENV} at an installed binary, put a matching {BINARY_NAME} on PATH, "
        f"or unset {ENGINE_ENV} and {EXPERIMENTAL_ENV} to use the Python CLI."
    )


def child_env(environ: Mapping[str, str] | None = None) -> dict[str, str]:
    """Environment for engine children: the selector variables removed (no recursion)."""
    env = dict(os.environ if environ is None else environ)
    for key in SELECTOR_ENVS:
        env.pop(key, None)
    return env


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def dispatch(argv: Sequence[str], *, prog: str, python_cmd: Sequence[str], python_env: Mapping[str, str] | None = None) -> int | None:
    """Run the selected engine. ``None`` means "python": the caller runs the Click CLI itself.

    ``prog`` is the program name Click shows in usage text (``atlas.py`` or
    ``python -m atlas_cli``); the binary receives it as ``argv[0]`` so usage
    text reads the same. ``python_cmd`` re-runs the Python CLI as a child in
    parallel mode, with ``python_env`` merged into its environment.
    """
    try:
        engine = selected_engine()
        if engine == "python":
            return None
        binary = resolve_binary()
    except (EngineSelectionError, BinaryVersionError) as e:
        print(f"atlas: {e}", file=sys.stderr)
        return 2
    if engine == "rust":
        if binary is None:
            print(missing_binary_message(), file=sys.stderr)
            return 2
        return exec_rust(binary, argv, prog)
    return run_parallel(argv, binary=binary, prog=prog, python_cmd=python_cmd, python_env=python_env)


def exec_rust(binary: Path, argv: Sequence[str], prog: str) -> int:
    """Hand the process to the binary (POSIX ``execve``); elsewhere wait and forward the exit code."""
    args = [prog, *argv]
    env = child_env()
    sys.stdout.flush()
    sys.stderr.flush()
    if os.name == "posix":
        try:
            os.execve(str(binary), args, env)
        except OSError as e:
            print(f"atlas: cannot execute {binary}: {e}", file=sys.stderr)
            return 2
    try:
        return subprocess.run(args, executable=str(binary), env=env).returncode
    except OSError as e:
        print(f"atlas: cannot execute {binary}: {e}", file=sys.stderr)
        return 2


# ---------------------------------------------------------------------------
# Command classification (parallel mode)
# ---------------------------------------------------------------------------

READ_ONLY = "read-only"
MUTATING = "mutating"
NOT_ISOLATABLE = "not-isolatable"

# Commands whose directory option is ``--cwd`` (Click dest ``start``), not ``--root``.
_START_COMMANDS = frozenset({"mount", "resolve", "store init", "store rehost"})
# Directories written outside the store: redirected to a temporary directory for Rust.
_OUT_PARAMS: dict[str, tuple[str, ...]] = {
    "graph export": ("out",),
    "jdex migrate": ("out", "staging"),
}
# Paths that must stay inside the isolation root (rewritten when absolute).
_IN_TREE_PARAMS: dict[str, tuple[str, ...]] = {
    "mount": ("target",),
}
# Paths both engines join to the store root (``root / value``; an absolute value replaces it).
_ROOT_RELATIVE_PARAMS: dict[str, tuple[str, ...]] = {
    "migrate": ("into",),
}
# Commands that write (``migrate`` without ``--into``) or delete (``promote``) under the
# contract's ``structure.staging_dir``, which both engines also join to the store root.
_STAGING_COMMANDS = frozenset({"migrate", "promote"})
# Path options besides ``--root`` that the Python CLI expands ``~`` in (``Path(value).expanduser()``);
# ``--cwd``, ``--target``, ``--into`` and ``jdex migrate --out/--staging`` it takes literally.
_EXPANDED_PARAMS: dict[str, tuple[str, ...]] = {
    "graph export": ("out",),
}


def _target_dest(command: str) -> str:
    return "start" if command in _START_COMMANDS else "root"


def _param_path(command: str, dest: str, raw: str, cwd: Path) -> Path:
    """Absolute, unresolved path of a path option as the Python CLI reads it: ``--root`` expands ``~`` and ``~user``."""
    if dest == "root" or dest in _EXPANDED_PARAMS.get(command, ()):
        raw = os.path.expanduser(raw)
    return Path(os.path.abspath(cwd / raw))


def _mutation(command: str, p: Mapping[str, Any]) -> tuple[str, str]:
    """``(kind, reason)`` for a resolved command path and its parsed Click params."""
    if command in ("validate", "compile"):
        if p.get("dry_run"):
            return READ_ONLY, "--dry-run"
        return MUTATING, "writes mesh.json and publishes the recall index"
    if command in ("init", "migrate", "promote", "schema new", "schema install", "schema uninstall", "schema memory-rung"):
        return MUTATING, "writes the store"
    if command == "memory-migrate":
        if p.get("operation") == "apply":
            return MUTATING, "--operation apply rewrites the contract"
        return READ_ONLY, f"--operation {p.get('operation')}"
    if command == "schema upgrade":
        return (MUTATING, "--apply writes the contract") if p.get("apply_upgrade") else (READ_ONLY, "dry run")
    if command in ("recall activate", "recall disable", "recall index build", "index set", "index unset", "index build"):
        return MUTATING, "writes recall/index configuration or derived indexes"
    if command == "recall run":
        return MUTATING, "may build and publish the project-owned recall index"
    if command == "graph export":
        return MUTATING, "writes --out"
    if command == "graph neighbours" and p.get("driver") == "nanograph":
        return MUTATING, "--driver nanograph may build and publish the nanograph index"
    if command == "mv":
        return (READ_ONLY, "--dry-run") if p.get("dry_run") else (MUTATING, "moves pages and commits")
    if command == "jdex archive":
        return (READ_ONLY, "--dry-run") if p.get("dry_run") else (MUTATING, "archives pages and commits")
    if command == "jdex migrate":
        if p.get("apply_plan") or p.get("publish") or p.get("rollback"):
            return NOT_ISOLATABLE, "migration plans and receipts may reference the live store or push to origin"
        return MUTATING, "--dry-run writes the plan directory (--out)"
    if command == "evidence show":
        return (MUTATING, "--fetch downloads into .git/lfs") if p.get("fetch") else (READ_ONLY, "")
    if command == "ingest":
        if p.get("audit_log") or not p.get("bundle"):
            return NOT_ISOLATABLE, "the admission service keeps its own state outside the store"
        return MUTATING, "writes the envelope and commits"
    if command == "mount":
        return MUTATING, "registers a submodule and writes atlas-mesh.json"
    if command in ("store init", "store rehost"):
        return NOT_ISOLATABLE, "pushes to git remotes"
    if command == "auth":
        # ``status`` records the host like ``login``; only ``list`` reads alone.
        if p.get("action") == "list":
            return READ_ONLY, ""
        return NOT_ISOLATABLE, "writes the user's credential configuration"
    if command == "jdex compliance" and p.get("fleet"):
        # Isolation copies the --root/cwd tree only: Rust would run git (history, Inbox age) in the live
        # checkouts, so a repository's programs (signature verifier, filters) would run for both engines.
        return NOT_ISOLATABLE, "--fleet reads the store checkouts under --checkouts, which are never copied"
    return READ_ONLY, ""


@dataclass
class Invocation:
    """A command line resolved with the Python CLI's own Click tree."""

    command: str
    params: dict[str, Any]
    options: dict[str, list[str]]  # Click dest -> option strings (e.g. root -> ["--root"])
    kind: str
    reason: str


def parse_invocation(argv: Sequence[str]) -> Invocation:
    """Resolve the subcommand path and parameters without running anything."""
    import click

    from .cli import main

    params: dict[str, Any] = {}
    options: dict[str, list[str]] = {}
    path: list[str] = []
    cmd: click.Command = main
    ctx = main.make_context("atlas", list(argv), resilient_parsing=True)
    while True:
        for param in cmd.params:
            if isinstance(param, click.Option) and param.name:
                options[param.name] = [*param.opts, *param.secondary_opts]
        params.update({k: v for k, v in ctx.params.items()})
        if not isinstance(cmd, click.Group):
            break
        protected = getattr(ctx, "_protected_args", None)
        if protected is None:
            protected = getattr(ctx, "protected_args", [])
        rest = [*protected, *ctx.args]
        if not rest:
            break
        name, sub, rest = cmd.resolve_command(ctx, rest)
        if sub is None or name is None:
            break
        path.append(name)
        cmd = sub
        ctx = sub.make_context(name, list(rest), parent=ctx, resilient_parsing=True)
    command = " ".join(path)
    kind, reason = _mutation(command, params)
    return Invocation(command, params, options, kind, reason)


# ---------------------------------------------------------------------------
# Isolation
# ---------------------------------------------------------------------------


def _git_toplevel(path: Path) -> Path | None:
    try:
        proc = subprocess.run(
            ["git", "-C", str(path), "rev-parse", "--show-toplevel"],
            capture_output=True,
            text=True,
            env={**os.environ, "GIT_OPTIONAL_LOCKS": "0"},
            timeout=30,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if proc.returncode != 0 or not proc.stdout.strip():
        return None
    return Path(proc.stdout.strip()).resolve()


def isolation_root(target: Path) -> Path | None:
    """Outermost of: the target (or its nearest existing ancestor), its mesh project, their git work trees."""
    t = target
    while not t.exists():
        if t.parent == t:
            return None
        t = t.parent
    t = t.resolve()
    if not t.is_dir():
        t = t.parent
    candidates = [t]
    for d in (t, *t.parents):
        if (d / "atlas-mesh.json").is_file():
            candidates.append(d)
            break
    for c in list(candidates):
        top = _git_toplevel(c)
        if top is not None and (top == t or top in t.parents):
            candidates.append(top)
    root = min(candidates, key=lambda p: len(p.parts))
    home = Path.home().resolve()
    if root.parent == root or root == home or root in home.parents:
        return None
    return root


def read_only_runs_git(inv: Invocation, cwd: Path, env: Mapping[str, str]) -> bool:
    """Whether a read-only store command may start git where a repository configures programs.

    Read-only commands still run git: ``mv --dry-run`` and ``jdex archive
    --dry-run`` check for a dirty tree, ``validate``/``compile --dry-run``,
    ``evidence verify`` and ``jdex verify|check|compliance`` read status and
    history. Git starts a repository's ``core.fsmonitor`` hook and its
    ``clean``/``process`` filters from the tree it runs in, so on a shared
    tree both engines would run them. True for a store (``--root``/``--cwd``)
    in a git work tree or a mesh project (whose members may be repositories),
    or with a git location variable (``GIT_DIR``...) set; storeless commands
    (``id``, ``auth list``) never start git in a store.
    """
    dest = _target_dest(inv.command)
    if dest not in inv.options:
        return False
    if any(env.get(k) for k in _GIT_LOCATION_VARS):
        return True
    try:
        raw = inv.params.get(dest)
        t = _param_path(inv.command, dest, raw, cwd) if raw else cwd
        while not t.exists():
            if t.parent == t:
                return False
            t = t.parent
        t = t.resolve()
        if not t.is_dir():
            t = t.parent
        if any((d / MESH_LISTING).is_file() for d in (t, *t.parents)):
            return True
    except Exception:  # noqa: BLE001 - undecidable: isolate (or skip Rust) rather than share the tree
        return True
    return _git_toplevel(t) is not None


# ``(atlas id, status, root)`` of an excluded or invalid mesh row (:func:`_closed_mesh_roots`).
ClosedRoot = tuple[str, str, Path]


def _scan(root: Path) -> Iterator[tuple[Path, list[os.DirEntry[str]]]]:
    """Each directory under ``root`` with its entries, entered after the caller has seen them.

    Unlike :func:`os.walk`, it never stats through a symbolic link (not even
    to classify one); an unreadable directory is skipped, as there.
    """
    pending = [root]
    while pending:
        directory = pending.pop()
        try:
            with os.scandir(directory) as it:
                entries = list(it)
        except OSError:
            continue
        yield directory, entries
        pending += [Path(entry.path) for entry in entries if entry.is_dir(follow_symlinks=False)]


def _tree_size(root: Path, closed: list[ClosedRoot]) -> tuple[int, int] | None:
    """Entries and bytes under ``root`` (``None`` past the copy budget); the first walk of a tree to be copied.

    The walk never follows a symbolic link. A directory holding
    ``atlas-mesh.json`` is checked (:func:`_check_closed_mesh_roots`) before
    the walk enters it, adding its closed roots to ``closed``. Once the walk
    is done, if there are any, a link whose resolution would enter one is
    refused (:func:`_check_link`) before the copy and the snapshots follow it.
    """
    files = 0
    size = 0
    links: list[Path] = []
    for directory, entries in _scan(root):
        if any(entry.name == MESH_LISTING for entry in entries):
            _check_closed_mesh_roots(directory, (root,), closed)
        files += len(entries)
        for entry in entries:
            if entry.is_dir(follow_symlinks=False):
                continue
            if entry.is_symlink():
                links.append(Path(entry.path))
            try:
                size += entry.stat(follow_symlinks=False).st_size
            except OSError:
                pass
        if files > MAX_COPY_FILES or size > MAX_COPY_BYTES:
            return None
    for link in links if closed else ():
        _check_link(link, root, closed)
    return files, size


def _within(path: Path, root: Path) -> bool:
    return path == root or root in path.parents


def _closed_mesh_roots(directory: Path) -> list[tuple[str, str, Path]]:
    """``(atlas id, status, root)`` for each row of ``directory``'s ``atlas-mesh.json`` that mesh scope never reads.

    Those are the ``excluded`` (``mesh_member: false``) and ``invalid`` rows,
    classified by :func:`mesh_scope.members` as the Python run classifies
    them: from the listing, with ``lstat`` per in-project root component and
    nothing inside a root. Each root is given lexically and resolved
    (resolving reads only the root's own path components). No listing: none.
    A listing that is not a regular file or does not load raises
    :class:`NotIsolatable`: its closed roots are unknown.
    """
    from .core import mesh_scope, meshfile

    try:
        mode = os.lstat(directory / MESH_LISTING).st_mode
    except (FileNotFoundError, NotADirectoryError):
        return []
    except OSError as e:
        raise NotIsolatable(f"cannot read {MESH_LISTING} ({type(e).__name__}), so its closed mesh members are unknown") from e
    if not stat.S_ISREG(mode):
        raise NotIsolatable(f"{MESH_LISTING} is not a regular file, so its closed mesh members are unknown")
    try:
        mesh = mesh_scope.Mesh(directory, meshfile.load(directory, required=True))
        # Symlinked contract files are reported on stderr by the Python run, not by the launcher.
        with contextlib.redirect_stderr(io.StringIO()):
            members = mesh_scope.members(mesh)
    except (ValueError, OSError, RecursionError, KeyError, TypeError) as e:
        raise NotIsolatable(f"{MESH_LISTING} does not load ({type(e).__name__}), so its closed mesh members are unknown") from e
    closed = (mesh_scope.STATUS_EXCLUDED, mesh_scope.STATUS_INVALID)
    return [
        (m.atlas_id, m.status, root)
        for m in members
        if m.status in closed
        for root in dict.fromkeys((m.root, Path(os.path.realpath(m.root))))
    ]


def _check_closed_mesh_roots(directory: Path, trees: Sequence[Path], closed: list[ClosedRoot]) -> None:
    """Refuse when a closed root (:func:`_closed_mesh_roots`) of ``directory``'s listing holds, or lies in, one of ``trees``; collect the others in ``closed``."""
    for atlas_id, status, root in _closed_mesh_roots(directory):
        if any(_within(root, tree) or _within(tree, root) for tree in trees):
            raise NotIsolatable(f"{status} mesh member {atlas_id} is in the copied tree, and nothing in its root may be read")
        closed.append((atlas_id, status, root))


def _check_link(link: Path, tree: Path, closed: Sequence[ClosedRoot]) -> None:
    """Refuse a symbolic link whose resolution would enter a closed root, deciding without touching anything in one.

    Resolves as :func:`os.path.realpath` does, one component at a time
    (``lstat`` and ``readlink`` per component, ``..`` after the links before
    it), and stops before any component in a closed root. Past 40 links (a
    loop, or a chain the kernel would not follow either) it refuses too.
    """

    def entered(path: Path) -> ClosedRoot | None:
        return next((c for c in closed if _within(path, c[2])), None)

    name = link.relative_to(tree).as_posix()
    current = Path(os.path.realpath(link.parent))
    pending = [os.readlink(link)]
    hops = 0
    while pending:
        target = Path(pending.pop())
        parts = list(target.parts)
        if target.is_absolute():
            current = Path(parts.pop(0))
        for i, part in enumerate(parts):
            if part == "..":
                current = current.parent
                continue
            if part in ("", "."):
                continue
            step = current / part
            hit = entered(step)
            if hit is not None:
                raise NotIsolatable(f"symbolic link {name} leads into {hit[1]} mesh member {hit[0]}, and nothing in its root may be read")
            if os.path.islink(step):
                hops += 1
                if hops > 40:
                    raise NotIsolatable(f"symbolic link {name} does not resolve within 40 links, so it may lead into a closed mesh member")
                try:
                    hop = os.readlink(step)
                except OSError:
                    return  # gone since the walk; the copy keeps what is there
                if i + 1 < len(parts):
                    pending.append(os.path.join(*parts[i + 1:]))
                pending.append(hop)
                break
            current = step


def _check_mesh_privacy(tree: Path, start: Path) -> list[ClosedRoot]:
    """Refuse to copy ``tree`` when it holds, or lies in, the root of an excluded or invalid mesh row.

    Mesh scope never stats, opens or lists anything in such a root
    (``core/mesh_scope.py``), but the launcher's size check, copy and
    snapshots would. Before any of them, each ``atlas-mesh.json`` that
    discovery could read for ``start`` (in ``start`` and each ancestor,
    spelled as given and resolved) names its closed roots, outermost first,
    so a closed root around ``start`` refuses before any listing inside it is
    read. Returns the closed roots outside ``tree``, for :func:`_tree_size`,
    the first walk, which also checks listings inside ``tree`` before it
    enters their directories, and links that lead out of it.
    """
    closed: list[ClosedRoot] = []
    trees = list(dict.fromkeys((tree, Path(os.path.realpath(tree)))))
    spellings = (Path(os.path.abspath(start)), Path(os.path.realpath(start)))
    for directory in dict.fromkeys(d for s in spellings for d in reversed((s, *s.parents))):
        _check_closed_mesh_roots(directory, trees, closed)
    return closed


@dataclass
class Isolation:
    workdir: Path  # temporary parent; removed afterwards
    source: Path  # isolation root in the user's tree
    copy: Path  # its copy
    argv: list[str]  # Rust argv (paths rewritten)
    cwd: Path  # Rust working directory
    outs: dict[str, tuple[Path, Path]] = field(default_factory=dict)  # dest -> (python path, rust path)
    env: dict[str, str] | None = None  # Rust environment (git paths contained); None: unchanged
    rewritten: list[tuple[Path, bytes, bytes]] = field(default_factory=list)  # copied file, original, Rust-run bytes

    def replacements(self) -> list[tuple[str, str]]:
        """Rust-side -> user-side path strings, longest first."""
        pairs = [(str(self.copy), str(self.source))]
        pairs += [(str(r), str(p)) for p, r in self.outs.values()]
        return sorted(pairs, key=lambda kv: len(kv[0]), reverse=True)

    def restore_rewritten(self) -> None:
        """Put back the original bytes of copied files rewritten only for the Rust run, unless the run changed them."""
        for path, original, rewritten in self.rewritten:
            try:
                if path.read_bytes() == rewritten:
                    path.write_bytes(original)
            except OSError:
                pass


class NotIsolatable(Exception):
    pass


def _rebase(value: str, source: Path, copy: Path) -> Path | None:
    """An absolute path inside ``source`` (spelled lexically or through links), mapped into ``copy``."""
    for candidate in (Path(os.path.normpath(value)), Path(os.path.realpath(value))):
        if _within(candidate, source):
            return copy / candidate.relative_to(source)
    return None


# Inside a git directory: subdirectories that never hold another git directory.
_GIT_DIR_SKIP = frozenset({"objects", "refs", "logs", "lfs", "hooks", "info"})


def _scrubbed_git_env(env: Mapping[str, str] | None) -> dict[str, str]:
    base = os.environ if env is None else env
    return {k: v for k, v in base.items() if not k.startswith("GIT_DIR") and k not in _GIT_LOCATION_VARS} | {"GIT_OPTIONAL_LOCKS": "0"}


def _contain_commondir(gitdir: Path, source: Path, copy: Path) -> None:
    """Keep a copied git directory's ``commondir`` pointer inside the copy.

    Git keeps refs, objects and the repository configuration in the directory
    named by ``<gitdir>/commondir`` (trailing CR/LF stripped, relative to the
    git directory unless absolute), so an absolute pointer copied verbatim would
    let the Rust run commit into the live repository. An absolute value inside
    ``source`` is rewritten to its place in the copy (a fresh file, never
    written through a link); a value that still resolves outside the copy
    raises :class:`NotIsolatable`.
    """
    pointer = gitdir / "commondir"
    if not pointer.is_file():
        return
    label = gitdir.relative_to(copy).as_posix()
    raw = pointer.read_bytes()
    value = raw.rstrip(b"\r\n")
    text = os.fsdecode(value)
    common = gitdir / text
    if os.path.isabs(text):
        rebased = _rebase(text, source, copy)
        if rebased is None:
            raise NotIsolatable(f"commondir of {label} points outside the isolation root")
        pointer.unlink()
        pointer.write_bytes(os.fsencode(str(rebased)) + raw[len(value):])
        common = rebased
    if not _within(Path(os.path.realpath(common)), copy):
        raise NotIsolatable(f"commondir of {label} points outside the isolation root")


def _check_gitdirs(source: Path, copy: Path, env: Mapping[str, str] | None = None) -> list[Path]:
    """Every repository in the copy must keep its git directory, common directory and work tree inside the copy.

    A ``.git`` file (linked worktree, submodule) must point inside the copy.
    Each git directory (``.git`` and the ``modules/``/``worktrees/``
    directories in it, the directory a ``.git`` file names, and any other
    directory holding both ``HEAD`` and ``commondir``) has its ``commondir``
    pointer contained
    (:func:`_contain_commondir`) and is then asked for its effective
    ``core.worktree`` (on-disk, included and user-level configuration), which
    git resolves relative to that directory: a value leading out of the copy
    would let git-root discovery return, and the Rust run write, the live
    project. Returns the git directories.
    """
    gitdirs: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(copy):
        if ".git" in Path(dirpath).relative_to(copy).parts:
            if "HEAD" in filenames:
                gitdirs.append(Path(dirpath))
            dirnames[:] = [d for d in dirnames if d not in _GIT_DIR_SKIP]
            continue
        if "HEAD" in filenames and "commondir" in filenames:
            gitdirs.append(Path(dirpath))
        # Match snapshot_tree at the parent: os.walk lists a directory symlink
        # here but never descends into it to see HEAD.
        if ".git" in dirnames:
            gitdirs.append(Path(dirpath, ".git"))
        if ".git" not in filenames:
            continue
        # Git strips CR/LF only; spaces and non-UTF-8 bytes can be part of the path.
        line = Path(dirpath, ".git").read_bytes().rstrip(b"\r\n")
        if not line.startswith(b"gitdir: "):
            raise NotIsolatable("cannot read the copied .git file")
        target = os.fsdecode(line.removeprefix(b"gitdir: "))
        gitdir = Path(os.path.realpath(os.path.join(dirpath, target)))
        if not _within(gitdir, copy):
            raise NotIsolatable("git directory outside the isolation root (linked worktree or external submodule)")
        if not gitdir.is_dir():
            raise NotIsolatable("git directory missing from the copy")
        gitdirs.append(gitdir)
    gitdirs = list(dict.fromkeys(gitdirs))
    for gitdir in gitdirs:
        _contain_commondir(gitdir, source, copy)
    git_env = _scrubbed_git_env(env)
    for gitdir in gitdirs:
        label = gitdir.relative_to(copy).as_posix()
        try:
            proc = subprocess.run(
                ["git", "--git-dir", str(gitdir), "config", "--get-all", "core.worktree"],
                cwd=str(copy), capture_output=True, text=True, env=git_env, timeout=30,
            )
        except (OSError, subprocess.SubprocessError) as e:
            raise NotIsolatable(f"cannot read the git configuration of {label} ({type(e).__name__})") from e
        if proc.returncode not in (0, 1):
            raise NotIsolatable(f"cannot read the git configuration of {label}")
        for value in proc.stdout.splitlines() if proc.returncode == 0 else ():
            worktree = Path(os.path.realpath(gitdir / os.path.expanduser(value)))
            if not _within(worktree, copy):
                raise NotIsolatable(f"core.worktree of {label} points outside the isolation root")
    return gitdirs


# Content filter commands: ``clean`` runs when git stages or compares a path
# (``add``, ``status``, ``commit``), ``smudge`` when it checks one out
# (``checkout``, ``submodule update``, ``merge``, ``reset``), ``process`` for both.
_FILTER_KEYS = r"^filter\..+\.(clean|smudge|process)$"


def _config_entries(args: Sequence[str], cwd: Path, env: Mapping[str, str], pattern: str, what: str) -> list[tuple[str, str | None]]:
    """Every ``(key, value)`` entry (``None``: no value given) matching ``pattern``, in the order git reads them.

    That is every scope ``git config`` reads there: system, global,
    repository, worktree, included and ``GIT_CONFIG_*`` configuration.
    """
    if shutil.which("git", path=env.get("PATH", os.defpath)) is None:
        return []  # the Rust run finds no git either
    try:
        proc = subprocess.run(
            ["git", *args, "config", "-z", "--get-regexp", pattern],
            cwd=str(cwd), capture_output=True, encoding="utf-8", errors="replace", env=dict(env), timeout=30,
        )
    except (OSError, subprocess.SubprocessError) as e:
        raise NotIsolatable(f"cannot read the git {what} configuration ({type(e).__name__})") from e
    if proc.returncode == 1:
        return []
    if proc.returncode != 0:
        raise NotIsolatable(f"cannot read the git {what} configuration")
    entries: list[tuple[str, str | None]] = []
    for entry in proc.stdout.split("\0"):
        if entry:
            key, newline, value = entry.partition("\n")
            entries.append((key, value if newline else None))
    return entries


def _effective_config(args: Sequence[str], cwd: Path, env: Mapping[str, str], pattern: str, what: str) -> dict[str, str | None]:
    """The last value of each key matching ``pattern``: git keeps the last one for a single-valued key."""
    return dict(_config_entries(args, cwd, env, pattern, what))


def _filter_drivers(args: Sequence[str], cwd: Path, env: Mapping[str, str]) -> set[str]:
    """Filter drivers with an effective non-empty command (git runs nothing for an empty one)."""
    effective = _effective_config(args, cwd, env, _FILTER_KEYS, "filter")
    return {key[len("filter."):key.rindex(".")] for key, value in effective.items() if value != ""}


def _check_filters(copy: Path, start: Path, gitdirs: Sequence[Path], rust_env: Mapping[str, str]) -> None:
    """Refuse a copy in which the Rust run's git could start a content filter.

    Hooks and ``core.fsmonitor`` are switched off for the Rust run, but
    filters transform the blobs it stages, so they cannot be: a filter command
    is an arbitrary program that may write absolute paths or call a service.
    Any driver with a non-empty ``clean``, ``smudge`` or ``process`` command
    (Git LFS included) is refused, selected by attributes or not: attributes
    also come from files the command writes, moves or clones, from
    ``info/attributes``, ``core.attributesFile``, the system file and
    ``attr.tree``. Configuration is read as git reads it in the copy: from the
    Rust run's starting directory with its environment (system, global and
    ``GIT_CONFIG_*`` scopes, and any repository git discovers or the
    environment names), and for every copied git directory. ``GIT_CONFIG``
    is left out of both: it redirects ``git config`` alone, not the commands
    that run filters.
    """
    drivers = _filter_drivers([], start, {k: v for k, v in rust_env.items() if k != "GIT_CONFIG"})
    scrubbed = _scrubbed_git_env(rust_env)
    for gitdir in gitdirs:
        drivers |= _filter_drivers(["--git-dir", str(gitdir)], copy, scrubbed)
    if drivers:
        raise NotIsolatable(f"git filter driver {', '.join(sorted(drivers))} could run outside the copy")


# ``git submodule update`` without an update mode (``mount`` runs ``submodule
# update --init``) runs ``submodule.<name>.update = !command`` in the submodule.
_UPDATE_KEYS = r"^submodule\..+\.update$"


def _custom_updaters(args: Sequence[str], cwd: Path, env: Mapping[str, str]) -> set[str]:
    """Submodules whose effective ``submodule.<name>.update`` is a ``!command``."""
    effective = _effective_config(args, cwd, env, _UPDATE_KEYS, "submodule")
    return {key[len("submodule."):-len(".update")] for key, value in effective.items() if value is not None and value.startswith("!")}


def _check_submodule_updaters(copy: Path, start: Path, gitdirs: Sequence[Path], rust_env: Mapping[str, str]) -> None:
    """Refuse a copy in which the Rust run's ``git submodule update`` could run a custom update command.

    A ``!command`` update mode is an arbitrary program that may write absolute
    paths or call a service; run from the live tree by Python and again from
    the copy by Rust, its effects would happen twice. Switching it off would
    change what Rust checks out, so, like a content filter, it is refused.
    Git refuses a ``!command`` in ``.gitmodules``, so only configuration
    counts, read as :func:`_check_filters` reads it.
    """
    names = _custom_updaters([], start, {k: v for k, v in rust_env.items() if k != "GIT_CONFIG"})
    scrubbed = _scrubbed_git_env(rust_env)
    for gitdir in gitdirs:
        names |= _custom_updaters(["--git-dir", str(gitdir)], copy, scrubbed)
    if names:
        raise NotIsolatable(f"custom submodule update command ({', '.join(sorted(names))}) could run from the copy")


def _shows_signatures(args: Sequence[str], cwd: Path, env: Mapping[str, str]) -> bool:
    """Whether ``log.showSignature`` is on there, after every scope ``git config`` reads."""
    if shutil.which("git", path=env.get("PATH", os.defpath)) is None:
        return False
    try:
        proc = subprocess.run(
            ["git", *args, "config", "--type=bool", "--get", "log.showSignature"],
            cwd=str(cwd), capture_output=True, text=True, env=dict(env), timeout=30,
        )
    except (OSError, subprocess.SubprocessError) as e:
        raise NotIsolatable(f"cannot read log.showSignature ({type(e).__name__})") from e
    if proc.returncode not in (0, 1):
        raise NotIsolatable("cannot read log.showSignature")
    return proc.returncode == 0 and proc.stdout.strip() == "true"


def _check_signature_display(copy: Path, start: Path, gitdirs: Sequence[Path], rust_env: Mapping[str, str]) -> None:
    """Refuse a copy in which the Rust run's ``git log`` and ``git show`` would verify signatures.

    With ``log.showSignature`` on they run the signature verifier
    (``gpg.program``, ``gpg.ssh.program``, ...) for every signed commit they
    show, which may use the user's live keyring or a key server, and print its
    output among theirs. Switching it off would change what Rust reads, so,
    like a content filter, it is refused; configuration is read as
    :func:`_check_filters` reads it.
    """
    probes = [([], start, {k: v for k, v in rust_env.items() if k != "GIT_CONFIG"})]
    probes += [(["--git-dir", str(gitdir)], copy, _scrubbed_git_env(rust_env)) for gitdir in gitdirs]
    if any(_shows_signatures(args, cwd, env) for args, cwd, env in probes):
        raise NotIsolatable("log.showSignature would run the signature verifier from the copy")


# For an SSH remote git runs ``GIT_SSH_COMMAND``, else ``core.sshCommand``, else
# ``GIT_SSH``, else ``ssh``; Git LFS reads the same settings for its SSH transfers.
_SSH_COMMAND_VARS = ("GIT_SSH_COMMAND", "GIT_SSH")
_SSH_COMMAND_KEY = r"^core\.sshcommand$"


def _transport_probes(copy: Path, start: Path, cwd: Path, gitdirs: Sequence[Path], rust_env: Mapping[str, str]) -> list[tuple[list[str], Path, Mapping[str, str]]]:
    """Where to read the Rust run's transport configuration: ``(git args, directory, environment)``.

    As :func:`_check_filters` reads configuration, and also from the Rust
    run's working directory, where ``mount`` runs ``ls-remote``.
    """
    env = {k: v for k, v in rust_env.items() if k != "GIT_CONFIG"}
    probes: list[tuple[list[str], Path, Mapping[str, str]]] = [([], where, env) for where in dict.fromkeys((start, cwd))]
    probes += [(["--git-dir", str(gitdir)], copy, _scrubbed_git_env(rust_env)) for gitdir in gitdirs]
    return probes


def _check_ssh_command(copy: Path, start: Path, cwd: Path, gitdirs: Sequence[Path], rust_env: Mapping[str, str]) -> None:
    """Refuse a copy from which the Rust run's git could start a custom SSH command.

    ``mount`` lists, clones and fetches remotes (``--ssh``, a recorded SSH
    host, an SSH URL in ``.gitmodules`` or a ``url.<base>.insteadOf``),
    ``evidence show --fetch`` downloads through Git LFS, and in a partial clone
    any git command fetches missing objects from its promisor remote. Over SSH
    each runs the program named by ``GIT_SSH_COMMAND``, ``core.sshCommand`` or
    ``GIT_SSH``, which may write absolute paths or call a service: run by
    Python from the live tree and by Rust from the copy, its effects would
    happen twice. Switching it off would change how Rust reaches the remote,
    so, like a content filter, it is refused. The variables are read from the
    Rust run's environment, ``core.sshCommand`` where
    :func:`_transport_probes` reads it. Plain ``ssh`` is not refused
    (``GIT_SSH_VARIANT`` and ``ssh.variant`` only choose its arguments).
    """
    sources = _ssh_command_sources(_transport_probes(copy, start, cwd, gitdirs, rust_env), rust_env)
    if sources:
        raise NotIsolatable(f"custom SSH command ({', '.join(sources)}) could run from the copy")


def _ssh_command_sources(probes: Sequence[tuple[Sequence[str], Path, Mapping[str, str]]], env: Mapping[str, str]) -> list[str]:
    """Where a custom SSH command comes from: the variables set in ``env``, and ``core.sshCommand`` when ``probes`` read one."""
    sources = [name for name in _SSH_COMMAND_VARS if env.get(name)]
    if any(_effective_config(args, where, probe, _SSH_COMMAND_KEY, "ssh").get("core.sshcommand") for args, where, probe in probes):
        sources.append("core.sshCommand")
    return sources


# For a ``git://`` remote git connects through ``GIT_PROXY_COMMAND``, else through
# the first ``core.gitProxy`` entry (``command`` or ``command for <domain>``) that
# matches the host; the command ``none`` connects directly.
_PROXY_COMMAND_VAR = "GIT_PROXY_COMMAND"
_PROXY_KEY = r"^core\.gitproxy$"


def _proxy_program(value: str | None) -> bool:
    """Whether a ``core.gitProxy`` value names a program: its command (before git's first `` for ``) is neither empty nor ``none``."""
    return value is not None and value.split(" for ", 1)[0] not in ("", "none")


def _check_git_proxy(copy: Path, start: Path, cwd: Path, gitdirs: Sequence[Path], rust_env: Mapping[str, str]) -> None:
    """Refuse a copy from which the Rust run's git could start a custom Git proxy command.

    ``mount`` and a partial clone's lazy fetch reach a ``git://`` remote (a
    recorded URL, a URL in ``.gitmodules`` or one a ``url.<base>.insteadOf``
    rewrite produces) through the program named by ``GIT_PROXY_COMMAND`` or a
    ``core.gitProxy`` entry, which may write absolute paths or call a service:
    run by Python from the live tree and by Rust from the copy, its effects
    would happen twice. Which entry applies depends on the host each remote
    resolves to, and ``core.gitProxy`` is multivalued (first match wins), so
    every entry counts, not only the last: any entry naming a program (not
    ``none``) is refused, read where :func:`_transport_probes` reads
    configuration, and so is a non-empty ``GIT_PROXY_COMMAND``.
    """
    sources = _git_proxy_sources(_transport_probes(copy, start, cwd, gitdirs, rust_env), rust_env)
    if sources:
        raise NotIsolatable(f"custom Git proxy command ({', '.join(sources)}) could run from the copy")


def _git_proxy_sources(probes: Sequence[tuple[Sequence[str], Path, Mapping[str, str]]], env: Mapping[str, str]) -> list[str]:
    """Where a custom Git proxy command comes from: a non-empty variable in ``env``, and ``core.gitProxy`` when ``probes`` read a program entry."""
    sources = [_PROXY_COMMAND_VAR] if env.get(_PROXY_COMMAND_VAR) else []
    if any(_proxy_program(value) for args, where, probe in probes for _, value in _config_entries(args, where, probe, _PROXY_KEY, "proxy")):
        sources.append("core.gitProxy")
    return sources


def _check_transport_programs(copy: Path, start: Path, cwd: Path, gitdirs: Sequence[Path], rust_env: Mapping[str, str]) -> None:
    """Refuse a copy from which git could reach a remote through a custom program (SSH command or Git proxy)."""
    _check_ssh_command(copy, start, cwd, gitdirs, rust_env)
    _check_git_proxy(copy, start, cwd, gitdirs, rust_env)


def _check_repository_programs(copy: Path, start: Path, cwd: Path, gitdirs: Sequence[Path], probe_env: Mapping[str, str]) -> None:
    """Refuse a copy from which git could start a program configured for it (filter, verifier, updater, SSH or proxy command)."""
    _check_filters(copy, start, gitdirs, probe_env)
    _check_signature_display(copy, start, gitdirs, probe_env)
    _check_submodule_updaters(copy, start, gitdirs, probe_env)
    _check_transport_programs(copy, start, cwd, gitdirs, probe_env)


def _check_output_repositories(dest: str, live: Path, source: Path, copy: Path, env: Mapping[str, str] | None) -> None:
    """Apply the store's repository checks to git repositories in a copied output directory (``--out``, ``--staging``).

    Rust runs no git there, but the comparison snapshots every repository in
    both output trees (``git status`` runs ``clean`` filters, a partial
    clone's lazy fetch reaches its remote), so each copied repository's git
    directory, common directory and work tree must stay in the copy
    (:func:`_check_gitdirs`) and no program configured for it may run
    (:func:`_check_repository_programs`, read with the launcher's environment
    and discovery stopped at the copy), nor for the live output directory
    ``live`` as the snapshots read it (:func:`_check_snapshot_repositories`).
    """
    try:
        gitdirs = _check_gitdirs(source, copy, env)
        if gitdirs:
            probe_env = {**_scrubbed_git_env(env), "GIT_CEILING_DIRECTORIES": str(copy.parent)}
            _check_repository_programs(copy, copy, copy, gitdirs, probe_env)
        _check_snapshot_repositories(live, "live", env)
    except NotIsolatable as e:
        raise NotIsolatable(f"--{dest}: {e}") from e


# The launcher's snapshot git commands (:func:`snapshot_tree`) start no fsmonitor hook or signature verifier.
_SNAPSHOT_GIT_OPTIONS = ("-c", "core.fsmonitor=false", "-c", "log.showSignature=false")


def _snapshot_repositories(tree: Path) -> list[Path]:
    """Every directory of ``tree`` that holds a ``.git`` entry: where :func:`snapshot_tree` starts git.

    Walked as it walks, never through a symbolic link nor into a ``.git``
    directory (it also skips a few volatile directories, so this may list more).
    """
    found: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(tree, followlinks=False):
        if ".git" in dirnames or ".git" in filenames:
            found.append(Path(dirpath))
        dirnames[:] = [name for name in dirnames if name != ".git"]
    return found


def _check_snapshot_repositories(tree: Path, side: str, env: Mapping[str, str] | None = None) -> None:
    """Refuse a tree in which the comparison's snapshots could start a program configured for one of its repositories.

    :func:`snapshot_tree` runs ``git status``, ``git log`` and ``git rev-list``
    in each repository of a live or copied tree, with the launcher's
    environment. ``core.fsmonitor`` and ``log.showSignature`` are off on their
    command line, but ``git status`` runs ``clean`` and ``process`` filters, and
    in a partial clone a missing object is fetched through a custom SSH or Git
    proxy command. The copy's checks (:func:`_check_repository_programs`) read
    the copied git directories' configuration, which is not what git reads in
    the live repository when configuration depends on the path:
    ``includeIf "gitdir:..."`` (or ``gitdir/i:``) in user or system
    configuration is matched against the git directory of the repository git
    runs in, and a live repository and its copy have different paths. So
    configuration is read again in every directory the snapshots start git in
    (:func:`_snapshot_repositories`), as they start it (same directory,
    repository discovery, options and environment), and a filter driver with a
    non-empty command, a custom SSH command or a custom Git proxy command
    refuses the tree before it is snapshotted. ``side`` (``live`` or
    ``copied``) names the tree in the reason.
    """
    git_env = _scrubbed_git_env(env)
    for repo in _snapshot_repositories(tree):
        where = f"when the {side} repository {repo.relative_to(tree).as_posix()} is snapshotted"
        drivers = _filter_drivers(_SNAPSHOT_GIT_OPTIONS, repo, git_env)
        if drivers:
            raise NotIsolatable(f"git filter driver {', '.join(sorted(drivers))} could run {where}")
        probes = [(_SNAPSHOT_GIT_OPTIONS, repo, git_env)]
        ssh = _ssh_command_sources(probes, git_env)
        if ssh:
            raise NotIsolatable(f"custom SSH command ({', '.join(ssh)}) could run {where}")
        proxy = _git_proxy_sources(probes, git_env)
        if proxy:
            raise NotIsolatable(f"custom Git proxy command ({', '.join(proxy)}) could run {where}")


def _snapshot_refusal(iso: Isolation, store: bool) -> str | None:
    """Why a tree the comparison would snapshot after the runs could start a configured program; ``None`` when none could.

    Either run may have added a repository or configuration since
    :func:`prepare_isolation` checked the trees (``mount`` clones a submodule
    into ``.git/modules``), so right before the post-run snapshots the live
    store and its copy (``store``: they are compared), and both sides of each
    output directory, are checked again (:func:`_check_snapshot_repositories`).
    """
    trees = [("", iso.source, "live"), ("", iso.copy, "copied")] if store else []
    for dest, (py_path, rust_path) in iso.outs.items():
        trees += [(f"--{dest}: ", py_path, "live"), (f"--{dest}: ", rust_path, "copied")]
    for label, tree, side in trees:
        try:
            _check_snapshot_repositories(tree, side)
        except NotIsolatable as e:
            return f"{label}{e}"
    return None


def _copy_tree(src: Path, dst: Path) -> None:
    """``shutil.copytree(symlinks=True)`` that keeps hard-link groups, inside the copy only.

    Both engines read link counts: a page sharing its inode with a raw payload
    or receipt is evidence, not a page (``raw_alias``), and some readers refuse
    any hard-linked file. A plain copy gives every name its own inode, so the
    Rust run would read such a page as an ordinary one. Each inode is copied
    once and its other names under ``src`` are hard-linked to that private
    copy, never to the live tree. A hard-linked file outside git directories
    (whose link counts neither engine reads) that does not end up with its
    live link count (a name outside ``src``, or a filesystem without hard
    links) raises :class:`NotIsolatable`.
    """
    first: dict[tuple[int, int], str] = {}
    live_links: dict[tuple[int, int], int] = {}
    outside_git: dict[tuple[int, int], str] = {}

    def copy(source: str, target: str) -> None:
        info = os.lstat(source)
        if info.st_nlink < 2 or not stat.S_ISREG(info.st_mode):
            shutil.copy2(source, target)
            return
        rel = Path(target).relative_to(dst)
        if not info.st_ino:
            raise NotIsolatable(f"hard link {rel.as_posix()} cannot be identified")
        key = (info.st_dev, info.st_ino)
        if ".git" not in rel.parts:
            outside_git.setdefault(key, rel.as_posix())
        if key in first:
            os.link(first[key], target)
            return
        shutil.copy2(source, target)
        first[key] = target
        live_links[key] = info.st_nlink

    shutil.copytree(src, dst, symlinks=True, copy_function=copy)
    for key, rel in outside_git.items():
        if os.lstat(first[key]).st_nlink != live_links[key]:
            raise NotIsolatable(f"hard link {rel} has links outside the copied tree")


def _contain_links(sources: Sequence[Path], copy: Path, closed: Sequence[ClosedRoot]) -> None:
    """Re-point absolute links into the copied tree at the copy; refuse links that still leave it.

    ``shutil.copytree(symlinks=True)`` keeps link targets verbatim, so an
    absolute link (or a relative one that climbs out) would let the Rust run
    write the live tree. ``sources`` are the spellings of the copied root.
    A relative link resolves from the copy's place, not the live tree's, so
    each is checked again against the ``closed`` mesh roots
    (:func:`_check_link`) before it is resolved; nothing walks the copy
    through a link before that.
    """
    links = [Path(entry.path) for _, entries in _scan(copy) for entry in entries if entry.is_symlink()]
    for link in links:
        target = os.readlink(link)
        if not os.path.isabs(target):
            continue
        lexical = Path(os.path.normpath(target))
        for source in sources:
            if _within(lexical, source):
                is_dir = os.path.isdir(link)
                os.unlink(link)
                os.symlink(copy / lexical.relative_to(source), link, target_is_directory=is_dir)
                break
    for link in links:
        if closed:
            _check_link(link, copy, closed)
        if not _within(Path(os.path.realpath(link)), copy):
            raise NotIsolatable(f"symbolic link {link.relative_to(copy).as_posix()} leads outside the isolation root")


# Repository-local git variables (``git rev-parse --local-env-vars``) that name paths.
_GIT_PATH_VARS = (
    "GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY",
    "GIT_GRAFT_FILE", "GIT_SHALLOW_FILE", "GIT_CONFIG",
)
_GIT_PATH_LIST_VARS = ("GIT_ALTERNATE_OBJECT_DIRECTORIES",)
# Snapshots describe each repository by its own ``.git``, whatever the caller's environment says.
_GIT_LOCATION_VARS = frozenset(_GIT_PATH_VARS + _GIT_PATH_LIST_VARS)


def _git_config_keys(env: Mapping[str, str]) -> list[str] | None:
    """Lower-cased keys set through ``git -c`` / ``GIT_CONFIG_COUNT``; ``None`` when unparseable."""
    keys: list[str] = []
    params = env.get("GIT_CONFIG_PARAMETERS", "")
    if params.strip():
        try:
            keys += [item.split("=", 1)[0] for item in shlex.split(params)]
        except ValueError:
            return None
    count = env.get("GIT_CONFIG_COUNT", "").strip()
    if count:
        try:
            keys += [env.get(f"GIT_CONFIG_KEY_{i}", "") for i in range(int(count))]
        except ValueError:
            return None
    return [k.lower() for k in keys]


def contain_git_env(env: Mapping[str, str], source: Path, copy: Path) -> dict[str, str]:
    """The isolated Rust run's environment, with repository-local git paths rebased into the copy.

    Inherited unchanged, an absolute ``GIT_DIR``, ``GIT_WORK_TREE`` or
    ``GIT_INDEX_FILE`` would point the copy's git operations at the live
    repository. Absolute values inside ``source`` are rebased; relative values
    without ``..`` resolve under the directory git runs in, which is in the
    copy, and stay. Anything else, or ``core.worktree`` set through the
    environment, raises :class:`NotIsolatable`. Python's environment is never
    changed.
    """
    out = dict(env)

    def rebase(name: str, value: str) -> str:
        if not os.path.isabs(value):
            if ".." in Path(value).parts:
                raise NotIsolatable(f"relative {name} leads outside the working directory")
            return value
        rebased = _rebase(value, source, copy)
        if rebased is None:
            raise NotIsolatable(f"{name} points outside the isolation root")
        return str(rebased)

    keys = _git_config_keys(env)
    if keys is None or "core.worktree" in keys:
        raise NotIsolatable("git configuration in the environment may move the work tree")
    for name in _GIT_PATH_VARS:
        if env.get(name):
            out[name] = rebase(name, env[name])
    for name in _GIT_PATH_LIST_VARS:
        if env.get(name):
            out[name] = os.pathsep.join(rebase(name, part) for part in env[name].split(os.pathsep) if part)
    # Repository discovery stops at the copy, as it stops at the isolation root in the live tree.
    ceilings = [str(_rebase(c, source, copy) or c) for c in env.get("GIT_CEILING_DIRECTORIES", "").split(os.pathsep) if c]
    out["GIT_CEILING_DIRECTORIES"] = os.pathsep.join([*ceilings, str(copy.parent)])
    return out


def _sq_quote(value: str) -> str:
    """Single-quote ``value`` the way git's ``sq_dequote`` reads ``GIT_CONFIG_PARAMETERS``."""
    return "'" + value.replace("'", "'\\''") + "'"


def contain_git_programs(env: Mapping[str, str], workdir: Path) -> dict[str, str]:
    """The Rust run's environment, with repository-configured git programs switched off.

    The copy keeps executable hooks, and ``core.hooksPath`` (repository, user or
    environment configuration) may name live or absolute hook directories, so a
    ``git commit`` in the copy would run them a second time. Commit signing
    (``commit.gpgSign``) would likewise run the signer (``gpg.program``,
    ``gpg.ssh.program``, ...) a second time, with the user's live key and
    possibly a signing service. ``core.hooksPath`` is pointed at an empty
    directory, and ``core.fsmonitor`` and ``commit.gpgSign`` are disabled, by
    entries appended to ``GIT_CONFIG_PARAMETERS``: command-scope configuration
    outranks every configuration file, and git reads ``GIT_CONFIG_PARAMETERS``
    after ``GIT_CONFIG_COUNT``, so the appended entries win over inherited ones,
    which are kept as they are. Python's environment is never changed; the
    comparison reads the Rust run's unsigned commits as Python's signed ones
    (:func:`unsigned_commit_ids`).
    """
    hooks = workdir / "no-hooks"
    hooks.mkdir(exist_ok=True)
    entries = (("core.hooksPath", str(hooks)), ("core.fsmonitor", "false"), ("commit.gpgSign", "false"))
    ours = " ".join(_sq_quote(f"{key}={value}") for key, value in entries)
    inherited = env.get("GIT_CONFIG_PARAMETERS", "").strip()
    return {**env, "GIT_CONFIG_PARAMETERS": f"{inherited} {ours}" if inherited else ours}


INDEX_ROOT_ENV = "ATLAS_INDEX_ROOT"


def contain_user_env(env: Mapping[str, str], source: Path, copy: Path, workdir: Path) -> dict[str, str]:
    """The isolated Rust run's environment, with Atlas paths outside the store kept away from live data.

    * ``ATLAS_INDEX_ROOT`` (absolute after ``~`` expansion; both engines ignore
      relative values) replaces the project root for derived indexes: a value
      inside ``source`` is rebased into the copy, anything else raises
      :class:`NotIsolatable`.
    * The fleet-policy freshness record goes under ``XDG_STATE_HOME`` (default
      ``~/.local/state``), keyed by the project path, so the copy's record never
      matches the user's: an absolute state home outside ``source`` is
      replaced by a private directory in ``workdir``.
    """
    out = dict(env)
    index_root = env.get(INDEX_ROOT_ENV, "").strip()
    if index_root and os.path.isabs(os.path.expanduser(index_root)):
        rebased = _rebase(os.path.expanduser(index_root), source, copy)
        if rebased is None:
            raise NotIsolatable(f"{INDEX_ROOT_ENV} points outside the isolation root")
        out[INDEX_ROOT_ENV] = str(rebased)
    home = env.get("HOME") or env.get("USERPROFILE") or ""
    state = env.get("XDG_STATE_HOME") or (os.path.join(home, ".local", "state") if home else "")
    if os.path.isabs(state):
        out["XDG_STATE_HOME"] = str(_rebase(state, source, copy) or workdir / "state")
    return out


def _rewrite(argv: list[str], opts: Sequence[str], value: str) -> list[str]:
    out = list(argv)
    i = 0
    while i < len(out):
        tok = out[i]
        if tok == "--":
            break
        if tok in opts and i + 1 < len(out):
            out[i + 1] = value
            i += 2
            continue
        for opt in opts:
            if opt.startswith("--") and tok.startswith(opt + "="):
                out[i] = f"{opt}={value}"
        i += 1
    return out


def _rewrite_staging_dir(contract: Path, old: str, new: str) -> tuple[Path, bytes, bytes]:
    """Replace the ``structure.staging_dir`` string in a copied contract, leaving every other byte as it is."""
    original = contract.read_bytes()
    text = original.decode("utf-8")

    def unique(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
        if len({k for k, _ in pairs}) != len(pairs):
            raise NotIsolatable("duplicate keys in the contract make structure.staging_dir ambiguous")
        return dict(pairs)

    data = json.loads(text, object_pairs_hook=unique)
    want = {**data, "structure": {**data["structure"], "staging_dir": new}}
    for ensure_ascii in (True, False):
        old_lit, new_lit = json.dumps(old, ensure_ascii=ensure_ascii), json.dumps(new, ensure_ascii=ensure_ascii)
        at = text.find(old_lit)
        while at >= 0:
            candidate = text[:at] + new_lit + text[at + len(old_lit):]
            try:
                matches = json.loads(candidate) == want
            except ValueError:
                matches = False
            if matches:
                rewritten = candidate.encode("utf-8")
                contract.write_bytes(rewritten)
                return contract, original, rewritten
            at = text.find(old_lit, at + 1)
    raise NotIsolatable("structure.staging_dir cannot be rewritten in the copied contract")


def contain_staging_dir(store: Path, source: Path, copy: Path) -> list[tuple[Path, bytes, bytes]]:
    """Keep the contract's ``structure.staging_dir`` of the copied ``store`` inside the copy.

    ``migrate`` without ``--into`` writes, and ``promote`` deletes, under
    ``store / staging_dir`` (default ``staging``), so an absolute value replaces
    the store root. A value whose live destination is outside ``source``
    (absolute, or relative climbing out with ``..`` or through a link) raises
    :class:`NotIsolatable`. An absolute value spelled under ``source`` is
    rewritten in the copied contract to the same spelling under ``copy``, which
    the comparison maps back, so outputs read the same; the rewritten files are
    returned as ``(path, original bytes, rewritten bytes)`` for
    :meth:`Isolation.restore_rewritten`. A contract that both engines refuse
    leaves nothing to contain; one that exists but does not parse raises.
    """
    from .core.schema import find_contract_path, load_schema

    store_copy = copy / store.relative_to(source)
    schema, err = load_schema(store_copy)
    if err or schema is None:
        if find_contract_path(store_copy)[0] is not None:
            raise NotIsolatable("the contract does not parse, so structure.staging_dir is unknown")
        return []
    structure = schema.get("structure")
    value = structure.get("staging_dir") if isinstance(structure, dict) else None
    name = str(value) if value else "staging"
    live = Path(os.path.realpath(store / name))
    if not _within(live, source):
        raise NotIsolatable("structure.staging_dir outside the isolation root")
    rewritten: list[tuple[Path, bytes, bytes]] = []
    if os.path.isabs(name):
        prefix = str(source)
        if not (name == prefix or name.startswith(prefix + os.sep)):
            raise NotIsolatable("absolute structure.staging_dir is not spelled under the isolation root")
        contract = find_contract_path(store_copy)[0]
        assert contract is not None
        new = str(copy) + name[len(prefix):]
        rewritten.append(_rewrite_staging_dir(contract, name, new))
        name = new
    if Path(os.path.realpath(store_copy / name)) != copy / live.relative_to(source):
        raise NotIsolatable("structure.staging_dir does not map into the copy")
    return rewritten


def prepare_isolation(inv: Invocation, argv: Sequence[str], cwd: Path, env: Mapping[str, str] | None = None) -> Isolation:
    """Copy the isolation root and rewrite argv (and git paths in ``env``) for the Rust run, or raise :class:`NotIsolatable`."""
    if "--" in argv:
        raise NotIsolatable("'--' in argv")
    p = inv.params
    target_dest = _target_dest(inv.command)
    out_dests = _OUT_PARAMS.get(inv.command, ())
    in_tree = _IN_TREE_PARAMS.get(inv.command, ())
    # Mutating commands that only write an output directory leave the store alone.
    out_only = inv.command == "graph export" or (inv.command == "jdex migrate" and not (p.get("apply_plan") or p.get("publish") or p.get("rollback")))
    workdir = Path(tempfile.mkdtemp(prefix="atlas-parity-")).resolve()
    try:
        new_argv = list(argv)
        expected: dict[str, Any] = dict(p)
        rust_cwd = cwd
        source = copy = cwd
        rust_env = None if env is None else dict(env)
        rewritten: list[tuple[Path, bytes, bytes]] = []
        raw_target = p.get(target_dest)
        # ``--root ~/store`` (quoted, so the shell left it alone) names the home store, as Python expands it.
        target = _param_path(inv.command, target_dest, raw_target, cwd) if raw_target else cwd
        if out_only:
            # Only the outputs move. Git reads in the shared store (notably
            # HEAD:<path> in a JDex plan) can still lazy-fetch over SSH or git://.
            _check_transport_programs(copy, target if target.is_dir() else cwd, cwd, (), os.environ if env is None else env)
        else:
            root = isolation_root(target)
            if root is None:
                raise NotIsolatable("no isolation root")
            closed = _check_mesh_privacy(root, target)
            if _tree_size(root, closed) is None:
                raise NotIsolatable("tree too large to copy")
            source = root
            copy = workdir / "tree" / root.name
            _copy_tree(root, copy)
            _contain_links([source], copy, closed)
            gitdirs = _check_gitdirs(source, copy, env)
            if env is not None:
                rust_env = contain_user_env(contain_git_env(env, source, copy), source, copy, workdir)

            def mapped(path: Path) -> Path:
                return copy / path.relative_to(source)

            real_cwd = cwd.resolve()
            live_root = real_cwd
            if raw_target:
                resolved = target.resolve()
                if not _within(resolved, source):
                    raise NotIsolatable("target outside the isolation root")
                live_root = resolved
                value = str(mapped(resolved))
                new_argv = _rewrite(new_argv, inv.options.get(target_dest, []), value)
                expected[target_dest] = value
            if _within(real_cwd, source):
                rust_cwd = mapped(real_cwd)
            elif not raw_target:
                raise NotIsolatable("working directory outside the isolation root")
            start = mapped(live_root)
            while not start.is_dir():
                start = start.parent
            probe_env = rust_env if rust_env is not None else {**_scrubbed_git_env(None), "GIT_CEILING_DIRECTORIES": str(copy.parent)}
            _check_repository_programs(copy, start, rust_cwd, gitdirs, probe_env)
            # The live store is snapshotted before and after the runs, with its own (path-dependent) configuration.
            _check_snapshot_repositories(source, "live", env)
            for dest in in_tree:
                raw = p.get(dest)
                if not raw:
                    continue
                if Path(raw).is_absolute():
                    absolute = Path(os.path.abspath(raw))
                    if not _within(absolute, source):
                        raise NotIsolatable(f"--{dest} outside the isolation root")
                    value = str(mapped(absolute))
                    new_argv = _rewrite(new_argv, inv.options.get(dest, []), value)
                    expected[dest] = value
                elif not _within(real_cwd, source):
                    raise NotIsolatable(f"relative --{dest} with the working directory outside the isolation root")
            for dest in _ROOT_RELATIVE_PARAMS.get(inv.command, ()):
                raw = p.get(dest)
                if not raw:
                    continue
                live = Path(os.path.realpath(live_root / raw))
                if not _within(live, source):
                    raise NotIsolatable(f"--{dest} outside the isolation root")
                value = raw
                if os.path.isabs(raw):
                    value = str(mapped(live))
                    new_argv = _rewrite(new_argv, inv.options.get(dest, []), value)
                    expected[dest] = value
                if not _within(Path(os.path.realpath(mapped(live_root) / value)), copy):
                    raise NotIsolatable(f"--{dest} outside the isolation root")
            if inv.command in _STAGING_COMMANDS and not p.get("into"):
                rewritten = contain_staging_dir(live_root, source, copy)
        outs: dict[str, tuple[Path, Path]] = {}
        for dest in out_dests:
            raw = p.get(dest)
            if not raw:
                continue
            py_path = _param_path(inv.command, dest, raw, cwd)
            rust_path = workdir / "out" / dest / (py_path.name or dest)
            rust_path.parent.mkdir(parents=True, exist_ok=True)
            try:
                # Even a new output is snapshotted once the Python run has written it.
                closed = _check_mesh_privacy(py_path, py_path)
                size = _tree_size(py_path, closed) if py_path.is_dir() else (0, 0)
            except NotIsolatable as e:
                raise NotIsolatable(f"--{dest}: {e}") from e
            if py_path.exists():
                if py_path.is_dir():
                    if size is None:
                        raise NotIsolatable(f"--{dest} too large to copy")
                    _copy_tree(py_path, rust_path)
                    _contain_links(list(dict.fromkeys([py_path, Path(os.path.realpath(py_path))])), rust_path, closed)
                    _check_output_repositories(dest, py_path, Path(os.path.realpath(py_path)), rust_path, env)
                else:
                    shutil.copy2(py_path, rust_path)
            new_argv = _rewrite(new_argv, inv.options.get(dest, []), str(rust_path))
            expected[dest] = str(rust_path)
            outs[dest] = (py_path, rust_path)
        check = parse_invocation(new_argv)
        if check.command != inv.command or check.params != expected:
            raise NotIsolatable("argv rewrite could not be verified")
        if rust_env is not None:
            rust_env = contain_git_programs(rust_env, workdir)
        return Isolation(workdir, source, copy, new_argv, rust_cwd, outs, rust_env, rewritten)
    except NotIsolatable:
        shutil.rmtree(workdir, ignore_errors=True)
        raise
    except (OSError, shutil.Error, ValueError) as e:
        shutil.rmtree(workdir, ignore_errors=True)
        raise NotIsolatable(str(e)) from e


# ---------------------------------------------------------------------------
# Comparison helpers (also used by scripts/test_rust_parity.py)
# ---------------------------------------------------------------------------

_PROG_RE = re.compile(r"(?<![\w.-])atlas-rs(?:\.exe)?(?![\w.-])")
_ISO_TS = re.compile(r"\b(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2}:\d{2})(?:\.\d+)?(Z|[+-]\d{2}:?\d{2})?\b")
TIMESTAMP_WINDOW_SECONDS = 15 * 60


def normalise_prog(text: str, prog: str) -> str:
    """``atlas-rs`` (the binary's own name) reads as the Python program name."""
    return _PROG_RE.sub(lambda _m: prog, text)


def normalise_click_usage_error(text: str) -> str:
    """Normalise Click 8.1 and 8.2+ usage-error spelling."""
    if not text.startswith("Usage: "):
        return text
    text = re.sub(r"(?m)^(Try '[^'\n]+) --help(' for help\.)$", r"\1 -h\2", text)
    return re.sub(r"(?m)^Error: No such option '(-{1,2}[\w-]+)'\.$", r"Error: No such option: \1", text)


def normalise_paths(text: str, replacements: Sequence[tuple[str, str]]) -> str:
    """Replace each path (also in its JSON-escaped form) by its counterpart."""
    for old, new in replacements:
        if not old:
            continue
        text = text.replace(old, new)
        old_json = json.dumps(old)[1:-1]
        if old_json != old:
            text = text.replace(old_json, json.dumps(new)[1:-1])
    return text


def normalise_recent_timestamps(text: str, now: float | None = None, window: float = TIMESTAMP_WINDOW_SECONDS) -> str:
    """Replace ISO-8601 date-times within ``window`` seconds of ``now`` (wall clock) by ``<NOW>``.

    Fixed timestamps (fixtures, ``--now``) are left alone; only values the
    engines took from the clock while running collapse.
    """
    import datetime as dt

    ref = time.time() if now is None else now

    def sub(m: re.Match[str]) -> str:
        try:
            stamp = dt.datetime.fromisoformat(f"{m.group(1)}T{m.group(2)}")
        except ValueError:
            return m.group(0)
        tz = m.group(3)
        if tz:
            offset = dt.timezone.utc if tz == "Z" else dt.datetime.strptime(tz.replace(":", ""), "%z").tzinfo
            stamp = stamp.replace(tzinfo=offset)
        else:
            stamp = stamp.astimezone()
        return "<NOW>" if abs(stamp.timestamp() - ref) <= window else m.group(0)

    return _ISO_TS.sub(sub, text)


def json_diff(a: Any, b: Any, path: str = "$", out: list[str] | None = None, limit: int = MAX_REPORTED_PATHS) -> list[str]:
    """Key paths where two JSON values differ (``python`` vs ``rust``), key order included."""
    out = [] if out is None else out
    if len(out) >= limit:
        return out
    if isinstance(a, dict) and isinstance(b, dict):
        for k in a:
            if k not in b:
                out.append(f"{path}.{k} (missing in rust)")
        for k in b:
            if k not in a:
                out.append(f"{path}.{k} (only in rust)")
        common_a = [k for k in a if k in b]
        common_b = [k for k in b if k in a]
        for k in common_a:
            json_diff(a[k], b[k], f"{path}.{k}", out, limit)
        if common_a != common_b and len(out) < limit:
            out.append(f"{path} (key order)")
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            out.append(f"{path} (length {len(a)} != {len(b)})")
        for i, (x, y) in enumerate(zip(a, b)):
            json_diff(x, y, f"{path}[{i}]", out, limit)
    elif type(a) is not type(b) and not (isinstance(a, (int, float)) and isinstance(b, (int, float)) and not isinstance(a, bool) and not isinstance(b, bool)):
        out.append(f"{path} (type {type(a).__name__} != {type(b).__name__})")
    elif a != b:
        out.append(f"{path} (value)")
    return out[:limit]


def loads_json(text: str) -> tuple[bool, Any]:
    try:
        return True, json.loads(text)
    except ValueError:
        return False, None


INDEX_DIRS = (".atlas/indexes/", ".atlas-index/")


def _git(repo: Path, *args: str) -> str:
    # Snapshots also run in the copy: no repository-configured fsmonitor or
    # signature verifier (``log.showSignature``) may start from there. Filters
    # and transport programs are checked before (:func:`_check_snapshot_repositories`).
    try:
        proc = subprocess.run(
            ["git", *_SNAPSHOT_GIT_OPTIONS, "-C", str(repo), *args],
            capture_output=True,
            text=True,
            env=_scrubbed_git_env(None),
            timeout=60,
        )
    except (OSError, subprocess.SubprocessError):
        return "<git unavailable>"
    return proc.stdout.strip() if proc.returncode == 0 else "<none>"


def _digest(path: Path, normalise: Callable[[str], str] | None) -> str:
    data = path.read_bytes()
    if normalise is not None and len(data) <= MAX_NORMALISED_FILE_BYTES:
        try:
            data = normalise(data.decode("utf-8")).encode("utf-8")
        except UnicodeDecodeError:
            pass
    return "sha256:" + hashlib.sha256(data).hexdigest()


def snapshot_tree(root: Path, *, normalise: Callable[[str], str] | None = None, git_detail: str = "tree") -> dict[str, str]:
    """Map relative paths to content digests for comparing two engines' resulting trees.

    Symbolic links, to files, directories or nothing, are recorded by their
    target (``symlink:<target>``) and never followed.

    Exclusions (volatile or engine-internal), each compared in a reduced form:

    * ``.git/`` internals are not walked: commit objects embed timestamps. Each
      repository is summarised as ``<repo>/.git#…`` facts instead: branch,
      ``HEAD^{tree}``, commit count, recent subjects (``git_detail="full"``
      adds commit ids, meaningful when commit dates are pinned), porcelain
      status, and the ``info/exclude`` file that Atlas maintains.
    * Derived index directories (``.atlas/indexes/<type>/``, legacy
      ``.atlas-index/``) hold SQLite generations named after random
      generation ids; only the per-driver-type directory is recorded.
    * ``__pycache__/`` is ignored, and so is the GitHub CLI's own state
      directory (``.local/state/gh/``: ``gh`` writes a random device id there
      whenever it runs).
    """
    root = Path(root)
    out: dict[str, str] = {}
    if not root.exists():
        return out
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        d = Path(dirpath)
        rel_dir = d.relative_to(root).as_posix()
        prefix = "" if rel_dir == "." else rel_dir + "/"
        if ".git" in dirnames or ".git" in filenames:
            key = f"{prefix}.git#"
            out[key + "branch"] = _git(d, "symbolic-ref", "-q", "--short", "HEAD")
            out[key + "head-tree"] = _git(d, "rev-parse", "-q", "--verify", "HEAD^{tree}")
            out[key + "commit-count"] = _git(d, "rev-list", "--count", "HEAD")
            out[key + "log"] = _git(d, "log", "-n", "20", "--format=%H %s" if git_detail == "full" else "--format=%s")
            out[key + "status"] = _git(d, "status", "--porcelain=v1", "--untracked-files=all")
            exclude = _git(d, "rev-parse", "--git-path", "info/exclude")
            exclude_path = Path(exclude) if Path(exclude).is_absolute() else d / exclude
            out[key + "info-exclude"] = _digest(exclude_path, None) if exclude_path.is_file() else "<absent>"
            if ".git" in dirnames:
                dirnames.remove(".git")
        dirnames[:] = sorted(n for n in dirnames if n != "__pycache__")
        if rel_dir == ".local/state" or rel_dir.endswith("/.local/state"):
            dirnames[:] = [n for n in dirnames if n != "gh"]
        if rel_dir == ".atlas/indexes" or rel_dir.endswith("/.atlas/indexes"):
            for n in dirnames:
                out[f"{prefix}{n}/"] = "index-dir"
            dirnames[:] = []
            continue
        if ".atlas-index" in dirnames:
            out[f"{prefix}.atlas-index/"] = "index-dir"
            dirnames.remove(".atlas-index")
        # ``os.walk`` lists a link to a directory among ``dirnames`` and never enters it: record it as a link.
        links = [n for n in dirnames if (d / n).is_symlink()]
        dirnames[:] = [n for n in dirnames if n not in links]
        if prefix and not dirnames and not filenames and not links:
            out[prefix] = "dir"
        for name in sorted([*filenames, *links]):
            p = d / name
            rel = prefix + name
            if p.is_symlink():
                out[rel] = "symlink:" + os.readlink(p)
            elif p.is_file():
                out[rel] = _digest(p, normalise)
            else:
                out[rel] = "special"
    return out


def diff_snapshots(py: Mapping[str, str], rust: Mapping[str, str], limit: int = MAX_REPORTED_PATHS) -> dict[str, Any]:
    only_py = sorted(k for k in py if k not in rust)
    only_rust = sorted(k for k in rust if k not in py)
    differs = sorted(k for k in py if k in rust and py[k] != rust[k])
    return {
        "equal": not (only_py or only_rust or differs),
        "only_python": only_py[:limit],
        "only_rust": only_rust[:limit],
        "content_differs": differs[:limit],
        "truncated": max(len(only_py), len(only_rust), len(differs)) > limit,
    }


def _normalise_link_targets(snapshot: Mapping[str, str], normalise: Callable[[str], str]) -> dict[str, str]:
    """Read link targets in a Rust-side snapshot as their user-side paths (links re-pointed at the copy)."""
    prefix = "symlink:"
    return {k: prefix + normalise(v[len(prefix):]) if v.startswith(prefix) else v for k, v in snapshot.items()}


def _change_count(before: Mapping[str, str], after: Mapping[str, str]) -> int:
    return sum(1 for k in set(before) | set(after) if before.get(k) != after.get(k))


_OBJECT_ID = re.compile(r"\b(?:[0-9a-f]{64}|[0-9a-f]{40})\b")
_SIGNATURE_HEADERS = (b"gpgsig ", b"gpgsig-sha256 ")


def _git_bytes(repo: Path, *args: str) -> bytes | None:
    try:
        proc = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, env=_scrubbed_git_env(None), timeout=60)
    except (OSError, subprocess.SubprocessError):
        return None
    return proc.stdout if proc.returncode == 0 else None


def _without_signature(commit: bytes) -> bytes | None:
    """A commit object's bytes without its signature headers; ``None`` when it has none."""
    header, sep, message = commit.partition(b"\n\n")
    kept: list[bytes] = []
    signed = in_signature = False
    for line in header.split(b"\n"):
        if in_signature and line.startswith(b" "):
            continue
        in_signature = line.startswith(_SIGNATURE_HEADERS)
        signed = signed or in_signature
        if not in_signature:
            kept.append(line)
    return b"\n".join(kept) + sep + message if signed else None


def _has_commit(repo: Path, oid: str) -> bool:
    return _git_bytes(repo, "cat-file", "-e", f"{oid}^{{commit}}") is not None


def _unsigned_id(py_repo: Path, rs_repo: Path, oid: str, memo: dict[str, str | None]) -> str | None:
    """The id of signed commit ``oid`` of ``py_repo`` without its signature, when ``rs_repo`` holds that commit."""
    if oid in memo:
        return memo[oid]
    memo[oid] = None
    raw = _git_bytes(py_repo, "cat-file", "commit", oid)
    body = _without_signature(raw) if raw is not None else None
    if body is None:
        return None
    header, sep, message = body.partition(b"\n\n")
    lines = header.split(b"\n")
    for i, line in enumerate(lines):
        if line.startswith(b"parent "):
            parent = line[len(b"parent "):].decode("ascii", "replace")
            mapped = None if _has_commit(rs_repo, parent) else _unsigned_id(py_repo, rs_repo, parent, memo)
            if mapped is not None:
                lines[i] = b"parent " + mapped.encode("ascii")
    body = b"\n".join(lines) + sep + message
    rust_id = hashlib.new("sha1" if len(oid) == 40 else "sha256", b"commit %d\0" % len(body) + body).hexdigest()
    memo[oid] = rust_id if _has_commit(rs_repo, rust_id) else None
    return memo[oid]


def unsigned_commit_ids(source: Path, copy: Path, repos: Sequence[str], python_text: str, rust_text: str) -> list[tuple[str, str]]:
    """``(rust id, python id)`` for Python's signed commits that the Rust run made without the signature.

    Commit signing is off for the isolated Rust run, so a commit both engines
    make has another id when Python's is signed. For a commit id in Python's
    output and not in Rust's, the copy of the same repository (``repos``: paths
    relative to both roots) is asked for exactly that commit with its signature
    headers removed (and new signed parents replaced the same way); only that
    commit's id is then read as Python's, so any other difference keeps the
    ids apart.
    """
    candidates = [oid for oid in dict.fromkeys(_OBJECT_ID.findall(python_text)) if oid not in rust_text][:MAX_REPORTED_PATHS]
    found: dict[str, str] = {}
    for rel in repos if candidates else ():
        memo: dict[str, str | None] = {}
        for oid in candidates:
            if oid not in found:
                rust_id = _unsigned_id(source / rel, copy / rel, oid, memo)
                if rust_id is not None:
                    found[oid] = rust_id
    return [(rust_id, oid) for oid, rust_id in found.items()]


_URL_USERINFO = re.compile(r"(\b[a-zA-Z][a-zA-Z0-9+.-]*://)[^/@\s]+@")
_URL_PARAMS = re.compile(r"(\b[a-zA-Z][a-zA-Z0-9+.-]*://[^?#\s]*)([?#])\S*")
_PARAMS = re.compile(r"([?#]).*", re.S)
_BARE_USERINFO = re.compile(r"^[^/@\s]+@")
# Options whose value is a URI even without a scheme.
_URI_OPTIONS = ("--source-uri",)


def _redact_urls(text: str) -> str:
    """Userinfo, query and fragment of every ``scheme://`` URL in ``text`` masked."""
    return _URL_PARAMS.sub(r"\1\2***", _URL_USERINFO.sub(r"\1***@", text))


def _redact_uri(value: str) -> str:
    """A URI option value with its userinfo, query and fragment masked, scheme or not."""
    value = _redact_urls(value)
    if "://" not in value:
        value = _BARE_USERINFO.sub("***@", value)
    return _PARAMS.sub(r"\1***", value, count=1)


def redact_argv(argv: Sequence[str]) -> list[str]:
    """argv for the parity report: credentials that URLs and URI options may carry are masked.

    Userinfo, query strings (``?access_token=...``, signed-URL parameters) and
    fragments (``#access_token=...``) are masked in every ``scheme://`` URL,
    and in the value of a URI option (``--source-uri VALUE`` or
    ``--source-uri=VALUE``) whatever its form.
    """
    out: list[str] = []
    uri_value = False
    for arg in argv:
        option, eq, value = arg.partition("=")
        if uri_value:
            out.append(_redact_uri(arg))
        elif eq and option in _URI_OPTIONS:
            out.append(f"{option}={_redact_uri(value)}")
        else:
            out.append(_redact_urls(arg))
        uri_value = arg in _URI_OPTIONS and not uri_value
    return out


# ---------------------------------------------------------------------------
# Parallel mode
# ---------------------------------------------------------------------------


@dataclass
class _Run:
    code: int | None = None
    out: bytes = b""
    err: bytes = b""
    ms: float = 0.0
    error: str | None = None


def _run_child(args: list[str], *, executable: str | None, cwd: Path, env: dict[str, str], stdin: Any, capture: bool, result: _Run) -> None:
    start = time.monotonic()
    try:
        proc = subprocess.Popen(
            args,
            executable=executable,
            cwd=str(cwd),
            env=env,
            stdin=stdin,
            stdout=subprocess.PIPE if capture else None,
            stderr=subprocess.PIPE if capture else None,
        )
        out, err = proc.communicate()
        result.code = proc.returncode
        result.out = out or b""
        result.err = err or b""
    except OSError as e:
        result.error = str(e)
    result.ms = round((time.monotonic() - start) * 1000, 1)


def _exit_code(code: int | None) -> int:
    if code is None:
        return 1
    return 128 - code if code < 0 else code


def _decode(data: bytes) -> str:
    return data.decode("utf-8", errors="replace")


def emit_report(report: dict[str, Any]) -> None:
    line = json.dumps(report, ensure_ascii=False)
    log = os.environ.get(DIFF_LOG_ENV, "").strip()
    if log:
        try:
            path = Path(log).expanduser()
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("a", encoding="utf-8") as fh:
                fh.write(line + "\n")
            return
        except OSError as e:
            report = {**report, "log_error": f"{DIFF_LOG_ENV}: {e}"}
            line = json.dumps(report, ensure_ascii=False)
    sys.stderr.write(REPORT_PREFIX + line + "\n")
    sys.stderr.flush()


def run_parallel(argv: Sequence[str], *, binary: Path | None, prog: str, python_cmd: Sequence[str], python_env: Mapping[str, str] | None = None) -> int:
    cwd = Path.cwd()
    env = child_env()
    py_env = {**env, **(python_env or {})}
    report: dict[str, Any] = {
        "atlas_parity": REPORT_VERSION,
        "command": "",
        "argv": redact_argv(argv),
        "classification": READ_ONLY,
        "reason": "",
        "status": "skipped",
    }
    rust_argv = list(argv)
    try:
        inv = parse_invocation(argv)
        # Shared trees and output-only isolation never rebase the store.
        # Expand named homes for Rust there too, without changing Python's argv.
        root = inv.params.get("root")
        if root and root.startswith("~") and "root" in inv.options:
            expanded = str(Path(root).expanduser())
            rust_argv = _rewrite(rust_argv, inv.options["root"], expanded)
            check = parse_invocation(rust_argv)
            if check.command != inv.command or check.params != {**inv.params, "root": expanded}:
                raise NotIsolatable("expanded root could not be verified")
            inv = check
        report["command"] = inv.command
        report["classification"] = inv.kind
        report["reason"] = inv.reason
    except Exception as e:  # noqa: BLE001 - classification must never break the Python run
        inv = None
        report["classification"] = NOT_ISOLATABLE
        report["reason"] = f"could not classify the command line ({type(e).__name__})"

    rust_skip: str | None = None
    iso: Isolation | None = None
    if binary is None:
        rust_skip = f"unavailable ({BINARY_NAME} binary not found; set {BIN_ENV} or run `{INSTALL_HINT}` or `{BUILD_HINT}`)"
    elif inv is None or inv.kind == NOT_ISOLATABLE:
        rust_skip = SKIPPED_NOT_ISOLATABLE
    elif inv.kind == MUTATING or read_only_runs_git(inv, cwd, env):
        reason = inv.reason if inv.kind == MUTATING else "; ".join(filter(None, [inv.reason, GIT_ISOLATION_REASON]))
        report["reason"] = reason
        try:
            iso = prepare_isolation(inv, rust_argv, cwd, env)
        except NotIsolatable as e:
            rust_skip = SKIPPED_NOT_ISOLATABLE if inv.kind == MUTATING else SKIPPED_GIT_NOT_ISOLATABLE
            report["reason"] = f"{reason}; {e}"

    py_args = [*python_cmd, *argv]
    if rust_skip is not None:
        py = _Run()
        _run_child(py_args, executable=None, cwd=cwd, env=py_env, stdin=None, capture=False, result=py)
        report["python"] = {"exit_code": _exit_code(py.code), "duration_ms": py.ms}
        report["rust"] = rust_skip
        emit_report(report)
        return _exit_code(py.code) if py.error is None else 1

    assert binary is not None
    try:
        before = snapshot_tree(iso.source, git_detail="tree") if iso is not None and iso.copy != iso.source else None
        py, rs = _Run(), _Run()
        rust_args = [prog, *(iso.argv if iso else rust_argv)]
        threads = [
            threading.Thread(target=_run_child, args=(py_args,), kwargs=dict(executable=None, cwd=cwd, env=py_env, stdin=None, capture=True, result=py)),
            threading.Thread(
                target=_run_child,
                args=(rust_args,),
                kwargs=dict(
                    executable=str(binary),
                    cwd=iso.cwd if iso else cwd,
                    env=iso.env if iso is not None and iso.env is not None else env,
                    stdin=subprocess.DEVNULL,
                    capture=True,
                    result=rs,
                ),
            ),
        ]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        if iso is not None:
            iso.restore_rewritten()
        if py.error is not None:
            sys.stderr.write(f"atlas: cannot run the Python CLI: {py.error}\n")
            return 1
        sys.stdout.buffer.write(py.out)
        sys.stdout.flush()
        sys.stderr.buffer.write(py.err)
        sys.stderr.flush()

        report["python"] = {"exit_code": _exit_code(py.code), "duration_ms": py.ms}
        if rs.error is not None:
            report["rust"] = f"failed to start ({rs.error})"
            report["status"] = "error"
            emit_report(report)
            return _exit_code(py.code)
        replacements = iso.replacements() if iso else []
        refusal = _snapshot_refusal(iso, before is not None) if iso is not None else None
        after_py = snapshot_tree(iso.source, git_detail="tree") if iso is not None and before is not None and refusal is None else None
        if iso is not None and after_py is not None:
            repos = [k[: -len(".git#branch")] for k in after_py if k.endswith(".git#branch")]
            replacements += unsigned_commit_ids(iso.source, iso.copy, repos, _decode(py.out + py.err), _decode(rs.out + rs.err))

        def norm_rust(text: str) -> str:
            return normalise_prog(normalise_paths(text, replacements), prog)

        py_out, py_err = _decode(py.out), _decode(py.err)
        rs_out, rs_err = norm_rust(_decode(rs.out)), norm_rust(_decode(rs.err))
        report["rust"] = {"exit_code": _exit_code(rs.code), "duration_ms": rs.ms, "binary": str(binary)}
        report["mode"] = "isolated" if iso is not None else "shared-tree"
        report["exit_code_equal"] = _exit_code(py.code) == _exit_code(rs.code)
        report["stdout_equal"] = py_out == rs_out
        if _exit_code(py.code) == _exit_code(rs.code) == 2:
            report["stderr_equal"] = normalise_click_usage_error(py_err) == normalise_click_usage_error(rs_err)
        else:
            report["stderr_equal"] = py_err == rs_err
        ok_py, j_py = loads_json(py_out)
        ok_rs, j_rs = loads_json(rs_out)
        if ok_py and ok_rs:
            diffs = json_diff(j_py, j_rs)
            report["json_diff"] = {"equal": not diffs, "paths": diffs}
        elif ok_py or ok_rs:
            report["json_diff"] = {"equal": False, "paths": ["$ (" + ("rust" if ok_py else "python") + " stdout is not JSON)"]}
        else:
            report["json_diff"] = None
        fs: dict[str, Any] | None = None
        if refusal is not None:
            # No tree is snapshotted, so the outputs are compared alone.
            fs = {"equal": False, "skipped": f"trees not snapshotted after the runs: {refusal}"}
        elif iso is not None:
            fs = {}
            path_norm: Callable[[str], str] = lambda s: normalise_paths(s, replacements)  # noqa: E731
            if before is not None and after_py is not None:
                after_rs = _normalise_link_targets(snapshot_tree(iso.copy, normalise=path_norm, git_detail="tree"), path_norm)
                fs["store"] = diff_snapshots(after_py, after_rs)
                fs["store"]["python_changes"] = _change_count(before, after_py)
                fs["store"]["rust_changes"] = _change_count(before, after_rs)
            for dest, (py_path, rust_path) in iso.outs.items():
                fs[dest] = diff_snapshots(snapshot_tree(py_path), _normalise_link_targets(snapshot_tree(rust_path, normalise=path_norm), path_norm))
            fs["equal"] = all(v["equal"] for k, v in fs.items() if isinstance(v, dict))
        report["fs_diff"] = fs
        equal = report["exit_code_equal"] and report["stdout_equal"] and report["stderr_equal"] and (fs is None or fs["equal"])
        report["status"] = "error" if refusal is not None else "match" if equal else "diverged"
        emit_report(report)
        return _exit_code(py.code)
    finally:
        if iso is not None:
            shutil.rmtree(iso.workdir, ignore_errors=True)

#!/usr/bin/env python3
"""Relation ref compile fence, show, and prune. Run: python3 scripts/test_ref_time_travel.py"""

from __future__ import annotations

import contextlib
import errno
import io
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ATLAS = ROOT / "scripts" / "atlas.py"
sys.path.insert(0, str(ROOT / "scripts"))

from atlas_cli.commands import refcmd as ref_mod  # noqa: E402
from atlas_cli.commands.refcmd import (  # noqa: E402
    RefError,
    RewriteInstalled,
    _open_store_parent,
    _parse_relation_value,
    _rewrite_regular,
    _rewrite_store,
    _unlink_store,
    _empty_relates,
    _existing_ref_edges,
    _write_all,
    append_ref_edges,
    rewrite_relates_to,
    run_prune,
)
from atlas_cli.core.projection import ProjectedPage, cheap_fingerprint, content_digest  # noqa: E402
from atlas_cli.core import recall_index  # noqa: E402
from atlas_cli.commands.search import _relates_preview  # noqa: E402
from atlas_cli.commands.validate import (  # noqa: E402
    _bad_relation_ref,
    _check_internal_links,
    _has_kind,
    _relation_path_escapes,
)
from atlas_cli.commands.memory_migrate import _converted_frame_text  # noqa: E402
from test_memory_layers import init_legacy, write_index, write_page  # noqa: E402
from atlas_cli.core.projection import _edges_from_meta  # noqa: E402


def run(args: list[str], cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env.setdefault("GIT_AUTHOR_NAME", "Atlas Test")
    env.setdefault("GIT_AUTHOR_EMAIL", "atlas@example.invalid")
    env.setdefault("GIT_COMMITTER_NAME", "Atlas Test")
    env.setdefault("GIT_COMMITTER_EMAIL", "atlas@example.invalid")
    return subprocess.run(
        [sys.executable, str(ATLAS), *args],
        cwd=cwd or ROOT,
        text=True,
        capture_output=True,
        env=env,
    )


def git(repo: Path, args: list[str]) -> None:
    env = os.environ.copy()
    env["GIT_AUTHOR_NAME"] = "Atlas Test"
    env["GIT_AUTHOR_EMAIL"] = "atlas@example.invalid"
    env["GIT_COMMITTER_NAME"] = "Atlas Test"
    env["GIT_COMMITTER_EMAIL"] = "atlas@example.invalid"
    proc = subprocess.run(["git", *args], cwd=repo, text=True, capture_output=True, env=env)
    if proc.returncode != 0:
        raise RuntimeError(f"git {args}: {proc.stderr}")


def symlink_exclude_refused(tmp: Path, failures: list[str]) -> None:
    store = tmp / "symlink-exclude"
    init = run(["init", "--root", str(store), "--json"])
    if init.returncode != 0:
        failures.append(f"symlink exclude init failed: {init.stderr}")
        return
    git(store, ["init", "-b", "main"])
    outside = tmp / "outside-exclude"
    outside.write_text("keep\n", encoding="utf-8")
    raw = subprocess.run(
        ["git", "rev-parse", "--git-path", "info/exclude"],
        cwd=store,
        text=True,
        capture_output=True,
        check=True,
    ).stdout.strip()
    exclude = Path(raw)
    if not exclude.is_absolute():
        exclude = store / exclude
    exclude.parent.mkdir(parents=True, exist_ok=True)
    if exclude.exists() or exclude.is_symlink():
        exclude.unlink()
    exclude.symlink_to(outside)
    from atlas_cli.core.ignore_guard import ensure_prune_lock_ignored

    result = ensure_prune_lock_ignored(store)
    if result.status != "failed" or outside.read_text(encoding="utf-8") != "keep\n" or exclude.is_symlink() is False:
        failures.append(f"symlinked info/exclude was followed: {result}")
    else:
        print("[PASS] prune ignore refuses a symlinked info/exclude")


def symlinked_info_refused(tmp: Path, failures: list[str]) -> None:
    store = tmp / "symlink-info"
    init = run(["init", "--root", str(store), "--json"])
    if init.returncode != 0:
        failures.append(f"symlink info init failed: {init.stderr}")
        return
    git(store, ["init", "-b", "main"])
    raw = subprocess.run(
        ["git", "rev-parse", "--absolute-git-dir"],
        cwd=store,
        text=True,
        capture_output=True,
        check=True,
    ).stdout.strip()
    info = Path(raw) / "info"
    outside = tmp / "outside-info"
    outside.mkdir()
    (outside / "exclude").write_text("keep\n", encoding="utf-8")
    if info.is_symlink():
        info.unlink()
    elif info.exists():
        shutil.rmtree(info)
    info.symlink_to(outside, target_is_directory=True)
    from atlas_cli.core.ignore_guard import ensure_prune_lock_ignored

    result = ensure_prune_lock_ignored(store)
    followed = (outside / "exclude").read_text(encoding="utf-8") != "keep\n"
    if result.status != "failed" or followed or not info.is_symlink():
        failures.append(f"symlinked info directory was followed: {result}")
    else:
        print("[PASS] prune ignore refuses a symlinked info directory")


def nofollow_missing_refused(tmp: Path, failures: list[str]) -> None:
    store = tmp / "nofollow-missing"
    init = run(["init", "--root", str(store), "--json"])
    if init.returncode != 0:
        failures.append(f"nofollow missing init failed: {init.stderr}")
        return
    git(store, ["init", "-b", "main"])
    raw = subprocess.run(
        ["git", "rev-parse", "--git-path", "info/exclude"],
        cwd=store,
        text=True,
        capture_output=True,
        check=True,
    ).stdout.strip()
    exclude = Path(raw)
    if not exclude.is_absolute():
        exclude = store / exclude
    exclude.parent.mkdir(parents=True, exist_ok=True)
    exclude.write_text("keep\n", encoding="utf-8")
    from atlas_cli.core.ignore_guard import ensure_prune_lock_ignored

    saved = getattr(os, "O_NOFOLLOW", None)
    try:
        if saved is not None:
            delattr(os, "O_NOFOLLOW")
        result = ensure_prune_lock_ignored(store)
    finally:
        if saved is not None:
            os.O_NOFOLLOW = saved
    if (
        result.status != "failed"
        or "O_NOFOLLOW" not in (result.reason or "")
        or exclude.read_text(encoding="utf-8") != "keep\n"
    ):
        failures.append(f"missing O_NOFOLLOW should refuse exclude: {result}")
    else:
        print("[PASS] prune ignore refuses info/exclude without O_NOFOLLOW")


def tracked_lock_refused(tmp: Path, failures: list[str]) -> None:
    store = tmp / "tracked-lock"
    init = run(["init", "--root", str(store), "--json"])
    if init.returncode != 0:
        failures.append(f"tracked lock init failed: {init.stderr}")
        return
    git(store, ["init", "-b", "main"])
    lock = store / ".atlas-ref-prune.lock"
    lock.write_text("lock\n", encoding="utf-8")
    git(store, ["add", "--", ".atlas-ref-prune.lock"])
    from atlas_cli.core.ignore_guard import ensure_prune_lock_ignored

    result = ensure_prune_lock_ignored(store)
    if result.status != "failed" or "tracked" not in (result.reason or ""):
        failures.append(f"tracked prune lock should be refused: {result}")
    else:
        print("[PASS] prune refuses a tracked lock")


def missing_directory_flag_refused(tmp: Path, failures: list[str]) -> None:
    saved = getattr(os, "O_DIRECTORY", None)
    try:
        if saved is not None:
            delattr(os, "O_DIRECTORY")
        try:
            _open_store_parent(tmp, "living.md")
        except RefError as exc:
            if "O_DIRECTORY" not in str(exc):
                failures.append(f"missing O_DIRECTORY refusal was unclear: {exc}")
            else:
                print("[PASS] missing O_DIRECTORY is a refusal")
        else:
            failures.append("missing O_DIRECTORY did not refuse")
    finally:
        if saved is not None:
            os.O_DIRECTORY = saved


def hyphen_path_is_store_relative(tmp: Path, failures: list[str]) -> None:
    root = tmp / "hyphen-path"
    root.mkdir()
    escaped = _relation_path_escapes(root, "-note.md")
    absolute = _relation_path_escapes(root, "/note.md")
    try:
        rel = ref_mod._store_rel(root, "-note.md")
    except RefError as exc:
        failures.append(f"leading hyphen path was rejected: {exc}")
        return
    if escaped or not absolute or rel != "-note.md":
        failures.append(f"leading hyphen should be a store path: escapes={escaped} absolute={absolute} rel={rel}")
    else:
        print("[PASS] a leading hyphen is a store path")


def bare_marker_is_retargeted(failures: list[str]) -> None:
    text = "---\nrelates_to:\n  -\n    path: dead.md\n    kind: related\n---\n\nbody\n"
    updated, count = rewrite_relates_to(text, {"dead.md"}, "summary.md", False)
    from atlas_optimise import _history_path_lines

    history = _history_path_lines(text)
    path_line = next(i for i, line in enumerate(text.splitlines(True)) if "path: dead.md" in line)
    if count != 1 or "dead.md" in updated or "path: summary.md" not in updated or path_line in history:
        failures.append(
            f"bare list marker was not a live edge: count={count} history={history} text={updated}"
        )
    else:
        print("[PASS] a bare list marker is a live relation")


def linked_worktree_exclude(tmp: Path, failures: list[str]) -> None:
    store = tmp / "worktree-main"
    init = run(["init", "--root", str(store), "--json"])
    if init.returncode != 0:
        failures.append(f"linked worktree init failed: {init.stderr}")
        return
    git(store, ["init", "-b", "main"])
    git(store, ["add", "-A"])
    git(store, ["commit", "-m", "init"])
    linked = tmp / "worktree-link"
    git(store, ["worktree", "add", "--detach", str(linked), "HEAD"])
    from atlas_cli.core.ignore_guard import ensure_prune_lock_ignored

    result = ensure_prune_lock_ignored(linked)
    if result.status == "failed":
        failures.append(f"linked worktree exclude was refused: {result}")
    else:
        print("[PASS] prune exclude works in a linked worktree")


def fifo_lock_refused(tmp: Path, failures: list[str]) -> None:
    store = tmp / "fifo-lock"
    store.mkdir()
    os.mkfifo(store / ".atlas-ref-prune.lock")
    env = os.environ.copy()
    env["PYTHONPATH"] = str(ROOT / "scripts")
    script = (
        "import sys\n"
        "from pathlib import Path\n"
        "from atlas_cli.commands.refcmd import RefError, _open_prune_lock\n"
        "try:\n"
        "    fd = _open_prune_lock(Path(sys.argv[1]))\n"
        "except RefError as exc:\n"
        "    if 'non-regular' not in str(exc):\n"
        "        raise SystemExit('unclear refusal: ' + str(exc))\n"
        "    raise SystemExit(0)\n"
        "else:\n"
        "    raise SystemExit('opened fifo lock fd=' + str(fd))\n"
    )
    try:
        proc = subprocess.run(
            [sys.executable, "-c", script, str(store)],
            cwd=ROOT,
            env=env,
            text=True,
            capture_output=True,
            timeout=5,
        )
    except subprocess.TimeoutExpired:
        failures.append("fifo prune lock hung")
        return
    if proc.returncode != 0 or not stat.S_ISFIFO(os.stat(store / ".atlas-ref-prune.lock").st_mode):
        failures.append(f"fifo prune lock was not refused: {proc.stdout} {proc.stderr}")
    else:
        print("[PASS] prune refuses a fifo lock")


def fifo_exclude_refused(tmp: Path, failures: list[str]) -> None:
    store = tmp / "fifo-exclude"
    init = run(["init", "--root", str(store), "--json"])
    if init.returncode != 0:
        failures.append(f"fifo exclude init failed: {init.stderr}")
        return
    git(store, ["init", "-b", "main"])
    raw = subprocess.run(
        ["git", "rev-parse", "--git-path", "info/exclude"],
        cwd=store,
        text=True,
        capture_output=True,
        check=True,
    ).stdout.strip()
    exclude = Path(raw)
    if not exclude.is_absolute():
        exclude = store / exclude
    exclude.parent.mkdir(parents=True, exist_ok=True)
    if exclude.exists() or exclude.is_symlink():
        exclude.unlink()
    os.mkfifo(exclude)
    env = os.environ.copy()
    env["PYTHONPATH"] = str(ROOT / "scripts")
    script = (
        "import sys\n"
        "from pathlib import Path\n"
        "from atlas_cli.core.ignore_guard import ensure_prune_lock_ignored\n"
        "result = ensure_prune_lock_ignored(Path(sys.argv[1]))\n"
        "if result.status != 'failed':\n"
        "    raise SystemExit('status=' + result.status)\n"
        "raise SystemExit(0)\n"
    )
    try:
        proc = subprocess.run(
            [sys.executable, "-c", script, str(store)],
            cwd=ROOT,
            env=env,
            text=True,
            capture_output=True,
            timeout=5,
        )
    except subprocess.TimeoutExpired:
        failures.append("fifo info/exclude hung")
        return
    if proc.returncode != 0 or not stat.S_ISFIFO(os.stat(exclude).st_mode):
        failures.append(f"fifo info/exclude was not refused: {proc.stdout} {proc.stderr}")
    else:
        print("[PASS] prune ignore refuses a fifo info/exclude")


def directory_fsync_failure_is_not_success(tmp: Path, failures: list[str]) -> None:
    store = tmp / "fsync-dir"
    store.mkdir()
    (store / "living.md").write_bytes(b"old\n")
    real = os.fsync

    def boom(fd: int) -> None:
        if stat.S_ISDIR(os.fstat(fd).st_mode):
            raise OSError(errno.EIO, "dir fsync failed")
        real(fd)

    os.fsync = boom
    try:
        try:
            ref_mod._rewrite_store(store, "living.md", b"new\n", expected=b"old\n")
        except (RefError, RewriteInstalled):
            print("[PASS] directory fsync failure is not a successful rewrite")
        else:
            failures.append("directory fsync failure reported a successful rewrite")
    finally:
        os.fsync = real


def empty_ref_not_rewritten(tmp: Path, failures: list[str]) -> None:
    store = tmp / "empty-ref"
    init = run(["init", "--root", str(store), "--json"])
    if init.returncode != 0:
        failures.append(f"empty ref init failed: {init.stderr}")
        return
    git(store, ["init", "-b", "main"])
    prose = "This page keeps enough prose that compile does not treat it as a link list."
    (store / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
    (store / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
    living = store / "living.md"
    living.write_text(
        page(
            "Living",
            "relates_to:\n"
            "  - path: dead.md\n"
            "    kind: related\n"
            '    ref: ""\n'
            "  - path: dead.md\n"
            "    kind: related\n"
            "    ref: 0\n",
            prose,
        ),
        encoding="utf-8",
    )
    git(store, ["add", "."])
    git(store, ["commit", "-m", "empty ref history"])
    before = living.read_text(encoding="utf-8")
    dead_before = (store / "dead.md").read_text(encoding="utf-8")
    pruned = run(
        [
            "ref",
            "prune",
            "--summary",
            "summary.md",
            "--drop",
            "dead.md",
            "--ref",
            "HEAD",
            "--kind",
            "derived_from",
            "--root",
            str(store),
            "--json",
        ]
    )
    after = living.read_text(encoding="utf-8")
    if (
        pruned.returncode == 0
        or after != before
        or "summary.md" in after
        or (store / "dead.md").read_text(encoding="utf-8") != dead_before
    ):
        failures.append(f"empty or non-string ref should stay history: {pruned.stdout}\n{after}")
    else:
        print("[PASS] prune does not rewrite an empty or non-string ref")


def present_ref_is_history(failures: list[str]) -> None:
    for value, version in (("", "1.0"), (0, "2.0")):
        meta = {"relates_to": [{"path": "hub.md", "kind": "implements", "ref": value}]}
        if _has_kind(meta, "implements"):
            failures.append(f"present ref {value!r} satisfied a live kind")
            return
        converted = _converted_frame_text(
            {
                "type": "frame",
                "title": "Empty history",
                "relates_to": [{"path": "notes/old.gist.md", "kind": "related", "ref": value}],
            },
            "\n\n## Content\n\nBody.\n",
            ["notes/old.gist.md"],
            version,
        )
        if converted.count("path: notes/old.gist.md") < 2:
            failures.append(f"present ref {value!r} suppressed the live gist link:\n{converted}")
            return
    updated, _changes = rewrite_relates_to(
        "---\nrelates_to: [{path: dead.md, kind: related, confidence: 1}]\n---\n\nBody.\n",
        {"dead.md"},
        "summary.md",
        False,
    )
    if "path: summary.md" not in updated or "confidence: 1" not in updated:
        failures.append(f"numeric relation field was not preserved: {updated}")
        return
    print("[PASS] present ref stays history and extra scalars are kept")


def rename_symbol_and_short_write(tmp: Path, failures: list[str]) -> None:
    class _NoRename:
        pass

    real_cdll = ref_mod.ctypes.CDLL
    real_system = ref_mod.platform.system
    try:
        ref_mod.ctypes.CDLL = lambda *args, **kwargs: _NoRename()
        ref_mod.platform.system = lambda: "Linux"
        try:
            ref_mod._renameat_flag(0, "a", "b", 1)
        except RefError as exc:
            refused = "atomic rename" in str(exc)
        except AttributeError:
            refused = False
        else:
            refused = False
    finally:
        ref_mod.ctypes.CDLL = real_cdll
        ref_mod.platform.system = real_system
    if not refused:
        failures.append("missing renameat2 should be a refusal")
        return
    store = tmp / "short-write"
    init = run(["init", "--root", str(store), "--json"])
    if init.returncode != 0:
        failures.append(f"short write init failed: {init.stderr}")
        return
    git(store, ["init", "-b", "main"])
    from atlas_cli.core import ignore_guard

    real_write = os.write

    def short_write(fd, data):
        if not data:
            return 0
        return real_write(fd, data[:1])

    ignore_guard.os.write = short_write
    try:
        added = ignore_guard.ensure_prune_lock_ignored(store)
    finally:
        ignore_guard.os.write = real_write
    raw = subprocess.run(
        ["git", "rev-parse", "--git-path", "info/exclude"],
        cwd=store,
        text=True,
        capture_output=True,
        check=True,
    ).stdout.strip()
    exclude = Path(raw)
    if not exclude.is_absolute():
        exclude = store / exclude
    body = exclude.read_text(encoding="utf-8") if exclude.is_file() else ""
    if added.status != "ignored_added" or ".atlas-ref-prune.lock\n" not in body:
        failures.append(f"short exclude write was not completed: {added} {body!r}")
        return
    other = tmp / "zero-write"
    other_init = run(["init", "--root", str(other), "--json"])
    if other_init.returncode != 0:
        failures.append(f"zero write init failed: {other_init.stderr}")
        return
    git(other, ["init", "-b", "main"])

    def zero_write(fd, data):
        return 0

    ignore_guard.os.write = zero_write
    try:
        failed = ignore_guard.ensure_prune_lock_ignored(other)
    finally:
        ignore_guard.os.write = real_write
    if failed.status != "failed":
        failures.append(f"zero-byte exclude write should fail: {failed}")
        return
    print("[PASS] missing rename symbol and short exclude writes fail closed")


def contract_file(root: Path) -> Path:
    for name in ("CONTRACT.json", "SCHEMA.json"):
        path = root / name
        if path.is_file():
            return path
    raise FileNotFoundError(f"no contract file in {root}")


def page(title: str, relates: str, body: str) -> str:
    return (
        "---\n"
        "type: document\n"
        f"title: {title}\n"
        "created: 2026-09-27\n"
        f"{relates}"
        "---\n\n"
        "## Content\n\n"
        f"{body}\n"
    )


def historical_summary_refused(tmp: Path, failures: list[str]) -> None:
    store = tmp / "historical-summary"
    init = run(["init", "--root", str(store), "--json"])
    if init.returncode != 0:
        failures.append(f"historical summary init failed: {init.stderr}")
        return
    git(store, ["init", "-b", "main"])
    contract = contract_file(store)
    schema = json.loads(contract.read_text(encoding="utf-8"))
    schema.setdefault("structure", {})["staging_dir"] = "drafts"
    contract.write_text(json.dumps(schema), encoding="utf-8")
    prose = "This page keeps enough prose that compile does not treat it as a link list."
    (store / "drafts").mkdir()
    summary = store / "drafts" / "summary.md"
    summary.write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
    (store / "drafts" / "index.md").write_text(page("Index", "relates_to: []\n", prose), encoding="utf-8")
    (store / "note.md").write_text(page("Note", "relates_to: []\n", prose), encoding="utf-8")
    git(store, ["add", contract.name, "drafts", "note.md"])
    git(store, ["commit", "-m", "drafts was staging"])
    old = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=store, text=True, capture_output=True, check=True
    ).stdout.strip()
    schema["structure"]["staging_dir"] = "staging"
    contract.write_text(json.dumps(schema), encoding="utf-8")
    git(store, ["add", contract.name])
    git(store, ["commit", "-m", "staging renamed"])
    before = summary.read_text(encoding="utf-8")
    pruned = run(
        [
            "ref",
            "prune",
            "--summary",
            "drafts/summary.md",
            "--drop",
            "note.md",
            "--ref",
            old,
            "--kind",
            "derived_from",
            "--root",
            str(store),
            "--json",
        ]
    )
    if (
        pruned.returncode == 0
        or "managed" not in pruned.stdout
        or summary.read_text(encoding="utf-8") != before
        or not (store / "note.md").is_file()
    ):
        failures.append(f"historical staging summary should be refused: {pruned.stdout}")
    else:
        print("[PASS] prune refuses a summary that was historically managed")


def unwritable_exclude_aborts(tmp: Path, failures: list[str]) -> None:
    store = tmp / "unwritable-exclude"
    init = run(["init", "--root", str(store), "--json"])
    if init.returncode != 0:
        failures.append(f"unwritable exclude init failed: {init.stderr}")
        return
    git(store, ["init", "-b", "main"])
    prose = "This page keeps enough prose that compile does not treat it as a link list."
    (store / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
    (store / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
    (store / "living.md").write_text(
        page("Living", "relates_to:\n  - path: dead.md\n    kind: related\n", f"See [dead](dead.md). {prose}"),
        encoding="utf-8",
    )
    git(store, ["add", "."])
    git(store, ["commit", "-m", "pages"])
    raw = subprocess.run(
        ["git", "rev-parse", "--git-path", "info/exclude"],
        cwd=store,
        text=True,
        capture_output=True,
        check=True,
    ).stdout.strip()
    exclude = Path(raw)
    if not exclude.is_absolute():
        exclude = store / exclude
    exclude.parent.mkdir(parents=True, exist_ok=True)
    exclude.write_text("keep\n", encoding="utf-8")
    os.chmod(exclude, 0o444)
    before = (store / "dead.md").read_text(encoding="utf-8")
    pruned = run(
        [
            "ref",
            "prune",
            "--summary",
            "summary.md",
            "--drop",
            "dead.md",
            "--ref",
            "HEAD",
            "--kind",
            "derived_from",
            "--root",
            str(store),
            "--json",
        ]
    )
    if (
        pruned.returncode == 0
        or "not excluded" not in pruned.stdout
        or (store / ".atlas-ref-prune.lock").exists()
        or (store / "dead.md").read_text(encoding="utf-8") != before
        or exclude.read_text(encoding="utf-8") != "keep\n"
    ):
        failures.append(f"unwritable exclude should abort before the lock: {pruned.stdout}")
    else:
        print("[PASS] prune aborts before creating a lock when exclude cannot be updated")


def _scenario_contract() -> None:
    scenario = ROOT / "references/scenarios/git-ref-time-travel-adversarial-v1.yaml"
    text = scenario.read_text(encoding="utf-8")
    required = (
        "id: git-ref-time-travel-adversarial-v1",
        "id: compile-fence",
        "id: tip-exclusion",
        "id: history-recovery",
        "Absent ref is tip",
        "does not satisfy a live",
        "atlas ref show",
    )
    missing = [item for item in required if item not in text]
    if missing:
        raise AssertionError(f"scenario contract missing {missing}")


def main() -> int:
    failures: list[str] = []
    _scenario_contract()
    tmp = Path(tempfile.mkdtemp(prefix="atlas-ref-"))
    try:
        symlink_exclude_refused(tmp, failures)
        symlinked_info_refused(tmp, failures)
        nofollow_missing_refused(tmp, failures)
        tracked_lock_refused(tmp, failures)
        missing_directory_flag_refused(tmp, failures)
        hyphen_path_is_store_relative(tmp, failures)
        bare_marker_is_retargeted(failures)
        linked_worktree_exclude(tmp, failures)
        fifo_lock_refused(tmp, failures)
        fifo_exclude_refused(tmp, failures)
        directory_fsync_failure_is_not_success(tmp, failures)
        empty_ref_not_rewritten(tmp, failures)
        present_ref_is_history(failures)
        rename_symbol_and_short_write(tmp, failures)
        historical_summary_refused(tmp, failures)
        unwritable_exclude_aborts(tmp, failures)
        store = tmp / "store"
        init = run(["init", "--root", str(store), "--json"])
        if init.returncode != 0:
            print(f"[FAIL] init: {init.stderr}")
            return 1

        missing = store / "missing-target.md"
        missing.write_text(
            page(
                "Missing target",
                "relates_to:\n  - path: gone.md\n    kind: related\n",
                "Tip edge to a page that is not on HEAD.",
            ),
            encoding="utf-8",
        )
        broken = run(["compile", "--root", str(store), "--json"])
        try:
            broken_payload = json.loads(broken.stdout)
        except json.JSONDecodeError:
            broken_payload = {}
        broken_msgs = [item.get("msg", "") for item in broken_payload.get("critical", [])]
        if broken.returncode == 0 or not any("gone.md" in msg for msg in broken_msgs):
            failures.append(f"missing tip target should fail compile: {broken.stdout} {broken.stderr}")
        else:
            print("[PASS] missing tip target without ref fails compile")

        missing.write_text(
            page(
                "Missing target",
                "relates_to:\n  - path: gone.md\n    kind: related\n    ref: not-a-rev\n",
                "History edge. Compile must not call git.",
            ),
            encoding="utf-8",
        )
        fenced = run(["compile", "--root", str(store), "--json"])
        try:
            fenced_payload = json.loads(fenced.stdout)
        except json.JSONDecodeError:
            fenced_payload = {}
        fenced_critical = fenced_payload.get("critical") or []
        link_critical = [
            item for item in fenced_critical if item.get("id") in {"relates_to", "internal_links"}
        ]
        if link_critical:
            failures.append(f"ref edge should not require HEAD or git: {link_critical}")
        else:
            print("[PASS] ref edge skips HEAD existence and does not resolve git")

        edges = _edges_from_meta(
            {
                "relates_to": [
                    {"path": "keep.md", "kind": "related"},
                    {"path": "gone.md", "kind": "related", "ref": "not-a-rev"},
                ]
            }
        )
        if edges != [{"target": "keep.md", "kind": "related", "direction": "outgoing"}]:
            failures.append(f"projection should omit ref edges: {edges}")
        else:
            print("[PASS] projection omits ref edges")

        blank = store / "blank-ref.md"
        blank.write_text(
            page(
                "Blank ref",
                "relates_to:\n  - path: gone.md\n    kind: related\n    ref: 'has space'\n",
                "Malformed relation ref.",
            ),
            encoding="utf-8",
        )
        bad_ref = run(["compile", "--root", str(store), "--json"])
        bad_payload = json.loads(bad_ref.stdout)
        if not any("ref must be" in item.get("msg", "") for item in bad_payload.get("critical", [])):
            failures.append(f"whitespace ref should fail compile: {bad_payload.get('critical')}")
        else:
            print("[PASS] whitespace ref fails compile")
        blank.write_text(
            page(
                "Range ref",
                "relates_to:\n  - path: gone.md\n    kind: related\n    ref: HEAD..HEAD\n",
                "A revision range is not a history rev.",
            ),
            encoding="utf-8",
        )
        range_ref = run(["compile", "--root", str(store), "--json"])
        range_payload = json.loads(range_ref.stdout) if range_ref.stdout else {}
        if not any("ref must be" in item.get("msg", "") for item in range_payload.get("critical", [])):
            failures.append(f"revision range should fail compile: {range_payload.get('critical')}")
        else:
            print("[PASS] revision range fails compile")
        blank.unlink()
        missing.unlink()

        git(store, ["init", "-b", "main"])
        git(store, ["add", "."])
        git(store, ["commit", "-m", "init without trial"])
        empty = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=store,
            text=True,
            capture_output=True,
            check=True,
        ).stdout.strip()

        (store / "dead.md").write_text(
            page("Dead trial", "relates_to: []\n", "Trial body that must leave tip."),
            encoding="utf-8",
        )
        (store / "summary.md").write_text(
            page(
                "Terminate summary",
                "relates_to: []\n",
                "Why the trial ended. The frame closed after the claim failed.",
            ),
            encoding="utf-8",
        )
        (store / "living.md").write_text(
            page(
                "Living",
                "relates_to:\n  - path: dead.md\n    kind: implements\n",
                "See [the trial](dead.md). The living page keeps enough prose that compile does not treat it as a link list.",
            ),
            encoding="utf-8",
        )
        notes = store / "notes"
        notes.mkdir()
        (notes / "index.md").write_text("# Notes\n\n- [trial](../dead.md)\n", encoding="utf-8")
        (notes / "other.md").write_text(
            page(
                "Other",
                "relates_to:\n  - path: dead.md\n    kind: related\n    ref: already-history\n",
                "Keep [history edge](../dead.md) body link, but frontmatter ref stays. This page keeps enough prose.",
            ),
            encoding="utf-8",
        )
        git(store, ["add", "."])
        git(store, ["commit", "-m", "trial"])

        escaped = run(["ref", "show", "../secret.md", "--ref", "HEAD", "--root", str(store), "--json"])
        if escaped.returncode == 0:
            failures.append(f"show should refuse path escape: {escaped.stdout}")
        else:
            print("[PASS] show refuses path escape")

        shown = run(["ref", "show", "dead.md", "--ref", "HEAD", "--root", str(store), "--json"])
        shown_payload = json.loads(shown.stdout)
        if shown.returncode != 0 or "Trial body" not in shown_payload.get("content", ""):
            failures.append(f"show should print the historical page: {shown.stdout} {shown.stderr}")
        else:
            print("[PASS] show prints path at rev")

        refuse_summary = run(
            [
                "ref",
                "prune",
                "--summary",
                "summary.md",
                "--drop",
                "summary.md",
                "--ref",
                "HEAD",
                "--kind",
                "derived_from",
                "--root",
                str(store),
                "--json",
            ]
        )
        if refuse_summary.returncode == 0 or not (store / "summary.md").is_file():
            failures.append(f"prune should refuse dropping the summary: {refuse_summary.stdout}")
        else:
            print("[PASS] prune refuses dropping the summary")

        refuse_rev = run(
            [
                "ref",
                "prune",
                "--summary",
                "summary.md",
                "--drop",
                "dead.md",
                "--ref",
                empty,
                "--kind",
                "derived_from",
                "--root",
                str(store),
                "--json",
            ]
        )
        if refuse_rev.returncode == 0 or not (store / "dead.md").is_file():
            failures.append(f"prune should refuse a rev that lacks the blob: {refuse_rev.stdout}")
        else:
            print("[PASS] prune refuses a rev that lacks the blob")

        pruned = run(
            [
                "ref",
                "prune",
                "--summary",
                "summary.md",
                "--drop",
                "dead.md",
                "--ref",
                "HEAD",
                "--kind",
                "derived_from",
                "--root",
                str(store),
                "--json",
            ]
        )
        if pruned.returncode != 0:
            failures.append(f"prune failed: {pruned.stdout} {pruned.stderr}")
        else:
            living = (store / "living.md").read_text(encoding="utf-8")
            summary = (store / "summary.md").read_text(encoding="utf-8")
            other = (store / "notes" / "other.md").read_text(encoding="utf-8")
            notes_index = (store / "notes" / "index.md").read_text(encoding="utf-8")
            ok = (
                not (store / "dead.md").exists()
                and "path: summary.md" in living
                and "kind: implements" in living
                and "ref:" not in living
                and "[the trial](summary.md)" in living
                and "path: dead.md" in summary
                and "kind: derived_from" in summary
                and "ref:" in summary
                and "ref: already-history" in other
                and "path: dead.md" in other
                and "summary.md" in notes_index
                and "dead.md" not in notes_index
                and "../summary.md" in other
                and "../dead.md" not in other
            )
            compiled = run(["compile", "--root", str(store), "--json"])
            compiled_payload = json.loads(compiled.stdout) if compiled.stdout else {}
            link_critical = [
                item
                for item in compiled_payload.get("critical", [])
                if item.get("id") in {"relates_to", "internal_links"}
            ]
            if link_critical:
                failures.append(f"prune left broken tip links: {link_critical}")
            if not ok:
                failures.append(
                    "prune rewrite mismatch\n"
                    f"living:\n{living}\nsummary:\n{summary}\nother:\n{other}\nindex:\n{notes_index}"
                )
            else:
                print("[PASS] prune retargets tip links and writes summary ref edges")
                print("[PASS] compile has no broken tip links after prune")
            lock_ignored = subprocess.run(
                ["git", "check-ignore", "-q", "--", ".atlas-ref-prune.lock"],
                cwd=store,
            )
            lock_status = subprocess.run(
                ["git", "status", "--short", "--", ".atlas-ref-prune.lock"],
                cwd=store,
                text=True,
                capture_output=True,
            )
            if (
                lock_ignored.returncode != 0
                or lock_status.stdout.strip()
                or not (store / ".atlas-ref-prune.lock").is_file()
            ):
                failures.append(
                    f"prune lock should be ignored: status={lock_status.stdout!r} code={lock_ignored.returncode}"
                )
            else:
                print("[PASS] prune lock is excluded from git")

        escaped = store / "escaped.md"
        escaped.write_text(
            page(
                "Escaped history",
                "relates_to:\n  - path: ../../outside.md\n    kind: related\n    ref: abcdef\n",
                "History path must stay inside the store.",
            ),
            encoding="utf-8",
        )
        escape_run = run(["compile", "--root", str(store), "--json"])
        escape_payload = json.loads(escape_run.stdout) if escape_run.stdout else {}
        if not any("escapes store root" in item.get("msg", "") for item in escape_payload.get("critical", [])):
            failures.append(f"history path should not escape the store: {escape_payload.get('critical')}")
        else:
            print("[PASS] history path must stay inside the store")
        escaped.unlink()

        if (
            _bad_relation_ref(123) is None
            or _bad_relation_ref(None) is None
            or _bad_relation_ref("HEAD..HEAD") is None
        ):
            failures.append("non-string ref and revision ranges should be rejected")
        else:
            print("[PASS] non-string ref is rejected")

        converted = _converted_frame_text(
            {
                "type": "frame",
                "title": "History only",
                "relates_to": [
                    {"path": "notes/old.gist.md", "kind": "related", "ref": "abc333"},
                ],
            },
            "\n\n## Content\n\nBody.\n",
            ["notes/old.gist.md"],
            "1.0",
        )
        if converted.count("path: notes/old.gist.md") < 2 or "ref: abc333" not in converted:
            failures.append(f"history edge must not suppress the live gist link:\n{converted}")
        else:
            print("[PASS] frame conversion keeps a live gist link beside a history edge")

        preview = _relates_preview(
            {
                "relates_to": [
                    {"path": "tip.md", "kind": "related"},
                    {"path": "old.md", "kind": "related", "ref": "abc"},
                ]
            }
        )
        if preview != [{"path": "tip.md", "kind": "related"}]:
            failures.append(f"search preview should omit history edges: {preview}")
        else:
            print("[PASS] search preview omits history edges")

        outside = tmp / "outside.md"
        outside.write_text("path: victim.md\n", encoding="utf-8")
        (store / "linked.md").symlink_to(outside)
        (store / "victim.md").write_text(
            page("Victim", "relates_to: []\n", "Named drop."),
            encoding="utf-8",
        )
        (store / "summary-link.md").write_text(
            page(
                "Link summary",
                "relates_to: []\n",
                "Summary for symlink case. This page is a real concept.",
            ),
            encoding="utf-8",
        )
        git(store, ["add", "victim.md", "summary-link.md"])
        git(store, ["commit", "-m", "victim"])
        linked = run(
            [
                "ref",
                "prune",
                "--summary",
                "summary-link.md",
                "--drop",
                "victim.md",
                "--ref",
                "HEAD",
                "--kind",
                "derived_from",
                "--root",
                str(store),
                "--json",
            ]
        )
        if linked.returncode != 0 or "path: victim.md" not in outside.read_text(encoding="utf-8"):
            failures.append(f"prune followed a symlink: {linked.stdout} {outside.read_text(encoding='utf-8')}")
        else:
            print("[PASS] prune does not rewrite symlink pages")

        (store / "dir-drop.md").write_text(
            page("Dir drop", "relates_to: []\n", "Will become a directory."),
            encoding="utf-8",
        )
        git(store, ["add", "dir-drop.md"])
        git(store, ["commit", "-m", "dir drop blob"])
        (store / "dir-drop.md").unlink()
        (store / "dir-drop.md").mkdir()
        before_summary = (store / "summary-link.md").read_text(encoding="utf-8")
        refused_dir = run(
            [
                "ref",
                "prune",
                "--summary",
                "summary-link.md",
                "--drop",
                "dir-drop.md",
                "--ref",
                "HEAD",
                "--kind",
                "derived_from",
                "--root",
                str(store),
                "--json",
            ]
        )
        after_summary = (store / "summary-link.md").read_text(encoding="utf-8")
        if refused_dir.returncode == 0 or after_summary != before_summary or not (store / "dir-drop.md").is_dir():
            failures.append(f"directory drop should refuse before rewrite: {refused_dir.stdout}")
        else:
            print("[PASS] prune refuses a directory drop before writing")

        (store / "again.md").write_text(
            page("Again", "relates_to: []\n", "First wording."),
            encoding="utf-8",
        )
        git(store, ["add", "again.md"])
        git(store, ["commit", "-m", "again first"])
        old_sha = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=store,
            text=True,
            capture_output=True,
            check=True,
        ).stdout.strip()
        (store / "summary-again.md").write_text(
            page(
                "Again summary",
                f"relates_to:\n  - path: again.md\n    kind: derived_from\n    ref: {old_sha}\n",
                "Already has an older history edge. The summary stays a concept page.",
            ),
            encoding="utf-8",
        )
        (store / "again.md").write_text(
            page("Again", "relates_to: []\n", "Second wording."),
            encoding="utf-8",
        )
        git(store, ["add", "again.md", "summary-again.md"])
        git(store, ["commit", "-m", "again second"])
        new_sha = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=store,
            text=True,
            capture_output=True,
            check=True,
        ).stdout.strip()
        second = run(
            [
                "ref",
                "prune",
                "--summary",
                "summary-again.md",
                "--drop",
                "again.md",
                "--ref",
                "HEAD",
                "--kind",
                "derived_from",
                "--root",
                str(store),
                "--json",
            ]
        )
        again_summary = (store / "summary-again.md").read_text(encoding="utf-8")
        if second.returncode != 0 or again_summary.count("path: again.md") < 2 or new_sha not in again_summary or old_sha not in again_summary:
            failures.append(f"distinct history revs should both remain: {second.stdout}\n{again_summary}")
        else:
            print("[PASS] prune keeps a distinct older history rev")

        (store / "shadow.md").write_text(
            page("Shadow", "relates_to: []\n", "A page another list also names."),
            encoding="utf-8",
        )
        git(store, ["add", "shadow.md"])
        git(store, ["commit", "-m", "shadow page"])
        shadow_sha = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=store,
            text=True,
            capture_output=True,
            check=True,
        ).stdout.strip()
        (store / "summary-shadow.md").write_text(
            page(
                "Shadow summary",
                (
                    "sources:\n"
                    "  - path: shadow.md\n"
                    "    kind: derived_from\n"
                    f"    ref: {shadow_sha}\n"
                    "relates_to: []\n"
                ),
                "The same triple outside relates_to must not suppress the history edge.",
            ),
            encoding="utf-8",
        )
        shadow = run(
            [
                "ref",
                "prune",
                "--summary",
                "summary-shadow.md",
                "--drop",
                "shadow.md",
                "--ref",
                "HEAD",
                "--kind",
                "derived_from",
                "--root",
                str(store),
                "--json",
            ]
        )
        shadow_summary = (store / "summary-shadow.md").read_text(encoding="utf-8")
        relates_at = shadow_summary.find("relates_to:")
        sources_at = shadow_summary.find("sources:")
        history_at = shadow_summary.find("path: shadow.md", relates_at)
        if (
            shadow.returncode != 0
            or relates_at < 0
            or sources_at < 0
            or history_at < 0
            or shadow_sha not in shadow_summary[relates_at:]
            or "path: shadow.md" not in shadow_summary[sources_at:relates_at]
        ):
            failures.append(
                f"a matching triple outside relates_to must not suppress the history edge: "
                f"{shadow.stdout}\n{shadow_summary}"
            )
        else:
            print("[PASS] prune writes the history edge despite a matching triple outside relates_to")

        typed = tmp / "typed"
        typed_init = run(["init", "--root", str(typed), "--schema-version", "2.0", "--json"])
        if typed_init.returncode != 0:
            failures.append(f"schema 2.0 init failed: {typed_init.stdout} {typed_init.stderr}")
        else:
            (typed / "numeric-ref.md").write_text(
                page(
                    "Numeric ref",
                    "relates_to:\n  - path: gone.md\n    kind: related\n    ref: 123\n",
                    "YAML integer is not a rev string.",
                ),
                encoding="utf-8",
            )
            numeric = run(["compile", "--root", str(typed), "--json"])
            numeric_payload = json.loads(numeric.stdout) if numeric.stdout else {}
            if not any("git rev string" in item.get("msg", "") for item in numeric_payload.get("critical", [])):
                failures.append(f"numeric ref should fail schema 2.0 compile: {numeric_payload.get('critical')}")
            else:
                print("[PASS] schema 2.0 rejects a numeric ref")

        inline = tmp / "inline"
        inline_init = run(["init", "--root", str(inline), "--schema-version", "2.0", "--json"])
        if inline_init.returncode != 0:
            failures.append(f"inline store init failed: {inline_init.stdout} {inline_init.stderr}")
        else:
            git(inline, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (inline / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (inline / "other.md").write_text(page("Other", "relates_to: []\n", prose), encoding="utf-8")
            (inline / "living.md").write_text(
                page(
                    "Living",
                    "relates_to: [{path: dead.md, kind: related}]\n",
                    f"See [dead](dead.md). {prose}",
                ),
                encoding="utf-8",
            )
            (inline / "summary.md").write_text(
                page(
                    "Summary",
                    "relates_to: [{path: other.md, kind: related}]\n",
                    f"Why this frame failed. {prose}",
                ),
                encoding="utf-8",
            )
            git(inline, ["add", contract_file(inline).name, "dead.md", "other.md", "living.md", "summary.md"])
            git(inline, ["commit", "-m", "inline relations"])
            inline_prune = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(inline),
                    "--json",
                ]
            )
            living = (inline / "living.md").read_text(encoding="utf-8")
            summary = (inline / "summary.md").read_text(encoding="utf-8")
            compiled = run(["compile", "--root", str(inline), "--json"])
            compiled_ok = compiled.returncode == 0 and '"ok": true' in compiled.stdout
            if (
                inline_prune.returncode != 0
                or "path: dead.md" in living
                or "path: summary.md" not in living
                or summary.count("relates_to:") != 1
                or "path: dead.md" not in summary
                or "path: other.md" not in summary
                or not compiled_ok
            ):
                failures.append(
                    f"inline relates_to was not rewritten as one list: {inline_prune.stdout}\n{living}\n{summary}\n{compiled.stdout}"
                )
            else:
                print("[PASS] prune rewrites an inline relates_to list")

            (inline / "victim.md").write_text(page("Victim", "relates_to: []\n", "Must survive."), encoding="utf-8")
            git(inline, ["add", "victim.md"])
            git(inline, ["commit", "-m", "victim blob"])
            (inline / "alias.md").symlink_to("victim.md")
            before_victim = (inline / "victim.md").read_text(encoding="utf-8")
            alias_drop = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "alias.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(inline),
                    "--json",
                ]
            )
            if (
                alias_drop.returncode == 0
                or not (inline / "victim.md").is_file()
                or (inline / "victim.md").read_text(encoding="utf-8") != before_victim
                or "refusing to follow symlink" not in alias_drop.stdout
            ):
                failures.append(f"in-store symlink drop should be refused: {alias_drop.stdout}")
            else:
                print("[PASS] prune refuses an in-store symlink drop")

        guarded = tmp / "guarded"
        guarded_init = run(["init", "--root", str(guarded), "--json"])
        if guarded_init.returncode != 0:
            failures.append(f"guarded store init failed: {guarded_init.stdout} {guarded_init.stderr}")
        else:
            git(guarded, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (guarded / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (guarded / "living.md").write_text(
                page("Living", "relates_to:\n  - path: dead.md\n    kind: related\n", f"See [dead](dead.md). {prose}"),
                encoding="utf-8",
            )
            summary_name = "sum:mary.md"
            (guarded / summary_name).write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (guarded / "notes.txt").write_text("not a page\n", encoding="utf-8")
            (guarded / "templates" / "foo.md").write_text(page("Template", "relates_to: []\n", prose), encoding="utf-8")
            git(guarded, ["add", "."])
            git(guarded, ["commit", "-m", "guarded fixtures"])

            quoted = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    summary_name,
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(guarded),
                    "--json",
                ]
            )
            living = (guarded / "living.md").read_text(encoding="utf-8")
            summary = (guarded / summary_name).read_text(encoding="utf-8")
            if quoted.returncode != 0 or 'path: "sum:mary.md"' not in living or "path: dead.md" not in summary:
                failures.append(f"YAML-special summary path was not quoted: {quoted.stdout}\n{living}\n{summary}")
            else:
                print("[PASS] prune quotes a YAML-special summary path")

            (guarded / "staging").mkdir(exist_ok=True)
            (guarded / "staging" / "foo.md").write_text(page("Staged", "relates_to: []\n", prose), encoding="utf-8")
            (guarded / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            not_md = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "notes.txt",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(guarded),
                    "--json",
                ]
            )
            if not_md.returncode == 0 or not (guarded / "dead.md").is_file() or "eligible" not in not_md.stdout:
                failures.append(f"non-markdown summary should be refused: {not_md.stdout}")
            else:
                print("[PASS] prune refuses a non-markdown summary")

            managed_summary = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "templates/foo.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(guarded),
                    "--json",
                ]
            )
            managed_drop = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    summary_name,
                    "--drop",
                    "staging/foo.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(guarded),
                    "--json",
                ]
            )
            if (
                managed_summary.returncode == 0
                or managed_drop.returncode == 0
                or not (guarded / "dead.md").is_file()
                or not (guarded / "staging" / "foo.md").is_file()
                or "Atlas-managed" not in managed_summary.stdout
                or "Atlas-managed" not in managed_drop.stdout
            ):
                failures.append(
                    f"managed paths should be refused: {managed_summary.stdout} {managed_drop.stdout}"
                )
            else:
                print("[PASS] prune refuses Atlas-managed summary and drop paths")

            dirty_text = (guarded / "dead.md").read_text(encoding="utf-8") + "uncommitted edit\n"
            (guarded / "dead.md").write_text(dirty_text, encoding="utf-8")
            dirty = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    summary_name,
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(guarded),
                    "--json",
                ]
            )
            if dirty.returncode == 0 or (guarded / "dead.md").read_text(encoding="utf-8") != dirty_text or "dirty" not in dirty.stdout:
                failures.append(f"dirty drop should be refused: {dirty.stdout}")
            else:
                print("[PASS] prune refuses a dirty drop target")

            original_dead = subprocess.run(
                ["git", "show", "HEAD:dead.md"],
                cwd=guarded,
                text=True,
                capture_output=True,
                check=True,
            ).stdout
            git(guarded, ["add", "dead.md"])
            git(guarded, ["commit", "-m", "newer drop"])
            older = subprocess.run(
                ["git", "rev-parse", "HEAD~1"],
                cwd=guarded,
                text=True,
                capture_output=True,
                check=True,
            ).stdout.strip()
            (guarded / "dead.md").write_text(original_dead, encoding="utf-8")
            ancestor_dirty = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    summary_name,
                    "--drop",
                    "dead.md",
                    "--ref",
                    older,
                    "--kind",
                    "derived_from",
                    "--root",
                    str(guarded),
                    "--json",
                ]
            )
            if (
                ancestor_dirty.returncode == 0
                or (guarded / "dead.md").read_text(encoding="utf-8") != original_dead
                or "dirty" not in ancestor_dirty.stdout
            ):
                failures.append(
                    f"ancestor rev matching a dirty worktree should be refused: {ancestor_dirty.stdout}"
                )
            else:
                print("[PASS] prune refuses a worktree that matches an ancestor but not HEAD")

        linked = tmp / "linked"
        linked_init = run(["init", "--root", str(linked), "--json"])
        if linked_init.returncode != 0:
            failures.append(f"linked store init failed: {linked_init.stdout} {linked_init.stderr}")
        else:
            git(linked, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (linked / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (linked / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (linked / "living.md").write_text(
                page("Living", "relates_to:\n  - path: dead.md\n    kind: related\n", f"See [dead](dead.md). {prose}"),
                encoding="utf-8",
            )
            git(linked, ["add", "."])
            git(linked, ["commit", "-m", "linked fixtures"])
            outside = tmp / "outside-hard.md"
            outside.write_text((linked / "living.md").read_text(encoding="utf-8"), encoding="utf-8")
            (linked / "living.md").unlink()
            os.link(outside, linked / "living.md")
            hard = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(linked),
                    "--json",
                ]
            )
            if (
                hard.returncode == 0
                or "hard-linked" not in hard.stdout
                or outside.read_text(encoding="utf-8") != (linked / "living.md").read_text(encoding="utf-8")
                or "path: dead.md" not in outside.read_text(encoding="utf-8")
                or not (linked / "dead.md").is_file()
            ):
                failures.append(f"hard-linked page should not be rewritten: {hard.stdout}")
            else:
                print("[PASS] prune refuses to rewrite a hard-linked page")

            (linked / "living.md").unlink()
            (linked / "living.md").write_text(outside.read_text(encoding="utf-8"), encoding="utf-8")
            not_page = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    contract_file(linked).name,
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(linked),
                    "--json",
                ]
            )
            if not_page.returncode == 0 or not contract_file(linked).is_file() or "eligible" not in not_page.stdout:
                failures.append(f"non-page drop should be refused: {not_page.stdout}")
            else:
                print("[PASS] prune refuses a non-page drop")

        reserved = tmp / "reserved"
        reserved_init = run(["init", "--root", str(reserved), "--json"])
        if reserved_init.returncode != 0:
            failures.append(f"reserved store init failed: {reserved_init.stdout} {reserved_init.stderr}")
        else:
            git(reserved, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (reserved / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (reserved / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (reserved / "living.md").write_text(
                page(
                    "Living",
                    "relates_to:\n  - path: dead.md\n    kind: related\n",
                    f"See [trial](dead.md#why). {prose}",
                ),
                encoding="utf-8",
            )
            tree = reserved / "thing.md"
            tree.mkdir()
            (tree / "child.md").write_text(page("Child", "relates_to: []\n", prose), encoding="utf-8")
            git(reserved, ["add", "."])
            git(reserved, ["commit", "-m", "reserved fixtures"])
            shutil.rmtree(tree)
            drop_index = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "index.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(reserved),
                    "--json",
                ]
            )
            if drop_index.returncode == 0 or not (reserved / "index.md").is_file() or "eligible" not in drop_index.stdout:
                failures.append(f"reserved index.md should not be dropped: {drop_index.stdout}")
            else:
                print("[PASS] prune refuses to drop index.md")

            drop_tree = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "thing.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(reserved),
                    "--json",
                ]
            )
            show_tree = run(["ref", "show", "thing.md", "--ref", "HEAD", "--root", str(reserved), "--json"])
            summary_text = (reserved / "summary.md").read_text(encoding="utf-8")
            if (
                drop_tree.returncode == 0
                or show_tree.returncode == 0
                or "thing.md" in summary_text
                or "child.md" in show_tree.stdout
            ):
                failures.append(f"historical directory should not be a page blob: {drop_tree.stdout} {show_tree.stdout}")
            else:
                print("[PASS] prune and show require a page blob")

            fragment = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(reserved),
                    "--json",
                ]
            )
            living = (reserved / "living.md").read_text(encoding="utf-8")
            fragment_compile = run(["compile", "--root", str(reserved), "--json"])
            if (
                fragment.returncode != 0
                or "[trial](summary.md#why)" not in living
                or (reserved / "dead.md").exists()
                or fragment_compile.returncode != 0
                or '"ok": true' not in fragment_compile.stdout
            ):
                failures.append(
                    f"fragment link was not retargeted: {fragment.stdout}\n{living}\n{fragment_compile.stdout}"
                )
            else:
                print("[PASS] prune keeps a fragment when retargeting a markdown link")

        flow_map = tmp / "flow-map"
        flow_init = run(["init", "--root", str(flow_map), "--schema-version", "2.0", "--json"])
        if flow_init.returncode != 0:
            failures.append(f"flow-map store init failed: {flow_init.stdout} {flow_init.stderr}")
        else:
            git(flow_map, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (flow_map / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (flow_map / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (flow_map / "living.md").write_text(
                page(
                    "Living",
                    "relates_to:\n  - {path: dead.md, kind: related}\n",
                    f"See [dead](dead.md). {prose}",
                ),
                encoding="utf-8",
            )
            git(flow_map, ["add", "."])
            git(flow_map, ["commit", "-m", "flow map item"])
            mapped = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(flow_map),
                    "--json",
                ]
            )
            living = (flow_map / "living.md").read_text(encoding="utf-8")
            if mapped.returncode != 0 or "path: dead.md" in living or "path: summary.md" not in living:
                failures.append(f"flow-map relation was not rewritten: {mapped.stdout}\n{living}")
            else:
                print("[PASS] prune rewrites a flow-map relates_to item")

            summary_index = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "index.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(flow_map),
                    "--json",
                ]
            )
            if summary_index.returncode == 0 or "eligible" not in summary_index.stdout:
                failures.append(f"reserved summary should be refused: {summary_index.stdout}")
            else:
                print("[PASS] prune refuses a reserved summary page")

        bare = tmp / "bare-summary"
        bare_init = run(["init", "--root", str(bare), "--json"])
        if bare_init.returncode != 0:
            failures.append(f"bare summary store init failed: {bare_init.stdout} {bare_init.stderr}")
        else:
            git(bare, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (bare / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (bare / "summary.md").write_text(
                "---\ntitle: Summary\n---\n\n" + prose + "\n",
                encoding="utf-8",
            )
            git(bare, ["add", "."])
            git(bare, ["commit", "-m", "bare summary"])
            refused_summary = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(bare),
                    "--json",
                ]
            )
            if (
                refused_summary.returncode == 0
                or not (bare / "dead.md").is_file()
                or "compile" not in refused_summary.stdout
            ):
                failures.append(f"invalid summary should be refused before delete: {refused_summary.stdout}")
            else:
                print("[PASS] prune refuses a summary compile would reject")

            (bare / "summary.md").write_text(
                "---\ntype: document\ntitle: Summary\nrelates_to: []\n---\n\n" + prose + "\n",
                encoding="utf-8",
            )
            missing_created = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(bare),
                    "--json",
                ]
            )
            if (
                missing_created.returncode == 0
                or not (bare / "dead.md").is_file()
                or "required frontmatter" not in missing_created.stdout
            ):
                failures.append(f"summary missing created should be refused: {missing_created.stdout}")
            else:
                print("[PASS] prune refuses a summary that fails the page contract")

            git(bare, ["rm", "dead.md"])
            git(bare, ["commit", "-m", "remove dead from tip"])
            old = subprocess.run(
                ["git", "rev-parse", "HEAD~1"],
                cwd=bare,
                text=True,
                capture_output=True,
                check=True,
            ).stdout.strip()
            (bare / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (bare / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            untracked = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    old,
                    "--kind",
                    "derived_from",
                    "--root",
                    str(bare),
                    "--json",
                ]
            )
            if untracked.returncode == 0 or not (bare / "dead.md").is_file() or "untracked" not in untracked.stdout:
                failures.append(f"untracked drop should be refused: {untracked.stdout}")
            else:
                print("[PASS] prune refuses an untracked drop")

        external = store / "external-ref.md"
        external.write_text(
            page(
                "External ref",
                "relates_to:\n  - path: https://example.invalid/old.md\n    kind: related\n    ref: abcdef\n",
                "History edge must stay inside the store.",
            ),
            encoding="utf-8",
        )
        external_run = run(["compile", "--root", str(store), "--json"])
        external_payload = json.loads(external_run.stdout) if external_run.stdout else {}
        if not any("store-relative" in item.get("msg", "") for item in external_payload.get("critical", [])):
            failures.append(f"external ref path should fail compile: {external_payload.get('critical')}")
        else:
            print("[PASS] history ref rejects an external path")
        external.unlink()

        commented = tmp / "commented"
        commented_init = run(["init", "--root", str(commented), "--schema-version", "2.0", "--json"])
        if commented_init.returncode != 0:
            failures.append(f"commented store init failed: {commented_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(commented, ["init", "-b", "main"])
            (commented / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (commented / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (commented / "living.md").write_text(
                page("Living", "relates_to:\n  - path: dead.md # gone\n    kind: related\n", prose),
                encoding="utf-8",
            )
            git(commented, ["add", "."])
            git(commented, ["commit", "-m", "commented edge"])
            commented_prune = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(commented),
                    "--json",
                ]
            )
            living = (commented / "living.md").read_text(encoding="utf-8")
            if commented_prune.returncode != 0 or "path: dead.md" in living or not (commented / "summary.md").is_file():
                failures.append(f"commented relation was not rewritten: {commented_prune.stdout}\n{living}")
            else:
                print("[PASS] prune rewrites a commented schema 2.0 path")

            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (commented / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (commented / "living.md").write_text(
                page(
                    "Living",
                    "relates_to:\n"
                    "  - path: dead.md\n"
                    "    kind: related\n"
                    "    'ref': abcdef\n"
                    "  - path: dead.md\n"
                    "    kind: implements\n",
                    prose,
                ),
                encoding="utf-8",
            )
            git(commented, ["add", "."])
            git(commented, ["commit", "-m", "quoted ref"])
            quoted_prune = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(commented),
                    "--json",
                ]
            )
            living = (commented / "living.md").read_text(encoding="utf-8")
            history, _sep, live = living.partition("'ref': abcdef")
            if (
                quoted_prune.returncode != 0
                or "'ref': abcdef" not in living
                or "path: dead.md" not in history
                or "path: summary.md" not in live
                or "path: dead.md" in live
            ):
                failures.append(f"quoted ref key was rewritten as a live edge: {quoted_prune.stdout}\n{living}")
            else:
                print("[PASS] prune keeps a quoted schema 2.0 ref edge")

            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (commented / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (commented / "living.md").write_text(
                page(
                    "Living",
                    "relates_to:\n"
                    "  - path: dead.md\n"
                    "    kind: related\n"
                    "    note: |\n"
                    "      ref: not-a-history-edge\n"
                    "  - path: dead.md\n"
                    "    kind: implements\n",
                    prose,
                ),
                encoding="utf-8",
            )
            git(commented, ["add", "."])
            git(commented, ["commit", "-m", "nested ref text"])
            nested_prune = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(commented),
                    "--json",
                ]
            )
            living = (commented / "living.md").read_text(encoding="utf-8")
            if (
                nested_prune.returncode != 0
                or "path: dead.md" in living
                or living.count("path: summary.md") < 2
                or "ref: not-a-history-edge" not in living
            ):
                failures.append(f"nested ref text froze a live edge: {nested_prune.stdout}\n{living}")
            else:
                print("[PASS] prune rewrites a live edge whose prose contains ref")

            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (commented / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (commented / "living.md").write_text(
                page(
                    "Living",
                    "relates_to:\n"
                    "  - note: |\n"
                    "      path: dead.md\n"
                    "    path: dead.md\n"
                    "    kind: related\n"
                    "  - note: |\n"
                    "      path: dead.md\n"
                    "    path: summary.md\n"
                    "    kind: implements\n",
                    prose,
                ),
                encoding="utf-8",
            )
            git(commented, ["add", "."])
            git(commented, ["commit", "-m", "path inside note"])
            prose_prune = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(commented),
                    "--json",
                ]
            )
            living = (commented / "living.md").read_text(encoding="utf-8")
            if (
                prose_prune.returncode != 0
                or living.count("path: dead.md") != 2
                or living.count("path: summary.md") < 2
                or "kind: implements" not in living
            ):
                failures.append(f"block-scalar path was treated as a relation: {prose_prune.stdout}\n{living}")
            else:
                print("[PASS] prune leaves a block-scalar path line unchanged")

        shown = tmp / "shown"
        shown_init = run(["init", "--root", str(shown), "--json"])
        if shown_init.returncode != 0:
            failures.append(f"show store init failed: {shown_init.stdout}")
        else:
            git(shown, ["init", "-b", "main"])
            staged = shown / "staging" / "secret.md"
            staged.parent.mkdir(exist_ok=True)
            staged.write_text(page("Secret", "relates_to: []\n", "Staging must not answer."), encoding="utf-8")
            git(shown, ["add", "staging/secret.md"])
            git(shown, ["commit", "-m", "stage"])
            shown_run = run(["ref", "show", "staging/secret.md", "--ref", "HEAD", "--root", str(shown), "--json"])
            if shown_run.returncode == 0 or "managed" not in shown_run.stdout:
                failures.append(f"show should refuse staging: {shown_run.stdout}")
            else:
                print("[PASS] show refuses an Atlas-managed path")
            atlas_note = shown / ".atlas" / "indexes" / "note.md"
            atlas_note.parent.mkdir(parents=True)
            atlas_note.write_text(
                page("Note", "relates_to: []\n", "Project index must not answer."),
                encoding="utf-8",
            )
            atlas_show = run(
                ["ref", "show", ".atlas/indexes/note.md", "--ref", "HEAD", "--root", str(shown), "--json"]
            )
            from atlas_cli.commands import refcmd as ref_commands

            walked = [
                page.relative_to(shown).as_posix()
                for page in ref_commands._iter_pages(shown)
                if ".atlas" in page.relative_to(shown).parts
            ]
            if (
                atlas_show.returncode == 0
                or "managed" not in atlas_show.stdout
                or ref_commands._managed_top(shown, ".atlas/indexes/note.md") != ".atlas"
                or walked
            ):
                failures.append(f"show should refuse .atlas: {atlas_show.stdout} walked={walked}")
            else:
                print("[PASS] show refuses a .atlas path and does not walk it")
            shown_contract = contract_file(shown)
            (shown / "staging" / shown_contract.name).write_text(
                shown_contract.read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            rooted = run(
                ["ref", "show", "secret.md", "--ref", "HEAD", "--root", str(shown / "staging"), "--json"]
            )
            if rooted.returncode == 0 or "managed" not in rooted.stdout:
                failures.append(f"show should refuse a staging root: {rooted.stdout}")
            else:
                print("[PASS] show refuses a managed directory used as root")
            schema = json.loads(shown_contract.read_text(encoding="utf-8"))
            schema.setdefault("structure", {})["staging_dir"] = "inbox"
            shown_contract.write_text(json.dumps(schema), encoding="utf-8")
            inbox = shown / "inbox"
            inbox.mkdir()
            (inbox / "secret.md").write_text(
                page("Secret", "relates_to: []\n", "Custom staging must not answer."),
                encoding="utf-8",
            )
            (inbox / shown_contract.name).write_text(json.dumps(schema), encoding="utf-8")
            git(shown, ["add", shown_contract.name, "inbox"])
            git(shown, ["commit", "-m", "custom staging"])
            custom = run(
                ["ref", "show", "secret.md", "--ref", "HEAD", "--root", str(inbox), "--json"]
            )
            if custom.returncode == 0 or "managed" not in custom.stdout:
                failures.append(f"show should refuse a custom staging root: {custom.stdout}")
            else:
                print("[PASS] show refuses a custom staging directory used as root")
            (shown / "staging" / "secret.md").write_text(
                page("Secret", "relates_to: []\n", "Fixed staging must not answer."),
                encoding="utf-8",
            )
            fixed_staging = run(
                ["ref", "show", "staging/secret.md", "--ref", "HEAD", "--root", str(shown), "--json"]
            )
            if (
                fixed_staging.returncode == 0
                or "managed" not in fixed_staging.stdout
                or ref_commands._managed_top(shown, "staging/secret.md") != "staging"
            ):
                failures.append(f"show should refuse fixed staging under a custom staging_dir: {fixed_staging.stdout}")
            else:
                print("[PASS] show refuses fixed staging when staging_dir is custom")
            renamed = tmp / "renamed-staging"
            renamed_init = run(["init", "--root", str(renamed), "--json"])
            if renamed_init.returncode != 0:
                failures.append(f"renamed staging store init failed: {renamed_init.stdout}")
            else:
                git(renamed, ["init", "-b", "main"])
                renamed_contract = contract_file(renamed)
                renamed_schema = json.loads(renamed_contract.read_text(encoding="utf-8"))
                renamed_schema.setdefault("structure", {})["staging_dir"] = "inbox"
                renamed_contract.write_text(json.dumps(renamed_schema), encoding="utf-8")
                (renamed / "inbox").mkdir()
                secret = renamed / "inbox" / "secret.md"
                secret.write_text(
                    page("Secret", "relates_to: []\n", "Former staging must not answer."),
                    encoding="utf-8",
                )
                (renamed / "note.md").write_text(
                    page("Note", "relates_to: []\n", "A normal page still answers at that rev."),
                    encoding="utf-8",
                )
                (renamed / "summary.md").write_text(
                    page(
                        "Summary",
                        "relates_to: []\n",
                        "Summary stays at the tip and carries enough prose to pass compile.",
                    ),
                    encoding="utf-8",
                )
                git(renamed, ["add", renamed_contract.name, "inbox", "note.md", "summary.md"])
                git(renamed, ["commit", "-m", "inbox was staging"])
                old = subprocess.run(
                    ["git", "rev-parse", "HEAD"],
                    cwd=renamed,
                    text=True,
                    capture_output=True,
                    check=True,
                ).stdout.strip()
                renamed_schema["structure"]["staging_dir"] = "staging"
                renamed_contract.write_text(json.dumps(renamed_schema), encoding="utf-8")
                git(renamed, ["add", renamed_contract.name])
                git(renamed, ["commit", "-m", "staging renamed back"])
                historical = run(
                    ["ref", "show", "inbox/secret.md", "--ref", old, "--root", str(renamed), "--json"]
                )
                historical_prune = run(
                    [
                        "ref",
                        "prune",
                        "--summary",
                        "summary.md",
                        "--drop",
                        "inbox/secret.md",
                        "--ref",
                        old,
                        "--kind",
                        "derived_from",
                        "--root",
                        str(renamed),
                        "--json",
                    ]
                )
                still_there = secret.read_text(encoding="utf-8")
                live = run(
                    ["ref", "show", "note.md", "--ref", old, "--root", str(renamed), "--json"]
                )
                if (
                    historical.returncode == 0
                    or "managed" not in historical.stdout
                    or historical_prune.returncode == 0
                    or "managed" not in historical_prune.stdout
                    or "Former staging must not answer." not in still_there
                    or live.returncode != 0
                ):
                    failures.append(
                        "historical staging_dir should refuse show and prune: "
                        f"show={historical.stdout} prune={historical_prune.stdout} live={live.stdout}"
                    )
                else:
                    print("[PASS] show and prune use the selected commit's staging_dir")
            unproven = tmp / "unproven-staging"
            unproven_init = run(["init", "--root", str(unproven), "--json"])
            if unproven_init.returncode != 0:
                failures.append(f"unproven staging store init failed: {unproven_init.stdout}")
            else:
                git(unproven, ["init", "-b", "main"])
                (unproven / "note.md").write_text(
                    page("Note", "relates_to: []\n", "History without a contract must not answer."),
                    encoding="utf-8",
                )
                (unproven / "summary.md").write_text(
                    page(
                        "Summary",
                        "relates_to: []\n",
                        "Summary stays at the tip and carries enough prose to pass compile.",
                    ),
                    encoding="utf-8",
                )
                git(unproven, ["add", "."])
                git(unproven, ["commit", "-m", "store with a contract"])
                good_sha = subprocess.run(
                    ["git", "rev-parse", "HEAD"],
                    cwd=unproven,
                    text=True,
                    capture_output=True,
                    check=True,
                ).stdout.strip()
                unproven_contract = contract_file(unproven)
                git(unproven, ["rm", unproven_contract.name])
                git(unproven, ["commit", "-m", "contract removed"])
                missing_sha = subprocess.run(
                    ["git", "rev-parse", "HEAD"],
                    cwd=unproven,
                    text=True,
                    capture_output=True,
                    check=True,
                ).stdout.strip()
                git(unproven, ["checkout", good_sha, "--", unproven_contract.name])
                git(unproven, ["commit", "-m", "contract restored"])
                broken = json.loads(unproven_contract.read_text(encoding="utf-8"))
                broken["structure"] = ["not", "a", "dict"]
                unproven_contract.write_text(json.dumps(broken), encoding="utf-8")
                git(unproven, ["add", unproven_contract.name])
                git(unproven, ["commit", "-m", "structure is not an object"])
                bad_sha = subprocess.run(
                    ["git", "rev-parse", "HEAD"],
                    cwd=unproven,
                    text=True,
                    capture_output=True,
                    check=True,
                ).stdout.strip()
                git(unproven, ["checkout", good_sha, "--", unproven_contract.name])
                git(unproven, ["commit", "-m", "contract restored again"])
                missing_show = run(
                    ["ref", "show", "note.md", "--ref", missing_sha, "--root", str(unproven), "--json"]
                )
                missing_prune = run(
                    [
                        "ref",
                        "prune",
                        "--summary",
                        "summary.md",
                        "--drop",
                        "note.md",
                        "--ref",
                        missing_sha,
                        "--kind",
                        "derived_from",
                        "--root",
                        str(unproven),
                        "--json",
                    ]
                )
                bad_show = run(
                    ["ref", "show", "note.md", "--ref", bad_sha, "--root", str(unproven), "--json"]
                )
                note_text = (unproven / "note.md").read_text(encoding="utf-8")
                if (
                    missing_show.returncode == 0
                    or "cannot be proven" not in missing_show.stdout
                    or missing_prune.returncode == 0
                    or "cannot be proven" not in missing_prune.stdout
                    or "History without a contract must not answer." not in note_text
                    or bad_show.returncode == 0
                    or "cannot be proven" not in bad_show.stdout
                ):
                    failures.append(
                        "unreadable historical staging config should fail closed: "
                        f"show={missing_show.stdout} prune={missing_prune.stdout} bad={bad_show.stdout}"
                    )
                else:
                    print("[PASS] show and prune fail closed when historical staging cannot be proven")
            malformed = tmp / "malformed-staging"
            malformed_init = run(["init", "--root", str(malformed), "--json"])
            if malformed_init.returncode != 0:
                failures.append(f"malformed staging store init failed: {malformed_init.stdout}")
            else:
                git(malformed, ["init", "-b", "main"])
                malformed_contract = contract_file(malformed)
                malformed_schema = json.loads(malformed_contract.read_text(encoding="utf-8"))
                malformed_schema.setdefault("structure", {})["staging_dir"] = ["inbox"]
                malformed_contract.write_text(json.dumps(malformed_schema), encoding="utf-8")
                (malformed / "inbox").mkdir()
                listed = malformed / "inbox" / "secret.md"
                listed.write_text(
                    page("Secret", "relates_to: []\n", "A listed staging_dir must not answer."),
                    encoding="utf-8",
                )
                (malformed / "note.md").write_text(
                    page("Note", "relates_to: []\n", "An unproven staging name blocks every path."),
                    encoding="utf-8",
                )
                (malformed / "summary.md").write_text(
                    page(
                        "Summary",
                        "relates_to: []\n",
                        "Summary stays at the tip and carries enough prose to pass compile.",
                    ),
                    encoding="utf-8",
                )
                git(malformed, ["add", malformed_contract.name, "inbox", "note.md", "summary.md"])
                git(malformed, ["commit", "-m", "staging_dir is a list"])
                listed_sha = subprocess.run(
                    ["git", "rev-parse", "HEAD"],
                    cwd=malformed,
                    text=True,
                    capture_output=True,
                    check=True,
                ).stdout.strip()
                malformed_schema["structure"]["staging_dir"] = "inbox/nested"
                malformed_contract.write_text(json.dumps(malformed_schema), encoding="utf-8")
                git(malformed, ["add", malformed_contract.name])
                git(malformed, ["commit", "-m", "staging_dir is not one component"])
                nested_sha = subprocess.run(
                    ["git", "rev-parse", "HEAD"],
                    cwd=malformed,
                    text=True,
                    capture_output=True,
                    check=True,
                ).stdout.strip()
                listed_show = run(
                    ["ref", "show", "inbox/secret.md", "--ref", listed_sha, "--root", str(malformed), "--json"]
                )
                listed_note = run(
                    ["ref", "show", "note.md", "--ref", listed_sha, "--root", str(malformed), "--json"]
                )
                listed_prune = run(
                    [
                        "ref",
                        "prune",
                        "--summary",
                        "summary.md",
                        "--drop",
                        "inbox/secret.md",
                        "--ref",
                        listed_sha,
                        "--kind",
                        "derived_from",
                        "--root",
                        str(malformed),
                        "--json",
                    ]
                )
                nested_show = run(
                    ["ref", "show", "inbox/secret.md", "--ref", nested_sha, "--root", str(malformed), "--json"]
                )
                kept = listed.read_text(encoding="utf-8")
                if (
                    listed_show.returncode == 0
                    or "cannot be proven" not in listed_show.stdout
                    or listed_note.returncode == 0
                    or "cannot be proven" not in listed_note.stdout
                    or listed_prune.returncode == 0
                    or "cannot be proven" not in listed_prune.stdout
                    or "A listed staging_dir must not answer." not in kept
                    or nested_show.returncode == 0
                    or "cannot be proven" not in nested_show.stdout
                ):
                    failures.append(
                        "malformed historical staging_dir should fail closed: "
                        f"list={listed_show.stdout} note={listed_note.stdout} "
                        f"prune={listed_prune.stdout} nested={nested_show.stdout}"
                    )
                else:
                    print("[PASS] show and prune refuse a staging_dir that is not one directory name")
            not_store = tmp / "not-a-store"
            not_store.mkdir()
            missing_store = run(
                ["ref", "show", "secret.md", "--ref", "HEAD", "--root", str(not_store), "--json"]
            )
            if missing_store.returncode == 0 or "not an Atlas store" not in missing_store.stdout:
                failures.append(f"show should refuse a non-store root: {missing_store.stdout}")
            else:
                print("[PASS] show refuses a root that is not an Atlas store")

        hub = store / "hub-only-history.md"
        hub.write_text(
            page(
                "Hub",
                "work_id: trial\nrelates_to:\n  - path: missing.md\n    kind: implements\n    ref: abcdef\n",
                "A history edge is not a live work hub.",
            ),
            encoding="utf-8",
        )
        hub_run = run(["compile", "--root", str(store), "--json"])
        hub_payload = json.loads(hub_run.stdout) if hub_run.stdout else {}
        if not any("work_id" in item.get("msg", "") for item in hub_payload.get("warnings", [])):
            failures.append(f"history implements edge should not satisfy work_id: {hub_payload.get('warnings')}")
        else:
            print("[PASS] history ref does not satisfy a live kind contract")
        hub.unlink()

        nested = tmp / "nested-link"
        nested.mkdir()
        outside_dir = tmp / "outside-dir"
        outside_dir.mkdir()
        outside_page = outside_dir / "page.md"
        outside_page.write_text("outside\n", encoding="utf-8")
        (nested / "linked").symlink_to(outside_dir, target_is_directory=True)
        try:
            _rewrite_store(nested, "linked/page.md", b"pwned\n")
        except RefError:
            refused_parent = True
        else:
            refused_parent = False
        if not refused_parent or outside_page.read_text(encoding="utf-8") != "outside\n":
            failures.append("store rewrite followed an intermediate symlink")
        else:
            print("[PASS] store rewrite refuses an intermediate symlink")

        indexed = tmp / "indexed"
        indexed_init = run(["init", "--root", str(indexed), "--json"])
        if indexed_init.returncode != 0:
            failures.append(f"index store init failed: {indexed_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(indexed, ["init", "-b", "main"])
            (indexed / "notes").mkdir()
            (indexed / "notes" / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (indexed / "notes" / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            git(indexed, ["add", "."])
            git(indexed, ["commit", "-m", "no folder index"])
            missing_index = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "notes/summary.md",
                    "--drop",
                    "notes/dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(indexed),
                    "--json",
                ]
            )
            if missing_index.returncode == 0 or not (indexed / "notes" / "dead.md").is_file() or "index.md" not in missing_index.stdout:
                failures.append(f"summary folder without index should be refused: {missing_index.stdout}")
            else:
                print("[PASS] prune refuses a summary folder without index.md")

        overlaid = tmp / "overlaid"
        overlaid_init = run(["init", "--root", str(overlaid), "--json"])
        if overlaid_init.returncode != 0:
            failures.append(f"overlay store init failed: {overlaid_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(overlaid, ["init", "-b", "main"])
            (overlaid / "schema.d").mkdir()
            (overlaid / "schema.d" / "trial.json").write_text(
                json.dumps(
                    {
                        "contribution_id": "trial",
                        "claimed_folders": [],
                        "templates": {
                            "by_type": {
                                "trial-note": {
                                    "frontmatter": {"required": ["type", "title", "created", "owner"]}
                                }
                            }
                        },
                    }
                ),
                encoding="utf-8",
            )
            (overlaid / "schema.d" / "trial.receipt.json").write_text(
                json.dumps({"written": ["schema.d/trial.json"]}),
                encoding="utf-8",
            )
            (overlaid / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (overlaid / "summary.md").write_text(
                "---\ntype: trial-note\ntitle: Summary\ncreated: 2026-09-27\nrelates_to: []\n---\n\n"
                + prose
                + "\n",
                encoding="utf-8",
            )
            git(overlaid, ["add", "."])
            git(overlaid, ["commit", "-m", "overlay"])
            overlay_prune = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(overlaid),
                    "--json",
                ]
            )
            if overlay_prune.returncode == 0 or not (overlaid / "dead.md").is_file() or "owner" not in overlay_prune.stdout:
                failures.append(f"overlay-required summary field should be refused: {overlay_prune.stdout}")
            else:
                print("[PASS] prune uses overlay-required frontmatter")

        fifo_store = tmp / "fifo"
        fifo_init = run(["init", "--root", str(fifo_store), "--json"])
        if fifo_init.returncode != 0:
            failures.append(f"fifo store init failed: {fifo_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(fifo_store, ["init", "-b", "main"])
            (fifo_store / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (fifo_store / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            os.mkfifo(fifo_store / "noise.md")
            git(fifo_store, ["add", contract_file(fifo_store).name, "dead.md", "summary.md"])
            git(fifo_store, ["commit", "-m", "fifo neighbor"])
            fifo_run = subprocess.run(
                [
                    sys.executable,
                    str(ATLAS),
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(fifo_store),
                    "--json",
                ],
                cwd=ROOT,
                text=True,
                capture_output=True,
                timeout=5,
            )
            if fifo_run.returncode != 0 or (fifo_store / "dead.md").exists():
                failures.append(f"fifo neighbor blocked prune: {fifo_run.stdout} {fifo_run.stderr}")
            else:
                print("[PASS] prune ignores a non-regular markdown name")

        absent = tmp / "absent-drop"
        absent_init = run(["init", "--root", str(absent), "--json"])
        if absent_init.returncode != 0:
            failures.append(f"absent store init failed: {absent_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(absent, ["init", "-b", "main"])
            (absent / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (absent / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            git(absent, ["add", "."])
            git(absent, ["commit", "-m", "present"])
            old = subprocess.run(
                ["git", "rev-parse", "HEAD"],
                cwd=absent,
                text=True,
                capture_output=True,
                check=True,
            ).stdout.strip()
            (absent / "dead.md").unlink()
            git(absent, ["add", "dead.md"])
            git(absent, ["commit", "-m", "remove dead"])
            absent_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    old,
                    "--kind",
                    "derived_from",
                    "--root",
                    str(absent),
                    "--json",
                ]
            )
            summary_text = (absent / "summary.md").read_text(encoding="utf-8")
            if absent_run.returncode == 0 or "absent" not in absent_run.stdout or "ref:" in summary_text:
                failures.append(f"absent drop should be refused before rewrite: {absent_run.stdout}\n{summary_text}")
            else:
                print("[PASS] prune refuses an absent tip drop")

        modes = tmp / "modes"
        modes_init = run(["init", "--root", str(modes), "--json"])
        if modes_init.returncode != 0:
            failures.append(f"mode store init failed: {modes_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(modes, ["init", "-b", "main"])
            (modes / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (modes / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (modes / "living.md").write_text(
                page("Living", "relates_to:\n  - path: dead.md\n    kind: related\n", prose),
                encoding="utf-8",
            )
            os.chmod(modes / "living.md", 0o640)
            git(modes, ["add", "."])
            git(modes, ["commit", "-m", "modes"])
            mode_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(modes),
                    "--json",
                ]
            )
            kept = stat.S_IMODE((modes / "living.md").stat().st_mode)
            if mode_run.returncode != 0 or kept != 0o640:
                failures.append(f"rewrite changed page mode {oct(kept)}: {mode_run.stdout}")
            else:
                print("[PASS] prune keeps rewritten page mode")

        mismatch = tmp / "mismatch"
        mismatch.mkdir()
        git(mismatch, ["init", "-b", "main"])
        (mismatch / "dead.md").write_text("same\n", encoding="utf-8")
        git(mismatch, ["add", "dead.md"])
        git(mismatch, ["commit", "-m", "blob"])
        try:
            _unlink_store(mismatch, "dead.md", mismatch, "0" * 40)
        except RefError:
            refused_hash = True
        else:
            refused_hash = False
        if not refused_hash or not (mismatch / "dead.md").is_file():
            failures.append("unlink should recheck the blob before delete")
        else:
            print("[PASS] unlink refuses bytes that no longer match the blob")

        replaced = tmp / "replaced-inode"
        replaced.mkdir()
        git(replaced, ["init", "-b", "main"])
        (replaced / "dead.md").write_text("same\n", encoding="utf-8")
        git(replaced, ["add", "dead.md"])
        git(replaced, ["commit", "-m", "blob"])
        blob = subprocess.run(
            ["git", "rev-parse", "HEAD:dead.md"],
            cwd=replaced,
            text=True,
            capture_output=True,
            check=False,
        ).stdout.strip()
        real_claim = ref_mod._rename_noreplace
        swapped = {"done": False}

        def swapping_claim(dirfd, src, dst):
            if not swapped["done"] and src == "dead.md":
                swapped["done"] = True
                os.unlink(src, dir_fd=dirfd)
                fd = os.open(src, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644, dir_fd=dirfd)
                os.write(fd, b"same\n")
                os.close(fd)
            return real_claim(dirfd, src, dst)

        ref_mod._rename_noreplace = swapping_claim
        try:
            _unlink_store(replaced, "dead.md", replaced, blob)
        except RefError:
            refused_inode = True
        else:
            refused_inode = False
        finally:
            ref_mod._rename_noreplace = real_claim
        survivor = replaced / "dead.md"
        if (
            not refused_inode
            or not survivor.is_file()
            or survivor.read_bytes() != b"same\n"
            or list(replaced.glob(".atlas-prune-drop-*"))
        ):
            failures.append("unlink deleted a page that replaced the checked inode")
        else:
            print("[PASS] unlink refuses a page replaced before delete")

        failed_delete = tmp / "failed-delete"
        failed_delete.mkdir()
        git(failed_delete, ["init", "-b", "main"])
        (failed_delete / "dead.md").write_text("same\n", encoding="utf-8")
        git(failed_delete, ["add", "dead.md"])
        git(failed_delete, ["commit", "-m", "blob"])
        delete_blob = subprocess.run(
            ["git", "rev-parse", "HEAD:dead.md"],
            cwd=failed_delete,
            text=True,
            capture_output=True,
            check=False,
        ).stdout.strip()
        real_unlink = os.unlink

        def failing_unlink(path, *args, **kwargs):
            if str(path).startswith(".atlas-prune-drop-"):
                raise OSError("injected unlink failure")
            return real_unlink(path, *args, **kwargs)

        os.unlink = failing_unlink
        try:
            _unlink_store(failed_delete, "dead.md", failed_delete, delete_blob)
        except RefError as exc:
            refused_delete = "deletion failed" in str(exc)
        else:
            refused_delete = False
        finally:
            os.unlink = real_unlink
        restored = failed_delete / "dead.md"
        if (
            not refused_delete
            or not restored.is_file()
            or restored.read_bytes() != b"same\n"
            or list(failed_delete.glob(".atlas-prune-drop-*"))
        ):
            failures.append("failed unlink left the page under a hidden temp name")
        else:
            print("[PASS] failed unlink restores the page before raising")

        raced_restore = tmp / "raced-restore"
        raced_restore.mkdir()
        checked_restore = b"checked-restore\n"
        real_link = os.link
        raced_link = {"done": False}

        def racing_link(src, dst, *args, **kwargs):
            linked = real_link(src, dst, *args, **kwargs)
            if not raced_link["done"] and dst == "gone.md":
                raced_link["done"] = True
                dirfd = kwargs.get("dst_dir_fd")
                os.unlink(dst, dir_fd=dirfd)
                fd = os.open(
                    dst,
                    os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW,
                    0o644,
                    dir_fd=dirfd,
                )
                os.write(fd, b"racer-restore\n")
                os.close(fd)
            return linked

        os.link = racing_link
        try:
            _rewrite_store(
                raced_restore,
                "gone.md",
                checked_restore,
                must_exist=False,
                mode=0o640,
            )
        except RefError as exc:
            refused_restore = "checked page left at" in str(exc)
        else:
            refused_restore = False
        finally:
            os.link = real_link
        kept_restore = [
            path
            for path in raced_restore.glob(".atlas-prune-*.tmp")
            if path.read_bytes() == checked_restore
            and stat.S_IMODE(path.stat().st_mode) == 0o640
        ]
        racer_page = raced_restore / "gone.md"
        if (
            not refused_restore
            or not kept_restore
            or not racer_page.is_file()
            or racer_page.read_bytes() != b"racer-restore\n"
        ):
            failures.append("restore link of a replacement lost the checked page")
        else:
            print("[PASS] restore link of a replacement keeps the checked page")

        edited = tmp / "edited-inode"
        edited.mkdir()
        git(edited, ["init", "-b", "main"])
        (edited / "dead.md").write_text("same\n", encoding="utf-8")
        git(edited, ["add", "dead.md"])
        git(edited, ["commit", "-m", "blob"])
        edited_blob = subprocess.run(
            ["git", "rev-parse", "HEAD:dead.md"],
            cwd=edited,
            text=True,
            capture_output=True,
            check=False,
        ).stdout.strip()
        real_claim = ref_mod._rename_noreplace
        edited_once = {"done": False}

        def editing_claim(dirfd, src, dst):
            if not edited_once["done"] and src == "dead.md":
                edited_once["done"] = True
                fd = os.open(src, os.O_WRONLY | os.O_NOFOLLOW, dir_fd=dirfd)
                os.ftruncate(fd, 0)
                os.write(fd, b"changed-after-hash\n")
                os.close(fd)
            return real_claim(dirfd, src, dst)

        ref_mod._rename_noreplace = editing_claim
        try:
            _unlink_store(edited, "dead.md", edited, edited_blob)
        except RefError as exc:
            refused_edit = "dirty" in str(exc)
        else:
            refused_edit = False
        finally:
            ref_mod._rename_noreplace = real_claim
        edited_page = edited / "dead.md"
        if (
            not refused_edit
            or not edited_page.is_file()
            or edited_page.read_bytes() != b"changed-after-hash\n"
            or list(edited.glob(".atlas-prune-drop-*"))
        ):
            failures.append("unlink deleted bytes that changed after the first hash")
        else:
            print("[PASS] unlink restores a page edited after the first hash")

        null_body = "This page keeps enough prose that compile does not treat it as a link list."
        for label, scalar in (("null", "null"), ("tilde", "~")):
            empty_store = tmp / f"empty-{label}"
            empty_init = run(["init", "--root", str(empty_store), "--schema-version", "2.0", "--json"])
            if empty_init.returncode != 0:
                failures.append(f"{label} store init failed: {empty_init.stdout}")
                continue
            git(empty_store, ["init", "-b", "main"])
            (empty_store / "dead.md").write_text(page("Dead", "relates_to: []\n", null_body), encoding="utf-8")
            (empty_store / "summary.md").write_text(
                page("Summary", f"relates_to: {scalar}\n", null_body),
                encoding="utf-8",
            )
            git(empty_store, ["add", "."])
            git(empty_store, ["commit", "-m", f"empty {label}"])
            empty_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(empty_store),
                    "--json",
                ]
            )
            summary_text = (empty_store / "summary.md").read_text(encoding="utf-8")
            compile_run = run(["compile", "--root", str(empty_store), "--json"])
            relates_keys = [
                line for line in summary_text.splitlines() if line.startswith("relates_to:")
            ]
            if (
                empty_run.returncode != 0
                or relates_keys != ["relates_to:"]
                or "ref:" not in summary_text
                or compile_run.returncode != 0
            ):
                failures.append(
                    f"{label} relates_to should become one edge list: {empty_run.stdout}\n{summary_text}\n{compile_run.stdout}"
                )
            else:
                print(f"[PASS] prune folds relates_to {scalar} into one key")

        kind_store = tmp / "kind-summary"
        kind_init = run(["init", "--root", str(kind_store), "--json"])
        if kind_init.returncode != 0:
            failures.append(f"kind store init failed: {kind_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(kind_store, ["init", "-b", "main"])
            (kind_store / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (kind_store / "summary.md").write_text(
                page(
                    "Summary",
                    "type: protostar\nrelates_to:\n  - path: dead.md\n    kind: derived_from\n",
                    prose,
                ).replace("type: document\n", "", 1),
                encoding="utf-8",
            )
            before = (kind_store / "summary.md").read_text(encoding="utf-8")
            git(kind_store, ["add", "."])
            git(kind_store, ["commit", "-m", "required kind"])
            kind_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(kind_store),
                    "--json",
                ]
            )
            after = (kind_store / "summary.md").read_text(encoding="utf-8")
            if kind_run.returncode == 0 or "derived_from" not in kind_run.stdout or after != before or not (kind_store / "dead.md").is_file():
                failures.append(f"required live kind should block prune: {kind_run.stdout}\n{after}")
            else:
                print("[PASS] prune refuses a summary that loses its live kind")

        fd, name = tempfile.mkstemp(prefix="atlas-write-")
        try:
            real_write = os.write

            def short_write(target: int, data: bytes | memoryview) -> int:
                chunk = bytes(memoryview(data)[:1])
                return real_write(target, chunk)

            os.write = short_write  # type: ignore[assignment]
            try:
                _write_all(fd, b"abcd")
            finally:
                os.write = real_write
            os.lseek(fd, 0, os.SEEK_SET)
            if os.read(fd, 8) != b"abcd":
                failures.append("short writes were not retried")
            else:
                print("[PASS] replacement writes retry a short write")
            os.write = lambda target, data: 0  # type: ignore[assignment]
            try:
                try:
                    _write_all(fd, b"more")
                except RefError:
                    print("[PASS] replacement write refuses zero progress")
                else:
                    failures.append("zero-progress write should fail")
            finally:
                os.write = real_write
        finally:
            os.close(fd)
            Path(name).unlink(missing_ok=True)

        folded = append_ref_edges(
            "---\nrelates_to: null\n---\n\nbody\n",
            [("dead.md", "derived_from", "abc")],
        )
        if folded.count("relates_to:") != 1:
            failures.append(f"null relates_to gained a second key:\n{folded}")
        else:
            print("[PASS] append treats null relates_to as empty")

        commented_empty = "---\ntype: document\ntitle: Summary\nrelates_to: # none\n---\n\nbody\n"
        folded_comment = append_ref_edges(commented_empty, [("dead.md", "derived_from", "abc")])
        if not _empty_relates("relates_to: # none") or folded_comment.count("relates_to:") != 1:
            failures.append(f"commented empty relates_to gained a second key:\n{folded_comment}")
        else:
            print("[PASS] append treats a commented empty relates_to as empty")

        quoted_empty = '---\ntype: document\ntitle: Summary\n"relates_to": []\n---\n\nbody\n'
        folded_quoted = append_ref_edges(quoted_empty, [("dead.md", "derived_from", "abc")])
        single_quoted = "---\ntype: document\ntitle: Summary\n'relates_to':\n---\n\nbody\n"
        folded_single = append_ref_edges(single_quoted, [("dead.md", "derived_from", "abc")])
        if (
            not _empty_relates('"relates_to": []')
            or not _empty_relates("'relates_to':")
            or folded_quoted.count("relates_to") != 1
            or folded_single.count("relates_to") != 1
            or "path: dead.md" not in folded_quoted
            or "path: dead.md" not in folded_single
        ):
            failures.append(
                "quoted relates_to gained a second key:\n"
                f"{folded_quoted}\n{folded_single}"
            )
        else:
            print("[PASS] append keeps a quoted relates_to key as one list")

        quoted_block = (
            "---\n"
            "type: document\ntitle: Living\n"
            '"relates_to":\n'
            "  - path: dead.md\n"
            "    kind: related\n"
            "---\n\nbody\n"
        )
        rewritten, count = rewrite_relates_to(quoted_block, {"dead.md"}, "summary.md", False)
        if count != 1 or "path: dead.md" in rewritten or "path: summary.md" not in rewritten:
            failures.append(f"quoted relates_to key was not rewritten:\n{rewritten}")
        else:
            print("[PASS] prune rewrites a quoted relates_to key")

        indented = (
            "---\n"
            "type: document\ntitle: Living\n"
            "relates_to:\n"
            "  - note: |\n"
            "      - path: dead.md\n"
            "    path: dead.md\n"
            "    kind: related\n"
            "---\n\nbody\n"
        )
        rewritten_indent, count_indent = rewrite_relates_to(
            indented, {"dead.md"}, "summary.md", False
        )
        if (
            count_indent != 1
            or "      - path: dead.md" not in rewritten_indent
            or rewritten_indent.count("path: summary.md") != 1
            or rewritten_indent.count("path: dead.md") != 1
        ):
            failures.append(
                f"indented block-scalar bullet was rewritten:\n{rewritten_indent}"
            )
        else:
            print("[PASS] prune leaves an indented block-scalar bullet unchanged")

        history_text = (
            "---\n"
            "relates_to:\n"
            "  - note: |\n"
            "      - path: dead.md\n"
            "        kind: derived_from\n"
            "        ref: abc\n"
            "    path: kept.md\n"
            "    kind: related\n"
            "---\n"
        )
        have = _existing_ref_edges(history_text)
        if ("dead.md", "derived_from", "abc") in have:
            failures.append(f"block-scalar bullet counted as a history edge: {have}")
        else:
            print("[PASS] history scan ignores an indented block-scalar bullet")

        broken = tmp / "broken-schema"
        broken_init = run(["init", "--root", str(broken), "--json"])
        if broken_init.returncode != 0:
            failures.append(f"broken schema init failed: {broken_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(broken, ["init", "-b", "main"])
            (broken / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (broken / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            git(broken, ["add", "."])
            git(broken, ["commit", "-m", "pages"])
            schema_path = contract_file(broken)
            schema_doc = json.loads(schema_path.read_text(encoding="utf-8"))
            schema_doc.pop("atlas_id", None)
            schema_path.write_text(json.dumps(schema_doc), encoding="utf-8")
            broken_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(broken),
                    "--json",
                ]
            )
            if broken_run.returncode == 0 or not (broken / "dead.md").is_file():
                failures.append(f"invalid schema should block prune: {broken_run.stdout}")
            else:
                print("[PASS] prune refuses a schema compile would reject")

        extra = tmp / "extra-schema"
        extra_init = run(["init", "--root", str(extra), "--schema-version", "2.0", "--json"])
        if extra_init.returncode != 0:
            failures.append(f"extra schema init failed: {extra_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(extra, ["init", "-b", "main"])
            (extra / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (extra / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            git(extra, ["add", "."])
            git(extra, ["commit", "-m", "pages"])
            extra_path = contract_file(extra)
            extra_doc = json.loads(extra_path.read_text(encoding="utf-8"))
            extra_doc["not_a_field"] = True
            extra_path.write_text(json.dumps(extra_doc), encoding="utf-8")
            extra_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(extra),
                    "--json",
                ]
            )
            if extra_run.returncode == 0 or not (extra / "dead.md").is_file():
                failures.append(f"schema 2.0 shape should block prune: {extra_run.stdout}")
            else:
                print("[PASS] prune refuses a schema 2.0 document compile would reject")

        folded = tmp / "folded"
        folded_init = run(["init", "--root", str(folded), "--schema-version", "2.0", "--json"])
        if folded_init.returncode != 0:
            failures.append(f"folded store init failed: {folded_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(folded, ["init", "-b", "main"])
            (folded / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (folded / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (folded / "living.md").write_text(
                "---\n"
                "type: document\n"
                "title: Living\n"
                "created: 2026-09-27\n"
                "relates_to:\n"
                "  - path: >-\n"
                "      dead.md\n"
                "    kind: related\n"
                "---\n\n"
                "## Content\n\n"
                f"{prose}\n",
                encoding="utf-8",
            )
            git(folded, ["add", "."])
            git(folded, ["commit", "-m", "folded path"])
            folded_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(folded),
                    "--json",
                ]
            )
            living = (folded / "living.md").read_text(encoding="utf-8")
            folded_compile = run(["compile", "--root", str(folded), "--json"])
            if (
                folded_run.returncode != 0
                or "dead.md" in living
                or "summary.md" not in living
                or (folded / "dead.md").exists()
                or folded_compile.returncode != 0
            ):
                failures.append(f"folded path was not retargeted: {folded_run.stdout}\n{living}\n{folded_compile.stdout}")
            else:
                print("[PASS] prune retargets a folded relates_to path")

        linked_root = tmp / "linked-root"
        real_root = tmp / "real-root"
        real_root.mkdir()
        (real_root / "dead.md").write_text("x\n", encoding="utf-8")
        linked_root.symlink_to(real_root, target_is_directory=True)
        try:
            _open_store_parent(linked_root, "dead.md")
        except RefError as exc:
            if "symlink" not in str(exc):
                failures.append(f"symlink root error should name symlink: {exc}")
            else:
                print("[PASS] store root open refuses a symlink")
        else:
            failures.append("symlink store root should be refused")

        stale = tmp / "stale-page"
        stale.mkdir()
        (stale / "living.md").write_text("old\n", encoding="utf-8")
        try:
            _rewrite_store(stale, "living.md", b"new\n", expected=b"other\n")
        except RefError:
            if (stale / "living.md").read_text(encoding="utf-8") != "old\n":
                failures.append("changed-page refusal rewrote the page")
            else:
                print("[PASS] rewrite refuses bytes that changed before rename")
        else:
            failures.append("rewrite should refuse a byte mismatch")

        raced = tmp / "raced-rewrite"
        raced.mkdir()
        (raced / "living.md").write_text("old\n", encoding="utf-8")
        import atlas_cli.commands.refcmd as refcmd

        real_exchange = refcmd._exchange_names
        exchanged = {"done": False}

        def racing_exchange(dirfd, src, dst):
            if not exchanged["done"] and dst == "living.md":
                exchanged["done"] = True
                os.unlink(dst, dir_fd=dirfd)
                fd = os.open(dst, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644, dir_fd=dirfd)
                os.write(fd, b"newer page\n")
                os.close(fd)
            return real_exchange(dirfd, src, dst)

        refcmd._exchange_names = racing_exchange
        try:
            _rewrite_store(raced, "living.md", b"rewritten\n", expected=b"old\n")
        except RefError:
            refused_race = True
        else:
            refused_race = False
        finally:
            refcmd._exchange_names = real_exchange
        raced_text = (raced / "living.md").read_text(encoding="utf-8")
        if not refused_race or raced_text != "newer page\n" or list(raced.glob(".atlas-prune-*")):
            failures.append(f"rewrite overwrote a page replaced before exchange: {raced_text!r}")
        else:
            print("[PASS] rewrite restores a page replaced before exchange")

        outside = tmp / "outside-target.md"
        outside.write_text("outside\n", encoding="utf-8")
        linked = tmp / "linked-page.md"
        linked.symlink_to(outside)
        try:
            _rewrite_regular(linked, b"rewritten\n", "linked-page.md")
        except RefError:
            refused_link = True
        else:
            refused_link = False
        if not refused_link or outside.read_text(encoding="utf-8") != "outside\n":
            failures.append("rewrite followed or accepted a symlink")
        else:
            print("[PASS] page rewrite refuses a symlink")
        regular = tmp / "regular-page.md"
        regular.write_text("old\n", encoding="utf-8")
        _rewrite_regular(regular, b"new\n", "regular-page.md")
        if regular.read_text(encoding="utf-8") != "new\n" or regular.is_symlink():
            failures.append("atomic rewrite did not replace a regular page")
        else:
            print("[PASS] page rewrite replaces a regular file")

        hist = tmp / "hist-link"
        hist_init = run(["init", "--root", str(hist), "--json"])
        if hist_init.returncode != 0:
            failures.append(f"historical symlink store init failed: {hist_init.stdout}")
        else:
            git(hist, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (hist / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (hist / "dead.md").symlink_to("summary.md")
            git(hist, ["add", "."])
            git(hist, ["commit", "-m", "symlink page"])
            (hist / "dead.md").unlink()
            (hist / "dead.md").write_bytes(b"summary.md")
            show_link = run(["ref", "show", "dead.md", "--ref", "HEAD", "--root", str(hist), "--json"])
            prune_link = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(hist),
                    "--json",
                ]
            )
            if (
                show_link.returncode == 0
                or "non-regular" not in show_link.stdout
                or '"ok": true' in show_link.stdout
                or prune_link.returncode == 0
                or "non-regular" not in prune_link.stdout
                or not (hist / "dead.md").is_file()
                or (hist / "dead.md").read_bytes() != b"summary.md"
            ):
                failures.append(
                    f"historical symlink should be refused: {show_link.stdout} {prune_link.stdout}"
                )
            else:
                print("[PASS] show and prune refuse a historical symlink blob")

        bad_utf = tmp / "bad-utf"
        bad_init = run(["init", "--root", str(bad_utf), "--json"])
        if bad_init.returncode != 0:
            failures.append(f"non-utf-8 store init failed: {bad_init.stdout}")
        else:
            git(bad_utf, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (bad_utf / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (bad_utf / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            git(bad_utf, ["add", "."])
            git(bad_utf, ["commit", "-m", "utf pages"])
            (bad_utf / "living.md").write_bytes(b"\xff\xfe not utf-8\n")
            bad_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(bad_utf),
                    "--json",
                ]
            )
            if (
                bad_run.returncode == 0
                or "non-utf-8" not in bad_run.stdout
                or not (bad_utf / "dead.md").is_file()
            ):
                failures.append(f"non-utf-8 page should block prune: {bad_run.stdout} {bad_run.stderr}")
            else:
                print("[PASS] prune refuses a non-utf-8 page before deletion")

        restore = tmp / "restore"
        restore.mkdir()
        _rewrite_store(restore, "gone.md", b"back\n", must_exist=False, mode=0o644)
        restored = restore / "gone.md"
        leftover = list(restore.glob(".atlas-prune-*"))
        if (
            restored.read_bytes() != b"back\n"
            or restored.is_symlink()
            or stat.S_IMODE(restored.stat().st_mode) != 0o644
            or restored.stat().st_nlink != 1
            or leftover
        ):
            failures.append(f"absent rollback did not restore a regular page: {leftover}")
        else:
            print("[PASS] rollback creates an absent page without a temp link")
        foreign = restore / "foreign.md"
        foreign.write_bytes(b"other\n")
        foreign.chmod(0o644)
        try:
            _rewrite_store(restore, "foreign.md", b"back\n", must_exist=False, mode=0o644)
        except RefError:
            if foreign.read_bytes() != b"other\n":
                failures.append("rollback replaced a foreign page")
            else:
                print("[PASS] rollback refuses to replace a foreign page")
        else:
            failures.append("rollback should refuse a foreign page")
        same = restore / "same.md"
        same.write_bytes(b"back\n")
        same.chmod(0o644)
        _rewrite_store(restore, "same.md", b"back\n", must_exist=False, mode=0o644)
        if same.read_bytes() != b"back\n" or same.stat().st_nlink != 1:
            failures.append("matching rollback changed an already restored page")
        else:
            print("[PASS] rollback accepts an already restored page")
        link = restore / "link.md"
        link.symlink_to("foreign.md")
        try:
            _rewrite_store(restore, "link.md", b"back\n", must_exist=False, mode=0o644)
        except RefError:
            if not link.is_symlink() or link.read_bytes() != b"other\n":
                failures.append("rollback replaced a symlink")
            else:
                print("[PASS] rollback refuses to replace a symlink")
        else:
            failures.append("rollback should refuse a symlink")

        try:
            yes_kind = _parse_relation_value("[{path: dead.md, kind: yes}]")
        except RefError as exc:
            failures.append(f"schema 2.0 kind yes should stay a string: {exc}")
        else:
            if yes_kind != [{"path": "dead.md", "kind": "yes"}]:
                failures.append(f"schema 2.0 kind yes was coerced: {yes_kind}")
            else:
                print("[PASS] relation parser keeps YAML 1.1 yes as a string")

        yes_store = tmp / "yes-kind"
        yes_init = run(["init", "--root", str(yes_store), "--schema-version", "2.0", "--json"])
        if yes_init.returncode != 0:
            failures.append(f"yes-kind store init failed: {yes_init.stdout}")
        else:
            git(yes_store, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (yes_store / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (yes_store / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (yes_store / "living.md").write_text(
                page("Living", "relates_to: [{path: dead.md, kind: yes}]\n", prose),
                encoding="utf-8",
            )
            git(yes_store, ["add", "."])
            git(yes_store, ["commit", "-m", "yes kind"])
            yes_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(yes_store),
                    "--json",
                ]
            )
            living = (yes_store / "living.md").read_text(encoding="utf-8")
            if yes_run.returncode != 0 or "kind: yes" not in living or "path: summary.md" not in living:
                failures.append(f"kind yes should be retargeted: {yes_run.stdout}\n{living}")
            else:
                print("[PASS] prune retargets a schema 2.0 kind yes relation")

        stale = tmp / "stale-index"
        stale.mkdir()
        (stale / "living.md").write_text("tip\n", encoding="utf-8")
        poisoned = ProjectedPage(
            page_id="living.md",
            path="living.md",
            role="concept",
            digest="d",
            meta={"title": "Living", "relates_to": [{"path": "dead.md", "kind": "related", "ref": "abc"}]},
            body="tip",
            title="Living",
            description="",
            edges=[{"target": "dead.md", "kind": "related", "direction": "outgoing"}],
        )
        db_dir = stale / ".atlas-index" / "recall" / "generations" / "old"
        db_dir.mkdir(parents=True)
        db = db_dir / "projection.sqlite"
        recall_index._write_sqlite(db, [poisoned], "digest")
        loaded = recall_index.pages_from_db(db)
        if not loaded or loaded[0].edges:
            failures.append(f"persisted history edge should not load: {loaded[0].edges if loaded else loaded}")
        else:
            print("[PASS] recall load drops a persisted history edge")
        pointer = {
            "complete": True,
            "corpus_digest": "digest",
            "cheap_fingerprint": cheap_fingerprint(stale, None),
            "db": ".atlas-index/recall/generations/old/projection.sqlite",
        }
        current = stale / ".atlas-index" / "recall" / "current.json"
        current.write_text(json.dumps(pointer), encoding="utf-8")
        if recall_index.matching_fast_path(stale, None) is not None:
            failures.append("a matching fingerprint must not serve a stale digest")
        else:
            print("[PASS] fast path rejects a fingerprint-only recall generation")
        pointer["corpus_digest"] = content_digest(stale, None)
        current.write_text(json.dumps(pointer), encoding="utf-8")
        if recall_index.matching_fast_path(stale, None) != db.resolve():
            failures.append(
                f"matching content digest should take the fast path: {pointer['corpus_digest']}"
            )
        else:
            print("[PASS] fast path accepts a generation whose content digest matches")

        future = tmp / "future-rev"
        future_init = run(["init", "--root", str(future), "--json"])
        if future_init.returncode != 0:
            failures.append(f"future-rev store init failed: {future_init.stdout}")
        else:
            git(future, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (future / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (future / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (future / "living.md").write_text(
                page("Living", "relates_to:\n  - path: dead.md\n    kind: related\n", f"See [dead](dead.md). {prose}"),
                encoding="utf-8",
            )
            git(future, ["add", "."])
            git(future, ["commit", "-m", "trial"])
            before_living = (future / "living.md").read_text(encoding="utf-8")
            git(future, ["commit", "--allow-empty", "-m", "later snapshot"])
            later = subprocess.run(
                ["git", "rev-parse", "HEAD"],
                cwd=future,
                text=True,
                capture_output=True,
                check=True,
            ).stdout.strip()
            git(future, ["reset", "--hard", "HEAD~1"])
            later_prune = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    later,
                    "--kind",
                    "derived_from",
                    "--root",
                    str(future),
                    "--json",
                ]
            )
            if (
                later_prune.returncode == 0
                or not (future / "dead.md").is_file()
                or (future / "living.md").read_text(encoding="utf-8") != before_living
                or "ancestor" not in later_prune.stdout
            ):
                failures.append(f"descendant rev should be refused before mutation: {later_prune.stdout}")
            else:
                print("[PASS] prune refuses a descendant rev with matching blobs")

        moved_tip = tmp / "moved-tip"
        moved_init = run(["init", "--root", str(moved_tip), "--json"])
        if moved_init.returncode != 0:
            failures.append(f"moved-tip store init failed: {moved_init.stdout}")
        else:
            git(moved_tip, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (moved_tip / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (moved_tip / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (moved_tip / "living.md").write_text(
                page("Living", "relates_to:\n  - path: dead.md\n    kind: related\n", f"See [dead](dead.md). {prose}"),
                encoding="utf-8",
            )
            git(moved_tip, ["add", "."])
            git(moved_tip, ["commit", "-m", "trial"])
            snapshot = subprocess.run(
                ["git", "rev-parse", "HEAD"],
                cwd=moved_tip,
                text=True,
                capture_output=True,
                check=True,
            ).stdout.strip()
            before_living = (moved_tip / "living.md").read_text(encoding="utf-8")
            git(moved_tip, ["checkout", "--orphan", "unrelated"])
            git(moved_tip, ["commit", "-m", "unrelated tip with the same blobs"])
            unrelated = subprocess.run(
                ["git", "rev-parse", "HEAD"],
                cwd=moved_tip,
                text=True,
                capture_output=True,
                check=True,
            ).stdout.strip()
            git(moved_tip, ["checkout", "main"])
            import atlas_cli.commands.refcmd as moved_refcmd

            real_lock = moved_refcmd._lock_fd
            moved = {"done": False}

            def move_tip_under_lock(fd, label):
                real_lock(fd, label)
                if not moved["done"] and label == "summary.md":
                    moved["done"] = True
                    git(moved_tip, ["update-ref", "HEAD", unrelated])

            moved_refcmd._lock_fd = move_tip_under_lock
            captured = io.StringIO()
            try:
                with contextlib.redirect_stdout(captured):
                    moved_code = run_prune(
                        str(moved_tip),
                        "summary.md",
                        ("dead.md",),
                        snapshot,
                        "derived_from",
                        True,
                    )
            finally:
                moved_refcmd._lock_fd = real_lock
            moved_out = captured.getvalue()
            if (
                moved_code == 0
                or not moved["done"]
                or not (moved_tip / "dead.md").is_file()
                or (moved_tip / "living.md").read_text(encoding="utf-8") != before_living
                or "ancestor" not in moved_out
            ):
                failures.append(f"moved tip should be refused before delete: {moved_out}")
            else:
                print("[PASS] prune refuses a tip that moved off the snapshot before delete")

            import atlas_cli.commands.refcmd as refcmd

            real_exchange = refcmd._exchange_names
            swapped = {"done": False}

            def replace_destination(dirfd, src, dst):
                real_exchange(dirfd, src, dst)
                if not swapped["done"] and dst == "living.md":
                    swapped["done"] = True
                    os.unlink(dst, dir_fd=dirfd)
                    fd = os.open(dst, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644, dir_fd=dirfd)
                    os.write(fd, b"racer page\n")
                    os.close(fd)

            refcmd._exchange_names = replace_destination
            try:
                raced = run_prune(
                    str(future),
                    "summary.md",
                    ("dead.md",),
                    "HEAD",
                    "derived_from",
                    True,
                )
            finally:
                refcmd._exchange_names = real_exchange
            displaced = [
                path.read_text(encoding="utf-8")
                for path in future.glob(".atlas-prune-*")
                if path.is_file()
            ]
            if (
                raced == 0
                or not (future / "dead.md").is_file()
                or (future / "living.md").read_text(encoding="utf-8") != "racer page\n"
                or before_living not in displaced
            ):
                failures.append("concurrent replacement was deleted with the displaced page")
            else:
                print("[PASS] prune keeps a concurrent replacement and the displaced page")
            (future / "living.md").write_text(before_living, encoding="utf-8")
            for path in future.glob(".atlas-prune-*"):
                path.unlink()

            real_exchange = refcmd._exchange_names
            overwritten = {"done": False}

            def overwrite_destination(dirfd, src, dst):
                real_exchange(dirfd, src, dst)
                if not overwritten["done"] and dst == "living.md":
                    overwritten["done"] = True
                    fd = os.open(dst, os.O_WRONLY | os.O_NOFOLLOW, dir_fd=dirfd)
                    try:
                        os.ftruncate(fd, 0)
                        os.write(fd, b"racer page\n")
                    finally:
                        os.close(fd)

            refcmd._exchange_names = overwrite_destination
            try:
                raced_bytes = run_prune(
                    str(future),
                    "summary.md",
                    ("dead.md",),
                    "HEAD",
                    "derived_from",
                    True,
                )
            finally:
                refcmd._exchange_names = real_exchange
            overwritten_left = [
                path.read_text(encoding="utf-8")
                for path in future.glob(".atlas-prune-*")
                if path.is_file()
            ]
            if (
                raced_bytes == 0
                or not (future / "dead.md").is_file()
                or (future / "living.md").read_text(encoding="utf-8") != "racer page\n"
                or before_living not in overwritten_left
            ):
                failures.append("in-place replacement was deleted with the displaced page")
            else:
                print("[PASS] prune keeps an in-place replacement and the displaced page")

        summary_only = tmp / "summary-rewritten"
        summary_init = run(["init", "--root", str(summary_only), "--json"])
        if summary_init.returncode != 0:
            failures.append(f"summary-rewritten store init failed: {summary_init.stdout}")
        else:
            git(summary_only, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (summary_only / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (summary_only / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (summary_only / "other.md").write_text(page("Other", "relates_to: []\n", prose), encoding="utf-8")
            git(summary_only, ["add", "."])
            git(summary_only, ["commit", "-m", "summary only"])
            listed = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(summary_only),
                    "--json",
                ]
            )
            try:
                listed_payload = json.loads(listed.stdout)
            except json.JSONDecodeError:
                listed_payload = {}
            if listed.returncode != 0 or "summary.md" not in listed_payload.get("rewritten", []):
                failures.append(f"summary history edge was omitted from rewritten: {listed.stdout}")
            else:
                print("[PASS] prune records the summary when history edges change it")

        reappear = tmp / "drop-reappear"
        reappear_init = run(["init", "--root", str(reappear), "--json"])
        if reappear_init.returncode != 0:
            failures.append(f"drop-reappear store init failed: {reappear_init.stdout}")
        else:
            git(reappear, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (reappear / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (reappear / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            git(reappear, ["add", "."])
            git(reappear, ["commit", "-m", "drop reappear"])
            before_dead = (reappear / "dead.md").read_text(encoding="utf-8")
            import atlas_cli.commands.refcmd as refcmd

            real_absent = refcmd._name_is_absent
            seen = {"n": 0}

            def recreate_drop(dirfd, name):
                absent = real_absent(dirfd, name)
                if name == "dead.md":
                    seen["n"] += 1
                    if seen["n"] >= 2 and absent:
                        fd = os.open(name, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644, dir_fd=dirfd)
                        os.write(fd, b"racer page\n")
                        os.close(fd)
                        return False
                return absent

            refcmd._name_is_absent = recreate_drop
            try:
                reappeared = run_prune(
                    str(reappear),
                    "summary.md",
                    ("dead.md",),
                    "HEAD",
                    "derived_from",
                    True,
                )
            finally:
                refcmd._name_is_absent = real_absent
            originals = [before_dead]
            originals.extend(path.read_text(encoding="utf-8") for path in reappear.glob(".atlas-prune-drop-*"))
            if reappeared == 0 or before_dead not in originals:
                failures.append("recreated drop path was deleted as a successful prune")
            else:
                print("[PASS] prune refuses a drop when the name reappears")

        cleanup = tmp / "cleanup-rewrite"
        cleanup_init = run(["init", "--root", str(cleanup), "--json"])
        if cleanup_init.returncode != 0:
            failures.append(f"cleanup-rewrite store init failed: {cleanup_init.stdout}")
        else:
            git(cleanup, ["init", "-b", "main"])
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (cleanup / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (cleanup / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (cleanup / "living.md").write_text(
                page("Living", "relates_to:\n  - path: dead.md\n    kind: related\n", f"See [dead](dead.md). {prose}"),
                encoding="utf-8",
            )
            git(cleanup, ["add", "."])
            git(cleanup, ["commit", "-m", "trial"])
            before_living = (cleanup / "living.md").read_text(encoding="utf-8")
            import atlas_cli.commands.refcmd as refcmd

            real_unlink = os.unlink
            unlinked = {"temps": 0}

            def failing_temp_unlink(path, *args, **kwargs):
                if str(path).startswith(".atlas-prune-") and unlinked["temps"] == 0:
                    unlinked["temps"] += 1
                    raise OSError("injected temp unlink failure")
                return real_unlink(path, *args, **kwargs)

            os.unlink = failing_temp_unlink
            try:
                undone = run_prune(
                    str(cleanup),
                    "summary.md",
                    ("dead.md",),
                    "HEAD",
                    "derived_from",
                    True,
                )
            finally:
                os.unlink = real_unlink
            if (
                undone == 0
                or not (cleanup / "dead.md").is_file()
                or (cleanup / "living.md").read_text(encoding="utf-8") != before_living
                or list(cleanup.glob(".atlas-prune-*"))
            ):
                failures.append("temp unlink failure left a rewritten tip page")
            else:
                print("[PASS] temp unlink failure exchanges the original page back")

            real_rollback = refcmd._rollback_exchange
            rollbacks = {"n": 0}

            def failing_rollback(*args, **kwargs):
                rollbacks["n"] += 1
                if rollbacks["n"] == 1:
                    raise RefError("injected rollback failure")
                return real_rollback(*args, **kwargs)

            unlinked["temps"] = 0
            os.unlink = failing_temp_unlink
            refcmd._rollback_exchange = failing_rollback
            try:
                recorded = run_prune(
                    str(cleanup),
                    "summary.md",
                    ("dead.md",),
                    "HEAD",
                    "derived_from",
                    True,
                )
            finally:
                os.unlink = real_unlink
                refcmd._rollback_exchange = real_rollback
            if (
                recorded == 0
                or not (cleanup / "dead.md").is_file()
                or (cleanup / "living.md").read_text(encoding="utf-8") != before_living
            ):
                failures.append("completed exchange was not rolled back with the prune")
            else:
                print("[PASS] failed undo of a completed exchange is rolled back with the prune")

            foreign_dir = tmp / "rollback-foreign-temp"
            foreign_dir.mkdir()
            dirfd = os.open(foreign_dir, os.O_RDONLY)
            try:
                live = foreign_dir / "living.md"
                live.write_bytes(b"replacement-bytes\n")
                written = live.stat()
                displaced = foreign_dir / ".atlas-prune-living.md"
                displaced.write_bytes(b"original-bytes\n")
                original = displaced.stat()
                displaced.unlink()
                displaced.write_bytes(b"foreign-bytes\n")
                raised = False
                try:
                    refcmd._rollback_exchange(
                        dirfd,
                        displaced.name,
                        live.name,
                        written.st_dev,
                        written.st_ino,
                        original.st_dev,
                        original.st_ino,
                        b"original-bytes\n",
                        live.name,
                    )
                except RefError:
                    raised = True
                if (
                    not raised
                    or live.stat().st_ino != written.st_ino
                    or live.read_bytes() != b"replacement-bytes\n"
                    or displaced.read_bytes() != b"foreign-bytes\n"
                ):
                    failures.append("rollback exchanged a replaced temp into the live page")
                else:
                    print("[PASS] rollback leaves the live page when the temp was replaced")
            finally:
                os.close(dirfd)

            restore_dir = tmp / "restore-noreplace"
            restore_dir.mkdir()
            restore_fd = os.open(restore_dir, os.O_RDONLY)
            real_rename = os.rename
            rename_calls = {"n": 0}

            def tracking_rename(*args, **kwargs):
                rename_calls["n"] += 1
                return real_rename(*args, **kwargs)

            os.rename = tracking_rename
            try:
                occupied = restore_dir / "dead.md"
                occupied.write_bytes(b"foreign\n")
                parked = restore_dir / ".atlas-prune-drop-x.tmp"
                parked.write_bytes(b"checked\n")
                refused_replace = False
                try:
                    refcmd._restore_displaced(restore_fd, occupied.name, parked.name, occupied.name)
                except RefError as exc:
                    refused_replace = "displaced file left" in str(exc)
                if (
                    not refused_replace
                    or occupied.read_bytes() != b"foreign\n"
                    or parked.read_bytes() != b"checked\n"
                    or rename_calls["n"]
                ):
                    failures.append("restore displaced replaced a name that appeared before rename")
                else:
                    print("[PASS] restore displaced refuses an occupied name without replacing it")

                occupied.unlink()
                rename_calls["n"] = 0
                refcmd._restore_displaced(restore_fd, occupied.name, parked.name, occupied.name)
                if occupied.read_bytes() != b"checked\n" or parked.exists() or rename_calls["n"]:
                    failures.append("restore displaced did not move an absent name without replace")
                else:
                    print("[PASS] restore displaced moves only when the name is absent")

                occupied.write_bytes(b"foreign-again\n")
                parked.write_bytes(b"checked-again\n")
                rename_calls["n"] = 0
                stayed = False
                try:
                    refcmd._restore_failed_unlink(
                        restore_fd,
                        occupied.name,
                        parked.name,
                        occupied.name,
                        OSError("injected unlink failure"),
                    )
                except RefError as exc:
                    stayed = "remains" in str(exc)
                if (
                    not stayed
                    or occupied.read_bytes() != b"foreign-again\n"
                    or parked.read_bytes() != b"checked-again\n"
                    or rename_calls["n"]
                ):
                    failures.append("failed unlink restore replaced a name created during rollback")
                else:
                    print("[PASS] failed unlink restore leaves an occupied name untouched")
            finally:
                os.rename = real_rename
                os.close(restore_fd)

        raced_drop = tmp / "raced-drop"
        raced_init = run(["init", "--root", str(raced_drop), "--json"])
        if raced_init.returncode != 0:
            failures.append(f"raced-drop store init failed: {raced_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(raced_drop, ["init", "-b", "main"])
            original_page = page("Dead", "relates_to: []\n", prose)
            (raced_drop / "dead.md").write_text(original_page, encoding="utf-8")
            (raced_drop / "dead.md").chmod(0o640)
            (raced_drop / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (raced_drop / "living.md").write_text(
                page("Living", "relates_to:\n  - path: dead.md\n    kind: related\n", f"See [dead](dead.md). {prose}"),
                encoding="utf-8",
            )
            git(raced_drop, ["add", "."])
            git(raced_drop, ["commit", "-m", "trial"])
            before_living = (raced_drop / "living.md").read_text(encoding="utf-8")
            real_claim = refcmd._rename_noreplace
            replaced = {"done": False}

            def replace_before_drop_claim(dirfd, src, dst):
                if not replaced["done"] and src == "dead.md":
                    replaced["done"] = True
                    os.unlink(src, dir_fd=dirfd)
                    fd = os.open(src, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644, dir_fd=dirfd)
                    os.write(fd, b"racer-drop\n")
                    os.close(fd)
                return real_claim(dirfd, src, dst)

            refcmd._rename_noreplace = replace_before_drop_claim
            try:
                raced = run_prune(
                    str(raced_drop),
                    "summary.md",
                    ("dead.md",),
                    "HEAD",
                    "derived_from",
                    True,
                )
            finally:
                refcmd._rename_noreplace = real_claim
            recovered = [
                path
                for path in raced_drop.glob(".atlas-prune-recover-*")
                if path.is_file() and path.read_text(encoding="utf-8") == original_page
            ]
            if (
                raced == 0
                or not replaced["done"]
                or (raced_drop / "dead.md").read_bytes() != b"racer-drop\n"
                or (raced_drop / "living.md").read_text(encoding="utf-8") != before_living
                or not recovered
                or stat.S_IMODE(recovered[0].stat().st_mode) != 0o640
            ):
                failures.append("drop rename of a replacement lost the checked page")
            else:
                print("[PASS] drop rename of a replacement keeps the checked page")

        occupied_drop = tmp / "occupied-drop"
        occupied_drop.mkdir()
        git(occupied_drop, ["init", "-b", "main"])
        (occupied_drop / "dead.md").write_text("same\n", encoding="utf-8")
        git(occupied_drop, ["add", "dead.md"])
        git(occupied_drop, ["commit", "-m", "blob"])
        occupied_blob = subprocess.run(
            ["git", "rev-parse", "HEAD:dead.md"],
            cwd=occupied_drop,
            text=True,
            capture_output=True,
            check=False,
        ).stdout.strip()
        real_claim = ref_mod._rename_noreplace
        occupied = {"dst": ""}

        def colliding_claim(dirfd, src, dst):
            occupied["dst"] = dst
            os.unlink(src, dir_fd=dirfd)
            fd = os.open(src, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o644, dir_fd=dirfd)
            os.write(fd, b"reappeared\n")
            os.close(fd)
            fd = os.open(dst, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o644, dir_fd=dirfd)
            os.write(fd, b"only-copy\n")
            os.close(fd)
            return real_claim(dirfd, src, dst)

        ref_mod._rename_noreplace = colliding_claim
        try:
            _unlink_store(occupied_drop, "dead.md", occupied_drop, occupied_blob)
        except RefError:
            refused_collision = True
        else:
            refused_collision = False
        finally:
            ref_mod._rename_noreplace = real_claim
        parked = occupied_drop / occupied["dst"] if occupied["dst"] else None
        if (
            not refused_collision
            or (occupied_drop / "dead.md").read_bytes() != b"reappeared\n"
            or parked is None
            or not parked.is_file()
            or parked.read_bytes() != b"only-copy\n"
        ):
            failures.append("drop claim overwrote a destination that already existed")
        else:
            print("[PASS] drop claim refuses an occupied destination")

        scalar = tmp / "scalar-drop"
        scalar_init = run(["init", "--root", str(scalar), "--json"])
        if scalar_init.returncode != 0:
            failures.append(f"scalar store init failed: {scalar_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(scalar, ["init", "-b", "main"])
            (scalar / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (scalar / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (scalar / "living.md").write_text(page("Living", "relates_to: dead.md\n", prose), encoding="utf-8")
            git(scalar, ["add", "."])
            git(scalar, ["commit", "-m", "scalar edge"])
            before_living = (scalar / "living.md").read_text(encoding="utf-8")
            scalar_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(scalar),
                    "--json",
                ]
            )
            if (
                scalar_run.returncode == 0
                or "Traceback" in scalar_run.stderr
                or not (scalar / "dead.md").is_file()
                or (scalar / "living.md").read_text(encoding="utf-8") != before_living
                or "unsupported relates_to" not in scalar_run.stdout
            ):
                failures.append(f"scalar relates_to naming a drop should refuse: {scalar_run.stdout} {scalar_run.stderr}")
            else:
                print("[PASS] prune refuses a scalar relates_to that names a drop")

        oser = tmp / "rewrite-oserror"
        oser_init = run(["init", "--root", str(oser), "--json"])
        if oser_init.returncode != 0:
            failures.append(f"oserror store init failed: {oser_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(oser, ["init", "-b", "main"])
            (oser / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (oser / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (oser / "living.md").write_text(
                page(
                    "Living",
                    "relates_to:\n  - path: dead.md\n    kind: derived_from\n",
                    prose,
                ),
                encoding="utf-8",
            )
            git(oser, ["add", "."])
            git(oser, ["commit", "-m", "edge"])
            real_rewrite = refcmd._rewrite_store

            def failing_rewrite(*_args, **_kwargs):
                raise OSError(5, "Input/output error")

            refcmd._rewrite_store = failing_rewrite
            try:
                recorded = run_prune(
                    str(oser),
                    "summary.md",
                    ("dead.md",),
                    "HEAD",
                    "derived_from",
                    True,
                )
            finally:
                refcmd._rewrite_store = real_rewrite
            if recorded == 0 or not (oser / "dead.md").is_file() or not (oser / "living.md").is_file():
                failures.append("OSError during rewrite should refuse without deleting the drop")
            else:
                print("[PASS] prune turns a rewrite OSError into a non-zero JSON result")

        framed = tmp / "frame-gate"
        framed_init = init_legacy(framed)
        if framed_init.returncode != 0:
            failures.append(f"frame-gate store init failed: {framed_init.stderr}")
        else:
            git(framed, ["init", "-b", "main"])
            concepts = framed / "concepts"
            write_index(concepts, "Concepts")
            write_page(concepts / "memory.md", "memory", "Memory", "2026-09-27")
            write_page(
                concepts / "g1.md",
                "gist",
                "Gist one",
                "2026-09-27",
                [{"path": "concepts/memory.md", "kind": "derived_from"}],
            )
            write_page(
                concepts / "g2.md",
                "gist",
                "Gist two",
                "2026-09-27",
                [{"path": "concepts/memory.md", "kind": "derived_from"}],
            )
            write_page(
                concepts / "frame.md",
                "frame",
                "Frame",
                "2026-09-27",
                [
                    {"path": "concepts/g1.md", "kind": "related"},
                    {"path": "concepts/g2.md", "kind": "related"},
                ],
            )
            write_page(framed / "summary.md", "memory", "Summary", "2026-09-27")
            git(framed, ["add", "."])
            git(framed, ["commit", "-m", "frame"])
            rung = run(["schema", "memory-rung", "--set", "error", "--root", str(framed), "--json"])
            before_frame = (concepts / "frame.md").read_text(encoding="utf-8")
            frame_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "concepts/g1.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(framed),
                    "--json",
                ]
            )
            if (
                rung.returncode != 0
                or frame_run.returncode == 0
                or "would fail compile" not in frame_run.stdout
                or not (concepts / "g1.md").is_file()
                or (concepts / "frame.md").read_text(encoding="utf-8") != before_frame
            ):
                failures.append(
                    f"prune should roll back a frame compile failure: {rung.stdout} {frame_run.stdout} {frame_run.stderr}"
                )
            else:
                print("[PASS] prune rolls back when the tip compile gate goes red")

        raced_link = tmp / "raced-link-after-rewrite"
        raced_link_init = run(["init", "--root", str(raced_link), "--json"])
        if raced_link_init.returncode != 0:
            failures.append(f"raced-link store init failed: {raced_link_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(raced_link, ["init", "-b", "main"])
            (raced_link / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (raced_link / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (raced_link / "living.md").write_text(page("Living", "relates_to: []\n", prose), encoding="utf-8")
            git(raced_link, ["add", "."])
            git(raced_link, ["commit", "-m", "edge"])
            before_living = (raced_link / "living.md").read_text(encoding="utf-8")
            real_unlink_store = refcmd._unlink_store

            def linking_unlink(store, rel, repo, expected):
                if rel == "dead.md":
                    living = store / "living.md"
                    living.write_text(
                        living.read_text(encoding="utf-8").replace(
                            "relates_to: []\n",
                            "relates_to:\n  - path: dead.md\n    kind: related\n",
                            1,
                        ),
                        encoding="utf-8",
                    )
                return real_unlink_store(store, rel, repo, expected)

            refcmd._unlink_store = linking_unlink
            try:
                raced_code = run_prune(
                    str(raced_link),
                    "summary.md",
                    ("dead.md",),
                    "HEAD",
                    "derived_from",
                    True,
                )
            finally:
                refcmd._unlink_store = real_unlink_store
            raced_living = (raced_link / "living.md").read_text(encoding="utf-8")
            if (
                raced_code == 0
                or not (raced_link / "dead.md").is_file()
                or "path: dead.md" not in raced_living
                or raced_living == before_living
            ):
                failures.append("prune overwrote a concurrent link or left the drop deleted")
            else:
                print("[PASS] prune restores its drop and leaves a concurrent link in place")

        already_red = tmp / "already-red"
        already_init = run(["init", "--root", str(already_red), "--json"])
        if already_init.returncode != 0:
            failures.append(f"already-red store init failed: {already_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(already_red, ["init", "-b", "main"])
            (already_red / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (already_red / "other.md").write_text(page("Other", "relates_to: []\n", prose), encoding="utf-8")
            (already_red / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (already_red / "living.md").write_text(
                page("Living", "relates_to:\n  - path: missing.md\n    kind: related\n", prose),
                encoding="utf-8",
            )
            git(already_red, ["add", "."])
            git(already_red, ["commit", "-m", "already red"])
            red_run = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(already_red),
                    "--json",
                ]
            )
            if (
                red_run.returncode == 0
                or "would fail compile" not in red_run.stdout
                or not (already_red / "dead.md").is_file()
            ):
                failures.append(f"pre-existing critical compile should block prune: {red_run.stdout}")
            else:
                print("[PASS] prune refuses when compile stays red")

        locked = tmp / "stable-lock"
        locked_init = run(["init", "--root", str(locked), "--json"])
        if locked_init.returncode != 0:
            failures.append(f"stable-lock store init failed: {locked_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(locked, ["init", "-b", "main"])
            (locked / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (locked / "other.md").write_text(page("Other", "relates_to: []\n", prose), encoding="utf-8")
            (locked / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            git(locked, ["add", "."])
            git(locked, ["commit", "-m", "lock"])
            first_lock = run_prune(str(locked), "summary.md", ("dead.md",), "HEAD", "derived_from", True)
            lock_path = locked / ".atlas-ref-prune.lock"
            first_ino = lock_path.stat().st_ino if lock_path.is_file() else None
            second_lock = run_prune(str(locked), "summary.md", ("other.md",), "HEAD", "derived_from", True)
            second_ino = lock_path.stat().st_ino if lock_path.is_file() else None
            if first_lock != 0 or second_lock != 0 or first_ino is None or first_ino != second_ino:
                failures.append(
                    f"prune lock inode changed between runs: {first_lock} {second_lock} {first_ino} {second_ino}"
                )
            else:
                print("[PASS] prune keeps one lock inode across runs")

        linked_lock = tmp / "linked-lock"
        linked_lock_init = run(["init", "--root", str(linked_lock), "--json"])
        if linked_lock_init.returncode != 0:
            failures.append(f"linked-lock store init failed: {linked_lock_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(linked_lock, ["init", "-b", "main"])
            (linked_lock / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (linked_lock / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            git(linked_lock, ["add", "."])
            git(linked_lock, ["commit", "-m", "lock symlink"])
            outside_lock = tmp / "outside-lock"
            outside_lock.write_text("outside lock\n", encoding="utf-8")
            (linked_lock / ".atlas-ref-prune.lock").symlink_to(outside_lock)
            lock_buf = io.StringIO()
            with contextlib.redirect_stdout(lock_buf):
                linked_lock_code = run_prune(
                    str(linked_lock),
                    "summary.md",
                    ("dead.md",),
                    "HEAD",
                    "derived_from",
                    True,
                )
            if (
                linked_lock_code == 0
                or "symlink" not in lock_buf.getvalue()
                or outside_lock.read_text(encoding="utf-8") != "outside lock\n"
                or not (linked_lock / ".atlas-ref-prune.lock").is_symlink()
                or not (linked_lock / "dead.md").is_file()
            ):
                failures.append(f"prune should refuse a lock symlink: {lock_buf.getvalue()}")
            else:
                print("[PASS] prune refuses a lock symlink")

        partial = tmp / "partial-rollback"
        partial_init = run(["init", "--root", str(partial), "--json"])
        if partial_init.returncode != 0:
            failures.append(f"partial-rollback store init failed: {partial_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(partial, ["init", "-b", "main"])
            (partial / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (partial / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (partial / "living.md").write_text(
                page("Living", "relates_to:\n  - path: dead.md\n    kind: related\n", prose),
                encoding="utf-8",
            )
            (partial / "other.md").write_text(
                page("Other", "relates_to:\n  - path: dead.md\n    kind: related\n", prose),
                encoding="utf-8",
            )
            git(partial, ["add", "."])
            git(partial, ["commit", "-m", "partial"])
            before = {
                rel: (partial / rel).read_text(encoding="utf-8")
                for rel in ("living.md", "other.md", "summary.md")
            }
            real_rewrite = refcmd._rewrite_store
            real_critical = refcmd._compile_critical
            failed_restore = {"rel": ""}

            def red_compile(_store):
                return {("injected", "living.md", "injected critical")}

            def fail_one_restore(store, rel, data, **kwargs):
                if kwargs.get("must_exist", True) and kwargs.get("mode") is not None and not failed_restore["rel"]:
                    failed_restore["rel"] = rel
                    raise RefError("injected rollback conflict")
                return real_rewrite(store, rel, data, **kwargs)

            refcmd._compile_critical = red_compile
            refcmd._rewrite_store = fail_one_restore
            partial_buf = io.StringIO()
            try:
                with contextlib.redirect_stdout(partial_buf):
                    partial_code = run_prune(
                        str(partial),
                        "summary.md",
                        ("dead.md",),
                        "HEAD",
                        "derived_from",
                        True,
                    )
            finally:
                refcmd._rewrite_store = real_rewrite
                refcmd._compile_critical = real_critical
            failed_rel = failed_restore["rel"]
            restored = [
                rel
                for rel, text in before.items()
                if rel != failed_rel and (partial / rel).read_text(encoding="utf-8") == text
            ]
            left_rewritten = (
                failed_rel in before
                and (partial / failed_rel).read_text(encoding="utf-8") != before[failed_rel]
            )
            if (
                partial_code == 0
                or "roll back" not in partial_buf.getvalue()
                or "injected rollback conflict" not in partial_buf.getvalue()
                or not (partial / "dead.md").is_file()
                or not left_rewritten
                or not restored
            ):
                failures.append(
                    f"partial rollback should restore the drop and later pages: {partial_buf.getvalue()} failed={failed_rel} restored={restored}"
                )
            else:
                print("[PASS] prune continues rollback after one restore fails")

        warned = tmp / "new-warning"
        warned_init = run(["init", "--root", str(warned), "--json"])
        if warned_init.returncode != 0:
            failures.append(f"warning-gate store init failed: {warned_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            git(warned, ["init", "-b", "main"])
            (warned / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (warned / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (warned / "living.md").write_text(
                page("Living", "relates_to:\n  - path: dead.md\n    kind: related\n", prose),
                encoding="utf-8",
            )
            git(warned, ["add", "."])
            git(warned, ["commit", "-m", "warning gate"])
            before_living = (warned / "living.md").read_text(encoding="utf-8")
            calls = {"n": 0}
            real_warnings = refcmd._blocking_warnings

            def gained_warning(store):
                calls["n"] += 1
                if calls["n"] == 1:
                    return set()
                return {("page_contract", "living.md", "injected blocking warning")}

            refcmd._blocking_warnings = gained_warning
            warn_buf = io.StringIO()
            try:
                with contextlib.redirect_stdout(warn_buf):
                    warn_code = run_prune(
                        str(warned),
                        "summary.md",
                        ("dead.md",),
                        "HEAD",
                        "derived_from",
                        True,
                    )
            finally:
                refcmd._blocking_warnings = real_warnings
            if (
                warn_code == 0
                or "would fail compile" not in warn_buf.getvalue()
                or "injected blocking warning" not in warn_buf.getvalue()
                or not (warned / "dead.md").is_file()
                or (warned / "living.md").read_text(encoding="utf-8") != before_living
            ):
                failures.append(f"new blocking warning should roll prune back: {warn_buf.getvalue()}")
            else:
                print("[PASS] prune rolls back when compile gains a blocking warning")

        import builtins

        saved_fcntl = sys.modules.get("fcntl")
        real_import = builtins.__import__

        def block_fcntl(name, *args, **kwargs):
            if name == "fcntl":
                raise ImportError("no fcntl")
            return real_import(name, *args, **kwargs)

        sys.modules.pop("fcntl", None)
        builtins.__import__ = block_fcntl
        try:
            refcmd._lock_fd(0, "page.md")
        except RefError as exc:
            if "file locking" not in str(exc):
                failures.append(f"missing fcntl should name file locking: {exc}")
            else:
                print("[PASS] prune refuses when file locking cannot be imported")
        else:
            failures.append("lock should refuse when fcntl cannot be imported")
        finally:
            builtins.__import__ = real_import
            if saved_fcntl is not None:
                sys.modules["fcntl"] = saved_fcntl

        if not _relation_path_escapes(tmp, "bad\0name.md"):
            failures.append("embedded null in a relation path should be treated as escaping")
        else:
            print("[PASS] null-byte relation path is treated as escaping")

        null_store = tmp / "null-path"
        null_init = run(["init", "--root", str(null_store), "--json"])
        if null_init.returncode != 0:
            failures.append(f"null-path store init failed: {null_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (null_store / "bad.md").write_text(
                page("Bad", 'relates_to:\n  - path: "bad\\x00name.md"\n    kind: related\n', prose),
                encoding="utf-8",
            )
            compiled = run(["compile", "--root", str(null_store), "--json"])
            combined = compiled.stdout + compiled.stderr
            if "Traceback" in combined or compiled.returncode == 0:
                failures.append(f"null-byte relation path should fail compile as JSON: {combined}")
            else:
                try:
                    payload = json.loads(compiled.stdout)
                except json.JSONDecodeError:
                    failures.append(f"compile --json was not JSON: {combined}")
                else:
                    critical = payload.get("critical") or []
                    if not any(item.get("id") == "relates_to" for item in critical):
                        failures.append(f"null-byte path should be a relates_to finding: {critical}")
                    else:
                        print("[PASS] compile --json reports a null-byte relation path")

        rooted = tmp / "rooted"
        rooted_init = run(["init", "--root", str(rooted), "--json"])
        if rooted_init.returncode != 0:
            failures.append(f"rooted store init failed: {rooted_init.stdout}")
        else:
            prose = "This page keeps enough prose that compile does not treat it as a link list."
            (rooted / "dead.md").write_text(page("Dead", "relates_to: []\n", prose), encoding="utf-8")
            (rooted / "summary.md").write_text(page("Summary", "relates_to: []\n", prose), encoding="utf-8")
            (rooted / "living.md").write_text(
                page(
                    "Living",
                    "relates_to:\n  - path: dead.md\n    kind: related\n",
                    f"See [the trial](/dead.md#kept). {prose}",
                ),
                encoding="utf-8",
            )
            real_exists = Path.exists

            def absolute_dead_exists(self: Path) -> bool:
                if self.as_posix() == "/dead.md":
                    return True
                return real_exists(self)

            Path.exists = absolute_dead_exists  # type: ignore[method-assign]
            try:
                hits = refcmd._link_hits_drop(rooted, rooted / "living.md", "/dead.md#kept", {"dead.md"})
            finally:
                Path.exists = real_exists  # type: ignore[method-assign]
            if not hits:
                failures.append("root-relative link should ignore an existing filesystem /dead.md")
            else:
                print("[PASS] root-relative link ignores a filesystem path of the same name")
            protocol = refcmd._link_hits_drop(
                rooted, rooted / "living.md", "//example.invalid/dead.md", {"dead.md"}
            )
            bare_protocol = refcmd._link_hits_drop(
                rooted, rooted / "living.md", "//dead.md", {"dead.md"}
            )
            rewritten, count = refcmd.rewrite_markdown_links(
                "See [external](//example.invalid/dead.md) and [bare](//dead.md) and [trial](/dead.md).",
                rooted,
                rooted / "living.md",
                {"dead.md"},
                rooted / "summary.md",
            )
            if (
                protocol
                or bare_protocol
                or count != 1
                or "//example.invalid/dead.md" not in rewritten
                or "(//dead.md)" not in rewritten
                or "](/dead.md)" in rewritten
            ):
                failures.append(f"protocol-relative link must stay unchanged:\n{rewritten}")
            else:
                print("[PASS] protocol-relative link is not a store-root path")
            link_issues = _check_internal_links(
                rooted,
                rooted / "living.md",
                "See [host](/tmp) and [store](/dead.md) and [remote](//example.invalid/dead.md).",
            )
            link_msgs = [item.get("msg", "") for item in link_issues]
            if (
                not any("/tmp" in msg for msg in link_msgs)
                or any("/dead.md" in msg for msg in link_msgs)
                or any("//" in msg for msg in link_msgs)
            ):
                failures.append(f"compile link check disagreed with prune: {link_msgs}")
            else:
                print("[PASS] compile resolves a store-root link inside the store")
            outside = rooted.parent / "outside.md"
            outside.write_text("outside\n", encoding="utf-8")
            escaped = _check_internal_links(
                rooted,
                rooted / "living.md",
                "See [out](../outside.md#section) and [kept](dead.md).",
            )
            escaped_msgs = [item.get("msg", "") for item in escaped]
            if not any("outside.md" in msg for msg in escaped_msgs) or any("dead.md" in msg for msg in escaped_msgs):
                failures.append(f"relative link outside the store should be broken: {escaped_msgs}")
            else:
                print("[PASS] compile rejects a relative link that leaves the store")
            git(rooted, ["init", "-b", "main"])
            git(rooted, ["add", "."])
            git(rooted, ["commit", "-m", "rooted"])
            rooted_prune = run(
                [
                    "ref",
                    "prune",
                    "--summary",
                    "summary.md",
                    "--drop",
                    "dead.md",
                    "--ref",
                    "HEAD",
                    "--kind",
                    "derived_from",
                    "--root",
                    str(rooted),
                    "--json",
                ]
            )
            living = (rooted / "living.md").read_text(encoding="utf-8") if (rooted / "living.md").is_file() else ""
            if (
                rooted_prune.returncode != 0
                or (rooted / "dead.md").exists()
                or "[the trial](summary.md#kept)" not in living
                or "/dead.md" in living
            ):
                failures.append(
                    f"prune should retarget a store-root link: {rooted_prune.stdout} {rooted_prune.stderr}\n{living}"
                )
            else:
                print("[PASS] prune retargets a store-root markdown link")

        if failures:
            print("\n" + "\n".join(failures))
            return 1
        print("\nAll ref time-travel checks passed")
        return 0
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())

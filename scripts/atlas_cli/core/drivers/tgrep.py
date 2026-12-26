"""tgrep coarse driver: argv subprocess, Atlas-owned on-disk index, never serve.

Every tgrep subprocess goes through :func:`run_argv`, which passes the
allow-listed, credential-free environment from ``subprocess_env``.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
from contextlib import contextmanager, suppress
from pathlib import Path
from typing import Any, Callable, Iterable, Iterator

from .scan import tokenise
from .subprocess_env import external_driver_env
from .. import index_location, index_publish
from ..frontmatter import is_raw_type
from ..paths import join_under, mesh_symlink, note_skipped_symlink
from ..ignore_guard import ensure_indexes_ignored
from ..index_location import IndexLocationError
from ..projection import ProjectedPage, SKIP_TOP
from ..schema import staging_dir_name

PIN = "d55b022023518646c90742f4761488dc95633b73"
MISSING = "unsupported_capability: tgrep_binary_missing"
SERVE_FORBIDDEN = "tgrep_serve_forbidden"
SERVE_DETECTED = "tgrep_serve_detected"
NO_INDEX_FORBIDDEN = "tgrep_no_index_forbidden"
TIMEOUT = "tgrep_timeout"
INDEX_NAME = "tgrep"
DRIVER_TYPE = "tgrep"
DIGEST_NAME = "generation.json"
INDEX_TIMEOUT_SEC = 120
SEARCH_TIMEOUT_SEC = 30
Runner = Callable[..., subprocess.CompletedProcess[str]]


class TgrepError(RuntimeError):
    pass


def find_binary() -> Path | None:
    found = shutil.which("tgrep")
    return Path(found) if found else None


def capability(binary: Path | None | object = ..., store: Path | None = None) -> dict[str, Any]:
    resolved = find_binary() if binary is ... else binary
    present = bool(resolved)
    index = (index_location.INDEXES_REL / DRIVER_TYPE / "<atlas-id>").as_posix()
    location = None
    if store is not None:
        where = index_location.describe(store, DRIVER_TYPE)
        index = where["index_dir"] or index
        location = where["index_location"]
    out = {
        "id": "tgrep",
        "stages": ["coarse"],
        "supported": True,
        "pin": PIN,
        "binary": str(resolved) if resolved else None,
        "requires": ["disk_only_indexed_search", "tgrep_binary"],
        "serve": False,
        "index": index,
        "reason": "ok" if present else "tgrep binary not on PATH",
    }
    if location is not None:
        out["index_dir"] = index
        out["index_location"] = location
    return out


def index_dir(store: Path) -> Path:
    try:
        return index_location.index_dir(store, DRIVER_TYPE)
    except IndexLocationError as e:
        raise TgrepError(f"tgrep_index_escape: {e}") from e


def legacy_index_dir(store: Path) -> Path:
    return index_location.legacy_dir(store, DRIVER_TYPE)


def _rel(store: Path, raw: str) -> str | None:
    text = (raw or "").strip()
    if not text:
        return None
    path = Path(text)
    if path.is_absolute():
        try:
            return path.resolve().relative_to(store.resolve()).as_posix()
        except ValueError:
            return None
    return path.as_posix().lstrip("./")


def _guard_args(args: Iterable[str]) -> list[str]:
    out = [str(a) for a in args]
    if out and out[0] == "serve":
        raise TgrepError(SERVE_FORBIDDEN)
    if "--no-index" in out:
        raise TgrepError(NO_INDEX_FORBIDDEN)
    return out


def run_argv(
    binary: Path,
    args: list[str],
    *,
    cwd: Path,
    timeout: int,
) -> subprocess.CompletedProcess[str]:
    argv = _guard_args(args)
    return subprocess.run(
        [str(binary), *argv],
        cwd=str(cwd),
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
        env=external_driver_env(),
    )


def _detect_serve(store: Path, dest: Path) -> None:
    for path in (store / ".tgrep" / "serve.json", dest / "serve.json"):
        if mesh_symlink(path):
            note_skipped_symlink(path, "tgrep serve")
            continue
        if path.is_file():
            raise TgrepError(SERVE_DETECTED)


def _load_digest(dest: Path) -> str | None:
    meta = dest / DIGEST_NAME
    if mesh_symlink(meta):
        note_skipped_symlink(meta, "tgrep digest")
        return None
    if not meta.is_file():
        return None
    try:
        data = json.loads(meta.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None
    if not isinstance(data, dict) or not data.get("complete"):
        return None
    digest = data.get("corpus_digest")
    return str(digest) if digest else None


def _new_state(dest: Path, digest: str) -> str:
    """``fresh`` | ``stale`` (any index directory exists) | ``missing`` for the new location."""
    if _load_digest(dest) == digest:
        return index_location.FRESH
    if dest.exists() or dest.is_symlink():
        return index_location.STALE
    return index_location.MISSING


def ensure_index(
    store: Path,
    digest: str,
    *,
    corpus: Path | None = None,
    binary: Path | None = None,
    runner: Runner | None = None,
    warnings: list[dict[str, Any]] | None = None,
) -> tuple[Path, bool]:
    dest = index_dir(store)
    base = index_location.indexes_base(store)
    try:
        index_location.reject_symlink_escape(base, dest)
    except IndexLocationError as e:
        raise TgrepError(f"tgrep_index_escape: {e}") from e
    _detect_serve(store, dest)
    if corpus is None or corpus.resolve() == store.resolve():
        raise TgrepError("tgrep requires a restricted corpus")
    legacy = legacy_index_dir(store)
    choice = index_location.choose_source(
        _new_state(dest, digest),
        lambda: not legacy.is_symlink() and _load_digest(legacy) == digest,
    )
    if choice == index_location.USE_NEW:
        return dest, False
    if choice == index_location.USE_LEGACY:
        # Deprecated in-store index: read-only, never rebuilt or removed here.
        _detect_serve(store, legacy)
        return legacy, False
    resolved = binary or find_binary()
    if resolved is None:
        raise TgrepError(MISSING)
    guarded = ensure_indexes_ignored(store)
    if guarded and guarded.get("level") == "warning" and warnings is not None:
        warnings.append(guarded)
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True, exist_ok=True)
    try:
        index_location.reject_symlink_escape(base, dest)
    except IndexLocationError as e:
        raise TgrepError(f"tgrep_index_escape: {e}") from e
    args = ["index", str(corpus), "--index-path", str(dest), "--hidden", "--no-ignore"]
    try:
        proc = (runner or run_argv)(resolved, args, cwd=corpus, timeout=INDEX_TIMEOUT_SEC)
    except subprocess.TimeoutExpired as e:
        raise TgrepError(TIMEOUT) from e
    if proc.returncode != 0:
        raise TgrepError(f"tgrep_index_failed: {(proc.stderr or proc.stdout or '')[:240]}")
    _detect_serve(store, dest)
    (dest / DIGEST_NAME).write_text(
        json.dumps({"corpus_digest": digest, "complete": True}, indent=2) + "\n",
        encoding="utf-8",
    )
    return dest, True


def _parse_hits(stdout: str, store: Path, admitted: set[str]) -> list[dict[str, Any]]:
    counts: dict[str, int] = {}
    snippets: dict[str, str] = {}
    for line in stdout.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            rec = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(rec, dict) or rec.get("type") != "match":
            continue
        data = rec.get("data") if isinstance(rec.get("data"), dict) else {}
        raw_path = data.get("path")
        if isinstance(raw_path, dict):
            raw_path = raw_path.get("text") or raw_path.get("path")
        rel = _rel(store, str(raw_path or ""))
        if not rel or rel not in admitted:
            continue
        counts[rel] = counts.get(rel, 0) + 1
        if rel not in snippets:
            lines = data.get("lines") if isinstance(data.get("lines"), dict) else {}
            snippets[rel] = str(lines.get("text") or "").replace("\n", " ").strip()[:160]
    hits = [
        {
            "path": path,
            "score": float(count),
            "score_orientation": "higher_better",
            "snippet": snippets.get(path, ""),
            "driver": "tgrep",
            "terms": [],
        }
        for path, count in counts.items()
    ]
    hits.sort(key=lambda h: (-h["score"], h["path"]))
    return hits


def _meta(store: Path, dest: Path, rebuilt: bool, binary: Path) -> dict[str, Any]:
    meta: dict[str, Any] = {"rebuilt": rebuilt, "binary": str(binary), "ephemeral": rebuilt}
    if dest == legacy_index_dir(store):
        meta["index"] = dest.relative_to(store).as_posix()
        meta["legacy_warning"] = index_location.legacy_warning(store, DRIVER_TYPE)
    else:
        meta["index"] = index_location.project_relative(store, dest)
    meta["index_location"] = index_location.resolve(store).as_dict()
    return meta


def _discard_stale_corpus(corpus: Path) -> None:
    """Remove a private corpus an interrupted query left behind. A symlink is unlinked, never followed."""
    try:
        info = os.lstat(corpus)
    except FileNotFoundError:
        return
    if stat.S_ISDIR(info.st_mode):
        shutil.rmtree(corpus)
    else:
        corpus.unlink()


@contextmanager
def _candidate_tree(store: Path, dest: Path, pages: dict[str, ProjectedPage]) -> Iterator[Path]:
    """Keep tgrep's source path stable for reuse and private to one search."""
    work = dest.with_name(f".{dest.name}-query")
    index_location.reject_symlink_escape(index_location.indexes_base(store), work)
    lock = index_publish.BuildLock(work)
    if not lock.try_acquire():
        raise TgrepError("tgrep index busy")
    try:
        corpus = work / "pages"
        # Only the lock holder reaches here, so leftovers belong to a dead query.
        _discard_stale_corpus(corpus)
        corpus.mkdir(mode=0o700)
        try:
            for name, page in pages.items():
                path = join_under(corpus, name)
                if path is None:
                    raise TgrepError("invalid tgrep candidate path")
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(f"{page.title}\n{page.description}\n{page.body}", encoding="utf-8")
            yield corpus
        finally:
            shutil.rmtree(corpus)
    finally:
        lock.release()
        with suppress(OSError):
            work.rmdir()


def search(
    store: Path,
    pages: list[ProjectedPage],
    query: str,
    limit: int,
    digest: str,
    *,
    schema: dict[str, Any] | None = None,
    binary: Path | None = None,
    runner: Runner | None = None,
    finder: Callable[[], Path | None] | None = None,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    resolved = binary if binary is not None else (finder or find_binary)()
    if resolved is None:
        raise TgrepError(MISSING)
    tokens = tokenise(query)
    skip = SKIP_TOP | {"staging", staging_dir_name(schema)}
    admitted = {
        p.path: p for p in pages
        if p.role != "log" and not is_raw_type(p.meta) and not p.path.endswith((".raw.md", ".raw.blob"))
        and not skip.intersection(Path(p.path).parts[:-1])
    }
    dest = index_dir(store)
    if not tokens or not admitted:
        return [], _meta(store, dest, False, resolved)
    # The pinned tgrep walks directories. Give both subprocesses a private
    # projection, never the checkout. Reuse an index only for this exact set.
    key = json.dumps(["eligible-v1", digest, sorted(admitted)])
    digest = hashlib.sha256(key.encode()).hexdigest()
    guard_warnings: list[dict[str, Any]] = []
    try:
        with _candidate_tree(store, dest, admitted) as corpus:
            dest, rebuilt = ensure_index(
                store, digest, corpus=corpus, binary=resolved, runner=runner, warnings=guard_warnings
            )
            pattern = "|".join(re.escape(t) for t in tokens)
            args = [
                "search", "--json", "-i", "--hidden", "--no-ignore",
                "--index-path", str(dest), "--", pattern, str(corpus),
            ]
            proc = (runner or run_argv)(resolved, args, cwd=corpus, timeout=SEARCH_TIMEOUT_SEC)
    except subprocess.TimeoutExpired as e:
        raise TgrepError(TIMEOUT) from e
    except (OSError, IndexLocationError) as e:
        raise TgrepError(f"tgrep restricted corpus unavailable: {e}") from e
    meta = _meta(store, dest, rebuilt, resolved)
    if guard_warnings:
        meta["index_warnings"] = guard_warnings
    if proc.returncode not in (0, 1):
        raise TgrepError(f"tgrep_search_failed: {(proc.stderr or proc.stdout or '')[:240]}")
    hits = _parse_hits(proc.stdout or "", corpus, set(admitted))
    if limit:
        hits = hits[:limit]
    return hits, meta

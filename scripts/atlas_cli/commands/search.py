from __future__ import annotations

import json
import re
import shutil
import sqlite3
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable, Iterable

from ..core.frontmatter import FrontmatterError, is_raw_type, read_header, read_page
from ..core.index_location import warning_text
from ..core.overlay import merge_overlays
from ..core import mesh_recall, recall_index
from ..core import graph as graph_core
from ..core.driver_overlay import DriverError, get_driver
from ..core.drivers import fts5 as fts5_driver
from ..core.paths import (
    iter_concept_md,
    leading_symlink,
    note_skipped_symlink,
    rel,
    skipping_symlinks,
    store_root,
)
from ..core.projection import ProjectedPage, ProjectionError, project_store
from ..core.recall import RecallGate, run_recall
from ..core.engine_preference import (
    EnginePreferenceError,
    effective_engine,
    ignored_notice,
    nanograph_source,
    resolve_engine,
)
from ..core.recall_config import DEFAULT_WEIGHTS, fts5_available, recall_enabled, schema_version
from ..core.schema import load_schema, staging_dir_name
from ..core import eligibility as eligibility_core

EXIT_STATES = frozenset({"terminated", "deprecated", "superseded"})
RELATES_CAP = 5

Withhold = Callable[[dict], bool]
# Path gate from the eligibility manifest (core.eligibility): store-relative path -> eligible.
Gate = Callable[[str], bool]

AGENTIC_GUIDANCE = """
Agentic search pattern (grep mode):
  Protocol is path recall (B17 card). Engine is atlas recall run. Do not merge the names.
  1. Formal lookup: Enter card path=recall, load references/paths/recall.md, then run this command.
  2. Use these ranked hits as the candidate map — do not run unbounded whole-tree grep/rg/find.
  3. Select with traffic on the hit (type, kva, status, work_id). Exit states are not current guidance.
  4. Read 1–3 pages, including a spine or work hub when it ranks. Expand via frontmatter relates_to.
  5. At most one glossary-alias rewrite search (recall path step). Do not invent synonyms.
  6. Never treat staging/ as an answer source. Gap if nothing relevant.
""".strip()

DISCIPLINE = {
    "path": "recall",
    "engine": "atlas recall run",
    "primary": "atlas recall run",
    "forbidden_primary": ["grep", "rg", "find"],
    "next": [
        "select by type/kva/status/work_id; prefer spine/work hub",
        "read 1-3 pages",
        "hop relates_to",
        "at most one glossary rewrite search",
    ],
}

_FIELD_TOKEN = re.compile(
    r"(?:^|\s)(type|kva|status|work_id|path):([^\s]+)",
    re.I,
)


def _tokenise(q: str) -> list[str]:
    return [t for t in re.split(r"[^\w]+", q.lower()) if len(t) > 1]


def _split_filters(query: str) -> tuple[dict[str, str], str]:
    filters: dict[str, str] = {}
    for m in _FIELD_TOKEN.finditer(query):
        filters[m.group(1).lower()] = m.group(2)
    rest = _FIELD_TOKEN.sub(" ", query)
    rest = re.sub(r"\s+", " ", rest).strip()
    return filters, rest


def _score_doc(text: str, tokens: list[str]) -> tuple[int, list[str]]:
    low = text.lower()
    score = 0
    hit_terms: list[str] = []
    for t in tokens:
        c = low.count(t)
        if c:
            score += c
            hit_terms.append(t)
    return score, hit_terms


def _snippet(
    text: str, tokens: list[str], width: int = 120, excerpt: Callable[[str, int, int], str] | None = None,
) -> str:
    """``excerpt(text, start, width)`` (:meth:`RecallGate.excerpt`) redacts before the window is cut."""
    cut = excerpt or (lambda source, start, size: source[start:start + size])
    low = text.lower()
    pos = -1
    for t in tokens:
        pos = low.find(t)
        if pos >= 0:
            break
    if pos < 0:
        return cut(re.sub(r"\s+", " ", text), 0, width).strip()
    start = max(0, pos - 40)
    frag = cut(text, start, width)
    return re.sub(r"\s+", " ", frag).strip()


def _is_exit(meta: dict) -> bool:
    for key in ("kva", "status"):
        val = str(meta.get(key) or "").strip().lower()
        if val in EXIT_STATES:
            return True
    return False


def _relates_preview(meta: dict, page: str, gate: RecallGate) -> list[dict]:
    raw = meta.get("relates_to") or []
    out: list[dict] = []
    if not isinstance(raw, list):
        return out
    for item in raw:
        if not isinstance(item, dict):
            continue
        path = gate.target(page, str(item.get("path") or "").strip())
        kind = str(item.get("kind") or "").strip()
        if not path or gate.unsafe(page, kind):
            continue
        edge = {"path": path}
        if kind:
            edge["kind"] = kind
        out.append(edge)
        if len(out) >= RELATES_CAP:
            break
    return out


def _preview_gate(root: Path, gate: Gate | None, admitted: Iterable[str]) -> RecallGate:
    if isinstance(gate, RecallGate):
        return gate
    # Standalone driver calls may not have come through search().
    from ..core.projection import eligible_paths

    known: set[str] = set()
    eligible_paths(root, load_schema(root)[0], preview_paths=known)
    return RecallGate(root, {p for p in admitted if gate is None or gate(p)}, known)


def _present(meta: dict, key: str):
    val = meta.get(key)
    if val is None:
        return None
    if isinstance(val, str) and not val.strip():
        return None
    return val


class _InvalidPathFilter:
    """Mesh ``path:`` crossed a symlink.

    Not ``None``. ``None`` means there is no path constraint, and grep, BM25
    and nanograph would then search the whole member. Callers must return no
    hits for this member instead.
    """


_INVALID_PATH_FILTER = _InvalidPathFilter()


def _path_constraint(root: Path, raw: str | None) -> tuple[Path | _InvalidPathFilter | None, str | None]:
    """Resolve a ``path:`` filter.

    ``(None, None)`` means no filter. ``(_INVALID_PATH_FILTER, warning)`` means
    mesh scope would have to follow a symlink: return no hits for this member,
    do not drop the constraint. Store scope never takes that branch.
    """
    if not raw:
        return None, None
    if skipping_symlinks():
        candidate_link = Path(raw) if Path(raw).is_absolute() else root / raw
        link = leading_symlink(candidate_link)
        if link is not None:
            note_skipped_symlink(link, "path filter")
            return _INVALID_PATH_FILTER, f"path: is a symlink; mesh scope does not follow it ({raw})"
    candidate = Path(raw)
    if candidate.is_absolute():
        resolved = candidate.resolve()
    else:
        resolved = (root / raw).resolve()
    try:
        resolved.relative_to(root.resolve())
    except ValueError:
        return None, f"path: escapes --root ({raw}); constraint skipped"
    return resolved, None


def _under_prefix(page: Path, prefix: Path | _InvalidPathFilter) -> bool:
    if prefix is _INVALID_PATH_FILTER:
        return False
    try:
        page.resolve().relative_to(prefix)
        return True
    except ValueError:
        return page.resolve() == prefix


def _mesh_symlink_path(root: Path, query: str) -> bool:
    """True when a mesh ``path:`` filter crosses a symlink. Does not follow it."""
    if not skipping_symlinks():
        return False
    filters, _rest = _split_filters(query)
    raw = filters.get("path")
    if not raw:
        return False
    candidate = Path(raw) if Path(raw).is_absolute() else root / raw
    return leading_symlink(candidate) is not None


def _grep_search(
    root: Path,
    query: str,
    staging_dir: str,
    limit: int,
    include_exits: bool,
    page_schema_version: str = "1.0",
    withhold: Withhold | None = None,
    gate: Gate | None = None,
) -> tuple[list[dict], list[str]]:
    warnings: list[str] = []
    filters, rest = _split_filters(query)
    tokens = _tokenise(rest)
    filter_only = bool(filters) and not tokens
    if not tokens and not filters:
        return [], warnings

    prefix, path_warn = _path_constraint(root, filters.get("path"))
    if path_warn:
        warnings.append(path_warn)
    # Rejected filter: no walk, no ripgrep target, no hits. Do not search unconstrained.
    if prefix is _INVALID_PATH_FILTER:
        return [], warnings
    if prefix is not None and not prefix.exists():
        return [], warnings

    results: list[dict] = []
    paths = []
    for path in iter_concept_md(root, staging_dir):
        if path.name == "log.md" or (gate is not None and not gate(rel(root, path))):
            continue
        if prefix is not None and not _under_prefix(path, prefix):
            continue
        if gate is None or withhold is not None:
            try:
                header = read_header(path, page_schema_version)
            except (FrontmatterError, OSError):
                warnings.append(f"frontmatter: {rel(root, path)}: cannot classify")
                continue
            if is_raw_type(header) or (withhold is not None and withhold(header)):
                continue
        paths.append(path)

    previews = _preview_gate(root, gate, (rel(root, path) for path in paths))
    # Explicit files only. An empty list would make rg search cwd or stdin.
    if paths and len(tokens) == 1 and shutil.which("rg"):
        try:
            proc = subprocess.run(
                ["rg", "--no-config", "-l", "-0", "-i", "--", tokens[0], *map(str, paths)],
                capture_output=True,
                text=True,
                timeout=30,
            )
            if proc.returncode == 0:
                matches = set(proc.stdout.split("\0"))
                paths = [path for path in paths if str(path) in matches]
        except (subprocess.TimeoutExpired, OSError, UnicodeError):
            pass

    for path in paths:
        try:
            meta, body = read_page(path, schema_version=page_schema_version)
        except OSError:
            continue
        except FrontmatterError as e:
            if sum(1 for w in warnings if w.startswith("frontmatter:")) < 8:
                warnings.append(f"frontmatter: {rel(root, path)}: {e}")
            continue
        if withhold is not None and withhold(meta):
            continue
        if filters.get("type") and str(meta.get("type") or "").strip() != filters["type"]:
            continue
        if filters.get("kva") and str(meta.get("kva") or "").strip() != filters["kva"]:
            continue
        if filters.get("status") and str(meta.get("status") or "").strip() != filters["status"]:
            continue
        if filters.get("work_id") and str(meta.get("work_id") or "").strip() != filters["work_id"]:
            continue
        asked_exit = (
            str(filters.get("kva") or "").lower() in EXIT_STATES
            or str(filters.get("status") or "").lower() in EXIT_STATES
        )
        if not include_exits and not asked_exit and _is_exit(meta):
            continue

        title = str(meta.get("title") or "")
        desc = str(meta.get("description") or "")
        score_parts = {"terms": 0, "title": 0, "description": 0, "work_id": 0}
        hit_terms: list[str] = []

        if filter_only:
            score = 1
        else:
            blob = f"{title}\n{desc}\n{body}"
            score, hit_terms = _score_doc(blob, tokens)
            score_parts["terms"] = score
            for t in tokens:
                if t in title.lower():
                    score += 5
                    score_parts["title"] += 5
                if t in desc.lower():
                    score += 2
                    score_parts["description"] += 2
            fm_work = str(meta.get("work_id") or "").strip().lower()
            if fm_work and fm_work in tokens:
                score += 8
                score_parts["work_id"] = 8
            if score <= 0:
                continue

        hit = {
            "path": rel(root, path),
            "score": score,
            "score_parts": score_parts,
            "title": title or path.stem,
            "type": str(meta.get("type") or ""),
            "terms": hit_terms,
            "snippet": _snippet(
                body, tokens or [next(iter(filters.values()), "")],
                excerpt=lambda source, start, size: previews.excerpt(rel(root, path), source, start, size),
            ),
            "relates_to": _relates_preview(meta, rel(root, path), previews),
        }
        for key in ("kva", "status", "work_id", "growth"):
            val = _present(meta, key)
            if val is not None:
                hit[key] = val
        if previews.redact(hit):
            results.append(hit)

    if filter_only:
        results.sort(key=lambda x: x["path"])
    else:
        results.sort(key=lambda x: (-x["score"], x["path"]))
    return results[:limit], warnings


def _bm25_eligible(
    root: Path,
    page: ProjectedPage,
    filters: dict[str, str],
    prefix: Path | _InvalidPathFilter | None,
    include_exits: bool,
    withhold: Withhold | None = None,
    gate: Gate | None = None,
) -> bool:
    if prefix is _INVALID_PATH_FILTER:
        return False
    if gate is not None and not gate(page.path):
        return False
    if page.role == "log":
        return False
    meta = page.meta
    if withhold is not None and withhold(meta):
        return False
    for key in ("type", "kva", "status", "work_id"):
        if filters.get(key) and str(meta.get(key) or "").strip() != filters[key]:
            return False
    asked_exit = (
        str(filters.get("kva") or "").lower() in EXIT_STATES
        or str(filters.get("status") or "").lower() in EXIT_STATES
    )
    if not include_exits and not asked_exit and _is_exit(meta):
        return False
    if prefix is not None and not _under_prefix(root / page.path, prefix):
        return False
    return True


def _fts5_rank(
    db_path: Path, text: str, eligible: set[str], limit: int = 0
) -> tuple[list[dict], str]:
    conn = recall_index.open_db(db_path)
    try:
        return fts5_driver.search_eligible(conn, text, limit, dict(DEFAULT_WEIGHTS), eligible)
    finally:
        conn.close()


def _bm25_search(
    root: Path,
    schema: dict | None,
    query: str,
    limit: int,
    include_exits: bool,
    persist: bool = False,
    withhold: Withhold | None = None,
    gate: Gate | None = None,
) -> tuple[list[dict] | None, list[str], dict]:
    """Rank with SQLite FTS5. Returns (None, warnings, {}) when grep must take over.

    ``persist`` (engine chosen by --engine or a preference): make the
    project-owned index fresh first (build + atomic publish when the corpus
    changed). Without it, use a matching published index or a temporary one.
    When the index location cannot be written the temporary index is used and
    ``meta["note"]`` says why.
    """
    warnings: list[str] = []
    if not fts5_available():
        warnings.append(
            "BM25 needs SQLite FTS5, which this Python's sqlite3 lacks; falling back to grep-mode search"
        )
        return None, warnings, {}
    filters, rest = _split_filters(query)
    prefix, path_warn = _path_constraint(root, filters.get("path"))
    if path_warn:
        warnings.append(path_warn)
    meta_out = {"ephemeral": False, "fast_path": False, "match": "all"}
    if prefix is _INVALID_PATH_FILTER:
        return [], warnings, meta_out
    if prefix is not None and not prefix.exists():
        return [], warnings, meta_out

    pages: list[ProjectedPage] | None = None
    db_path: Path | None = None
    ephemeral = False
    legacy = False
    generation: str | None = None
    rebuilt = False
    note: str | None = None
    guard_warnings: list[dict] = []
    if persist:
        try:
            fresh = recall_index.ensure_fresh(root, schema, guard_ignore=True)
            pages = recall_index.pages_from_db(fresh.generation.db)
            db_path = fresh.generation.db
            legacy = fresh.generation.legacy
            generation = fresh.generation.pointer.get("generation")
            rebuilt = fresh.rebuilt
            guard_warnings = [w for w in fresh.warnings if w.get("level") == "warning" and w.get("code")]
        except ProjectionError as e:
            warnings.append(f"BM25 projection failed ({e}); falling back to grep-mode search")
            return None, warnings, {}
        except Exception as e:  # noqa: BLE001 - unwritable/unsafe/busy index -> temporary index
            pages = None
            note = f"index not written ({e}); used a temporary index"
    else:
        fast_gen = recall_index.find_generation(root, schema=schema, fast_path=True)
        if fast_gen is not None:
            try:
                pages = recall_index.pages_from_db(fast_gen.db)
                db_path = fast_gen.db
                legacy = fast_gen.legacy
                generation = fast_gen.pointer.get("generation")
            except sqlite3.Error:
                pages = None
    if pages is None:
        try:
            projection = project_store(root, schema, allow_partial=False)
        except ProjectionError as e:
            warnings.append(f"BM25 projection failed ({e}); falling back to grep-mode search")
            return None, warnings, {}
        pages = projection["pages"]
        db_path = recall_index.build_ephemeral(projection)
        ephemeral = True

    eligible = {p.page_id for p in pages if _bm25_eligible(root, p, filters, prefix, include_exits, withhold, gate)}
    try:
        try:
            ranked, match_mode = _fts5_rank(db_path, rest, eligible, limit)
        except sqlite3.Error:
            if ephemeral:
                raise
            db_path = recall_index.build_ephemeral(
                {"pages": pages, "corpus_digest": ""}
            )
            ephemeral = True
            legacy = False
            ranked, match_mode = _fts5_rank(db_path, rest, eligible, limit)
    except sqlite3.Error as e:
        warnings.append(f"BM25 query failed ({e}); falling back to grep-mode search")
        return None, warnings, {}
    finally:
        if ephemeral and db_path is not None:
            db_path.unlink(missing_ok=True)

    hits = _enrich_hits(root, ranked[:limit] if limit else ranked, pages, rest, gate)
    meta_out = {"ephemeral": ephemeral, "fast_path": not ephemeral, "match": match_mode}
    if note:
        meta_out["note"] = note
    if not ephemeral:
        meta_out.update(recall_index.index_location.describe(root, "fts5"))
        meta_out["generation"] = generation
        if persist:
            meta_out["index_rebuilt"] = rebuilt
        if legacy:
            meta_out["legacy_warning"] = recall_index.legacy_warning(root)
    if guard_warnings:
        meta_out["index_warnings"] = guard_warnings
    return hits, warnings, meta_out


def _enrich_hits(root: Path, ranked: list[dict], pages: list[ProjectedPage], text: str, gate: Gate | None) -> list[dict]:
    tokens = _tokenise(text)
    by_id = {p.page_id: p for p in pages}
    previews = _preview_gate(root, gate, by_id)
    hits: list[dict] = []
    for h in ranked:
        page = by_id.get(h["path"])
        if page is None or not previews(page.path):
            continue
        h["title"] = page.title or Path(page.path).stem
        h["snippet"] = _snippet(
            page.body, tokens,
            excerpt=lambda source, start, size: previews.excerpt(page.path, source, start, size),
        )
        h["relates_to"] = _relates_preview(page.meta, page.path, previews)
        for key in ("kva", "status", "work_id", "growth"):
            val = _present(page.meta, key)
            if val is not None:
                h[key] = val
        if previews.redact(h):
            hits.append(h)
    return hits


def _nanograph_search(
    root: Path,
    query: str,
    limit: int,
    include_exits: bool,
    withhold: Withhold | None = None,
    gate: Gate | None = None,
) -> tuple[list[dict] | None, list[str], dict]:
    """Rank with the optional nanograph driver.

    Returns (None, [], {"note": ...}) when the caller must fall back to sqlite-fts5.
    """
    driver = get_driver("nanograph")
    det = driver.detect()
    if not det.available:
        return None, [], {"unavailable": det.reason}
    warnings: list[str] = []
    filters, rest = _split_filters(query)
    prefix, path_warn = _path_constraint(root, filters.get("path"))
    if path_warn:
        warnings.append(path_warn)
    if prefix is _INVALID_PATH_FILTER:
        return [], warnings, {"index": None}
    try:
        if prefix is not None and not prefix.exists():
            return [], warnings, {"index": None}
        source = nanograph_source(root, lambda p: _bm25_eligible(root, p, filters, prefix, include_exits, withhold, gate))
        pages = source["pages"]
        if not pages:
            return [], warnings, {"index": None}
        eligible = {p.page_id for p in pages}
        ranked = driver.bm25_search(root, rest, 0, source=source)
    except (graph_core.GraphError, DriverError) as e:
        return None, [], {"error": str(e)}
    ranked = [h for h in ranked if h["path"] in eligible]
    hits = _enrich_hits(root, ranked[:limit] if limit else ranked, pages, rest, gate)
    return hits, warnings, {"index": driver.last_index}


def _fail(as_json: bool, payload: dict) -> int:
    if as_json:
        print(json.dumps(payload, indent=2))
    else:
        print(payload["error"])
    return 2


PROFILE_ENGINE_ERROR = (
    "--engine cannot be used while this store's recall profile is enabled: the profile "
    "is authoritative for ranking. Pass --profile <name> to pick another profile for this "
    "request, or run `atlas recall disable` to use --engine. Engine preferences "
    "(ATLAS_RECALL_ENGINE, atlas-mesh.json recall.engine) are ignored on profile stores."
)

_ENGINE_OF = {"nanograph": "nanograph", "sqlite-fts5": "bm25", "grep": "grep"}


def _driver_note(requested: str, steps: list[tuple[str, str, str]], used: str) -> str | None:
    """``steps`` are (engine, "unavailable"|"failed", reason) in fallback order."""
    if not steps:
        return None
    parts = []
    for i, (eng, kind, reason) in enumerate(steps):
        prefix = "preferred engine " if i == 0 else ""
        parts.append(f"{prefix}{eng} {kind}: {reason}")
    return "; ".join(parts) + f"; used {used}"


@dataclass
class SearchOutcome:
    """One store's ``recall run`` result before printing (see :func:`render`)."""

    render: str
    payload: dict
    code: int
    root: Path
    query: str
    all_warnings: list = field(default_factory=list)
    index_warnings: list = field(default_factory=list)
    source: str = ""
    path_rejected: bool = False


def run(
    root: str | None,
    query: str,
    limit: int = 10,
    as_json: bool = False,
    engine_override: str | None = None,
    include_exits: bool = False,
    profile: str | None = None,
    allow_partial: bool = False,
    include_archived: bool = False,
    fleet_policy: str | None = None,
) -> int:
    r = store_root(root)
    outcome = search(r, query, limit, engine_override, include_exits, profile, allow_partial,
                     include_archived=include_archived, fleet_policy=fleet_policy)
    return render(outcome, as_json)


def run_scoped(
    root: str | None,
    query: str,
    limit: int = 10,
    as_json: bool = False,
    engine_override: str | None = None,
    include_exits: bool = False,
    profile: str | None = None,
    allow_partial: bool = False,
    scope: str | None = None,
    rrf_k: str | None = None,
    include_archived: bool = False,
    fleet_policy: str | None = None,
) -> int:
    """``recall run`` with ``--scope``: store scope is :func:`run`, unchanged; mesh scope federates."""
    r = store_root(root)
    try:
        settings = mesh_recall.resolve_settings(r, scope, rrf_k)
    except mesh_recall.MeshRecallError as e:
        return _fail(as_json, {"ok": False, "error": str(e), "root": str(r), "query": query})
    if settings.scope != "mesh":
        return run(root, query, limit, as_json, engine_override, include_exits, profile, allow_partial, include_archived, fleet_policy)
    if profile:
        return _fail(as_json, {"ok": False, "error": mesh_recall.PROFILE_ERROR, "root": str(r), "query": query})
    if allow_partial:
        return _fail(as_json, {"ok": False, "error": mesh_recall.PARTIAL_ERROR, "root": str(r), "query": query})
    if limit < 0:
        return _fail(as_json, {"ok": False, "error": mesh_recall.LIMIT_ERROR, "root": str(r), "query": query})
    payload, code = mesh_recall.federate(
        settings,
        query,
        limit=limit,
        engine_override=engine_override,
        include_exits=include_exits,
        include_archived=include_archived,
        fleet_policy=fleet_policy,
    )
    if as_json:
        print(json.dumps(payload, indent=2))
    else:
        for line in mesh_recall.render_text(payload):
            print(line)
    return code


def search(
    r: Path,
    query: str,
    limit: int = 10,
    engine_override: str | None = None,
    include_exits: bool = False,
    profile: str | None = None,
    allow_partial: bool = False,
    withhold: Withhold | None = None,
    include_archived: bool = False,
    fleet_policy: str | None = None,
) -> SearchOutcome:
    """Run one store's recall without printing.

    ``withhold`` (mesh scope) is a frontmatter predicate: matching pages leave
    the eligible set before ranking in every engine, so neither hits, ranks
    nor counts reveal them.
    """
    try:
        schema, error = load_schema(r)
    except (OSError, UnicodeError) as e:
        schema, error = None, str(e)
    if error or schema is None:
        payload = {"ok": False, "code": "eligibility_unavailable", "error": f"eligibility could not be established: {error}",
                   "root": str(r), "query": query}
        return SearchOutcome("fail", payload, 2, r, query)
    effective, crit, _ = merge_overlays(schema, r)
    if crit:
        payload = {
            "ok": False,
            "error": "; ".join(i["msg"] for i in crit),
            "root": str(r),
            "query": query,
        }
        return SearchOutcome("critical", payload, 2, r, query)
    # Fail closed: recall never searches an unfiltered corpus (cli-contracts 2.5).
    try:
        omitted = [] if allow_partial else None
        known: set[str] = set()
        manifest, eligibility_source = eligibility_core.for_recall(
            r, effective, fleet_policy, omitted=omitted, preview_paths=known,
        )
    except Exception as e:  # noqa: BLE001 - any failure to establish eligibility is exit 2
        payload = {
            "ok": False,
            "error": f"eligibility could not be established: {e}",
            "code": "eligibility_unavailable",
            "root": str(r),
            "query": query,
        }
        return SearchOutcome("fail", payload, 2, r, query)
    filters, _ = _split_filters(query)
    asked_exit = any(filters.get(key, "").lower() in EXIT_STATES for key in ("kva", "status"))
    allowed_set, historical_set = eligibility_core.allowed_paths(manifest, include_archived, include_exits or asked_exit)

    gate = RecallGate(r, allowed_set, known)

    eligibility_block = {
        "mode": "historical" if include_archived else "default",
        "manifest_digest": manifest.get("digest"),
        "source": eligibility_source,
        "excluded_counts": manifest.get("excluded_counts"),
    }

    def mark(hits: list[dict] | None) -> None:
        for h in hits or []:
            if h.get("path") in historical_set:
                h["historical"] = True
    if engine_override and profile:
        return SearchOutcome(
            "fail",
            {"ok": False, "error": "conflicting flags: --engine and --profile", "root": str(r), "query": query},
            2,
            r,
            query,
        )
    try:
        pref = resolve_engine(r, engine_override, schema)
    except EnginePreferenceError as e:
        return SearchOutcome("fail", {"ok": False, "error": str(e), "root": str(r), "query": query}, 2, r, query)
    if engine_override and recall_enabled(effective):
        return SearchOutcome(
            "fail", {"ok": False, "error": PROFILE_ENGINE_ERROR, "root": str(r), "query": query}, 2, r, query
        )
    use_smr = bool(profile) or recall_enabled(effective)
    if use_smr:
        payload, code = run_recall(
            r,
            query,
            profile=profile,
            allow_partial=allow_partial,
            include_exits=include_exits,
            limit=limit,
            withhold=withhold,
            gate=gate,
            omitted=omitted,
        )
        if not payload.get("legacy"):
            if payload.get("ok"):
                mark(payload.get("hits"))
                payload["eligibility"] = eligibility_block
                payload["engine_requested"] = pref.requested
                payload["engine_source"] = pref.source
                preset = (payload.get("recall") or {}).get("preset")
                if pref.is_preference and pref.requested != "bm25":
                    payload.setdefault("info", []).append(ignored_notice(str(preset), pref))
            return SearchOutcome("smr", payload, code, r, query)
    if allow_partial and not use_smr:
        return SearchOutcome(
            "partial", {"ok": False, "error": "--allow-partial requires SCHEMA 2.0 recall", "root": str(r)}, 2, r, query
        )
    staging_name = staging_dir_name(effective)
    requested = pref.requested
    persist = pref.persist

    warning: str | None = None
    extra_warnings: list[str] = []
    mode_used = requested
    page_ver = schema_version(effective) if effective else "1.0"

    bm25_meta: dict = {}
    nano_meta: dict = {}
    hits: list[dict] | None = None
    steps: list[tuple[str, str, str]] = []
    engine = requested
    if requested != "grep":
        eff = effective_engine(requested)
        steps = [(eng, "unavailable", reason) for eng, reason in eff.unavailable]
        engine = eff.engine
        if ("bm25", "sqlite3 lacks FTS5") in eff.unavailable:
            warning = "BM25 needs SQLite FTS5, which this Python's sqlite3 lacks; falling back to grep-mode search"
    _, free_text = _split_filters(query)
    has_terms = bool(fts5_driver.query_tokens(free_text))
    if engine == "nanograph" and has_terms:
        hits, extra_warnings, nano_meta = _nanograph_search(r, query, limit, include_exits, withhold, gate)
        if hits is not None:
            mode_used = "nanograph"
        else:
            if nano_meta.get("unavailable"):
                steps.append(("nanograph", "unavailable", nano_meta["unavailable"]))
            else:
                steps.append(("nanograph", "failed", nano_meta.get("error") or "error"))
            engine = "bm25"
    if hits is None and engine == "bm25" and has_terms:
        bm25_hits, bm25_warnings, bm25_meta = _bm25_search(
            r, effective, query, limit, include_exits, persist=persist, withhold=withhold, gate=gate
        )
        if bm25_hits is None:
            warning = bm25_warnings[-1] if bm25_warnings else None
            extra_warnings = [w for w in bm25_warnings if w != warning]
            if warning:
                steps.append(("bm25", "failed", warning))
            mode_used = "grep"
            hits, grep_warnings = _grep_search(
                r, query, staging_name, limit, include_exits, page_ver, withhold, gate
            )
            extra_warnings += [w for w in grep_warnings if w not in extra_warnings]
        else:
            hits = bm25_hits
            extra_warnings = bm25_warnings
            mode_used = "sqlite-fts5"
    elif hits is None:
        mode_used = "grep"
        hits, extra_warnings = _grep_search(
            r, query, staging_name, limit, include_exits, page_ver, withhold, gate
        )

    # Federated merge reads this payload. A rejected filter is no hits, even if
    # an engine forgot to stop and searched without the constraint.
    path_rejected = _mesh_symlink_path(r, query)
    if path_rejected:
        hits = []
    mark(hits)

    all_warnings: list = [w for w in [warning, *extra_warnings] if w]
    index_warnings: list[dict] = []
    if mode_used == "sqlite-fts5" and bm25_meta.get("legacy_warning"):
        index_warnings.append(bm25_meta["legacy_warning"])
    if mode_used == "nanograph" and (nano_meta.get("index") or {}).get("warning"):
        index_warnings.append(nano_meta["index"]["warning"])
    if mode_used == "sqlite-fts5":
        index_warnings += list(bm25_meta.get("index_warnings") or [])
    if mode_used == "nanograph":
        index_warnings += [
            w for w in (nano_meta.get("index") or {}).get("warnings") or [] if w.get("level") == "warning" and w.get("code")
        ]

    nano_note = (nano_meta.get("index") or {}).get("driver_note") if mode_used == "nanograph" else None
    notes = [
        n
        for n in (_driver_note(requested, steps, _ENGINE_OF.get(mode_used, mode_used)), bm25_meta.get("note"), nano_note)
        if n
    ]
    payload = {
        "root": str(r),
        "query": query,
        "engine_requested": requested,
        "engine_source": pref.source,
        "engine_configured": requested,
        "engine_used": mode_used,
        "warning": all_warnings[0] if all_warnings else None,
        "warnings": [*all_warnings, *index_warnings],
        "include_exits": include_exits,
        "count": len(hits),
        "hits": hits,
        "agentic_guidance": AGENTIC_GUIDANCE if mode_used == "grep" else None,
        "discipline": DISCIPLINE if mode_used == "grep" else None,
    }
    payload["eligibility"] = eligibility_block
    if requested in ("bm25", "nanograph"):
        payload["driver_used"] = mode_used
    if notes:
        payload["driver_note"] = "; ".join(notes)
    if mode_used == "sqlite-fts5":
        payload["score_orientation"] = "lower_better"
        payload["ephemeral"] = bool(bm25_meta.get("ephemeral"))
        payload["fast_path"] = bool(bm25_meta.get("fast_path"))
        payload["match"] = bm25_meta.get("match") or "all"
        if bm25_meta.get("index_dir"):
            payload["index_dir"] = bm25_meta["index_dir"]
            payload["index_location"] = bm25_meta["index_location"]
        if bm25_meta.get("generation"):
            payload["generation"] = bm25_meta["generation"]
        if "index_rebuilt" in bm25_meta:
            payload["index_rebuilt"] = bm25_meta["index_rebuilt"]
    elif mode_used == "nanograph":
        payload["score_orientation"] = "higher_better"
        payload["nanograph_index"] = nano_meta.get("index")

    return SearchOutcome(
        "engine", payload, 0, r, query, all_warnings, index_warnings, pref.source, path_rejected=path_rejected
    )


def render(outcome: SearchOutcome, as_json: bool) -> int:
    """Print one store's outcome exactly as ``recall run`` always has; return its exit code."""
    payload, r, query = outcome.payload, outcome.root, outcome.query
    if outcome.render == "critical":
        if as_json:
            print(json.dumps(payload, indent=2))
        else:
            print(f"atlas recall run — FAIL: {payload['error']}")
        return outcome.code
    if outcome.render == "fail":
        return _fail(as_json, payload)
    if outcome.render == "partial":
        if as_json:
            print(json.dumps(payload))
        else:
            print(payload["error"])
        return outcome.code
    if outcome.render == "smr":
        if as_json:
            print(json.dumps(payload, indent=2, default=str))
        else:
            for item in payload.get("warnings") or []:
                print(f"warning: {warning_text(item)}", file=sys.stderr)
            for item in payload.get("info") or []:
                print(f"info: {warning_text(item)}", file=sys.stderr)
            if not payload.get("ok"):
                print(f"atlas recall run — FAIL: {payload.get('error')}")
            else:
                print(f"atlas recall run — root={r}")
                print(f"query: {query}")
                rec = payload.get("recall") or {}
                print(
                    f"engine: configured={payload.get('engine_configured')} used={payload.get('engine_used')} complete={rec.get('complete')}"
                )
                hits = payload.get("hits") or []
                if not hits:
                    print("no hits")
                for i, h in enumerate(hits, 1):
                    typ = f" [{h['type']}]" if h.get("type") else ""
                    print(f"{i}. {h['path']}  score={h['score']}{typ}")
                    if h.get("title"):
                        print(f"   title: {h['title']}")
        return outcome.code
    requested = payload["engine_requested"]
    mode_used = payload["engine_used"]
    include_exits = payload["include_exits"]
    hits = payload["hits"]
    all_warnings = outcome.all_warnings
    index_warnings = outcome.index_warnings
    if as_json:
        print(json.dumps(payload, indent=2))
    else:
        print(f"atlas recall run — root={r}")
        print(f"query: {query}")
        print(f"engine: requested={requested} ({outcome.source}) used={mode_used}")
        if payload.get("driver_note"):
            print(f"driver: {mode_used} ({payload['driver_note']})")
        if mode_used == "sqlite-fts5":
            index_kind = "temporary" if payload.get("ephemeral") else "published"
            print(f"index: {index_kind}  match: {payload.get('match')}")
        if include_exits:
            print("include_exits: yes")
        for w in all_warnings:
            print(f"WARNING: {w}")
        for item in index_warnings:
            print(f"warning: {warning_text(item)}", file=sys.stderr)
        if not hits:
            print("no hits")
        else:
            for i, h in enumerate(hits, 1):
                typ = f" [{h['type']}]" if h.get("type") else ""
                print(f"{i}. {h['path']}  score={h['score']}{typ}")
                if h.get("title"):
                    print(f"   title: {h['title']}")
                signals = []
                for key in ("kva", "status", "work_id"):
                    if h.get(key) not in (None, ""):
                        signals.append(f"{key}={h[key]}")
                if signals:
                    print(f"   {' '.join(signals)}")
                if h.get("relates_to"):
                    kinds = ", ".join(
                        f"{e.get('kind') or 'related'}:{e['path']}"
                        for e in h["relates_to"][:3]
                    )
                    print(f"   relates_to: {kinds}")
                if h.get("snippet"):
                    print(f"   {h['snippet'][:100]}")
        if mode_used == "grep":
            print()
            print(AGENTIC_GUIDANCE)

    return outcome.code

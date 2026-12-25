"""SMR pipeline: project current tree, Coarse/Rank, Retrieve."""

from __future__ import annotations

import os
import posixpath
import re
import stat
import unicodedata
from bisect import bisect_left
from collections.abc import Iterator
from dataclasses import replace
from functools import cached_property
from itertools import chain
from pathlib import Path
from typing import Any, Callable
from urllib.parse import unquote

from . import eligibility, markdown_links, mesh_scope, meshfile, recall_index
from .drivers import fts5 as fts5_driver
from .drivers import scan as scan_driver
from .drivers import tgrep as tgrep_driver
from .frontmatter import FrontmatterError, is_raw_type, read_header
from .overlay import merge_overlays
from .ignore_guard import is_warning
from .paths import (
    INGEST_WORKSPACE_PREFIX, SKIP_DIRS, has_symlink_component, join_under, regular_file,
    skipping_symlinks, store_raw_captures,
)
from .projection import ProjectedPage, ProjectionError, project_store
from .provenance import local_targets
from .recall_config import (
    RecallConfigError,
    recall_enabled,
    resolve_profile,
    schema_version,
)
from .retrieve import neighbourhood
from .schema import load_schema, staging_dir_name

_FIELD_TOKEN = re.compile(
    r"(?:^|\s)(type|kva|status|work_id|path):([^\s]+)",
    re.I,
)
EXIT_STATES = frozenset({"terminated", "deprecated", "superseded"})


_LINK = re.compile(r"\](?:\(\s*|:\s+)(?:<([^>]+)>|([^\s)]+))")
_ATLAS_URI = re.compile(r"""atlas://[^\s<>'"`)\]]+""")
_TEXT_PATH = re.compile(r"(?<![A-Za-z0-9])(?:\.{1,2}/|/)?(?:[A-Za-z0-9_~.@%+-]+/)*[A-Za-z0-9_~.@%+-]+(?:\.[A-Za-z0-9_-]+|%2[eE][A-Za-z0-9_-]+)")
# Spaces and punctuation can belong to a filename, not just the surrounding prose.
_RUN_WORD = r"[\w~.@%+/&'(),;!=$-]+"
_TEXT_RUN = re.compile(rf"{_RUN_WORD}(?: {_RUN_WORD})*")
_URI_RUN = re.compile(rf"""atlas://[^\s<>"`\]]+(?: {_RUN_WORD})*""")
# ``[x](10 Projects/a.md)`` is not CommonMark, but readers still follow it.
_SPACED_LINK = re.compile(r"""\]\(\s*([^\s()<>"'][^()<>"'\n]*?)(?:\s+(?:"[^"\n]*"|'[^'\n]*'))?\s*\)""")
_LINK_START = re.compile(r"\](?:\([ \t]*|:[ \t]+)<?")
_PATH_END = re.compile(r"(?:\.|%2[eE])[A-Za-z0-9_-]+$")
_TRAILING = ".,;:!?"
_TEXT_TRAILING = _TRAILING + "')"
_RAW_SUFFIXES = (".raw.md", ".raw.blob")
_NAME_MAX = 255
# Context redacted around a snippet window, so a cut never splits a raw spelling.
_EXCERPT_MARGIN = 1024
SNIPPET_WIDTH = 160
# Lexical pre-check of a spelling (see RecallGate._probe).
_DEAD, _MISSING, _MAYBE, _EXISTS = range(4)


def _fold(name: str) -> str:
    return unicodedata.normalize("NFC", name).casefold()


def _markdown_destinations(text: str) -> Iterator[tuple[int, int, str]]:
    spans = chain(markdown_links.inline_destinations(text), markdown_links.reference_destinations(text))
    previous_end = 0
    for start, end, source in sorted(spans, key=lambda span: (span[0], -span[1])):
        if start < previous_end:
            continue
        previous_end = end
        target = markdown_links.decode_reference_destination(source)
        if source.startswith("<"):
            start, end = start + 1, end - 1
        yield start, end, target


class RecallGate:
    """Query-local path snapshot. Excluded names must never enter the manifest."""

    def __init__(self, root: Path, allowed: set[str], known: set[str]):
        self.root = root
        self.allowed = allowed
        self.known = known
        self.unverified = tuple(p for p in known if p.endswith("/"))

    @cached_property
    def raw_captures(self):
        from .xref import RawCaptures

        members = self.members
        if members is None:
            return RawCaptures(lambda: None)
        if not skipping_symlinks():
            return store_raw_captures(self.root)

        return RawCaptures(lambda: (
            self.root,
            *(member.root for member in members if member.status == mesh_scope.STATUS_OK),
        ))

    def __call__(self, path: str) -> bool:
        return path in self.allowed

    @cached_property
    def members(self) -> list[mesh_scope.Member] | None:
        """``None`` means the mesh boundary could not be verified, not an empty mesh."""
        try:
            return mesh_scope.members(mesh_scope.discover(self.root, strict=True, lexical_only=True))
        except mesh_scope.NoMesh:
            return []
        except mesh_scope.MeshScopeError as error:
            # Strict discovery validates but cannot match an ancestor's empty
            # listing. Only that error is eligible for the empty-mesh fallback.
            if str(error).startswith("cannot establish lexical mesh membership for "):
                try:
                    if self._empty_ancestor_mesh():
                        return []
                except (ValueError, OSError, RuntimeError):
                    pass
            return None
        except (OSError, RuntimeError):
            return None

    def _empty_ancestor_mesh(self) -> bool:
        root = Path(os.path.abspath(self.root))
        found = False
        for directory in (root, *root.parents):
            if mesh_scope._strict_listing(meshfile.mesh_path(directory)):
                if meshfile.load(directory, required=True)["stores"]:
                    return False
                found = True
        return found

    def _mesh_preview(self, uri: str) -> str | None:
        """Preserve a cross-store citation only after checking its exact destination."""
        # Federated hits carry no relation previews. Never rediscover other
        # member roots (including symlinks) inside a pinned member walk.
        if skipping_symlinks():
            return None
        members = self.members
        if members is None:
            return None
        decoded = unquote(uri).casefold()
        if ".raw.md" in decoded or ".raw.blob" in decoded or ".." in decoded.split("/") or "\\" in decoded:
            return None
        hosts = mesh_scope.mesh_hosts(m.atlas_id for m in members)
        try:
            if mesh_scope.is_canonical_host(uri, hosts):
                key, rel = mesh_scope.parse_node_id(uri, hosts)
                matches = [m for m in members if m.atlas_id == key]
            else:
                # A short spelling may be displayed, not traversed, if unambiguous.
                name, _, path = uri.removeprefix("atlas://").partition("/")
                matches = [m for m in members if mesh_scope.repo_name(m.atlas_id).lower() == name.lower()]
                rel = mesh_scope.decode_path(path)
            if len(matches) != 1 or matches[0].status != mesh_scope.STATUS_OK:
                return None
            root = matches[0].root
            target = join_under(root, rel)
            if (not target or not rel.endswith(".md") or rel.endswith(".raw.md")
                    or self._closed_location(target)
                    or any(p in SKIP_DIRS or p.startswith(INGEST_WORKSPACE_PREFIX) for p in Path(rel).parts)
                    or has_symlink_component(root, rel)):
                return None
            schema, error = load_schema(root)
            if (error or Path(rel).is_relative_to(staging_dir_name(schema))
                    or not regular_file(target) or target.stat().st_nlink != 1):
                return None
            meta = read_header(target, schema_version(schema))
            return None if is_raw_type(meta) or mesh_scope.is_restricted(meta) else uri
        except (OSError, ValueError):
            return None

    def target(self, page: str, target: str, *, markdown: bool = False) -> str | None:
        """Resolve before checking eligibility: provenance is root-first,
        Markdown page-first. Never retry a rejected destination as another page."""
        bare = target.split("#", 1)[0].split("?", 1)[0]
        if bare.startswith("atlas://"):
            return self._mesh_preview(bare)
        path = unquote(bare)
        if ":" in path:
            return None
        for candidate in local_targets(page, path, markdown=markdown):
            resolved = posixpath.normpath(candidate)
            if resolved.startswith(self.unverified):
                return None
            if resolved in self.known:
                if not self(resolved) or (
                    self.members is None and self._raw_file_reference(self.root, resolved, strict=True)
                ):
                    return None
                return resolved
        return None

    def unsafe(self, page: str, value: Any) -> bool:
        if isinstance(value, dict):
            return any(self.unsafe(page, key) or self.unsafe(page, val) for key, val in value.items())
        if isinstance(value, (list, tuple)):
            return any(self.unsafe(page, item) for item in value)
        if not isinstance(value, str):
            return False
        decoded = unquote(value).casefold()
        if ".raw.md" in decoded or ".raw.blob" in decoded or "atlas://" in decoded:
            return True
        for match in _LINK.finditer(value):
            target = match[1] or match[2]
            if not target.startswith("#") and not self.target(page, target, markdown=True):
                return True
        if any(raw for _, _, raw in self._text_spellings(page, value)):
            return True
        return any(self._raw_path_reference(page, match.group()) for match in _TEXT_PATH.finditer(value))

    @cached_property
    def _verdicts(self) -> dict[tuple[Any, ...], Any]:
        """Per-query memo: snippets repeat the same spellings, and each one may read a page header."""
        return {}

    def _remember(self, key: tuple[Any, ...], decide: Callable[[], bool]) -> bool:
        verdict = self._verdicts.get(key)
        if verdict is None:
            verdict = self._verdicts[key] = decide()
        return verdict

    def _raw_path_reference(
        self, page: str, candidate: str, *, page_first: bool = True, spelled: bool = False,
    ) -> bool:
        """``spelled``: ``candidate`` was cut from running text, so it is raw only
        when it names an existing entry (or one that cannot be inspected); a raw
        suffix alone cannot tell which preceding words belong to the name."""
        return self._remember(
            ("path", page, candidate, page_first, spelled),
            lambda: self._classify_path(page, candidate, page_first=page_first, spelled=spelled),
        )

    def _classify_path(self, page: str, candidate: str, *, page_first: bool, spelled: bool) -> bool:
        candidate = unquote(candidate).replace("\\", "/").rstrip(_TRAILING)
        if candidate.startswith("atlas://"):
            return self._raw_mesh_reference(candidate, spelled=spelled)
        if not spelled and candidate.casefold().endswith(_RAW_SUFFIXES):
            return True
        if candidate.startswith("/"):
            # A filesystem spelling into a mesh member, else a store-rooted path.
            raw = self._raw_location(posixpath.normpath(candidate), escape=True, spelled=spelled)
            if raw or self.members is None:
                return raw
            candidate = candidate.lstrip("/")
        store_path = posixpath.normpath(candidate)
        if self._raw_file_reference(self.root, store_path, spelled=spelled):
            return True
        project = self._mesh_project
        if project is not None and not store_path.startswith("../") and store_path != "..":
            # A mesh-root spelling such as ``reader/notes/page.md``.
            if self._raw_location(os.path.join(project, store_path), escape=False, spelled=spelled):
                return True
        if page_first and store_path not in self.known and self._raw_file_reference(
            self.root, posixpath.normpath(posixpath.join(posixpath.dirname(page), candidate)), spelled=spelled,
        ):
            return True
        return self._unverified_mesh_path(page, candidate)

    def _unverified_mesh_path(self, page: str, spelling: str) -> bool:
        # A project-relative spelling can be ambiguous with a local path.
        return self.members is None and "/" in spelling and not any(
            posixpath.normpath(path) in self.known for path in local_targets(page, spelling)
        )

    @cached_property
    def _mesh_roots(self) -> list[tuple[Path, mesh_scope.Member | None]]:
        """Lexical store and member roots, most specific first. ``None`` is the searched store."""
        root = Path(os.path.abspath(self.root))
        members = self.members
        if members is None:
            # Discovery may have failed on the store path itself. Do not resolve it.
            try:
                if any(not stat.S_ISDIR(path.lstat().st_mode) for path in (*reversed(root.parents), root)):
                    return []
            except OSError:
                return []
            return [(root, None)]
        own = {root}
        try:
            own.add(self.root.resolve())
        except (OSError, RuntimeError):
            pass
        roots: list[tuple[Path, mesh_scope.Member | None]] = [(root, None) for root in own]
        roots += [
            (root, member)
            for member in members
            if (root := Path(os.path.abspath(member.root))) not in own
        ]
        return sorted(roots, key=lambda item: len(item[0].parts), reverse=True)

    @cached_property
    def _mesh_project(self) -> Path | None:
        return next((member.project for member in self.members or () if member.project is not None), None)

    def _mesh_root_at(self, location: str | Path) -> tuple[Path, mesh_scope.Member | None] | None:
        where = Path(os.path.abspath(location))
        return next((entry for entry in self._mesh_roots if where.is_relative_to(entry[0])), None)

    def _closed_location(self, location: str | Path) -> bool:
        match = self._mesh_root_at(location)
        if match is None:
            return self.members is None
        return match[1] is not None and match[1].status != mesh_scope.STATUS_OK

    def _raw_location(
        self, location: str, seen: set[tuple[str, str]] | None = None, *, escape: bool, spelled: bool = False,
    ) -> bool:
        """Classify an absolute lexical path with the store or mesh member that holds it.

        Only the searched store and permitted (``ok``) members are read, with
        the same raw rules. Excluded members are always unsafe; unmounted
        or invalid members are unsafe for a path escaping the store. A path
        outside every member is not a store page.
        """
        match = self._mesh_root_at(location)
        if match is None:
            return self.members is None
        root, member = match
        if member is not None and member.status != mesh_scope.STATUS_OK:
            return escape or member.status == mesh_scope.STATUS_EXCLUDED
        rel = Path(os.path.abspath(location)).relative_to(root).as_posix()
        return self._raw_file_reference(root, rel, seen, strict=member is not None, spelled=spelled)

    def _raw_file_reference(
        self, root: Path, rel: str, seen: set[tuple[str, str]] | None = None, *,
        strict: bool = False, spelled: bool = False,
    ) -> bool:
        """True when ``rel`` under ``root`` names raw evidence.

        A directory symlink on the way is never traversed: the reference is
        unsafe to disclose. ``strict`` (a mesh member) also treats a path that
        cannot be inspected as unsafe; a missing path is never raw. ``spelled``
        decides a raw suffix only once the entry exists.
        """
        seen = seen if seen is not None else set()
        if rel.startswith("../") or rel == "..":
            key = (str(root), rel)
            if key in seen:
                return False
            seen.add(key)
            return self._raw_location(os.path.join(root, rel), seen, escape=True, spelled=spelled)
        if rel in ("", ".") or rel.startswith("/"):
            return False
        location = Path(os.path.abspath(root / rel))
        match = self._mesh_root_at(location)
        if self.members is None:
            if match is None:
                return True
            root = match[0]
            rel = location.relative_to(root).as_posix()
            strict = True
        elif match is not None:
            member_root, member = match
            if member is not None:
                if member.status != mesh_scope.STATUS_OK:
                    return True
                root, rel = member_root, location.relative_to(member_root).as_posix()
                strict = True
                if rel == ".":
                    return False
        if not spelled and rel.casefold().endswith(_RAW_SUFFIXES):
            return True
        parts = Path(rel).parts
        if any(
            part in (".git", ".atlas", "mesh", "schema.d", "CONTRACT.json", "SCHEMA.json")
            or part.startswith(INGEST_WORKSPACE_PREFIX)
            for part in parts
        ):
            return False
        key = (str(root), rel)
        if key in seen:
            return False
        seen.add(key)

        def unknown(error: OSError) -> bool:
            return strict and not isinstance(error, (FileNotFoundError, NotADirectoryError))

        path = root
        for index, part in enumerate(parts):
            path = path / part
            try:
                is_link = stat.S_ISLNK(os.lstat(path).st_mode)
            except OSError as e:
                return unknown(e)
            if is_link:
                if self.members is None or index != len(parts) - 1:
                    return True
                try:
                    target = os.readlink(path)
                except OSError as e:
                    return unknown(e)
                if os.path.isabs(target):
                    try:
                        target_rel = Path(target).relative_to(root).as_posix()
                    except ValueError:
                        return self._raw_location(target, seen, escape=True)
                else:
                    target_rel = posixpath.normpath(posixpath.join(posixpath.dirname(rel), target))
                return self._raw_file_reference(root, target_rel, seen, strict=strict)
        if spelled and rel.casefold().endswith(_RAW_SUFFIXES):
            return True
        try:
            info = path.stat()
        except OSError as e:
            return unknown(e)
        if not stat.S_ISREG(info.st_mode):
            return False
        if info.st_nlink > 1 and self.raw_captures.aliased_by(info):
            return True
        if path.name.endswith(".md"):
            try:
                schema, _ = load_schema(root)
                return is_raw_type(read_header(path, schema_version(schema)))
            except (FrontmatterError, OSError, UnicodeError, ValueError):
                return strict
        return False

    def _raw_mesh_reference(self, uri: str, *, spelled: bool = False) -> bool:
        if self.members is None:
            return True
        return self._remember(("uri", uri, spelled), lambda: self._classify_uri(uri, spelled=spelled))

    def _classify_uri(self, uri: str, *, spelled: bool) -> bool:
        uri = uri.split("#", 1)[0].split("?", 1)[0].rstrip(_TEXT_TRAILING)
        name, _, raw_path = uri.removeprefix("atlas://").partition("/")
        decoded = mesh_scope.decode_path(raw_path)
        if decoded.casefold().endswith(_RAW_SUFFIXES) and (not spelled or not any(c.isspace() for c in uri)):
            return True
        members = self.members or ()
        hosts = mesh_scope.mesh_hosts(member.atlas_id for member in members)
        try:
            if mesh_scope.is_canonical_host(uri, hosts):
                key, rel = mesh_scope.parse_node_id(uri, hosts)
                schema, _ = load_schema(self.root)
                if key == str((schema or {}).get("atlas_id") or ""):
                    return self._raw_file_reference(self.root, rel, spelled=spelled)
                matches = [member for member in members if member.atlas_id == key]
            else:
                matches = [
                    member for member in members
                    if mesh_scope.repo_name(member.atlas_id).casefold() == name.casefold()
                ]
                rel = decoded
            if len(matches) != 1:
                return False
            if matches[0].status != mesh_scope.STATUS_OK:
                # A known closed member cannot be inspected; never name its files.
                return True
            return self._raw_file_reference(matches[0].root, rel, strict=True, spelled=spelled)
        except (mesh_scope.MeshScopeError, OSError, RuntimeError, ValueError):
            return False

    def _raw_relation_reference(self, page: str, candidate: str) -> bool:
        candidate = unquote(candidate).replace("\\", "/").rstrip(".,;:!?")
        if candidate.startswith("atlas://"):
            return self._raw_mesh_reference(candidate)
        if self.members is None and candidate.startswith("/"):
            return self._raw_path_reference(page, candidate)
        if candidate.casefold().endswith((".raw.md", ".raw.blob")):
            return True
        for target in local_targets(page, candidate):
            resolved = posixpath.normpath(target)
            if self._raw_file_reference(self.root, resolved):
                return True
            if resolved in self.known:
                return False
        return self._unverified_mesh_path(page, candidate)

    def _raw_markdown_reference(self, page: str, candidate: str, *, spelled: bool = False) -> bool:
        return self._remember(
            ("markdown", page, candidate, spelled),
            lambda: self._classify_markdown(page, candidate, spelled=spelled),
        )

    def _classify_markdown(self, page: str, candidate: str, *, spelled: bool) -> bool:
        candidate = unquote(candidate).replace("\\", "/").rstrip(_TRAILING)
        if candidate.startswith("atlas://"):
            return self._raw_mesh_reference(candidate, spelled=spelled)
        if not spelled and candidate.casefold().endswith(_RAW_SUFFIXES):
            return True
        if candidate.startswith("/"):
            raw = self._raw_location(candidate, escape=True, spelled=spelled)
            if raw or self.members is None:
                return raw
            return self._raw_file_reference(self.root, posixpath.normpath(candidate).lstrip("/"), spelled=spelled)
        for target in local_targets(page, candidate, markdown=True):
            resolved = posixpath.normpath(target)
            if self._raw_file_reference(self.root, resolved, spelled=spelled):
                return True
            if resolved in self.known:
                return self._unverified_mesh_path(page, candidate)
        return False

    def _spelled_spans(
        self, value: str, pattern: re.Pattern[str], classify: Callable[[str, int], bool], *,
        probe: Callable[[str], int] | None = None, anchored: bool = False,
    ) -> list[tuple[int, int, bool]]:
        """Find whole spellings before interpreting punctuation as delimiters.

        Try starts from left to right and prefer a longer existing spelling
        at the same start. Keep ordinary matches, too, so a later pass cannot
        mistake a piece of an ordinary name for a raw path. Unverifiable
        paths keep their shortest raw span unless the next word adds a '/'.
        """
        spans: list[tuple[int, int, bool]] = []
        for run in pattern.finditer(value):
            words = [(run.start() + m.start(), run.start() + m.end()) for m in re.finditer(r"\S+", run.group())]
            ends = []
            for index, (start, end) in enumerate(words):
                stripped = value[start:end].rstrip(_TEXT_TRAILING)
                if _PATH_END.search(stripped):
                    ends.append((index, start + len(stripped)))
            first = 0
            while first < len(words):
                start, stop = words[first]
                chosen: tuple[int, int, bool] | None = None
                while start < stop:
                    for index in range(bisect_left(ends, (first, start + 1)), len(ends)):
                        last, end = ends[index]
                        candidate = value[start:end]
                        spelling = unquote(candidate).replace("\\", "/")
                        parts = spelling.split("/")
                        if any(" " in part and len(part.encode()) > _NAME_MAX for part in parts):
                            break  # longer candidates keep the unnameable part
                        head = parts[0]
                        if " " in head and not (posixpath.normpath(spelling) + "/").startswith(head + "/"):
                            continue  # ``..`` would cancel the prose words in front
                        state = probe(candidate) if probe is not None else _MAYBE
                        if state == _DEAD:
                            break  # longer candidates keep the missing directory
                        if state == _MISSING:
                            continue
                        if chosen is not None and state != _EXISTS and "/" not in value[slice(*words[chosen[0] + 1])]:
                            continue
                        raw = (
                            state == _EXISTS and spelling.casefold().endswith(_RAW_SUFFIXES)
                            or classify(candidate, start)
                        )
                        if raw or state == _EXISTS:
                            chosen = (last, end, raw)
                    if chosen is not None or anchored or value[start] not in "('":
                        break
                    start += 1  # opening punctuation may just wrap the spelling
                if chosen is not None:
                    last, end, raw = chosen
                    spans.append((start, end, raw))
                    first = last + 1
                elif anchored:
                    break
                else:
                    first += 1
        return spans

    def _text_spellings(self, page: str, value: str) -> list[tuple[int, int, bool]]:
        markdown_starts = {m.end() for m in _LINK_START.finditer(value)}

        def classify(candidate: str, start: int) -> bool:
            return (
                start in markdown_starts and self._raw_markdown_reference(page, candidate, spelled=True)
                or self._raw_path_reference(page, candidate, spelled=True)
            )

        return self._spelled_spans(value, _TEXT_RUN, classify, probe=lambda candidate: self._spelling_state(page, candidate))

    def _spelling_state(self, page: str, candidate: str) -> int:
        """Lexical pre-check of a spelling in every place recall resolves it (see
        :meth:`_raw_path_reference`): the best of :meth:`_probe` over them."""
        key = ("state", page, candidate)
        if key not in self._verdicts:
            self._verdicts[key] = self._spelling_states(page, candidate)
        return self._verdicts[key]

    def _spelling_states(self, page: str, candidate: str) -> int:
        spelling = unquote(candidate).replace("\\", "/").rstrip(_TRAILING)
        root = os.path.abspath(self.root)
        states = []
        if spelling.startswith("/"):
            state = self._probe(os.sep, posixpath.normpath(spelling))
            if self.members is None:
                return state
            states.append(state)
            spelling = spelling.lstrip("/")
        store_path = posixpath.normpath(spelling)
        states.append(self._probe(root, store_path))
        project = self._mesh_project
        if project is not None and not store_path.startswith("../") and store_path != "..":
            states.append(self._probe(os.path.abspath(project), store_path))
        states.append(self._probe(root, posixpath.normpath(posixpath.join(posixpath.dirname(page), spelling))))
        if not spelling.startswith(("(", "'")) and self._unverified_mesh_path(page, spelling):
            states.append(_MAYBE)
        return max(states)

    def _probe(self, base: str, rel: str) -> int:
        """``_DEAD`` for a missing directory, ``_MISSING`` for a missing leaf,
        ``_EXISTS`` for an exact directory listing match, else ``_MAYBE``.

        Uses cached directory listings, compared case- and normalisation-blind.
        A symlink, an unlistable directory or an excluded member root is
        ``_MAYBE``: it is never followed, listed or entered.
        """
        location = os.path.join(base, rel)
        if self._closed_location(location):
            return _MAYBE
        if self.members is None:
            base = os.path.abspath(self.root)
            rel = os.path.relpath(location, base)
        current = base
        exact = True
        parts = [part for part in rel.split("/") if part not in ("", ".")]
        for index, part in enumerate(parts):
            if part == "..":
                current = os.path.dirname(current)
                continue
            listing = self._listing(current)
            if listing is None:
                return _MAYBE
            entry = listing.get(_fold(part))
            last = index == len(parts) - 1
            if entry is None:
                return _MISSING if last else _DEAD
            name, kind = entry
            if kind == "link":
                return _MAYBE
            if not last and kind != "dir":
                return _DEAD
            exact = exact and name == part
            current = os.path.join(current, part)
        return _EXISTS if parts and exact else _MAYBE

    @cached_property
    def _closed_roots(self) -> frozenset[str] | None:
        members = self.members
        if members is None:
            return None
        return frozenset(os.path.abspath(member.root) for member in members if member.status != mesh_scope.STATUS_OK)

    @cached_property
    def _listings(self) -> dict[str, dict[str, tuple[str, str]] | None]:
        return {}

    def _listing(self, directory: str) -> dict[str, tuple[str, str]] | None:
        """Folded entry name -> actual name and kind; ``{}`` when ``directory``
        is missing, ``None`` when it cannot (or must not) be listed."""
        if directory in self._listings:
            return self._listings[directory]
        listing: dict[str, tuple[str, str]] | None = {}
        # _probe walks listed entries and stops at links before reaching here.
        closed = self._closed_roots
        blocked = self._closed_location(directory) if closed is None else os.path.abspath(directory) in closed
        if blocked:
            listing = None
        else:
            try:
                with os.scandir(directory) as entries:
                    for entry in entries:
                        kind = "link" if entry.is_symlink() else "dir" if entry.is_dir(follow_symlinks=False) else "file"
                        name = _fold(entry.name)
                        if listing.get(name, ("", ""))[1] not in ("link", "dir") or kind == "link":
                            listing[name] = (entry.name, kind)
            except (FileNotFoundError, NotADirectoryError):
                listing = {}
            except OSError:
                listing = None
        self._listings[directory] = listing
        return listing

    @staticmethod
    def _replace_spans(value: str, spans: list[tuple[int, int]]) -> str:
        for start, end in sorted(spans, reverse=True):
            value = value[:start] + "[redacted]" + value[end:]
        return value

    def excerpt(self, page: str, text: str, start: int, width: int) -> str:
        """About ``text[start:start + width]``, redacted before it is cut.

        A raw spelling cut by a snippet window is no longer recognisable, so
        the window is redacted with ``_EXCERPT_MARGIN`` of context each side
        and cut afterwards. When a raw spelling crosses ``start``, the excerpt
        starts at its ``[redacted]`` marker instead.
        """
        low = max(0, start - _EXCERPT_MARGIN)
        whole = self._redact_value(page, text[low:start + width + _EXCERPT_MARGIN])
        skip = len(os.path.commonprefix([whole, self._redact_value(page, text[low:start])])) if start > low else 0
        return whole[skip:skip + width]

    def _redact_value(self, page: str, value: Any, *, relation_context: bool = False) -> Any:
        if isinstance(value, dict):
            out = {}
            for key, item in value.items():
                safe_key = self._redact_value(page, key) if isinstance(key, str) else key
                if key == "path" and isinstance(item, str):
                    out[safe_key] = (
                        "[redacted]"
                        if (
                            self._raw_relation_reference(page, item)
                            if relation_context else self._raw_path_reference(page, item)
                        )
                        else item
                    )
                else:
                    out[safe_key] = self._redact_value(
                        page, item,
                        relation_context=relation_context or key in {"relates_to", "derived_from"},
                    )
            return out
        if isinstance(value, list):
            return [self._redact_value(page, item, relation_context=relation_context) for item in value]
        if isinstance(value, str):
            value = self._replace_spans(value, [
                (start, end) for start, end, target in _markdown_destinations(value)
                if (bare := target.split("#", 1)[0].split("?", 1)[0])
                and self._raw_markdown_reference(page, bare)
            ])
            # Recall also redacts incomplete links and non-CommonMark spellings.
            value = self._replace_spans(value, [
                match.span(1) for match in _LINK.finditer(value)
                if match[1] and not match[1].startswith("#") and self._raw_markdown_reference(page, match[1])
            ])
            value = self._replace_spans(value, [
                (start, end) for start, end, _ in self._spelled_spans(
                    value, _URI_RUN, lambda uri, _: self._raw_mesh_reference(uri, spelled=True), anchored=True,
                )
            ])
            uris: list[tuple[str, str]] = []

            def shield_uri(match: re.Match[str]) -> str:
                uri = match.group()
                if self._raw_mesh_reference(uri):
                    return "[redacted]"
                token = f"\x00ATLAS_URI_{len(uris)}\x00"
                uris.append((token, uri))
                return token

            value = _ATLAS_URI.sub(shield_uri, value)
            spellings = self._text_spellings(page, value)
            claimed = [(start, end) for start, end, _ in spellings]
            spans = [(start, end) for start, end, raw in spellings if raw]

            def unclaimed(start: int, end: int) -> bool:
                return not any(start < right and left < end for left, right in claimed)

            for match in _LINK.finditer(value):
                target = match[2]
                start, end = match.span(2)
                if target and unclaimed(start, end) and not target.startswith(("#", "\x00")) and self._raw_markdown_reference(page, target):
                    claimed.append((start, end))
                    spans.append((start, end))
            for match in _SPACED_LINK.finditer(value):
                start, end = match.span(1)
                target = match[1]
                if (unclaimed(start, end) and any(c.isspace() for c in target) and not target.startswith("#")
                        and (self._raw_markdown_reference(page, target) or self._raw_path_reference(page, target))):
                    claimed.append((start, end))
                    spans.append((start, end))
            for match in _TEXT_PATH.finditer(value):
                if unclaimed(*match.span()) and self._raw_path_reference(page, match.group()):
                    spans.append(match.span())
            value = self._replace_spans(value, spans)
            for token, uri in uris:
                value = value.replace(token, uri)
            return value
        return value

    def redact(self, hit: dict) -> bool:
        page = str(hit.get("path") or "")
        if page not in self.allowed:
            return False
        for key, value in hit.items():
            if key != "path":
                hit[key] = self._redact_value(
                    page, value, relation_context=key in {"relates_to", "derived_from"},
                )
        return True

    def edges(self, page: ProjectedPage) -> list[dict[str, str]]:
        return [
            {**edge, "target": target}
            for edge in page.edges
            if (target := self.target(page.path, edge["target"])) and not self.unsafe(page.path, edge["kind"])
        ]


def _cut_snippet(gate: RecallGate, page: ProjectedPage, snippet: Any) -> Any:
    """Re-cut a driver's snippet from its source text after redaction (see :meth:`RecallGate.excerpt`).

    scan, sqlite-fts5 and filter hits show the start of the body; tgrep shows the
    first matching line of its ``title``/``description``/``body`` corpus.
    """
    if not isinstance(snippet, str) or not snippet:
        return snippet
    if snippet == page.body[:SNIPPET_WIDTH].replace("\n", " ").strip():
        return gate.excerpt(page.path, page.body, 0, SNIPPET_WIDTH).replace("\n", " ").strip()
    corpus = f"{page.title}\n{page.description}\n{page.body}"
    at = corpus.find(snippet)
    if at < 0:
        return snippet
    end = corpus.find("\n", at)
    line = corpus if end < 0 else corpus[:end]
    return gate.excerpt(page.path, line, at, SNIPPET_WIDTH).replace("\n", " ").strip()


def split_filters(query: str) -> tuple[dict[str, str], str]:
    filters: dict[str, str] = {}
    for m in _FIELD_TOKEN.finditer(query):
        filters[m.group(1).lower()] = m.group(2)
    rest = _FIELD_TOKEN.sub(" ", query)
    return filters, re.sub(r"\s+", " ", rest).strip()


def _effective(root: Path) -> tuple[dict[str, Any] | None, str | None, dict[str, Any]]:
    schema, err = load_schema(root)
    if schema is None:
        return None, err, {}
    merged, critical, _ = merge_overlays(schema, root)
    if critical:
        return merged, "; ".join(i["msg"] for i in critical), merged
    return merged, None, merged


def _eligible(
    page: ProjectedPage,
    filters: dict[str, str],
    include_exits: bool,
    withhold: Callable[[dict], bool] | None = None,
    gate: Callable[[str], bool] | None = None,
) -> bool:
    if page.role == "log":
        return False
    if gate is not None and not gate(page.path):
        return False
    meta = page.meta
    if withhold is not None and withhold(meta):
        return False
    if filters.get("type") and str(meta.get("type") or "").strip() != filters["type"]:
        return False
    if filters.get("kva") and str(meta.get("kva") or "").strip() != filters["kva"]:
        return False
    if filters.get("status") and str(meta.get("status") or "").strip() != filters["status"]:
        return False
    if filters.get("work_id") and str(meta.get("work_id") or "").strip() != filters["work_id"]:
        return False
    asked_exit = (
        str(filters.get("kva") or "").lower() in EXIT_STATES
        or str(filters.get("status") or "").lower() in EXIT_STATES
    )
    if not include_exits and not asked_exit:
        for key in ("kva", "status"):
            if str(meta.get(key) or "").strip().lower() in EXIT_STATES:
                return False
    if filters.get("path"):
        prefix = filters["path"].replace("\\", "/").strip("/")
        hay = page.path.replace("\\", "/").lstrip("/")
        if prefix and hay != prefix and not hay.startswith(prefix + "/"):
            return False
    return True


def run_recall(
    root: Path,
    query: str,
    *,
    profile: str | None = None,
    allow_partial: bool = False,
    include_exits: bool = False,
    limit: int | None = None,
    withhold: Callable[[dict], bool] | None = None,
    gate: Callable[[str], bool] | None = None,
    omitted: list[dict[str, str]] | None = None,
) -> tuple[dict[str, Any], int]:
    """``withhold`` (mesh scope): pages whose frontmatter matches are not eligible, before ranking."""
    schema, err, effective = _effective(root)
    if schema is None:
        return {"ok": False, "error": err or "missing schema"}, 2
    if err:
        return {"ok": False, "error": err}, 2
    version = schema_version(schema)
    if version != "2.0":
        if profile:
            return {"ok": False, "error": "profile requires SCHEMA 2.0"}, 2
        return {"ok": False, "error": "legacy_store", "legacy": True}, 0
    if not recall_enabled(effective) and not profile:
        return {"ok": False, "error": "recall_disabled", "legacy": True}, 0
    try:
        resolved = resolve_profile(effective, preset=profile)
    except RecallConfigError as e:
        return {"ok": False, "error": str(e)}, 2

    filters, rest = split_filters(query)
    if not isinstance(gate, RecallGate):
        # A direct profile probe must use the same eligibility as recall run.
        omitted = [] if allow_partial else None
        try:
            known: set[str] = set()
            manifest, _ = eligibility.for_recall(root, schema, omitted=omitted, preview_paths=known)
        except eligibility.EligibilityError as e:
            return {"ok": False, "error": str(e), "complete": False}, 2
        asked_exit = any(filters.get(key, "").lower() in EXIT_STATES for key in ("kva", "status"))
        allowed, _ = eligibility.allowed_paths(manifest, include_exits=include_exits or asked_exit)
        if gate is not None:
            allowed = {p for p in allowed if gate(p)}
        gate = RecallGate(root, allowed, known)
    policy = resolved["effective"]
    max_hits = int(limit if limit is not None else policy["limits"]["max_hits"])
    coarse = str((policy.get("coarse") or {}).get("driver") or "scan")
    rank = str((policy.get("rank") or {}).get("driver") or coarse)
    retrieve_drv = str((policy.get("retrieve") or {}).get("driver") or "pages-graph")
    match_mode: str | None = None

    db_path = None
    ephemeral = False
    generation_id = None
    fast_path = False
    omitted = list(omitted or [])
    projection_pages: list[ProjectedPage]
    corpus_digest = ""
    complete = True

    legacy_used = False
    index_note: str | None = None
    index_rebuilt: bool | None = None
    extra_warnings: list[dict[str, str]] = []
    # A full-tree freshness hash would itself read excluded bodies for scan.
    restricted = coarse in ("scan", "tgrep") or bool(omitted)
    fast_gen = None if restricted else recall_index.find_generation(root, schema=schema, fast_path=True)
    if fast_gen is not None:
        projection_pages = recall_index.pages_from_db(fast_gen.db)
        corpus_digest = str(fast_gen.pointer.get("corpus_digest") or "")
        generation_id = fast_gen.pointer.get("generation")
        db_path = fast_gen.db
        legacy_used = fast_gen.legacy
        fast_path = True
    else:
        try:
            projection = project_store(
                root, schema, allow_partial=allow_partial,
                gate=gate if restricted else None, withhold=withhold if restricted else None,
            )
        except ProjectionError as e:
            return {"ok": False, "error": str(e), "complete": False}, 2
        projection_pages = projection["pages"]
        corpus_digest = str(projection["corpus_digest"])
        omitted.extend(projection["omitted"])
        complete = not omitted
        if recall_enabled(effective) and complete and not restricted:
            # Same freshness + atomic publish path as a preferred bm25 engine.
            try:
                fresh = recall_index.ensure_fresh(
                    root, schema, projection=projection, guard_ignore=True
                )
            except Exception as e:  # noqa: BLE001 - unwritable/unsafe/busy -> temporary index
                index_note = f"index not written ({e}); used a temporary index"
            else:
                db_path = fresh.generation.db
                generation_id = fresh.generation.pointer.get("generation")
                legacy_used = fresh.generation.legacy
                index_rebuilt = fresh.rebuilt
                extra_warnings += [w for w in fresh.warnings if is_warning(w) and w.get("code")]

    pages: list[ProjectedPage] = [
        p for p in projection_pages if _eligible(p, filters, include_exits, withhold, gate)
    ]
    if not rest and filters:
        hits = [
            {
                "path": page.path,
                "score": 1,
                "title": page.title,
                "type": str(page.meta.get("type") or ""),
                "terms": [],
                "snippet": page.body[:SNIPPET_WIDTH].replace("\n", " ").strip(),
                "driver": "filter",
            }
            for page in pages
        ]
        hits.sort(key=lambda h: h["path"])
        if max_hits:
            hits = hits[:max_hits]
        engine_used = "filter"
    elif coarse == "tgrep":
        try:
            hits, tmeta = tgrep_driver.search(
                root,
                pages,
                rest or query,
                0,
                corpus_digest,
                schema=schema,
            )
        except tgrep_driver.TgrepError as e:
            return {"ok": False, "error": str(e), "complete": complete}, 2
        ephemeral = bool(tmeta.get("ephemeral"))
        fts_generation = generation_id
        generation_id = tmeta.get("index")
        if tmeta.get("legacy_warning"):
            extra_warnings.append(tmeta["legacy_warning"])
        extra_warnings += list(tmeta.get("index_warnings") or [])
        engine_used = "tgrep"
        if rank == "sqlite-fts5" and hits:
            fts_ephemeral = False
            if db_path is None:
                found = recall_index.find_generation(root, digest=corpus_digest)
                if found is None:
                    db_path = recall_index.build_ephemeral(
                        {"pages": projection_pages, "corpus_digest": corpus_digest}
                    )
                    fts_ephemeral = True
                    ephemeral = True
                else:
                    db_path = found.db
                    generation_id = found.pointer.get("generation") or generation_id
                    legacy_used = found.legacy
            else:
                generation_id = fts_generation or generation_id
            conn = recall_index.open_db(db_path)
            try:
                weights = ((policy.get("rank") or {}).get("weights")) or None
                ranked = fts5_driver.search(conn, rest or query, 0, weights, allowed={h["path"] for h in hits})
            finally:
                conn.close()
                if fts_ephemeral and db_path is not None:
                    db_path.unlink(missing_ok=True)
            order = {h["path"]: i for i, h in enumerate(ranked)}
            hits.sort(key=lambda h: (order.get(h["path"], 10**9), -float(h.get("score") or 0), h["path"]))
            engine_used = "tgrep+sqlite-fts5"
        elif rank == "scan" and hits:
            allowed = {h["path"] for h in hits}
            subset = [p for p in pages if p.path in allowed]
            hits = scan_driver.search(subset, rest or query, 0)
            engine_used = "tgrep+scan"
        if max_hits:
            hits = hits[:max_hits]
    elif rank == "sqlite-fts5" or coarse == "sqlite-fts5":
        if db_path is None:
            found = recall_index.find_generation(root, digest=corpus_digest)
            if found is None:
                db_path = recall_index.build_ephemeral(
                    {"pages": projection_pages, "corpus_digest": corpus_digest}
                )
                ephemeral = True
            else:
                db_path = found.db
                generation_id = found.pointer.get("generation") or generation_id
                legacy_used = found.legacy
        conn = recall_index.open_db(db_path)
        allowed = {p.page_id for p in pages}
        try:
            weights = ((policy.get("rank") or {}).get("weights")) or None
            hits, match_mode = fts5_driver.search_eligible(
                conn, rest or query, max_hits, weights, allowed
            )
        finally:
            conn.close()
            if ephemeral and db_path is not None:
                db_path.unlink(missing_ok=True)
        if max_hits:
            hits = hits[:max_hits]
        engine_used = "sqlite-fts5"
    else:
        hits = scan_driver.search(pages, rest or query, max_hits)
        engine_used = "scan"

    by_id = {
        p.page_id: p
        for p in projection_pages
        if (withhold is None or not withhold(p.meta)) and gate(p.path)
    }
    hits = [h for h in hits if h["path"] in by_id]
    max_hops = int((policy.get("retrieve") or {}).get("max_hops") or policy["limits"]["max_hops"])
    if max_hops > 0:
        by_id = {key: replace(page, edges=gate.edges(page)) for key, page in by_id.items()}
    safe_hits = []
    for hit in hits:
        page = by_id[hit["path"]]
        edges = page.edges if max_hops > 0 else gate.edges(page)
        hit["relates_to"] = [{"path": e["target"], "kind": e["kind"]} for e in edges[:5]]
        for key in ("kva", "status", "work_id", "growth"):
            val = page.meta.get(key)
            if val not in (None, ""):
                hit[key] = val
        if "snippet" in hit:
            hit["snippet"] = _cut_snippet(gate, page, hit["snippet"])
        if gate.redact(hit):
            safe_hits.append(hit)
    hits = safe_hits

    neighbourhood_block = None
    if max_hops > 0:
        neighbourhood_block = neighbourhood(
            list(by_id.values()),
            [h["path"] for h in hits],
            max_hops,
            policy["limits"]["max_nodes"],
            policy["limits"]["max_edges"],
            include_exits,
        )
        neighbourhood_block["nodes"] = [
            node for node in neighbourhood_block["nodes"] if gate.redact(node)
        ]

    payload = {
        "ok": True,
        "root": str(root),
        "query": query,
        "engine_configured": engine_used,
        "engine_used": engine_used,
        "count": len(hits),
        "hits": hits,
        "neighbourhood": neighbourhood_block,
        "recall": {
            "version": 1,
            "preset": resolved["preset"],
            "provenance": resolved["provenance"],
            "drivers": {"coarse": coarse, "rank": rank, "retrieve": retrieve_drv},
            "generation": generation_id,
            "corpus_digest": corpus_digest,
            "complete": complete,
            "consistency": "current-tree",
            "ephemeral": ephemeral,
            "fast_path": fast_path,
            "omitted": omitted,
            "limits": policy["limits"],
        },
    }
    if index_rebuilt is not None:
        payload["recall"]["index_rebuilt"] = index_rebuilt
    if index_note:
        payload["driver_note"] = index_note
    if db_path is not None and not ephemeral:
        try:
            payload["recall"].update(recall_index.index_location.describe(root, "fts5"))
        except recall_index.IndexError_:
            pass
    if legacy_used:
        extra_warnings.insert(0, recall_index.legacy_warning(root))
    if extra_warnings:
        payload.setdefault("warnings", []).extend(extra_warnings)
    if match_mode is not None:
        payload["match"] = match_mode
    if not complete:
        return payload, 1
    return payload, 0

"""WS1 recall: assert access boundaries, not just the final hit list."""

import io
import json
import os
import subprocess
import unittest
from pathlib import Path
from unittest.mock import Mock, patch
from urllib.parse import quote

from atlas_cli.commands import search, validate
from atlas_cli.core import eligibility, mesh_recall, mesh_scope, projection, recall_index, xref
from atlas_cli.core.drivers import tgrep
from atlas_cli.core.frontmatter import FrontmatterError, read_header, split_fm_v2
from atlas_cli.core.paths import raw_alias
from atlas_cli.core.recall import RecallGate
from atlas_optimise import _all_md
from test_jdex_capability import entry, policy_doc
from v015_testlib import TmpCase, atlas_json, contract, fake_tgrep_dir, make_store, page, write


class RecallAccess(TmpCase):
    def setUp(self):
        super().setUp()
        self.root = make_store(self.tmp, schema_version="2.0")
        self.schema = contract(self.root)

    def test_scan_only_hands_allowed_files_to_rg(self):
        root = self.root
        active = write(root, "notes/allowed.md", page("Active"))
        write(root, "notes/cap.raw.md", "rawsentinel")
        write(root, "notes/10.09 Archive/old.md", page("Old"))
        write(root, "staging/draft.md", page("Draft"))
        with patch.object(search.shutil, "which", return_value="rg"), patch.object(search.subprocess, "run") as run:
            run.return_value = subprocess.CompletedProcess([], 1, "", "")
            search._grep_search(root, "rawsentinel", "staging", 10, False, gate=lambda _: False)
            self.assertEqual([c for c in run.call_args_list if c.args[0][0] == "rg"], [])
            search._grep_search(root, "rawsentinel", "staging", 10, False, gate=lambda p: p == "notes/allowed.md")
            argv = [c.args[0] for c in run.call_args_list if c.args[0][0] == "rg"][-1]
            self.assertEqual(argv[argv.index("rawsentinel") + 1:], [str(active)])

    def test_bounded_header_raw_aliases_and_stale_fts_generation(self):
        root = self.root
        typed = write(root, "notes/synthetic.md", page("Was ordinary", body="goneword"))
        old = recall_index.ensure_fresh(root, self.schema).generation
        header = b"---\r\ntype: 'raw' # evidence\r\n---\r\n"
        typed.write_bytes(header + b"rawsentinel\n")
        raw = write(root, "notes/capture.raw.md", "rawsentinel")
        blob = write(root, "notes/capture.raw.blob", "rawsentinel")
        alias = root / "notes/alias.md"
        alias.symlink_to(raw)
        hardlink = root / "notes/payload.md"
        os.link(blob, hardlink)
        opened = []
        original = Path.open

        class HeaderOnly(io.BytesIO):
            def close(stream):
                if not stream.closed:
                    opened.append(stream.tell())
                super().close()

        def guarded(path, *args, **kwargs):
            self.assertNotIn(path, (raw, blob, alias, hardlink))
            if path == typed:
                self.assertEqual(args[0], "rb")
                self.assertEqual(kwargs.get("buffering"), 0)
                return HeaderOnly(header + b"rawsentinel\n")
            return original(path, *args, **kwargs)

        with patch.object(Path, "open", guarded):
            eligibility.compute(root, self.schema)
            self.assertEqual(opened, [len(header)], "path discovery must not re-read type-only raw evidence")
            for archived in (False, True):
                for engine in ("grep", "bm25"):
                    result = search.search(root, "rawsentinel", engine_override=engine, include_archived=archived)
                    self.assertEqual(result.code, 0, result.payload)
                    self.assertEqual(result.payload["hits"], [])
            fresh = recall_index.ensure_fresh(root, self.schema).generation
        self.assertTrue(opened)
        self.assertEqual(set(opened), {len(header)})
        self.assertNotEqual(old.db, fresh.db)
        conn = recall_index.open_db(fresh.db)
        try:
            self.assertEqual(conn.execute("SELECT id FROM pages_fts WHERE pages_fts MATCH 'rawsentinel OR goneword'").fetchall(), [])
            self.assertIsNone(conn.execute("SELECT id FROM pages WHERE path='notes/synthetic.md'").fetchone())
        finally:
            conn.close()

    def test_unclassified_page_or_broken_contract_never_searched(self):
        write(self.root, "notes/bad.md", "---\ntype: raw\ntype: memory\n---\nrawsentinel")
        for engine in ("grep", "bm25"):
            result = search.search(self.root, "rawsentinel", engine_override=engine)
            self.assertEqual(result.code, 2, result.payload)
        partial = search.search(self.root, "rawsentinel", profile="atlas:scan", allow_partial=True)
        self.assertEqual(partial.code, 1, partial.payload)
        self.assertEqual(partial.payload["hits"], [])
        write(self.root, "CONTRACT.json", "not JSON")
        self.assertEqual(search.search(self.root, "alpha").code, 2)

    def test_tgrep_never_receives_the_store_or_unadmitted_files(self):
        write(self.root, "notes/other.md", page("Other", body="rawsentinel"))
        pages = projection.project_store(self.root, self.schema)["pages"]
        admitted = [p for p in pages if p.path == "notes/alpha.md"]
        calls = []

        def run(binary, args, *, cwd, timeout):
            calls.append(args[0])
            self.assertNotIn(str(self.root), args)
            self.assertEqual(Path(args[1] if args[0] == "index" else args[-1]), cwd)
            self.assertEqual([p.relative_to(cwd).as_posix() for p in cwd.rglob("*.md")], ["notes/alpha.md"])
            return subprocess.CompletedProcess(args, 0, "", "")

        for candidates in ([], admitted):
            hits, _ = tgrep.search(self.root, candidates, "rawsentinel", 10, "fixture", binary=Path("tgrep"), runner=run)
            self.assertEqual(hits, [])
        self.assertEqual(calls, ["index", "search"])

    def test_no_raw_previews_on_positive_hits_or_ineligible_nanograph_candidates(self):
        write(self.root, "notes/synthetic.md", page("Raw", type_="raw"))
        write(self.root, "10.09 Archive/old.md", page("Retired"))
        write(self.root, "notes/new.md", page("Hitword", """relates_to:
  - path: notes/cap.raw.md
    kind: derived_from
  - path: ./synthetic.md
    kind: derived_from
  - path: notes/alpha.md
    kind: related
""", body="Hitword in a note quoting notes/cap.raw.md\n"))
        driver = Mock(last_index=None)
        driver.detect.return_value.available = True
        driver.bm25_search.return_value = [{"path": "notes/new.md", "score": 1}]
        with patch.object(search, "get_driver", return_value=driver):
            hits, _, _ = search._nanograph_search(self.root, "hitword", 10, False, gate=lambda p: p == "notes/new.md")
        source = driver.bm25_search.call_args.kwargs["source"]
        self.assertEqual([p.path for p in source["pages"]], ["notes/new.md"])
        self.assertNotEqual(source["corpus_digest"], projection.content_digest(self.root, self.schema))
        self.assertEqual(hits[0]["relates_to"], [])
        for options in ({"engine_override": "grep"}, {"engine_override": "bm25"}, {"profile": "atlas:scan"},
                        {"profile": "atlas:ranked-graph"}):
            result = search.search(self.root, "hitword", **options)
            self.assertEqual(result.code, 0, result.payload)
            self.assertEqual(result.payload["hits"][0]["relates_to"], [{"path": "notes/alpha.md", "kind": "related"}])
            self.assertNotIn(".raw.md", json.dumps(result.payload["hits"]))

    def test_raw_paths_hidden_on_ordinary_hits_in_every_backend(self):
        root = self.root
        write(root, "index.md", page("Root", body="rawsentinel", type_="raw"))
        write(root, "notes/naming.md", page("Source", body="rawsentinel", type_="raw"))
        raw = write(root, "notes/capture.raw.blob", "rawsentinel")
        os.link(raw, root / "notes/hard.md")
        (root / "notes/alias.md").symlink_to(raw)
        write(root, "notes/result.md", """---
type: memory
title: See notes/alias.md
work_id: notes/hard.md
growth: {preview: notes/naming%2Emd}
relates_to:
  - {path: index.md, kind: derived_from}
  - {path: ./naming.md, kind: derived_from}
  - {path: notes/alpha.md, kind: notes/hard.md}
  - {path: 'atlas://example.org/test-owner/other/unknown.md', kind: related}
  - {path: alpha.md, kind: related}
---
ordinaryneedle [source](notes/naming.md), then ../notes/naming.md, ./naming.md,
`notes/hard.md`, and "notes/alias.md".
""")
        driver = Mock(last_index=None)
        driver.detect.return_value.available = True

        def ranked(*args, **kwargs):
            return [{"path": "notes/result.md", "score": 1, "preview": "notes/hard.md",
                     "derived_from": [{"path": "notes/naming.md"}]}]

        driver.bm25_search.side_effect = ranked
        with patch.object(search, "get_driver", return_value=driver), \
                patch("atlas_cli.core.driver_overlay.get_driver", return_value=driver), \
                patch.object(tgrep, "search", side_effect=lambda *a, **kw: (ranked(), {})):
            for archived in (False, True):
                for options in ({"engine_override": "grep"}, {"engine_override": "bm25"},
                                {"engine_override": "nanograph"}, {"profile": "atlas:scan"},
                                {"profile": "atlas:ranked-graph"}, {"profile": "atlas:tgrep"}):
                    with self.subTest(archived=archived, options=options):
                        result = search.search(root, "ordinaryneedle", include_archived=archived, **options)
                        self.assertEqual(result.code, 0, result.payload)
                        if options.get("engine_override") == "nanograph":
                            self.assertEqual(result.payload["engine_used"], "nanograph")
                        if options.get("profile") == "atlas:tgrep":
                            self.assertEqual(result.payload["engine_used"], "tgrep+sqlite-fts5")
                        hit, = result.payload["hits"]
                        self.assertEqual(hit["path"], "notes/result.md")
                        self.assertEqual(hit["relates_to"], [{"path": "notes/alpha.md", "kind": "related"}])
                        for name in ("index.md", "naming.md", "naming%2Emd", "alias.md", "hard.md", "unknown.md"):
                            self.assertNotIn(name, json.dumps(result.payload))
                self.assertEqual(search.search(root, "rawsentinel", include_archived=archived).payload["hits"], [])

    def test_symlink_aliases_are_archive_classified_and_bm25_deduplicated(self):
        ordinary = write(self.root, "notes/ordinary.md", page("Ordinary", body="ordinaryaliasneedle"))
        (self.root / "notes/ordinary-alias.md").symlink_to(ordinary)
        archived = write(self.root, "10.09 Archive/archived.md", page("Archived", body="archivedaliasneedle"))
        (self.root / "notes/archive-alias.md").symlink_to(archived)
        result = search.search(self.root, "ordinaryaliasneedle", engine_override="bm25")
        self.assertEqual(result.code, 0, result.payload)
        self.assertEqual(len(result.payload["hits"]), 1)
        archived_result = search.search(self.root, "archivedaliasneedle", engine_override="bm25")
        self.assertEqual(archived_result.code, 0, archived_result.payload)
        self.assertEqual(archived_result.payload["hits"], [])

    def test_markdown_targets_are_page_first_and_relations_root_first(self):
        write(self.root, "source.md", page("Ordinary"))
        write(self.root, "notes/source.md", page("Evidence", type_="raw"))
        write(self.root, "notes/result.md", page("Result", """relates_to:
  - {path: source.md, kind: related}
""", body="ordinaryneedle [link](source.md)"))
        result = search.search(self.root, "ordinaryneedle", profile="atlas:ranked-graph")
        hit, = result.payload["hits"]
        self.assertNotIn("source.md", hit["snippet"])
        self.assertEqual(hit["relates_to"], [{"path": "source.md", "kind": "related"}])
        self.assertIn("source.md", {node["path"] for node in result.payload["neighbourhood"]["nodes"]})

    def test_mesh_redacts_typed_raw_and_hard_link_paths_in_titles(self):
        other_id = "example.org/test-owner/other"
        other = make_store(self.tmp, "other", atlas_id=other_id)
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
            {"id": other_id, "path": other.name},
        ]}))
        raw = write(self.root, "notes/naming.md", page("Source", body="rawsentinel", type_="raw"))
        os.link(raw, self.root / "notes/alias.txt")
        write(self.root, "notes/alpha.md", page("Local raw", body="rawsentinel", type_="raw"))
        blob = write(other, "notes/source.raw.blob", page("Blob", body="rawsentinel ordinaryneedle"))
        os.link(blob, self.root / "notes/cross-store.md")
        write(other, "notes/hidden.md", page("Hidden", body="rawsentinel", type_="raw"))
        write(self.root, "notes/result.md", page("See notes/naming.md", f"""relates_to:
  - {{path: 'atlas://{other_id}/notes/hidden.md', kind: related}}
  - {{path: 'atlas://other/notes/hidden.md', kind: related}}
  - {{path: 'atlas://{other_id}/notes/alpha.md', kind: related}}
""", body=f"ordinaryneedle See atlas://{other_id}/notes/hidden.md and atlas://other/notes/hidden.md. "
             f"Valid citation: atlas://{other_id}/notes/alpha.md\n"))
        write(self.root, "notes/other.md", page("See notes/alias.txt and notes/cross-store.md", body="ordinaryneedle"))
        gate = RecallGate(self.root, set(), set())
        self.assertTrue(gate._raw_relation_reference(
            "notes/result.md", f"atlas://{other_id}/notes/hidden.md",
        ))
        ordinary_uri = f"atlas://{other_id}/notes/alpha.md"
        self.assertFalse(gate._raw_mesh_reference(ordinary_uri))
        self.assertIn(ordinary_uri, gate._redact_value("notes/result.md", ordinary_uri))
        settings = mesh_recall.resolve_settings(self.root, "mesh")
        for archived in (False, True):
            result = search.search(self.root, "ordinaryneedle", include_archived=archived)
            hit = next(h for h in result.payload["hits"] if h["path"] == "notes/result.md")
            self.assertEqual(hit["relates_to"], [{"path": f"atlas://{other_id}/notes/alpha.md", "kind": "related"}])
            for engine in ("grep", "bm25"):
                data, code = mesh_recall.federate(
                    settings, "ordinaryneedle", engine_override=engine, include_archived=archived)
                self.assertEqual(code, 0, data)
                self.assertEqual({h["path"] for h in data["hits"]}, {"notes/result.md", "notes/other.md"})
                self.assertEqual(
                    {h["path"]: h["title"] for h in data["hits"]},
                    {"notes/result.md": "See [redacted]", "notes/other.md": "See [redacted] and [redacted]"},
                )
                self.assertNotIn("naming.md", json.dumps(data))
                self.assertNotIn("alias.txt", json.dumps(data))
                self.assertNotIn("cross-store.md", json.dumps(data))
                self.assertNotIn("hidden.md", json.dumps(data))
                raw_data, code = mesh_recall.federate(settings, "rawsentinel", engine_override=engine, include_archived=archived)
                self.assertEqual((code, raw_data["hits"]), (0, []))

    def test_explicit_raw_uris_do_not_require_an_available_member(self):
        excluded = make_store(self.tmp, "excluded", atlas_id="example.org/test-owner/excluded")
        unmounted = self.tmp / "unmounted"
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
            {"id": "example.org/test-owner/excluded", "path": excluded.name, "mesh_member": False},
            {"id": "example.org/test-owner/unmounted", "path": unmounted.name},
        ]}))
        paths = set()
        for member in ("excluded", "unmounted", "missing"):
            rel = f"notes/{member}.md"
            paths.add(rel)
            refs = (f"atlas://example.org/test-owner/{member}/notes/capture%2eraw.md and "
                    f"atlas://{member}/notes/data.RAW%2eBLOB#fragment")
            write(self.root, rel, page(f"Cites {refs}", body=f"urineedle cites {refs}.\n"))

        def check(hits, *, snippets=True):
            self.assertEqual({h["path"] for h in hits}, paths)
            for hit in hits:
                if "title" in hit:
                    self.assertEqual(hit["title"], "Cites [redacted] and [redacted]")
                if snippets:
                    self.assertIn("[redacted] and [redacted]", hit["snippet"])
                self.assertNotIn("capture%2e", json.dumps(hit))
                self.assertNotIn("data.RAW", json.dumps(hit))

        def check_member(*args, **kwargs):
            answer = mesh_recall.store_search(*args, **kwargs)
            check(answer.hits)
            return answer

        original = Path.open

        def open_page(path, *args, **kwargs):
            self.assertFalse(path.is_relative_to(excluded) or path.is_relative_to(unmounted), path)
            return original(path, *args, **kwargs)

        with patch.object(Path, "open", open_page), \
                patch.object(tgrep, "find_binary", return_value=fake_tgrep_dir(self.tmp) / "tgrep"):
            for options in ({"engine_override": "grep"}, {"engine_override": "bm25"}, {"profile": "atlas:scan"},
                            {"profile": "atlas:ranked-graph"}, {"profile": "atlas:tgrep"}):
                with self.subTest(scope="store", options=options):
                    result = search.search(self.root, "urineedle", **options)
                    self.assertEqual(result.code, 0, result.payload)
                    check(result.payload["hits"])
            settings = mesh_recall.resolve_settings(self.root, "mesh")
            for engine in (None, "grep", "bm25"):
                with self.subTest(scope="mesh", engine=engine):
                    data, code = mesh_recall.federate(settings, "urineedle", engine_override=engine, search=check_member)
                    self.assertEqual(code, 0, data)
                    check(data["hits"], snippets=False)

    def test_ordinary_uris_to_closed_members_are_redacted_without_reads(self):
        reader_id = "example.org/test-owner/reader"
        reader = make_store(self.tmp, "reader", atlas_id=reader_id)
        write(reader, "notes/ok.md", page("Reader ok", body="fine"))
        excluded = make_store(self.tmp, "excluded", atlas_id="example.org/test-owner/excluded")
        write(excluded, "notes/secret.md", page("Secret", body="private"))
        unmounted = self.tmp / "unmounted"
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
            {"id": reader_id, "path": reader.name},
            {"id": "example.org/test-owner/excluded", "path": excluded.name, "mesh_member": False},
            {"id": "example.org/test-owner/unmounted", "path": unmounted.name},
        ]}))
        paths = set()
        for member in ("excluded", "unmounted"):
            rel = f"notes/{member}.md"
            paths.add(rel)
            refs = f"atlas://example.org/test-owner/{member}/notes/secret.md and atlas://{member}/notes/secret.md"
            write(self.root, rel, page(f"Cites {refs}", body=f"closedneedle cites {refs}.\n"))
        ok_refs = f"atlas://{reader_id}/notes/ok.md and atlas://reader/notes/ok.md"
        write(self.root, "notes/open.md", page(f"Cites {ok_refs}", body=f"closedneedle cites {ok_refs}.\n"))
        paths.add("notes/open.md")

        def check(hits, *, snippets=True):
            self.assertEqual({h["path"] for h in hits}, paths)
            for hit in hits:
                if hit["path"] == "notes/open.md":
                    if "title" in hit:
                        self.assertEqual(hit["title"], f"Cites {ok_refs}")
                    if snippets:
                        self.assertIn("atlas://reader/notes/ok.md", hit["snippet"])
                        self.assertNotIn("[redacted]", hit["snippet"])
                    continue
                if "title" in hit:
                    self.assertEqual(hit["title"], "Cites [redacted] and [redacted]")
                if snippets:
                    self.assertIn("[redacted] and [redacted]", hit["snippet"])
                self.assertNotIn("secret.md", json.dumps(hit))

        def check_member(*args, **kwargs):
            answer = mesh_recall.store_search(*args, **kwargs)
            if answer.hits:
                check(answer.hits)
            return answer

        closed_reads = []
        real_lstat, real_stat, real_scandir, real_open = os.lstat, os.stat, os.scandir, Path.open

        def record(real):
            def call(path=".", *args, **kwargs):
                if isinstance(path, (str, os.PathLike)):
                    seen = Path(os.fsdecode(path))
                    if any(seen != root and seen.is_relative_to(root) for root in (excluded, unmounted)):
                        closed_reads.append(str(seen))
                return real(path, *args, **kwargs)
            return call

        with patch.object(Path, "open", record(real_open)), patch.object(os, "lstat", record(real_lstat)), \
                patch.object(os, "stat", record(real_stat)), patch.object(os, "scandir", record(real_scandir)), \
                patch.object(tgrep, "find_binary", return_value=fake_tgrep_dir(self.tmp) / "tgrep"):
            for options in ({"engine_override": "grep"}, {"engine_override": "bm25"}, {"profile": "atlas:scan"},
                            {"profile": "atlas:ranked-graph"}, {"profile": "atlas:tgrep"}):
                with self.subTest(scope="store", options=options):
                    result = search.search(self.root, "closedneedle", **options)
                    self.assertEqual(result.code, 0, result.payload)
                    check(result.payload["hits"])
            settings = mesh_recall.resolve_settings(self.root, "mesh")
            for engine in (None, "grep", "bm25"):
                with self.subTest(scope="mesh", engine=engine):
                    data, code = mesh_recall.federate(settings, "closedneedle", engine_override=engine, search=check_member)
                    self.assertEqual(code, 0, data)
                    check(data["hits"], snippets=False)
        # Mesh discovery probes the missing member's contract to report it unmounted.
        self.assertEqual([seen for seen in closed_reads if seen != str(unmounted / "SCHEMA.json")], [])

    def test_mesh_member_raw_paths_hidden_in_plain_text_on_every_backend_and_scope(self):
        reader_id = "example.org/test-owner/reader"
        excluded_id = "example.org/test-owner/excluded"
        reader = make_store(self.tmp, "reader", atlas_id=reader_id)
        write(reader, "notes/memberraw.md", page("Member raw", body="rawsentinel", type_="raw"))
        write(reader, "notes/memberok.md", page("Member ok", body="fine"))
        excluded = make_store(self.tmp, "excluded", atlas_id=excluded_id)
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
            {"id": reader_id, "path": reader.name},
            {"id": excluded_id, "path": excluded.name, "mesh_member": False},
        ]}))
        write(self.root, "notes/rough.md", page("Ordinary rough", body="ordinary"))
        write(self.root, "notes/hit.md", page(
            "Cites ../reader/notes/memberraw.md",
            body="meshneedle ../reader/notes/memberraw.md `reader/notes/memberraw.md` "
                 "\"./../reader/notes/memberraw.md\" ..%2Freader%2Fnotes%2Fmemberraw.md "
                 "../excluded/notes/secret.md\n",
        ))
        write(self.root, "notes/ok.md", page(
            "Cites ../reader/notes/memberok.md", body="meshneedle ../reader/notes/memberok.md and notes/rough.md\n",
        ))

        def check(payload):
            blob = json.dumps(payload)
            self.assertNotIn("memberraw", blob)
            self.assertNotIn("secret.md", blob)
            hits = {h["path"]: h for h in payload["hits"]}
            self.assertEqual(set(hits), {"notes/hit.md", "notes/ok.md"})
            self.assertTrue(any(key in hits["notes/hit.md"] for key in ("title", "snippet")))
            for key, raw_text, ordinary in (
                ("title", "Cites [redacted]", "Cites ../reader/notes/memberok.md"),
                ("snippet", "[redacted]", "../reader/notes/memberok.md and notes/rough.md"),
            ):
                if hits["notes/hit.md"].get(key):
                    self.assertIn(raw_text, hits["notes/hit.md"][key])
                if hits["notes/ok.md"].get(key):
                    self.assertIn(ordinary, hits["notes/ok.md"][key])

        driver = Mock(last_index=None)
        driver.detect.return_value.available = True
        driver.bm25_search.side_effect = lambda *a, **kw: [
            {"path": "notes/hit.md", "score": 2}, {"path": "notes/ok.md", "score": 1},
        ]
        excluded_reads = []
        real_lstat, real_stat, real_scandir = os.lstat, os.stat, os.scandir

        def record(real):
            def call(path=".", *args, **kwargs):
                if isinstance(path, (str, os.PathLike)):
                    seen = Path(os.fsdecode(path))
                    if seen != excluded and seen.is_relative_to(excluded):
                        excluded_reads.append(str(seen))
                return real(path, *args, **kwargs)
            return call

        fake_tgrep = fake_tgrep_dir(self.tmp) / "tgrep"
        with patch.object(search, "get_driver", return_value=driver), \
                patch("atlas_cli.core.driver_overlay.get_driver", return_value=driver), \
                patch.object(tgrep, "find_binary", return_value=fake_tgrep), \
                patch.object(os, "lstat", record(real_lstat)), patch.object(os, "stat", record(real_stat)), \
                patch.object(os, "scandir", record(real_scandir)):
            for archived in (False, True):
                for options in ({}, {"engine_override": "grep"}, {"engine_override": "bm25"},
                                {"engine_override": "nanograph"}, {"profile": "atlas:scan"},
                                {"profile": "atlas:ranked"}, {"profile": "atlas:ranked-graph"},
                                {"profile": "atlas:tgrep"}):
                    with self.subTest(scope="store", archived=archived, options=options):
                        result = search.search(self.root, "meshneedle", include_archived=archived, **options)
                        self.assertEqual(result.code, 0, result.payload)
                        check(result.payload)
            settings = mesh_recall.resolve_settings(self.root, "mesh")
            for archived in (False, True):
                for engine in (None, "grep", "bm25"):
                    with self.subTest(scope="mesh", archived=archived, engine=engine):
                        data, code = mesh_recall.federate(
                            settings, "meshneedle", engine_override=engine, include_archived=archived)
                        self.assertEqual(code, 0, data)
                        check(data)
                        raw_data, code = mesh_recall.federate(
                            settings, "rawsentinel", engine_override=engine, include_archived=archived)
                        self.assertEqual((code, raw_data["hits"]), (0, []))
        self.assertEqual(excluded_reads, [])
        for scope in ("store", "mesh"):
            for archived in ([], ["--include-archived"]):
                with self.subTest(cli=scope, archived=archived):
                    code, data = atlas_json("recall", "run", "meshneedle", "--root", str(self.root), "--scope", scope, *archived)
                    self.assertEqual(code, 0, data)
                    check(data)

    def test_space_containing_raw_paths_hidden_on_every_backend_and_scope(self):
        jdex = "10 Projects/10.11 Alpha"
        reader_id = "example.org/test-owner/reader"
        excluded_id = "example.org/test-owner/excluded"
        reader = make_store(self.tmp, "reader", atlas_id=reader_id)
        write(reader, f"{jdex}/memberraw.md", page("Member raw", body="rawsentinel", type_="raw"))
        write(reader, f"{jdex}/memberok.md", page("Member ok", body="fine"))
        excluded = make_store(self.tmp, "excluded", atlas_id=excluded_id)
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
            {"id": reader_id, "path": reader.name},
            {"id": excluded_id, "path": excluded.name, "mesh_member": False},
        ]}))
        write(self.root, f"{jdex}/evidence.md", page("Evidence", body="rawsentinel", type_="raw"))
        write(self.root, f"{jdex}/notes.md", page("Sibling notes", body="ordinary"))
        targets = {
            "raw-local": f"{jdex}/evidence.md",
            "raw-member": f"../reader/{jdex}/memberraw.md",
            "ok-local": f"{jdex}/notes.md",
            "ok-member": f"../reader/{jdex}/memberok.md",
        }
        forms = {
            "plain": "see {} now",
            "backticked": "see `{}` now",
            "link": "see [a]({}) now",
            "reference": "see [a][x]\n\n[x]: {}\n",
        }
        expected = {}
        for kind, target in targets.items():
            for form, text in forms.items():
                path = f"notes/{kind}-{form}.md"
                write(self.root, path, page(f"{kind} {form}", body=f"spacedneedle {text.format(target)}\n"))
                shown = target if kind.startswith("ok") else "[redacted]"
                expected[path] = text.format(shown).split("\n")[-2 if form == "reference" else 0]
        write(self.root, "notes/titled.md", page(
            f"Cites {targets['raw-local']} and {targets['raw-member']}", body="spacedneedle\n",
        ))
        write(self.root, "notes/excluded.md", page("Excluded", body=f"spacedneedle see ../excluded/{jdex}/secret.md now\n"))
        expected["notes/excluded.md"] = "see [redacted] now"

        def check(payload):
            blob = json.dumps(payload)
            for leaked in ("evidence.md", "memberraw", "secret.md"):
                self.assertNotIn(leaked, blob)
            hits = {h["path"]: h for h in payload["hits"]}
            self.assertEqual(set(hits), set(expected) | {"notes/titled.md"})
            if "title" in hits["notes/titled.md"]:  # tgrep hits carry no title
                self.assertEqual(hits["notes/titled.md"]["title"], "Cites [redacted] and [redacted]")
            for path, fragment in expected.items():
                snippet = hits[path].get("snippet") or ""
                if snippet and (not fragment.startswith("[x]:") or "[x]:" in snippet):  # tgrep: matched line only
                    self.assertIn(fragment, snippet)

        driver = Mock(last_index=None)
        driver.detect.return_value.available = True
        driver.bm25_search.side_effect = lambda *a, **kw: [
            {"path": path, "score": 1} for path in sorted(expected) + ["notes/titled.md"]
        ]
        excluded_reads = []
        real_lstat, real_stat, real_scandir = os.lstat, os.stat, os.scandir

        def record(real):
            def call(path=".", *args, **kwargs):
                if isinstance(path, (str, os.PathLike)):
                    seen = Path(os.fsdecode(path))
                    if seen != excluded and seen.is_relative_to(excluded):
                        excluded_reads.append(str(seen))
                return real(path, *args, **kwargs)
            return call

        limit = len(expected) + 1
        with patch.object(search, "get_driver", return_value=driver), \
                patch("atlas_cli.core.driver_overlay.get_driver", return_value=driver), \
                patch.object(tgrep, "find_binary", return_value=fake_tgrep_dir(self.tmp) / "tgrep"), \
                patch.object(os, "lstat", record(real_lstat)), patch.object(os, "stat", record(real_stat)), \
                patch.object(os, "scandir", record(real_scandir)):
            for archived in (False, True):
                for options in ({}, {"engine_override": "grep"}, {"engine_override": "bm25"},
                                {"engine_override": "nanograph"}, {"profile": "atlas:scan"},
                                {"profile": "atlas:ranked"}, {"profile": "atlas:ranked-graph"},
                                {"profile": "atlas:tgrep"}):
                    with self.subTest(scope="store", archived=archived, options=options):
                        result = search.search(self.root, "spacedneedle", include_archived=archived, limit=limit, **options)
                        self.assertEqual(result.code, 0, result.payload)
                        check(result.payload)
                        self.assertTrue(all(h.get("snippet") for h in result.payload["hits"]))
            settings = mesh_recall.resolve_settings(self.root, "mesh")
            for archived in (False, True):
                for engine in (None, "grep", "bm25"):
                    with self.subTest(scope="mesh", archived=archived, engine=engine):
                        data, code = mesh_recall.federate(
                            settings, "spacedneedle", engine_override=engine, include_archived=archived, limit=limit)
                        self.assertEqual(code, 0, data)
                        check(data)
                        raw_data, code = mesh_recall.federate(
                            settings, "rawsentinel", engine_override=engine, include_archived=archived)
                        self.assertEqual((code, raw_data["hits"]), (0, []))
        self.assertEqual(excluded_reads, [])
        for scope in ("store", "mesh"):
            for archived in ([], ["--include-archived"]):
                with self.subTest(cli=scope, archived=archived):
                    code, data = atlas_json("recall", "run", "spacedneedle", "--root", str(self.root),
                                            "--scope", scope, "--limit", str(limit), *archived)
                    self.assertEqual(code, 0, data)
                    check(data)

    def test_space_containing_spellings_are_redacted_whole_without_swallowing_prose(self):
        jdex = "10 Projects/10.11 Alpha"
        reader_id = "example.org/test-owner/reader"
        reader = make_store(self.tmp, "reader", atlas_id=reader_id)
        write(reader, f"{jdex}/memberraw.md", page("Member raw", type_="raw"))
        write(reader, f"{jdex}/memberok.md", page("Member ok"))
        excluded = make_store(self.tmp, "excluded", atlas_id="example.org/test-owner/excluded")
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
            {"id": reader_id, "path": reader.name},
            {"id": "example.org/test-owner/excluded", "path": excluded.name, "mesh_member": False},
        ]}))
        write(self.root, f"{jdex}/evidence.md", page("Evidence", type_="raw"))
        write(self.root, f"{jdex}/notes.md", page("Notes"))
        write(self.root, f"{jdex}/capture.raw.md", "raw")
        blob = write(self.root, f"{jdex}/payload.raw.blob", "raw")
        os.link(blob, self.root / jdex / "hard link.md")
        (self.root / jdex / "sym link.md").symlink_to("evidence.md")
        write(self.root, "my evidence.md", page("Root evidence", type_="raw"))
        gate = RecallGate(self.root, {"notes/hit.md", f"{jdex}/hit.md"}, set())
        redacted = {
            f'quoted "{jdex}/evidence.md".': 'quoted "[redacted]".',
            f"dot ./{jdex}/evidence.md": "dot [redacted]",
            f"rooted /{jdex}/evidence.md": "rooted [redacted]",
            "encoded 10%20Projects/10.11%20Alpha/evidence.md": "encoded [redacted]",
            f"page-relative ../{jdex}/evidence.md": "page-relative [redacted]",
            f"[angle](<{jdex}/evidence.md>)": "[angle](<[redacted]>)",
            "[encoded](10%20Projects/10.11%20Alpha/evidence.md)": "[encoded]([redacted])",
            f'[titled]({jdex}/evidence.md "Title")': '[titled]([redacted] "Title")',
            f"[a][x] [x]: {jdex}/evidence.md trailing": "[a][x] [x]: [redacted] trailing",
            f"envelope {jdex}/capture.raw.md": "envelope [redacted]",
            f"blob {jdex}/payload.raw.blob": "blob [redacted]",
            f"hard {jdex}/hard link.md and sym {jdex}/sym link.md": "hard [redacted] and sym [redacted]",
            "see my evidence.md now": "see [redacted] now",
            f"mesh-root reader/{jdex}/memberraw.md": "mesh-root [redacted]",
            f"uri atlas://reader/{jdex}/memberraw.md ok": "uri [redacted] ok",
            f"uri atlas://{reader_id}/{jdex}/memberraw.md ok": "uri [redacted] ok",
            f"../excluded/{jdex}/secret.md and notes.md": "[redacted] and notes.md",
        }
        write(self.root, "notes/working.md", page("Working notes"))
        write(self.root, "notes/working.md draft.md", page("Raw draft", type_="raw"))
        write(self.root, "notes/source.md", page("Raw source", type_="raw"))
        write(self.root, "notes/source.md notes.md", page("Public notes"))
        redacted["see notes/working.md draft.md now"] = "see [redacted] now"
        for text, want in redacted.items():
            with self.subTest(text=text):
                self.assertEqual(gate._redact_value("notes/hit.md", text), want)
                self.assertTrue(gate.unsafe("notes/hit.md", text))
        self.assertEqual(gate._redact_value(f"{jdex}/hit.md", "sibling [x](evidence.md)"), "sibling [x]([redacted])")
        kept = (
            f"ordinary {jdex}/notes.md and ../reader/{jdex}/memberok.md",
            f"[n]({jdex}/notes.md) and `reader/{jdex}/memberok.md`",
            f"uri atlas://reader/{jdex}/memberok.md ok",
            "see notes/source.md notes.md now",
            "the 10.11 board met in 10 Projects to review notes and evidence for evidence.md fans",
        )
        for text in kept:
            with self.subTest(text=text):
                self.assertEqual(gate._redact_value("notes/hit.md", text), text)

    def test_punctuated_raw_spellings_are_hidden_in_titles_and_snippets(self):
        reader_id = "example.org/test-owner/reader"
        reader = make_store(self.tmp, "reader", atlas_id=reader_id)
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
            {"id": reader_id, "path": reader.name},
        ]}))
        local_raw = "Client & Research/field(a),+.md"
        local_alias = "O'Brien Notes/record (b),+.md"
        member_raw = "O'Brien Notes/capture(3),+.md"
        member_alias = "Client & Research/alias(4),+.md"
        ordinary = "Client & Research/public.md"
        write(self.root, local_raw, page("Local raw", type_="raw"))
        write(reader, member_raw, page("Member raw", type_="raw"))
        (self.root / local_alias).parent.mkdir()
        os.link(write(self.root, "notes/local.raw.blob", "raw"), self.root / local_alias)
        (reader / member_alias).parent.mkdir()
        os.link(write(reader, "notes/member.raw.blob", "raw"), reader / member_alias)
        for root in (self.root, reader):
            write(root, ordinary, page("Ordinary sibling"))
            write(root, "Research/public.md", page("Raw suffix of the sibling path", type_="raw"))

        cases = (
            ("plain", local_raw, True, "see {} now"),
            ("parenthetical", local_raw, True, "see ({}) now"),
            ("backtick", local_alias, True, "see `{}` now"),
            ("inline", local_alias, True, "see [a]({}) now"),
            ("angle", f"../reader/{member_raw}", True, "see [a](<{}>) now"),
            ("mesh-plain", f"reader/{member_alias}", True, "see {} now"),
            ("mesh-backtick", f"../reader/{member_raw}", True, "see `{}` now"),
            ("mesh-uri", f"atlas://reader/{member_raw}", True, "see {} now"),
            ("encoded-uri", f"atlas://{reader_id}/{quote(member_alias)}", True, "see [a]({}) now"),
            ("ordinary", ordinary, False, "see {} now"),
            ("ordinary-link", ordinary, False, "see [a]({}) now"),
            ("ordinary-member", f"../reader/{ordinary}", False, "see `{}` now"),
            ("prose", "O'Brien & Research (drafts), + notes", False, "see {} now"),
        )
        expected = {}
        for name, target, hidden, form in cases:
            path = f"notes/punctuation-{name}.md"
            title = form.format(target)
            write(self.root, path, page(json.dumps(title), body=f"punctneedle {title}\n"))
            expected[path] = form.format("[redacted]" if hidden else target)

        def check(hits, *, snippets):
            self.assertEqual({hit["path"] for hit in hits}, set(expected))
            for hit in hits:
                want = expected[hit["path"]]
                if "title" in hit:
                    self.assertEqual(hit["title"], want)
                if snippets:
                    self.assertIn(want, hit["snippet"])

        def check_member(*args, **kwargs):
            answer = mesh_recall.store_search(*args, **kwargs)
            if answer.hits:
                check(answer.hits, snippets=True)
            return answer

        driver = Mock(last_index=None)
        driver.detect.return_value.available = True
        driver.bm25_search.side_effect = lambda *a, **kw: [{"path": path, "score": 1} for path in expected]
        with patch.object(search, "get_driver", return_value=driver), \
                patch("atlas_cli.core.driver_overlay.get_driver", return_value=driver), \
                patch.object(tgrep, "find_binary", return_value=fake_tgrep_dir(self.tmp) / "tgrep"):
            for options in ({"engine_override": "grep"}, {"engine_override": "bm25"},
                            {"engine_override": "nanograph"}, {"profile": "atlas:scan"},
                            {"profile": "atlas:ranked"}, {"profile": "atlas:ranked-graph"},
                            {"profile": "atlas:tgrep"}):
                with self.subTest(scope="store", options=options):
                    result = search.search(self.root, "punctneedle", limit=len(expected), **options)
                    self.assertEqual(result.code, 0, result.payload)
                    check(result.payload["hits"], snippets=True)
            settings = mesh_recall.resolve_settings(self.root, "mesh")
            for engine in (None, "grep", "bm25"):
                with self.subTest(scope="mesh", engine=engine):
                    data, code = mesh_recall.federate(
                        settings, "punctneedle", engine_override=engine, limit=len(expected), search=check_member,
                    )
                    self.assertEqual(code, 0, data)
                    check(data["hits"], snippets=False)

    def test_snippet_windows_never_cut_a_raw_spelling(self):
        raw = "10 Projects/10.11 Alpha Board Papers/evidence pack.md"
        write(self.root, raw, page("Evidence", body="rawsentinel", type_="raw"))
        pages = {}
        for pad in range(30, 160, 7):
            # The 120 (grep, bm25) and 160 (scan, fts5, filter, tgrep) windows fall inside ``raw`` for some pad.
            pages[f"notes/end-{pad}.md"] = f"windowneedle {'w' * pad} {raw} tail"
        pages["notes/start.md"] = f"Filed under {raw} windowneedle"
        for path, body in pages.items():
            write(self.root, path, page("Cut", body=body + "\n"))
        driver = Mock(last_index=None)
        driver.detect.return_value.available = True
        driver.bm25_search.side_effect = lambda *a, **kw: [{"path": path, "score": 1} for path in sorted(pages)]
        with patch.object(search, "get_driver", return_value=driver), \
                patch("atlas_cli.core.driver_overlay.get_driver", return_value=driver), \
                patch.object(tgrep, "find_binary", return_value=fake_tgrep_dir(self.tmp) / "tgrep"):
            for query, options in (("windowneedle", {"engine_override": "grep"}),
                                   ("windowneedle", {"engine_override": "bm25"}),
                                   ("windowneedle", {"profile": "atlas:scan"}),
                                   ("windowneedle", {"profile": "atlas:ranked"}),
                                   ("windowneedle", {"profile": "atlas:tgrep"}),
                                   ("path:notes", {"profile": "atlas:scan"})):
                with self.subTest(query=query, options=options):
                    result = search.search(self.root, query, limit=len(pages) + 5, **options)
                    self.assertEqual(result.code, 0, result.payload)
                    snippets = {h["path"]: h["snippet"] for h in result.payload["hits"] if h["path"] in pages}
                    self.assertEqual(set(snippets), set(pages))
                    for path, snippet in snippets.items():
                        self.assertNotIn("Papers", snippet, path)
                        self.assertNotIn("evid", snippet, path)
                    self.assertIn("[redacted] windowneedle", snippets["notes/start.md"])

    def test_directory_symlink_alias_paths_are_redacted_without_traversal(self):
        write(self.root, "evidence/secret.md", page("Secret", body="rawsentinel", type_="raw"))
        (self.root / "notes/linked").symlink_to(self.root / "evidence", target_is_directory=True)
        write(self.root, "notes/rough.md", page("Ordinary rough", body="ordinary"))
        write(self.root, "notes/hit.md", page(
            "Cites notes/linked/secret.md", body="dirneedle notes/linked/secret.md `./linked/secret.md` and notes/rough.md\n",
        ))
        gate = RecallGate(self.root, {"notes/hit.md"}, set())
        touched = []
        real_lstat, real_stat = os.lstat, os.stat

        def record(real):
            def call(path, *args, **kwargs):
                touched.append(os.fsdecode(path))
                return real(path, *args, **kwargs)
            return call

        with patch.object(os, "lstat", record(real_lstat)), patch.object(os, "stat", record(real_stat)):
            self.assertTrue(gate._raw_path_reference("notes/hit.md", "notes/linked/secret.md"))
        self.assertIn(str(self.root / "notes/linked"), touched)
        self.assertFalse([path for path in touched if Path(path).is_relative_to(self.root / "notes/linked/secret.md")])
        driver = Mock(last_index=None)
        driver.detect.return_value.available = True
        driver.bm25_search.side_effect = lambda *a, **kw: [{"path": "notes/hit.md", "score": 1}]
        with patch.object(search, "get_driver", return_value=driver), \
                patch("atlas_cli.core.driver_overlay.get_driver", return_value=driver), \
                patch.object(tgrep, "find_binary", return_value=fake_tgrep_dir(self.tmp) / "tgrep"):
            for archived in (False, True):
                for options in ({}, {"engine_override": "grep"}, {"engine_override": "bm25"},
                                {"engine_override": "nanograph"}, {"profile": "atlas:scan"},
                                {"profile": "atlas:ranked-graph"}, {"profile": "atlas:tgrep"}):
                    with self.subTest(archived=archived, options=options):
                        result = search.search(self.root, "dirneedle", include_archived=archived, **options)
                        self.assertEqual(result.code, 0, result.payload)
                        hit, = result.payload["hits"]
                        self.assertNotIn("secret.md", json.dumps(result.payload))
                        self.assertTrue(hit.get("title") or hit.get("snippet"))
                        if hit.get("title"):
                            self.assertEqual(hit["title"], "Cites [redacted]")
                        if hit.get("snippet"):
                            self.assertIn("[redacted]", hit["snippet"])
                            self.assertIn("notes/rough.md", hit["snippet"])

    def test_hard_link_aliases_of_template_payloads_are_never_recall_candidates(self):
        member_id = "example.org/test-owner/reader"
        member = make_store(self.tmp, "reader", atlas_id=member_id)
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
            {"id": member_id, "path": member.name},
        ]}))
        body = page("Payload alias", body="aliassentinel hidden evidence text\n")
        os.link(write(self.root, "templates/payload.raw.blob", body), self.root / "notes/local-leak.md")
        os.link(write(member, "templates/payload.raw.blob", body), self.root / "notes/member-leak.md")
        write(self.root, "notes/visible.md", page("Visible", body="aliassentinel ordinary text\n"))
        settings = mesh_recall.resolve_settings(self.root, "mesh")
        for archived in (False, True):
            for options in ({}, {"engine_override": "grep"}, {"engine_override": "bm25"},
                            {"profile": "atlas:scan"}, {"profile": "atlas:ranked"}):
                with self.subTest(scope="store", archived=archived, options=options):
                    result = search.search(self.root, "aliassentinel", include_archived=archived, **options)
                    self.assertEqual(result.code, 0, result.payload)
                    self.assertEqual([h["path"] for h in result.payload["hits"]], ["notes/visible.md"])
                    self.assertNotIn("hidden evidence", json.dumps(result.payload))
            for engine in (None, "grep", "bm25"):
                with self.subTest(scope="mesh", archived=archived, engine=engine):
                    data, code = mesh_recall.federate(
                        settings, "aliassentinel", engine_override=engine, include_archived=archived)
                    self.assertEqual(code, 0, data)
                    self.assertEqual(
                        [(h["atlas_id"], h["path"]) for h in data["hits"]],
                        [(self.schema["atlas_id"], "notes/visible.md")],
                    )
        for scope in ("store", "mesh"):
            code, data = atlas_json("recall", "run", "aliassentinel", "--root", str(self.root), "--scope", scope)
            self.assertEqual(code, 0, data)
            self.assertEqual([h["path"] for h in data["hits"]], ["notes/visible.md"])

    def test_failed_mesh_discovery_excludes_unverified_hard_links_from_store_recall(self):
        ordinary = write(self.root, "notes/ordinary.md", page("Ordinary", body="ordinaryneedle\n"))
        (self.root / "templates").mkdir(exist_ok=True)
        os.link(ordinary, self.root / "templates/ordinary.txt")
        result = search.search(self.root, "ordinaryneedle")
        self.assertEqual(result.code, 0, result.payload)
        self.assertEqual([h["path"] for h in result.payload["hits"]], ["notes/ordinary.md"])

        member_id = "example.org/test-owner/reader"
        member = make_store(self.tmp, "reader", atlas_id=member_id)
        listing = write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
            {"id": member_id, "path": member.name},
        ]}))
        payload = write(member, "templates/payload.raw.blob", page("Payload", body="aliasneedle hidden evidence\n"))
        alias = self.root / "notes/payload.md"
        os.link(payload, alias)
        write(self.root, "notes/visible.md", page("Visible", body="aliasneedle ordinary text cites notes/payload.md\n"))
        result = search.search(self.root, "aliasneedle")
        self.assertEqual(result.code, 0, result.payload)
        self.assertEqual([h["path"] for h in result.payload["hits"]], ["notes/visible.md"])

        listing.write_text("{", encoding="utf-8")
        original = Path.open

        def guarded(path, *args, **kwargs):
            self.assertNotIn(path, (payload, alias))
            return original(path, *args, **kwargs)

        with patch.object(Path, "open", guarded):
            for engine in ("grep", "bm25"):
                with self.subTest(engine=engine):
                    result = search.search(self.root, "aliasneedle", engine_override=engine)
                    self.assertEqual(result.code, 0, result.payload)
                    self.assertEqual([h["path"] for h in result.payload["hits"]], ["notes/visible.md"])
                    self.assertNotIn("notes/payload.md", json.dumps(result.payload))

    def test_incomplete_raw_inventory_excludes_unverified_hard_links(self):
        os.link(write(self.root, "templates/payload.raw.blob", page("Payload", body="gapneedle hidden evidence\n")),
                self.root / "notes/leak.md")
        os.link(write(self.root, "notes/linked.md", page("Linked", body="gapneedle linked text\n")),
                self.root / "notes/linked-copy.md")
        write(self.root, "notes/visible.md", page("Visible", body="gapneedle ordinary text\n"))
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
        ]}))
        real_walk, real_lstat = os.walk, os.lstat

        def hide_templates(top, *args, onerror=None, **kwargs):
            for folder, dirs, files in real_walk(top, *args, onerror=onerror, **kwargs):
                yield folder, dirs, files
                if "templates" in dirs:
                    dirs.remove("templates")
                    if onerror is not None:
                        onerror(PermissionError(13, "denied", os.path.join(folder, "templates")))

        def fail_blob_lstat(path, *args, **kwargs):
            if os.fsdecode(path).endswith(".raw.blob"):
                raise PermissionError(13, "denied", path)
            return real_lstat(path, *args, **kwargs)

        class FakeOs:
            def __init__(self, **overrides):
                self.__dict__.update(overrides)

            def __getattr__(self, name):
                return getattr(os, name)

        def recalled():
            result = search.search(self.root, "gapneedle", engine_override="grep")
            self.assertEqual(result.code, 0, result.payload)
            self.assertNotIn("hidden evidence", json.dumps(result.payload))
            return sorted(h["path"] for h in result.payload["hits"])

        self.assertEqual(recalled(), ["notes/linked-copy.md", "notes/linked.md", "notes/visible.md"])
        for name, fake in (("walk", FakeOs(walk=hide_templates)), ("lstat", FakeOs(lstat=fail_blob_lstat))):
            with self.subTest(failure=name), patch.object(xref, "os", fake):
                self.assertIsNone(xref._raw_inodes([self.root], include_typed=True))
                self.assertEqual(recalled(), ["notes/visible.md"])
                settings = mesh_recall.resolve_settings(self.root, "mesh")
                data, code = mesh_recall.federate(settings, "gapneedle", engine_override="grep")
                self.assertEqual(code, 0, data)
                self.assertEqual([h["path"] for h in data["hits"]], ["notes/visible.md"])
                optimisable = {p.relative_to(self.root).as_posix() for p in _all_md(self.root, "2.0")}
                self.assertIn("notes/visible.md", optimisable)
                self.assertFalse({"notes/leak.md", "notes/linked.md", "notes/linked-copy.md"} & optimisable)

    def test_receipt_hard_links_are_excluded_before_page_reads(self):
        member_id = "example.org/test-owner/reader"
        member = make_store(self.tmp, "reader", atlas_id=member_id)
        write(self.tmp, "atlas-mesh.json", json.dumps({"version": 1, "stores": [
            {"id": self.schema["atlas_id"], "path": self.root.name},
            {"id": member_id, "path": member.name},
        ]}))
        evidence = set()
        aliases = []
        for store in (self.root, member):
            receipt = write(store, ".atlas/receipts/2026/01JFR2V3K0A1B2C3D4E5F6G7H8.receipt.json",
                            json.dumps({"note": "receiptneedle atlas://example.org/test-owner/unmounted/notes/test.md"}))
            alias = self.root / f"notes/{store.name}-receipt.md"
            os.link(receipt, alias)
            aliases.append(alias)
            evidence.update((receipt, alias))
        visible = write(self.root, "notes/visible.md", page("Visible", body="receiptneedle ordinary text\n"))
        original = Path.open

        def open_page(path, *args, **kwargs):
            self.assertNotIn(path, evidence)
            return original(path, *args, **kwargs)

        settings = mesh_recall.resolve_settings(self.root, "mesh")
        with patch.object(Path, "open", open_page):
            for alias in aliases:
                self.assertTrue(raw_alias(self.root, alias))
            self.assertEqual(xref.refs_in(self.root, self.schema["atlas_id"]), [])
            self.assertEqual(validate._unknown_atlas_uri_warnings(self.root), [])
            optimisable = _all_md(self.root, "2.0")
            self.assertIn(visible, optimisable)
            self.assertTrue(evidence.isdisjoint(optimisable))
            for engine in (None, "grep", "bm25"):
                with self.subTest(engine=engine):
                    result = search.search(self.root, "receiptneedle", engine_override=engine)
                    self.assertEqual(result.code, 0, result.payload)
                    self.assertEqual([h["path"] for h in result.payload["hits"]], ["notes/visible.md"])
                    data, code = mesh_recall.federate(settings, "receiptneedle", engine_override=engine)
                    self.assertEqual(code, 0, data)
                    self.assertEqual([h["path"] for h in data["hits"]], ["notes/visible.md"])

    def test_tgrep_retry_recovers_after_a_query_killed_with_its_corpus(self):
        import signal

        alpha = [p for p in projection.project_store(self.root, self.schema)["pages"] if p.path == "notes/alpha.md"]
        dest = tgrep.index_dir(self.root)
        work = dest.with_name(f".{dest.name}-query")

        def killed(binary, args, *, cwd, timeout):
            os.kill(os.getpid(), signal.SIGKILL)

        pid = os.fork()
        if pid == 0:
            try:
                tgrep.search(self.root, alpha, "alpha", 10, "fixture", binary=Path("tgrep"), runner=killed)
            finally:
                os._exit(1)
        self.assertEqual(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), -signal.SIGKILL)
        self.assertTrue((work / "pages/notes/alpha.md").is_file())
        self.assertTrue((work / ".lock").is_file())
        calls = []

        def run(binary, args, *, cwd, timeout):
            calls.append(args[0])
            self.assertEqual([p.relative_to(cwd).as_posix() for p in cwd.rglob("*.md")], ["notes/alpha.md"])
            return subprocess.CompletedProcess(args, 0, "", "")

        tgrep.search(self.root, alpha, "alpha", 10, "fixture", binary=Path("tgrep"), runner=run)
        self.assertEqual(calls[-1], "search")
        self.assertFalse(work.exists())
        outside = write(self.tmp, "outside/keep.md", "kept")
        work.mkdir()
        (work / "pages").symlink_to(outside.parent, target_is_directory=True)
        tgrep.search(self.root, alpha, "alpha", 10, "fixture", binary=Path("tgrep"), runner=run)
        self.assertEqual(outside.read_text(), "kept")
        self.assertFalse(work.exists())

    def test_policy_binding_recomputes_manifest_without_writing_on_recall_or_dry_run(self):
        root = self.root
        source = write(self.tmp, "fleet.json", json.dumps(policy_doc([entry("unmanaged")])))
        args = ["--root", str(root), "--fleet-policy", str(source)]
        self.assertEqual(atlas_json("compile", *args, "--dry-run")[0], 0)
        self.assertFalse(eligibility.manifest_path(root).exists())
        self.assertFalse((self.tmp / ".atlas/policy").exists())
        code, compiled = atlas_json("compile", *args, "--type", "memory", "--now", "2026-12-20T00:00:00Z")
        self.assertEqual(code, 0, compiled)
        manifest = eligibility.read(root)
        self.assertTrue(manifest["policy_digest"])
        self.assertEqual(manifest["policy_digest"], compiled["policy"]["digest"])
        for edit, expected in (("", "manifest"), ("\n", "computed"), ("offline", "computed")):
            if edit == "offline":
                source.unlink()
            else:
                source.write_text(source.read_text() + edit)
            code, data = atlas_json("recall", "run", "alpha", *args, "--engine", "grep")
            self.assertEqual(code, 0, data)
            self.assertEqual(data["eligibility"]["source"], expected)
            self.assertTrue(data["hits"])
        self.assertFalse((self.tmp / ".atlas/policy").exists())
        self.assertEqual(eligibility.read(root), manifest)

    def test_schema_cue_with_spaces_and_optional_title(self):
        write(self.root, "notes/10.11 Schema.md", page("Domain", type_="schema"))
        write(self.root, "notes/index.md", '[Schema](<10.11 Schema.md> "Title")\n')
        findings = validate._schema_folder_findings(self.root, self.schema, "staging")
        self.assertNotIn("schema_missing_from_index", [f["id"] for f in findings])

    def test_required_manifest_publication_failure_is_not_success(self):
        blocker = write(self.tmp, "blocked", "")
        code, result = atlas_json("compile", "--root", str(self.root), env={"ATLAS_INDEX_ROOT": str(blocker)})
        self.assertEqual(code, 2, result)
        self.assertIn("recall_index", [finding["id"] for finding in result["critical"]])
        self.assertIsNone(result["eligibility"])


class LegacyFrontmatterRecall(TmpCase):
    """SCHEMA 1.x keeps legacy field parsing; YAML spellings still cannot disguise raw."""

    DISGUISED = {
        "notes/quoted.md": '---\ntitle: Retry: policy\ntype: "raw"  # evidence\n---\n\nretrysentinel\n',
        "notes/folded.md": "---\ntitle: Retry: policy\ntype: >-\n  raw\n---\n\nretrysentinel\n",
        "notes/explicit.md": "---\ntitle: Retry: policy\n? type\n: raw\n---\n\nretrysentinel\n",
        "notes/duplicate.md": "---\ntype: memory\ntype: raw\n---\n\nretrysentinel\n",
        "notes/legacy.md": "---\ntype:raw\ntitle: Retry: policy\n---\n\nretrysentinel\n",
        "notes/indented.md": "---\n  title: Retry: policy\n  type: raw\n---\n\nretrysentinel\n",
        "notes/after-marker.md": '---\ntitle: Retry: policy\n... # end\n  type: "raw" # evidence\n---\n\nretrysentinel\n',
    }

    def setUp(self):
        super().setUp()
        self.root = make_store(self.tmp)
        self.schema = contract(self.root)
        self.assertEqual(self.schema["schema_version"], "1.0")
        self.retry = write(self.root, "notes/retry.md", page("Retry: policy", body="Retrysentinel documents the synthetic retry policy for deterministic recall tests.\n"))
        for rel, text in self.DISGUISED.items():
            write(self.root, rel, text)

    def test_colon_value_is_recalled_by_every_backend(self):
        self._assert_retry_recall()

    def test_v1_document_end_preserves_recall_and_raw_classification(self):
        self.retry.write_text("---\ntitle: Retry: policy\n...\n---\n\nretrysentinel\n", encoding="utf-8")
        self.assertEqual(read_header(self.retry), {"title": "Retry: policy"})
        self._assert_retry_recall()

    def _assert_retry_recall(self):
        root = self.root
        manifest = eligibility.compute(root, self.schema)
        self.assertIn("notes/retry.md", manifest["default"])
        self.assertTrue(set(self.DISGUISED).isdisjoint(manifest["default"] + manifest["historical_extra"]))
        self.assertEqual(manifest["excluded_counts"]["raw"], len(self.DISGUISED))
        for engine in ("grep", "bm25"):
            result = search.search(root, "retrysentinel", engine_override=engine)
            self.assertEqual(result.code, 0, result.payload)
            self.assertEqual([h["path"] for h in result.payload["hits"]], ["notes/retry.md"])
        driver = Mock(last_index=None)
        driver.detect.return_value.available = True
        driver.bm25_search.return_value = [{"path": "notes/retry.md", "score": 1}]
        with patch.object(search, "get_driver", return_value=driver), \
                patch("atlas_cli.core.driver_overlay.get_driver", return_value=driver):
            result = search.search(root, "retrysentinel", engine_override="nanograph")
        self.assertEqual(result.code, 0, result.payload)
        self.assertEqual(result.payload["engine_used"], "nanograph")
        self.assertEqual([h["path"] for h in result.payload["hits"]], ["notes/retry.md"])
        source = driver.bm25_search.call_args.kwargs["source"]
        titles = {p.path: p.meta.get("title") for p in source["pages"]}
        self.assertEqual(titles.get("notes/retry.md"), "Retry: policy")
        self.assertTrue(set(self.DISGUISED).isdisjoint(titles))
        code, data = atlas_json("recall", "run", "retrysentinel", "--root", str(root), "--engine", "grep")
        self.assertEqual(code, 0, data)
        self.assertEqual([h["path"] for h in data["hits"]], ["notes/retry.md"])

    def test_v1_header_read_stays_bounded(self):
        typed = self.root / "notes/quoted.md"
        header = typed.read_bytes().split(b"\n---\n", 1)[0] + b"\n---\n"
        reads = []
        original = Path.open

        def tracked(path, *args, **kwargs):
            stream = original(path, *args, **kwargs)
            if path in (typed, self.retry):
                self.assertEqual((args[0], kwargs.get("buffering")), ("rb", 0))
                close = stream.close

                def record():
                    if not stream.closed:
                        reads.append((path, stream.tell()))
                    close()
                stream.close = record
            return stream

        with patch.object(Path, "open", tracked):
            eligibility.compute(self.root, self.schema)
        self.assertEqual(sorted(reads), sorted([(typed, len(header)), (self.retry, self.retry.read_bytes().index(b"\n---\n") + 5)]))

    def test_unreadable_classifying_field_fails_closed(self):
        write(self.root, "notes/alias.md", "---\nlabel: &kind raw\ntype: *kind\ntitle: Retry: policy\n---\n\nretrysentinel\n")
        result = search.search(self.root, "retrysentinel", engine_override="grep")
        self.assertEqual(result.code, 2, result.payload)
        self.assertEqual(result.payload["code"], "eligibility_unavailable")

    def test_v1_header_reads_legacy_values_and_conservative_classification(self):
        cases = {
            "---\ntype:memory\ntitle: Retry: policy\n---\n": {"type": "memory", "title": "Retry: policy"},
            "---\ntitle: Retry: policy\nsensitivity: 'restricted' # mesh\n---\n": {"title": "Retry: policy", "sensitivity": "restricted"},
            "---\n  title: Retry: policy\n  sensitivity: restricted\n---\n": {"sensitivity": "restricted"},
            "---\ntitle: Retry: policy\rsensitivity: \"restricted\" # mesh\n---\n": {"title": "Retry: policy", "sensitivity": "restricted"},
            "---\ntype: memory\nstatus: superseded # replaced by notes/alpha.md\n---\n": {"type": "memory", "status": "superseded"},
        }
        target = self.root / "notes/case.md"
        for text, expected in cases.items():
            with self.subTest(text=text):
                target.write_text(text + "\nbody\n", encoding="utf-8", newline="")
                self.assertEqual({k: v for k, v in read_header(target).items() if k in expected}, expected)
        deep = "nested: " + "[" * 700 + "]" * 700
        with self.assertRaisesRegex(FrontmatterError, "nesting"):
            split_fm_v2(f"---\n{deep}\n---\n")
        target.write_text(f"---\ntitle: Retry: policy\n{deep}\n---\n", encoding="utf-8")
        self.assertEqual(read_header(target)["title"], "Retry: policy")
        target.write_text("---\n{\nanchor: &sample hello,\ntype: raw,\ncopy: *sample\n}\n---\n", encoding="utf-8")
        with self.assertRaises(FrontmatterError):
            read_header(target)

    def test_disguised_restricted_v1_page_is_withheld_from_every_mesh_engine(self):
        write(self.root, "notes/secret.md", page("Retry: policy", "sensitivity: restricted # mesh\n", body="Meshsentinel lives only in a restricted synthetic page for this test.\n"))
        driver = Mock(last_index=None)
        driver.detect.return_value.available = True
        driver.bm25_search.return_value = [{"path": "notes/secret.md", "score": 1}]
        with patch.object(search, "get_driver", return_value=driver), \
                patch("atlas_cli.core.driver_overlay.get_driver", return_value=driver):
            for engine in ("grep", "bm25", "nanograph"):
                with self.subTest(engine=engine):
                    withheld = search.search(self.root, "meshsentinel", engine_override=engine, withhold=mesh_scope.is_restricted)
                    self.assertEqual((withheld.code, withheld.payload["hits"]), (0, []), withheld.payload)
                    store = search.search(self.root, "meshsentinel", engine_override=engine)
                    self.assertEqual([h["path"] for h in store.payload["hits"]], ["notes/secret.md"], store.payload)


if __name__ == "__main__":
    unittest.main()

"""WS1 recall: assert access boundaries, not just the final hit list."""

import io
import json
import os
import subprocess
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from atlas_cli.commands import search, validate
from atlas_cli.core import eligibility, projection, recall_index
from atlas_cli.core.drivers import tgrep
from test_jdex_capability import entry, policy_doc
from v015_testlib import TmpCase, atlas_json, contract, make_store, page, write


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
            run.assert_not_called()
            search._grep_search(root, "rawsentinel", "staging", 10, False, gate=lambda p: p == "notes/allowed.md")
            argv = run.call_args.args[0]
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


if __name__ == "__main__":
    unittest.main()

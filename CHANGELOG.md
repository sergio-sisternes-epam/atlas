# Changelog

## Unreleased (targets 0.15.0)

### Added

- Optional `relates_to[].ref` is a per-edge git rev. Absent `ref` is still tip. Present `ref` is not compiled and does not fail when the path is gone from HEAD. Relation `ref` is not mount `ref`.
- `atlas ref show` prints a store path at a git rev. `atlas ref prune` drops named failed-path pages from tip, retargets inbound tip links to one summary, and keeps history on that summary's `ref` edges.
- Runtime modules **history**, **version-hint**, and **prune**. Recall, remember, and terminate hand off to those cards. Claim A grain stays deferred.

### Fixed

- Compile, migration, and prune treat a present `ref` key as history, including an empty or non-string value. That edge does not satisfy a live kind, gist, frame, or schema contract, and it does not suppress a required live gist link.
- `atlas ref prune` keeps extra scalar fields on a flow-style `relates_to` item, such as `confidence: 1`, and still retargets the path. A missing atomic-rename symbol is a refusal, not a traceback. The prune exclude write finishes the whole line or fails.
- Compile resolves a markdown link that starts with `/` against the store, not the host filesystem. A relative link that leaves the store is broken even when that file exists outside it. A protocol-relative `//` link is not an internal store link.
- SCHEMA 2.0 YAML load treats a nesting recursion failure as a frontmatter error. A value deeper than the nesting limit does not escape as `RecursionError`.
- `atlas ref show` and `atlas ref prune` treat `.atlas` as an Atlas-managed path. They do not walk, read, rewrite, or delete project index and mount pages.
- Optimise treats a quoted `path` key as the relation path. A live edge is retargeted on a move. A ref-bearing item keeps its path.
- `atlas ref prune` treats a quoted `relates_to` key as the same list, and leaves an indented `- path:` bullet inside a block scalar untouched. A history scan uses that same item indentation, so prose is not a second edge.
- Optimise treats a quoted `relates_to` key as that list. A ref-bearing item under it stays history and is not rewritten when a live page moves.
- Optimise treats `relates_to:` with a trailing YAML comment as that list, so a ref-bearing item under it stays history. Removing a dead schema member drops the live item and leaves a history item with the same path.
- `atlas ref prune` leaves a protocol-relative markdown link (`//host/path`) unchanged. It is not a store-root path.
- `atlas ref show` and `atlas ref prune` refuse the fixed `staging/` directory even when `staging_dir` is a different name.
- `atlas ref prune` claims a drop with a no-replace rename. A destination that already exists aborts the drop and is not overwritten.
- `atlas ref prune` rechecks that the resolved rev is still an ancestor of HEAD after the mutation lock is held, before rewriting or dropping pages. A tip that moved to an unrelated commit is refused even when the drop bytes match.
- `atlas ref show` and `atlas ref prune` refuse a path that was under `staging` or the `staging_dir` recorded on the selected commit, even when the worktree schema has renamed that directory. A commit that cannot prove its staging name is refused. A `staging_dir` that is not a single directory name, such as a list, is not coerced into one.
- Projection version is 3, so a generation built before ref-bearing edges were omitted from projection is no longer current.
- `atlas ref prune` adds `.atlas-ref-prune.lock` to the repository `info/exclude` before creating it, so the lock is not an untracked file a store can commit. A symlinked `info` directory, a symlinked or unwritable `info/exclude`, or a platform without `O_NOFOLLOW` is refused, and the lock is not created unless that exclusion is installed.
- `atlas ref prune` treats a present `ref` key as history, including an empty or non-string value. It does not rewrite that path or remove the key.
- `atlas ref prune` refuses a summary that was under `staging` or the selected commit's `staging_dir`, even when the worktree schema has since renamed that directory.
- Optimise treats a present `ref` key as history, including an empty or non-string value. A malformed ref is not a live coverage, cluster, or dead-member edge.
- `atlas graph` documents that ref-bearing edges are omitted from tip projection. An omitted history edge is not missing data.
- `atlas ref prune` accepts `--ref` only when the resolved commit is an ancestor of HEAD, including HEAD itself, and the worktree bytes match that blob and the HEAD blob. A later or unrelated commit, or a dirty worktree that only matches the older rev, is not the pre-prune snapshot.
- Memory-layer gist and frame checks ignore `relates_to` items that carry `ref`. A history edge does not satisfy a tip parent or frame-member contract.
- A prune rewrite that cannot delete its displaced temp exchanges the original page back before failing. If that undo fails, the completed exchange is still rolled back with the rest of the prune.
- After an atomic rewrite or drop rename, prune rechecks the destination name and bytes. A page whose bytes changed, including one that reused the installed inode number, is not reported as a successful retarget. That destination is left in place, and the displaced page is kept for recovery.
- A drop rename that moves a different inode keeps the checked page bytes and mode in a recovery file, then puts the other file back. The checked page is not closed away as the only remaining copy.
- A restore link whose destination is replaced before the identity check keeps the checked temp instead of unlinking the last copy.
- Optimise ignores `relates_to` items that carry `ref` when deciding gist coverage, gist parents, schema members, and cluster joins. A history edge does not suppress `uncovered-gist`.
- `atlas ref prune` rechecks the tip with a dry-run compile after deletion. Any remaining critical finding rolls back only the pages prune wrote or deleted. A concurrent edit on another page is left in place.
- `atlas ref prune` keeps one lock file for the mutation window and does not replace that inode between runs. It opens that lock without following a symlink.
- A failed prune keeps rolling back every page it wrote or deleted. A page that cannot be restored is left for recovery, and the command reports that aggregate failure.
- Optimise referrer discovery and rewriting leave ref-bearing `relates_to` items unchanged. A history edge still names the pre-move path.
- `atlas ref prune` treats a markdown link that starts with `/` as store-root relative. It does not consult that path on the filesystem root, so an inbound `/dead.md` link is retargeted before the page is deleted.
- A quoted SCHEMA 2.0 `ref` key is still a history edge. Prune and optimise leave that item's path unchanged.
- Optimise and prune treat history as a parsed top-level `relates_to` `ref`. Nested prose or a nested mapping that contains `ref:` does not freeze a live path.
- Optimise and prune rewrite only a relation item's top-level `path`. A `path:` line inside a block scalar is prose. An item that cannot be parsed is left unchanged.
- `atlas ref prune` rolls back when the post-mutation compile gains a blocking warning. A warning already present, and the non-blocking unmounted-atlas warning, do not by themselves undo the prune. Critical findings still fail the gate.
- `atlas ref show` and `atlas ref prune` load without `fcntl`, so other commands still start where file locking is unavailable. Prune refuses there instead of failing at import.
- `atlas ref prune` keeps the parent directory locked through a drop deletion and refuses the drop if that name reappears before the old page is deleted.
- `atlas ref prune` includes the summary in `rewritten` when appending history edges changes that page.
- `atlas ref show` and `atlas ref prune` require an Atlas store root and refuse a managed directory used as `--root`, including a custom `staging_dir`.
- `atlas ref prune` refuses a `.atlas-ref-prune.lock` that is already tracked. An exclude line does not make a tracked lock untracked.
- Prune refuses a platform without `O_DIRECTORY` or `O_NOFOLLOW` before opening a page, instead of raising `AttributeError`.
- A successful prune fsyncs each parent directory after an exchange, drop, or rollback, and does not report success when that fsync fails.
- A store-relative path may begin with `-`. Compile and prune still reject an absolute path, a `NUL`, and a path that leaves the store.
- `atlas ref prune` installs its exclude line in a linked worktree, where `info/exclude` lives in the common git dir.
- Optimise and prune retarget a live `relates_to` item whose list marker is on its own line.
- `atlas ref prune` opens its lock and `info/exclude` without blocking. A FIFO at either name is refused instead of hanging the command.

## 0.14.2 - 2026-12-14

- Restored okf as a marketplace dependency (`okf@atlas`), matching 0.13.1.
  Version 0.14.0 pinned okf by commit; 0.14.2 restores the marketplace form.
  No other behaviour change.

## 0.14.1 - 2026-12-03

- Fixed: test fixture uses a non-key-shaped placeholder

## 0.14.0 - 2026-12-02

- Navigation lines are no longer evidence for gist descriptions, and combined
  gist/schema apply operations roll back any partial filesystem changes.
- Fixed wrapped gist claims: compile and optimise now match exactly after
  whitespace and common Markdown markup normalisation; optimise extracts
  whole first sentences, verifies quoted scalars with the store reader, and
  splits fill clusters larger than five into recorded singletons.
- Fixed structure cue checks for wrapped list items, fenced examples, and HTML comments.
- Added SGM (Schema, Gist, Memory) index-cue guidance and memory-page recall
  receipt rules. Optimise writes schema cues at the top of folder indexes.
  New stores default `compile.structure.mode` to `off`; opt-in `warn` or
  `error` checks copied memory prose in existing schema cues without changing
  the memory rung or existing findings.
- Clarified SGM recall receipts: schema/gist stops remain valid when the opened
  page states the fact; the memory-page receipt applies when the fact is not on
  that page. An opened memory page counts as a hit regardless of stop label.
- Fixed: `atlas index show/status` in mesh mode without `--store` no longer
  invent a store. Run from a consuming project's root (or a subdirectory)
  that has an `atlas-mesh.json` but is not itself a store, `show` reported a
  made-up `local/<dir>-<hash>` store with `ok: true` next to a
  missing-schema error. Now `show` exits 2 with `code: store_required`,
  the known ids (`known_ids` in `--json`) and a hint for `--store` or
  `atlas index status`; a mesh with exactly one store row selects that row
  (`selected: only_mesh_row`). `status` lists every mesh row and the
  project default from the project root, a subdirectory or inside a
  mounted store (marking that store with `current_store`). `build` without
  `--store`/`--all` follows `show`, with a hint for `--store`/`--all`. A
  plain directory with no mesh exits 2 with `code: not_a_store` and the
  `atlas mount` hint. `--root` inside a mounted store now selects that
  store; a `--root` that does not exist or is a file exits 2 with
  `code: root_not_found` before any store matching (for every `atlas index`
  verb and `atlas recall index build`), so a typo such as
  `<mounted-store>/missing` can no longer select, or let `set`/`unset`
  rewrite, the mounted store's mesh row. `ok` is `false` whenever an `error` is reported (exit 1 for a
  store whose contract cannot be read). At the root cause, index location
  resolution refuses to derive any atlas id for a directory that is neither
  a mesh row nor a store, so `atlas recall status` on such a directory no
  longer shows a synthetic index path either; real standalone stores keep
  their origin or `local/` id.
- Contributor-only mesh benchmark kit (nothing shipped): `fixtures/mesh` is a
  synthetic three-store mesh (plus an excluded and an unmounted row, a
  restricted page and one unresolved cross-store link per reason) and
  `contributor/mesh-bench/` scores best single store, plain RRF, tiered RRF
  (k = 10, 60, 100), raw BM25 score merge and a scratch single FTS5 index on
  41 labelled queries (Recall@10, MRR), reports federated latency at 2, 5 and
  10 members and unresolved links by reason, and specifies the multi-Atlas
  answer benchmark with its pre-registered M17 criteria (`MAC-HARNESS.md`).
- Federated recall: `atlas recall run "<q>" --scope mesh [--rrf-k N]` searches
  every included member of the project's `atlas-mesh.json` in process, each
  with its own engine, profile, exclusions and per-store index (no shared
  text index is built). `sensitivity: restricted` pages are removed from each
  member's eligible set before ranking, so neither hits nor `members[].hits`
  counts reveal them; excluded and `invalid` members (a row outside the
  project or with an invalid atlas id) are never read and are reported with
  their `reason`, and unmounted ones are reported, never mounted. Each member
  is searched through its own mesh index location (project and row id), so a
  subpath row uses `.atlas/indexes/<type>/<row id>/`, and its own mesh row,
  so a `subpath` or pathless row honours its row and project `recall.engine`. Hits are fused by tier (all-words before any-word
  retry), then reciprocal rank fusion `sum(1/(k + rank))`, then mesh row
  order and path, and carry `atlas_id`, `uri` (a node id whose path is
  percent-encoded as in mesh core, so a path with `#` round-trips), `tier`, `rrf_score` and
  `engine_used`. Precedence: `--scope` > `recall.scope` > `store`, and
  `--rrf-k` > `recall.rrf_k` > 60, with the sources reported. A failing member
  is reported as `error` with `complete: false` and exit 1; `--limit 0`
  returns every hit from every member, whatever its engine. `--profile` or
  `--allow-partial` with mesh scope, a negative `--limit` with mesh scope,
  `--rrf-k` in store scope, a bad k or no mesh exits 2. A listed excluded,
  invalid-id, subpath or pathless root is still discovered, without reading
  that store, so `recall.scope: mesh` federates and reports the member
  excluded or invalid (`invalid_atlas_id`) instead of falling back to store
  recall. Explicit `--scope store` still searches
  that store alone: exclusion applies only in mesh scope, and the flag
  overrides the project setting. Mesh scope never follows a symlink: ripgrep is not passed `--follow` or `-L` and is not given a symlink path, and page walks (grep, FTS5, nanograph and the mesh view) skip symlinked files and directories. A member whose root, or any in-project component of that root, is a symlink is `invalid` with reason `symlinked_root` and is not read. Schema and overlay loading honours the same rule, decided with `lstat` before any open or following `stat`: a symlinked `schema.d` or overlay file is skipped with a warning and is not opened; a symlinked `SCHEMA.json` makes the member `invalid` / `symlinked_root`; a symlinked `CONTRACT.json`, index pointer, index database, nanograph or tgrep index file or page (`log.md` included) is skipped with a warning. A `path:` filter that crosses a symlink is not followed and yields no hits for that member. `atlas-mesh.json` is project-level, read once at discovery and not re-read for a pinned member; a symlink listing is not followed and discovery fails closed. Frontmatter does not open includes. `staging/` and `templates/` stay pruned by name. Store scope output is unchanged byte for byte.
- Mesh core (library only, no new command yet): `core/mesh_scope.py` finds
  the mesh for a project or a listed store, lists its members in file order
  as `ok`, `unmounted`, `excluded` or `invalid` (an excluded store is never
  read, and nothing is mounted, fetched or run through git). A row whose
  `path` or `subpath` is absolute or has a `..` segment is `invalid` with
  reason `outside_project`. A row whose root stays inside the project but is
  a symlink, or has a symlink component inside the project, is `invalid`
  with reason `symlinked_root` (decided with `lstat`, without resolving the
  link or reading its target). A row id that is not a filesystem-safe
  index path (the same rule as the per-store index directory) is `invalid`
  with reason `invalid_atlas_id`: an empty host such as `/acme/repo`, a
  host with a port such as `git.example.com:8443/acme/repo`, or an IPv6
  literal such as `[::1]/acme/repo`. `atlas-mesh.json` validation is
  unchanged and still accepts those ids. A row whose
  lexical root equals or contains another row's lexical root is `invalid`
  with reason `overlapping_root` when its own walks reach that root; the
  contained row keeps its status. Nothing under an
  overlapping root is read, and links into it stay unresolved as
  `outside_mesh`. A root below a directory every walk skips (`.atlas`,
  `.atlas-index`, `templates`, `mesh`, `schema.d` or `.git`, but not
  `staging`), outside the index directories read by name, does not count on
  the lexical relative path, so a store at the project root
  stays `ok` beside stores under `.atlas/<host>/<org>/<repo>/`; the grep walk
  now prunes those directories instead of listing them. The module names pages
  `atlas://<atlas-id>/<path>` (with `%`, `#`, `?`, whitespace and
  non-printable characters percent-encoded, so every page round-trips), withholds `sensitivity: restricted` pages and
  builds an in-memory, structure-only view of nodes and edges. Its strict
  cross-store resolver classifies every `relates_to` target exactly once as
  a local edge, a canonical `atlas://` link or a mesh-relative path (with a
  `noncanonical_cross_store_link` warning and a canonical suggestion), or
  leaves it unresolved with one reason: `unmounted`, `excluded_member`,
  `missing_page`, `withheld`, `outside_mesh` or `noncanonical_atlas_uri`. A
  link is canonical when its first segment is a host: it has a dot, a
  `:port` or an IP literal, is `localhost`, or is the host of a mesh row id,
  so every atlas id `atlas-mesh.json` accepts round-trips. Any other short
  form such as `atlas://<repo>/<path>` is never resolved as an alias;
  it is suggested in canonical form only when exactly one member's repo name
  matches. `atlas-mesh.json` accepts new keys: top-level `recall.scope`
  (`store`|`mesh`) and `recall.rrf_k` (integer 1-1000), a top-level `graph`
  block with `scope` (`store`|`mesh`) and `driver` (`native`|`nanograph`),
  and a row-level `mesh_member` (boolean, default true). `scope` or `rrf_k`
  in a store row's `recall` block is an error that names the row. All the
  keys are validated and kept by `atlas index set|unset` and mount;
  `recall.scope`, `recall.rrf_k` and `mesh_member` drive federated recall
  (above), while the `graph` block has no effect yet. `index_location.mesh_index_dir()` reserves
  `.atlas/indexes/<graph|nanograph>/_mesh/`, which no valid atlas id can
  reach. Without the new keys, all existing output is byte-identical.
- FTS5 queries (`--engine bm25`, `atlas:ranked` and other FTS5 profiles)
  are tokenised like the index's `unicode61` tokenizer instead of keeping
  only ASCII letters, digits and `_`. `café`, `résumé`, `Grüße` and `東京`
  are no longer cut to `caf`, `r AND sum` or an empty query, `cafe` and
  `café` find each other, and `_` separates terms as it does in the index.
  A contiguous CJK run stays one term, so `東京` is not found inside `東京都`.
- Index freshness is decided by content: the corpus digest is now sha256
  over sorted `<relative path> NUL <sha256 of the bytes>` lines, and an
  index or generation counts as current only when its recorded digest
  equals the current one. The path/size/mtime fingerprint is only a fast
  pre-check that can rule an index stale, never fresh, so a same-length
  edit that keeps its mtime is no longer served from the old generation.
  This covers the fts5 fast path (recall, `--engine bm25`, `atlas graph`),
  the preferred-engine refresh, nanograph reuse, legacy `.atlas-index/`
  reuse and `atlas index show` / `status`. The digest is hashed from raw
  bytes once per command. It also covers the projection inputs: the bytes
  of `SCHEMA.json` / `CONTRACT.json`, the `schema.d/*.json` overlays and a
  `PROJECTION_VERSION`. The overlay list is the one overlay merging reads
  (receipts excluded). Store scope includes a symlinked `schema.d` and symlinked
  overlay files, and each input is hashed from the bytes behind any symlink
  (a dangling or unreadable link gets a fixed marker), so editing an
  external overlay or `SCHEMA.json` target makes the index stale; the
  fingerprint stats the link target too. Mesh scope skips those symlinks
  with a warning and does not open or hash the target. So a schema-only change (for example SCHEMA 1.0 to
  2.0, a new relation vocabulary or recall field config) makes the index
  stale and recall, graph and nanograph rebuild with the new parse, while
  files outside the projection inputs do not. The fts5 pointer now records
  `format` 2 and nanograph's index `format` is now 4, so generations
  recorded with an older digest rebuild once.
- `atlas graph neighbours PAGE`, `graph edges --from PAGE` and `graph edges
  --to PAGE` refuse an exit-state page (`terminated`, `deprecated`,
  `superseded`) with exit 2 unless `--include-exits` is passed, for example
  "starting page old/dead.md is in exit state terminated; pass
  --include-exits to traverse from it". The check runs before driver
  dispatch, so `--driver nanograph` behaves the same.
- Ignore guard failures are reported: an unreadable or unwritable
  `info/exclude` (or `info` that is not a directory) or a failing `git
  rev-parse` gives the warning `atlas_indexes_ignore_failed`
  (`atlas_index_ignore_failed` for the legacy guard) from compile/validate,
  `atlas index build` / `set --build`, recall auto-create and nanograph and
  tgrep builds. It is never treated as already ignored, the index is still
  built and exit codes do not change. `atlas index show` / `status` report
  `ignore: ok|missing|failed` from `git check-ignore`.
- `atlas-mesh.json` writes (`index set`/`unset`, mount's row upsert, store
  removal) are serialised by `<project>/atlas-mesh.json.lock`, the
  owner-token lock now shared with index builders (`core/owned_lock.py`):
  the file is re-read under the lock, validated and replaced atomically, so
  concurrent writers no longer lose updates. A stale lock (60 s, or a dead
  pid) is taken over; a held lock makes a writer wait up to 10 s and then
  exit 2 without writing. The lock and temp-file patterns are added to
  `info/exclude`; when they cannot be (an unwritable or unreadable
  `info/exclude`, or `info` that is not a directory), every mesh writer
  (`index set`/`unset`, `mount`, `store init`/`rehost` and their store
  removal) reports the warning `atlas_mesh_lock_ignore_failed` in
  `warnings` (once on stderr in text mode), still writes the mesh and keeps
  its exit code. Mount's row upsert and store removal now also write
  atomically.
- The deprecated `.atlas-index/` location is read only when the new
  `.atlas/indexes/<driver-type>/<atlas-id>/` location holds no index at all
  (no `current.json` and no published generation; for tgrep, no index
  directory). A stale new-location index (corpus, nanograph version or
  index format change) is now rebuilt instead of losing to a fresh legacy
  index, for fts5 (including the fast path and an old-format pointer),
  nanograph and tgrep alike, and `atlas index show` / `status` report it as
  `stale`, not `legacy-only`.
- nanograph runs in isolation: every nanograph call (`--version`, `init`,
  `load`, `run`) runs in a private, empty, 0700 `atlas-nanograph-*`
  temporary directory that is removed afterwards, so nanograph never loads
  `.env.nano` or `.env` from your project, store or home directory. `init`
  reads a private schema copy; `nanograph.toml` / `.env.nano` that `init`
  scaffolds into an inferred project directory are removed (existing files
  are kept and reported in `driver_note`), and generations are scrubbed of
  `.env.nano`, `.env` and `nanograph.toml` before `load` and before
  publishing. Previously `init` wrote both files into the published
  generation.
- `atlas graph neighbours --driver nanograph` now reports nanograph build
  warnings such as `atlas_indexes_ignore_failed` in `warnings` (and once on
  stderr in text mode), as recall does; the exit code is unchanged.

- CLI bounds: `atlas graph nodes --limit`, `atlas graph neighbours
  --max-nodes/--max-edges` must be at least 1 and `--hops` must be 1..3;
  other values are Click usage errors (exit 2). A negative limit is no
  longer treated as unlimited, and the in-process graph API raises
  `ValueError` for a cap or limit below 1 instead of disabling it.
- Security: every external driver subprocess (nanograph's `--version`
  probe, `init`, `load` and `run`, and tgrep's `index` and `search`) now
  gets an allow-listed environment from
  one helper (`core/drivers/subprocess_env.py`): only `PATH`, `HOME`, temp,
  locale, user, Windows system, `RUST_BACKTRACE`, `RUST_LOG` and `NO_COLOR`
  pass, and a deny pass removes GitHub tokens (`ATLAS_PAT`, `GH_*`,
  `GITHUB_*`, `COPILOT_*`), model API keys and anything named like a
  token, secret, password or credential. Atlas's GitHub tokens no longer
  reach nanograph or tgrep (tgrep previously inherited Atlas's whole
  environment). See `references/drivers.md`, External driver
  environment.
- `atlas recall profiles` and `atlas recall status` exit 2 with a structured
  error instead of a traceback when the index location cannot be resolved
  (for example an `atlas-mesh.json` whose duplicate store ids include the
  store): with `--json`, `{"ok": false, "error": {"code":
  "index_location_error", "message": ...}, "root": ...}`; in text mode, one
  `error: ...` line on stderr.
- Security: the driver platform gate always uses the real platform.
  Production code reads no environment variable for it; tests use an injectable provider and the
  test-only entry `scripts/testing/atlas_test_cli.py`.
- nanograph detection resolves `ATLAS_NANOGRAPH_BIN` (relative values
  against the current directory) and the `PATH` match to an absolute path,
  so builds and queries that run in the index directory find the binary.
- Index builder locks carry an `owner` token: only the owner releases a
  lock, stale takeovers rename the old lock aside one at a time, and a
  builder that lost its lock publishes nothing and reports `lock_lost`
  (readers keep the old pointer). Release now re-checks ownership and
  removes the lock under the same `<name>.takeover` guard as stale takeover.
  The guard has its own owner token, only its creator removes it, and an
  abandoned guard is broken after 30 s. A takeover can no longer slip
  between a release's check and its rename, which used to move the new
  owner's lock aside briefly, so that owner saw it as lost and aborted a
  legitimate build. A failed `still_owned()` read is confirmed once under
  the guard before `lost` is set. This applies to index builders and
  `atlas-mesh.json.lock`. Publishing now also runs under that guard: the
  final ownership check, the `current.json` replace and pruning (fts5,
  including profile stores and `atlas index build`, and nanograph), and the
  `atlas-mesh.json` replace, happen in one short critical section, so a
  writer whose stale lock was taken over can no longer overwrite the new
  owner's pointer, prune its generation or replace its mesh change. It
  reports `lock_lost` instead (exit 2 for mesh writes). Pruning keeps the
  previous pointer's generation, and a cheap-fingerprint refresh of the
  fts5 pointer is written only under the free lock, never over a newer
  pointer.
- `atlas graph neighbours --driver nanograph` budgets its work:
  `--max-nodes` / `--max-edges` now bound the nanograph `run` calls, not
  just the output. Only relation kinds present in the projection (or
  given with `--kind`) are queried. Calls stop as soon as a cap is certain
  to be hit, or once a call budget or a 120 s overall deadline is reached.
  The result then has `truncated: true` and a `driver_note`. Uncapped
  results still match `native-graph` exactly.
- `atlas-mesh.json` validation rejects duplicate store ids (compared after
  normalisation and ignoring case), naming both rows and their paths. Mount,
  `atlas index` (exit 2) and recall refuse such a file instead of letting
  two stores share one index directory.
- Preferred recall engine: a consuming project can set
  `"recall": {"engine": "grep|bm25|nanograph"}` on a store row of its
  `atlas-mesh.json` or as a project-wide top-level default, or set
  `ATLAS_RECALL_ENGINE`. Precedence is `--engine` > `ATLAS_RECALL_ENGINE` >
  store row > project default > built-in default (SCHEMA
  `query.search_engine` when `bm25`, else `grep`), resolved in one place
  (`core/engine_preference.py`). Recall payloads add `engine_requested` and
  `engine_source` (`cli|env|store|project|default`) alongside
  `engine_used`, `driver_used` and `driver_note`.
- Auto-created, self-refreshing indexes: with an indexed engine (bm25 ->
  `fts5`, nanograph -> `nanograph`) recall builds the index under
  `.atlas/indexes/<driver-type>/<atlas-id>/` when it is missing or its corpus
  digest (or nanograph version) changed, and publishes it before answering.
  `atlas compile` / `validate` (not `--dry-run`) and `atlas index build`
  refresh the preferred index and report `preferred_index_refreshed`
  or `preferred_index_fresh`; a failure is the warning
  `preferred_index_failed` and never changes exit codes. Builds take a
  `.lock` (stale after ten minutes), write a `.tmp-*` sibling and publish
  with an atomic rename plus an atomic pointer replace; fts5 now prunes to
  the current generation plus one, and nanograph gains a `current.json`
  pointer. Unavailable preferences fall back nanograph -> bm25 -> grep with
  a `driver_note` and exit 0; no index is built for an unavailable driver.
- New `atlas index` command group to manage the preferred engine and its
  indexes without editing `atlas-mesh.json` by hand:
  `atlas index set <grep|bm25|nanograph> [--store <atlas-id> | --default]
  [--build]` writes `recall.engine` on a store row (the store at `--root`,
  or `--store` with any spelling that normalises to the row id) or as the
  project-wide default, warning `engine_unavailable_here` (exit 0) when the
  engine cannot run on this machine and, with `--build`, building the
  affected indexes now; `atlas index unset` removes it (idempotent, index
  files are left for you to delete); `atlas index show` reports the value
  per level, the winning engine and source, the effective engine and why,
  any overriding recall profile and index freshness
  (`fresh|stale|missing|legacy-only`); `atlas index status` tabulates every
  store row and the project default; `atlas index build [--store <atlas-id>
  | --all] [--force]` builds or refreshes the effective engine's index
  (exit 1 when any build failed, others still attempted). Writes touch only
  the target's `recall` key, keep key and row order, indentation and the
  trailing newline, skip unchanged values and replace the file atomically;
  invalid files are refused without writing.
- Deprecated: `atlas recall index build` is now an alias of
  `atlas index build` for the store at `--root` (same payload plus a
  `deprecated_command` warning); it will be removed after 0.14.x.
- New environment variable `ATLAS_RECALL_ENGINE` (invalid values exit 2 for
  `recall run`, naming the variable and the allowed values).
- Mesh schema: optional `recall` object (only `engine`) on store rows and at
  the top level of `atlas-mesh.json`. Unknown keys or values are rejected
  with an error naming the file, the store id or "project default", and the
  allowed values. Mesh files without `recall` are unchanged.
- Behaviour change: an explicit `--engine bm25` now persists its FTS5 index
  in the project and refreshes it on change instead of building a temporary
  index per query. The temporary index remains only as a fallback when the
  index location cannot be written or another builder holds the lock
  (`ephemeral: true`, reason in `driver_note`).
- Stores with an enabled recall profile keep the profile authoritative: a
  `bm25` preference is a no-op (the profile index uses the same new location
  and auto-refresh), a `nanograph` or `grep` preference is reported as info
  `preferred_engine_ignored`, and explicit `--engine` still exits 2 with a
  message pointing to `--profile`.
- `atlas recall run --engine bm25` now ranks with SQLite FTS5 on stores
  where recall is not enabled (SCHEMA 1.0, or 2.0 with recall disabled).
  It reuses a published generation when its corpus digest matches the
  current content, otherwise it projects the current tree into a temporary index that is
  deleted after the query. Field filters and exit-state exclusion match
  grep mode, filter-only queries keep grep behaviour, and the payload
  reports `engine_used: "sqlite-fts5"`, `score_orientation`, `ephemeral`
  and `fast_path`. It falls back to grep with a warning only when FTS5 is
  unavailable or projection fails. The "BM25 engine not yet implemented"
  stub is gone. Grep stays the default when no flag is passed, and
  `--engine` still conflicts with enabled recall.
- Labelled any-word retry: in `--engine bm25` and in the SMR
  `sqlite-fts5` path, when an all-words query with two or more tokens
  has no eligible match, one any-word (OR) query runs. Eligibility
  (field filters, `path:`, the exit-state rule) is pushed into the FTS5
  query through a temporary table of allowed page ids, so both passes
  collect eligible hits up to the limit and an eligible all-words match
  ranked behind excluded pages is never dropped or relabelled `any`. The
  payload carries `match: "all"` or `match: "any"`, and each retried hit
  carries `match: "any"`. The FTS5 driver gains an `operator` parameter
  (AND by default), an `allowed` parameter and the shared
  `search_eligible` helper used by both paths.
- Index ignore guards: `atlas compile` / `validate` (not `--dry-run`),
  `atlas index build` and every nanograph or tgrep build add
  `/.atlas/indexes/` (or `/<rel>/.atlas/indexes/` when the project root is
  below the work-tree top level) to the project repository's
  `info/exclude` when no existing line (such as `.atlas/`) covers it, and
  report an `atlas_indexes_ignored` info item only when they added the
  line. For this release the legacy guard still adds `/.atlas-index/` (or
  `/<store>/.atlas-index/`) to the store repository's `info/exclude` and
  reports `atlas_index_ignored`. A committed `.gitignore` is never edited,
  non-git roots are left alone, and exit codes are unchanged. A guard that
  fails reports a warning (see the ignore guard failure entry above).
- Docs: `SKILL.md` and path `recall` describe the FTS5-backed
  `--engine bm25` and the any-word retry; BM25 is no longer listed as a
  non-goal.
- New read-only command group `atlas graph` for structural lookups over
  the shared projection (`relates_to` plus top-level frontmatter). It
  works on every store (SCHEMA or CONTRACT, 1.0 or 2.0, recall on or off),
  reads a matching published generation when there is one
  (`fast_path: true`) and otherwise projects the tree in memory. It never
  writes to the store. `--allow-partial` turns projection errors into
  exit 1 with `complete: false` and an `omitted` list.
  - `atlas graph nodes` filters pages with repeatable, ANDed
    `--where field=value` on normalised scalar text (list fields match
    any element), plus `--path` and `--limit`.
  - `atlas graph edges --from|--to|--all [--kind K]` lists edges in
    authored direction with `resolved` and `external` flags; unresolved
    edges are never dropped and a leading `./` is normalised.
  - `atlas graph neighbours PAGE` is a bounded, cycle-safe breadth-first
    walk with `--direction in|out|both`, `--hops 1..3`, `--kind`,
    `--where` (filters returned nodes, not traversal), `--max-nodes` /
    `--max-edges` and `truncated`.
  - `atlas graph export --format json|nanograph --out DIR` writes a
    byte-stable `graph.json`, or a nanograph v1.3.0 `schema.pg`,
    `seed.jsonl` and `export-receipt.json` (unresolved edges listed in
    the receipt). DIR inside the store is refused. Edge type names are
    collision-free: kinds whose PascalCase names clash (`foo-bar` and
    `foo_bar`, or `foo-external` and the external variant of `foo`) each
    get a stable `X<8 hex of sha256>` suffix, and the receipt records the
    map as `edge_types: [{kind, external, edge_type}]`.
  - The recall exit-state rule (`terminated`/`deprecated`/`superseded`
    hidden unless `--include-exits` or explicitly asked for) applies to
    every verb except export.
- Shared helpers: `projection.normalise_target`, and
  `retrieve.is_exit_page` / `is_visible` / `adjacent` used by both the
  recall neighbourhood and `atlas graph`. The recall neighbourhood now
  also resolves `relates_to` targets written with a leading `./`.
- Docs: new `references/graph.md`; `SKILL.md` lists the `atlas graph`
  verbs and routes structural questions to them, and path `recall` notes
  that `atlas graph neighbours` gives the Expand step as structured JSON.

- Driver overlay (`core/driver_overlay.py`): one driver interface
  (`id`, `capabilities`, `platforms`, `external`, `detect`, `build`,
  `bm25_search`, `neighbours`, `health`; unsupported capabilities raise
  `NotSupported`), a registry with the built-in `sqlite-fts5`
  (bm25_search) and `native-graph` (graph_traversal) drivers as the
  defaults on every platform, and a platform matrix. macOS arm64 has
  nanograph; darwin x86_64, linux x86_64, linux aarch64 and win32 AMD64
  are empty slots (`planned: none`).
- Optional nanograph driver, macOS arm64 only, nanograph 1.3.0 or newer
  (`ATLAS_NANOGRAPH_BIN` or `nanograph` on PATH). It is never selected
  implicitly and never runs on another platform, even with the binary on
  PATH. Argv-only subprocesses with timeouts, an allow-listed
  environment (see below), no `.env.nano`. Its index lives under
  `<project-root>/.atlas/indexes/nanograph/<atlas-id>/<generation>/`
  (export, generated `atlas.gq`,
  `atlas.nano`, `ready.json`), is reused while the corpus digest, version
  and index format match, and only the two newest generations are kept.
  Its `bm25_text` query has no row cap, so Atlas filters every
  positive-scoring page before cutting to the limit. Neighbour queries use
  the export's collision-free edge type map and report the original Atlas
  kinds; colliding kinds no longer fall back to `native-graph`.
- `atlas recall run --engine nanograph` (where `--engine bm25` is
  allowed) ranks with nanograph BM25 (`score_orientation:
  "higher_better"`, same field filters and exit-state rule). When
  nanograph is unavailable or fails it falls back to the sqlite-fts5
  path with `driver_used: "sqlite-fts5"` and a `driver_note`, exit 0.
  `--engine bm25` payloads now also carry `driver_used`.
- `atlas graph neighbours --driver native|nanograph` (default `native`)
  with the same fallback; payloads carry `driver_used`. New
  `atlas graph drivers [--json]` lists the registry, platform matrix and
  detection results.
- Docs: new `references/drivers.md`; `SKILL.md` lists `--engine
  nanograph`, `--driver` and `atlas graph drivers`.
- Derived indexes move out of the store into the consuming project:
  `<project-root>/.atlas/indexes/<driver-type>/<atlas-id>/` with driver
  types `fts5` (published recall generations), `nanograph` and `tgrep`.
  The project root and atlas id come from the `atlas-mesh.json` row whose
  `path` is the store (mesh mode), otherwise from the store's git
  work-tree top level and its `origin` id, or the store directory with a
  `local/<name>-<hash>` id (standalone mode); `ATLAS_INDEX_ROOT` (absolute)
  overrides the project root. Ids are validated segment by segment and
  symlinked index paths are refused. `current.json` pointers are now
  relative to the index directory. Payloads that report an index gain
  `index_dir` and `index_location` (`mode`, `atlas_id`, `id_source`).
  Projection and validation skip `.atlas/`. New single source of truth
  `core/index_location.py`; docs in `references/drivers.md` (Index
  location).
- Deprecated: the in-store `.atlas-index/` (`recall/`, `nanograph/`,
  `tgrep/`). For 0.14.x Atlas still reads a usable index there, read-only
  and only when the new location has none, with a `legacy_index_location`
  warning; the next build writes the new location only. Support is
  removed after 0.14.x. Atlas never deletes it: remove `.atlas-index/`
  yourself after rebuilding.
- The `okf` dependency is pinned by commit
  (`sergio-sisternes-epam/okf#5246f7b193b58a32ac8a15fc76aedf37c42b042c`)
  instead of a marketplace reference.
- Test fixtures build the AWS documentation example access key id at runtime
  (as in 0.13.3).

## 0.13.3 - 2026-12-01

### Fixed

- Test fixtures build the AWS documentation example access key id at runtime
  rather than containing the literal. There is no runtime or CLI behaviour
  change; 0.13.2 remains unchanged as tagged.

## 0.13.2 - 2026-12-01

### Fixed

- Gist descriptions now match memory parent text through deterministic
  whitespace and Markdown normalisation. Wrapped whole-sentence descriptions
  compile when the complete normalised sentence is present in a parent body
  or description; unchanged claims still fail `stale_upper_page`.
- Optimise preserves whole-sentence gist extracts and content such as apostrophes
  and colons in quoted one-line YAML scalars after round-trip verification.
  Navigation lines are not evidence, and atomic apply rolls back partial writes.
- Oversized fill clusters are split into deterministic singleton tasks capped
  at five parents, with the split recorded in the optimisation receipt.

## 0.13.1 - 2026-10-09

### Fixed

- Atlas overlays may carry one package-metadata **extension slot**.
  Its root key is the `contribution_id` with `-` replaced by `_`
  (`atlas-tasks` → `atlas_tasks`). Since v0.10.0, `schema install` on a
  contract envelope 2.0 (`schema_version` 2.0) store rejected such overlays
  with `$: Unevaluated properties are not allowed`, although the overlay docs
  allowed extra root keys and SCHEMA 1.0 stores accepted them. As a result,
  released atlas-tasks overlays (v0.2.0 to v0.6.1) could not be installed on
  2.0 stores. The slot must be a JSON object (`overlay_extension`
  otherwise). It is never merged into the effective contract and core never
  reads it. A second overlay that claims the same key is still an
  `overlay_key_clash`. Ids whose slot would equal a core or envelope key,
  such as `memory` or `atlas-release`, get no slot.
- On SCHEMA 2.0, every other extra overlay root key is still rejected,
  including `x-` prefixed keys and another package's slot. The error now
  adds a hint that names the allowed extension key.
- `schema upgrade --to 2.0` now checks installed overlays against the 2.0
  rules. A store whose overlays would fail compile after the upgrade (for
  example a generic `kva` root key) previews `ok=false` with the overlay
  errors in `target_errors`, and `--apply` refuses with zero writes.
  Previously the upgrade succeeded and the next compile failed `schema_v2`.
  The upgrade also validates every installed overlay against
  `contribution-v1` (the 2.0 envelope), as a 2.0 `schema install` would, so
  an overlay such as `"claimed_folders": [1]` now blocks it with the overlay
  path in `target_errors`.
- `schema install` now takes the store's `.atlas-upgrade.lock` while it
  validates and writes. While the lock is held, by an upgrade or another
  install, it exits 2 with zero writes. `schema upgrade --apply` rechecks
  installed overlays after acquiring the lock and before any write, so an
  install that races the upgrade can no longer leave a 2.0 store that fails
  compile. When the lock is already held, apply refuses with a clear message
  instead of a traceback. `schema uninstall` now takes the same lock for its
  whole read and delete, and exits 2 with zero writes while it is held, so it
  can no longer remove an overlay, such as `atlas-compat-v1`, after an
  upgrade's recheck. `schema new`, `schema memory-rung --set`,
  `init --force` on an existing store and `memory-migrate --operation apply`
  (both the `contract-file` and `restamp` batches), `recall activate` and
  `recall disable` also write `schema.d/` or the contract file, so they now
  take the same lock and exit 2 with zero writes while it is held. Recall
  activate and disable read the contract file only after taking the lock, so
  they can no longer lose a concurrent `schema memory-rung --set`,
  `init --force` or `memory-migrate` write on a 2.0 store. Previously `schema new atlas-compat-v1` could run
  after an upgrade's recheck, and the upgrade then overwrote that overlay
  and its receipt and still reported success.
- The lock now carries a unique token. A command that takes it only
  removes a lock whose token matches the one it wrote. Apply no longer reclaims an
  existing lock when the contract already reads 2.0: since v0.10.0 that let
  a second, concurrent upgrade delete the first upgrade's live lock. Every
  existing lock is treated as held. A lock left by an interrupted run must
  be removed by an operator; the error message says when that is safe.
- The `schema_type_contract` warning now names the store's contract file
  (`CONTRACT.json` on current stores) instead of always `SCHEMA.json`.

### Docs

- Path `schema` lists the overlay root keys allowed on 1.0 and 2.0 stores,
  documents the extension slot, its minimum reader and rollback steps, the
  `overlay_extension` issue and the shared store lock and the verbs that take it,
  and asks packages to test overlays on both store versions. Path `configure` notes
  that installed overlays can block the upgrade, that apply rechecks them
  under the lock, and that a kept slot needs Atlas >= 0.13.1 after the
  upgrade.
- Path `schema` gains step 3a "Shipping an Atlas overlay in an APM
  package": `apm install` a pinned tag only installs the package and never
  mounts its overlay; locate the package root
  (`apm_modules/<owner>/<pkg>/`, `apm.lock.yaml`), run `schema install` on
  the named store, re-run it (with `--force` when required keys change)
  after an upgrade, and use `schema uninstall` because `apm uninstall`
  leaves the overlay in the store. The step notes that the `schema` verbs
  and file names mean the store contract, not the `*.schema.md` memory
  layer; the CLI verbs and file names stay as they are in this release.
  SKILL.md and help `getting-started` link to it.
- `contribution-v1.schema.json` gains a `$comment` that describes the slot
  and says it is never merged into the effective contract. Its `$id` and
  its closed shape are unchanged.
- Paths `help`, `init`, `ci` (SKILL.md) and `references/README.md` now
  name the store's contract file, `CONTRACT.json` or `SCHEMA.json`, where
  they named only `SCHEMA.json`, as the CLI already does: the help
  enrichment root needs exactly one readable, valid contract file, and
  `store init` fails closed on an existing `atlas` branch without one.
- SKILL.md and the four-level disclosure scenario no longer name a
  `gist_without_schema` compile gate. Uncovered gists fail `schema_folder`.
- New fixtures `fixtures/contributions/` hold released overlays verbatim.
  `scripts/test_overlay_extension.py` installs and compiles every fixture on
  SCHEMA 1.0 and 2.0 stores, and through a 1.0 → 2.0 upgrade.

### Compatibility

- **Minimum reader for extension slots on SCHEMA 2.0.** Atlas v0.13.0 and
  earlier merge the slot as a generic root key, so their compile fails
  `schema_v2` (`'atlas_tasks' was unexpected`) on a SCHEMA 2.0 store that
  holds an overlay with a slot. That covers a slot overlay installed by
  v0.13.1 and one kept through a v0.13.1 `schema upgrade --to 2.0`. The
  contract stamp does not record this, so such a store needs Atlas >= 0.13.1
  to compile. On a 2.0 store, `schema install` prints a note when it
  accepts a slot.
- To roll back or mix versions on such a store, first reinstall a slot-free
  overlay (atlas-tasks >= 0.6.2) with `schema install`, or `schema uninstall`
  the overlay. Older readers then compile it again.
- SCHEMA 1.0 stores are unaffected: older readers accept extra overlay root
  keys there.

### Unchanged

- The contract stamp stays `0.13.0`: `atlas init` still writes
  `atlas_release` `0.13.0`, and a `0.13.1` stamp still fails closed. No
  store migration is needed. v0.13.0 readers are unaffected, except on
  SCHEMA 2.0 stores that hold an extension-slot overlay (see
  Compatibility).
- SCHEMA 1.0 stores keep accepting generic extra overlay root keys as
  before. The only difference is that the extension slot is no longer
  copied into the effective SCHEMA.
- Apart from the package version, help baselines and CI ref pins, which
  move to `0.13.1` / `v0.13.1`, the `schema install` note and the
  `schema_type_contract` finding path above, no release surface changes.

## 0.13.0 - 2026-10-09

Final 0.13.0 release. Over v0.12.0 the beta series ships:

- The four-layer memory model `index → schema → gist → memory`, as
  optional progressive disclosure: an index may exist without a schema,
  a page may skip the gist, and a residual `missing_gist` is not a
  completeness failure. Recall stops at the first level that answers.
- `CONTRACT.json` as the current root contract file, with stamp/shape
  agreement (`stamp_shape`): exactly one of `SCHEMA.json` and
  `CONTRACT.json`, known stamps only, unknown and malformed stamps fail
  closed, and shipped `0.13.0-beta` and `0.13.0-beta.2` stores keep
  reading as before.
- CLI `atlas memory-migrate --operation assess|inventory|apply`: assess
  and inventory write nothing; apply needs an explicit batch. The
  `contract-file` batch moves a pre-beta store, or an empty unstamped
  beta.2 init, to `CONTRACT.json` and adds the schema pages and index cues
  it needs without rewriting existing pages.
- Operator paths `atlas-memorise`, `atlas-recall`, `atlas-forget` and
  `atlas-optimise`, which help agents use the four-layer model.
- The standalone helper `scripts/atlas_optimise.py` (`plan`, `apply`) with
  an explicit target, modes `path`, `full`, `custom` and `incremental`,
  fill from evidence under the four-layer soft model (verbatim gist
  descriptions, minimal-prose schemas, and fill-when-sensible same-folder
  shared gists), a security scan, stale-plan refusal and a cost ceiling.
  It is not an `atlas.py` command and never writes the contract file.
- Bundled runtime help and getting-started baselines (shipped in v0.12.0)
  updated for the four-layer model, `memory-migrate` and the new operator
  paths; they still work with no Atlas mounted.
- Release tooling: the `scripts/release_readiness.py --pre-tag` gate and
  idempotent GitHub release creation that fails closed on a draft.
- Docs-branch guards that keep `site/` off `main` and out of every
  release tag (see below).

Changes in this release:

- `atlas init` and `memory-migrate --operation apply --batch
  contract-file` now write `atlas_release` `0.13.0` (previously
  `0.13.0-beta.7`) on `CONTRACT.json` with `memory.layers`
  `["schema", "gist", "memory"]`. Stores stamped `0.13.0-beta.3`,
  `0.13.0-beta.4` or `0.13.0-beta.7` stay current on read and need no
  migration; apply with no batch or with `--batch contract-file` is still
  a zero-write no-op on them. `SCHEMA.json` refuses `0.13.0` like every
  other current stamp, and unknown stamps such as `0.13.0-beta.6`,
  `0.13.0-rc.1` or `0.13.1` still fail closed.
- New opt-in `memory-migrate --operation apply --batch restamp` moves a
  current store's stamp from beta.3, beta.4 or beta.7 to `0.13.0` and
  changes nothing else: it replaces only the top-level stamp value inside
  the original `CONTRACT.json` bytes (spacing, line endings and literal
  non-ASCII kept), writes them through an atomic replace that keeps the
  file mode and never writes through a symlink, and touches no page,
  template or other file. Any other unsupported `--batch` value, such as
  `restmap`, now exits non-zero with zero writes on current stores too,
  instead of falling through to the no-op. It is an
  idempotent no-op on a `0.13.0` store and refuses
  (`restamp_not_eligible`) with zero writes on pre-beta, in-beta,
  `SCHEMA.json`, symlinked or unknown-stamp stores, and
  (`restamp_not_byte_safe`) with zero writes when that single-value
  replacement cannot be verified, such as duplicate keys or a nested
  `atlas_release` carrying the same old stamp. Assess and
  inventory now report `atlas_release` and `restamp_eligible`. Restamp
  only after every reader of that store runs Atlas 0.13.0, because
  `0.13.0-beta.13` and earlier packages fail closed on the new stamp.
  Compile and `scripts/atlas_optimise.py` only read the stamp.
- Package version, help baselines and CI ref pins move to `0.13.0` /
  `v0.13.0`.
- No dedicated sleep or consolidate command ships. Scheduling
  `scripts/atlas_optimise.py plan --optimise-mode incremental` is the
  interim, operator-chosen routine; it is not a sleep feature.
- Docs-branch guards keep `site/` off `main` and out of every release tag:
  a new `no-site-guard` CI job fails unless the default branch is `main`,
  no `site/` or `DOCS_BRANCH*` file is tracked and `docs-site.yml` is still
  the stub; the release workflow checks the default branch and the tagged
  tree before publishing; `.gitattributes` adds `site/ export-ignore` for
  archives; and a disabled T1 `docs-site.yml` stub plus `notify-docs` job
  prepare the docs-branch build.

## 0.13.0-beta.13 - 2026-10-07

- CI ref surfaces (the reusable workflow default and both
  `references/ci/` examples) now point at `v0.13.0-beta.13` and match the
  package version again, which restores a releasable tag with this release.
  The existing `v0.13.0-beta.12` tag is immutable and references an older
  commit whose CI refs still lag, so validation for that tag still fails.
- `scripts/release_readiness.py --pre-tag` applies the strict `--tag` checks
  against `v<package version>` and reports `tag_readiness: pass|blocked`.
  It also blocks when the expected tag already exists at a different commit,
  so a failed tag requires advancing the package version.
  Atlas CI runs it on every build and reports `pre_tag_decision=ready to tag`
  on `main` only when it passes. A blocked manual run fails, while ordinary
  pushes to `main` only warn.
- The `--pre-tag` gate now fails closed: only a genuinely missing tag ref
  counts as free, while a tag that cannot be peeled to a commit or a git
  error blocks. Atlas CI checks out full history so older tags are visible,
  and its blocked reason is now the generic `pre-tag check failed`.
- The release workflow leaves an existing GitHub release for the tag
  unchanged instead of failing, and warns when its prerelease flag differs.
  It now fails when that existing release is still a draft, instead of
  finishing green with nothing published.

## 0.13.0-beta.12 - 2026-10-06

- The four-layer model stays optional progressive disclosure. An index may
  exist with or without a schema. Memory and other types may omit a gist.
  Non-memory types are not forced through a typed middle extension. A
  residual `missing_gist` stays expected and does not fail optimise
  (`missing_gist_fails_run: false`).
- When optimise fills, same-folder peers that already `relates_to` each
  other, or that share a `work_id`, get one useful gist. `derived_from`
  lists every parent (N≥1). Cross-folder `relates_to` does not join a
  cluster. A folder may hold more than one cluster. A gist description is
  still a verbatim substring of at least one memory parent. Schema is
  required when a gist is created, not for bare index membership.
- Thin evidence, titled stubs, and invented bodies still do not clear
  `missing_gist`. Critical or high scan hits refuse promotion. A medium
  `booking_manage_reference` is a handoff. Receipts for fills that happen
  add `scan_gate_refuse_count`, `body_fills`, `shared_gist_count`,
  `cluster_size_hist`, `enrich_optional_count`, `zero_crit_high_promoted`,
  and `{path, type, severity}` hits. The store write stamp stays
  `0.13.0-beta.7`. Sleep and consolidate remain unimplemented.

## 0.13.0-beta.11 - 2026-10-06

- Path `atlas-optimise` now fills upper layers from an evidence pack and still
  tidies the beta.10 repairs. Fill can create a gist for every compile
  missing-gist type and a minimal-prose schema when a folder has gists and no
  schema. The gist description is a verbatim parent description or the first
  claim line. Thin evidence is a handoff. A leftover `missing_gist` is
  expected and does not fail the run. Optimise never invents prose and never
  edits parent claim text.
- Modes are `path` (default, fill on), `full` (`--target .` only, serial
  only), `custom` (`--custom-tree` path prefixes), and `incremental` (git
  commit history, committer clock, default `--since-hours 24`). Dirty and
  uncommitted parents are excluded from incremental fill. `--tidy-only` skips
  fill. `--auto-verbatim` is required before a verbatim fill is `auto`;
  confirm stays the default.
- Plan and apply still refuse a stale HEAD or file hash, including every
  evidence source. A security scan blocks secret-class text and
  `sensitivity: restricted` pages. The default cost ceiling is 200 pages
  examined. The receipt records fetch OK, the git tip, counts, residuals,
  the scan, and cost against the ceiling.
- The helper stays standalone. `atlas.py` has no optimise command, and
  install, init, compile, and memory-migrate never call it. The store write
  stamp stays `0.13.0-beta.7`. Sleep and consolidate remain unimplemented.

## 0.13.0-beta.10 - 2026-10-05

- `memory-migrate apply --batch contract-file` now accepts an unstamped full
  beta.2 init (`SCHEMA.json` with `templates` and `types.recommended`
  including `frame`, no `atlas_release` key, no `memory` key) when the store
  has no content page of type `frame`, `gist`, `page`, or `memory`. Assess
  and inventory report lineage `empty-beta2-init`, `contract_file_eligible:
  true`, and `beta_content_pages: []`. Apply writes the current contract
  shape (`CONTRACT.json`, `atlas_release` `0.13.0-beta.7`, `memory.layers`
  `["schema", "gist", "memory"]`) and aligns templates and
  `types.recommended` with a fresh `atlas init` (`frame` and `page` removed,
  `schema` and `memory` added) while keeping store-specific settings and
  custom types. Existing content pages are not rewritten.
- Stamped `0.13.0-beta` / `0.13.0-beta.2` stores, stores with `memory.layers`
  `frame`/`gist`/`page` or `frame`/`gist`/`memory`, and full beta.2 inits
  that already contain those content pages still refuse with
  `in_beta_not_legacy` and are left byte-for-byte unchanged. An unreadable
  page, a non-string type, or an ambiguous template path fails closed with
  no partial write. The store write stamp stays `0.13.0-beta.7`.

## 0.13.0-beta.9 - 2026-10-05

- Path `atlas-optimise` now takes an explicit target (one folder or the store
  root) and runs a dry-run plan first. It writes one migration task list per
  top-level folder outside the store, then applies only what the operator
  approves. Pages that already share a parent no longer end the run.
- Four-layer repair with existing page text only: remove index cues to
  missing pages (such as a deleted `frame.md`), cue schema pages from
  `index.md`, add a gist to its folder's only schema, drop dead schema
  members, and copy the memory description verbatim up into a stale gist.
  Memory text is never edited; anything without source text hands off to path
  remember. Direct gist and memory cues in `index.md` are removed only on
  confirm. Suffix renames are opt-in and rewrite every inbound link.
- Subject clustering by naming (shared filename stems, operator-named subject
  folders, `work_id` folders). Moves need confirm, a free filename, a
  non-layer page, and no `atlas://` mention; links are rewritten.
- New standalone helper `scripts/atlas_optimise.py` (`plan`, `apply`). apply
  refuses a stale plan (HEAD or file hash changed) and refuses while a store
  still needs memory-migrate. It is not an `atlas.py` command and install,
  init, compile, and memory-migrate never call it. It writes no contract file:
  the store write stamp stays `0.13.0-beta.7`.

## 0.13.0-beta.8 - 2026-10-04

- Four operator paths help agents use the locked four-layer model:
  atlas-memorise, atlas-recall, atlas-forget, and atlas-optimise. They are
  paths in this package, not separate packages and not a new memory layer.
  The store write stamp stays 0.13.0-beta.7. Nothing here runs on install or
  compile.

## 0.13.0-beta.7 - 2026-10-04

- Package versions and the stamp written by `atlas init` and operator-chosen
  `memory-migrate apply --batch contract-file` now agree at `0.13.0-beta.7`.
  The `CONTRACT.json` shape and layers `schema`/`gist`/`memory` are unchanged;
  beta.3 and beta.4 remain current readers, and apply never restamps them.
  Unknown stamps (including beta.6) still fail closed. SCHEMA 2.0 behavior
  and the fleet pin `v0.12.0` are unchanged.
- Frame conversion preserves long plain descriptions without YAML wrapping
  and checks the full converted frontmatter with the store's existing reader.
  A failed round-trip exits 2 with `frame_description_not_round_trippable`,
  preserves the frame and contract, and stages the original description plus
  explicit operator steps. No migration is triggered by install, compile,
  or schema upgrade; existing page types and multiple-schema coverage stay
  unchanged.

## 0.13.0-beta.6 - 2026-10-04

- Current-shape recall now progressively discloses `index → schema → gist →
  memory` and stops at the first level that answers. The folder `index.md` is
  a schema cue list, not copied memory or a hot list of every gist; work hubs
  stay outside the memory walk.
- Remember cascades new or contradicted memories up through their owning gist
  and schema. Same-folder gists may be covered by multiple schemas; each
  schema is cued from `index.md`. Current-shape `.schema.md`, `.gist.md`, and
  `.memory.md` suffixes are search handles; frontmatter `type` remains the
  contract. Compile checks uncovered gists, missing schema index cues, and
  stale gist descriptions using the exact specified gates.
- `memory-migrate` creates suffixed schema pages and adds their index cues.
  Package surfaces move to v0.13.0-beta.6; the current-store write stamp
  remains `atlas_release` `0.13.0-beta.4` and existing beta.3 readers remain
  supported.

## 0.13.0-beta.5 - 2026-10-04

- `atlas init` and `memory-migrate apply --batch contract-file` now write
  `atlas_release` `0.13.0-beta.4` for the current contract shape (not
  `0.13.0-beta.3`, which was misleading since beta.3 had already shipped
  without this write). Readers still accept an existing `0.13.0-beta.3`
  stamp on `CONTRACT.json` with layers `schema`/`gist`/`memory` as current
  — `compute_stamp_shape` and `classify_lineage` both resolve it to
  "current", and `memory-migrate apply` on such a store is a no-op (it does
  not rewrite the stamp to beta.4). `SCHEMA.json` still refuses to carry
  either stamp; the current contract shape is written to `CONTRACT.json`
  only. Package and CI pins move to v0.13.0-beta.5.

## 0.13.0-beta.4 - 2026-10-04

- `memory-migrate` now recognizes existing `memory`, `gist`, or `frame` pages
  when reporting lineage for an unstamped pre-beta contract. The named
  `contract-file` batch still performs the beta.3 contract transition without
  rewriting existing pages, and creates one `schema` page in each folder
  containing gists so the migrated store satisfies the beta.3 schema-folder
  invariant.

## 0.13.0-beta.3 - 2026-10-04

### Added

- `CONTRACT.json` is the 0.13.0-beta.3 WRITE model root contract (type/key
  contract, not a JSON Schema document). New `atlas init` writes
  `CONTRACT.json` and does not write `SCHEMA.json`; it sets `atlas_release`
  to `0.13.0-beta.3` and `memory.layers` to `["schema", "gist", "memory"]`,
  with recommended types `schema`, `gist`, and `memory` (episode type id is
  `memory`, not `page`).
- Readers accept exactly one contract filename: both `SCHEMA.json` and
  `CONTRACT.json` present, or neither present, fail compile closed (finding
  id `schema_present`). Shipped 0.13.0-beta stays readable byte-for-byte:
  `SCHEMA.json`, layers `frame`/`gist`/`page`, episode type id `page`,
  one gist still gets a frame (same as beta.2 and beta.3 `schema_folder`).
- Stamp/shape agreement (finding id `stamp_shape`): `SCHEMA.json` with
  layers `frame`/`gist`/`page` (`atlas_release` absent or `0.13.0-beta`) is
  shipped-beta; `SCHEMA.json` with `atlas_release` `0.13.0-beta.2` is
  in-beta even if types differ; `CONTRACT.json` with `atlas_release`
  `0.13.0-beta.3` and layers `schema`/`gist`/`memory` is the beta.3 shape.
  Any other combination fails compile closed. Existing fixtures with
  `SCHEMA.json`/`frame`/`gist`/`page` and no stamp keep compiling under the
  old frame rules unchanged.
- On the beta.3 shape only, `schema` is the renamed `frame` (finding id
  `schema_folder`): one gist still counts — a folder with one or more
  gists has exactly one `type: schema` page, a folder with zero gists has
  none, and a second `schema` in a gist-bearing folder fails. This rule
  does not apply to shipped-beta `SCHEMA.json` stores, which keep
  `frame_members` (one gist still counts) unchanged.
- CLI `atlas memory-migrate --operation assess|inventory|apply [--batch
  <token>]`: the pre-beta -> beta.3 contract-file migration path (path id
  `memory-migrate`). `assess`/`inventory` write nothing and report
  `lineage` (`pre-beta`, `in-beta`, or `current`). `apply` refuses an
  unscoped/unattested request (no `--batch`, or `"migrate everything"`)
  and writes nothing; refuses an in-beta store (finding id
  `in_beta_not_legacy`) and leaves its bytes unchanged; is a no-op on a
  current store; and, on a pre-beta store with `--batch contract-file`,
  renames `SCHEMA.json` to `CONTRACT.json` and stamps `atlas_release` /
  `memory.layers` to the beta.3 shape without rewriting other pages.
- Memory layers **frame**, **gist**, and **memory**: `memory` is the memory
  episode type; `gist` summarises exactly one parent memory page
  (`relates_to` kind `derived_from`); each folder with one or more gists has
  exactly one frame grouping those gists (`relates_to` kind `related`). A
  lone gist still gets a frame; zero gists means no frame. No `gists/` or
  `frames/` directory is required; no gist of a gist; frame members are
  gists only.
- Legacy type `document` is kept and reported on the new memory rung as the
  legacy durable object, not auto-retyped.
- Compile severity `info`: optional `memory.rung` is `info` by default,
  `warn`, or `error`. Findings `legacy_document`, `missing_gist`,
  `gist_parent`, and `frame_members` are info and do not change the exit
  code at the default rung. `warn` reports them as warnings (exit 1, which
  does not fail the merge gate). `error` reports them as critical (exit 2,
  which fails the gate). Absent rung is `info`. Existing stores are not flipped.
- Path **memory-migrate** (`references/paths/memory-migrate.md`): assess or
  inventory a document-era store toward memory layers, or apply a named
  batch only when the operator asks. Assess and inventory write nothing.
- CLI `atlas schema memory-rung --set info|warn|error`: the only writer of
  the `memory` SCHEMA block.

### Changed

- Package `description` now matches the README lede.
- Atlas CI no longer requires `APM_READ_TOKEN`. Marketplace registration and
  consumer `apm install` run unauthenticated against public github.com. Public
  consumers still need no PAT.

### Removed

- Path `query` and root CLI commands `search` and `query` (hard cut, no
  alias): use path `recall` and `atlas recall run` instead.

## 0.13.0-beta.2 - 2026-10-04

Sergio corrected the shipped memory model on 2026-10-04: the memory episode
type id is `memory`, not `page`, and every folder with at least one gist
requires exactly one frame grouping those gists. A lone gist still gets a
frame; a folder with zero gists has no frame.

## 0.12.0 - 2026-09-13

### Added

- Runtime modules **help** and **getting-started**: bundled versioned
  references explain Atlas with no store mounted; no-target help lists the
  installed registry; named help reads only the relevant source; unknown
  names are explicit; optional read-only Atlas enrichment on gaps does not
  mount, init, schema-install, remember, commit, or push.
- Root README header banner at `docs/atlas-banner.jpg`.
- GitHub issue and pull request templates for bugs, features, and contribution
  checks.
- Document Atlas's Apache-2.0 license and the separate licensing boundary for
  the `okf` dependency.

### Changed

- `atlas resolve` fails closed when a mesh path escapes the active git
  repository, when there is no git repository, or when a pointer/`subpath`
  leaves the registered mount. Grep search skips markdown that resolves
  outside the store root (symlink escape).
- Root `README.md` follows the family outline: Why / what this is not,
  Install, Use, Modules, Related, Contributing, License. Use is a session
  `/atlas` ask. Extra depth stays in `SKILL.md` and `CONTRIBUTING.md`.
- Consumer README install is marketplace-only: register
  `sergio-sisternes-epam/atlas-marketplace` as `atlas` and install
  `atlas@atlas`. `--name atlas` is required. Contributor pip setup and
  optional git-tag install stay in `CONTRIBUTING.md`. OKF stays a
  separate dependency.
- Atlas CI **Release readiness decision** now runs on pull requests. Same-repo
  PRs record `release_readiness_decision=pr-validated` when Python tests, APM
  package integrity, and consumer installs succeed. Exact-main / ready-to-tag
  remains for `main` and tags. Fork PRs still skip APM and consumer jobs
  (no `APM_READ_TOKEN`) and the readiness job records `blocked`.

## 0.11.2 - 2026-09-10

### Changed

- Resolve the `okf` format-authority dependency through marketplace `atlas`
  (`okf@atlas`) instead of `sergio-sisternes-epam`.
- Consumer registration uses
  `apm marketplace add sergio-sisternes-epam/atlas-marketplace --name atlas`.

## 0.11.1 - 2026-09-10

### Changed

- Pin the Atlas help pilot design, activation-card and retrieval-fallback
  decisions, and curated Cartograph onboarding articles in the knowledge store.
- Connect Atlas and Cartograph knowledge stores with reciprocal help links;
  align mesh refs and submodule tracking with the published knowledge branches.
- Preserve the pilot as knowledge and design only: runtime `help`,
  `getting-started`, and `visualise` activation paths remain unimplemented.

## 0.11.0 - 2026-09-10

### Added

- Storage strategy: **shared** (consumer `atlas` branch, default for new `atlas store init`) or **dedicated** (separate store repo). Mesh `strategy` field; missing means dedicated.
- `atlas store init` / `atlas store rehost`. Path init defaults to shared. Path migrate requires `migrate_mode: relocate | strategy`. CLI `atlas migrate` remains staging import.
- GitHub driver after shared git: ruleset blocking direct push to `atlas`. Self-hosted / missing `gh`: warn and continue.

### Changed

- Default `atlas store init` strategy is shared. Existing mesh rows without `strategy` stay dedicated.

## 0.10.0 - 2026-09-09

### Added

- SCHEMA 2.0 opt-in Semantic Memory Recall (scan, SQLite FTS5, bounded graph retrieve).
- `atlas schema upgrade`, `atlas recall *`, `search --profile` / `--allow-partial`, and path `configure`.
- `atlas:tgrep` coarse driver: local argv `tgrep index`/`search` against `.atlas-index/tgrep/`, rebuilt on projection digest mismatch; never `serve`.
- Recall query fast path: skip YAML projection when the published generation's cheap fingerprint matches; mismatch auto-rebuilds.

### Changed

- Default `atlas init` remains SCHEMA 1.0. Existing search/query behaviour is unchanged until recall is enabled.
- `atlas recall activate` defaults to `atlas:ranked`. `atlas:tgrep` stays an explicit advanced profile.
- Query/configure guidance: grep until opt-in; after a published generation, `atlas:ranked` is the recommended next engine (speed and follow-up tokens). Provenance: atlas-atlas lesson `lessons/2026-09-09-opt-in-ranked-after-fast-path.md`.
- `jsonschema` floor is 4.18; PyYAML is required for SCHEMA 2.0 frontmatter.

## 0.9.1 - 2026-09-08

### Changed

- Resolve the `okf` format-authority dependency through the
  `sergio-sisternes-epam` marketplace catalog instead of a git SHA pin.
- Require APM CLI 0.30.0 in CI and contributor setup.
- Scan source APM primitives without `--frozen` / `--ci` identity checks;
  disposable consumers remain the lockfile and drift gate.

## 0.9.0 - 2026-09-06

### Fixed

- Support mounting and initializing a completely empty Atlas remote by creating
  a deterministic local bootstrap commit, while rolling back partial submodule
  state when mounting fails.

### Changed

- Clarify that activation cards must be rendered as fenced Markdown `text`
  blocks, including their opening and closing fences.

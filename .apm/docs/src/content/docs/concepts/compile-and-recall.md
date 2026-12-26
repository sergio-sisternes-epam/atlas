---
title: Compile and recall
description: The mechanics behind Atlas's deterministic gate and search — severities and exit codes, link and relates_to resolution, derived indexes, the eligibility manifest and its cache, engines, profiles and fusion.
---

Compile and recall are the two halves of Atlas's contract with an agent.
**Compile** decides whether the store is in a valid state and refreshes the
derived data recall depends on. **Recall** answers questions from that data
without ever reaching past the boundaries compile established. Both are
deterministic: the same tree, contract and clock give the same result.

## Compile

### Severity and exit codes

Each finding has an `id`, a `path`, a `msg` and one of three severities.
Compile prints them grouped (`CRITICAL`, `WARNINGS`, `INFO`) or returns them as
three arrays with `--json`.

| Exit | Meaning |
| --- | --- |
| `0` | No critical findings and no actionable warning. Info findings and non-blocking warnings are allowed. |
| `1` | No critical findings, but at least one actionable warning. |
| `2` | At least one critical finding. |

These warnings never change the exit code (non-blocking):
`atlas_uri_unmounted`, `preferred_engine_invalid`, `preferred_index_failed`,
`atlas_indexes_ignore_failed`, `atlas_index_ignore_failed`, and the
capability codes `JDEX-MIGRATION-PENDING`, `JDEX-POLICY-UNKNOWN`,
`RAW-ORPHAN`, `SELECTOR-OVERLAP`, `REDIRECT-CHAIN` and warning-level
`JDEX-RULE`. When only these are present compile prints
`ok — non-blocking external dependency warnings only`.

Memory-layer findings (`missing_gist`, `gist_parent` and `legacy_document`)
take their severity from the
[memory rung](/atlas/concepts/memory-layers/#the-memory-rung).

### Focus and dry runs

- `--type TYPE` and `--path PREFIX` focus the page walk; an invalid `--path`
  is the critical `focus_path`. A focused run still consolidates mesh
  fragments, publishes the eligibility manifest and writes ignore rules. It
  does not publish a recall generation or refresh the preferred engine index.
- `--dry-run` reports every finding but writes nothing: no mesh
  consolidation, no eligibility manifest, no recall generation, no index
  refresh and no ignore rules. Because the publication steps are skipped, a
  clean dry run does not prove that a real run will publish successfully.

### Links

Compile checks every local link in every page body:

- **Inline links** `[label](target)` and **reference-style definitions**
  `[label]: target` are both checked. Reference definitions inside fenced
  code blocks are ignored; definitions may put the destination on the next
  line. A title must be delimited with `"…"`, `'…'` or `(…)`.
- Targets starting with `http://`, `https://`, `mailto:` or `atlas://`, and
  fragment-only targets such as `#setup`, are skipped. The fragment is
  stripped and percent escapes in the path are decoded before the existence
  check; anchor existence is not checked.
- A target is resolved relative to the linking page's folder first, then
  relative to the store root (after stripping a leading `/`). If neither
  exists, the page gets the critical `internal_links` ("broken link: …").

JDex folder names always contain spaces, so a destination with spaces must
use CommonMark angle brackets or percent-encoding. All three of these links
from `notes/` pass:

```markdown
[Plan](<../10 Projects/10.11 Alpha/rotation plan.memory.md>)
[Plan](../10%20Projects/10.11%20Alpha/rotation%20plan.memory.md "Rotation plan")
[Plan](</10 Projects/10.11 Alpha/rotation plan.memory.md> 'Rotation plan')
```

An unbracketed destination with a space is not a Markdown link at all, so
compile never checks it. Of these two links to a missing file in
`notes/links.memory.md`, only the first is reported:

```markdown
[Missing](<../10 Projects/10.11 Alpha/missing page.md>)
[Missing](../10 Projects/10.11 Alpha/missing page.md)
```

Excerpt of `atlas compile --dry-run` for that store:

```text
CRITICAL (1):
  [internal_links] notes/links.memory.md: broken link: ../10 Projects/10.11 Alpha/missing page.md
```

`relates_to` paths are different: they are always **store-root-relative**,
and each entry must be a mapping with a `path`. A `relates_to` value that is
not a list, or an entry without a `path`, is the critical `relates_to`; an
entry that is a plain string is skipped, not checked. Remote `http(s)://` and
`atlas://` targets are skipped. A `derived_from` edge to a `.raw.md` envelope
is accepted when raw provenance resolves it, which follows its own lookup
rules rather than this Markdown lookup. Any other missing target is the
critical `relates_to`.

Cross-store `atlas://` links are checked separately — see
[Mesh and privacy](/atlas/concepts/mesh-and-privacy/#cross-store-diagnostics).

### Inline ignores

A page can carry `<!-- atlas-ignore: <finding-id> -->` to suppress that
finding for itself. The page checks `frontmatter`, `okf_compliance`,
`not_just_links`, `internal_links`, `relates_to` and page-contract warnings
always honour it; memory-rung and `schema_cue_claim` findings honour it only
while `compile.allow_inline_ignores` is true.

### What compile writes

A dry run writes nothing. Every other run writes in this order:

| Step | Output | When | If it fails |
| --- | --- | --- | --- |
| 1 | Mesh consolidation: `mesh.json` from mesh fragments | Fragments exist, focused or not. Runs before the remaining checks. | Its own findings. |
| 2 | Eligibility manifest `.atlas/indexes/eligibility/ATLAS-ID/eligibility.json` and its page cache | No critical finding so far, focused or not, with or without capability surfaces. | Critical `recall_index`: `failed to publish eligibility manifest: …`. |
| 3 | Recall generation `.atlas/indexes/fts5/ATLAS-ID/` | Unfocused, no critical finding, and a SCHEMA 2.0 recall profile is enabled. | Critical `recall_index`: `failed to publish recall generation: …`. |
| 4 | Preferred engine index `.atlas/indexes/DRIVER-TYPE/ATLAS-ID/` | Unfocused, no critical finding, an engine preference is configured and no recall profile is enabled (`preferred_index_refreshed` / `preferred_index_fresh`). | Warning `preferred_index_failed`; never fails compile. |
| 5 | Ignore rules in `.git/info/exclude`: `/.atlas/indexes/` and `/STORE/.atlas-index/` | Missing (info `atlas_indexes_ignored`, `atlas_index_ignored`). Checked on every non-dry run, even one that has failed. | Non-blocking warnings `atlas_indexes_ignore_failed`, `atlas_index_ignore_failed`. |

So exit `2` does not mean that nothing was written. Mesh consolidation and
the ignore rules can be written by a run that fails, and a failed recall
generation is reported after the eligibility manifest has been published. A
dry run reports `recall_index: {"published": false, "reason": "dry_run"}`
for a profile store.

Where the indexes live depends on how the store is found; the full table is
in [Index locations](/atlas/reference/cli/engine-index/#index-locations).
A store matched by a mesh row indexes into the project that holds
`atlas-mesh.json`. A standalone store at its own Git top level keeps
`.atlas/indexes/` inside its checkout, excluded through `.git/info/exclude`.
`ATLAS_INDEX_ROOT`, an absolute path, replaces the index root.

The eligibility manifest and its page cache are never written inside the
store. When the index root is the store itself, they go to the store's parent
directory, which must then be writable and kept out of Git. The manifest
path uses the contract's `atlas_id` when there is one. Publication refuses a
symlinked `.atlas/indexes/`, a manifest directory that Git tracks, and an
index root below the store: an `ATLAS_INDEX_ROOT` inside the store gives
`failed to publish eligibility manifest: project root must be outside the store`.

A legacy in-store `.atlas-index/` is read-only and will be removed in a
future release.

## Eligibility: what recall may see

Eligibility is the single answer to "which pages may recall return?",
computed by one function and applied by every backend: the grep scan, SQLite
FTS5 (`bm25` and the FTS5 profiles), tgrep and nanograph. The redaction rules
that go with it are listed in
[atlas recall](/atlas/reference/cli/recall/#eligibility-and-redaction).

| Set | Contents |
| --- | --- |
| Never eligible | Raw envelopes and payloads (including pages whose `type` is `raw` and hard links to captures or receipts), the staging directory, private ingestion workspaces, `log.md`, paths outside the store, symlinks that escape it. |
| Excluded by default, added by `--include-exits` | Pages whose `kva` or `status` is `terminated`, `deprecated` or `superseded`. |
| Excluded by default, added by `--include-archived` | Paths under a JDex ID whose registry status is `closed`, and every `XX.09 Archive/` subtree. Historical exits need both flags. |

The manifest that compile publishes records the store revision (Git tree),
the contract digest, the policy digest, the JDex registry digest, the rules
version and the eligible lists, and carries a digest over all of them. Recall
does not trust it on its own: every `recall run` recomputes eligibility and
uses the stored manifest only when its digest equals the fresh one
(`eligibility.source: manifest`); otherwise it uses the fresh result
(`computed`). The policy digest takes part in that comparison, so
`--fleet-policy` affects freshness. A policy that cannot be loaded counts as
no policy and does not block offline recall.
**If eligibility cannot be established, for example because a page's `type`
or `sensitivity` cannot be classified, recall exits `2`. It never searches
unfiltered.**

A page-classification cache (`page-cache.json`, next to the manifest) speeds
up the recomputation. It keys each page on device, inode, size, `mtime_ns`
and `ctime_ns`, re-evaluates path rules every time, and never caches a file
touched within the last two seconds (the "racy" window). It remembers only
pages already found to be raw, so a cache entry can keep a page out but can
never admit one. A page reachable under more than one path spelling is
counted once, here and in the recall corpus digest.

Eligibility filters what recall **returns**. It does not keep excluded pages
out of every local derived file: the FTS5 index holds the store's whole
nonraw projection and applies the eligible set when it selects hits, so
excluded pages still sit in that index and its corpus statistics. Treat the
project's `.atlas/indexes/` as being as sensitive as the stores.

## Recall

### Engines

| Engine | Driver | Notes |
| --- | --- | --- |
| `grep` | substring scan | The default. No index. Prints the agentic search pattern after the hits. |
| `bm25` | SQLite FTS5 (`sqlite-fts5`) | Ranked; scores are `lower_better`. When the engine was requested or configured, recall builds or refreshes the published index. When `bm25` is only the built-in default, recall reads a fresh published generation or uses a temporary index, and writes nothing. Falls back to `grep` with a warning if FTS5 is unavailable or the projection or query fails. |
| `nanograph` | `nanograph` | Optional, macOS arm64 only, never the built-in default. Its recall index is built for the exact eligible subset and rebuilt when that subset changes. Falls back to `bm25` and then `grep` with a `driver_note`. |

The requested engine is chosen in this order: `--engine`, then
`ATLAS_RECALL_ENGINE`, then the `recall.engine` of the `atlas-mesh.json`
row whose `path` matches the store, then the project's top-level
`recall.engine`, then the contract's `query.search_engine` (`bm25` when it
reads `bm25`, ignoring case and surrounding spaces; otherwise `grep`). Every configured level is validated even when a higher one
wins, so a broken setting is reported instead of lurking. A configured
preference becomes the default and its index is created and refreshed by
recall and by unfocused compile runs; an enabled store recall profile still
wins over it.

An all-words FTS5 miss triggers one any-word retry, labelled `match: "any"`.

### Query tokens

Filter tokens can be mixed into the query: `type:`, `kva:`, `status:`,
`work_id:` and `path:`. For example `atlas recall run "type:decision status:accepted pinning"`.
`kva:terminated` also opts into exit states for that query.

### Recall profiles (SCHEMA 2.0)

A SCHEMA 2.0 store can publish a recall generation and activate a profile
explicitly with path `configure` and [`atlas recall activate`](/atlas/reference/cli/recall/):

| Profile | Coarse | Rank | Graph context |
| --- | --- | --- | --- |
| `atlas:ranked` | SQLite FTS5 | SQLite FTS5 | none |
| `atlas:ranked-graph` | SQLite FTS5 | SQLite FTS5 | one hop |
| `atlas:tgrep` | tgrep | SQLite FTS5 | none (advanced, limited benefit on small stores) |
| `atlas:scan` | scan | scan | none |

`atlas:ranked` is the recommended opt-in: it uses a content-digest fast path
and beats `grep` on speed and follow-up reads. `--allow-partial` returns an
incomplete corpus result with exit `1`; it does not turn profile recall on.
`--profile NAME` on a SCHEMA 2.0 store whose recall is disabled runs that
profile for one request; on a SCHEMA 1.x store it exits `2`. The full
combination table is in
[atlas recall](/atlas/reference/cli/recall/#profiles-and-engines).

`atlas:tgrep` copies the eligible pages into a private, locked projection for
each query and deletes it afterwards; a projection left by an interrupted
query is removed by the next one. It has no engine fallback: a missing tgrep
binary, a running `tgrep serve`, a busy index or a tgrep failure exits `2`.

### Mesh scope

`--scope mesh` searches every `ok` member of the project's
`atlas-mesh.json` with its own engine and fuses the results with tiered
Reciprocal Rank Fusion (`k` 1–1000, default 60). Restricted pages are removed
from every member before ranking. A member that fails is reported with
`status: error`; the others still answer, and the result has
`complete: false` and exit `1`. See
[Mesh and privacy](/atlas/concepts/mesh-and-privacy/#federated-recall).

### Structural lookups

Questions about structure — which pages link to X, the neighbours of a page,
the children of a work hub, pages by frontmatter — use the read-only
[`atlas graph`](/atlas/reference/cli/graph/) commands (`nodes`, `edges`,
`neighbours`), which read `relates_to` and frontmatter directly and need no
index.

## Related pages

- [`atlas compile`](/atlas/reference/cli/compile/) and [`atlas recall`](/atlas/reference/cli/recall/)
- [Diagnostics](/atlas/reference/diagnostics/)
- [Compile failures runbook](/atlas/troubleshooting/compile-failures/)

## Sources

`scripts/atlas_cli/commands/validate.py`, `scripts/atlas_cli/core/markdown_links.py`,
`scripts/atlas_cli/core/eligibility.py`, `scripts/atlas_cli/core/engine_preference.py`,
`scripts/atlas_cli/core/recall_config.py`, `scripts/atlas_cli/core/mesh_recall.py`,
`scripts/atlas_cli/core/capabilities.py`, `scripts/atlas_cli/core/index_location.py`,
`scripts/atlas_cli/commands/search.py`, `scripts/atlas_cli/cli.py`,
`scripts/atlas_cli/core/drivers/tgrep.py`, `references/paths/recall.md`, `SKILL.md`,
the locked store contract under `references/contracts/` (`eligibility`)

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
contract 0.14.0 codes `JDEX-MIGRATION-PENDING`, `JDEX-POLICY-UNKNOWN`,
`RAW-ORPHAN`, `SELECTOR-OVERLAP`, `REDIRECT-CHAIN` and warning-level
`JDEX-RULE`. When only these are present compile prints
`ok — non-blocking external dependency warnings only`.

Memory-layer findings (`missing_gist`, `gist_parent`, `legacy_document`,
`frame_members`) take their severity from the
[memory rung](/atlas/concepts/memory-layers/#the-memory-rung).

### Focus and dry runs

- `--type <type>` and `--path <prefix>` focus the page walk. A focused run
  never publishes anything; an invalid `--path` is the critical `focus_path`.
- `--dry-run` reports every finding but writes nothing: no mesh
  consolidation, no recall generation, no eligibility manifest, no index
  refresh and no ignore rules.

### Links

Compile checks every local link in every page body:

- **Inline links** `[label](target)` and **reference-style definitions**
  `[label]: target` are both checked. Reference definitions inside fenced
  code blocks are ignored; definitions may put the destination on the next
  line and may carry a title.
- Targets starting with `http://`, `https://`, `mailto:`, `atlas://` or `#`
  are skipped. Anchors are stripped before the existence check; anchor
  existence is not checked.
- A destination with spaces must use CommonMark angle brackets —
  `[Alpha](<10 Projects/10.11 Alpha/index.md>)` — because an unbracketed
  destination stops at the first space (the rest is treated as a title).
  JDex folder names always contain spaces.
- A target is resolved relative to the linking page's folder first, then
  relative to the store root (after stripping a leading `/`). If neither
  exists, the page gets the critical `internal_links` ("broken link: …").

`relates_to` paths are different: they are always **store-root-relative**.
Remote `http(s)://` and `atlas://` targets are skipped; a `derived_from` edge
to a `.raw.md` envelope is accepted when provenance resolves it. A missing
target is the critical `relates_to`.

Cross-store `atlas://` links are checked separately — see
[Mesh and privacy](/atlas/concepts/mesh-and-privacy/#cross-store-diagnostics).

### Inline ignores

A page can carry `<!-- atlas-ignore: <finding-id> -->` to suppress that
finding for itself. The page checks `frontmatter`, `okf_compliance`,
`not_just_links`, `internal_links`, `relates_to` and page-contract warnings
always honour it; memory-rung and `schema_cue_claim` findings honour it only
while `compile.allow_inline_ignores` is true.

### What compile writes

Only an unfocused, non-dry run with **no critical findings** writes:

| Output | Where | When |
| --- | --- | --- |
| Mesh consolidation | `mesh.json` from mesh fragments | Fragments exist. |
| Recall generation | `.atlas/indexes/fts5/<atlas-id>/` | A SCHEMA 2.0 recall profile is enabled; failure is the critical `recall_index`. |
| Eligibility manifest | `.atlas/indexes/eligibility/<atlas-id>/eligibility.json` | Contract 0.14.0 surfaces are active; failure is only the info finding `eligibility_manifest`. |
| Preferred engine index | `.atlas/indexes/<driver-type>/<atlas-id>/` | An engine preference is configured (`preferred_index_refreshed` / `preferred_index_fresh`). |
| Ignore rules | `.git/info/exclude`: `/.atlas/indexes/` and `/<store>/.atlas-index/` | Missing (info `atlas_indexes_ignored`, `atlas_index_ignored`). Written on every non-dry run. |

Indexes live in the **consuming project**, never in the store. Set
`ATLAS_INDEX_ROOT` to an absolute path to relocate the index root. A legacy
in-store `.atlas-index/` is read-only and will be removed in a future release.

## Eligibility: what recall may see

The eligibility manifest is the single answer to "which pages may recall
return?", computed by one function and consumed by every backend — the grep
scan, SQLite FTS5 (`bm25` / `atlas:ranked`), `tgrep` and nanograph. Backends
filter candidates through it **before** ranking or opening bodies.

| Set | Contents |
| --- | --- |
| Never eligible | Raw envelopes and payloads, the staging directory, private ingestion workspaces, `log.md`, paths outside the store, symlinks that escape it. |
| Excluded by default, added by `--include-exits` | Pages whose `kva` or `status` is `terminated`, `deprecated` or `superseded`. |
| Excluded by default, added by `--include-archived` | Paths under a JDex ID whose registry status is `closed`, and every `XX.09 Archive/` subtree. Historical exits need both flags. |

The manifest is bound to the store revision (git tree), the contract digest,
the policy digest, the JDex registry digest and the rules version; any
mismatch makes it stale, and recall falls back to a fresh computation.
**If eligibility cannot be computed for the current revision, recall exits
`2` — it never searches unfiltered.**

A page-classification cache (`page-cache.json`, next to the manifest) keys
each page on device, inode, size, `mtime_ns` and `ctime_ns`, re-evaluates path
rules every time, and never caches a file touched within the last two seconds
(the "racy" window), so a quick edit cannot hide behind a stale entry.

## Recall

### Engines

| Engine | Driver | Notes |
| --- | --- | --- |
| `grep` | substring scan | The default. No index. Prints the agentic search pattern after the hits. |
| `bm25` | SQLite FTS5 (`sqlite-fts5`) | Ranked; scores are `lower_better`. Builds a fresh on-disk index when needed; falls back to `grep` with a warning only if FTS5 is unavailable or projection fails. |
| `nanograph` | `nanograph` | Optional, macOS arm64 only, never the default; falls back to `bm25` and then `grep` with a `driver_note`. |

The requested engine is chosen in this order: `--engine`, then
`ATLAS_RECALL_ENGINE`, then the store row's `recall.engine` in
`atlas-mesh.json`, then the project's top-level `recall.engine`, then the
contract's `query.search_engine` (`bm25` only when it is exactly `bm25`,
otherwise `grep`). Every configured level is validated even when a higher one
wins, so a broken setting is reported instead of lurking. A configured
preference becomes the default and its index is created and refreshed
automatically; an enabled store recall profile still wins over it.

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
incomplete corpus result with exit `1`.

### Mesh scope

`--scope mesh` searches every `ok` member of the project's
`atlas-mesh.json` with its own engine and fuses the results with tiered
Reciprocal Rank Fusion (`k` 1–1000, default 60). Restricted pages are removed
from every member before ranking. See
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
`scripts/atlas_cli/commands/search.py`, `scripts/atlas_cli/cli.py`, `SKILL.md`,
`references/contracts/0.14.0/CONTRACT.json` (`eligibility`)

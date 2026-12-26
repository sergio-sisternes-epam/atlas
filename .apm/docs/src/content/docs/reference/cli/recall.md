---
title: atlas recall
description: Discover concepts in one store or across a mesh, and inspect, validate, activate or disable SCHEMA 2.0 recall profiles.
---

`atlas recall` groups the discovery engine and its SCHEMA 2.0 configuration. `atlas recall run` is the tool behind the agent recall path: it returns ranked candidate pages, filtered by eligibility, that an agent then reads. The other subcommands inspect or change the store's `recall` block. Engine *preferences* (`grep`, `bm25`, `nanograph`) are managed by [atlas index](/atlas/reference/cli/engine-index/). For the model behind both, see [Compile and recall](/atlas/concepts/compile-and-recall/) and [Federated recall](/atlas/guides/federated-recall/).

## Synopsis

```text
atlas recall run [OPTIONS] QUERY
atlas recall profiles [--root STORE] [--json]
atlas recall show     [--root STORE] [--json]
atlas recall status   [--root STORE] [--json]
atlas recall validate [--root STORE] [--config FILE] [--json]
atlas recall activate [--profile NAME] [--root STORE] [--json]
atlas recall disable  [--root STORE] [--json]
atlas recall index build [--root STORE] [--json]   # deprecated
```

`atlas` here is the [shorthand](/atlas/getting-started/install/#a-shorter-command) for `python3 "$ATLAS_SKILL/scripts/atlas.py"`.

## Arguments

| Argument | Meaning |
|---|---|
| `QUERY` | Free text plus optional field tokens `type:`, `kva:`, `status:`, `work_id:`, `path:` (each `name:value`, no spaces in the value). A query made only of tokens is a filter listing, sorted by path. |

## Options

`atlas recall run`:

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--root` | text | current directory | Atlas store root, or the project root with `--scope mesh`. |
| `--limit` | integer | `10` | Maximum hits; use a positive integer. With `--scope mesh`, `0` returns every hit from every member and a negative value exits `2`. |
| `--engine` | `grep`, `bm25`, `nanograph` | — | Use this engine for this request instead of the configured preference. Refused on a store whose recall profile is enabled, and together with `--profile`. |
| `--json` | flag | off | Machine-readable output. |
| `--include-exits` | flag | off | Include pages whose `kva` or `status` is `terminated`, `deprecated` or `superseded` (also via a `kva:terminated`-style token). |
| `--include-archived` | flag | off | Also search closed JDex IDs and `XX.09 Archive/` content. Raw evidence and staging are never searched. Independent of `--include-exits`. |
| `--fleet-policy` | file or `atlas://` URI | — | Fleet policy source for this request. It overrides the environment and the host binding when recall checks whether the eligibility manifest is fresh. A policy that cannot be loaded does not block recall. The `--help` text describes it only as never blocking recall. |
| `--profile` | text | — | Use this SCHEMA 2.0 recall profile for this request. See [Profiles and engines](#profiles-and-engines). |
| `--allow-partial` | flag | off | Profile recall only: return results from an incomplete corpus (exit `1`) instead of failing. It does not turn profile recall on. |
| `--scope` | `store`, `mesh` | `store` | `mesh` searches every Atlas in the project's `atlas-mesh.json`, fused with tiered RRF. Default from top-level `recall.scope`. |
| `--rrf-k` | N | `60` | Mesh scope only: RRF k, an integer 1–1000. Default from top-level `recall.rrf_k`. |
| `--help` | flag | | Show help and exit. |

The other subcommands accept `--root` and `--json`. `validate` also takes `--config` (a recall JSON file to check instead of the store). `activate` takes `--profile` (default `atlas:ranked`).

## Behaviour

### Eligibility and redaction

These rules are a summary. The authoritative text is the bundled recall path, `references/paths/recall.md` (installed copy `$ATLAS_SKILL/references/paths/recall.md`; on GitHub [references/paths/recall.md](https://github.com/sergio-sisternes-epam/atlas/blob/main/references/paths/recall.md)), step 5.

- **Never searched.** Raw evidence (`.raw.md`, `.raw.blob`, and any page whose `type` is `raw`) and staging are never searched. `log.md` and the skipped folders (`templates/`, `.atlas/`, `schema.d/`, `mesh/` and similar) are not searched either. Directory symlinks are not traversed, and a hard link to a raw capture or receipt is treated as the capture.
- **Hidden in output.** Evidence paths are replaced by `[redacted]` in snippets, metadata and mesh titles. That includes plain-text paths into a permitted mesh member (classified with that member's raw rules) and any path beneath a directory symlink. A path that leaves the store into an excluded or unmounted member is hidden without being read.
- **Whole paths.** Paths with spaces, such as JDex folders like `10 Projects/10.11 Alpha/`, are recognised whole, and snippets are cut only after redaction, so a cut never exposes part of a path.
- **Relation previews.** `relates_to` previews resolve from the store root first and Markdown links from the page first. An excluded destination cannot fall back to another page. A preview that cannot be shown safely is left out, so a missing edge in a hit is not proof that there is no evidence behind the page.
- **Archive and exits.** `--include-archived` adds closed JDex IDs and `XX.09 Archive/` content; archive folders are historical even with JDex off. `--include-exits` is independent.
- **SCHEMA 1.x pages** keep legacy frontmatter parsing, but a YAML spelling of `type: raw` or `sensitivity: restricted` (quotes, comments, block scalars) still classifies the page, and an unreadable `type` or `sensitivity` entry fails closed.
- **Mesh scope** never returns `sensitivity: restricted` pages. Store scope returns them.
- **No mesh boundary.** When the store's mesh listing is unusable or does not name the store, store-scope recall still runs but withholds plain-text paths and cross-store previews; see [Discovery states](/atlas/reference/atlas-mesh-json/#discovery-states).

**How eligibility is established.** Every `recall run` recomputes the store's eligible set and compares its digest with the manifest that `atlas compile` published. The manifest is used only when the digests match (`eligibility.source: manifest`); otherwise the computed set is used (`computed`). A cache of page classifications speeds this up, but it only remembers pages already found to be raw. It never admits a page on its own. A page reachable under more than one name is counted once. If eligibility cannot be established, recall exits `2` (`code: eligibility_unavailable`) and searches nothing. That happens when the store's contract cannot be read, or when one page's `type` or `sensitivity` cannot be classified: a page whose header has `"type": [raw` gives `eligibility could not be established: cannot classify notes/broken.memory.md`. Profile recall with `--allow-partial` leaves such a page out instead, reports it in `recall.omitted` and exits `1`. Policy outages do not stop offline recall.

**What eligibility filters.** Eligibility decides which pages recall may return. It is not a guarantee about what local derived data contains:

- The FTS5 index that `bm25` and FTS5 profiles use holds the store's whole nonraw projection. Eligibility, field filters and mesh withholding are applied when hits are selected, so excluded pages still exist in that index and in its corpus statistics.
- A nanograph recall index is built for the exact eligible subset and is rebuilt when that subset changes.
- The `atlas:tgrep` profile copies the eligible pages into a private, locked projection for each query and removes it afterwards. A projection left behind by an interrupted query is deleted by the next query. A missing tgrep binary, a running `tgrep serve`, or a tgrep failure exits `2`; tgrep has no engine fallback.

Keep the project's `.atlas/indexes/` directory as private as the stores themselves.

### Engine choice

The requested engine comes from `--engine` › `ATLAS_RECALL_ENGINE` › the matched mesh row's `recall.engine` › the top-level `recall.engine` › the built-in default (`bm25` when SCHEMA `query.search_engine` is `bm25`, otherwise `grep`). The output reports it as `engine_requested` and `engine_source` (`cli`, `env`, `store`, `project` or `default`), and the engine that actually ran as `engine_used`.

- Unavailable engines fall back `nanograph` → `bm25` → `grep` (no nanograph driver, or SQLite without FTS5), and the output carries a `driver_note` or `warning`. A BM25 projection or query failure also falls back to grep with a warning.
- When the engine comes from `cli`, `env`, `store` or `project`, `bm25` builds or refreshes the published FTS5 index under `.atlas/indexes/fts5/ATLAS-ID/` before answering (`index_rebuilt`). If the index cannot be written, recall uses a temporary index and says so.
- When `bm25` is only the built-in default, recall never writes an index: it reads a published generation that is still fresh, or builds a temporary one (`ephemeral: true`).

Use [atlas index](/atlas/reference/cli/engine-index/) to set and inspect preferences.

### Profiles and engines

A SCHEMA 2.0 store with `recall.enabled: true` uses its recall profile, which is authoritative for ranking. Built-in profiles: `atlas:scan`, `atlas:ranked`, `atlas:ranked-graph`, `atlas:tgrep`.

| Store | Flags | Result |
|---|---|---|
| SCHEMA 1.x | none, or `--engine` | Engine recall. |
| SCHEMA 1.x | `--profile` | Exit `2`: `profile requires SCHEMA 2.0`. |
| Any | `--allow-partial` without profile recall | Exit `2`: `--allow-partial requires SCHEMA 2.0 recall`. |
| SCHEMA 2.0, recall disabled | none, or `--engine` | Engine recall. |
| SCHEMA 2.0, recall disabled | `--profile NAME` | Profile recall for this request only. Nothing is written to the contract. `--allow-partial` may be added. |
| SCHEMA 2.0, recall enabled | none | The configured profile. Engine preferences are ignored; a preference other than `bm25` is noted in `info`. |
| SCHEMA 2.0, recall enabled | `--profile NAME` | That profile for this request. |
| SCHEMA 2.0, recall enabled | `--engine` | Exit `2`: `--engine cannot be used while this store's recall profile is enabled: …` |
| Any | `--engine` with `--profile` | Exit `2`: `conflicting flags: --engine and --profile`. |
| Any, mesh scope | `--profile` or `--allow-partial` | Exit `2` before any member is read. |

### Mesh scope

Each `ok` mesh member is searched in-process with its own engine or profile and its own index; no combined index is built. Excluded, unmounted and invalid members are reported but never read. Each member is asked for twice the requested limit (or every hit when `--limit 0`), and `members[].hits` reports how many of those candidates it contributed, which can be more than appear in the fused list. Hits fuse by tier (all-words, grep or nanograph lists = tier 1; an any-word retry, `match: any`, = tier 2), then `rrf_score = Σ 1/(k + rank)`, then mesh row order and path. See [Mesh and privacy](/atlas/concepts/mesh-and-privacy/) and [Federated recall](/atlas/guides/federated-recall/).

There are two kinds of failure:

- **Request errors** exit `2` and read nothing: `--profile` or `--allow-partial` with mesh scope, a negative `--limit`, `--rrf-k` outside 1–1000, `--rrf-k` when the request resolves to store scope, or no `atlas-mesh.json` listing the store.
- **Member errors** do not stop the other members. A member whose search raises an error, for example because an explicit `--engine` conflicts with its enabled profile, gets `status: error` and an `error` message (at most 200 characters). The result has `complete: false` and exits `1`.

### Configuration writes

`activate` and `disable` rewrite the `recall` block of the contract file under the store lock and validate the result; they require SCHEMA 2.0. `activate` sets `version: 1`, `enabled: true` and `preset`. `disable` only sets `enabled: false`. Nothing is committed.

**Deprecated.** `atlas recall index build` is `atlas index build` for the `--root` store, with a `deprecated_command` warning. The alias will be removed in a future release.

## Output

`recall run --json` has four shapes. None of them has a top-level `capabilities` key.

| Shape | Top-level keys |
|---|---|
| Engine recall (store scope, no profile) | `root`, `query`, `engine_requested`, `engine_source`, `engine_configured`, `engine_used` (`grep`, `sqlite-fts5`, `nanograph`), `warning`, `warnings`, `include_exits`, `count`, `hits`, `agentic_guidance` and `discipline` (grep only, else `null`), `eligibility`; with an indexed engine also `driver_used`, `driver_note`, `score_orientation`, `ephemeral`, `fast_path`, `match`, `index_dir`, `index_location`, `generation`, `index_rebuilt` when they apply. There is no `ok` key. |
| Profile recall | `ok`, `root`, `query`, `count`, `hits`, `neighbourhood`, `recall` (`preset`, `provenance`, `drivers`, `generation`, `corpus_digest`, `complete`, `omitted`, `limits`, …), `eligibility`, `engine_requested`, `engine_source`, `engine_configured`, `engine_used`, and `info` when a preference was ignored. |
| Mesh scope | `scope`, `scope_source`, `rrf_k`, `rrf_k_source`, `project`, `query`, `limit`, `complete`, `count`, `hits`, `members`, `eligibility`, and `warnings` when there are any. |
| Failure | `ok: false`, `error`, usually `root`, and `query` when known. |

`eligibility` in store scope is `{mode, manifest_digest, source, excluded_counts}`, where `mode` is `default` or `historical` (with `--include-archived`) and `excluded_counts` has `raw`, `staging`, `closed_id`, `archive`, `exits` and `log`. In mesh scope it is one aggregate for all members that were read: the counts are summed, `manifest_digest` is a digest over the members' digests, and there is no `source`.

Hit keys: grep hits have `path`, `score`, `score_parts`, `title`, `type`, `terms`, `snippet`, `relates_to`, and `kva`, `status`, `work_id`, `growth`, `historical` when present. BM25 hits have `path`, `score`, `score_orientation: lower_better`, `title`, `type`, `snippet`, `driver`, `relates_to`. Mesh hits have `atlas_id`, `path`, `uri`, `title`, `member_rank`, `tier`, `rrf_score`, `engine_used` and `historical`. Mesh `members[]` entries have `atlas_id`, `status`, `engine_requested`, `engine_used`, `driver_note`, `match`, `hits`, and `reason` or `error` when they apply.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Search completed (including "no hits"); configuration command succeeded. |
| `1` | Incomplete result: `--allow-partial` profile recall over an incomplete corpus, or a mesh member errored (`complete: false`). |
| `2` | Usage, contract, overlay or engine-preference error; eligibility could not be established; an invalid flag combination from [Profiles and engines](#profiles-and-engines); a mesh request error; a tgrep failure; `validate` errors; lock held. |

## Examples

These were captured on a standalone SCHEMA 1.0 store whose `notes/rotation.memory.md` names a raw capture, `10 Projects/10.11 Alpha/rotation call.raw.md`, in its body. The whole path, spaces included, is redacted before the snippet is cut. The store root is shortened to `<store>`.

```text
$ atlas recall run "capture runbook" --root .
atlas recall run — root=<store>
query: capture runbook
engine: requested=grep (default) used=grep
1. notes/rotation.memory.md  score=9 [memory]
   title: Key rotation runbook
   Rotation happens every ninety days. The capture behind this runbook is [redacted] and the plan is in

Agentic search pattern (grep mode):
  Protocol is path recall (B17 card). Engine is atlas recall run. Do not merge the names.
  1. Formal lookup: Enter card path=recall, load references/paths/recall.md, then run this command.
  2. Use these ranked hits as the candidate map — do not run unbounded whole-tree grep/rg/find.
  3. Select with traffic on the hit (type, kva, status, work_id). Exit states are not current guidance.
  4. Read 1–3 pages, including a spine or work hub when it ranks. Expand via frontmatter relates_to.
  5. At most one glossary-alias rewrite search (recall path step). Do not invent synonyms.
  6. Never treat staging/ as an answer source. Gap if nothing relevant.
```

The same query with `--json` (trimmed: `root`, `query`, `warning`, `warnings`, `include_exits`, `agentic_guidance` and `discipline` omitted). No manifest had been published, so `source` is `computed`:

```json
{
  "engine_requested": "grep",
  "engine_source": "default",
  "engine_configured": "grep",
  "engine_used": "grep",
  "count": 1,
  "eligibility": {
    "mode": "default",
    "manifest_digest": "sha256:80c7f4727baad80524333de740835764395bb3a5d90bc2fa6dd8c792a2580866",
    "source": "computed",
    "excluded_counts": {"raw": 1, "staging": 0, "closed_id": 0, "archive": 2, "exits": 0, "log": 1}
  },
  "hits": [
    {
      "path": "notes/rotation.memory.md",
      "score": 9,
      "score_parts": {"terms": 4, "title": 5, "description": 0, "work_id": 0},
      "title": "Key rotation runbook",
      "type": "memory",
      "terms": ["capture", "runbook"],
      "snippet": "Rotation happens every ninety days. The capture behind this runbook is [redacted] and the plan is in 10 Projects/10.11 A",
      "relates_to": []
    }
  ]
}
```

The page's `atlas://` relation is missing from `relates_to` because this store has no mesh, so the destination cannot be checked.

Archived content is found only on request:

```text
$ atlas recall run yearly --root .
atlas recall run — root=<store>
query: yearly
engine: requested=grep (default) used=grep
no hits
(agentic guidance trimmed)

$ atlas recall run yearly --root . --include-archived
atlas recall run — root=<store>
query: yearly
engine: requested=grep (default) used=grep
1. 10 Projects/10.09 Archive/old rotation.memory.md  score=3 [memory]
   title: Old rotation schedule
(trimmed)
```

With `--json`, that hit has `"historical": true` and `eligibility.mode` is `historical`.

An explicit BM25 request on a mounted store after `atlas compile` (excerpt; the hit list is omitted). The engine came from the command, so the index was built and published:

```json
{
  "engine_requested": "bm25",
  "engine_source": "cli",
  "engine_configured": "bm25",
  "engine_used": "sqlite-fts5",
  "count": 3,
  "eligibility": {
    "mode": "default",
    "manifest_digest": "sha256:43fb8702f06da953e0bb8c294067182816f4fd3d13a8738da3f9ea2286d1c7c6",
    "source": "manifest",
    "excluded_counts": {"raw": 0, "staging": 0, "closed_id": 0, "archive": 2, "exits": 0, "log": 1}
  },
  "driver_used": "sqlite-fts5",
  "score_orientation": "lower_better",
  "ephemeral": false,
  "fast_path": true,
  "match": "all",
  "index_dir": ".atlas/indexes/fts5/example.org/example-org/alpha-atlas",
  "index_location": {"mode": "mesh", "atlas_id": "example.org/example-org/alpha-atlas", "id_source": "mesh"},
  "generation": "20261226T031815-535507f4",
  "index_rebuilt": true
}
```

A mesh with one profiled member (`d1`, `atlas:scan` enabled) and one SCHEMA 1.0 member (`d2`). An explicit `--engine` is a member error, not a request error:

```text
$ atlas recall run rotation --root . --scope mesh --engine grep
example.org/example-org/d2-atlas notes/rotation-public.memory.md tier=1 Public rotation summary
members (complete=false rrf_k=60): example.org/example-org/d1-atlas error (--engine cannot be used while this store's recall profile is enabled: the profile is authoritative for ranking. Pass --profile <name> to pick another profile for this request, or run `atlas recall ...); example.org/example-org/d2-atlas ok grep hits=1
[exit 1]

$ atlas recall run rotation --root . --scope mesh --profile atlas:ranked
--profile cannot be used with --scope mesh: recall profiles are per store
[exit 2]
```

For a full three-member walkthrough, see [Federated recall](/atlas/guides/federated-recall/).

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/search.py`
- `scripts/atlas_cli/commands/recall.py`
- `scripts/atlas_cli/core/recall.py`
- `scripts/atlas_cli/core/recall_config.py`
- `scripts/atlas_cli/core/mesh_recall.py`
- `scripts/atlas_cli/core/mesh_scope.py`
- `scripts/atlas_cli/core/engine_preference.py`
- `scripts/atlas_cli/core/eligibility.py`
- `scripts/atlas_cli/core/paths.py`
- `scripts/atlas_cli/core/frontmatter.py`
- `scripts/atlas_cli/core/drivers/tgrep.py`
- `references/paths/recall.md`

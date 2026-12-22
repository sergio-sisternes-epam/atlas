---
title: atlas recall
description: Discover concepts in one store or across a mesh, and inspect, validate, activate or disable SCHEMA 2.0 recall profiles.
---

`atlas recall` groups the discovery engine and its SCHEMA 2.0 configuration. `atlas recall run` is the tool behind the agent recall path: it returns ranked candidate pages, filtered by eligibility, that an agent then reads. The other subcommands inspect or change the store's `recall` block. Engine *preferences* (`grep`, `bm25`, `nanograph`) are managed by [atlas index](/atlas/reference/cli/engine-index/). For the model behind both, see [Compile and recall](/atlas/concepts/compile-and-recall/) and [Federated recall](/atlas/guides/federated-recall/).

## Synopsis

```bash
atlas recall run [OPTIONS] QUERY
atlas recall profiles [--root <store>] [--json]
atlas recall show     [--root <store>] [--json]
atlas recall status   [--root <store>] [--json]
atlas recall validate [--root <store>] [--config <file>] [--json]
atlas recall activate [--profile <name>] [--root <store>] [--json]
atlas recall disable  [--root <store>] [--json]
atlas recall index build [--root <store>] [--json]   # deprecated
```

## Arguments

| Argument | Meaning |
|---|---|
| `QUERY` | Free text plus optional field tokens `type:`, `kva:`, `status:`, `work_id:`, `path:` (each `name:value`, no spaces in the value). A query made only of tokens is a filter listing, sorted by path. |

## Options

`atlas recall run`:

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--root` | text | current directory | Atlas store root. |
| `--limit` | integer | `10` | Maximum hits. With `--scope mesh`, `0` means all hits. |
| `--engine` | `grep`, `bm25`, `nanograph` | — | Override the preferred engine (`ATLAS_RECALL_ENGINE`, `atlas-mesh.json` `recall.engine`, SCHEMA `query.search_engine`). `nanograph` is optional (macOS arm64) and falls back to `bm25`. |
| `--json` | flag | off | Machine-readable output. |
| `--include-exits` | flag | off | Include pages whose `kva` or `status` is `terminated`, `deprecated` or `superseded` (also via a `kva:terminated`-style token). |
| `--include-archived` | flag | off | Also search closed JDex IDs and `XX.09 Archive/` content. Raw evidence and staging are never searched. |
| `--fleet-policy` | file or `atlas://` URI | — | Explicit fleet policy source. Accepted for parity; JDex policy findings never block recall. |
| `--profile` | text | — | Request-scoped SCHEMA 2.0 recall profile. |
| `--allow-partial` | flag | off | SCHEMA 2.0: return incomplete corpus results (exit `1`). |
| `--scope` | `store`, `mesh` | `store` | `mesh` searches every Atlas in the project's `atlas-mesh.json`, fused with tiered RRF (`recall.scope`). |
| `--rrf-k` | N | `60` | Mesh scope only: RRF k, an integer 1–1000 (`recall.rrf_k`). |
| `--help` | flag | | Show help and exit. |

The other subcommands accept `--root` and `--json`. `validate` also takes `--config` (a recall JSON file to check instead of the store). `activate` takes `--profile` (default `atlas:ranked`).

## Behaviour

**Eligibility first.** Recall fails closed: before any body is opened, candidates are filtered through the eligibility set (computed fresh, or the compile-written manifest when it still matches). If eligibility cannot be established, recall exits `2` and returns nothing. Staging, `log.md`, raw evidence and exit pages are excluded by default.

**Engine choice.** `--engine` › `ATLAS_RECALL_ENGINE` › mesh store row `recall.engine` › mesh top-level `recall.engine` › SCHEMA `query.search_engine` (`bm25` only if exactly `bm25`, else `grep`). Unavailable engines fall back `nanograph` → `bm25` → `grep`, and the output carries a `driver_note`. `bm25` may write or refresh an FTS5 index under the project's `.atlas/indexes/fts5/<atlas-id>/`.

**Profile stores.** When SCHEMA 2.0 `recall.enabled` is true, the profile is authoritative: `--engine` is refused (exit `2`) and engine preferences are reported as ignored. Built-in profiles: `atlas:scan`, `atlas:ranked`, `atlas:ranked-graph`, `atlas:tgrep`.

**Mesh scope.** Each `ok` mesh member is searched in-process with its own engine and index; no combined index is built. Excluded, unmounted and invalid members are reported but never read. Pages with `sensitivity: restricted` leave each member's eligible set before ranking. Hits fuse by tier (all-words, grep or nanograph lists = tier 1; any-word retry = tier 2), then `rrf_score = Σ 1/(k + rank)`, then mesh row order and path. `--profile` and `--allow-partial` are refused with mesh scope (exit `2`). See [Mesh and privacy](/atlas/concepts/mesh-and-privacy/).

**Configuration writes.** `activate` and `disable` rewrite the `recall` block of the contract file under the store lock and validate the result; they require SCHEMA 2.0. `activate` sets `version: 1`, `enabled: true` and `preset`. `disable` only sets `enabled: false`. Nothing is committed.

**Deprecated.** `atlas recall index build` is `atlas index build` for the `--root` store, with a `deprecated_command` warning. The alias will be removed in a future release.

## Output

Single-store `--json` (engine path): `root`, `query`, `engine_requested`, `engine_source`, `engine_configured`, `engine_used` (`grep`, `sqlite-fts5`, `nanograph`), `warning`, `warnings`, `include_exits`, `count`, `hits`, `agentic_guidance` and `discipline` (grep only), plus `eligibility`, `driver_used`, `driver_note`, `score_orientation`, `ephemeral`, `fast_path`, `match`, `index_dir`, `index_location`, `generation`, `index_rebuilt` when they apply.

Hit keys (grep): `path`, `score`, `score_parts`, `title`, `type`, `terms`, `snippet`, `relates_to`, and `kva`, `status`, `work_id`, `growth`, `historical` when present. BM25 hits carry `score_orientation: lower_better` and `driver`.

Profile stores add `ok`, `neighbourhood` and a `recall` block (`preset`, `drivers`, `generation`, `corpus_digest`, `complete`, `limits`…). Mesh scope returns `scope`, `scope_source`, `rrf_k`, `rrf_k_source`, `project`, `query`, `limit`, `complete`, `count`, `hits` (`atlas_id`, `path`, `uri`, `title`, `member_rank`, `tier`, `rrf_score`, `engine_used`, `historical`) and `members`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Search completed (including "no hits"); configuration command succeeded. |
| `1` | Incomplete result: `--allow-partial` projection, or a mesh member errored. |
| `2` | Usage, contract, overlay or eligibility failure; `--engine` with `--profile` or on a profile store; profile flags with mesh scope; `validate` errors; lock held. |

## Examples

```text
$ atlas recall run "cache billing" --json --limit 2
{
  "query": "cache billing",
  "engine_requested": "grep",
  "engine_source": "default",
  "engine_used": "grep",
  "count": 1,
  "hits": [
    {
      "path": "decisions/cache-policy.memory.md",
      "score": 23,
      "score_parts": {"terms": 9, "title": 10, "description": 4, "work_id": 0},
      "title": "Cache policy for the billing API",
      "type": "decision",
      "terms": ["cache", "billing"],
      "relates_to": [{"path": "notes/alpha.memory.md", "kind": "context"}],
      "kva": "accepted", "status": "active", "work_id": "WRK-42"
    }
  ], …
}
```

(Trimmed: `root`, `snippet`, `warnings`, `agentic_guidance` and `discipline` omitted. Text output below omits the snippet line and the grep-mode agentic guidance block.)

```text
$ atlas recall run "type:decision kva:superseded"
1. decisions/old-cache.memory.md  score=1 [decision]
   title: Old cache approach
   kva=superseded

$ atlas recall run rotation --root <tmp>/project --scope mesh
example.org/docs-org/alpha-atlas notes/rotation.memory.md tier=1 Key rotation runbook
example.org/docs-org/beta-atlas notes/rotation-public.memory.md tier=1 Public rotation summary
example.org/docs-org/alpha-atlas notes/index.md tier=1 index
example.org/docs-org/beta-atlas notes/index.md tier=1 index
members (complete=true rrf_k=60): example.org/docs-org/alpha-atlas ok grep hits=2; example.org/docs-org/beta-atlas ok grep hits=2
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/search.py`
- `scripts/atlas_cli/commands/recall.py`
- `scripts/atlas_cli/core/recall.py`
- `scripts/atlas_cli/core/recall_config.py`
- `scripts/atlas_cli/core/mesh_recall.py`
- `scripts/atlas_cli/core/engine_preference.py`
- `scripts/atlas_cli/core/eligibility.py`

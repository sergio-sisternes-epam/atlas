---
title: atlas graph
description: Read-only structural lookups over relates_to edges and frontmatter — nodes, edges, neighbours, export and drivers.
---

`atlas graph` answers structural questions about a store: which pages have `field=value`, which edges point into or out of a page, what is within a few hops, and how to export the graph deterministically. It reads the same page projection as [atlas recall](/atlas/reference/cli/recall/) but ranks nothing. Every verb is read-only and needs no index. The only exception is the opt-in `neighbours --driver nanograph`, which may build a nanograph index under `<project>/.atlas/indexes/nanograph/<atlas-id>/`.

## Synopsis

```bash
atlas graph nodes [--root <store>] [--where field=value]... [--path <prefix>] [--include-exits] [--limit N] [--allow-partial] [--json]
atlas graph edges [--root <store>] (--from PAGE | --to PAGE | --all) [--kind K]... [--include-exits] [--allow-partial] [--json]
atlas graph neighbours PAGE [--root <store>] [--kind K]... [--direction in|out|both] [--hops 1..3] [--where field=value]...
                           [--max-nodes N] [--max-edges N] [--include-exits] [--allow-partial] [--driver native|nanograph] [--json]
atlas graph export --format json|nanograph --out <dir> [--root <store>] [--allow-partial] [--json]
atlas graph drivers [--root <store>] [--json]
```

## Arguments

| Argument | Command | Meaning |
|---|---|---|
| `PAGE` | `neighbours` | Store-relative path of the seed page. An unknown page exits `2`. |

## Options

| Option | Commands | Value / default | Meaning |
|---|---|---|---|
| `--root` | all | current directory | Atlas store root. |
| `--where` | `nodes`, `neighbours` | `field=value`, repeatable | Match top-level frontmatter; several are ANDed. On `neighbours` it filters returned nodes only — traversal passes through. |
| `--path` | `nodes` | text | Store-relative path prefix. |
| `--limit` | `nodes` | integer ≥ 1 | Maximum nodes. |
| `--from` / `--to` | `edges` | text | Edges authored by this page / targeting this path. |
| `--all` | `edges` | flag | Every edge in the store. |
| `--kind` | `edges`, `neighbours` | repeatable | Relation kind to report or traverse. |
| `--direction` | `neighbours` | `in`, `out`, `both`; default `both` | Traversal direction relative to each step. |
| `--hops` | `neighbours` | 1..3; default `1` | Breadth-first depth. |
| `--max-nodes` | `neighbours` | ≥ 1; default `200` | Node cap. |
| `--max-edges` | `neighbours` | ≥ 1; default `500` | Edge cap. |
| `--driver` | `neighbours` | `native`, `nanograph`; default `native` | Traversal driver. `nanograph` is optional (macOS arm64) and falls back to native. |
| `--format` | `export` | `json`, `nanograph`; required | Export format. |
| `--out` | `export` | directory; required | Output directory, which must be outside the store. |
| `--include-exits` | `nodes`, `edges`, `neighbours` | flag | Include pages whose `kva`/`status` is `terminated`, `deprecated` or `superseded`. |
| `--allow-partial` | `nodes`, `edges`, `neighbours`, `export` | flag | Report an incomplete corpus (exit `1`) instead of failing on projection errors. |
| `--json` | all | flag | Machine-readable output. |
| `--help` | all | | Show help and exit. |

## Behaviour

- **Data source.** If a published recall generation has a corpus digest that matches the tree, pages come from it (`fast_path: true`, with `generation`, `index_dir` and `index_location` set). Otherwise the tree is projected in memory. `log.md`, staging, `templates/`, `.atlas/`, `.atlas-index/`, `schema.d/` and `mesh/` are excluded.
- **Exit-state rule.** Exit-state pages, and the edges that touch them, are hidden unless you pass `--include-exits` or a `--where kva=<exit>`/`status=<exit>`. A seed or `--from`/`--to` page that is in an exit state is refused (exit `2`). Only `--include-exits` lifts that refusal. Exports always include every page.
- **Edges** keep their authored direction: the page that holds `relates_to` is `from`. `resolved` is true when the target is an eligible page. `atlas://` targets are marked `external: true`. Unresolved edges are always reported.
- **Neighbours** is breadth-first and cycle-safe. Only resolved page-to-page edges are traversed. Each node and edge appears once, at its smallest hop. `truncated: true` means a cap was hit. If nanograph can't run, the command uses native traversal, sets `driver_note`, and still exits `0`.
- **Export** creates `--out` if it is missing. Output is byte-identical across runs on the same tree. `json` writes `graph.json`. `nanograph` writes `schema.pg`, `seed.jsonl` and `export-receipt.json` (nanograph schema grammar 1.3.0).
- **Drivers** lists the registry (`sqlite-fts5`, `native-graph`, `nanograph`), the platform matrix and what this machine can detect. The platform comes only from `sys.platform` and `platform.machine()`. nanograph is located via `ATLAS_NANOGRAPH_BIN` or `PATH` and must be version 1.3.0 or later.

## Output

Every JSON payload carries `ok`, `root`, `verb`, `generation`, `corpus_digest`, `fast_path`, `complete` and `count`, plus `omitted` (when partial), `warnings`, `index_dir` and `index_location`. Each verb adds its own keys:

| Verb | Keys |
|---|---|
| `nodes` | `nodes` (`path`, `type`, `title`, `fields`, plus `kva`/`status`/`work_id`/`growth` when set), `truncated` |
| `edges` | `edges` (`from`, `to`, `kind`, `resolved`, `external`) |
| `neighbours` | `seed`, `direction`, `hops`, `nodes` (+`hop`), `edges` (+`direction`, `hop`), `truncated`, `driver_used`, `driver_note` |
| `export` | `format`, `out`, `files`, and for nanograph `edges`, `unresolved`, `nanograph_schema_grammar` |
| `drivers` | `platform`, `drivers[]`, `matrix[]` |

Text mode prints one line per node (`path<TAB>type<TAB>title`) or per edge (`from -[kind]-> to`), then `# count=N fast_path=…`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Complete result. |
| `1` | `--allow-partial` and the corpus was incomplete (`complete: false`). |
| `2` | Projection error without `--allow-partial`; unknown or exit-state seed; malformed `--where`; `--out` inside the store; `edges` without `--from`/`--to`/`--all`, or `--all` combined with them; Click range errors (stderr, no JSON). |

## Examples

```text
$ atlas graph nodes --where type=decision
decisions/cache-policy.memory.md	decision	Cache policy for the billing API	kva=accepted status=active
# count=1 fast_path=true

$ atlas graph edges --all
decisions/cache-policy.memory.md -[context]-> notes/alpha.memory.md
# count=1 fast_path=true

$ atlas graph neighbours decisions/old-cache.memory.md
atlas graph neighbours — FAIL: starting page decisions/old-cache.memory.md is in exit state superseded; pass --include-exits to traverse from it
[exit 2]

$ atlas graph drivers
platform: linux-x86_64
sqlite-fts5	built-in	bm25_search	platforms=all default=bm25_search	available=true (ok)
native-graph	built-in	graph_traversal	platforms=all default=graph_traversal	available=true (ok)
nanograph	external	bm25_search,graph_traversal	platforms=darwin-arm64	available=false (unavailable on linux-x86_64)
```

```bash
atlas graph export --format json --out ../graph-out
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/graph.py`
- `scripts/atlas_cli/core/graph.py`
- `scripts/atlas_cli/core/driver_overlay.py`
- `references/graph.md`
- `references/drivers.md`

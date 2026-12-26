---
title: atlas graph
description: Read-only structural lookups over relates_to edges and frontmatter — nodes, edges, neighbours, export and drivers.
---

`atlas graph` answers structural questions about a store: which pages have `field=value`, which edges point into or out of a page, what is within a few hops, and how to export the graph deterministically. It reads the same nonraw page projection as [atlas recall](/atlas/reference/cli/recall/) but ranks nothing. Every verb is read-only and needs no index. The only exception is the opt-in `neighbours --driver nanograph`, which may build a nanograph index under `.atlas/indexes/nanograph/ATLAS-ID/` in the project.

Graph is a per-store structural view, not a recall result. It does not apply recall's eligibility rules or its redaction: see [What graph shows compared with recall](#what-graph-shows-compared-with-recall) before you share any output.

## Synopsis

```text
atlas graph nodes [--root STORE] [--where FIELD=VALUE]... [--path PREFIX] [--include-exits] [--limit N] [--allow-partial] [--json]
atlas graph edges [--root STORE] (--from PAGE | --to TARGET | --from PAGE --to TARGET | --all) [--kind K]... [--include-exits] [--allow-partial] [--json]
atlas graph neighbours PAGE [--root STORE] [--kind K]... [--direction in|out|both] [--hops 1..3] [--where FIELD=VALUE]...
                           [--max-nodes N] [--max-edges N] [--include-exits] [--allow-partial] [--driver native|nanograph] [--json]
atlas graph export --format json|nanograph --out DIR [--root STORE] [--allow-partial] [--json]
atlas graph drivers [--root STORE] [--json]
```

`atlas` here is the [shorthand](/atlas/getting-started/install/#a-shorter-command) for `python3 "$ATLAS_SKILL/scripts/atlas.py"`.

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
| `--from` / `--to` | `edges` | text | Edges authored by this page / pointing at this target. Pass both to get the edges from one page to one target. `--from` must be a page in the store; `--to` may be any target text, including a path that does not exist or an `atlas://` URI, so it also finds unresolved edges. |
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
- **Edges** keep their authored direction: the page that holds `relates_to` is `from`, and `to` is the target exactly as authored (normalised). `resolved` is true only when the target is a page in this store's projection. The `external` key appears, set to `true`, only on `atlas://` targets, which are never resolved; it is absent on every other edge. Unresolved edges, including targets that do not exist or point at raw captures, are always reported.
- **Neighbours** is breadth-first and cycle-safe. Only resolved page-to-page edges are traversed. Each node and edge appears once, at its smallest hop. `truncated: true` means a cap was hit. With `--driver nanograph`, `truncated` is also set when the driver stops at its own work budget or deadline, and `driver_note` says which. If nanograph can't run, the command uses native traversal, sets `driver_note`, and still exits `0`.
- **Export** creates `--out` if it is missing and refuses a directory inside the store. Output is byte-identical across runs on the same tree. `json` writes `graph.json` (`version`, `corpus_digest`, `nodes` with every top-level frontmatter field plus `description`, and every edge). `nanograph` writes `schema.pg`, `seed.jsonl` and `export-receipt.json` (nanograph schema grammar 1.3.0); `seed.jsonl` holds each page's full body, and the receipt lists every unresolved edge. Exports ignore the exit-state rule and include every page in the projection.
- **Drivers** lists the registry (`sqlite-fts5`, `native-graph`, `nanograph`), the platform matrix and what this machine can detect. The platform comes only from `sys.platform` and `platform.machine()`. nanograph is located via `ATLAS_NANOGRAPH_BIN` or `PATH` and must be version 1.3.0 or later.

## What graph shows compared with recall

| Material | `recall run` (store scope) | `recall run --scope mesh` | `atlas graph` |
|---|---|---|---|
| Raw captures (`.raw.md`, `type: raw`) and staging | Never searched | Never searched | Never a node, but a `relates_to` path to a capture appears verbatim as an unresolved edge target |
| Evidence paths in snippets, titles and relation previews | Replaced by `[redacted]` or omitted | Replaced by `[redacted]` or omitted | Not redacted: `edges`, `neighbours` and exports print targets as authored |
| `sensitivity: restricted` pages | Returned | Never returned | Listed, queryable with `--where`, and exported with full metadata |
| Closed JDex IDs and `XX.09 Archive/` content | Only with `--include-archived` | Only with `--include-archived` | Always listed and exported |
| Exit-state pages (`terminated`, `deprecated`, `superseded`) | Only with `--include-exits` | Only with `--include-exits` | Hidden from `nodes`, `edges` and `neighbours` unless asked for; always exported |
| Other stores in the mesh | Not read | Read, one result list | Not read; `atlas://` targets are shown as `external` edges |

:::danger[Exports are not filtered]
`atlas graph export` writes the whole nonraw projection of the store, including restricted pages, archived and closed-ID pages, exit-state pages, and every unresolved target (which can name raw captures). The `json` format carries every page's frontmatter and description. The `nanograph` format also carries every page's full body. Treat an export as a copy of the store's content: write it only to a directory with the same access controls as the store, never into a shared, synced or published location, and delete it when you are done.
:::

## Output

The query verbs (`nodes`, `edges`, `neighbours`) and `export` share these JSON keys: `ok`, `root`, `verb`, `generation`, `corpus_digest`, `fast_path`, `complete` and `count`, plus `omitted` (when partial), `warnings`, and `index_dir` and `index_location` when pages came from a published generation. Each adds its own keys:

| Verb | Keys |
|---|---|
| `nodes` | `nodes` (`path`, `type`, `title`, `fields`, plus `kva`/`status`/`work_id`/`growth` when set), `truncated` |
| `edges` | `edges` (`from`, `to`, `kind`, `resolved`, and `external` on `atlas://` targets only) |
| `neighbours` | `seed`, `direction`, `hops`, `nodes` (+`hop`), `edges` (+`direction`, `hop`), `truncated`, `driver_used`, `driver_note` |
| `export` | `format`, `out`, `files`, and for nanograph `edges`, `unresolved` (a count), `nanograph_schema_grammar` |

`drivers` has its own payload and none of the shared corpus keys: `ok`, `root`, `verb`, `platform` (`label`, `machine`, `sys_platform`), `defaults`, `drivers[]` (`id`, `capabilities`, `default_for`, `detect`, `external`, `platforms`, `index_dir`, `index_location`) and `matrix[]` (`platform`, `machine`, `external`, `planned`). It always exits `0`.

Text mode prints one line per node (`path<TAB>type<TAB>title`) or per edge (`from -[kind]-> to`, followed by `unresolved` or `external` when they apply), then `# count=N fast_path=…`. `export` prints the files it wrote.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Complete result. |
| `1` | `--allow-partial` and the corpus was incomplete (`complete: false`). |
| `2` | Projection error without `--allow-partial`; unknown or exit-state seed or `--from` page; exit-state `--to` page without `--include-exits`; malformed `--where`; `--out` inside the store; `edges` without `--from`/`--to`/`--all`, or `--all` combined with them; Click range errors (stderr, no JSON). |

## Examples

These were captured on a standalone copy of a SCHEMA 1.0 store, outside any project, with one restricted page, one archived page under `10 Projects/10.09 Archive/`, a `relates_to` entry naming a raw capture and one `atlas://` relation. Paths are shortened to `<scratch>`.

```text
$ atlas graph nodes --root .
10 Projects/10.09 Archive/index.md	index	index
10 Projects/10.09 Archive/old rotation.memory.md	memory	Old rotation schedule
10 Projects/10.11 Alpha/index.md	index	index
10 Projects/10.11 Alpha/rotation plan.memory.md	memory	Rotation plan
10 Projects/index.md	index	index
index.md	-	index
notes/index.md	index	index
notes/rotation-secret.memory.md	memory	Rotation secrets inventory
notes/rotation.memory.md	memory	Key rotation runbook
# count=9 fast_path=false

$ atlas graph edges --all --root .
notes/rotation-secret.memory.md -[derived_from]-> 10 Projects/10.11 Alpha/rotation call.raw.md unresolved
notes/rotation-secret.memory.md -[relates]-> notes/rotation.memory.md
notes/rotation.memory.md -[relates]-> atlas://example.org/example-org/beta-atlas/notes/rotation-public.memory.md external
# count=3 fast_path=false

$ atlas graph nodes --where sensitivity=restricted --root .
notes/rotation-secret.memory.md	memory	Rotation secrets inventory
# count=1 fast_path=false
```

The archived page, the restricted page and the raw capture path all appear, although default recall would not show them. `--from` and `--to` combine. This run is on the original store inside its project, where a published FTS5 generation is fresh, so `fast_path` is `true` and the index location is reported:

```text
$ atlas graph edges --from notes/rotation.memory.md --to atlas://example.org/example-org/beta-atlas/notes/rotation-public.memory.md --root alpha --json
```

```json
{
  "complete": true,
  "corpus_digest": "d49bc4327d52c710e24cc32fe9fa24246f87ec91b916294be294f6f20c012d00",
  "count": 1,
  "edges": [
    {
      "external": true,
      "from": "notes/rotation.memory.md",
      "kind": "relates",
      "resolved": false,
      "to": "atlas://example.org/example-org/beta-atlas/notes/rotation-public.memory.md"
    }
  ],
  "fast_path": true,
  "generation": "20261226T032221-f009794e",
  "index_dir": ".atlas/indexes/fts5/example.org/example-org/alpha-atlas",
  "index_location": {
    "atlas_id": "example.org/example-org/alpha-atlas",
    "id_source": "mesh",
    "mode": "mesh"
  },
  "ok": true,
  "root": "<project>/alpha",
  "verb": "edges"
}
```

Export refuses a destination inside the store, and the nanograph export reports its unresolved edges:

```text
$ atlas graph export --format json --out ./x --root .
atlas graph export — FAIL: --out <scratch>/store/x is inside the store root; choose a directory outside it
[exit 2]

$ atlas graph export --format json --out ../out-json --root .
<scratch>/out-json/graph.json
# count=9 fast_path=false
```

Excerpt of `atlas graph export --format nanograph --out ../out-ng --root . --json`:

```json
{
  "complete": true,
  "count": 9,
  "edges": 2,
  "fast_path": false,
  "files": ["export-receipt.json", "schema.pg", "seed.jsonl"],
  "format": "nanograph",
  "generation": null,
  "nanograph_schema_grammar": "1.3.0",
  "unresolved": 1,
  "verb": "export"
}
```

```text
$ atlas graph drivers
platform: linux-x86_64
sqlite-fts5	built-in	bm25_search	platforms=all default=bm25_search	available=true (ok)
native-graph	built-in	graph_traversal	platforms=all default=graph_traversal	available=true (ok)
nanograph	external	bm25_search,graph_traversal	platforms=darwin-arm64	available=false (unavailable on linux-x86_64)
# matrix
darwin-arm64	external: nanograph: supported
darwin-x86_64	external: none planned: none
linux-x86_64	external: none planned: none
linux-aarch64	external: none planned: none
win32-AMD64	external: none planned: none
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/graph.py`
- `scripts/atlas_cli/core/graph.py`
- `scripts/atlas_cli/core/driver_overlay.py`
- `scripts/atlas_cli/core/projection.py`
- `scripts/atlas_cli/core/drivers/nanograph.py`
- `references/graph.md`
- `references/drivers.md`

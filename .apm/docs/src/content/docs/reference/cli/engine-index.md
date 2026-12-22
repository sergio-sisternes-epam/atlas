---
title: atlas index
description: Set, inspect and build the preferred recall engine (grep, bm25, nanograph) and its derived indexes.
---

`atlas index` manages the **preferred recall engine** for stores mounted in a project, and the derived indexes those engines read. The preference lives in the project's `atlas-mesh.json` as `recall.engine`, either on one store row or at the top level as the project default. Indexes are written under the project's `.atlas/indexes/<type>/<atlas-id>/` and never committed. This is separate from SCHEMA 2.0 recall profiles, which [atlas recall](/atlas/reference/cli/recall/) manages. When a profile is enabled it is authoritative, and engine preferences are reported as ignored.

## Synopsis

```bash
atlas index set grep|bm25|nanograph [--root <dir>] [--store <atlas-id> | --default] [--build] [--json]
atlas index unset [--root <dir>] [--store <atlas-id> | --default] [--json]
atlas index show  [--root <dir>] [--store <atlas-id>] [--json]
atlas index status [--root <dir>] [--json]
atlas index build [--root <dir>] [--store <atlas-id> | --all] [--force] [--json]
```

## Arguments

| Argument | Command | Meaning |
|---|---|---|
| `grep\|bm25\|nanograph` | `set` | Engine to record. Case-insensitive; any other value exits `2`. |

## Options

| Option | Commands | Meaning |
|---|---|---|
| `--root TEXT` | all | Store or project directory (default: current directory). |
| `--store TEXT` | `set`, `unset`, `show`, `build` | Atlas id of a store row in the project's `atlas-mesh.json`. Any spelling that normalises to it is accepted. |
| `--default` | `set`, `unset` | Set or remove the project-wide default for all Atlases in the project. |
| `--build` | `set` | Build or refresh the affected indexes now. |
| `--all` | `build` | Every mounted store in the project. |
| `--force` | `build` | Rebuild even when the index is fresh. |
| `--json` | all | Machine-readable output. |
| `--help` | all | Show help and exit. |

`--store` with `--default`, or `--store` with `--all`, exits `2`.

## Behaviour

**Target resolution.** `--root` may be a store or a project. Without `--store`, the store at `--root` is used. If `--root` is not a store and the mesh has exactly one row, that row is selected (`selected: only_mesh_row`). Otherwise the command fails with `store_required` (when a mesh exists) or `not_a_store` (when it doesn't), and the message lists the known ids. A `--root` that doesn't exist fails with `root_not_found`.

**Precedence.** `--engine` on `recall run` › `ATLAS_RECALL_ENGINE` › store row › project default › built-in default from SCHEMA `query.search_engine`. `set` adds an `env_overrides` info item when `ATLAS_RECALL_ENGINE` is set. When it sets the project default, it lists the stores that keep their own engine. On a profile store, a non-`bm25` value is reported as ignored.

**Writes.** `set` and `unset` rewrite `atlas-mesh.json` under the mesh lock (`atlas-mesh.json.lock`). Nothing is committed. `unset` never deletes index files and prints a note saying where they are. `build`, and `set --build`, publish into `.atlas/indexes/` and ensure the git `info/exclude` rules for `/.atlas/indexes/` and `/.atlas-index/`.

**Build.** For each store the result is one of `built`, `fresh`, `no_index_needed` (grep, including after fallback), `skipped` (store not mounted) or `failed`. Profile stores publish their profile's FTS5 generation. Other stores build for the effective engine after fallback (`nanograph` → `bm25` → `grep`). An unavailable engine adds an `engine_unavailable_here` warning to `set`.

**Read-only.** `show` and `status` never write. `show` reports every configuration level, the winner, the effective engine and driver, any fallback, the index directory and its freshness, and the ignore status. `status` reports one row per mesh store, or the standalone store.

## Output

| Command | `--json` keys |
|---|---|
| `set`, `unset` | `ok`, `changed`, `target`, `previous`, `value`, `mesh_file`, `project`, and `note`, `warnings`, `info`, `builds` when they apply |
| `show` | `ok`, `mesh_file`, `store_id`, `root`, `mounted`, `path`, `levels` (`env`, `store`, `project`, `default`), `engine_requested`, `engine_source`, `origin`, `profile`, `engine_effective`, `driver_used`, `preference_ignored`, `fallback`, `index`, `ignore` |
| `status` | `ok`, `mode` (`mesh` or `standalone`), `project`, `mesh_file`, `current_store`, `default`, `ignore`, `stores[]` (`store_id`, `path`, `mounted`, `configured`, `configured_source`, `engine_effective`, `profile`, `freshness`, `generation`, `index_dir`, …) |
| `build` | `ok`, `root`, the single store's result fields (`status`, `engine_effective`, `driver`, `generation`, `index_dir`, `rebuilt`, `info`, …) and `stores[]`; with `--all`, `project`, `mesh_file` and `stores[]` |

Errors are `{"ok": false, "error": …, "code"?, "hint"?, "known_ids"?}`. In text mode they go to stderr as `atlas index — error: …`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success; `show`/`status` found no errors; every build succeeded. |
| `1` | `build` or `set --build` had a failed build; `show`/`status` report a store or schema error. |
| `2` | Usage or location error: invalid engine, mutually exclusive flags, `root_not_found`, `not_a_store`, `store_required`, `unknown_store`, unreadable mesh file, write failure. |

## Examples

```text
$ atlas index set bm25 --root .atlas/github.com/example-org/example-atlas --build
atlas-mesh.json: store github.com/example-org/example-atlas recall.engine (unset) -> bm25
build github.com/example-org/example-atlas: bm25 fresh (not rebuilt) generation=20261222T124020-4a42b02c index=.atlas/indexes/fts5/github.com/example-org/example-atlas

$ atlas index status
project default: - (atlas-mesh.json)
ID                                    MOUNTED  CONFIGURED    EFFECTIVE  FRESHNESS  INDEX
github.com/example-org/example-atlas  yes      bm25 (store)  bm25       fresh      .atlas/indexes/fts5/github.com/example-org/example-atlas
ignore: ok

$ atlas index unset --store github.com/example-org/example-atlas
atlas-mesh.json: store github.com/example-org/example-atlas recall.engine bm25 -> (unset)
note: index files are not deleted; .atlas/indexes/<type>/github.com/example-org/example-atlas/ can be deleted by hand if no longer needed

$ atlas index set fast
atlas index — error: engine 'fast' is not allowed; allowed values: grep, bm25, nanograph
[exit 2]
```

See [atlas-mesh.json](/atlas/reference/atlas-mesh-json/) for the `recall` block and [Environment](/atlas/reference/environment/) for `ATLAS_RECALL_ENGINE`.

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/index.py`
- `scripts/atlas_cli/core/engine_preference.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/core/index_location.py`
- `scripts/atlas_cli/core/ignore_guard.py`

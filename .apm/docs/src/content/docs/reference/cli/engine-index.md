---
title: atlas index
description: Set, inspect and build the preferred recall engine (grep, bm25, nanograph) and its derived indexes.
---

`atlas index` manages the **preferred recall engine** for stores mounted in a project, and the derived indexes those engines read. The preference lives in the project's `atlas-mesh.json` as `recall.engine`, either on one store row or at the top level as the project default. Indexes are written under `.atlas/indexes/TYPE/ATLAS-ID/` below the index root and are kept out of Git by ignore rules, never committed. For a mounted store the index root is the project that lists it. For a standalone store it is the store's Git top level, so the index sits inside the store's own checkout, excluded through `.git/info/exclude` (see [Index locations](#index-locations)). This is separate from SCHEMA 2.0 recall profiles, which [atlas recall](/atlas/reference/cli/recall/) manages. When a profile is enabled it is authoritative, and engine preferences are reported as ignored.

## Synopsis

```text
atlas index set grep|bm25|nanograph [--root DIR] [--store ATLAS-ID | --default] [--build] [--json]
atlas index unset  [--root DIR] [--store ATLAS-ID | --default] [--json]
atlas index show   [--root DIR] [--store ATLAS-ID] [--json]
atlas index status [--root DIR] [--json]
atlas index build  [--root DIR] [--store ATLAS-ID | --all] [--force] [--json]
```

`atlas` here is the [shorthand](/atlas/getting-started/install/#a-shorter-command) for `python3 "$ATLAS_SKILL/scripts/atlas.py"`.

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

**Target resolution.** `--root` (default: the current directory) may be a store or a project. A `--root` that doesn't exist fails with `root_not_found`. The project is the nearest `atlas-mesh.json` at or above `--root`. A store matches a mesh row only when the row's `path` resolves to exactly that directory, so a pathless row or a row with `subpath` never matches the store you point `--root` at. Each subcommand falls back differently:

| Subcommand | `--store ATLAS-ID` | Without `--store` |
|---|---|---|
| `set`, `unset` | The listed row. `--default` targets the project default instead. | The mesh row whose `path` is `--root`. There is no single-row or standalone fallback: anything else fails with `store_required` (the message lists the known ids and suggests `--store` or `--default`), or, with no mesh at all, says the store has no row in any `atlas-mesh.json`. |
| `show`, `build` | The listed row. | The mesh row whose `path` is `--root`; else, if `--root` is a store, that store as a standalone store (id from `origin` or a `local/` id); else, if the mesh has exactly one row, that row (`selected: only_mesh_row`); else `store_required` (mesh) or `not_a_store` (no mesh). |
| `build --all` | Not allowed with `--store` (exit `2`). | Every row in the project's mesh. Needs a mesh. |
| `status` | Not accepted. | Every row in the project's mesh, or the standalone store at `--root` when there is no mesh. |

`--store` takes any spelling that normalises to a listed id. If the exact id is not listed, a case-insensitive match is accepted when exactly one row matches; otherwise the command fails with `unknown_store` and `known_ids`.

**Rows without a usable path.** `atlas index` locates every row by its `path` alone. A pathless row is treated as not mounted (it is never looked for under `.atlas/ATLAS-ID/`) and `subpath` is not appended. So `build` and `build --all` report a pathless row as `skipped: store not mounted`, and a `subpath` row is checked at the outer `path`, usually failing because no store contract is found there. [Federated recall](/atlas/guides/federated-recall/) handles both row forms and applies their `recall.engine`. Store-scope recall of such a store does not match its row, so it treats it as a standalone store and ignores the row's preference. To manage a store's engine with `atlas index`, list it with an explicit `path` to the store root and no `subpath`.

**Configuration errors.** An invalid `recall.engine` value or an unknown key inside a `recall` block makes `show`, single-store `build` and store-scope `recall run` exit `2`, with the file, the store id (or `project default`) and the allowed values in the message. `status` and `build --all` report the error on the affected row and exit `1`. To repair an invalid value, run `atlas index set` or `atlas index unset` for that row or the default: they rewrite the value without resolving it. `set` refuses to write a block that has an unknown key (`…; not modified`), and `unset` leaves the unknown key in place, so remove unknown keys by hand.

**Precedence.** `--engine` on `recall run` › `ATLAS_RECALL_ENGINE` › store row › project default › built-in default (`bm25` when SCHEMA `query.search_engine` is `bm25`, otherwise `grep`). The store-row and project levels apply only when the store matches a mesh row by `path`, or when mesh-scope recall reads it as a member. `set` adds an `env_overrides` info item when `ATLAS_RECALL_ENGINE` is set. When it sets the project default, it lists the stores that keep their own engine. On a profile store, a non-`bm25` value is reported as ignored.

**Writes.** `set` and `unset` rewrite `atlas-mesh.json` under the mesh lock (`atlas-mesh.json.lock`). Nothing is committed. `unset` never deletes index files and prints a note saying where they are. `build`, and `set --build`, publish into `.atlas/indexes/` and add the ignore rule for the index directory to Git's local `info/exclude` (only `info/exclude` is ever written). If that fails, the output says to add the rule to `.gitignore` or `info/exclude` yourself.

**Build.** For each store the result is one of `built`, `fresh`, `no_index_needed` (grep, including after fallback), `skipped` (store not mounted) or `failed`. Profile stores publish their profile's FTS5 generation. Other stores build for the effective engine after fallback (`nanograph` → `bm25` → `grep`, when the nanograph driver is unavailable or SQLite lacks FTS5). An unavailable engine adds an `engine_unavailable_here` warning to `set`. `set --default --build` builds every row that has no engine of its own. `set --build` and `build` exit `1` if any build fails, but `set` has already rewritten `atlas-mesh.json` by then.

**Read-only.** `show` and `status` never write. `show` reports every configuration level, the winner, the effective engine and driver, any fallback, the index directory and its freshness, and the ignore status. `status` reports one row per mesh store, or the standalone store.

## Index locations

| Store | Index root | Atlas id in the path |
|---|---|---|
| Matched by a mesh row's `path` | The directory holding that `atlas-mesh.json` | The row's `id` |
| Standalone, at its Git top level with an `origin` | The store's own Git top level, so `.atlas/indexes/` is inside the store checkout and excluded through `.git/info/exclude` | Normalised from `origin` |
| Standalone, anywhere else | The enclosing Git top level, or the store directory itself outside Git | A `local/` id derived from the directory |
| Any of these with `ATLAS_INDEX_ROOT` set | That absolute path | Unchanged |

The eligibility manifest that `atlas compile` publishes is placed differently: it never goes inside the store, so when the index root is the store itself it moves to the store's parent directory. See [Compile and recall](/atlas/concepts/compile-and-recall/#what-compile-writes) and [Environment](/atlas/reference/environment/) for `ATLAS_INDEX_ROOT`.

## Output

| Command | `--json` keys |
|---|---|
| `set`, `unset` | `ok`, `changed`, `target`, `previous`, `value`, `mesh_file`, `project`, and `note`, `warnings`, `info`, `builds` when they apply |
| `show` | `ok`, `mesh_file`, `selected` (when the only mesh row was picked), `store_id`, `root`, `mounted`, `path`, `levels` (`env`, `store`, `project`, `default`), `engine_requested`, `engine_source`, `origin`, `profile`, `engine_effective`, `driver_used`, `preference_ignored`, `fallback`, `index`, `ignore` |
| `status` | `ok`, `mode` (`mesh` or `standalone`), `project`, `mesh_file`, `current_store`, `default`, `ignore`, `stores[]` (`store_id`, `path`, `mounted`, `configured`, `configured_source`, `engine_effective`, `profile`, `freshness`, `generation`, `index_dir`, …) |
| `build` | `ok`, `root`, `selected` when the only mesh row was picked, the single store's result fields (`status`, `engine_effective`, `driver`, `generation`, `index_dir`, `rebuilt`, `info`, …) and `stores[]`; with `--all`, `project`, `mesh_file` and `stores[]` |

Errors are `{"ok": false, "error": …, "code"?, "hint"?, "known_ids"?}`. In text mode they go to stderr as `atlas index — error: …`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success; `show`/`status` found no errors; every build succeeded or was skipped. |
| `1` | `build`, `build --all` or `set --build` had a failed build (with `--all`, an invalid preference on a row counts as a failed build); `show` reports a schema error; `status` reports any store with an error. |
| `2` | Usage, location or configuration error: invalid engine, mutually exclusive flags, `root_not_found`, `not_a_store`, `store_required`, `unknown_store`, unreadable `atlas-mesh.json`, write failure, or an invalid preference for the single store `show` or `build` resolves. |

## Examples

These were captured in a project whose `atlas-mesh.json` lists three stores with explicit paths: `alpha` and `beta` are mounted, and `gamma` is listed but not on disk. Paths are shortened to `<project>`.

```text
$ atlas index status --root .
project default: - (atlas-mesh.json)
ID                                   MOUNTED  CONFIGURED   EFFECTIVE  FRESHNESS        INDEX
example.org/example-org/alpha-atlas  yes      - (default)  grep       no index needed  -
example.org/example-org/beta-atlas   yes      - (default)  grep       no index needed  -
example.org/example-org/gamma-atlas  no       - (default)  grep       n/a              -
ignore: ok

$ atlas index set bm25 --root .
atlas index — error: <project> is not a store listed in <project>/atlas-mesh.json; pass --store <atlas-id> (known ids: example.org/example-org/alpha-atlas, example.org/example-org/beta-atlas, example.org/example-org/gamma-atlas) or --default
[exit 2]

$ atlas index set bm25 --store example.org/example-org/alpha-atlas --root . --build
atlas-mesh.json: store example.org/example-org/alpha-atlas recall.engine (unset) -> bm25
build example.org/example-org/alpha-atlas: bm25 built generation=20261226T032221-f009794e index=.atlas/indexes/fts5/example.org/example-org/alpha-atlas

$ atlas index show --root alpha
store: example.org/example-org/alpha-atlas (alpha)
  ATLAS_RECALL_ENGINE: -
  store row:        bm25
  project default:  -
  built-in default: grep
requested: bm25 (source: store; <project>/atlas-mesh.json (store example.org/example-org/alpha-atlas))
effective: bm25 (driver sqlite-fts5)
index: .atlas/indexes/fts5/example.org/example-org/alpha-atlas fresh generation=20261226T032221-f009794e digest=d49bc4327d52
ignore: ok

$ atlas index build --all --root .
example.org/example-org/alpha-atlas: bm25 fresh (not rebuilt) generation=20261226T032221-f009794e index=.atlas/indexes/fts5/example.org/example-org/alpha-atlas
example.org/example-org/beta-atlas: grep — no index needed (grep)
example.org/example-org/gamma-atlas: skipped: store not mounted
```

`show` at the project root fails because the mesh has more than one row:

```text
$ atlas index show --root .
atlas index — error: <project> is a project root, not a store; pass --store <atlas-id> (known: example.org/example-org/alpha-atlas, example.org/example-org/beta-atlas, example.org/example-org/gamma-atlas) or run `atlas index status` for every store
hint: run `atlas index show --store <atlas-id>` for one store or `atlas index status` for every store
[exit 2]
```

An invalid preference in a different project (store `example.org/example-org/p1-atlas`, row `"recall": {"engine": "fast"}`) blocks `show`, and `set` repairs it:

```text
$ atlas index show --root .atlas/example.org/example-org/p1-atlas
atlas index — error: <project>/atlas-mesh.json: store example.org/example-org/p1-atlas: recall.engine 'fast' is not allowed; allowed values: grep, bm25, nanograph
[exit 2]

$ atlas index set grep --root .atlas/example.org/example-org/p1-atlas
atlas-mesh.json: store example.org/example-org/p1-atlas recall.engine fast -> grep
```

`unset` leaves the index files in place. The note prints `<type>` literally:

```text
$ atlas index unset --store example.org/example-org/alpha-atlas --root .
atlas-mesh.json: store example.org/example-org/alpha-atlas recall.engine bm25 -> (unset)
note: index files are not deleted; .atlas/indexes/<type>/example.org/example-org/alpha-atlas/ can be deleted by hand if no longer needed
```

See [atlas-mesh.json](/atlas/reference/atlas-mesh-json/) for the `recall` block and [Environment](/atlas/reference/environment/) for `ATLAS_RECALL_ENGINE`.

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/index.py`
- `scripts/atlas_cli/core/engine_preference.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/core/index_location.py`
- `scripts/atlas_cli/core/ignore_guard.py`

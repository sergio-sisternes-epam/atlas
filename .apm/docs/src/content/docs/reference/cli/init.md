---
title: atlas init
description: Write a first CONTRACT.json, the default templates, index.md and log.md into a store root.
---

`atlas init` scaffolds the local files of a new Atlas store: the single root contract file `CONTRACT.json`, a `templates/` folder copied from the skill, and starter `index.md` and `log.md` pages. It only touches the local filesystem. It does not create a Git repository, a branch, a submodule or a mesh row — bootstrapping a store in a project is [`atlas store init`](/atlas/reference/cli/store/), which calls `atlas init` internally.

## Synopsis

```text
atlas init [--root <store>] [--force] [--schema-version 1.0|2.0] [--json]
```

## Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--root` | path | current directory | Atlas store root. Created if missing. |
| `--force` | flag | off | Overwrite an existing contract file, `index.md` and `log.md`. |
| `--json` | flag | off | Machine-readable output. |
| `--schema-version` | `1.0` or `2.0` | `1.0` | SCHEMA envelope version. `2.0` turns on strict contract validation and adds a disabled `recall` block. See [SCHEMA 1.0 and 2.0](/atlas/reference/contract/#schema-10-and-20). |
| `--help` | flag | | Show help and exit. |

## Behaviour

1. Resolves `--root` (or the current directory) and creates it if needed.
2. Refuses if `CONTRACT.json`, or the older contract file name described in [Upgrade a store](/atlas/guides/upgrade-a-store/#accepted-contract-shapes), is a symlink at the root, even with `--force`: `CONTRACT.json is a symlink; refusing to write through it`.
3. Refuses if the root already has a contract file of either name and `--force` is not set. The message always reads `CONTRACT.json already exists; pass --force to overwrite`.
4. Refuses any `--schema-version` other than `1.0` or `2.0`.
5. With `--force` on a store that already has a contract, takes the shared store lock (`.atlas-upgrade.lock`, tag `init-force`) so a concurrent `atlas schema upgrade` or other contract writer cannot race the rewrite. If the lock is held, the command exits `2`. If a later step fails, the lock is left in place for an operator to check the store.
6. Writes `CONTRACT.json` directly, not through a temporary file. With `--force` it then removes an older contract file, if there is one.
7. Copies every `references/templates/*.md` from the installed skill into `templates/` in the store, overwriting same-named files even without `--force`.
8. Writes `index.md` (`# <atlas-id>` and `Initialised by atlas init.`) and `log.md` (`# Log` and `- init`) only if they are missing, or always with `--force`.

The generated contract is stamped with:

- `schema_version`: the `--schema-version` value;
- `atlas_id`: the store directory name (for example `example-atlas`) — `atlas store init` later restamps it with the real `host/org/repo` id;
- `atlas_release`: `0.13.0`, a contract-format stamp rather than the product version (see [stamps](/atlas/reference/contract/#atlas_release-stamps));
- `types.recommended`: `experience`, `decision`, `lesson`, `recipe`, `work`, `protostar`, `gist`, `schema`, `memory`;
- `memory.layers`: `schema`, `gist`, `memory`;
- `query.search_engine`: `grep`.

With `--schema-version 2.0` the contract also gains a `recall` block with `enabled: false`, `preset: null` and default ceilings (`max_hits` 100, `max_hops` 3, `max_nodes` 200, `max_edges` 1000, `max_evidence_bytes` 65536). Recall stays off until you run [`atlas recall activate`](/atlas/reference/cli/recall/).

:::caution[Not atomic]
`atlas init` writes its files one after another with no rollback. A failure part way through, such as a full disk or a permission error, can leave a truncated `CONTRACT.json`, a partial `templates/` folder, or a contract with no `index.md`. Commit or back up the folder first, and run `atlas compile` afterwards.

- `--force` replaces the whole contract with defaults, removes an older contract file, and rewrites `index.md` and `log.md`. Customised contract settings and the existing root index and log content are lost unless they are committed in Git.
- Even without `--force`, every same-named file in `templates/` is overwritten with the bundled template.
:::

See [Store contract](/atlas/concepts/store-contract/) for what the contract governs and [Files and layout](/atlas/reference/files-and-layout/) for where each file lives.

## Output

Text output names the root and the number of templates copied:

```text
atlas init — root=<store>
wrote CONTRACT.json and 11 templates
```

`--json` on success prints `ok`, `root`, `schema` (always `CONTRACT.json`) and `templates` (the copied file names):

```json
{
  "ok": true,
  "root": "<store>",
  "schema": "CONTRACT.json",
  "templates": ["decision.md", "document.md", "experience.md", "frame.md", "gist.md", "lesson.md", "memory.md", "protostar.md", "recipe.md", "schema.md", "work.md"]
}
```

On refusal `--json` prints a single line, `{"ok": false, "error": …, "root": …}`, and text output prints `atlas init — <error>`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Contract, templates, `index.md` and `log.md` written. |
| `2` | Refused: contract file already exists without `--force`; contract file is a symlink; unsupported `--schema-version`; store lock held or not obtainable. |

## Examples

Initialise a fresh store in the current directory:

```bash
atlas init
```

Initialise a SCHEMA 2.0 store (recall present but disabled) at an explicit root:

```bash
atlas init --root .atlas/github.com/example-org/example-atlas --schema-version 2.0 --json
```

A second run with `--json` and without `--force` refuses:

```text
{"ok": false, "error": "CONTRACT.json already exists; pass --force to overwrite", "root": "<store>"}
```

After `init`, run [`atlas compile`](/atlas/reference/cli/compile/) to confirm the new store is green.

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/init.py`
- `scripts/atlas_cli/core/paths.py`
- `scripts/atlas_cli/core/recall_config.py`
- `scripts/atlas_cli/core/schema.py`
- `scripts/atlas_cli/core/schema_upgrade.py`
- `references/paths/init.md`
- `references/templates/`

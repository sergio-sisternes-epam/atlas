---
title: atlas memory-migrate
description: Assess, inventory or apply the pre-beta → 0.13.0 contract-file migration, and the opt-in restamp of a current CONTRACT.json.
---

`atlas memory-migrate` classifies a store's contract lineage and, when you explicitly ask for a named batch, rewrites the root contract file. It never rewrites existing content pages. It never runs automatically: install, compile and `schema upgrade` do not invoke it. Content migration toward `schema`/`gist`/`memory` pages is a separate, agent-led procedure. See [Memory layers](/atlas/concepts/memory-layers/) and [Upgrade a store](/atlas/guides/upgrade-a-store/).

## Synopsis

```bash
atlas memory-migrate --operation [assess|inventory|apply] [--batch contract-file|restamp] [--root <store>] [--json]
```

## Options

| Option | Default | Meaning |
|---|---|---|
| `--root TEXT` | current directory | Atlas store root. |
| `--operation [assess\|inventory\|apply]` | required | `assess` and `inventory` write nothing. `apply` rewrites a pre-beta contract or an empty, unstamped full beta.2 init, or restamps a current store with `--batch restamp`. |
| `--batch TEXT` | — | Explicit batch token for `apply`: `contract-file` (pre-beta or empty beta.2 init → `CONTRACT.json` stamped `0.13.0`) or `restamp` (current `CONTRACT.json` stamped `0.13.0-beta.3`/`beta.4`/`beta.7` → `0.13.0`; changes `atlas_release` only). |
| `--json` | off | Machine-readable output. |
| `--help` | — | Show help and exit. |

## Behaviour

**Lineage.** Each store is classified into one of four lineages:

- **`pre-beta`**: the contract is a `SCHEMA.json` with no `memory` object, and `atlas_release` is absent or older than `0.13.0-beta`.
  - If any page already has type `frame`, `gist` or `memory`, the store is reported as `in-beta` instead. It is still eligible for `apply`, because its contract shape is pre-beta.
- **`empty-beta2-init`**: an unstamped full beta.2 init (`templates` plus `types.recommended` including `frame`) with no concept page of type `frame`, `gist`, `page` or `memory`.
  - Any ambiguity fails closed: an unreadable page, an escaping symlink, a non-string `type`, or a conflicting template. The findings are `beta2_content_ambiguous` and `beta2_contract_ambiguous`.
- **`in-beta`**: one of the following holds:
  - `atlas_release` is `0.13.0-beta` or `0.13.0-beta.2`;
  - `memory.layers` is `["frame","gist","page"]` or `["frame","gist","memory"]`;
  - the store is a beta.2 init that already has content pages.

  `apply` refuses these stores with `in_beta_not_legacy`.
- **`current`**: a `CONTRACT.json` with `memory.layers` `["schema","gist","memory"]` and an accepted current stamp.

**assess / inventory** run without the store lock and write nothing. Both report the lineage, `contract_file_eligible`, `atlas_release` and `restamp_eligible`. They also list `beta_content_pages` when a beta.2 init has blocking pages.

**apply** takes the store writer lock `.atlas-upgrade.lock` (exit `2` if it is held). It then works as follows:

- Any batch other than `contract-file` or `restamp` (a typo such as `restmap`, for example) exits `2` on every lineage.
- On a `current` store, `contract-file` or no batch is a no-op that exits `0`.
- On a `pre-beta` store, no batch (or `"migrate everything"`) is refused with `batch_required`.
- `--batch contract-file`:
  1. Renames `SCHEMA.json` to `CONTRACT.json` and sets `atlas_release: 0.13.0` and `memory.layers: ["schema","gist","memory"]`. It refuses if `CONTRACT.json` is a symlink.
  2. Adds `schema.schema.md` to every gist-bearing folder that has no schema yet, and cues it from the folder's `index.md`.
  3. Replaces an unsuffixed `frame.md` (type `frame`) with the generated schema page, keeping its description. If the description does not round-trip, it exits `2` with `frame_description_not_round_trippable`, writes nothing else, and leaves `staging/memory-migrate-operator-steps.md` behind.
  4. For an empty beta.2 init only: removes `frame`/`page` from the types and templates and adds `schema`/`memory`.
- `--batch restamp`:
  - Requires an eligible current `CONTRACT.json`.
  - Replaces only the top-level `atlas_release` string inside the original bytes, then atomically replaces the file and keeps its mode.
  - Duplicate or nested same-stamp keys, or escapes, give `restamp_not_byte_safe`. Any other lineage, or a symlinked contract, gives `restamp_not_eligible`. A store already stamped `0.13.0` or `0.14.0` is a no-op that exits `0`.

:::caution
After `--batch restamp`, compile the store only with an Atlas package that accepts the `0.13.0` stamp. Packages that predate it (including CI pinned to an older ref) fail closed with `stamp_shape`; see [Upgrade a store](/atlas/guides/upgrade-a-store/). If `apply` fails partway, the lock is left for an operator to inspect.
:::

## Output

The text header is `atlas memory-migrate — ok|FAIL`, followed by the error if there is one, `lineage`, `contract_file_eligible`, `atlas_release`, `restamp_eligible` (each when present) and `note:` lines.

`--json` keys:

- Every payload: `ok`, `root`, `operation`.
- Mostly present: `contract_file`, `lineage`.
- assess / inventory: `contract_file_eligible`, `atlas_release`, `restamp_eligible`, `notes`, `beta_content_pages`?
- apply: `batch`, `notes`.
- restamp: `atlas_release` and `previous_atlas_release`.
- failure: `error` and `findings[]` (`id`, `path`, `msg`).

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Assessed, inventoried, migrated, restamped, or a no-op. |
| `2` | Missing or invalid contract, lock held, unsupported operation or batch, `batch_required`, `in_beta_not_legacy`, `restamp_not_eligible`, `restamp_not_byte_safe`, `contract_symlink`, a schema-page conflict, or a write error. |

## Examples

Real outputs from a current store:

```text
$ atlas memory-migrate --operation assess
atlas memory-migrate — ok
lineage: current
contract_file_eligible: false
atlas_release: 0.13.0
restamp_eligible: false
note: write nothing
note: already at current stamp

$ atlas memory-migrate --operation apply --batch restmap
atlas memory-migrate — FAIL
unsupported --batch 'restmap'; supported batches are 'contract-file' (pre-beta or empty beta.2 init -> 0.13.0) and 'restamp' (current store stamp -> 0.13.0)
lineage: current
```

Migrate a pre-beta store explicitly, then gate it:

```bash
atlas memory-migrate --operation apply --batch contract-file --json
atlas compile
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/memory_migrate.py`
- `scripts/atlas_cli/core/schema.py`
- `references/paths/memory-migrate.md`

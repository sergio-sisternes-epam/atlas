---
title: atlas memory-migrate
description: Assess a store's contract and, only when you name a batch explicitly, apply an upgrade batch to it.
---

`atlas memory-migrate` checks whether a store's root contract is the current `CONTRACT.json` shape. When you explicitly ask for a named batch, it upgrades that contract. It never rewrites existing content pages, and it never runs automatically: install, compile and `schema upgrade` do not invoke it. On a store with a current `CONTRACT.json` it reports `lineage: current` and has nothing to do.

Stores created by earlier Atlas releases, and the batches that upgrade them, are covered in [Upgrade a store](/atlas/guides/upgrade-a-store/). Content migration toward `schema`/`gist`/`memory` pages is a separate, agent-led procedure; see [Memory layers](/atlas/concepts/memory-layers/).

## Synopsis

```bash
atlas memory-migrate --operation [assess|inventory|apply] [--batch contract-file|restamp] [--root <store>] [--json]
```

## Options

| Option | Default | Meaning |
|---|---|---|
| `--root TEXT` | current directory | Atlas store root. |
| `--operation [assess\|inventory\|apply]` | required | `assess` and `inventory` write nothing. `apply` runs the named batch. |
| `--batch TEXT` | — | Explicit batch token for `apply`: `contract-file` or `restamp`. Both are described in [Upgrade a store](/atlas/guides/upgrade-a-store/). |
| `--json` | off | Machine-readable output. |
| `--help` | — | Show help and exit. |

## Behaviour

**assess / inventory** run without the store lock and write nothing. Both report the lineage, `contract_file_eligible`, `atlas_release` and `restamp_eligible`.

**apply** takes the store writer lock `.atlas-upgrade.lock` (exit `2` if it is held). It then works as follows:

- Any batch other than `contract-file` or `restamp` (a typo such as `restmap`, for example) exits `2`.
- On a store with a current `CONTRACT.json`, either batch, or no batch, is a no-op that exits `0`.
- A store that needs an upgrade is refused with `batch_required` unless you name the batch.

:::caution
If `apply` fails partway, the lock is left for an operator to inspect.
:::

## Output

The text header is `atlas memory-migrate — ok|FAIL`, followed by the error if there is one, `lineage`, `contract_file_eligible`, `atlas_release`, `restamp_eligible` (each when present) and `note:` lines.

`--json` keys:

- Every payload: `ok`, `root`, `operation`.
- Mostly present: `contract_file`, `lineage`.
- assess / inventory: `contract_file_eligible`, `atlas_release`, `restamp_eligible`, `notes`.
- apply: `batch`, `notes`.
- failure: `error` and `findings[]` (`id`, `path`, `msg`).

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Assessed, inventoried, upgraded, or a no-op. |
| `2` | Missing or invalid contract, lock held, unsupported operation or batch, `batch_required`, a refused upgrade, `contract_symlink`, or a write error. |

## Examples

Output from a current store (the `atlas_release` line prints the store's stamp):

```text
$ atlas memory-migrate --operation assess
atlas memory-migrate — ok
lineage: current
contract_file_eligible: false
atlas_release: <base stamp>
restamp_eligible: false
note: write nothing
note: already at current stamp

$ atlas memory-migrate --operation apply --batch restmap
atlas memory-migrate — FAIL
unsupported --batch 'restmap'; supported batches are 'contract-file' (…) and 'restamp' (…)
lineage: current
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/memory_migrate.py`
- `scripts/atlas_cli/core/schema.py`
- `references/paths/memory-migrate.md`

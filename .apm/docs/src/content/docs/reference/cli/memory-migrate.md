---
title: atlas memory-migrate
description: Assess a store's contract and, only when you name a batch explicitly, apply an upgrade batch to it.
---

`atlas memory-migrate` checks whether a store's root contract is the current `CONTRACT.json` shape. When you explicitly ask for a named batch, it upgrades that contract. It never rewrites existing content pages, and it never runs automatically: install, compile and `schema upgrade` do not invoke it. On a store with a current `CONTRACT.json` it reports `lineage: current` and has nothing to do.

Stores created by earlier Atlas releases, and the batches that upgrade them, are covered in [Upgrade a store](/atlas/guides/upgrade-a-store/). Content migration toward `schema`/`gist`/`memory` pages is a separate, agent-led procedure; see [Memory layers](/atlas/concepts/memory-layers/).

:::note[Contract stamps are not Atlas releases]
`atlas_release` holds a [contract stamp](/atlas/reference/contract/#atlas_release-stamps), the version of the `CONTRACT.json` format, not the Atlas release that `atlas --version` prints. The current release writes the base stamp `0.13.0`, and the capability stamp `0.14.0` together with a `capabilities` block.
:::

## Synopsis

```text
atlas memory-migrate --operation [assess|inventory|apply] [--batch contract-file|restamp] [--root <store>] [--json]
```

## Options

| Option | Default | Meaning |
|---|---|---|
| `--root TEXT` | current directory | Atlas store root. |
| `--operation [assess\|inventory\|apply]` | required | `assess` and `inventory` are the same read-only report and write nothing. `apply` runs the named batch. |
| `--batch TEXT` | — | Explicit batch token for `apply`: `contract-file` or `restamp`. Both are described in [Upgrade a store](/atlas/guides/upgrade-a-store/). |
| `--json` | off | Machine-readable output. |
| `--help` | — | Show help and exit. |

## Behaviour

**assess / inventory** run without the store lock and write nothing. Both report the lineage, `contract_file_eligible`, `atlas_release` and `restamp_eligible`.

**apply** takes the store writer lock `.atlas-upgrade.lock` (exit `2` if it is held, tag `memory-migrate-apply`). It then works as follows:

- Any batch other than `contract-file` or `restamp` (a typo such as `restmap`, for example) exits `2` before anything else is checked.
- `--batch restamp` on a store stamped `0.13.0-beta.3`, `0.13.0-beta.4` or `0.13.0-beta.7` (older contract stamps) rewrites only the `atlas_release` value to the base stamp `0.13.0`, inside the original bytes, and replaces the file atomically. It refuses with `restamp_not_byte_safe` when the replacement cannot be proven safe (for example a duplicate or escaped `atlas_release` key), and with `restamp_not_eligible` on any other store, including a store that is not current. On a store already stamped `0.13.0` or `0.14.0` (the base or capability stamp) it is a no-op that exits `0`.
- On a current store, `--batch contract-file` or no batch is a no-op that exits `0`.
- A store that needs a contract-file upgrade is refused with `batch_required` unless you name the batch. What that batch changes, and the stores it accepts, is in [Upgrade a store](/atlas/guides/upgrade-a-store/#step-2-migrate-the-contract-file).

:::caution
Exit `2` does not always mean nothing was written. A contract-file upgrade refused with `frame_description_not_round_trippable` writes `staging/memory-migrate-operator-steps.md` for the operator. A contract-file upgrade that fails in its first write stage removes what that stage wrote and exits `2`. A failure in a later stage is not rolled back and leaves the lock for an operator to inspect, so run `apply` on a clean Git working tree.
:::

## Output

The text header is `atlas memory-migrate — ok|FAIL`, followed by the error if there is one, `lineage`, `contract_file_eligible`, `atlas_release`, `restamp_eligible` (each when present) and `note:` lines.

`--json` keys:

- Every payload: `ok`, `root`, `operation`.
- Mostly present: `contract_file`, `lineage`.
- assess / inventory: `contract_file_eligible`, `atlas_release`, `restamp_eligible`, `notes`, and `beta_content_pages` for some older stores.
- apply: `batch`, `notes`; `atlas_release` for `restamp`.
- failure: `error` and `findings[]` (`id`, `path`, `msg`).

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Assessed, inventoried, upgraded, or a no-op. |
| `2` | Missing or invalid contract, lock held, unsupported operation or batch, `batch_required`, a refused upgrade or restamp, `contract_symlink`, or a write error. Some refusals still write; see the caution above. |

## Examples

Real output from a store fresh from `atlas init`. The `atlas_release` line prints the store's contract stamp, here the base stamp `0.13.0`. In the error message, `0.13.0` is the same stamp, and `pre-beta` and `empty beta.2 init` are the store lineages that the `contract-file` batch accepts:

```text
$ atlas memory-migrate --operation assess
atlas memory-migrate — ok
lineage: current
contract_file_eligible: false
atlas_release: 0.13.0
restamp_eligible: false
note: write nothing
note: already at current stamp

$ atlas memory-migrate --operation apply --batch restamp
atlas memory-migrate — ok
lineage: current
atlas_release: 0.13.0
note: already at current stamp; no-op write

$ atlas memory-migrate --operation apply --batch restmap
atlas memory-migrate — FAIL
unsupported --batch 'restmap'; supported batches are 'contract-file' (pre-beta or empty beta.2 init -> 0.13.0) and 'restamp' (current store stamp -> 0.13.0)
lineage: current
```

The last command exits `2`. A restamp of an older accepted stamp is shown in [Upgrade a store](/atlas/guides/upgrade-a-store/#step-3-restamp-a-beta-store-optional).

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/memory_migrate.py`
- `scripts/atlas_cli/core/schema.py`
- `scripts/atlas_cli/core/schema_upgrade.py`
- `references/paths/memory-migrate.md`

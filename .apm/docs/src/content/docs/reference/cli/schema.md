---
title: atlas schema
description: Create, install and uninstall schema.d/ overlays, set memory.rung, and upgrade a SCHEMA 1.0 contract to 2.0.
---

`atlas schema` is the only supported writer of `schema.d/` overlays, the `memory` block of the contract file and the SCHEMA 1.0 → 2.0 upgrade. None of its verbs commits or pushes. They change files in the working tree and leave review and commit to you. Every verb that writes into an existing store takes the store writer lock `.atlas-upgrade.lock`. For the contract model, see [Store contract](/atlas/concepts/store-contract/) and [Contract reference](/atlas/reference/contract/).

## Synopsis

```bash
atlas schema new CID [--root <store>] [--claim PREFIX ...] [--json]
atlas schema install SOURCE [--root <store>] [--force] [--json]
atlas schema uninstall CID [--root <store>] [--json]
atlas schema memory-rung --set [info|warn|error] [--root <store>] [--json]
atlas schema upgrade [--root <store>] [--to 2.0] [--apply | --dry-run] [--json]
```

## Arguments

| Argument | Command | Meaning |
|---|---|---|
| `CID` | `new`, `uninstall` | Contribution id. Must be kebab-case (`^[a-z][a-z0-9]*(-[a-z0-9]+)*$`). |
| `SOURCE` | `install` | An overlay JSON file, or a directory containing `SCHEMA.overlay.json`, `overlay.json`, or exactly one `contributions/<x>/` folder. |

## Options

| Option | Commands | Default | Meaning |
|---|---|---|---|
| `--root TEXT` | all | current directory | Atlas store root. |
| `--claim TEXT` | `new` | — | Claimed folder prefix (repeatable). |
| `--force` | `install` | off | Overwrite an existing overlay (required if its required keys changed). |
| `--set [info\|warn\|error]` | `memory-rung` | required | `memory.rung` severity for `legacy_document`/`missing_gist`/`gist_parent`. |
| `--to TEXT` | `upgrade` | `2.0` | Target version; only `2.0` is accepted. |
| `--apply / --dry-run` | `upgrade` | `--dry-run` | Write SCHEMA 2.0 and the compatibility overlay, or preview. |
| `--json` | all | off | Machine-readable output. |
| `--help` | all | — | Show help and exit. |

## Behaviour

**new** writes `schema.d/<cid>.json` (`contribution_id`, `claimed_folders`, `templates.by_type: {}`) and a receipt, `schema.d/<cid>.receipt.json`. It refuses if the overlay already exists.

**install**:

1. Reads the overlay and validates `contribution_id`.
2. On a SCHEMA 2.0 host, validates the contribution envelope. An accepted extension slot adds a note that the store then needs an Atlas release that supports extension slots to compile.
3. Checks the `templates.by_type` names, which must be kebab-case.
4. Refuses to replace an existing overlay whose required-keys fingerprint changed (or which is unreadable) unless `--force` is given.
5. Copies `templates/<type>.md` for each type the overlay adds, but never over an existing template.
6. Writes the receipt: `id`, `written[]` and `added_types[]`.

**uninstall** refuses while `recall.preset` still selects this overlay or one of its presets, or while the receipt is unreadable. It deletes only receipt-listed files under `schema.d/`, `templates/<added-type>.md`, the overlay and the receipt. Pages that still use overlay types are listed as orphans but never deleted.

**memory-rung** rewrites the store's single contract file with `memory: {rung, layers, legacy_types: ["document"]}`. The `layers` value follows the store's existing lineage. If the contract shape cannot be classified, nothing is written.

**upgrade** previews by default. The upgrade is blocked if the contract is already 2.0, has unknown root keys, or would fail 2.0 validation (including the installed overlays). `--apply` then:

1. Takes the lock and re-runs the preview.
2. Writes `schema.d/atlas-compat-v1.json` (page-contract and required-frontmatter bindings carried over from 1.0) and its receipt.
3. Atomically replaces the contract with `schema_version: "2.0"` and `recall.enabled: false`.

Upgrading does not enable recall. To enable it, use [`atlas recall activate`](/atlas/reference/cli/recall/).

:::caution
If `--apply` (or any locked writer) fails partway, the lock file is deliberately left in place. Remove `.atlas-upgrade.lock` only after you have confirmed that no Atlas command is running and you have checked the contract file and `schema.d/`.
:::

## Output

Text output from `new`, `install`, `uninstall` and `memory-rung` is `atlas schema — ok|FAIL`, followed by the error and any notes. `upgrade` prints `atlas schema upgrade — dry-run|apply` and `from=… to=… ok=…`.

| Verb | `--json` keys |
|---|---|
| `new` | `ok`, `root`, `id`, `overlay`, `receipt`, `claimed_folders` |
| `install` | `ok`, `root`, `id`, `overlay`, `receipt`, `templates_copied`, `notes`? |
| `uninstall` | `ok`, `root`, `id`, `deleted`, `notes`, `warning`? |
| `memory-rung` | `ok`, `root`, `rung`, `notes` |
| `upgrade` (preview) | `root`, `ok`, `from`, `to`, `unknown_keys`, `target_errors`, `compat_contribution`, `recall_enabled`, `notes`, `overlay` |
| `upgrade --apply` | `root`, `ok`, `from`, `to`, `compat_contribution`, `recall_enabled`, `schema` |
| failure | `ok: false`, `error`, `root` (and `id` where known) |

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success (for `upgrade`, the preview or apply reported `ok`). |
| `2` | Invalid id or type name, overlay exists or is missing, required keys changed without `--force`, preset still selected, unreadable receipt, lock held, upgrade blocked, or unsupported `--to`. |

## Examples

Real outputs from a synthetic SCHEMA 1.0 store:

```text
$ atlas schema upgrade
atlas schema upgrade — dry-run
from=1.0 to=2.0 ok=True

$ atlas schema new team-notes --claim team
atlas schema — ok

$ atlas schema memory-rung --set warn --json
{
  "ok": true,
  "root": "<store>",
  "rung": "warn",
  "notes": [
    "wrote CONTRACT.json memory.rung=warn"
  ]
}

$ atlas schema uninstall Team
atlas schema — FAIL
contribution id must be kebab-case (got 'Team')
```

For the full upgrade procedure, see [Upgrade a store](/atlas/guides/upgrade-a-store/). For what `memory.rung` controls, see [Memory layers](/atlas/concepts/memory-layers/).

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/schema_cmd.py`
- `scripts/atlas_cli/core/schema_upgrade.py`
- `scripts/atlas_cli/core/overlay.py`

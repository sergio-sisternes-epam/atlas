---
title: atlas schema
description: Create, install and uninstall schema.d/ overlays, set memory.rung, and upgrade a SCHEMA 1.0 contract to 2.0.
---

`atlas schema` is the only supported writer of `schema.d/` overlays, the `memory` block of the contract file and the SCHEMA 1.0 → 2.0 upgrade. None of its verbs commits or pushes. They change files in the working tree and leave review and commit to you. Every verb that writes into an existing store takes the store writer lock `.atlas-upgrade.lock`. For the contract model, see [Store contract](/atlas/concepts/store-contract/) and [Contract reference](/atlas/reference/contract/).

## Synopsis

```text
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
| `--set [info\|warn\|error]` | `memory-rung` | required | Severity of the memory-ladder findings `legacy_document`, `missing_gist` and `gist_parent`. The schema-folder findings (`schema_folder`, `schema_missing_from_index`, `stale_upper_page`) are always critical, whatever the rung. |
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
6. Writes the receipt: `id`, `written[]` (sorted; the overlay, the receipt itself and each copied template) and, only when the overlay adds types, `added_types[]`.

**uninstall** refuses while `recall.preset` still selects this overlay or one of its presets, or while the receipt is unreadable. It deletes only receipt-listed files under `schema.d/`, `templates/<added-type>.md`, the overlay and the receipt. Pages that still use overlay types are listed as orphans but never deleted.

**memory-rung** rewrites the store's single contract file with `memory: {rung, layers, legacy_types: ["document"]}`. The `layers` value follows the store's existing lineage. If the contract shape cannot be classified, nothing is written.

**upgrade** previews by default. The preview builds the target contract, which is the current one with `schema_version: "2.0"` and a disabled `recall` block, every other key unchanged, and reports `ok=False` (exit `2`) when:

- the contract is already 2.0;
- it has a root key that SCHEMA 2.0 does not know (`unknown_keys`);
- the target would fail the 2.0 store schema or the capabilities check, for example invalid `capabilities` limits or a `capabilities` block without the [capability stamp](/atlas/reference/contract/#atlas_release-stamps) `"0.14.0"` (`target_errors`);
- the installed overlays, merged into the target, would fail validation (`target_errors` prefixed `installed overlays:`).

`capabilities` is a known root key: an empty block or configured `raw` and `jdex` limits pass through unchanged. The text preview prints only `ok=False` and any `unknown keys`; use `--json` to see `target_errors`. A real run and the full matrix of capability cases are in [Upgrade a store](/atlas/guides/upgrade-a-store/#step-4-move-to-schema-20-and-turn-on-ranked-recall).

`--apply` runs the preview first and, if it fails, prints `atlas schema — FAIL` with the reason and writes nothing. Otherwise it:

1. Takes the lock and re-runs the preview, releasing the lock if that second preview fails.
2. Re-reads the contract file as strict JSON (no duplicate keys, `NaN` or `Infinity`).
3. Writes `schema.d/atlas-compat-v1.json` (page-contract and required-frontmatter bindings carried over from 1.0) and its receipt.
4. Writes the target to `CONTRACT.json.upgrade` and renames it over `CONTRACT.json`.
5. Releases the lock.

Upgrading does not enable recall. To enable it, use [`atlas recall activate`](/atlas/reference/cli/recall/).

:::caution
If `--apply` fails after it takes the lock, including when the contract is not strict JSON, the lock file is deliberately left in place. The other `atlas schema` verbs behave the same way. These locks are never reclaimed automatically: remove `.atlas-upgrade.lock` only after you have confirmed that no Atlas command is running and you have checked the contract file and `schema.d/`. See [the writer lock](/atlas/guides/upgrade-a-store/#the-writer-lock) for the commands that share it.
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

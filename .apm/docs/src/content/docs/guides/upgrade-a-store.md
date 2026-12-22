---
title: Upgrade a store
description: Move older stores to the current contract, opt into SCHEMA 2.0 recall and the memory rung, and turn on v0.15.0 (draft) capabilities in the safe order.
---

A store records its shape in one contract file at its root: `SCHEMA.json` on pre-beta stores, `CONTRACT.json` on current ones. Upgrades are explicit, operator-chosen commands. Install, compile and `atlas schema upgrade` never migrate a store by themselves. This page walks through each upgrade in the order you would normally apply it. Every step was run on a scratch store, and the outputs are real.

For the contract itself, read [Store contract](/atlas/concepts/store-contract/) and [Contract reference](/atlas/reference/contract/).

| Upgrade | Command | Changes |
| --- | --- | --- |
| Pre-beta → current contract | `atlas memory-migrate --operation apply --batch contract-file` | `SCHEMA.json` → `CONTRACT.json`, `atlas_release` `0.13.0`, schema pages for gist folders |
| Beta stamp → `0.13.0` | `atlas memory-migrate --operation apply --batch restamp` | Only the `atlas_release` string |
| SCHEMA 1.0 → 2.0 | `atlas schema upgrade --to 2.0 --apply` | Schema version, compatibility overlay. Recall stays disabled. |
| Enable ranked recall | `atlas recall activate` | `recall.enabled`, profile |
| Memory rung | `atlas schema memory-rung --set warn` | `memory.rung` |
| v0.15.0 (draft) capabilities | Manual, reviewed `CONTRACT.json` edit | `atlas_release` `0.14.0`, `capabilities` |

:::note
`atlas migrate SOURCE` is **not** an upgrade command. It copies external content into `staging/` for an agent to rewrite as pages, and compile stays red until staging is empty. To relocate or rehost a store, use path `migrate` and `atlas store rehost`. See [atlas migrate and promote](/atlas/reference/cli/migrate-and-promote/).
:::

## Step 1: Assess the store

```bash
atlas memory-migrate --root . --operation assess
```

```text
atlas memory-migrate — ok
lineage: in-beta
contract_file_eligible: true
atlas_release: 0.12.0
restamp_eligible: false
note: write nothing
```

`assess` and `inventory` never write. The `lineage` field decides what you can do next:

| Lineage | Meaning | Next step |
| --- | --- | --- |
| `pre-beta` | `SCHEMA.json`, no `memory` object, `atlas_release` absent or older than `0.13.0-beta`. | `--batch contract-file` |
| `in-beta` | A beta stamp (`0.13.0-beta`, `0.13.0-beta.2`) or a beta `memory.layers` shape. It is also reported, as here, for a pre-beta contract that already has `gist`, `frame` or `memory` pages. | `--batch contract-file` if `contract_file_eligible` is true. Otherwise it is refused with `in_beta_not_legacy`. |
| `empty-beta2-init` | Unstamped full beta.2 init with no layer pages. | `--batch contract-file` (also aligns templates) |
| `current` | `CONTRACT.json` with `memory.layers` `["schema", "gist", "memory"]` and an accepted stamp. | Nothing, or `--batch restamp` |

## Step 2: Migrate the contract file

```bash
atlas memory-migrate --root . --operation apply --batch contract-file
```

```text
atlas memory-migrate — ok
lineage: current
note: renamed SCHEMA.json -> CONTRACT.json; set atlas_release=0.13.0
note: created schema page notes/schema.schema.md
note: cued schema page in notes/index.md
```

The batch does the following:

- **Contract.** Renames the file, sets `atlas_release` to `0.13.0` and sets `memory.layers` to `["schema", "gist", "memory"]`.
- **Schema pages.** Adds a `type: schema` page named `schema.schema.md` to every gist-bearing folder that has no schema yet, and cues it from that folder's `index.md`.
- **Existing pages.** Preserves them byte for byte. The one exception is an unsuffixed `frame.md` of type `frame`, which the generated schema replaces, keeping its description.

```markdown
---
type: schema
title: Gist schema
created: 2026-10-04
relates_to:
  - path: "notes/retry-delay.gist.md"
    kind: related
---

This schema page groups the gists in this folder for consistent navigation and interpretation.
```

The batch writes nothing when it refuses. Refusals:

| Situation | Result |
| --- | --- |
| `apply` without `--batch` | `refusing an unscoped or unattested 'migrate everything' request; pass an explicit --batch` (exit 2) |
| Unknown batch, such as the typo `restmap` | Non-zero exit, unsupported batch |
| In-beta stamp or shape | `in_beta_not_legacy` |
| Unreadable or ambiguous beta.2 content or templates | `beta2_content_ambiguous` / `beta2_contract_ambiguous` |
| A `frame.md` description that does not round-trip | `frame_description_not_round_trippable` (exit 2). Writes `staging/memory-migrate-operator-steps.md` with the original description. |

Run `atlas compile --root .` afterwards and commit.

## Step 3: Restamp a beta store (optional)

A `CONTRACT.json` stamped `0.13.0-beta.3`, `0.13.0-beta.4` or `0.13.0-beta.7` keeps working. To move it to `0.13.0`:

```bash
atlas memory-migrate --root . --operation apply --batch restamp
```

Restamp replaces only the top-level `atlas_release` string inside the original bytes, keeping spacing, key order and line endings, and replaces the file atomically. On a store that is already current it is a no-op:

```text
atlas memory-migrate — ok
lineage: current
atlas_release: 0.13.0
note: already at current stamp; no-op write
```

Restamp refuses with `restamp_not_byte_safe` (duplicate or escaped keys, or a nested key with the same stamp) or `restamp_not_eligible`, and writes nothing.

:::caution[Readers first]
Restamp only once every reader of the store, including CI pinned through `atlas_ref`, runs Atlas 0.13.0 or later. Older packages fail closed on the new stamp with `stamp_shape`.
:::

## Step 4: Move to SCHEMA 2.0 and turn on ranked recall

Preview, then apply:

```bash
atlas schema upgrade --root . --to 2.0
atlas schema upgrade --root . --to 2.0 --apply
```

```text
atlas schema upgrade — dry-run
from=1.0 to=2.0 ok=True
atlas schema upgrade — apply
from=1.0 to=2.0 ok=True
```

Apply writes schema version 2.0 and a store-local compatibility overlay (`schema.d/atlas-compat-v1.json` and its receipt). Recall is still **disabled** (`grep`):

```text
$ atlas recall status --root .
index: .atlas/indexes/fts5/local/store-a8fe6a30
schema=2.0 enabled=False
```

Activation is a separate owner decision. Without `--profile`, it selects `atlas:ranked`, which publishes an FTS5 index:

```bash
atlas recall profiles --root .
atlas recall activate --root .
atlas compile --root .
```

```text
atlas recall — ok
preset: atlas:ranked
enabled: True
```

Compile publishes the index generation. `atlas recall status` then shows `enabled=True` and a `generation:` line. See [Compile and recall](/atlas/concepts/compile-and-recall/) and [atlas engine and index](/atlas/reference/cli/engine-index/).

## Step 5: Raise the memory rung (optional)

The memory rung sets the severity of four checks: `missing_gist`, `gist_parent`, `legacy_document` and `frame_members`. The default `info` never changes the exit code. Raise it only when the store is ready:

```bash
atlas schema memory-rung --set warn --root .
```

```text
atlas schema — ok
wrote CONTRACT.json memory.rung=warn
```

At `warn` these findings exit 1, and at `error` they exit 2. Before you raise the rung, clear `missing_gist` with path `remember` or [Optimise a store](/atlas/guides/optimise-a-store/).

## Step 6: Turn on v0.15.0 (draft) capabilities

The raw evidence and JDex capabilities need contract stamp `0.14.0`. There is no CLI writer for raw. A steward edits `CONTRACT.json` in a reviewed commit, changing only `atlas_release` and adding the `capabilities` block:

```json
{
  "atlas_release": "0.14.0",
  "capabilities": {
    "raw": { "enabled": true, "security_domain": "test-domain", "activated_at": "2026-12-01" }
  }
}
```

JDex is the exception. `atlas jdex migrate --apply` writes `capabilities.jdex` and the stamp for you. See [Migrate to JDex](/atlas/guides/jdex-migration/).

The stamp and the block must agree:

| Contract | Result |
| --- | --- |
| `0.13.0` with no `capabilities` | Valid. Behaves exactly as before. |
| `0.14.0` with or without `capabilities` | Valid with Atlas v0.15.0 (draft). Assess reports `lineage: current`. |
| `0.13.0` with a `capabilities` block | Critical: `[stamp_shape] CONTRACT.json: a capabilities block requires atlas_release '0.14.0' (found '0.13.0'); restamp required` |
| `0.14.0` read by Atlas 0.14.x | Critical `stamp_shape` / `schema_v2` on the older reader. |

:::caution[Readers first]
Upgrade every reader and writer, including developer machines, agent installs and the CI `atlas_ref`, to Atlas v0.15.0 (draft) **before** you commit the `0.14.0` stamp. Stores that do not opt in keep identical outputs.
:::

Then finish the capability set-up. For raw, add the two `.gitattributes` lines and commit, as described in [Capture evidence](/atlas/guides/capture-evidence/). Then confirm:

```bash
atlas compile --root .
atlas compile --root . --json   # check the "capabilities" block
```

## The writer lock

`schema upgrade --apply`, `schema install`, `schema uninstall`, `schema new`, `schema memory-rung`, `recall activate` and `recall disable` share the store lock `.atlas-upgrade.lock`. So do `atlas mv`, `atlas ingest` and `atlas jdex`. A second writer refuses with zero writes:

```text
atlas schema — FAIL
.atlas-upgrade.lock present: an Atlas command that writes the contract file or schema.d/ is running or was interrupted; retry when it finishes. Remove the lock only if no Atlas command is running and the contract file and schema.d/ have been checked
```

Atlas never removes an interrupted run's lock automatically.

:::caution
Delete `.atlas-upgrade.lock` only after you have confirmed that no Atlas command is running and you have checked the contract file and `schema.d/`.
:::

## Sources

- `references/paths/memory-migrate.md`
- `references/paths/configure.md`
- `references/paths/schema.md`
- `references/paths/migrate.md`
- `scripts/atlas_cli/commands/memory_migrate.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/core/schema.py`
- `references/contracts/0.14.0/CONTRACT.json`
- `CHANGELOG.md`

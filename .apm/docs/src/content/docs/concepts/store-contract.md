---
title: The store contract
description: CONTRACT.json is the single file that defines what a valid store is — its shapes, stamps, schema versions, overlays and the opt-in capabilities block.
---

Every Atlas store has exactly one **contract file** at its root. It is the
store's constitution: it says how the store is laid out, which checks compile
runs, which page types are recommended and what frontmatter each needs, which
memory layers exist and how recall behaves. Because it is a versioned JSON
file in Git, changing the rules is itself a reviewable change.

## One contract file

The contract file is `CONTRACT.json`. `atlas init` writes it, and its memory
layers are `schema`, `gist` and `memory`. A missing contract file is the
critical finding `schema_present`, and so is a contract file that is a
symlink, unreadable or not valid JSON. Compile also reads a few legacy
contract shapes; [Upgrade a store](/atlas/guides/upgrade-a-store/#accepted-contract-shapes)
lists them and how to move a store to `CONTRACT.json`.

## Stamps and shapes

The `atlas_release` field holds the [contract stamp](/atlas/reference/contract/#atlas_release-stamps),
which names the contract shape the file follows. It is a version of the
contract format, not an Atlas release: a store written by
`atlas, version 0.15.0` carries the base stamp `0.13.0`. Compile checks the
stamp against the memory layers and the presence of a `capabilities` block,
and fails with the critical finding `stamp_shape` when they disagree.

| Stamp | Shape | Written by |
| --- | --- | --- |
| `0.13.0`, the base stamp | `CONTRACT.json` without a `capabilities` block, SCHEMA 1.0 or 2.0 | `atlas init`, `atlas memory-migrate apply` |
| `0.14.0`, the capability stamp | `CONTRACT.json` with a `capabilities` block (also valid without one) | `atlas jdex migrate --apply`, or a steward enabling raw evidence |

A few older stamps are still accepted on read; the
[stamps reference](/atlas/reference/contract/#atlas_release-stamps) lists them.
Only an explicit command or a reviewed edit rewrites a stamp, and an unknown
stamp is a critical `stamp_shape` rather than being read under other rules.

## Schema versions 1.0 and 2.0

Independently of the shape, `schema_version` is `1.0` or `2.0`. Version 2.0
adds a `recall` block that lets a store publish a recall profile (for example
`atlas:ranked`) and is validated against the `store-v2` JSON Schema.
[`atlas schema upgrade --to 2.0`](/atlas/reference/cli/schema/) performs the
upgrade; activating a profile is a separate, explicit step through path
`configure` and [`atlas recall activate`](/atlas/reference/cli/recall/).
Installing something is never activation.

## What the contract declares

| Key | Purpose |
| --- | --- |
| `schema_version`, `atlas_id`, `title`, `atlas_release` | Identity and shape. `atlas init` sets `atlas_id` to the store directory name. |
| `structure` | Free layout, the `staging_dir`, `require_index_in_folders` and the `reserved_names` (`index.md`, `log.md`, `staging`, `schema.d`). |
| `compile` | `hard_fail`, `allow_inline_ignores`, `min_body_chars` (40), `structure.mode`, the `core_checks` list, a simplicity budget and the `page_contract` (for example "a page with `work_id` must link with `kind: implements`"). |
| `templates` | The template file and required/recommended frontmatter and sections for each type. |
| `types` | `recommended` types and an optional `unconstrained` list. Types are recommended, not closed. |
| `memory` | `layers` (always `schema`, `gist`, `memory`), optional `rung` (`info`, `warn`, `error`) and `legacy_types` (`["document"]`). |
| `query` | Local query defaults: `default_mode`, `search_engine` (`grep` by default), `fallback`, `staging_visible: false`. |
| `capabilities` | Optional: the `raw` and `jdex` capability switches. |

Every key is described in the [CONTRACT.json reference](/atlas/reference/contract/).

## Overlays under `schema.d/`

A store extends its contract with **overlays** — additional types, templates
and rules — installed under `schema.d/` by
[`atlas schema install|new|uninstall`](/atlas/reference/cli/schema/). Compile
merges overlays into the effective schema before checking pages. APM packages
can contribute an Atlas overlay (a `contributions/<id>/` folder); installing
the package with the APM CLI never changes a store — mounting the overlay is a
separate `schema install` on a store you name.

## The `capabilities` block

The contract defines one optional block. A store that carries it must also
carry the capability stamp `"0.14.0"`; like every stamp, that is a contract
format version, not an Atlas release:

```json
{
  "atlas_release": "0.14.0",
  "capabilities": {
    "raw": {
      "enabled": true,
      "security_domain": "example-domain",
      "activated_at": "2026-12-01"
    },
    "jdex": {
      "enabled": true,
      "profile": "0.1.1",
      "registry": "00 System/00.00 JDex/jdex.md",
      "redirects": ".atlas/redirects.yaml",
      "migrated_at": "2026-12-20",
      "migration_receipt": ".atlas/jdex-migration/01MA9E9N8008N55Y8ZBJWT0NNZ.json"
    }
  }
}
```

Rules that keep this safe:

- **Absent means off.** No `capabilities` key means raw disabled and JDex
  disabled; an absent sub-block means that capability is disabled. The
  block changes no other contract key, but compile still runs its capability
  checks and reports the disabled state (see
  [when capability checks run](#when-capability-checks-run)).
- **Stricter, never looser.** Store values may lower the contract limits
  (`inline_max_bytes` ≤ 262144, `frontmatter_max_bytes` ≤ 16384,
  `approval_threshold_bytes` ≤ 104857600) but never raise them. Enabling raw
  requires `security_domain` (`^[a-z0-9][a-z0-9-]{1,62}$`) and
  `activated_at`; JDex `migrated_at` requires `migration_receipt`.
- **Stamp together.** A capabilities block requires the capability stamp in
  `atlas_release` (otherwise `stamp_shape`); an invalid block is `schema_v2`.
- **Readers first.** A store must not add a capabilities block or take the
  capability stamp until every reader and writer of that store understands
  capabilities. A reader that does not support capabilities rejects the
  store: the capability stamp is a critical `stamp_shape` and, on a SCHEMA
  2.0 store, the `capabilities` key is a critical `schema_v2`. A reader
  supports capabilities when its `atlas compile --json` output has a
  `capabilities` key. See
  [Upgrade a store](/atlas/guides/upgrade-a-store/#step-6-turn-on-v0150-capabilities).
- **No silent downgrade.** A capability must not be disabled while the store
  still holds dependent content (raw envelopes, a JDex registry, redirects)
  unless a validated migration removes or converts it. Turning JDex off after
  a migration is the critical `JDEX-REGRESSION`.

The two capabilities are independent: raw does not need JDex and JDex does not
need raw. JDex is switched on by `atlas jdex migrate --apply`, which also sets
the capability stamp. Raw is switched on only once the contract's activation
prerequisites are in place: an admission service issuing signed receipts for
the store's security domain, server-side upload and receipt verification, the
two `.gitattributes` lines, and a coordinated Git and LFS backup.

:::caution[Raw activation is a human steward action]
No CLI command enables `capabilities.raw`. A human steward activates raw evidence by editing `CONTRACT.json` in a reviewed change and then running `atlas compile`. This is the one supported exception to the rule that a contract changes only through the CLI: agents never hand-edit `CONTRACT.json`, and an agent that needs raw evidence stops and asks the steward. A CLI writer for this step is a planned follow-up before general availability.
:::

## When capability checks run

Capability checks are not opt-in. Every compile of a store with a loadable
contract evaluates the `capabilities` block (absent means both off), the raw
and JDex rules and the fleet-policy decision, so a store fresh from
`atlas init` gets them too:

- `atlas compile --json` always includes the keys `capabilities`, `policy`,
  `jdex`, `raw` and `eligibility`. On a store without a `capabilities` block
  they report raw and JDex as disabled. `policy` is `null` when no fleet-policy
  binding resolves, and `eligibility` is `null` on a dry run or when there are
  critical findings.
- A compile that is not a dry run and has no critical findings publishes the
  recall eligibility manifest for the whole store, even when `--type` or
  `--path` narrows the run. Failing to publish it is the critical finding
  `recall_index`.

What compile writes, and when, is listed in the
[compile reference](/atlas/reference/cli/compile/#what-is-written-and-when).

## Related pages

- [CONTRACT.json reference](/atlas/reference/contract/)
- [Upgrade a store](/atlas/guides/upgrade-a-store/)
- [Raw evidence and provenance](/atlas/concepts/raw-evidence/)
- [JDex numbering](/atlas/concepts/jdex/)

## Sources

`scripts/atlas_cli/core/schema.py`, `scripts/atlas_cli/core/capabilities.py`,
`scripts/atlas_cli/schemas/capabilities-v1.schema.json`,
`scripts/atlas_cli/commands/init.py`, `scripts/atlas_cli/commands/jdex_cmd.py`,
`scripts/atlas_cli/core/eligibility.py`, `scripts/atlas_cli/core/fleet_policy.py`,
`scripts/atlas_cli/core/compile_v015.py`, `scripts/atlas_cli/commands/validate.py`,
the locked store contract under `references/contracts/` (`compatibility`,
`capabilities`),
`references/help/getting-started.md`, `SKILL.md`

---
title: The store contract
description: CONTRACT.json is the single file that defines what a valid store is — its shapes, stamps, schema versions, overlays and the opt-in capabilities block.
---

Every Atlas store has exactly one **contract file** at its root. It is the
store's constitution: it says how the store is laid out, which checks compile
runs, which page types are recommended and what frontmatter each needs, which
memory layers exist and how recall behaves. Because it is a versioned JSON
file in git, changing the rules is itself a reviewable change.

## One contract file

The contract file is `CONTRACT.json`. `atlas init` writes it, and its memory
layers are `schema`, `gist` and `memory`. A missing contract file is the
critical finding `schema_present`, and so is a contract file that is a
symlink.

## Stamps and shapes

The `atlas_release` field stamps which contract shape the file follows.
Compile checks the stamp against the memory layers and the presence of a
`capabilities` block, and fails with `stamp_shape` when they disagree.

| Stamp | Shape | Written by |
| --- | --- | --- |
| Base stamp | `CONTRACT.json` without a `capabilities` block | `atlas init` |
| Capability stamp | `CONTRACT.json` with a `capabilities` block | tooling that also writes a capabilities block, such as `atlas jdex migrate --apply` |

The exact stamp values are in the locked store contract under
`references/contracts/` (`compatibility.stamp`). Nothing rewrites a stamp
silently, and an unknown stamp never compiles under other rules.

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

The contract defines one optional block:

```json
{
  "atlas_release": "<capability stamp>",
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
  disabled; an absent sub-block means that capability is disabled. Every
  other contract key is unchanged.
- **Stricter, never looser.** Store values may lower the contract limits
  (`inline_max_bytes` ≤ 262144, `frontmatter_max_bytes` ≤ 16384,
  `approval_threshold_bytes` ≤ 104857600) but never raise them. Enabling raw
  requires `security_domain` (`^[a-z0-9][a-z0-9-]{1,62}$`) and
  `activated_at`; JDex `migrated_at` requires `migration_receipt`.
- **Stamp together.** A capabilities block requires the capability stamp in
  `atlas_release` (otherwise `stamp_shape`); an invalid block is `schema_v2`.
- **Readers first.** A store must not add a capabilities block or take the
  capability stamp until every reader and writer of that store understands
  capabilities. A reader that does not rejects the store — a `capabilities`
  key is a critical `schema_v2` and the capability stamp a critical
  `stamp_shape`. See [Upgrade a store](/atlas/guides/upgrade-a-store/).
- **No silent downgrade.** A capability must not be disabled while the store
  still holds dependent content (raw envelopes, a JDex registry, redirects)
  unless a validated migration removes or converts it. Turning JDex off after
  a migration is the critical `JDEX-REGRESSION`.

The two capabilities are independent: raw does not need JDex and JDex does not
need raw. No CLI command switches raw on; it is an operator decision taken
once the contract's activation prerequisites are in place (an admission
service issuing signed receipts for the store's security domain, server-side
upload and receipt verification, the two `.gitattributes` lines, and a
coordinated Git and LFS backup). JDex is switched on by the migration itself.

## When capability checks run

A store "activates" the capability surfaces — the eligibility manifest,
the extra JSON keys in compile output and the fleet-policy decision — when any
of these is true: it has a `capabilities` block, it has
`.atlas/redirects.yaml`, it contains raw files, or a fleet-policy binding
resolves. A store with none of these produces plain compile output, with
none of the extra keys.

## Related pages

- [CONTRACT.json reference](/atlas/reference/contract/)
- [Upgrade a store](/atlas/guides/upgrade-a-store/)
- [Raw evidence and provenance](/atlas/concepts/raw-evidence/)
- [JDex numbering](/atlas/concepts/jdex/)

## Sources

`scripts/atlas_cli/core/schema.py`, `scripts/atlas_cli/core/capabilities.py`,
`scripts/atlas_cli/schemas/capabilities-v1.schema.json`,
`scripts/atlas_cli/commands/init.py`, `scripts/atlas_cli/commands/jdex_cmd.py`,
`scripts/atlas_cli/core/eligibility.py`,
the locked store contract under `references/contracts/` (`compatibility`,
`capabilities`),
`references/help/getting-started.md`, `SKILL.md`

---
title: CONTRACT.json
description: Reference for the store contract file, covering every key atlas init writes, page_contract, the optional capabilities block, atlas_release stamps, SCHEMA 1.0 and 2.0, and schema.d overlays.
---

Every Atlas store has exactly one contract file at its root. That file is normally `CONTRACT.json`; older stores may have the legacy `SCHEMA.json` instead. The contract file declares the store's identity, which page types it expects, what compile enforces, and (from contract 0.14.0) which optional capabilities the store uses. `atlas compile` reads it first and fails closed if it is missing, unreadable, or has the wrong shape.

The conceptual background is in [the store contract](/atlas/concepts/store-contract/). This page is the key-by-key reference.

:::note[Contract versions]
Contract 0.14.0 defines the optional `capabilities` block. `atlas init` writes `atlas_release: "0.13.0"`; only tooling that also writes a `capabilities` block stamps `0.14.0`.
:::

## CONTRACT.json or SCHEMA.json

| Situation | Result |
|---|---|
| Only `CONTRACT.json` | The current contract file. `atlas init` writes this. |
| Only `SCHEMA.json` | The legacy file name. It is read only with a legacy stamp (see [stamps](#atlas_release-stamps)). |
| Both present | Critical `schema_present`: `both SCHEMA.json and CONTRACT.json present; a store must have exactly one contract file`. |
| Neither present | Critical `schema_present`: `missing SCHEMA.json or CONTRACT.json`. |
| Either is a symlink | Refused: `… is a symlink; refusing to use it as the contract file`. `atlas init` also refuses to write through a symlink. |

`atlas init --force` writes the new `CONTRACT.json` first and only then removes a stale `SCHEMA.json`. If a write fails, the store keeps a contract file, or at worst has both, which fails closed. It never ends up with neither.

## What atlas init writes

`atlas init` writes `CONTRACT.json`, `index.md`, `log.md`, and a `templates/` folder with the 11 templates from `references/templates/`. The keys always come out in this order: `schema_version`, `atlas_id`, `title`, `atlas_release`, `structure`, `compile`, `templates`, `types`, `memory`, `query`. With `--schema-version 2.0`, a `recall` block is added at the end.

This is the real output of `atlas init` in a folder called `example-atlas`, with `templates.by_type` shortened to two of its ten entries:

```json
{
  "schema_version": "1.0",
  "atlas_id": "example-atlas",
  "title": "New Atlas",
  "atlas_release": "0.13.0",
  "structure": {
    "free_layout": true,
    "staging_dir": "staging",
    "require_index_in_folders": true,
    "reserved_names": ["index.md", "log.md", "staging", "schema.d"]
  },
  "compile": {
    "hard_fail": true,
    "allow_inline_ignores": true,
    "min_body_chars": 40,
    "structure": { "mode": "off" },
    "core_checks": [
      "okf_compliance",
      "frontmatter",
      "internal_links",
      "not_just_links",
      "schema_present",
      "no_answerable_in_staging",
      "index_md_present",
      "index_md_listing"
    ],
    "simplicity_budget": {
      "max_required_frontmatter_keys_per_type": 8,
      "max_required_sections_per_type": 6
    },
    "page_contract": {
      "when_work_id": { "require_kind": "implements" },
      "when_type": { "protostar": { "require_kind": "derived_from" } },
      "forming_requires_type": "protostar"
    }
  },
  "templates": {
    "directory": "templates/",
    "by_type": {
      "experience": {
        "file": "templates/experience.md",
        "frontmatter": { "required": ["type", "title", "created", "work_id"], "recommended": [] },
        "sections": { "required": [], "recommended": [] }
      },
      "decision": {
        "file": "templates/decision.md",
        "frontmatter": { "required": ["type", "title", "created"], "recommended": [] },
        "sections": { "required": [], "recommended": [] }
      }
    }
  },
  "types": {
    "recommended": ["experience", "decision", "lesson", "recipe", "work", "protostar", "gist", "schema", "memory"],
    "unconstrained": []
  },
  "memory": { "layers": ["schema", "gist", "memory"] },
  "query": {
    "default_mode": "local",
    "search_engine": "grep",
    "fallback": "rg",
    "staging_visible": false
  }
}
```

`templates.by_type` has entries for ten types: `experience`, `decision`, `work`, `document`, `protostar`, `lesson`, `recipe`, `memory`, `gist` and `schema`. Only `experience` and `work` require `work_id`; the other eight require `type`, `title` and `created`. `frame` has a template file but no `by_type` entry. `atlas_id` is the folder name, or `new-atlas` if the name is empty.

## Root keys

The table says whether the CLI acts on each key. A **descriptive** key is written by `atlas init` and kept for people and other tools, but no code path in `scripts/atlas_cli/` reads it.

| Key | Type | Written by init | Read by the CLI | Meaning |
|---|---|---|---|---|
| `schema_version` | string | `"1.0"` or `"2.0"` | yes | The contract envelope version. A missing or empty value counts as `"1.0"`. `"2.0"` turns on strict validation against `store-v2.schema.json`. |
| `atlas_id` | string | the folder name | yes | Store identity: `host/org/repo` for a mounted store. It must not be empty (`schema_shape`). |
| `title` | string | `"New Atlas"` | no | Human title. |
| `description` | string | no | no | Optional human description. |
| `atlas_release` | string | `"0.13.0"` | yes | The stamp that, together with the file name and `memory.layers`, picks the contract shape. See [stamps](#atlas_release-stamps). |
| `structure` | object | yes | partly | Layout settings; see [structure](#structure). |
| `compile` | object | yes | partly | Compile gate settings; see [compile](#compile). |
| `templates` | object | yes | yes | `directory` (descriptive) and `by_type`, the per-type frontmatter contract. |
| `types` | object | yes | yes | `recommended` and `unconstrained` type lists. |
| `memory` | object | yes | yes | Memory layers and rung; see [memory](#memory). |
| `query` | object | yes | partly | Only `query.search_engine` is read; see [query](#query). |
| `recall` | object | 2.0 only | yes | Recall policy; see [recall](#recall-schema-20). |
| `capabilities` | object | no | yes | Contract 0.14.0 optional capabilities; see [capabilities](#capabilities). |
| `required_root_fields` | string array | no | yes | Overrides the required root keys. Default: `schema_version`, `atlas_id`, `structure`, `compile`. A missing one is critical `schema_shape`. |
| `relations` | object | no | yes (graph) | `relations.recommended_kinds` is reported as the relation vocabulary by `atlas graph`. |
| `mesh`, `sources_profile` | object | no | no | Descriptive blocks allowed by the 2.0 schema. |
| `bindings`, `presets` | object | no | yes (2.0) | Policy bindings and extra recall presets, usually contributed by `schema.d/` overlays. Overlay names are namespaced `<contribution-id>:`. |

`validate_schema_shape` also requires `templates`, `templates.by_type`, `structure` and `compile` to be objects when present, and enforces the simplicity budget. All of these failures are critical `schema_shape`.

## structure

| Key | Default | Read | Meaning |
|---|---|---|---|
| `free_layout` | `true` | no | Declares that folders are free-form. |
| `staging_dir` | `"staging"` | yes | Name of the staging folder. Compile fails `no_answerable_in_staging` when it holds answerable pages, and `atlas promote` moves pages out of it. Recall never searches it. `atlas init` does not create the folder. |
| `require_index_in_folders` | `true` | yes | When true, every content folder needs an `index.md` that lists its pages (`index_md_present`, `index_md_listing`). |
| `reserved_names` | `index.md`, `log.md`, `staging`, `schema.d` | no | Names reserved by Atlas. The page walk always skips `staging`, `templates`, `mesh`, `schema.d`, `.atlas`, `.atlas-index` and `.git`, whatever this list says. |

## compile

| Key | Default | Read | Meaning |
|---|---|---|---|
| `hard_fail` | `true` | no | Declares that compile is a hard gate. Compile always exits 2 on a critical finding and 1 on a blocking warning, whatever this says (see [exit codes](/atlas/reference/exit-codes/#atlas-compile)). |
| `allow_inline_ignores` | `true` | yes | When `false`, `<!-- atlas-ignore: … -->` comments stop silencing `schema_cue_claim` and the memory-ladder findings. The core page checks always honour inline ignores. See [inline ignores](/atlas/reference/diagnostics/#inline-ignores). |
| `min_body_chars` | `40` | yes | Fewer non-link prose characters than this in a body gives `not_just_links`. |
| `structure.mode` | `"off"` | yes | `off`, `warn` or `error` for the organisation-structure (`schema_cue_claim`) findings. Any other value is critical `structure_mode`. A missing block or key means `off`. |
| `core_checks` | eight names | no | Lists the core checks for readers. The checks always run; this list does not switch them on or off. |
| `simplicity_budget.max_required_frontmatter_keys_per_type` | `8` | yes | Maximum length of `templates.by_type.<type>.frontmatter.required`. |
| `simplicity_budget.max_required_sections_per_type` | `6` | yes | Maximum length of `templates.by_type.<type>.sections.required`. |
| `page_contract` | see below | yes | Per-page relation rules. |

### core_checks

The eight names `atlas init` lists match the core findings of `atlas compile`. Each is described in the [diagnostics reference](/atlas/reference/diagnostics/):

| Check | What it enforces |
|---|---|
| `frontmatter` | Each page has YAML frontmatter, and it parses. |
| `okf_compliance` | The frontmatter has a non-empty `type`. |
| `internal_links` | Relative Markdown links resolve inside the store. |
| `not_just_links` | The body has at least `min_body_chars` of prose that is not links. |
| `schema_present` | Exactly one valid contract file exists. |
| `no_answerable_in_staging` | Nothing answerable is left in the staging folder. |
| `index_md_present` | Each content folder has an `index.md`. |
| `index_md_listing` | Each folder `index.md` links every page in its folder. |

## page_contract

`compile.page_contract` holds the per-page relation rules. Its findings have id `page_contract` and are blocking warnings. Every key is optional; a missing block means only the `templates.by_type` required-key rule applies.

| Key | Init value | Rule |
|---|---|---|
| (`templates.by_type.<type>.frontmatter.required`) | per type | A page whose `type` has a `by_type` block must have every listed key, with a value that is not blank: `type <t> missing required frontmatter '<key>'`. |
| `when_work_id.require_kind` | `implements` | A page that sets `work_id` (other than a `work` page) needs a `relates_to` entry of this kind: `work_id set but no relates_to kind=implements`. If the block is present without the key, the kind defaults to `implements`. |
| `when_type.<type>.require_kind` | `protostar → derived_from` | A page of `<type>` needs a `relates_to` entry of this kind: `type protostar missing relates_to kind=derived_from`. |
| `forming_requires_type` | `protostar` | `kva: forming` is only allowed on this type. The check covers pages whose type is in `forming_from_types`: `kva=forming requires type=protostar (got document)`. |
| `forming_from_types` | not written (default `["document"]`) | The types the forming rule applies to. An empty list applies it to every type. |

`atlas schema upgrade --apply` copies `page_contract`, and each type's required keys, into bindings in the `atlas-compat-v1` overlay (see [overlays](#schemad-overlays)).

## templates and types

| Key | Meaning |
|---|---|
| `templates.directory` | Descriptive. `atlas init` copies templates into `templates/`. |
| `templates.by_type.<type>.file` | Template path. |
| `templates.by_type.<type>.frontmatter.required` | Keys each page of this type must carry; enforced by `page_contract`. |
| `templates.by_type.<type>.frontmatter.recommended` | Advisory only. |
| `templates.by_type.<type>.sections.required` / `.recommended` | Counted against the simplicity budget. Section headings are not checked in pages. |
| `types.recommended` | The type vocabulary. Types are recommendations, not a closed enum. A recommended type with no `by_type.<type>.frontmatter.required` that is not in `unconstrained` gives the blocking warning `schema_type_contract`. |
| `types.unconstrained` | Recommended types that deliberately have no frontmatter contract. |

The page types and their template frontmatter are on the [page types](/atlas/reference/page-types/) page.

## memory

| Key | Values | Meaning |
|---|---|---|
| `memory.layers` | `["schema", "gist", "memory"]` (current), `["frame", "gist", "memory"]` (in beta), `["frame", "gist", "page"]` (shipped beta) | The memory layer shape. It must agree with the stamp and file name. |
| `memory.rung` | `info` (default), `warn`, `error` | Severity of the memory-ladder findings (`legacy_document`, `missing_gist`, `gist_parent`, `frame_members`). Written only by `atlas schema memory-rung --set <rung>`. See [memory layers](/atlas/concepts/memory-layers/). |
| `memory.legacy_types` | `["document"]` | Fixed: the only legacy type. |

The block may hold no other keys. On a store that is not 2.0, an extra key or a wrong `layers` or `legacy_types` value is critical `memory_contract`; on a 2.0 store, it fails `schema_v2`.

## query

| Key | Default | Read | Meaning |
|---|---|---|---|
| `search_engine` | `grep` | yes | The last-resort recall engine default. `bm25` selects `bm25`; any other value selects `grep`. An `atlas-mesh.json` `recall.engine`, `ATLAS_RECALL_ENGINE` and `--engine` all override it. See [environment](/atlas/reference/environment/#recall-engine-precedence). |
| `default_mode` | `local` | no | Descriptive. |
| `fallback` | `rg` | no | Descriptive. |
| `staging_visible` | `false` | no | Descriptive. Recall never searches staging, whatever this says. |

## recall (SCHEMA 2.0)

`recall` is validated against `recall-v1.schema.json`, and only on `schema_version: "2.0"`. `atlas init --schema-version 2.0` and `atlas schema upgrade --apply` write it disabled:

```json
"recall": {
  "version": 1,
  "enabled": false,
  "preset": null,
  "overrides": {},
  "ceilings": {
    "max_hits": 100,
    "max_hops": 3,
    "max_nodes": 200,
    "max_edges": 1000,
    "max_evidence_bytes": 65536
  }
}
```

| Key | Validation | Meaning |
|---|---|---|
| `version` | required, const `1` | Policy version. |
| `enabled` | boolean, default `false` | When `true`, `atlas compile` builds the recall index (`recall_index`), and recall uses the profile instead of the engine preference. Set it with `atlas recall activate` and clear it with `atlas recall disable`. |
| `preset` | string or `null` | A built-in profile (`atlas:scan`, `atlas:ranked`, `atlas:ranked-graph`, `atlas:tgrep`) or a contributed preset. `null` means `atlas:ranked`. |
| `overrides.coarse` / `rank` / `retrieve` | stage objects | `driver` is one of `scan`, `sqlite-fts5`, `pages-graph` or `tgrep`. `max_hops` is 0–8. `weights` has `primary`, `secondary` and `body`, each a number ≥ 0. |
| `overrides.limits`, `ceilings` | limit objects | `max_hits` 0–1000, `max_hops` 0–8, `max_nodes` 0–10000, `max_edges` 0–10000, `max_evidence_bytes` 0–1048576. A requested limit is clamped to the ceiling. |

No other keys are allowed (`unevaluatedProperties: false`). See [atlas recall](/atlas/reference/cli/recall/).

## capabilities

`capabilities` is the only key that distinguishes store contract 0.14.0 from 0.13.0. It is optional. An absent block, or an absent `raw` or `jdex` key, means that capability is disabled with the defaults below. Values may be stricter (lower) than the defaults, never higher. The block is validated against `capabilities-v1.schema.json` on both 1.0 and 2.0 stores, and allows no other keys. Validation failures are critical `schema_v2`, for example `capabilities.raw.inline_max_bytes: 300000 is greater than the maximum of 262144`.

### capabilities.raw

| Key | Value | Default | Meaning |
|---|---|---|---|
| `enabled` | boolean | `false` | Allows raw evidence captures (`*.raw.md`, `*.raw.blob`). With `false`, any raw file in the store is critical `RAW-CAPABILITY-DISABLED`, and `atlas ingest` refuses with exit 3. Only the JSON value `true` enables it. |
| `inline_max_bytes` | integer 1–262144 | `262144` | Largest payload stored inline in the envelope. |
| `frontmatter_max_bytes` | integer 1–16384 | `16384` | Largest envelope frontmatter. |
| `approval_threshold_bytes` | integer 1–104857600 | `104857600` | Payloads above this need a large-object approval from the admission service. |
| `security_domain` | `^[a-z0-9][a-z0-9-]{1,62}$` | none | Required when `enabled` is `true`. Informational for clients; the admission service enforces its own trusted copy, so editing this value changes nothing server-side. |
| `activated_at` | `YYYY-MM-DD` | none | Required when `enabled` is `true`. |

### capabilities.jdex

| Key | Value | Default | Meaning |
|---|---|---|---|
| `enabled` | boolean | `false` | Turns on the JDex overlay: registry checks (`JDEX-RULE`), placement, redirects and archive rules. |
| `profile` | const `"0.1.1"` | `"0.1.1"` | JDex profile version. |
| `registry` | non-empty string | `"00 System/00.00 JDex/jdex.md"` | Store-relative path of the JDex registry. |
| `inbox_stale_days` | integer ≥ 1 | `7` | Inbox items older than this give the non-blocking `JDEX-RULE` `JD013`. |
| `redirects` | const `".atlas/redirects.yaml"` | `".atlas/redirects.yaml"` | Path of the redirects file. |
| `migrated_at` | `YYYY-MM-DD` | none | Set by `atlas jdex migrate --apply`. If present, `migration_receipt` is required. |
| `migration_receipt` | `^\.atlas/jdex-migration/<ULID>\.json$` | none | The migration receipt. `<ULID>` is 26 Crockford base32 characters. |

`atlas jdex migrate --apply` is the only command that writes `capabilities`. It merges `enabled: true`, `profile`, `registry`, `redirects`, `migrated_at` and `migration_receipt` into `capabilities.jdex`, and sets `atlas_release` to `"0.14.0"`. `atlas jdex migrate --rollback` puts back the `jdex` block that was there before the migration, or removes it. The `raw` block is edited by hand.

:::caution[Format versus policy]
The contract decides only whether a store is technically valid. All four raw/JDex combinations are valid. Whether a managed store must use JDex is decided by [fleet policy](/atlas/concepts/fleet-policy/), which is the only source of `JDEX-*` policy findings. A contract parser must never fail a store because JDex is absent.
:::

## atlas_release stamps

`atlas_release` is checked against the contract file name and `memory.layers`. A mismatch is critical `stamp_shape`.

| File | `atlas_release` | `memory.layers` | Shape |
|---|---|---|---|
| `CONTRACT.json` | `0.13.0` (written by `atlas init` and `atlas memory-migrate`) | `[schema, gist, memory]` | current |
| `CONTRACT.json` | `0.14.0` (required with a `capabilities` block) | `[schema, gist, memory]` | current |
| `CONTRACT.json` | `0.13.0-beta.3`, `0.13.0-beta.4`, `0.13.0-beta.7` (read only) | `[schema, gist, memory]` | current |
| `CONTRACT.json` | anything else, or other layers | any | `stamp_shape` |
| `SCHEMA.json` | absent or `0.13.0-beta` | `[frame, gist, page]` or absent | shipped beta |
| `SCHEMA.json` | `0.13.0-beta.2` | any | in beta |
| `SCHEMA.json` | absent | `[frame, gist, memory]`, or absent on a full beta.2 init document | in beta |
| `SCHEMA.json` | any current stamp (`0.13.0`, `0.14.0`, the beta.3/4/7 stamps) | any | `stamp_shape`: `SCHEMA.json cannot carry atlas_release=…` |
| `SCHEMA.json` | any other value | any | `stamp_shape`: an unknown stamp always fails closed |

Two rules govern `0.14.0`:

- **Capabilities need the new stamp.** A contract with a `capabilities` key and any `atlas_release` other than `"0.14.0"` fails `stamp_shape` with `a capabilities block requires atlas_release '0.14.0' (found …); restamp required`. A `0.14.0` stamp without capabilities is valid.
- **Readers first.** A store must not add a `capabilities` block or restamp to `0.14.0` until every reader and writer of that store understands contract 0.14.0. Readers that predate it fail such a store, reporting `schema_v2` for the unknown `capabilities` key and `stamp_shape` for the `0.14.0` stamp. Current readers accept every valid `0.13.0` contract unchanged. See [Upgrade a store](/atlas/guides/upgrade-a-store/).

A store must also not disable a capability while it still holds content that depends on it (raw envelopes, a JDex registry, redirects), unless a validated migration removes or converts that content.

To move a store onto the current shape:

| Starting point | Command | Result |
|---|---|---|
| `SCHEMA.json` (shipped beta or in beta) | `atlas memory-migrate --operation apply` | Writes `CONTRACT.json` stamped `0.13.0` with layers `[schema, gist, memory]`, and removes `SCHEMA.json`. |
| `CONTRACT.json` with a `0.13.0-beta.3/4/7` stamp | `atlas memory-migrate --operation apply --batch restamp` | Rewrites only the `atlas_release` string value, to `0.13.0`, and leaves every other byte unchanged. It refuses, with no writes, if it cannot verify that single-value change. |
| A current `0.13.0` store adopting JDex | `atlas jdex migrate --dry-run`, then `--apply` | Adds `capabilities.jdex` and stamps `0.14.0`. |
| A current store enabling raw evidence | edit `capabilities.raw` by hand | You must also set `atlas_release` to `0.14.0` yourself. |

See [upgrade a store](/atlas/guides/upgrade-a-store/).

## SCHEMA 1.0 and 2.0

`schema_version` picks how strictly the contract is validated. It does not decide which file name is used.

| | 1.0 (default) | 2.0 |
|---|---|---|
| Created by | `atlas init` | `atlas init --schema-version 2.0`, or `atlas schema upgrade --apply` |
| Root keys | open; unknown keys are tolerated | closed: `store-v2.schema.json` with `unevaluatedProperties: false` |
| Allowed root keys | any | `schema_version`, `atlas_id`, `title`, `description`, `structure`, `compile`, `templates`, `types`, `query`, `relations`, `mesh`, `sources_profile`, `required_root_fields`, `bindings`, `presets`, `recall`, `memory`, `atlas_release`, `capabilities` |
| `recall` block | ignored | validated against `recall-v1.schema.json`; enables `atlas recall activate`, profiles and the compile-built index |
| `memory` block | checked by compile (`memory_contract`) | checked by the schema: `rung` is `info`, `warn` or `error`; `layers` is one of the three shapes; `legacy_types` is const `["document"]` |
| Errors | `schema_shape`, `schema_contract` | also `schema_v2`, for example `$.recall.version: …` |

`atlas schema upgrade --to 2.0` previews the change. With `--apply`, it:

- sets `schema_version` to `"2.0"`;
- adds a disabled `recall` block, or forces `enabled: false` on an existing one;
- writes a compatibility overlay, `schema.d/atlas-compat-v1.json`, with its receipt.

The contract file is replaced atomically, through `<contract>.json.upgrade`, while the store writer lock (`.atlas-upgrade.lock`) is held. Recall stays disabled until you run `atlas recall activate`.

## schema.d overlays

A package can extend a store's contract without editing it, by installing an overlay into `schema.d/`:

| File | Written by | Content |
|---|---|---|
| `schema.d/<cid>.json` | `atlas schema install`, `atlas schema new`, `atlas schema upgrade --apply` | The overlay. `<cid>` is a kebab-case contribution id. |
| `schema.d/<cid>.receipt.json` | the same commands | `{"id": "<cid>", "written": [<paths>], "added_types": [<types>]}`: every path the install wrote, and the types it added. |

The effective contract is the core contract with every overlay merged in, file by file in sorted order. The merge rules are:

| Overlay key | Rule | Finding when broken |
|---|---|---|
| `contribution_id` | Must equal the file name stem. | `overlay_id` |
| `claimed_folders` | A list of store folders the package may write. | `overlay_claimed` |
| `templates.by_type.<type>` | Adds new kebab-case types only. It must not change a core type: `experience`, `decision`, `work`, `document`, `protostar`, `lesson`, `recipe`, `memory`, `gist`, `frame`, `schema`, or any type the core contract defines. Two overlays must not define the same type. | `overlay_templates`, `overlay_type_name`, `overlay_key_clash` |
| `types` | Merged as a union with the core lists. | `overlay_key_clash` |
| `bindings`, `presets` | Merged under the namespace `<cid>:`. An unqualified name is prefixed; a name in another namespace is refused. | `overlay_bindings`, `overlay_key_clash` |
| `<cid with - replaced by _>` | The single package-metadata slot. It must be an object; it is recorded but never merged or read. | `overlay_key_clash` |
| `schema_version`, `atlas_id`, `title`, `description`, `structure`, `compile`, `query`, `mesh`, `sources_profile`, `recall`, `memory` | Forbidden: an overlay can never replace a core key. | `overlay_core_clash` |

Receipts are checked too. A receipt that lists a path outside `schema.d/` and outside the overlay's claimed folders, or a path that escapes the store, is critical `overlay_receipt`; so is an installed overlay with no receipt. Overlay findings are listed in [diagnostics](/atlas/reference/diagnostics/#schemad-overlay-findings).

## A complete example

A SCHEMA 2.0 store that has adopted both capabilities and set its memory rung to `warn`, shortened in `templates.by_type`. Every value passes `store-v2.schema.json`, `capabilities-v1.schema.json` and the stamp check:

```json
{
  "schema_version": "2.0",
  "atlas_id": "example.org/test-owner/test-store",
  "title": "Test Store",
  "atlas_release": "0.14.0",
  "structure": {
    "free_layout": true,
    "staging_dir": "staging",
    "require_index_in_folders": true,
    "reserved_names": ["index.md", "log.md", "staging", "schema.d"]
  },
  "compile": {
    "hard_fail": true,
    "allow_inline_ignores": true,
    "min_body_chars": 40,
    "structure": { "mode": "off" },
    "core_checks": [
      "okf_compliance", "frontmatter", "internal_links", "not_just_links",
      "schema_present", "no_answerable_in_staging", "index_md_present", "index_md_listing"
    ],
    "simplicity_budget": {
      "max_required_frontmatter_keys_per_type": 8,
      "max_required_sections_per_type": 6
    },
    "page_contract": {
      "when_work_id": { "require_kind": "implements" },
      "when_type": { "protostar": { "require_kind": "derived_from" } },
      "forming_requires_type": "protostar"
    }
  },
  "templates": {
    "directory": "templates/",
    "by_type": {
      "work": {
        "file": "templates/work.md",
        "frontmatter": { "required": ["type", "title", "created", "work_id"], "recommended": [] },
        "sections": { "required": [], "recommended": [] }
      }
    }
  },
  "types": {
    "recommended": ["experience", "decision", "lesson", "recipe", "work", "protostar", "gist", "schema", "memory"],
    "unconstrained": []
  },
  "memory": { "rung": "warn", "layers": ["schema", "gist", "memory"] },
  "query": { "default_mode": "local", "search_engine": "grep", "fallback": "rg", "staging_visible": false },
  "recall": {
    "version": 1,
    "enabled": false,
    "preset": null,
    "overrides": {},
    "ceilings": { "max_hits": 100, "max_hops": 3, "max_nodes": 200, "max_edges": 1000, "max_evidence_bytes": 65536 }
  },
  "capabilities": {
    "raw": {
      "enabled": true,
      "inline_max_bytes": 131072,
      "frontmatter_max_bytes": 16384,
      "approval_threshold_bytes": 52428800,
      "security_domain": "docs-steward",
      "activated_at": "2027-03-01"
    },
    "jdex": {
      "enabled": true,
      "profile": "0.1.1",
      "registry": "00 System/00.00 JDex/jdex.md",
      "inbox_stale_days": 7,
      "redirects": ".atlas/redirects.yaml",
      "migrated_at": "2027-02-26",
      "migration_receipt": ".atlas/jdex-migration/01JG2Y6M4K8T3N5P7R9S0V2W4X.json"
    }
  }
}
```

With this shortened `by_type`, compile would also report `schema_type_contract` for every other recommended type. A real store keeps all ten entries.

## Sources

- `scripts/atlas_cli/commands/init.py`
- `scripts/atlas_cli/core/schema.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/core/recall_config.py`
- `scripts/atlas_cli/core/schema_upgrade.py`
- `scripts/atlas_cli/core/overlay.py`
- `scripts/atlas_cli/core/engine_preference.py`
- `scripts/atlas_cli/core/graph.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/commands/memory_migrate.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/commands/schema_cmd.py`
- `scripts/atlas_cli/schemas/store-v2.schema.json`
- `scripts/atlas_cli/schemas/recall-v1.schema.json`
- `scripts/atlas_cli/schemas/capabilities-v1.schema.json`
- `references/SCHEMA.contract.json`
- `references/contracts/0.14.0/CONTRACT.json`
- `references/templates/`

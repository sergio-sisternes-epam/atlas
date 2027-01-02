---
title: Upgrade a store
description: Move older stores to the current contract, opt into SCHEMA 2.0 recall and the memory rung, and turn on v0.15.0 capabilities in the safe order.
---

A store records its shape in one contract file at its root: `CONTRACT.json` on current stores, and `SCHEMA.json` on stores created before the current contract shape. Upgrades are explicit, operator-chosen commands. Install, compile and `atlas schema upgrade` never migrate a store by themselves. This page walks through each upgrade in the order you would normally apply it. Every step was run on a scratch store, and the outputs are real.

For the contract itself, read [Store contract](/atlas/concepts/store-contract/) and [Contract reference](/atlas/reference/contract/).

:::note[Which steps apply to your store]
Steps 1 to 3 upgrade **older stores**, created by earlier Atlas releases, that still use `SCHEMA.json` or carry a beta contract stamp. A store created by `atlas init` in the current release is already current: `assess` reports `lineage: current` with the base stamp `0.13.0`, so go straight to [Step 4](#step-4-move-to-schema-20-and-turn-on-ranked-recall). Steps 4 to 6 are opt-in upgrades for any store.
:::

| Upgrade | Command | Changes |
| --- | --- | --- |
| Pre-beta or eligible in-beta → current contract | `atlas memory-migrate --operation apply --batch contract-file` | `SCHEMA.json` → `CONTRACT.json`, `atlas_release` `0.13.0`, `memory.layers`, schema pages for gist folders |
| Beta stamp → `0.13.0` | `atlas memory-migrate --operation apply --batch restamp` | Only the `atlas_release` string |
| SCHEMA 1.0 → 2.0 | `atlas schema upgrade --to 2.0 --apply` | Schema version, compatibility overlay. Recall stays disabled. |
| Enable ranked recall | `atlas recall activate` | `recall.enabled`, profile |
| Memory rung | `atlas schema memory-rung --set warn` | `memory.rung` |
| Contract capabilities (`raw`, `jdex`) | `atlas jdex migrate --apply` for JDex; a steward's reviewed `CONTRACT.json` edit for raw | `atlas_release` `0.14.0`, `capabilities` |

:::note
`atlas migrate SOURCE` is **not** an upgrade command. It copies external content into `staging/` for an agent to rewrite as pages, and compile stays red until staging is empty. To relocate or rehost a store, use path `migrate` and `atlas store rehost`. See [atlas migrate and promote](/atlas/reference/cli/migrate-and-promote/).
:::

## Accepted contract shapes

Compile reads more contract shapes than current Atlas writes. The contract file name, `atlas_release` and `memory.layers` must agree, or compile fails closed with `stamp_shape`:

| Contract file | `atlas_release` | `memory.layers` | Compile reads it as | Written by |
| --- | --- | --- | --- | --- |
| `CONTRACT.json` | `0.13.0` | `["schema", "gist", "memory"]` | Current. | `atlas init`; both `memory-migrate` batches |
| `CONTRACT.json` | `0.14.0` | `["schema", "gist", "memory"]` | Current, with the capability stamp. Required whenever a `capabilities` key is present, even `{}`. | `atlas jdex migrate --apply`; a steward's reviewed edit for raw |
| `CONTRACT.json` | `0.13.0-beta.3`, `0.13.0-beta.4` or `0.13.0-beta.7` | `["schema", "gist", "memory"]` | Current. | Nothing; `--batch restamp` moves them to `0.13.0` |
| `SCHEMA.json` | absent or `0.13.0-beta` | `["frame", "gist", "page"]`, or no `memory` key | Shipped-beta shape, compiled under the older frame rules (`frame_members`). | Nothing |
| `SCHEMA.json` | `0.13.0-beta.2`; or absent or `0.13.0-beta` with `["frame", "gist", "memory"]`; or an unstamped full beta.2 `atlas init` document | as stated | In-beta shape, also compiled under the older frame rules. | Nothing |
| `SCHEMA.json` | any other value, such as `0.12.0` or a current stamp | any | Critical `stamp_shape` until you migrate the contract file. | Nothing |
| `CONTRACT.json` | any other stamp, or other layers | any | Critical `stamp_shape`. | Nothing |
| Both files present | — | — | Critical `schema_present`. | Nothing |

:::note[Contract stamps are not Atlas releases]
`atlas_release` holds a [contract stamp](/atlas/reference/contract/#atlas_release-stamps), the version of the `CONTRACT.json` format, not the Atlas release that `atlas --version` prints. The current release writes the base stamp `0.13.0`, and the capability stamp `0.14.0` together with a `capabilities` block.
:::

The current release (`atlas, version 0.15.0`) reads every shape in this table. The numbers can mislead: released Atlas v0.14.x packages, such as a CI job still pinned to `v0.14.2`, do not understand `capabilities` or the capability stamp `0.14.0`. v0.15.0 is the first release that reads it.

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

Refusals exit `2`. All of them except the last write nothing:

| Situation | Result |
| --- | --- |
| `apply` without `--batch` | `refusing an unscoped or unattested 'migrate everything' request; pass an explicit --batch` |
| Unknown batch, such as the typo `restmap` | `unsupported --batch 'restmap'; supported batches are 'contract-file' (pre-beta or empty beta.2 init -> 0.13.0) and 'restamp' (current store stamp -> 0.13.0)` |
| In-beta stamp or shape that is not eligible | `in_beta_not_legacy` |
| Unreadable or ambiguous beta.2 content or templates | `beta2_content_ambiguous` / `beta2_contract_ambiguous` |
| A `frame.md` description that does not round-trip | `frame_description_not_round_trippable`. Writes `staging/memory-migrate-operator-steps.md` with the original description, and leaves the contract unchanged. |

`apply` holds the store writer lock while it runs. It writes in three stages: the new `CONTRACT.json` (and, for an empty beta.2 init, the replacement templates); then it removes the old contract file and retired templates; then it writes the schema pages and index cues and removes replaced `frame.md` files. If the first stage fails, it removes what that stage wrote and refuses with `refusing to leave a partial migration`. A failure in a later stage is not rolled back and leaves `.atlas-upgrade.lock` in place, so check the store against Git before you retry. Run the batch on a clean working tree.

Run `atlas compile --root .` afterwards and commit.

## Step 3: Restamp a beta store (optional)

A `CONTRACT.json` stamped `0.13.0-beta.3`, `0.13.0-beta.4` or `0.13.0-beta.7` keeps working, and `assess` reports it as eligible:

```text
atlas memory-migrate — ok
lineage: current
contract_file_eligible: false
atlas_release: 0.13.0-beta.7
restamp_eligible: true
note: write nothing
note: current store with an older accepted stamp; eligible for apply --batch restamp (atlas_release -> 0.13.0)
```

To move it to `0.13.0`:

```bash
atlas memory-migrate --root . --operation apply --batch restamp
```

```text
atlas memory-migrate — ok
lineage: current
atlas_release: 0.13.0
note: set atlas_release 0.13.0-beta.7 -> 0.13.0; no other key or file changed
note: compile this store with an Atlas 0.13.0 package; beta.13 and earlier packages fail closed on this stamp
```

Restamp replaces only the top-level `atlas_release` string inside the original bytes, keeping spacing, key order and line endings, and replaces the file atomically. On a store stamped `0.13.0` or `0.14.0` it changes nothing and exits `0`:

```text
atlas memory-migrate — ok
lineage: current
atlas_release: 0.14.0
note: already at current stamp; no-op write
```

Restamp refuses with `restamp_not_byte_safe` (duplicate or escaped keys, or a nested key with the same stamp) or `restamp_not_eligible`, and writes nothing.

:::caution[Readers first]
Restamp only once every reader of the store, including CI pinned through `atlas_ref`, runs Atlas release 0.13.0 or later; the current release qualifies. Older packages fail closed on the new stamp with `stamp_shape`. In this caution and in the `note:` line above (`an Atlas 0.13.0 package`), `0.13.0` is a release number. In `atlas_release: 0.13.0` it is the base contract stamp.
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

The preview checks the upgraded contract before anything is written:

- A root key that SCHEMA 2.0 does not know blocks the upgrade and is listed under `unknown_keys`. Move or remove it first.
- The upgraded contract must pass the 2.0 store schema, the capabilities check and every installed `schema.d/` overlay. Failures are listed under `target_errors` in `--json` output; the text preview shows only `ok=False`.
- A `capabilities` block is a known key and is carried over unchanged, as are `atlas_release` and every other key.

Real results from scratch stores:

| Starting contract | Preview | Detail |
| --- | --- | --- |
| `0.13.0`, no `capabilities` | `ok=True`, exit `0` | — |
| `0.14.0` with `capabilities: {}` | `ok=True`, exit `0` | The empty block survives the upgrade. |
| `0.14.0` with `raw.inline_max_bytes` `131072` and `jdex.inbox_stale_days` `14` | `ok=True`, exit `0` | After `--apply`, both limits are unchanged and compile is green. |
| `0.14.0` with `raw.inline_max_bytes` `300000` | `ok=False`, exit `2` | `target_errors`: `$.capabilities.raw.inline_max_bytes: 300000 is greater than the maximum of 262144` |
| `0.13.0` with `capabilities: {}` | `ok=False`, exit `2` | `target_errors`: `stamp_shape: a capabilities block requires atlas_release '0.14.0' (found '0.13.0'); restamp required` |
| `0.13.0` with an extra root key `owner_notes` | `ok=False`, exit `2` | Text output adds `unknown root keys block upgrade: owner_notes` and `unknown keys: owner_notes`; `--json` has `"unknown_keys": ["owner_notes"]`. |

`--apply` runs the same checks and refuses before it takes the lock or writes anything; for the `300000` store it prints `atlas schema — FAIL` and the same error, and exits `2`. When the checks pass, it takes the store writer lock, writes the compatibility overlay (`schema.d/atlas-compat-v1.json` and its receipt), then replaces `CONTRACT.json` atomically with `schema_version` `2.0` and a disabled `recall` block. If a step fails after the lock is taken, the lock stays for an operator to inspect.

SCHEMA 2.0 also parses page frontmatter as strict, safe YAML, and the preview does not check pages. A page that compiled on 1.0 can fail afterwards:

```text
CRITICAL (1):
  [frontmatter] notes/retry.md: invalid YAML frontmatter: mapping values are not allowed here
  in "<unicode string>", line 2, column 13:
    title: Retry: policy
                ^
```

Quote such values (`title: "Retry: policy"`), and remove duplicate keys and YAML aliases. Upgrade on a branch and run `atlas compile` before you merge.

Recall is still **disabled** (`grep`):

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

The memory rung sets the severity of the memory-ladder checks: `missing_gist`, `gist_parent` and `legacy_document`, plus `frame_members` on the older `SCHEMA.json` shapes. The default `info` never changes the exit code. The schema-folder checks (`schema_folder`, `schema_missing_from_index`, `stale_upper_page`) are always critical on a current contract, whatever the rung. Raise the rung only when the store is ready:

```bash
atlas schema memory-rung --set warn --root .
```

```text
atlas schema — ok
wrote CONTRACT.json memory.rung=warn
```

At `warn` these findings exit 1, and at `error` they exit 2. Before you raise the rung, clear `missing_gist` with path `remember` or [Optimise a store](/atlas/guides/optimise-a-store/).

## Step 6: Turn on v0.15.0 capabilities

The two contract capabilities, raw evidence and JDex, need the [capability stamp](/atlas/reference/contract/#atlas_release-stamps) `0.14.0`. Like every `atlas_release` value, `0.14.0` names a contract format, not an Atlas release: the package that understands it reports `atlas, version 0.15.0`.

JDex has a CLI writer: `atlas jdex migrate --apply` writes `capabilities.jdex` and the stamp for you. See [Migrate to JDex](/atlas/guides/jdex-migration/).

Raw evidence has none:

:::caution[Raw activation is a human steward action]
No CLI command enables `capabilities.raw`. A human steward activates raw evidence by editing `CONTRACT.json` in a reviewed change and then running `atlas compile`. This is the one supported exception to the rule that a contract changes only through the CLI: agents never hand-edit `CONTRACT.json`, and an agent that needs raw evidence stops and asks the steward. A CLI writer for this step is a planned follow-up before general availability.
:::

The steward's change sets `atlas_release` and adds the `capabilities` block, leaving every other key as it is. Excerpt of the two changed keys:

```json
{
  "atlas_release": "0.14.0",
  "capabilities": {
    "raw": { "enabled": true, "security_domain": "test-domain", "activated_at": "2026-12-01" }
  }
}
```

The stamp and the block must agree:

| Contract | Result |
| --- | --- |
| `0.13.0` with no `capabilities` | Valid. Capabilities are disabled. |
| `0.14.0` with or without `capabilities` | Valid. Assess reports `lineage: current`. |
| `0.13.0` with a `capabilities` block, even `{}` | Critical: `[stamp_shape] CONTRACT.json: a capabilities block requires atlas_release '0.14.0' (found '0.13.0'); restamp required` |
| `0.14.0` read by a released Atlas v0.14.x package, such as a CI job pinned to `v0.14.2` | Critical `stamp_shape` on the older reader, plus `schema_v2` for the `capabilities` key on a SCHEMA 2.0 store. |

The capability checks run on every store, whether or not it opts in. On a store without `capabilities`, `atlas compile --json` still reports the `capabilities`, `policy`, `jdex`, `raw` and `eligibility` keys, with capabilities disabled, and a run that is not `--dry-run` and has no critical findings publishes an eligibility manifest under `.atlas/indexes/eligibility/`. See [atlas compile](/atlas/reference/cli/compile/#what-is-written-and-when).

:::caution[Readers first]
Upgrade every reader and writer, including developer machines, agent installs and the CI `atlas_ref`, to an Atlas package that supports capabilities **before** you commit the `0.14.0` stamp. A package supports them when its `atlas compile --json` output has a `capabilities` key.
:::

Then finish the capability set-up. For raw, add the two `.gitattributes` lines and commit, as described in [Capture evidence](/atlas/guides/capture-evidence/). Then confirm:

```bash
atlas compile --root .
atlas compile --root . --json   # check the "capabilities" block
```

## Upgrading from v0.14: legacy `*.raw.md` pages

Atlas v0.15.0 reserves the suffix `*.raw.md` for admitted raw evidence envelopes. Before v0.15 the suffix was free, so some stores hold ordinary pages (for example `type: memory`) with that name. Those stores fail compile on v0.15.0 with `RAW-CAPABILITY-DISABLED`, `RAW-ATTRIBUTES`, `page_contract` and `SELECTOR-INVALID`, and with `RAW-MUTATED` for history commits that changed or moved them.

Atlas now treats such a file as a **legacy page**, an ordinary page, when all of these hold:

- The repository history is complete (not a shallow clone).
- The path was present, continuously along the first-parent history of `HEAD`, from a commit before raw capture was first enabled. The cut-off is the oldest first-parent commit whose `SCHEMA.json`, `CONTRACT.json` or `schema.d` overlay carries `capabilities.raw.enabled: true`. If no commit ever enabled raw capture, the whole history predates it.
- No admission receipt names the file (including through a redirect), and its frontmatter does not say `type: raw`.

`atlas compile` reports each one as a non-blocking `[RAW-LEGACY-PAGE]` finding naming the file, and applies the ordinary page checks. `relates_to` entries and links that point at a legacy page are checked as ordinary paths, with no selector requirement.

Why this is safe: the cut-off comes from Git ancestry, which is append-only, not from editable configuration or commit dates, so a backdated commit cannot move a real raw file before the cut-off. A `*.raw.md` file first added at or after the cut-off, or deleted and added again after it, is never legacy. Disabling raw capture later, renaming the contract file, or enabling raw on a side branch cannot move the cut-off later, and replace refs and grafts are ignored. Real admitted raw files keep immutability: modifying one is still `RAW-MUTATED`.

In a shallow clone the cut-off cannot be established, so nothing is exempt and the v0.15.0 behaviour applies. Fetch the full history (`git fetch --unshallow`) in CI.

To finish the migration, rename each legacy page to the documented `.memory.md` suffix and update references:

```bash
atlas mv --root . notes/old.raw.md notes/old.memory.md   # or: git mv, then fix links
atlas compile --root .
```

Renaming or deleting a legacy page does not raise `RAW-MUTATED`. Until you rename a legacy page, recall, the eligibility projection and `atlas jdex migrate` still exclude it by suffix, so run the rename before a JDex migration and before you expect the page in recall.

## The writer lock

These commands take the store writer lock `.atlas-upgrade.lock` while they change the store:

- `atlas schema new`, `install`, `uninstall`, `memory-rung` and `upgrade --apply`;
- `atlas init --force` on a store that already has a contract;
- `atlas memory-migrate --operation apply`;
- `atlas recall activate` and `atlas recall disable`;
- `atlas mv`, `atlas jdex rollback` and `atlas jdex archive`;
- `atlas ingest`, `atlas jdex migrate --apply` and `atlas jdex publish`.

The lock file starts with a tag for the command that took it, such as `schema-upgrade-2.0` or `mv`. A second writer refuses without writing, for example:

```text
atlas schema — FAIL
.atlas-upgrade.lock present: an Atlas command that writes the contract file or schema.d/ is running or was interrupted; retry when it finishes. Remove the lock only if no Atlas command is running and the contract file and schema.d/ have been checked
```

A lock left by an interrupted run is handled in one of two ways:

- **Ordinary locks** (every command in the list except the last line) are never reclaimed. The lock stays until an operator removes it.
- **Request-scoped leases** (`atlas ingest`, `atlas jdex migrate --apply` and `atlas jdex publish`) are released by the operating system when the process dies. Re-running exactly the same request, as the same user, reclaims that lease. Any other command, or a different request, still sees the lock as held.

:::caution
Delete `.atlas-upgrade.lock` only after you have confirmed that no Atlas command is running and you have checked the contract file and `schema.d/` against Git.
:::

## Sources

- `references/paths/memory-migrate.md`
- `references/paths/configure.md`
- `references/paths/schema.md`
- `references/paths/migrate.md`
- `scripts/atlas_cli/commands/memory_migrate.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/core/schema.py`
- `scripts/atlas_cli/core/schema_upgrade.py`
- `scripts/atlas_cli/core/frontmatter.py`
- `scripts/atlas_cli/commands/schema_cmd.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `references/contracts/0.14.0/CONTRACT.json`
- `CHANGELOG.md`

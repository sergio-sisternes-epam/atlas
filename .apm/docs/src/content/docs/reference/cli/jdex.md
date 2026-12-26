---
title: atlas jdex
description: JDex capability commands — check, compliance, migrate (dry-run, apply, publish, rollback), verify and archive — with options, output formats and per-mode exit codes.
---

`atlas jdex` covers the JDex contract capability (see
[JDex](/atlas/concepts/jdex/)). Planning, applying, publishing, rolling back
and compliance are separate operations; none of them deletes evidence or
rewrites history. Two operations write to `origin`: a coordinated
`migrate --apply` (remote migration lock and baseline tag) and
`migrate --publish` (the `atlas` branch). For the end-to-end procedure, see
[Migrate a store to JDex](/atlas/guides/jdex-migration/). The bundled
reference `$ATLAS_SKILL/references/raw-jdex.md`
([on GitHub](https://github.com/sergio-sisternes-epam/atlas/blob/main/references/raw-jdex.md))
is authoritative for the rules this page summarises.

## Synopsis

```text
atlas jdex check [--root R] [--now T] [--json]
atlas jdex compliance [--root R | --fleet INV --checkouts DIR] [--fleet-policy SRC] [--now T] [--attest] [--json]
atlas jdex migrate --dry-run [--jdex DRAFT] [--mapping MAP.jsonl] [--out DIR] [--local-only] [--fleet-policy SRC] [--now T] [--root R] [--json]
atlas jdex migrate --apply PLAN.json --approved-by SLUG [--staging DIR] [--local-only] [--fleet-policy SRC] [--now T] [--root R] [--json]
atlas jdex migrate --publish RECEIPT|ID [--fleet-policy SRC] [--now T] [--root R] [--json]
atlas jdex migrate --rollback RECEIPT|ID [--dry-run] [--local-only] [--fleet-policy SRC] [--now T] [--root R] [--json]
atlas jdex verify RECEIPT|ID [--root R] [--json]
atlas jdex archive (TARGET | --close AC.ID) [--year YYYY] [--now T] [--dry-run] [--no-commit] [--root R] [--json]
```

`migrate` needs exactly one of `--dry-run`, `--apply`, `--publish` or
`--rollback`; otherwise it prints
`atlas jdex migrate: choose exactly one of --dry-run, --apply, --publish, --rollback`
and exits `2`. `--dry-run` together with `--rollback` previews the rollback.

## Arguments

| Argument | Command | Meaning |
| --- | --- | --- |
| `RECEIPT\|ID` | `migrate --publish`, `migrate --rollback`, `verify` | A 26-character migration ID, or a receipt path; only the basename (`<ULID>.json`) is used, and the receipt is looked up at `.atlas/jdex-migration/<ULID>.json`. |
| `TARGET` | `archive` | A file or folder inside a registered ID to archive. Give either `TARGET` or `--close`. |

## Options

| Option | Commands | Meaning |
| --- | --- | --- |
| `--root TEXT` | all | Store root (default: current directory). |
| `--json` | all | Machine-readable output. |
| `--now TEXT` | check, compliance, migrate, archive | RFC 3339 clock for deterministic runs. It never refreshes the fleet policy cache. `verify` has no `--now`. |
| `--fleet-policy TEXT` | compliance, migrate (all modes) | Fleet policy source; see [Fleet policy](/atlas/concepts/fleet-policy/#binding-a-policy). |
| `--fleet TEXT` | compliance | Authoritative fleet inventory; requires `--checkouts`. |
| `--checkouts TEXT` | compliance | Directory holding store checkouts, searched up to three levels deep. |
| `--attest` | compliance | Content-free attestation (no paths, no titles). |
| `--fleet-compliance` | compliance | Accepted but has no effect: `jdex compliance` always treats `JDEX-POLICY-UNKNOWN` as critical. |
| `--dry-run` | migrate, archive | Plan only. With `--rollback`, preview the rollback (it still takes the writer lock). |
| `--apply TEXT` | migrate | A `<ULID>.plan.json` written by `--dry-run`. |
| `--publish TEXT` | migrate | Migration ID or receipt. |
| `--rollback TEXT` | migrate | Migration ID or receipt. |
| `--jdex TEXT` | migrate | Draft `jdex.md` registry, required while JDex is disabled. |
| `--mapping TEXT` | migrate | Mapping JSON Lines; see [Mapping rows](#mapping-rows). |
| `--out TEXT` | migrate | Plan directory outside the store. Without it, a new private temporary directory is used. |
| `--approved-by TEXT` | migrate | Steward slug (`^[a-z0-9][a-z0-9-]*$`), required for `--apply`. |
| `--staging TEXT` | migrate | Parent directory for the staging worktree, outside the store (default: the system temporary directory). |
| `--local-only` | migrate | Plan, apply or roll back without contacting `origin`. Required for `confidential_local_only` stores and for any plan created with it. `--publish` refuses it. |
| `--close TEXT` | archive | Whole-ID closure: mark `AC.ID` closed, with zero path churn. |
| `--year TEXT` | archive | Archive year folder (default: the year of `--now`, or the current year). |
| `--no-commit` | archive | Leave the change staged instead of committing it. |
| `--help` | all | Show help and exit. |

`jdex check` also accepts `--fleet-policy`, which it ignores.

## Mapping rows

Each line of the `--mapping` file is a JSON object with `src` (a tracked file
or folder) and exactly one placement:

| Keys | Placement |
| --- | --- |
| `id` | Move into the registered ID's folder under the source basename. Write `SYS.AC.ID` when the ID exists in more than one system. |
| `id` + `legacy: true` | For a folder, map it onto the ID folder itself and mark the ID `legacy` in the registry. |
| `id` + `to` | Use `to` as the exact destination path. `to` requires a valid `id`; on its own it is not a placement. |
| `inbox` (+ `sys`, `reason`) | Move a file into the category's `.01 Inbox`. Folders become triage items. |
| `triage` | Leave in place for a steward decision; blocks apply. |

:::note
The option help shows `{src, id|inbox|triage|to, legacy?}`, which suggests
that `to` is an alternative to `id`. It is not: a row with `to` but no
registered `id` is the blocker `PLAN-UNVERIFIED-DEPENDENCY`.
:::

## Behaviour

**check** runs check-index, check-tree in live mode and inbox-age through the
official JDex 0.1.1 checker pinned in the host deployment under `jdex_checker`
(`path`, `version`, `sha256`). There is no discovery and no fallback;
`ATLAS_JDEX_CHECKER` can only match the pin, never select another executable.
The checker lists Git-tracked files, including staged additions. Every result
maps to `JDEX-RULE`; a checker or registry problem is the critical `JD018`.
Inbox items older than `inbox_stale_days` (default 7) are the warning
`JD013`. With JDex disabled, `check` needs no checker and reports `ok` with
`"enabled": false`. See [Host deployment and trust](/atlas/reference/deployment/).

**compliance** evaluates one store (`--root`) or every store in an inventory
(`--fleet` with `--checkouts`) against the [fleet policy](/atlas/concepts/fleet-policy/).
It reports the classification, `compliance_state`, policy digest, enforcement
instant and finding codes, and for JDex-enabled stores adds the critical
`JDEX-RULE` findings (warnings such as `JD013` do not count). It never writes
the policy cache.

**migrate --dry-run** needs a Git store with at least one commit and a
registry: the draft from `--jdex`, or the store's own registry when JDex is
enabled. It runs the pinned checker on the registry, builds the plan and
writes `<ULID>.plan.json` with mode `0600` to `--out` or a new private
temporary directory, even when the plan has blockers. Plan fields:

- `plan_version`, `migration_id` (ULID), `store_key`, `base_revision`, `generated_at`, `tool_version`
- `confidentiality_boundary`, `jdex_registry_digest`, `allocation`, `legacy_units`
- `moves[]` (`from`, `to`, `kind`, `raw`, `blob_oid`), `inbox`, `triage`
- `link_impact` (`outbound`, `inbound[]`; a single count under `--local-only`), `blockers`, `expected_redirects`
- `registry_path`, `jdex_registry` (registry text), `local_only`, `digest`

**migrate --apply** verifies the approver, `plan_version`, the plan `digest`
(`PLAN-DIGEST`), the moves and ID, the local-only requirement, `store_key`
and `HEAD` against the plan (`PLAN-STALE`), a clean tree and the writer lock,
and that the plan has no blockers or triage items. A **coordinated** apply
(without `--local-only`) then checks the live fleet policy boundary, requires
`origin`'s `atlas` to equal `base_revision`, confirms `lfs_backups` coverage
for Git LFS stores, acquires the 24-hour remote lock `refs/atlas-lock/migration`
(holder `migration_holder` from the deployment), and creates and pushes the
baseline tag `atlas-migration/pre-jdex-<ULID>`. A `--local-only` apply skips
the remote steps but still checks Git LFS backup coverage and creates the local tag.

Apply then stages the migration in a private worktree, runs the rule checks,
the consumer scan and `atlas compile --migration-check` (must exit `0`), and
records **one commit** on `atlas-migration/<ULID>`. The checked-out branch does
not move. Rerunning the same command with the same plan resumes an
interrupted apply. Receipt fields:

- `receipt_version`, `migration_id`, `store_key`, `plan_digest`, `base_revision`
- `approved_by`, `applied_at`, `tool_version`, `baseline_tag`, `branch`, `local_only`
- `registry`, `jdex_registry_digest`, `moves`, `redirects_appended`, `raw_blob_oids`
- `link_impact`, `published_revision` (`null` until publication)

**migrate --publish** publishes a coordinated migration from the local
`atlas` branch. It refuses `--local-only`, local-only receipts and
`confidential_local_only` stores, and requires the live fleet policy when one
is bound. It also requires a clean tree, a migration commit that fast-forwards
`atlas`, an `origin` remote, the baseline tag locally and on `origin`,
`origin`'s `atlas` at the baseline, and this migration's unexpired lock. It
commits `published_revision` into the receipt (`atlas jdex migrate: publish <ULID>`)
in a private worktree, records `refs/atlas-client-publication/<ULID>`, pushes
`atlas` to `origin`, fetches it back, re-validates consumers, releases the
lock and deletes the pending ref. Success means pushed and `validated`. A
failure after the pending ref exists ends with
`; publication unverified, retry --publish`; retrying with the same ID
finishes a publication that already landed (`"recovered": true` in `--json`).

:::caution
`--publish` pushes the local `atlas` branch to `origin`. It never pushes
another branch, and it does not run without `origin`.
:::

**migrate --rollback** runs from the local `atlas` branch with a clean tree
and takes the writer lock, even with `--dry-run`. For an **unpublished**
migration it deletes `atlas-migration/<ULID>`; a coordinated rollback first
requires `origin`'s `atlas` at the baseline and releases the remote lock. For
a **published** migration it reverses each migrated baseline file along the
baseline-to-`HEAD` lineage, restores the baseline `capabilities.jdex`, marks
the migration redirects restored, appends `migration-rollback` redirects,
writes `.atlas/jdex-migration/<ULID>.rollback.json`, requires the compile gate
and commits `atlas jdex migrate: rollback <ULID>` locally without pushing. It
refuses while a publication is pending.

**verify** reads the receipt from the working tree. It checks the receipt
binding and `capabilities.jdex`, the baseline tag, that `published_revision`
is the single migration commit on `base_revision` and an ancestor of `HEAD`,
that the publication commit extends it, the redirects for former addresses,
that raw blobs at the baseline are still present, mounted consumers, and the
`atlas compile --migration-check` exit. Run it after a successful
`--publish`; before that the receipt is not in the working tree. For a
rolled-back migration it checks the rollback receipt instead.

**archive** has two modes:

- `--close AC.ID` sets `status: closed` and `closed: <date>` in the registry,
  runs the compile gate and commits `atlas jdex archive: close <ID>`. JDex
  must be enabled.
- `TARGET` moves exactly that path through [`atlas mv`](/atlas/reference/cli/mv/)
  with reason `archived` to `<category>/<AC>.09 Archive/<YYYY>/<ID> <name>`.
  Raw envelopes (`.raw.md`) and names that already start with the ID keep
  their basename. It does not select aged items or their evidence; output and
  exit codes are those of `atlas mv`.

## Output

Text output is command-specific. `check` and the `migrate` modes print:

```text
atlas jdex <command> — ok|FAIL[: error]
  key: value                    (migration_id, branch, commit, baseline_tag,
                                 receipt, plan_path, store_key, compliance_state)
  moves: N                      (also inbox, triage, blockers)
    {"from": …}                 (at most 20 items per list)
  [CODE] path: message          (findings)
```

Lists are cut to their first 20 items in text output; use `--json` for the
complete plan. `verify` prints `atlas jdex verify — <ULID>: ok|FAIL` followed
by one problem per line. `compliance` prints
`atlas jdex compliance — <store> (<classification>): <codes>|ok` followed by
`  [CODE] message` lines, or in fleet mode
`atlas jdex compliance — N store(s)` and one `  <store>: <codes>|ok` line
per store. `archive TARGET` prints the `atlas mv` format.

Additional `--json` keys:

- **apply:** `moves` (count).
- **publish:** `published_revision`, `pushed`, and `recovered` when a landed publication was finished.
- **rollback:** `published`, `moves`, `deleted_branch` (unpublished), `rollback_receipt` (published).
- **verify:** `migration_id`, `rolled_back`, `compile_exit`, `problems`.
- **check:** `enabled`, `registry`, `checker`, `ids`, `closed_ids`, `inbox_stale`, `findings`.
- **archive --close:** `scope`, `id`, `closed`, `path_churn`, `dry_run`, `commit`.

`compliance --attest --json` prints a content-free attestation:

```json
{
  "attestation_version": 1,
  "store_key": "github.com/example-org/example-atlas",
  "state": "inventoried",
  "classification": "managed",
  "codes": ["JDEX-MIGRATION-PENDING"],
  "counts": {"JDEX-MIGRATION-PENDING": 1},
  "plan_digest": null,
  "revision": "861486cef944ba5a16a8150d1983ee8a6595b3e2",
  "tool_version": "atlas 0.14.2 / jdex 0.1.1",
  "time": "2027-01-15T09:00:00Z"
}
```

Without `--json`, `--attest` prints only the summary line.

## Exit codes

| Mode | `0` | `1` | `2` | `3` | `4` | `5` | `6` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `check` | clean, or JDex disabled | warnings only (for example `JD013`) | critical finding (including `JD018`) or missing contract | | | | |
| `compliance` | ok | `JDEX-MIGRATION-PENDING` | `JDEX-REQUIRED`, `JDEX-REGRESSION`, `JDEX-POLICY-UNKNOWN` or critical `JDEX-RULE` | usage, invalid `--now`, unreadable or invalid inventory, missing contract, malformed policy | | | |
| `migrate --dry-run` | plan written, no blockers or triage | plan written with blockers or triage | usage, missing contract or registry, `--out` inside the store, not a Git store, checker failure, mapping error, policy error | | | | `confidential_local_only` store without `--local-only` |
| `migrate --apply` | committed on `atlas-migration/<ULID>` | | usage: approver, plan format, moves, ID, contract, staging inside the store | `PLAN-DIGEST`, `PLAN-STALE`, blockers or triage, incomplete consumer scan, unresolved link in staging | remote `atlas` not at baseline, lock held by another checkout, missing `migration_holder`, Git LFS backup coverage, pending publication, staging, Git or compile failure | dirty tree, writer lock busy | plan requires `--local-only`, fleet policy boundary, coordinated resume under `--local-only` |
| `migrate --publish` | pushed and `validated` | | no local migration branch, invalid ID | unresolved consumer reference | not on `atlas`, not a fast-forward, no `origin`, baseline, remote tip or lock mismatch, lock expired, private worktree parent, push or fetch mismatch, verification failure | dirty tree, writer lock busy | `--local-only`, local-only receipt, `confidential_local_only`, fleet policy unknown or cached |
| `migrate --rollback` | rolled back, or preview | | unknown migration, invalid ID | writer lock busy, not on `atlas`, dirty tree, already rolled back, pending publication, remote `atlas` not at baseline, missing or occupied path, deleted path, conflicting lineage, `atlas` changed | receipt binding, baseline tag, lineage, consumer or compile failure | | `--local-only` mismatch, fleet policy boundary |
| `verify` | valid | | invalid ID, receipt not in the working tree | | problems found | | |
| `archive --close` | closed, or preview | | usage, missing contract | JDex disabled, registry unreadable, unregistered, ambiguous or already-closed ID, unresolved reference | compile gate failed | dirty tree, writer lock busy | |
| `archive TARGET` | as `atlas mv` | | usage, missing contract, invalid `--year` | JDex disabled, registry unreadable, not inside a registered ID, category folder missing; then `atlas mv` refusals | `atlas mv` codes | `atlas mv` codes | |

The [exit codes reference](/atlas/reference/exit-codes/) lists the codes of
every command.

## Examples

```text
$ atlas jdex check --root "$store"
atlas jdex check — FAIL
  [JDEX-RULE] 00 System/00.00 JDex/jdex.md: JD018: JDex v0.1.1 checker unavailable: no pinned jdex_checker in deployment configuration

$ atlas jdex verify 01MAR2MSN3YSBAKSRVNQGB28EZ --root "$store"
atlas jdex verify — FAIL: receipt .atlas/jdex-migration/01MAR2MSN3YSBAKSRVNQGB28EZ.json not found
```

The second command was run after `--apply` and before `--publish`; after a
successful publication the same command prints
`atlas jdex verify — 01MAR2MSN3YSBAKSRVNQGB28EZ: ok`. The full sequence with
real output is in [Migrate a store to JDex](/atlas/guides/jdex-migration/).

See also [Moves and JDex](/atlas/troubleshooting/moves-and-jdex/) and
[Policy unknown](/atlas/troubleshooting/policy-unknown/).

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/core/migration_refs.py`
- `scripts/atlas_cli/core/migration_history.py`
- `scripts/atlas_cli/core/fleet_policy.py`
- `references/raw-jdex.md`

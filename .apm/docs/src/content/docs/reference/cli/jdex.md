---
title: atlas jdex
description: JDex capability commands — check, compliance, migrate (dry-run, apply, publish, rollback), verify and archive.
---

`atlas jdex` covers the JDex capability (see [JDex](/atlas/concepts/jdex/)). Planning, applying, publishing, rolling back and compliance are separate operations. None of them deletes evidence or rewrites history. Only `migrate --publish` can push, and only when the store has an `origin` remote. For the end-to-end walkthrough, see [JDex migration](/atlas/guides/jdex-migration/).

## Synopsis

```bash
atlas jdex check [--root R] [--fleet-policy SRC] [--now T] [--json]
atlas jdex compliance [--root R | --fleet INV --checkouts DIR] [--fleet-policy SRC] [--fleet-compliance] [--now T] [--attest] [--json]
atlas jdex migrate --dry-run [--jdex DRAFT] [--mapping MAP.jsonl] [--out DIR] [--local-only] [--fleet-policy SRC] [--now T] [--root R] [--json]
atlas jdex migrate --apply PLAN.json --approved-by SLUG [--staging DIR] [--local-only] [--now T] [--root R] [--json]
atlas jdex migrate --publish RECEIPT|ID [--fleet-policy SRC] [--now T] [--root R] [--json]
atlas jdex migrate --rollback RECEIPT|ID [--dry-run] [--now T] [--root R] [--json]
atlas jdex verify RECEIPT [--root R] [--json]
atlas jdex archive [TARGET] [--close AC.ID] [--year YYYY] [--now T] [--dry-run] [--no-commit] [--root R] [--json]
```

## Arguments

| Argument | Command | Meaning |
|---|---|---|
| `RECEIPT` | `verify` | Migration receipt path or 26-character migration id. |
| `TARGET` | `archive` | Path inside a registered ID to archive partially. Give either this or `--close`. |

## Options

| Option | Commands | Meaning |
|---|---|---|
| `--root TEXT` | all | Store root (default: current directory). |
| `--fleet-policy TEXT` | check, compliance, migrate | Fleet policy source. |
| `--now TEXT` | check, compliance, migrate, archive | Deterministic clock. |
| `--json` | all | Machine-readable output. |
| `--fleet TEXT` | compliance | Authoritative fleet inventory. |
| `--checkouts TEXT` | compliance | Directory holding store checkouts. |
| `--fleet-compliance` | compliance | `JDEX-POLICY-UNKNOWN` is critical (always on with `--fleet`). |
| `--attest` | compliance | Content-free attestation (no paths, no titles). |
| `--dry-run` | migrate, archive | Plan only. Combined with `--rollback`, previews the rollback. |
| `--apply TEXT` | migrate | `plan.json` from `--dry-run`. |
| `--publish TEXT` | migrate | Migration receipt (or id). |
| `--rollback TEXT` | migrate | Migration receipt (or id). |
| `--jdex TEXT` | migrate | Draft `jdex.md` registry. |
| `--mapping TEXT` | migrate | Mapping JSONL: `{src, id\|inbox\|triage\|to, legacy?}`. |
| `--out TEXT` | migrate | Plan directory outside the store. |
| `--approved-by TEXT` | migrate | Steward slug (`^[a-z0-9][a-z0-9-]*$`), required for `--apply`. |
| `--staging TEXT` | migrate | Staging directory outside the store. |
| `--local-only` | migrate | Required for `confidential_local_only` stores; refuses `--publish`. |
| `--close TEXT` | archive | Whole-ID closure: mark `AC.ID` closed (zero path churn). |
| `--year TEXT` | archive | Archive year folder (default: the `--now` year). |
| `--no-commit` | archive | Leave the change staged. |
| `--help` | all | Show help and exit. |

`migrate` needs exactly one of `--dry-run`, `--apply`, `--publish` or `--rollback`, otherwise it exits `2`.

## Behaviour

**check** runs `check-index`, `check-tree --mode live` and `inbox-age`. It uses an external checker if one is found (`$ATLAS_JDEX_CHECKER`, or `jdex/scripts/jdex.py` under `apm_modules`) and the built-in subset otherwise. Every result maps to `JDEX-RULE`. Stale inbox items (older than `inbox_stale_days`, default 7) are warnings. When JDex is disabled, `check` reports `ok`.

**compliance** reports classification, `compliance_state`, policy digest, enforcement date and finding codes for one store, or for every store in a fleet inventory (`--fleet` with `--checkouts`). See [Fleet policy](/atlas/concepts/fleet-policy/).

**migrate --dry-run** needs a Git store with at least one commit. It builds a plan from the draft registry and the mapping rows. Blockers are `PLAN-RESERVED-ADDRESS`, `PLAN-UNVERIFIED-DEPENDENCY`, `PLAN-COLLISION` and `JDEX-LINK-UNRESOLVED`. Folders and inbound-referenced items never go to `.01`, and nothing maps into `.09`. Plans are written only with `--out`.

Plan fields:

- `plan_version`, `migration_id` (ULID), `store_key`, `base_revision`, `generated_at`, `tool_version`
- `confidentiality_boundary`, `jdex_registry_digest`, `allocation`, `legacy_units`
- `moves[]` (`from`, `to`, `kind`, `raw`, `blob_oid`), `inbox`, `triage`
- `link_impact` (`outbound`, `inbound[]`), `blockers`, `expected_redirects`
- `registry_path`, `jdex_registry`, `local_only`, `digest`

**migrate --apply** checks, in order:

1. The plan `digest` (`PLAN-DIGEST`, exit 3).
2. The `store_key` and that `HEAD` is the plan's `base_revision` (`PLAN-STALE`, exit 3).
3. That the plan has no blockers or triage items (exit 3).
4. That the tree is clean and the writer lock is free (exit 5).

It then:

1. Tags the base as `atlas-migration/pre-jdex-<id>`.
2. Stages the migration in a worktree on branch `atlas-migration/<id>`: writes the registry and ID index pages, sets `capabilities.jdex`, makes the moves with redirects (`reason: jdex-migration`) and writes the receipt `.atlas/jdex-migration/<id>.json`.
3. Checks that raw blob OIDs are unchanged and that `compile --migration-check` passes.
4. Records **one commit** on that branch. Your checked-out branch is not moved.

Receipt fields:

- `receipt_version`, `migration_id`, `store_key`, `plan_digest`, `base_revision`
- `approved_by`, `applied_at`, `tool_version`, `baseline_tag`, `branch`, `local_only`
- `registry`, `jdex_registry_digest`, `moves`, `redirects_appended`, `raw_blob_oids`
- `link_impact`, `published_revision`

**migrate --publish** is refused under `--local-only` and for `confidential_local_only` stores (exit 6). It is also refused when the fleet policy is unknown or not live (exit 6). The receipt on the migration branch must be bound to this store (`receipt_version` 1, a `migration_id` that matches the id, and a `store_key` equal to the current `atlas_id`), and the migrated contract must keep the same `atlas_id`; otherwise it exits 4. It requires a clean tree, a free lock and a fast-forward. It then:

1. Commits `published_revision` into the receipt (`atlas jdex migrate: publish <id>`).
2. Verifies the result and fast-forwards the current branch.

:::caution
If an `origin` remote exists, `--publish` **pushes** the publication commit to `origin` under the current branch's ref, then fetches. `compliance_state` becomes `validated`. With no `origin`, nothing is pushed and the state stays `migrated`. If the push fails, the local branch is reset to its pre-publication revision (exit 4).
:::

**migrate --rollback** takes the writer lock, even with `--dry-run`.

- If the migration is unpublished, it deletes the `atlas-migration/<id>` branch.
- If it is published, it first checks that the receipt is bound to this store and that its `baseline_tag` and `moves` are well formed (exit 4 otherwise, before anything moves). It then restores the baseline `capabilities.jdex` and reverses each move with `--restore` semantics. It then writes `.atlas/jdex-migration/<id>.rollback.json` (`receipt_version`, `rollback_of`, `rolled_back_at`, `tool_version`, `base_revision`, `moves_reverted`, `published_rollback`) and commits `atlas jdex migrate: rollback <id>`.

**verify** checks the receipt fields, the capability binding, the redirects of former addresses, that raw blobs at the baseline tag are still present, and the compile exit.

**archive** has two modes:

- `--close` rewrites the registry entry (`status: closed`, `closed: <date>`) and commits `atlas jdex archive: close <id>`.
- `TARGET` delegates to [`atlas mv`](/atlas/reference/cli/mv/) with `--reason archived`. The destination is `<category>/<AC>.09 Archive/<YYYY>/<AC.ID> <name>`.

## Output

Text output prints `atlas jdex <verb> — ok|FAIL[: error]`, then whichever of `migration_id`, `branch`, `commit`, `baseline_tag`, `receipt`, `plan_path`, `store_key` and `compliance_state` are set, then `moves`, `inbox`, `triage` and `blockers` as JSON lines. Additional `--json` keys:

- **apply:** `moves` (count).
- **publish:** `published_revision`, `pushed`.
- **rollback:** `published`, `deleted_branch`, `rollback_receipt`.
- **verify:** `migration_id`, `rolled_back`, `compile_exit`, `problems`.
- **check:** `enabled`, `registry`, `checker`, `ids`, `closed_ids`, `inbox_stale`, `findings`.
- **archive --close:** `scope`, `id`, `closed`, `path_churn`.

`compliance --attest` output (real):

```json
{
  "attestation_version": 1,
  "store_key": "example.org/test-owner/test-store",
  "state": "inventoried",
  "classification": "managed",
  "codes": ["JDEX-MIGRATION-PENDING"],
  "counts": {"JDEX-MIGRATION-PENDING": 1},
  "plan_digest": null,
  "revision": "033bbd958f5876e8a90a25132a780cfb8410109c",
  "tool_version": "atlas 0.14.2 / jdex 0.1.1",
  "time": "2027-01-15T09:00:00Z"
}
```

## Exit codes

| Command | Codes |
|---|---|
| `check` | `0` clean · `1` warnings · `2` critical or missing contract |
| `compliance` | `0` ok · `1` `JDEX-MIGRATION-PENDING` · `2` `JDEX-REQUIRED`/`-REGRESSION`/`-POLICY-UNKNOWN`/`JDEX-RULE` · `3` usage |
| `migrate --dry-run` | `0` clean plan · `1` blockers or triage · `2` usage · `6` boundary |
| `migrate --apply` | `0` · `2` usage · `3` digest, stale or blocked · `4` staging/Git/compile · `5` dirty or locked · `6` boundary |
| `migrate --publish` | `0` · `2` no branch · `4` verification, fast-forward or push · `5` dirty or locked · `6` policy or boundary refusal |
| `migrate --rollback` | `0` · `2` unknown migration · `3` already rolled back, needs steward · `4` integrity/compile · `5` dirty or locked |
| `verify` | `0` ok · `2` bad id or receipt missing · `4` problems |
| `archive` | `0` · `2` usage · `3` refused · `5` dirty or locked; partial archival adds the `atlas mv` codes |

## Examples

Real outputs from a synthetic store (blob OIDs shortened):

```text
$ atlas jdex migrate --dry-run --jdex <tmp>/draft-jdex.md --mapping <tmp>/mapping.jsonl --out <tmp>/plans
atlas jdex migrate --dry-run — ok
  migration_id: 01MA9E9N80MAQPSTPYHH62CB07
  plan_path: <tmp>/plans/01MA9E9N80MAQPSTPYHH62CB07.plan.json
  store_key: example.org/test-owner/test-store
  moves: 2
    {"from": "notes", "to": "10 Projects/10.11 Alpha", "kind": "folder", "raw": false, "blob_oid": "0ecfe34b…"}
    {"from": "inbox-item.md", "to": "10 Projects/10.01 Inbox/inbox-item.md", "kind": "file", "raw": false, "blob_oid": "efc1d524…"}
  inbox: 1
    {"src": "inbox-item.md", "to": "10.01", "reason": "uncertain placement"}

$ atlas jdex migrate --apply <tmp>/plans/01MA9E9N8008N55Y8ZBJWT0NNZ.plan.json --approved-by docs-steward --staging <tmp>/staging
atlas jdex migrate --apply — ok
  migration_id: 01MA9E9N8008N55Y8ZBJWT0NNZ
  branch: atlas-migration/01MA9E9N8008N55Y8ZBJWT0NNZ
  commit: 605fda1407f85388a1c6fce6adadebb436fd7316
  baseline_tag: atlas-migration/pre-jdex-01MA9E9N8008N55Y8ZBJWT0NNZ
  receipt: .atlas/jdex-migration/01MA9E9N8008N55Y8ZBJWT0NNZ.json
  compliance_state: migrated

$ atlas jdex verify 01MA9E9N8008N55Y8ZBJWT0NNZ
atlas jdex verify — 01MA9E9N8008N55Y8ZBJWT0NNZ: ok
```

See [Moves and JDex](/atlas/troubleshooting/moves-and-jdex/) and [Policy unknown](/atlas/troubleshooting/policy-unknown/).

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/core/fleet_policy.py`

---
title: Exit codes
description: The exit status of every Atlas command, as implemented in the CLI source, with the conditions that produce each code.
---

Every Atlas command exits with a small, documented status, so that agents and CI jobs can branch on it without parsing text. This page gives one table per command. Each code was checked against `scripts/atlas_cli/cli.py` and the command modules in `scripts/atlas_cli/commands/`.

The commands follow a shared pattern, though not every command uses every code:

| Code | Usual meaning |
|---|---|
| 0 | Success. Informational output and non-blocking warnings are allowed. |
| 1 | The command ran, but the result is incomplete or needs attention. Examples: actionable compile warnings, a mesh member that failed, or a migration plan with blockers. |
| 2 | Usage or input error, or a critical compile finding. Nothing was written. |
| 3 | Refusal. The request is well-formed, but a store rule forbids it. |
| 4 | Verification or execution failure, such as an integrity check, Git or a post-move compile. |
| 5 | Environment not ready: a dirty working tree, a busy writer lock, an unhydrated payload, or no admission service. |
| 6 | Policy or confidentiality refusal (`atlas jdex migrate` only). |

:::note
Click handles bad options, missing arguments and unknown subcommands itself. These exit **2** before any Atlas code runs, for every command.
:::

## atlas

The root group prints this summary in its help epilogue:

```text
Exit: 0 ok/non-blocking dependency warnings · 1 actionable warnings · 2
critical
```

`atlas --version` and `atlas --help` exit 0.

## atlas compile

`atlas compile` and `atlas validate` share one implementation. Flags only change which findings are reported and what is written.

| Exit | When |
|---|---|
| 0 | No findings; or only `info` findings; or only non-blocking warnings (see [diagnostics](/atlas/reference/diagnostics/#finding-shape-and-exit-status)). |
| 1 | At least one blocking warning, such as `page_contract` or `index_md_present`, and no critical finding. |
| 2 | At least one critical finding. Also returned for an unparseable `--now` value. |

`--fleet-compliance` turns `JDEX-POLICY-UNKNOWN` into a critical finding, so a store whose policy cannot be read exits 2 instead of 0. `--dry-run` does not change the exit code; it only stops writes to `mesh.json`, the recall index and the eligibility manifest.

## atlas validate

The same as [atlas compile](#atlas-compile).

## atlas init

| Exit | When |
|---|---|
| 0 | `CONTRACT.json`, `index.md`, `log.md` and `templates/` were written. |
| 2 | The contract already exists and `--force` was not given; the contract is a symlink; `--schema-version` is not `1.0` or `2.0`; or the store writer lock is busy. |

## atlas store

`atlas store init` and `atlas store rehost`:

| Exit | When |
|---|---|
| 0 | The store was created or rehosted, and the mesh row was written. |
| 2 | Any error. Examples: no credentials, a mesh row that cannot be found (`pass --id when the mesh does not have exactly one store`), a mesh path that escapes the consumer repository, or a Git failure. |

When a subcommand mounts the store as its last step, it returns the exit code of [atlas mount](#atlas-mount).

## atlas mount

| Exit | When |
|---|---|
| 0 | Mounted, or already mounted at the recorded path and ref. |
| 2 | Any error: bad source, no credentials, clone or fetch failure, an invalid `atlas-mesh.json`, or a path outside the project. |

## atlas auth

`atlas auth login | list | logout | status`:

| Exit | When |
|---|---|
| 0 | The action succeeded. |
| 2 | `git` is not on `PATH` for `login`, or credentials could not be resolved (`no credentials for <host>; run atlas auth login --host <host>`). |

## atlas id

| Exit | When |
|---|---|
| 0 | The pointer normalised to an atlas id, which was printed. |
| 2 | The pointer cannot be normalised. |

## atlas resolve

| Exit | When |
|---|---|
| 0 | The id or `atlas://` URI resolved to a mount root or file. |
| 2 | No Git repository, an invalid id or URI, an invalid `atlas-mesh.json`, the store is not mounted (`not mounted: <id>`), or the page does not exist (`missing path: …`). |

## atlas recall run

### Store scope (default)

| Exit | When |
|---|---|
| 0 | The search ran. If a legacy or disabled profile was requested, recall falls back to the default engine and still exits 0. |
| 1 | Profile recall was incomplete, for example because pages were omitted. |
| 2 | Any of the following: a critical overlay finding; eligibility could not be established (`eligibility_unavailable`); `--engine` combined with `--profile`; an unknown engine; `--engine` on a store whose recall profile is authoritative; `--allow-partial` or `--profile` on a store that is not SCHEMA 2.0; a projection error; an `index_location_error`; or `--rrf-k` with store scope. |

### Mesh scope (`--scope mesh`)

| Exit | When |
|---|---|
| 0 | Every `ok` member was searched (`complete: true`). Members that are `unmounted`, `excluded` or `invalid` are reported but do not make the result incomplete. |
| 1 | At least one member raised an error (`status: error`, `complete: false`). |
| 2 | `--profile` or `--allow-partial` given; a negative `--limit`; a bad `--scope`; `--rrf-k` that is not an integer from 1 to 1000; or the mesh could not be discovered or validated. |

## atlas recall profiles

The same codes apply to `atlas recall show`.

| Exit | When |
|---|---|
| 0 | Profiles were listed or shown. |
| 2 | The contract cannot be loaded, or the index location cannot be resolved. |

## atlas recall status

| Exit | When |
|---|---|
| 0 | A contract was loaded and status printed. |
| 2 | No contract could be loaded. |

## atlas recall validate

| Exit | When |
|---|---|
| 0 | The recall block is valid. |
| 2 | Validation errors. With `--config`, the file is validated against `recall-v1.schema.json`; without it, the store must be SCHEMA 2.0. |

## atlas recall activate

The same codes apply to `atlas recall disable`.

| Exit | When |
|---|---|
| 0 | The `recall` block was updated. |
| 2 | Invalid input, a store that is not SCHEMA 2.0, or a busy writer lock. |

## atlas recall index build

A deprecated alias of [atlas index build](#atlas-index-build), with the same exit codes. It adds a `deprecated_command` warning.

## atlas index set

The same codes apply to `atlas index unset`.

| Exit | When |
|---|---|
| 0 | `recall.engine` was written or removed in `atlas-mesh.json`. |
| 1 | `--build` was given and at least one index build failed. |
| 2 | Usage error: unknown engine, unknown `--store` id (`unknown_store`), no store found (`store_required`, `not_a_store`), or an invalid `atlas-mesh.json`. |

## atlas index show

| Exit | When |
|---|---|
| 0 | Shown. |
| 1 | The store's contract could not be loaded (`schema_error` in the payload). |
| 2 | Usage error. |

## atlas index status

| Exit | When |
|---|---|
| 0 | Every store reported without errors. |
| 1 | At least one store reported an error. |
| 2 | Usage error. |

## atlas index build

| Exit | When |
|---|---|
| 0 | Every requested index was built or already fresh. |
| 1 | At least one build failed (including `lock_lost`). |
| 2 | Usage or configuration error. |

## atlas graph

`atlas graph nodes`, `edges`, `neighbours` and `export`:

| Exit | When |
|---|---|
| 0 | The answer is complete. |
| 1 | The answer is incomplete: `--allow-partial` omitted pages that could not be projected (`complete=false omitted=N`). |
| 2 | `GraphError`. Causes: a missing contract or critical overlay finding; a projection error; a malformed `--where`; an unknown page; `--limit`, `--max-nodes` or `--max-edges` below 1; `--hops` outside 1–3; a bad `--direction`; an invalid edge-type name on export; or `--out` inside the store. |

`atlas graph drivers` always exits 0.

## atlas ingest

| Exit | When |
|---|---|
| 0 | Published as a new capture, or deduplicated against an identical existing capture. |
| 2 | Usage or frontmatter error. |
| 3 | Store not ready for raw content: no contract (`schema_present`), `RAW-CAPABILITY-DISABLED`, `RAW-ATTRIBUTES` (including a store that is not a Git repository root), a dirty working tree, or an OS error taking the lock. |
| 4 | Admission denied (the denial's `ADM-*` code is passed through). Or the bundle failed verification (`RAW-*`, `ADM-RECEIPT-INVALID`, `ADM-RECEIPT-MISSING`, or a signature code). Or the destination clashes, or store-side verification after writing failed. |
| 5 | `ADM-INTERNAL`: no admission command available, or it failed to run. Also returned when the store writer lock is busy. |

The admission command is chosen in this order: `--admission-cmd`, then `ATLAS_RAW_ADMISSION_CMD`, then `atlas-raw-admission` on `PATH`. It has a 300-second timeout.

## atlas evidence show

`atlas evidence <page> --edge N --max-tokens N` runs `show`.

| Exit | When |
|---|---|
| 0 | The bounded evidence was printed. |
| 2 | `--edge` or `--max-tokens` is missing or below 1. Or the page does not exist, or is a raw file rather than a memory page. Or the edge is out of range, or the selector is invalid (except a `quote_hash` mismatch). |
| 3 | Refused: the page is outside the store; eligibility could not be established, or the page is not eligible; the edge is cross-store; the target is in staging; or the target is `sensitivity: restricted` and `ATLAS_EVIDENCE_AUTHORISED` is not `1`. |
| 4 | Integrity failure. Causes: a missing or invalid target envelope or receipt; a receipt signature that does not verify while `ATLAS_ADMISSION_ALLOWED_SIGNERS` is set; a `target_hash` mismatch; a hash or size mismatch; a corrupt payload; an unbound extraction; text that is not UTF-8; or a `quote_hash` mismatch. |
| 5 | The payload is not hydrated and `--fetch` was not given; there is no extraction payload to fetch; or the LFS fetch failed. |

## atlas evidence selector

| Exit | When |
|---|---|
| 0 | A selector (with `quote_hash`) was printed. |
| 2 | A bad `--lines` or `--pages` value (must be `A` or `A-B`), neither given, a target that is not a `.raw.md` envelope, no contract, or an invalid selector. |
| 3 | The target is in staging, or is restricted without `ATLAS_EVIDENCE_AUTHORISED=1`. |
| 4 | The envelope, receipt or payload failed integrity checks, or the receipt signature does not verify while `ATLAS_ADMISSION_ALLOWED_SIGNERS` is set. |
| 5 | The payload is not hydrated. |

## atlas evidence inspect

| Exit | When |
|---|---|
| 0 | No critical finding for the envelope. |
| 2 | No contract, a target that is not a `.raw.md` envelope, or a page that does not exist. |
| 3 | The path is outside the store. |
| 4 | The envelope is invalid, or at least one critical finding (`RAW-*` or `ADM-*`). |

## atlas evidence verify

| Exit | When |
|---|---|
| 0 | No critical `RAW-*`, `SELECTOR-*` or signature finding in the store. |
| 2 | No contract. |
| 4 | At least one critical finding. |

## atlas mv

| Exit | When |
|---|---|
| 0 | Moved, links rewritten, redirect appended, and committed (unless `--no-commit`). With `--dry-run`, the plan was printed. |
| 2 | An invalid `--reason`, no contract, or a store root that is not a Git repository with at least one commit. |
| 3 | Refused. Causes: a path escapes the store or crosses a symlink (`REDIRECT-ESCAPE`); a reserved path; the source is missing or the destination exists; `REDIRECT-MALFORMED` or `REDIRECT-ADDRESS-REUSE`; a placement that breaks a JDex rule (`JDEX-RULE`); an untracked source; a raw payload moved without its envelope; `LINK-INTO-INBOX`; or `JDEX-LINK-UNRESOLVED`. |
| 4 | Execution failed: a Git error, raw bytes changed during the move, a malformed redirects write, or the post-move compile failed. Nothing is committed. |
| 5 | The working tree is dirty, or the store writer lock is busy. |

The dirty-tree check ignores `.atlas/indexes/`, `.atlas/policy/`, `.atlas-upgrade.lock` and `.atlas-index/`.

Reserved paths that `mv` never moves:

- Files: `CONTRACT.json`, `SCHEMA.json`, `index.md`, `log.md`, `atlas-mesh.json`, `.gitattributes` and `.gitignore`.
- Directories: `.git`, `.atlas`, `staging`, `schema.d`, `tasks`, `templates`, `.atlas-index` and `mesh`.

## atlas jdex migrate

Exactly one of `--dry-run`, `--apply`, `--publish` or `--rollback` must be given; otherwise the exit is 2. (`--rollback` may be combined with `--dry-run` to preview a rollback.)

### --dry-run

| Exit | When |
|---|---|
| 0 | The plan has no blockers and no triage items. With `--out`, it was written to `<out>/<migration_id>.plan.json`. |
| 1 | The plan has blockers (`PLAN-*`, `JDEX-LINK-UNRESOLVED`) or triage items. |
| 2 | No contract; `--out` inside the store; a bad `--now` or mapping file; the store is not a Git repository with a commit; there is no JDex registry; or `check-index` failed. |
| 6 | The store's confidentiality boundary is `confidential_local_only`, and `--local-only` was not given. |

### --apply

| Exit | When |
|---|---|
| 0 | Applied on the branch `atlas-migration/<ULID>`, with tag `atlas-migration/pre-jdex-<ULID>` and receipt `.atlas/jdex-migration/<ULID>.json`. |
| 2 | `--approved-by` is missing or not slug-like; the plan is not `plan_version` 1; no contract; or `--staging` inside the store. |
| 3 | `PLAN-DIGEST` (the plan was modified), `PLAN-STALE` (`store_key` or `HEAD` changed), or the plan still has blockers or triage items. |
| 4 | The staging worktree, a move, a registry update, Git, a raw-bytes check, a consumer check (`JDEX-LINK-UNRESOLVED`) or `compile --migration-check` failed in staging. |
| 5 | Dirty working tree, or the writer lock is busy. |
| 6 | `confidential_local_only` without `--local-only`. |

### --publish

| Exit | When |
|---|---|
| 0 | Fast-forwarded, verified and pushed. |
| 2 | A bad receipt path or id, or no local migration branch. |
| 4 | No contract; the migration receipt is not bound to this store (`receipt_version`, `migration_id` or `store_key` mismatch); the migration would change the store `atlas_id`; not a fast-forward; a rolled-back migration; verification failed; `HEAD` changed during verification; or the push failed. |
| 5 | Dirty working tree, or the writer lock is busy. |
| 6 | `--local-only` given, a `confidential_local_only` store, or the fleet policy is unavailable or not the current authoritative policy. |

### --rollback

| Exit | When |
|---|---|
| 0 | Rolled back. The receipt `.atlas/jdex-migration/<ULID>.rollback.json` was written (or previewed with `--dry-run`). |
| 2 | The migration is neither published nor staged. |
| 3 | Already rolled back; a moved file no longer exists, or a source address is occupied (`steward resolution required`); or an `atlas mv` refusal. |
| 4 | A symlinked receipt; a receipt that is not bound to this store, or has an invalid `baseline_tag` or `moves`; a pre-migration tag without exactly one contract; a failed `compile --migration-check`; or a Git error. |
| 5 | Dirty working tree, or the writer lock is busy. |

## atlas jdex compliance

| Exit | When |
|---|---|
| 0 | Every store reported is compliant. |
| 1 | The worst code is `JDEX-MIGRATION-PENDING`. |
| 2 | Any store reports `JDEX-REQUIRED`, `JDEX-REGRESSION`, `JDEX-POLICY-UNKNOWN` or `JDEX-RULE`. |
| 3 | Usage or input error: a bad `--now`; both `--root` and `--fleet`; `--fleet` without `--checkouts`; inventory problems; no contract; or an unreadable policy (`PolicyError`). |

## atlas jdex check

| Exit | When |
|---|---|
| 0 | No findings, or JDex is not enabled (the output reports `enabled: false`). |
| 1 | Only warnings, such as `JD013`. |
| 2 | No contract, or at least one critical `JDEX-RULE` finding. |

## atlas jdex verify

| Exit | When |
|---|---|
| 0 | The published migration verifies. |
| 2 | A bad receipt id or path, or the receipt was not found. |
| 4 | Verification problems, or the receipt path crosses a symlink. |

## atlas jdex archive

| Exit | When |
|---|---|
| 0 | The ID was closed (`--close`) or the path was archived. |
| 2 | No contract; both or neither of `--close` and a path; or `--year` is not `YYYY`. |
| 3 | JDex is not enabled; the registry is unreadable; the ID is not registered, is ambiguous across systems or is already closed; the path is not inside a registered ID; the category folder is missing; or a policy, JDex, Git or OS error. |
| 5 | The writer lock is busy, or the working tree is dirty. |

Partial archival (`atlas jdex archive <path>`) delegates to `atlas mv` with the destination `<category>/<AC>.09 Archive/<YYYY>/<ID name>`. It then returns the [atlas mv](#atlas-mv) exit codes.

## atlas schema

`atlas schema new`, `install`, `uninstall`, `memory-rung` and `upgrade`:

| Exit | When |
|---|---|
| 0 | Done, or a dry-run plan was printed. |
| 2 | Any error. Examples: an invalid contribution id, an overlay that already exists or is not installed (`no overlay <id>`), an invalid overlay, an unsupported rung (`unsupported --set …`), a missing contract file, or a busy writer lock. |

## atlas migrate

| Exit | When |
|---|---|
| 0 | The content was copied into `staging/`. |
| 2 | No contract file (`refuse migrate without a contract file`), or the source was not found. |

## atlas promote

| Exit | When |
|---|---|
| 0 | The durable page was scaffolded from the staging file. |
| 2 | No contract; the staging file was not found or is not under the staging folder; the target is outside the store; or the target already exists. |

## atlas memory-migrate

| Exit | When |
|---|---|
| 0 | The plan or apply step succeeded, including `--operation apply --batch restamp`. |
| 2 | Any error. Examples: a missing contract file or invalid JSON, an unsupported `--operation`, a refused source shape, or a busy writer lock. |

## atlas_optimise.py plan

The optimiser is a standalone script, `scripts/atlas_optimise.py`, not an `atlas` subcommand. See [atlas_optimise.py](/atlas/reference/cli/atlas-optimise/).

| Exit | When |
|---|---|
| 0 | The plan has no tasks. |
| 1 | The plan lists tasks. |
| 2 | Refused, or an argparse error. |

A refusal prints `{"ok": false, "refused": …}` on stdout. Causes include `--out-dir` inside the store, full mode without `--target .`, custom mode without `--custom-tree`, conflicting flags, and `--since-hours` below 1.

## atlas_optimise.py apply

| Exit | When |
|---|---|
| 0 | Applied, and no residual tasks remain. |
| 1 | Applied, but residual tasks remain. |
| 2 | Refused, or an argparse error. |

When the plan file is outside the store, `apply` writes `receipt-apply.json` beside it.

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/commands/init.py`
- `scripts/atlas_cli/commands/storecmd.py`
- `scripts/atlas_cli/commands/mount.py`
- `scripts/atlas_cli/commands/authcmd.py`
- `scripts/atlas_cli/commands/idcmd.py`
- `scripts/atlas_cli/commands/resolve.py`
- `scripts/atlas_cli/commands/search.py`
- `scripts/atlas_cli/commands/recall.py`
- `scripts/atlas_cli/core/mesh_recall.py`
- `scripts/atlas_cli/commands/index.py`
- `scripts/atlas_cli/commands/graph.py`
- `scripts/atlas_cli/core/graph.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/evidence.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/commands/schema_cmd.py`
- `scripts/atlas_cli/commands/migrate.py`
- `scripts/atlas_cli/commands/promote.py`
- `scripts/atlas_cli/commands/memory_migrate.py`
- `scripts/atlas_optimise.py`

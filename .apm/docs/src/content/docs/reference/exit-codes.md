---
title: Exit codes
description: The exit status of each Atlas command, as implemented in the CLI source, with the conditions that produce each code and what may already have been written.
---

Atlas commands exit with a small set of statuses, so that agents and CI jobs can branch on them without parsing text. This page gives one table per command, taken from `scripts/atlas_cli/cli.py` and the command modules in `scripts/atlas_cli/commands/`. Where a code means different things in different modes of one command, the command has one table per mode.

The commands follow a shared pattern, though not every command uses every code:

| Code | Usual meaning |
|---|---|
| 0 | Success. Informational output and non-blocking warnings are allowed. |
| 1 | The command ran, but the result is incomplete or needs attention. Examples: blocking compile warnings, a mesh member that failed, or a migration plan with blockers. |
| 2 | Usage or input error, or a critical compile finding. |
| 3 | Refusal. The request is well-formed, but a store rule or the store's state forbids it. |
| 4 | Verification or execution failure, such as an integrity or signature check, a denied admission, Git, or a post-move compile. |
| 5 | Environment not ready: a dirty working tree, a busy writer lock, an unhydrated payload, or an admission command that is not trusted or could not run. |
| 6 | Policy, confidentiality or local-only boundary refusal (`atlas jdex migrate` only). |

A non-zero exit does not by itself mean that nothing was written. Each command section says what a failed run may leave behind.

:::note
Click handles bad options, bad choice values, missing arguments and unknown subcommands itself. These exit **2** before any Atlas code runs, for every command.
:::

## atlas

The root group prints this summary in its help epilogue:

```text
Exit: 0 ok/non-blocking dependency warnings · 1 actionable warnings · 2
critical
```

`atlas --version` and `atlas --help` exit 0.

## atlas compile

`atlas compile` and `atlas validate` share one implementation.

| Exit | When |
|---|---|
| 0 | No findings; or only `info` findings; or only non-blocking warnings (see [diagnostics](/atlas/reference/diagnostics/#finding-shape-and-exit-status)). |
| 1 | At least one blocking warning, such as `page_contract` or `index_md_present`, and no critical finding. |
| 2 | At least one critical finding. Also returned for an unparseable `--now` value. |

`--type` and `--path` narrow only the page walk; store-wide findings still count, so a focused compile can exit 2 for a problem outside the focus. See [focused compiles](/atlas/reference/diagnostics/#focused-compiles). `--fleet-compliance` turns `JDEX-POLICY-UNKNOWN` into a critical finding, so a store whose policy cannot be read exits 2 instead of 0.

A compile without `--dry-run` can write even when it exits 1 or 2:

- It merges valid store-side mesh fragments into the store-root `mesh.json`.
- It adds the index ignore entries to the repository's `info/exclude`.
- It refreshes the local fleet policy cache, unless `--now` is given.

When there is no critical finding before that step, it also writes the eligibility manifest; a failure to write it is the critical `recall_index` finding. Only an unfocused run with no critical finding writes a new recall generation or refreshes the preferred index. `--dry-run` skips all of these writes.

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
| 2 | Any error. Examples: no credentials, a mesh row that cannot be found (`pass --id when the mesh does not have exactly one store`), a mesh path that escapes the consumer repository, a refused push, or a Git failure. |

When a subcommand mounts the store as one of its steps, a mount failure returns the exit code of [atlas mount](#atlas-mount).

These commands contact the remote and can push before they exit:

- `store init` in shared mode pushes the `atlas` branch, and then the new contract, to the remote (`--remote`, or the consumer repository's `origin`). A push refused as not a fast-forward exits 2; any other failed push is reported as a warning and the command continues. On GitHub it then tries to protect the branch with a ruleset; a failure there is also a warning.
- `store init` in dedicated mode clones the store remote given by `--remote` as a submodule and commits the new contract locally. It does not push.
- `store rehost` pushes the store's history to the new location.

## atlas mount

| Exit | When |
|---|---|
| 0 | Mounted, or already mounted at the recorded path and ref. |
| 2 | Any error: bad source, no credentials, clone or fetch failure, an invalid `atlas-mesh.json`, or a path outside the project. |

`atlas mount` adds or initialises a Git submodule, so it fetches from the store remote. It does not push.

## atlas auth

`atlas auth login | list | logout | status`:

| Exit | When |
|---|---|
| 0 | The action succeeded. |
| 2 | `git` is not on `PATH` (`login`, `status`); credentials could not be resolved (`login`, `status`); the recorded hosts file cannot be read (`list`); or an unknown action. |

## atlas id

| Exit | When |
|---|---|
| 0 | The pointer normalised to an atlas id, which was printed. |
| 2 | The pointer cannot be normalised. |

## atlas resolve

| Exit | When |
|---|---|
| 0 | The id or `atlas://` URI resolved to a mount root or file. |
| 2 | No Git repository, an invalid id or URI, an invalid `atlas-mesh.json`, the store is not mounted (`not mounted: …`), or the page does not exist (`missing path: …`). |

## atlas recall run

### Store scope (default)

| Exit | When |
|---|---|
| 0 | The search ran. On a SCHEMA 1.x store, or a 2.0 store whose recall block is disabled, a run without `--profile` uses the engine path and exits 0. An explicit `--profile` on a disabled 2.0 store runs that profile for this request only. |
| 1 | Profile recall was incomplete, for example because `--allow-partial` omitted pages. |
| 2 | No contract, or a contract that cannot be read (`eligibility_unavailable`); a critical overlay finding; eligibility could not be established (`eligibility_unavailable`); `--engine` together with `--profile`; `--engine` on a store whose recall profile is enabled; an invalid engine preference; `--profile` on a SCHEMA 1.x store (`profile requires SCHEMA 2.0`); an unknown profile; `--allow-partial` without SCHEMA 2.0 recall; a projection or search error; an `index_location_error`; or `--rrf-k` with store scope. |

### Mesh scope (`--scope mesh`)

| Exit | When |
|---|---|
| 0 | Every `ok` member was searched (`complete: true`). Members that are `unmounted`, `excluded` or `invalid` are reported but do not make the result incomplete. |
| 1 | At least one member raised an error (`status: error`, `complete: false`). This includes a member whose enabled recall profile conflicts with `--engine`, or whose engine preference is invalid. |
| 2 | `--profile` or `--allow-partial` given; a negative `--limit`; `--rrf-k` that is not an integer from 1 to 1000; or the mesh could not be discovered or validated. |

## atlas recall profiles

| Exit | When |
|---|---|
| 0 | Profiles were listed. |
| 2 | The contract cannot be loaded, or the index location cannot be resolved. |

## atlas recall show

| Exit | When |
|---|---|
| 0 | The resolved profile was shown. |
| 2 | The contract cannot be loaded, or the recall profile cannot be resolved. |

## atlas recall status

| Exit | When |
|---|---|
| 0 | A contract was loaded and status printed. |
| 2 | No contract could be loaded, or the index location cannot be resolved. |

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

A deprecated alias of [atlas index build](#atlas-index-build) for the store given by `--root`, with the same exit codes. It adds a `deprecated_command` warning.

## atlas index set

The same codes apply to `atlas index unset`.

| Exit | When |
|---|---|
| 0 | `recall.engine` was written to or removed from `atlas-mesh.json`. |
| 1 | `--build` was given and at least one index build failed. The engine preference was already written. |
| 2 | Usage error: unknown `--store` id (`unknown_store`), no store found (`store_required`, `not_a_store`), or an invalid or unwritable `atlas-mesh.json`. |

## atlas index show

| Exit | When |
|---|---|
| 0 | Shown. |
| 1 | The store's contract could not be loaded (`schema_error` in the payload). |
| 2 | Usage error, or an invalid engine preference. |

## atlas index status

| Exit | When |
|---|---|
| 0 | Every store reported without errors. |
| 1 | At least one store reported an error. |
| 2 | Usage error. |

## atlas index build

| Exit | When |
|---|---|
| 0 | Every requested index was built or was already fresh. With `--all`, stores that are not mounted are reported as `skipped`. |
| 1 | A build failed, for example because the builder lock was lost (`lock_lost`). With `--all`, any store that fails, including a store with an unreadable contract or an invalid engine preference. |
| 2 | Usage error: `--store` together with `--all`, or no store could be located (`unknown_store`, `store_required`, `not_a_store`, `root_not_found`). For a single store, also an unreadable contract or an invalid engine preference. |

## atlas graph

`atlas graph nodes`, `edges`, `neighbours` and `export`:

| Exit | When |
|---|---|
| 0 | The answer is complete. |
| 1 | The answer is incomplete: `--allow-partial` omitted pages that could not be projected (`complete=false omitted=N`). |
| 2 | `GraphError`. Causes: a missing contract or critical overlay finding; a projection error; a malformed `--where`; an unknown page; `--limit`, `--max-nodes` or `--max-edges` below 1; `--hops` outside 1–3; a bad `--direction`; an invalid edge-type name on export; or `--out` inside the store. |

`atlas graph drivers` always exits 0.

## atlas ingest

`atlas ingest` builds the capture and its memory, gist and schema pages in a private checkout outside the store, runs compile on the result, commits it (unless `--no-commit`) and swaps it into the store in one atomic directory exchange. A failure before the exchange leaves the store's checkout unchanged and keeps the private workspace. The command pushes nothing.

| Exit | When |
|---|---|
| 0 | Prepared locally: the verified result is in the store, committed (handoff state `awaiting_trusted_publisher`) or staged with `--no-commit` (`staged`). Or the capture was deduplicated against an identical existing capture. Nothing is pushed. |
| 2 | Usage error (for example a missing required option, a bad `--slug`, `--folder` or `--date`, or a `--link` page that is not a memory page in the store), or a linked page whose frontmatter cannot be read. |
| 3 | The store is not ready for raw content: no usable contract or a stamp problem; `RAW-CAPABILITY-DISABLED`; `RAW-ATTRIBUTES` (including a store that is not a Git repository root); `ADM-RAW-DISABLED` (no deployment grant for this store, or a `confidential_local_only` store); `ADM-POLICY-UNKNOWN`; a dirty working tree, or a live checkout that changed during the ingest; or an OS error taking the lock. |
| 4 | Admission denied (`admission denied`, with a recognised `ADM-*` code or `ADM-INTERNAL`). Or the admitted bundle failed verification: `ADM-RECEIPT-MISSING`, `ADM-RECEIPT-INVALID`, `ADM-RECEIPT-MISMATCH`, a signature code including `ADM-SIGNER-UNTRUSTED`, or a `RAW-*` code. Or the result failed the store gate: `RAW-ORPHAN`, an incomplete layer chain, or a compile of the prepared result that did not exit 0. Or the destination clashes. |
| 5 | `ADM-INTERNAL`: the admission command is not pinned or not trusted in the deployment, `--admission-cmd` or `ATLAS_RAW_ADMISSION_CMD` names a different command, or the command timed out (300 seconds) or failed to start. Also returned when the store writer lock is busy. |

The admission command, the allowed-signers file and the raw-ingest grants come from the host deployment file; see [deployment](/atlas/reference/deployment/). When a failure happens after admission succeeded, the message ends with `resume verified capture with --bundle …` and names the private workspace that holds the verified bundle.

## atlas evidence show

`atlas evidence PAGE --edge N --max-tokens N` runs `show`. Every `atlas evidence` verb checks receipt signatures against the allowed-signers file pinned in the [deployment](/atlas/reference/deployment/).

| Exit | When |
|---|---|
| 0 | The bounded evidence was printed. |
| 2 | `--edge` or `--max-tokens` is missing or below 1; no contract; the page does not exist, or is a raw file rather than a memory page; the edge is out of range; or the selector is invalid (except a `quote_hash` mismatch or a corrupt payload). |
| 3 | Refused: the page is outside the store; eligibility could not be established, or the page is not eligible; the edge is cross-store; raw evidence is not enabled under a valid contract; the target is in staging; or the target is `sensitivity: restricted` and the deployment's `restricted_evidence` entry for this store does not list the current user's numeric UID. |
| 4 | Integrity failure. Causes: a missing or invalid target envelope or receipt; a receipt store or sensitivity mismatch; no trusted allowed-signers file, or a receipt signature that does not verify; a `target_hash` mismatch; a hash or size mismatch; a corrupt payload; an unbound or unavailable representation; or a `quote_hash` mismatch. |
| 5 | The payload is not hydrated and `--fetch` was not given; there is no extraction payload to fetch; or the LFS fetch failed. |

## atlas evidence selector

| Exit | When |
|---|---|
| 0 | A selector (with `quote_hash`) was printed. |
| 2 | A bad `--lines` or `--pages` value (must be `A` or `A-B`), neither given, a target that is not a `.raw.md` envelope or does not exist, no contract, or an invalid selector. |
| 3 | The target is outside the store or in staging; raw evidence is not enabled under a valid contract; or the target is restricted and the current user has no `restricted_evidence` grant. |
| 4 | The envelope, receipt, signature or payload failed integrity checks. |
| 5 | The payload is not hydrated. |

## atlas evidence inspect

| Exit | When |
|---|---|
| 0 | No critical finding for the envelope. |
| 2 | No contract, a target that is not a `.raw.md` envelope, or a page that does not exist. |
| 3 | The path is outside the store, or in staging. |
| 4 | The envelope is invalid, or there is at least one critical finding (`RAW-*` or `ADM-*`, including signature codes). |

## atlas evidence verify

| Exit | When |
|---|---|
| 0 | No critical finding in the store. |
| 2 | No contract. |
| 4 | At least one critical `RAW-*`, `SELECTOR-*` or `ADM-*` finding. This includes `ADM-SIGNER-UNTRUSTED` when the deployment has no trusted allowed-signers file, even in a store with no receipts. |

The `evidence` verbs only read; none of them writes to the store.

## atlas mv

| Exit | When |
|---|---|
| 0 | Moved, links rewritten, redirect appended, and committed (or left staged with `--no-commit`). With `--dry-run`, the plan was printed. |
| 2 | An invalid `--reason`; no contract; a store root that is not a Git repository with at least one commit; or a fleet policy error. |
| 3 | Refused before anything was changed. Causes: a path escapes the store or crosses a symlink (`REDIRECT-ESCAPE`); a reserved path; the source is missing or the destination exists; `REDIRECT-MALFORMED` or `REDIRECT-ADDRESS-REUSE`; a placement that breaks a JDex rule (`JDEX-RULE`); an untracked source; a raw payload moved without its envelope; `LINK-INTO-INBOX`; or `JDEX-LINK-UNRESOLVED`, including an incomplete consumer scan. `JDEX-LINK-UNRESOLVED` found by the post-move compile also exits 3, after the move is undone. |
| 4 | Execution failed: a Git or OS error, `HEAD` changed during the move, raw bytes changed during the move, a malformed redirects write, or the post-move compile failed. |
| 5 | The working tree is dirty, or the store writer lock is busy. |

When a move fails after it starts changing files (exit 3 or 4 at that stage), `mv` restores the original files and Git index, and nothing is committed.

The dirty-tree check ignores `.atlas/indexes/`, `.atlas/policy/`, `.atlas-upgrade.lock` and `.atlas-index/`.

Reserved paths that `mv` never moves:

- Files: `CONTRACT.json`, `index.md`, `log.md`, `atlas-mesh.json`, `.gitattributes` and `.gitignore`.
- Directories: `.git`, `.atlas`, `staging`, `schema.d`, `tasks`, `templates`, `.atlas-index` and `mesh`.

## atlas jdex migrate

Exactly one of `--dry-run`, `--apply`, `--publish` or `--rollback` must be given; otherwise the exit is 2. (`--rollback` may be combined with `--dry-run` to preview a rollback.) The same exit code means different things in different modes. For recovery steps, see the [migration recovery decision tree](/atlas/troubleshooting/moves-and-jdex/#migration-recovery-decision-tree).

### --dry-run

| Exit | When |
|---|---|
| 0 | The plan has no blockers and no triage items. |
| 1 | The plan has blockers (`PLAN-*`, `JDEX-LINK-UNRESOLVED`) or triage items. |
| 2 | No contract; a bad `--now`; `--out` inside the store; the store is not a Git repository with a commit; there is no JDex registry, or it fails `check-index`; the JDex checker is unavailable; a bad mapping file; an unreadable fleet policy; or the plan file could not be written. |
| 6 | The store's confidentiality boundary is `confidential_local_only`, and `--local-only` was not given. |

A dry run that exits 0 or 1 always writes the plan, with mode 0600, as `MIGRATION_ID.plan.json`: in `--out` when given, otherwise in a new private temporary directory. `plan_path` in the output names the file. Nothing is written inside the store.

### --apply

| Exit | When |
|---|---|
| 0 | Applied on the local branch `atlas-migration/MIGRATION_ID`, with the receipt `.atlas/jdex-migration/MIGRATION_ID.json` and the baseline tag `atlas-migration/pre-jdex-MIGRATION_ID`. |
| 2 | `--approved-by` is missing or not slug-like; the plan is not `plan_version` 1, or its moves or migration id are invalid; no contract; `--staging` inside the store; or another error before the writer lock is taken. |
| 3 | `PLAN-DIGEST` (the plan was modified), `PLAN-STALE` (`store_key` or `HEAD` changed), the plan still has blockers or triage items, or the consumer scan in staging is incomplete or finds `JDEX-LINK-UNRESOLVED`. |
| 4 | A coordinated precondition failed: an earlier publication is still pending; the remote `atlas` branch is not at the plan's baseline; the deployment's `lfs_backups` entry does not confirm a backup of the baseline commit; the remote migration lock is held, or no `migration_holder` is configured. Or the staging commit does not match, `compile --migration-check` failed in staging, or a Git or OS error happened after the lock was taken. |
| 5 | Dirty working tree, or the writer lock is busy. |
| 6 | The plan requires `--local-only` and it was not given; a coordinated migration cannot be resumed under `--local-only`; or the fleet policy or confidentiality boundary forbids a coordinated migration. |

A coordinated apply (without `--local-only`) writes to `origin` before it exits: it pushes the migration lock `refs/atlas-lock/migration`, held for up to 24 hours, and the baseline tag `refs/tags/atlas-migration/pre-jdex-MIGRATION_ID`. It does not push the `atlas` branch; `--publish` does that. A `--local-only` apply writes only local refs.

### --publish

| Exit | When |
|---|---|
| 0 | Fast-forwarded, verified, pushed to the remote `atlas` branch, and the migration lock released. |
| 2 | A bad receipt path or id, or no local migration branch. |
| 3 | `JDEX-LINK-UNRESOLVED` during verification. |
| 4 | No contract; the migration receipt is not bound to this store; the migration would change the store `atlas_id`; not on the local `atlas` branch; not a fast-forward; no `origin`; verification failed; `HEAD` changed during verification; or a fetch or push failed. |
| 5 | Dirty working tree, or the writer lock is busy. |
| 6 | `--local-only` given; a migration applied with `--local-only`; a `confidential_local_only` store; or the fleet policy is unavailable or not the current authoritative policy. |

Once the pending publication ref is written, a later failure adds `publication unverified, retry --publish` to the message.

### --rollback

| Exit | When |
|---|---|
| 0 | Rolled back. The receipt `.atlas/jdex-migration/MIGRATION_ID.rollback.json` was written (or previewed with `--dry-run`). |
| 2 | A bad migration id, or the migration is neither published nor staged. |
| 3 | Refused: the writer lock is busy or the working tree is dirty; not on the `atlas` branch; already rolled back; a publication is pending; the remote differs from the published migration; a moved file no longer exists or a source address is occupied (`steward resolution required`); `atlas` changed since the migration; or an `atlas mv` refusal. |
| 4 | A symlinked receipt; no contract; a receipt that is not bound to this store, or has an invalid baseline tag or moves; a consumer that cannot be verified; an incomplete reversal; a failed `compile --migration-check`; or a Git or OS error. |
| 6 | The `--local-only` setting does not match the migration, or the fleet policy or confidentiality boundary forbids the rollback. |

Rolling back a published migration makes a local commit only. Rolling back an unpublished coordinated migration also releases the remote migration lock, which is a push to `origin`.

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
| 2 | No contract, or at least one critical `JDEX-RULE` finding (including `JD018` when the pinned checker is unavailable). |

## atlas jdex verify

| Exit | When |
|---|---|
| 0 | The published migration verifies. |
| 2 | A bad receipt id or path, or the receipt was not found. |
| 4 | Verification problems, or the receipt path crosses a symlink. |

## atlas jdex archive

`atlas jdex archive --close ID`:

| Exit | When |
|---|---|
| 0 | The ID was closed. |
| 2 | No contract, or both or neither of `--close` and a path. |
| 3 | JDex is not enabled; the registry is unreadable; the ID is not registered, is ambiguous across systems or is already closed; the compile gate finds `JDEX-LINK-UNRESOLVED`; or a policy, JDex, Git or OS error. |
| 4 | The compile gate failed for another reason. |
| 5 | The writer lock is busy, or the working tree is dirty. |

`atlas jdex archive PATH` (partial archival):

| Exit | When |
|---|---|
| 2 | `--year` is not `YYYY`. |
| 3 | The path is not inside a registered ID, or the category folder is missing. |

Otherwise it delegates to `atlas mv` with the destination `<category>/<AC>.09 Archive/<YYYY>/<ID name>` and returns the [atlas mv](#atlas-mv) exit codes.

## atlas schema

`atlas schema new`, `install`, `uninstall`, `memory-rung` and `upgrade`:

| Exit | When |
|---|---|
| 0 | Done, or a dry-run plan was printed. |
| 2 | Any error. Examples: an invalid contribution id, an overlay that already exists or is not installed (`no overlay …`), an invalid overlay, a missing contract file, or a busy writer lock. |

## atlas migrate

| Exit | When |
|---|---|
| 0 | The content was copied into the staging folder, or into the folder named by `--into`. |
| 2 | No contract file (`refuse migrate without a contract file`), or the source was not found. The target folder may already have been created when the source check fails. |

## atlas promote

| Exit | When |
|---|---|
| 0 | The durable page and an index stub were written, and the staging file and its provenance sidecar were removed. |
| 2 | No contract; the staging file was not found or is not under the staging folder; the target is outside the store; or the target already exists. Nothing is written. |

## atlas memory-migrate

| Exit | When |
|---|---|
| 0 | `--operation assess` or `inventory` reported the store (these never write). Or `--operation apply` succeeded, or was a no-op on a store that is already current. |
| 2 | A missing contract file, invalid JSON, or a contract that is not a JSON object; an unsupported `--batch`; a busy writer lock; or an `apply` refusal (see [memory-migrate refusals](/atlas/reference/diagnostics/#atlas-memory-migrate-refusals)). Refusals write nothing, except `frame_description_not_round_trippable`, which writes `staging/memory-migrate-operator-steps.md`. |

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
- `scripts/atlas_cli/core/recall.py`
- `scripts/atlas_cli/core/mesh_recall.py`
- `scripts/atlas_cli/commands/index.py`
- `scripts/atlas_cli/commands/graph.py`
- `scripts/atlas_cli/core/graph.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/evidence.py`
- `scripts/atlas_cli/core/deployment.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/core/migration_refs.py`
- `scripts/atlas_cli/commands/schema_cmd.py`
- `scripts/atlas_cli/commands/migrate.py`
- `scripts/atlas_cli/commands/promote.py`
- `scripts/atlas_cli/commands/memory_migrate.py`
- `scripts/atlas_optimise.py`
- `references/raw-jdex.md`

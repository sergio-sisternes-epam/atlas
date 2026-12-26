---
title: Moves and JDex
description: Runbooks for refused atlas mv moves, LINK-INTO-INBOX, unresolved cross-store references, jdex migrate apply, publish and rollback refusals, and a recovery decision tree for interrupted migrations.
---

Moving pages in an Atlas store is a transaction, not a file operation.
`atlas mv` and `atlas jdex migrate` plan the move, rewrite links, record a
redirect, require `atlas compile --migration-check` to exit `0` on the staged
result, and only then commit. When any step would leave a broken store, they
refuse. This page explains each refusal and how to clear it, and how to
recover a migration that stopped part-way. For the model, read
[JDex numbering](/atlas/concepts/jdex/); for the procedure, read
[Migrate a store to JDex](/atlas/guides/jdex-migration/). Exit codes for every
mode are in [`atlas jdex`](/atlas/reference/cli/jdex/#exit-codes).

The examples set `store` once:

```bash
set -euo pipefail
store="$(atlas resolve github.com/example-org/example-atlas)"
test -n "$store"
```

:::tip
`atlas mv`, `atlas jdex archive` and `atlas jdex migrate --rollback` accept
`--dry-run`, and `jdex migrate --dry-run` is the planning step itself. A dry
run reports the same placement, path and reference refusals, but it does not
run the compile gate.
:::

## `atlas mv` refusals

A refusal prints `atlas mv — refused: <message>`. With `--json` it prints
`{"ok": false, "error": "…", "code": "…", "exit": N}`, where `code` is the
finding ID when there is one. Exit `3` and `5` refusals happen before
anything changes; exit `4` happens after the move started and is rolled back.

| Exit | Message | Cause and fix |
| --- | --- | --- |
| `2` | `atlas mv needs the store root to be a Git repository with at least one commit` | Initialise and commit the store first. |
| `3` | `<dst> must differ from <src> and must not be inside it` | Choose a different destination. |
| `3` | `<src> … does not exist` / `<dst> … already exists` / `destination … already exists` | Check both paths. `atlas mv` never overwrites. |
| `3` | `<src> … is not tracked; commit it first` / `<src> folder … has no tracked files` | Commit the source before you move it. |
| `3` | `… is a reserved Atlas path` | The store-root files `CONTRACT.json`, `index.md`, `log.md`, `atlas-mesh.json`, `.gitattributes` and `.gitignore`, and the top-level folders `.git`, `.atlas`, `staging` (or the configured staging folder), `schema.d`, `tasks`, `templates`, `.atlas-index` and `mesh`, cannot be moved. |
| `3` | `… escapes the store` / `… crosses a symlink` (`REDIRECT-ESCAPE`) | Use plain store-relative paths without symlinks. |
| `3` | `<dst> … is an unrestored redirect address (address reuse); use --restore to return it` (`REDIRECT-ADDRESS-REUSE`) | Another page used to live there. Moving a different page in would silently retarget old links. Use `--restore` to return the original page, or pick a new address. |
| `3` | `--restore needs an active redirect <dst> -> <src>` | `--restore` only reverses a recorded move. |
| `3` | `JDex placement: …` / `JDex registry unreadable: …` (`JDEX-RULE`) | With JDex enabled, the destination must sit inside a registered ID folder, at most one dated level deep (one `YYYY` level in `.09`). Register the ID first, or fix the registry. |
| `3` | `payload … moves only with its envelope …` / `payload … is shared with …` / `shared raw … must stay at its canonical home` / `renaming this envelope would break its immutable payload stem` | Move the `.raw.md` envelope, keeping its file name; its exclusive payloads follow. Shared evidence stays put. |
| `3` | `consumer unavailable: incomplete link scan` (`JDEX-LINK-UNRESOLVED`) | A mounted consumer store could not be scanned. Fix or unmount it, then retry. |
| `3` | `… has N inbound cross-store reference(s); it may not move into a .01 inbox` (`LINK-INTO-INBOX`) | See [`LINK-INTO-INBOX`](#link-into-inbox). |
| `3` | `N inbound reference(s) would not resolve` / `unresolved migration reference` (`JDEX-LINK-UNRESOLVED`) | See [`JDEX-LINK-UNRESOLVED`](#jdex-link-unresolved). |
| `4` | `compile --migration-check failed on the staged result: …`, `raw file … changed bytes during the move`, `git mv failed for …` | The move was staged, then reverted. The staged compile must exit `0`, so a critical finding or actionable warning that existed before the move also blocks it; warnings that compile marks as non-blocking do not. Run `atlas compile --migration-check --root "$store"`, fix the finding, commit, and retry. |
| `4` | `HEAD changed during move; refusing to overwrite concurrent changes` | Something committed during the move, so `atlas mv` did not revert the tree. Inspect `git -C "$store" status` and reconcile by hand before retrying. |
| `5` | `working tree is not clean (N path(s), e.g. …)` | Commit or stash first. Paths under `.atlas/indexes/`, `.atlas/policy/` and `.atlas-index/`, and `.atlas-upgrade.lock`, are ignored. |
| `5` | `store writer lock is busy` | Another Atlas writer is running in this store. Wait for it to finish, then retry. |

A successful plan:

```text
$ atlas mv "10 Projects/10.01 Inbox/meeting-scratch.md" "10 Projects/10.12 Mobile app/planning-notes.md" --root "$store" --dry-run
atlas mv — plan: 1 file(s), 1 link rewrite(s)
  10 Projects/10.01 Inbox/meeting-scratch.md -> 10 Projects/10.12 Mobile app/planning-notes.md
```

## `LINK-INTO-INBOX`

**Severity:** critical (compile); exit `3` (`atlas mv`).

```text
[LINK-INTO-INBOX] 10 Projects/10.01 Inbox/draft.md: atlas:// reference from github.com/example-org/example-app:notes/plan.md targets a .01 Inbox path
[LINK-INTO-INBOX] notes/plan.md: atlas:// reference to github.com/example-org/example-atlas/10 Projects/10.01 Inbox/draft.md targets a .01 Inbox path
```

**Cause.** In JDex, `xx.01` is each category's **inbox**: a temporary holding
place for items whose final ID is not decided yet. Any path segment that
matches `NN.01`, optionally with a system prefix such as `S10.`, followed by a
space or the end of the segment, is an inbox path, for example `10.01 Inbox`.
Inbox items are expected to move, so Atlas refuses to let a cross-store
`atlas://` address point into one:

- Compile reports inbound references from other mounted stores (against the
  target path) and outbound references from this store into another store's
  inbox (against the citing page). The check runs on every compile of a store
  with a valid contract, whether or not JDex is enabled.
- Compile follows redirects, so a reference to an address that redirects
  into an inbox is also caught.
- If the referring page in the other store is `sensitivity: restricted`, it
  still counts, but it is never named: the message reads
  `atlas:// reference from a withheld restricted page in another mesh store targets a .01 Inbox path`.
  Ask that store's owner to find the reference.
- `atlas mv` refuses to move a page that has inbound cross-store references
  into an inbox.

Local moves into and out of an inbox are allowed and keep their redirects;
only cross-store addressing is prohibited.

**Fix.**

1. File the item properly: move it out of the inbox into its registered ID
   with `atlas mv`. The redirect keeps old links working.
2. Update the citing page to the final address, or to a page that is not in
   an inbox.
3. Re-run `atlas compile` in the store that owns the target and in the citing
   store.

## `JDEX-LINK-UNRESOLVED`

**Severity:** critical, reported by `atlas compile --migration-check` only.
Exit `3` from `atlas mv`, `jdex migrate --apply`, `--publish` and the compile
gate of `jdex archive --close`.

```text
[JDEX-LINK-UNRESOLVED] 10 Projects/10.11 Payments API/index.md: inbound reference from github.com/example-org/example-app:notes/plan.md cannot be verified after the moves
```

Other forms are `outbound reference to … does not resolve`,
`outbound reference to … cannot be verified: store … is unavailable`, and
`consumer unavailable: incomplete link scan`. A restricted referring page is
reported as `a withheld restricted page in another mesh store`, and an
`atlas mv --json` plan lists it under `unresolved` with `"consumer": null`
and `"page": "<withheld>"`.

**Cause.** After a move, every inbound cross-store reference from a mounted
consumer must still reach its page through `.atlas/redirects.yaml`, and every
`atlas://` reference from a moved page must still resolve in its target
store. The check fails when the redirect is missing or points elsewhere, when
a target store is not mounted, or when a consumer store could not be scanned
completely.

**Fix.** Do not delete or hand-edit `.atlas/redirects.yaml`: it is
append-only and managed by `atlas mv` and `atlas jdex migrate`. Mount the
consumer and target stores in the project so the check can see them, then
retry. If a consumer cites a page you intend to retire, update the consumer
first. In a migration plan, a source with inbound cross-store references that
is mapped to an inbox is a blocker; give it a permanent ID instead.

## JDex migrate apply refusals

`atlas jdex migrate --apply "$PLAN"` applies a reviewed plan on the branch
`atlas-migration/<ULID>`, built in a private staging worktree. A refusal
prints `atlas jdex migrate --apply — FAIL: <message>`.

| Exit | Message | Cause and fix |
| --- | --- | --- |
| `2` | `--approved-by <steward-slug> is required` | Pass the approving steward, for example `--approved-by docs-steward`. |
| `2` | `not a plan_version 1 plan` | Pass the `<ULID>.plan.json` that `--dry-run` wrote. |
| `2` | `staging worktree must be outside the store` | Point `--staging` outside the store, or omit it. |
| `3` | `plan digest does not verify (the plan was modified)` (`PLAN-DIGEST`) | The plan is sealed. Change the registry or mapping, then plan again. |
| `3` | `plan store_key does not match this store` / `HEAD is not the plan base_revision` (`PLAN-STALE`) | The store moved on after planning. Plan again from the current `HEAD`. If a publication is pending, see the [decision tree](#migration-recovery-decision-tree) first. |
| `3` | `plan has blockers or triage items` / `plan has an incomplete consumer scan; re-plan` | `--dry-run` exited `1`. Resolve every blocker and triage item, mount every consumer, and plan again. |
| `3` | `unresolved migration reference` (`JDEX-LINK-UNRESOLVED`) | A consumer reference does not resolve in staging. See [`JDEX-LINK-UNRESOLVED`](#jdex-link-unresolved). |
| `4` | `remote atlas is not at baseline; reconcile publication before retrying` | `origin`'s `atlas` moved after planning. Stop for a steward. |
| `4` | `migration lock held by another checkout` | Another migration or checkout holds `refs/atlas-lock/migration`. Stop for a steward; never delete the lock. |
| `4` | `deployment must identify the authenticated migration_holder` | Set `migration_holder` in the host deployment. See [Host deployment and trust](/atlas/reference/deployment/). |
| `4` | `LFS backup coverage is not confirmed for this store and baseline revision` | Back up the Git LFS objects off-host, then record `lfs_backups` for this store ID and exact baseline commit. |
| `4` | `publication pending; retry --publish to verify it` | A publication of this migration may already be on `origin`. Retry `--publish`; see the [decision tree](#migration-recovery-decision-tree). |
| `4` | `compile --migration-check failed in staging: …`, `raw blob oids changed during staging`, `registry text does not match jdex_registry_digest`, other Git errors | The staged result failed a check. Your branch is unchanged, and when no migration branch was created and `origin`'s `atlas` is still at the baseline, the remote lock is released. The baseline tag is kept. Fix the cause; if that needs a commit, plan again. |
| `5` | `working tree is not clean` / `store writer lock is busy` | Commit or stash, or wait for the other writer. |
| `6` | `this plan requires --local-only` / `cannot resume a coordinated migration under --local-only` | Use the mode the plan was made for. |
| `6` | `fleet policy unavailable: …` / `confidential_local_only stores are never published by the tool` | A coordinated apply needs the live fleet policy and a store that may be published. See [Policy unknown](/atlas/troubleshooting/policy-unknown/), or use `--local-only`. |

The plan is the review artefact: a clean `--dry-run` exits `0`, one with
blockers or triage exits `1`, and a dry run that cannot plan exits `2`, for
example
`atlas jdex migrate --dry-run — FAIL: JDex v0.1.1 checker unavailable: no pinned jdex_checker in deployment configuration`.
A `confidential_local_only` store planned without `--local-only` exits `6`.

### Publish refusals

| Exit | Message | What to do |
| --- | --- | --- |
| `2` | `no local migration branch atlas-migration/<ULID>` | Run `--publish` in the checkout that ran `--apply`. |
| `3` | `JDEX-LINK-UNRESOLVED: …` | A mounted consumer does not resolve after the push. Mount or fix the consumer, then retry `--publish`. |
| `4` | `publication requires the local atlas branch` | `git -C "$store" switch atlas`, then retry. |
| `4` | `migration revision is not a fast-forward of the current store` | Local `atlas` moved after `--apply`. Stop for a steward. |
| `4` | `publication requires origin` | A coordinated migration publishes to `origin`. |
| `4` | `publish worktree parent is not a private directory owned by this user` | See the [decision tree](#migration-recovery-decision-tree). |
| `4` | `migration lock expired; discard and re-plan` | The 24-hour lock expired before publication. Stop for a steward. |
| `4` | `migration lock lost or held by another checkout` / `protected migration baseline is missing or changed` / `unexpected remote atlas tip; publication uncertain, migration lock retained` | `origin` changed under the migration. Stop for a steward. |
| `4` | `push failed: …` / `fetched atlas tip or local HEAD differs from publication commit` | Retry `--publish` with the same ID. |
| `4` | `migration receipt is not bound to this store: …` / `staged receipt does not identify the expected plan, baseline and branch` / `migration changes the store atlas_id; publication refused` | The migration branch is not a valid publication of this store. Stop for a steward; never edit receipts. |
| `5` | `working tree is not clean` / `store writer lock is busy` | Commit or stash, or wait for the other writer. |
| `6` | `fleet policy unavailable: …` | Publication needs the current authoritative policy, never a cached one. See [Policy unknown](/atlas/troubleshooting/policy-unknown/). |
| `6` | `--publish is refused under --local-only; …` / `confidential_local_only stores are never published by the tool` | A local-only migration is merged through the store's own reviewed workflow. |

Any of these that happens after the publication commit was recorded ends with
`; publication unverified, retry --publish`. That suffix decides the next
step: follow the [decision tree](#migration-recovery-decision-tree).

### Rollback refusals

| Exit | Message | What to do |
| --- | --- | --- |
| `2` | `migration … is neither published nor staged` | There is no receipt in the working tree and no migration branch. Check the ID. |
| `3` | `store writer lock is busy` / `rollback requires the local atlas branch` / `working tree is not clean` | Wait for the other writer, switch to `atlas`, or commit or stash. |
| `3` | `migration … is already rolled back` | Nothing to do. |
| `3` | `publication unverified; retry --publish before rollback` | Finish the publication first; see the [decision tree](#migration-recovery-decision-tree). |
| `3` | `remote atlas differs from baseline; reconcile publication before rollback` | Stop for a steward. |
| `3` | `missing … or occupied …; steward resolution required` / `… was deleted after migration; steward resolution required` / `conflicting lineage for …; steward resolution required` | Later commits changed the migrated paths. A steward decides how to restore them. |
| `4` | `migration receipt is not bound to this store: …` / `migration receipt baseline_tag is missing or invalid` / `baseline tag does not match the receipt revision` / `migration is not on the baseline-to-current lineage` | The receipt or the baseline tag cannot prove what to reverse. Nothing has moved. Stop for a steward. |
| `4` | `compile --migration-check failed: …` / `rollback does not prove a complete reversal` | The rolled-back tree would not pass. Fix the finding in the store, commit, and preview again. |
| `6` | `this migration requires --local-only` / `cannot release the coordinated migration lock under --local-only` | Use the mode the migration was applied with. |

Always preview a rollback, with steward approval:

```bash
MIGRATION_ID="01MAR2MSN3YSBAKSRVNQGB28EZ"
atlas jdex migrate --rollback "$MIGRATION_ID" --root "$store" --dry-run
```

## Migration recovery decision tree

Start from what you observe, not from what you expected. Every row says
whether retrying is safe or whether you must stop for a steward. Whatever the
state, **never** run `git reset` or `git push --force` on `atlas`, delete
`refs/atlas-lock/migration` or a baseline tag, edit a receipt or
`.atlas/redirects.yaml`, or re-apply or roll back to get past a failed
publication. Use the same `MIGRATION_ID` throughout.

To see the state of the migration:

```bash
git -C "$store" ls-remote origin refs/atlas-lock/migration refs/heads/atlas "refs/tags/atlas-migration/pre-jdex-$MIGRATION_ID"
git -C "$store" for-each-ref "refs/atlas-client-lock/$MIGRATION_ID" "refs/atlas-client-publication/$MIGRATION_ID" "refs/heads/atlas-migration/$MIGRATION_ID"
```

| Observed state | Signals | Verdict | Action |
| --- | --- | --- | --- |
| **Interrupted apply** | `--apply` was killed or lost its connection. No pending-publication ref. The client lock ref may exist, and `origin` may hold the lock and the baseline tag. | Retry safe | Rerun exactly the same `--apply "$PLAN" --approved-by …` command. It resumes the lock and staging, and if the branch already holds this plan's commit it verifies and returns it. Do not re-plan: a new plan has a new ID and cannot take the lock this one holds. |
| **Pending publication** | `refs/atlas-client-publication/<ULID>` exists; messages end with `publication unverified, retry --publish`, or say `publication pending; retry --publish to verify it`. | Retry safe | Run `atlas jdex migrate --publish "$MIGRATION_ID" --root "$store"` from `atlas`. If `origin` already has the publication commit and the lock is gone, it finishes the publication (`"recovered": true`); otherwise it re-checks the baseline and lock and pushes again. Never re-apply, roll back or reset. |
| **Consumer verification failure** | `--publish` failed with `JDEX-LINK-UNRESOLVED` (exit `3`), or `jdex verify` after publication reports problems (exit `4`). | Retry safe after a fix | Mount the consumer stores, or ask their owners to fix the cited paths, then retry `--publish` with the same ID. If `jdex verify` still fails on the published store, stop for a steward. |
| **Private publish worktree parent** | `publish worktree parent is not a private directory owned by this user`. | Retry safe after a fix | The parent of the publish worktree under the system temporary directory must be a real directory (not a symlink), owned by you, with mode `0700`. Fix it, or remove it if it is yours and empty, then retry `--publish`. If someone else owns it, stop and ask your administrator. |
| **Expired lock** | `migration lock expired; discard and re-plan` before publication. | Stop for steward | With steward approval, preview and run `--rollback "$MIGRATION_ID"` for the unpublished migration: it requires `origin`'s `atlas` at the baseline, releases this migration's lock and deletes the migration branch. Then plan and apply again with a new ID. |
| **Foreign or lost lock** | `migration lock held by another checkout` or `migration lock lost or held by another checkout`. | Stop for steward | Another migration or checkout owns `refs/atlas-lock/migration`. Never delete another writer's lock. The steward coordinates with its holder. |
| **Moved remote tip** | `unexpected remote atlas tip; publication uncertain, migration lock retained`, `remote atlas is not at baseline; reconcile publication before retrying`, or `remote atlas differs from baseline; reconcile publication before rollback`. | Stop for steward | Someone pushed to `atlas` during the migration. The steward reconciles the remote history; never rewind `atlas`. The migration lock stays held until then. |
| **Changed baseline** | `protected migration baseline is missing or changed`. | Stop for steward | The pre-migration tag on `origin` no longer matches. Server-side ref protection should have prevented this. |

After any recovery, finish with the published-store checks:

```bash
atlas jdex verify "$MIGRATION_ID" --root "$store"
atlas jdex check --root "$store"
```

## Related pages

- [JDex numbering](/atlas/concepts/jdex/)
- [Migrate a store to JDex](/atlas/guides/jdex-migration/)
- [`atlas mv`](/atlas/reference/cli/mv/) and [`atlas jdex`](/atlas/reference/cli/jdex/)
- [Exit codes](/atlas/reference/exit-codes/)

## Sources

- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/core/migration_refs.py`
- `scripts/atlas_cli/core/migration_history.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `scripts/atlas_cli/core/redirects.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/core/xref.py`
- `references/raw-jdex.md`

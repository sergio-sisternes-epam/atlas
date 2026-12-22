---
title: Moves and JDex
description: Runbooks for refused atlas mv moves, LINK-INTO-INBOX, unresolved cross-store references, and jdex migrate apply, publish and rollback refusals.
---

Moving pages in an Atlas store is a transaction, not a file operation. `atlas mv` and `atlas jdex migrate` plan the move, rewrite inbound links, record a redirect, re-run compile on the staged result, and only then commit. When any step would leave a broken store, they refuse. This page explains each refusal and how to clear it. For the model, read [JDex numbering](/atlas/concepts/jdex/); for the full procedure, read [Migrate to JDex](/atlas/guides/jdex-migration/).

:::tip
Every command on this page has a `--dry-run`. Run it first: it prints the plan and refuses for the same reasons, but never touches the store.
:::

## `atlas mv` refusals

A refusal prints `atlas mv — refused: <message>`. With `--json` it prints `{"ok": false, "error": "…", "code": "…", "exit": N}`, where `code` is the finding id when there is one. The store is unchanged.

| Exit | Message | Cause and fix |
| --- | --- | --- |
| `2` | `--reason must be renamed or archived` | Use one of the two reasons. Use `--restore` to move back. |
| `2` | `atlas mv needs the store root to be a Git repository with at least one commit` | Initialise and commit the store first. |
| `3` | `<dst> must differ from <src> and must not be inside it` | Choose a different destination. |
| `3` | `<src> … does not exist` / `<dst> … already exists` | Check both paths. `atlas mv` never overwrites. |
| `3` | `<src> … is not tracked; commit it first` / `<src> folder … has no tracked files` | Commit the source before you move it. |
| `3` | `… is a reserved Atlas path` | The contract, `index.md`, `log.md`, `atlas-mesh.json`, `.gitattributes`, `.gitignore`, and the folders `.git`, `.atlas`, `staging`, `schema.d`, `tasks`, `templates`, `.atlas-index` and `mesh` cannot be moved. |
| `3` | `… escapes the store` / `… crosses a symlink` (`REDIRECT-ESCAPE`) | Use plain store-relative paths without symlinks. |
| `3` | `<dst> … is an unrestored redirect address (address reuse); use --restore to return it` (`REDIRECT-ADDRESS-REUSE`) | Another page used to live there. Moving a different page in would silently retarget old links. Use `--restore` to return the original page, or pick a new address. |
| `3` | `--restore needs an active redirect <dst> -> <src>` | `--restore` only reverses a recorded move. |
| `3` | `JDex placement: …` / `JDex registry unreadable: …` (`JDEX-RULE`) | With JDex enabled, the destination must sit in a registered ID folder. Register the ID first, or fix the registry. |
| `3` | `payload … moves only with its envelope …` / `payload … is shared with …; shared raw stays at its canonical home` | Move the `.raw.md` envelope (its payloads follow). A payload shared by two envelopes never moves. |
| `3` | `… has N inbound cross-store reference(s); it may not move into a .01 inbox` (`LINK-INTO-INBOX`) | See [`LINK-INTO-INBOX`](#link-into-inbox). |
| `3` | `N inbound reference(s) would not resolve` (`JDEX-LINK-UNRESOLVED`) | See [`JDEX-LINK-UNRESOLVED`](#jdex-link-unresolved). |
| `4` | `git mv failed for …`, `raw file … changed bytes during the move`, `compile --migration-check failed on the staged result: …` | The move was staged, then rolled back to the base commit. Run `atlas compile --migration-check` to see the finding, fix it, and retry. |
| `5` | `working tree is not clean (N path(s), e.g. …)` | Commit or stash first. Paths under `.atlas/indexes/`, `.atlas/policy/` and `.atlas-index/`, and the lock file, are ignored. |
| `5` | `store writer lock is busy` | Another writer holds `.atlas-upgrade.lock`. Wait, or remove a stale lock once you are sure nothing is running. |

A successful plan looks like this:

```text
$ atlas mv "10 Projects/10.11 Alpha/alpha.memory.md" "10 Projects/10.11 Alpha/alpha-renamed.memory.md" --dry-run --root <store>
atlas mv — plan: 1 file(s), 1 link rewrite(s)
  10 Projects/10.11 Alpha/alpha.memory.md -> 10 Projects/10.11 Alpha/alpha-renamed.memory.md
```

## `LINK-INTO-INBOX`

**Severity:** critical (compile); exit `3` (`atlas mv`).

```text
[LINK-INTO-INBOX] 10 Projects/10.01 Inbox/draft.md: atlas:// reference from github.com/example-org/example-app:notes/plan.md targets a .01 Inbox path
[LINK-INTO-INBOX] notes/plan.md: atlas:// reference to github.com/example-org/example-atlas/10 Projects/10.01 Inbox/draft.md targets a .01 Inbox path
```

**Cause.** In JDex, `xx.01` is each category's **inbox**: a temporary holding place for items whose final ID is not decided yet. Any path segment that matches `NN.01`, optionally with a system prefix such as `S10.`, followed by a space or the end of the segment, is an inbox path. Examples are `10.01 Inbox` and `10.01`. Inbox items are expected to move, so Atlas refuses to let a stable `atlas://` address point into one:

- Compile reports inbound references from other mounted stores (reported against the target path), and outbound references from this store into another store's inbox (reported against the citing page). The check runs whenever the contract 0.14.0 checks are active (a capabilities block, a redirects file, raw files or a fleet-policy binding), whether or not JDex is enabled, and it cannot be suppressed inline.
- If the target was moved, compile follows redirects, so a reference to an address that now redirects into an inbox is also caught.
- If the referring page in the other store is `sensitivity: restricted`, it still counts, but it is never named. The message reads `atlas:// reference from a withheld restricted page in another mesh store targets a .01 Inbox path`. Ask that store's owner to find the reference; the diagnostic will not reveal it.
- `atlas mv` refuses to move a page that has inbound cross-store references into an inbox, and never records a redirect whose destination is an inbox.

**Fix.**

1. File the item properly: move it out of the inbox into its registered ID with `atlas mv`. The redirect keeps old links working.
2. Update the citing page to the final address, or to a page that is not in an inbox.
3. Re-run `atlas compile` in the store that owns the target, and in the citing store.

## `JDEX-LINK-UNRESOLVED`

**Severity:** critical, with `atlas compile --migration-check` only. Exit `3` from `atlas mv`, and exit `4` from `jdex migrate --apply`.

```text
[JDEX-LINK-UNRESOLVED] <target path>: inbound reference from <consumer store>:<page> cannot be verified after the moves
```

A restricted referring page is reported as `a withheld restricted page in another mesh store`, and an `atlas mv --json` plan lists it under `unresolved` with `"consumer": null` and `"page": "<withheld>"`.

**Cause.** After a move, every inbound cross-store reference must still reach the page through the redirect chain in `.atlas/redirects.yaml`. Compile checks this for each mounted consumer store; `atlas mv` checks it before it writes anything. It fails when the redirect is missing, when it points somewhere other than the moved page, or when the consumer references a path inside a folder that no longer exists.

**Fix.** Do not delete or hand-edit `.atlas/redirects.yaml`. It is append-only and managed by `atlas mv` and `atlas jdex migrate`. Mount the consumer stores in the project, so the check can see them, then re-run the move. If a consumer cites a page you intend to retire, update the consumer first.

## JDex migrate apply refusals

`atlas jdex migrate --apply <plan>` applies a reviewed plan from `--dry-run` on a new branch in a separate worktree. A refusal prints `atlas jdex migrate --apply — FAIL: <message>`.

| Exit | Message | Cause and fix |
| --- | --- | --- |
| `2` | `--approved-by <steward-slug> is required` | Pass the approving steward, for example `--approved-by docs-steward` (lower-case letters, digits and hyphens). |
| `2` | `not a plan_version 1 plan` | Pass the `.plan.json` file that `--dry-run --out` wrote. |
| `2` | `--staging must be outside the store` | Point `--staging` at a folder outside the store, or omit it to use a temporary folder. |
| `3` | `plan digest does not verify (the plan was modified)` (`PLAN-DIGEST`) | The plan is sealed by its digest. Never edit it. Change the registry or mapping, then plan again. |
| `3` | `plan store_key does not match this store` / `HEAD is not the plan base_revision` (`PLAN-STALE`) | The store moved on after planning. Plan again from the current `HEAD`. |
| `3` | `plan has blockers or triage items` | `--dry-run` exited `1`. Resolve every blocker and triage item (usually by extending the mapping or the registry), then plan again. |
| `4` | `compile --migration-check failed in staging: …`, `raw blob oids changed during staging`, `cannot create staging worktree: …`, `registry text does not match jdex_registry_digest` | Verification failed in the staging worktree. The branch and tag are removed, and your branch is unchanged. Fix the reported finding and plan again. |
| `5` | `working tree is not clean` / `store writer lock is busy` | Commit or stash, or wait for the other writer. |
| `6` | `confidential_local_only stores require --local-only` | The plan carries the `confidential_local_only` boundary. Re-run with `--local-only`. |

The plan is the review artefact: a clean `--dry-run` exits `0`, and one with blockers or triage exits `1`. Re-planning is cheap, and it is the only supported way to change what will be applied.

### Publish and rollback refusals

| Command | Exit | Message | What to do |
| --- | --- | --- | --- |
| `--publish` | `6` | `fleet policy unavailable: …` | See [Policy unknown](/atlas/troubleshooting/policy-unknown/). Publication needs the live policy. |
| `--publish` | `6` | `--publish is refused under --local-only; …` / `confidential_local_only stores are never published by the tool` | Publish through the store's normal review workflow instead. |
| `--publish` | `4` | `migration receipt is not bound to this store: …` | The receipt's `receipt_version`, `migration_id` or `store_key` does not match this migration and store. Never edit receipts. Roll back, plan again, and apply again. |
| `--publish` | `4` | `migration changes the store atlas_id; publication refused` | The migration branch changes `atlas_id`. Fleet policy is checked against the current identity, so a migration may not change it. |
| `--publish` | `4` | `migration revision is not a fast-forward of the current store` | The current branch moved after `--apply`. Roll back, plan again, and apply again. |
| `--publish` | `4` | `cannot publish a rolled-back migration`; `publication verification failed: …`; `push failed (…): …` | A failed push resets the branch, so nothing is half-published. Fix access, then retry. |
| `--rollback` | `3` | `migration … is already rolled back` | Nothing to do. |
| `--rollback` | `3` | `… no longer exists; steward resolution required` / `… is occupied; steward resolution required` | Later commits changed the moved paths. A steward must restore those paths by hand before rollback can proceed. |
| `--rollback` | `4` | `migration receipt is not bound to this store: …`; `migration receipt baseline_tag is missing or invalid`; `migration receipt moves must …` | The published receipt does not belong to this store, or is malformed. Nothing has moved. Restore the receipt from Git history. |
| `--rollback` | `4` | `compile --migration-check failed: …` | The rolled-back tree would not compile. Fix the finding first. |

Always preview a rollback:

```bash
atlas jdex migrate --rollback <migration-id> --root <store> --dry-run
```

## Related pages

- [JDex numbering](/atlas/concepts/jdex/)
- [Migrate to JDex](/atlas/guides/jdex-migration/)
- [atlas mv](/atlas/reference/cli/mv/) and [atlas jdex](/atlas/reference/cli/jdex/)
- [Exit codes](/atlas/reference/exit-codes/)

## Sources

- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `scripts/atlas_cli/core/redirects.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/core/xref.py`

---
title: Migrate a store to JDex
description: Plan, apply, verify and publish a JDex migration with a reviewed plan, a baseline tag and a tested rollback path.
---

JDex gives a store a Johnny.Decimal-style address space. Areas and categories (`10 Projects`) hold numbered IDs (`10.11 Alpha`), with a `.01` inbox and a `.09` archive in each category. Migration is a reviewed transaction. You plan it as a dry run, a steward approves and applies it on a separate branch, and you verify and then publish it. Every step leaves a receipt, every move leaves a redirect, and a baseline tag makes rollback possible.

The outputs below are real captures from a scratch store keyed `example.org/test-owner/test-store`, with scratch paths shortened to `<tmp>`. For the model, read [JDex](/atlas/concepts/jdex/) and [Fleet policy](/atlas/concepts/fleet-policy/).

## Before you start

- **Contract support.** Every reader and writer of the store must understand capabilities. `--apply` sets the capability stamp in `atlas_release` and writes `capabilities.jdex`, which a reader without capability support rejects. See [Upgrade a store](/atlas/guides/upgrade-a-store/).
- **Git.** The store root must be a Git repository with at least one commit and a clean working tree.
- **Steward.** The approver is a steward slug matching `^[a-z0-9][a-z0-9-]*$`, for example `docs-steward`.
- **Out-of-store paths.** Plans (`--out`) and the staging worktree (`--staging`) must be **outside** the store.

## Step 1: Assess compliance

```bash
atlas jdex compliance --root <tmp>/store --now 2026-12-20T10:00:00Z
```

```text
atlas jdex compliance — example.org/test-owner/test-store (unmanaged): ok
```

The label in brackets is the store's `management_classification` from the fleet policy. It is `unmanaged` when no policy binds the store. The exit codes are 0 ok, 1 pending, 2 required, regression or unknown, and 3 usage. With a policy bound, a managed store that has not migrated reports `JDEX-MIGRATION-PENDING` before its enforcement date and `JDEX-REQUIRED` after it. See [Policy unknown](/atlas/troubleshooting/policy-unknown/).

`--attest` prints a content-free attestation with no paths and no titles, suitable for a fleet report:

```bash
atlas jdex compliance --root <tmp>/store --attest --json
```

To assess a whole fleet, pass an inventory and a checkout folder instead of `--root`: `atlas jdex compliance --fleet inventory.yaml --checkouts <dir>`. Under `--fleet`, `JDEX-POLICY-UNKNOWN` is always critical.

## Step 2: Draft the registry and the mapping

The registry is a `type: document` page with a fenced YAML index. Its default location in the store is `00 System/00.00 JDex/jdex.md`. Draft it outside the store first (the "JDex first" rule): `--dry-run` reads it from `--jdex`.

````markdown
---
type: document
title: JDex
created: 2026-12-01
---

# JDex

Synthetic registry for deterministic tests of the JDex capability.

## Index

```yaml
jdex: 1
store: example.org/test-owner/test-store
inbox_stale_days: 7
systems:
  - name: Store
    categories:
      - ac: "00"
        name: System
        ids:
          - id: "00.00"
            name: JDex
      - ac: "10"
        name: Projects
        zeros: [".01", ".09"]
        ids:
          - id: "10.11"
            name: Alpha
          - id: "10.12"
            name: Beta
```
````

The mapping is JSON Lines, one row per source: `{src, id|inbox|triage|to, legacy?}`.

```text
{"src": "notes", "id": "10.11", "legacy": true}
{"src": "inbox-item.md", "inbox": "10"}
```

| Key | Meaning |
| --- | --- |
| `src` | Tracked file or folder to move. Required. |
| `id` | Move into the folder of this registered ID. |
| `inbox` | Move a *file* into the category's `.01 Inbox`. Folders never go to `.01`. Inbox moves carry no redirect. |
| `triage` | Leave in place and list for a steward decision. Any triage row blocks apply. |
| `to` | An explicit destination path. |
| `legacy` | Mark the target ID as legacy in the registry. |

## Step 3: Plan with a dry run

```bash
atlas jdex migrate --dry-run --root <tmp>/store \
  --jdex <tmp>/draft-jdex.md --mapping <tmp>/mapping.jsonl \
  --out <tmp>/plans --now 2026-12-20T10:00:00Z
```

```text
atlas jdex migrate --dry-run — ok
  migration_id: 01MA9E9N80MAQPSTPYHH62CB07
  plan_path: <tmp>/plans/01MA9E9N80MAQPSTPYHH62CB07.plan.json
  store_key: example.org/test-owner/test-store
  moves: 2
    {"from": "notes", "to": "10 Projects/10.11 Alpha", "kind": "folder", "raw": false, "blob_oid": "0ecfe34b5d37c791b90f4520a4979e3469cd7afe"}
    {"from": "inbox-item.md", "to": "10 Projects/10.01 Inbox/inbox-item.md", "kind": "file", "raw": false, "blob_oid": "efc1d524651661405ba9201278e9bef9e6403fe1"}
  inbox: 1
    {"src": "inbox-item.md", "to": "10.01", "reason": "uncertain placement"}
```

The plan file (trimmed) records the moves, the link impact and any blockers:

```json
{
  "plan_version": 1,
  "migration_id": "01MA9E9N8008N55Y8ZBJWT0NNZ",
  "confidentiality_boundary": "standard",
  "moves": [
    { "from": "notes", "to": "10 Projects/10.11 Alpha", "kind": "folder", "raw": false, "blob_oid": "0ecfe34b5d37c791b90f4520a4979e3469cd7afe" },
    { "from": "inbox-item.md", "to": "10 Projects/10.01 Inbox/inbox-item.md", "kind": "file", "raw": false, "blob_oid": "efc1d524651661405ba9201278e9bef9e6403fe1" }
  ],
  "inbox": [{ "src": "inbox-item.md", "to": "10.01", "reason": "uncertain placement" }],
  "triage": [],
  "link_impact": { "outbound": 5, "inbound": [] },
  "blockers": [],
  "expected_redirects": 1
}
```

Each dry run mints a new migration id. That is why the plan above, from a second dry run, shows a different id from the console output. Apply the exact plan file that was reviewed.

The plan is digested. If anyone edits it after the dry run, `--apply` refuses with `plan digest does not verify (the plan was modified)` (exit 3). A dry run with blockers or triage items exits 1, and the blockers must be fixed in the mapping or the registry:

| Blocker | Cause |
| --- | --- |
| `PLAN-COLLISION` | Two sources map to one destination, a destination already exists, or one move sits inside another moved folder. |
| `PLAN-RESERVED-ADDRESS` | A source is a reserved Atlas path, the target ID is closed or reserved, or a destination is a `.09` archive. |
| `PLAN-UNVERIFIED-DEPENDENCY` | The source is untracked, the category or ID is not in the registry, or the ID is registered in more than one system. For the last case, write `<SYS>.<id>`. |
| `JDEX-LINK-UNRESOLVED` | A source with inbound cross-store references is mapped into a `.01` inbox. Assign a permanent ID instead. |

## Step 4: Apply on a migration branch

:::caution
`--apply` rewrites the store's layout and contract. It works in a staging worktree and on a separate branch, but it moves the store's current branch only at `--publish`. Review the plan with the steward before you run it.
:::

```bash
atlas jdex migrate --apply <tmp>/plans2/01MA9E9N8008N55Y8ZBJWT0NNZ.plan.json \
  --root <tmp>/store --approved-by docs-steward --staging <tmp>/staging \
  --now 2026-12-20T10:00:00Z
```

```text
atlas jdex migrate --apply — ok
  migration_id: 01MA9E9N8008N55Y8ZBJWT0NNZ
  branch: atlas-migration/01MA9E9N8008N55Y8ZBJWT0NNZ
  commit: 605fda1407f85388a1c6fce6adadebb436fd7316
  baseline_tag: atlas-migration/pre-jdex-01MA9E9N8008N55Y8ZBJWT0NNZ
  receipt: .atlas/jdex-migration/01MA9E9N8008N55Y8ZBJWT0NNZ.json
  compliance_state: migrated
```

Apply checks the following, in order:

1. **Approver.** `--approved-by` is present and is a valid slug.
2. **Plan digest.** The plan digest verifies.
3. **Plan freshness.** The plan's `store_key` and `base_revision` still match. If not, apply refuses with `PLAN-STALE`.
4. **Blockers.** The plan has no blockers or triage items.
5. **Store state.** The tree is clean and the writer lock is free.

It then builds the migration in the staging worktree:

- moves the files and keeps raw blob ids identical
- writes the registry and `.atlas/redirects.yaml`
- sets `capabilities.jdex` and the capability stamp in `atlas_release`
- runs `compile --migration-check`

Finally it commits on `atlas-migration/<migration_id>` with the message `atlas jdex migrate: <id> (approved by docs-steward)` and tags the pre-migration commit `atlas-migration/pre-jdex-<migration_id>`.

## Step 5: Verify the migration

```bash
atlas jdex verify 01MA9E9N8008N55Y8ZBJWT0NNZ --root <tmp>/store
atlas jdex check --root <tmp>/store --now 2026-12-20T10:00:00Z
atlas compile --root <tmp>/store --migration-check --now 2026-12-20T10:00:00Z
```

```text
atlas jdex verify — 01MA9E9N8008N55Y8ZBJWT0NNZ: ok
atlas jdex check — ok
```

- **`jdex verify`.** Checks the receipt, the capability binding, the redirects, the raw bytes and compile. It exits 0 when valid, 4 when invalid, and 2 when the receipt or arguments are wrong.
- **`jdex check`.** Runs the JDex rules: check-index, check-tree in live mode, and inbox age. It exits 0 when clean, 1 for warnings and 2 for critical findings. Inbox items older than `inbox_stale_days` give the non-blocking warning `JDEX-RULE` `JD013: inbox item older than 7 days`.
- **`compile --migration-check`.** Adds critical `JDEX-LINK-UNRESOLVED` findings for any cross-store reference that no longer resolves after the moves.

## Step 6: Publish

:::caution
`--publish` fast-forwards the store's current branch to the migration and, when the store has an `origin` remote, **pushes** it. Confirm that the receiving branch rules and CI expect a JDex layout first.
:::

```bash
atlas jdex migrate --publish 01MA9E9N8008N55Y8ZBJWT0NNZ --root <tmp>/store
```

```text
atlas jdex migrate --publish — ok
  migration_id: 01MA9E9N8008N55Y8ZBJWT0NNZ
  commit: fdf01acee0424b8dece0485b9f5ad203109ea54b
  compliance_state: migrated
```

Publish follows these steps:

1. It stamps `published_revision` into the receipt and commits `atlas jdex migrate: publish <id>`.
2. It re-verifies the migration and fast-forwards the current branch.
3. It pushes to `origin` if one is configured.

`compliance_state` becomes `validated` when the push happened and stays `migrated` otherwise, as in this capture, which had no remote. If the push fails, the local store is reset to its pre-publication commit so you can retry.

Publication is refused with exit 6 in these cases:

- **Policy unknown.** The fleet policy is unknown (`fleet policy unavailable: …`).
- **Cached policy.** The policy came from cache rather than live (`publication requires the current authoritative policy`).
- **Local-only store.** The store's boundary is `confidential_local_only`. Such stores are never published by the tool, and `--publish` is refused under `--local-only`.

After publishing, the redirect file and capabilities look like this:

```yaml
# Atlas redirects (append-only). Managed by atlas mv / atlas jdex migrate.
version: 1
entries:
- from: notes
  to: 10 Projects/10.11 Alpha
  moved_at: '2026-12-20'
  reason: jdex-migration
  migration_id: 01MA9E9N8008N55Y8ZBJWT0NNZ
```

```json
"jdex": {
  "enabled": true,
  "profile": "0.1.1",
  "registry": "00 System/00.00 JDex/jdex.md",
  "redirects": ".atlas/redirects.yaml",
  "migrated_at": "2026-12-20",
  "migration_receipt": ".atlas/jdex-migration/01MA9E9N8008N55Y8ZBJWT0NNZ.json"
}
```

From now on, move content with `atlas mv` so that links and redirects stay correct:

```text
$ atlas mv "10 Projects/10.11 Alpha/alpha.memory.md" "10 Projects/10.11 Alpha/alpha-renamed.memory.md" --dry-run --root <tmp>/store
atlas mv — plan: 1 file(s), 1 link rewrite(s)
  10 Projects/10.11 Alpha/alpha.memory.md -> 10 Projects/10.11 Alpha/alpha-renamed.memory.md
```

## Step 7: Roll back if needed

:::caution
Rollback moves every file back and restores the pre-migration `capabilities.jdex`. Run it with `--dry-run` first, and only with steward approval.
:::

```bash
atlas jdex migrate --rollback 01MA9E9N8008N55Y8ZBJWT0NNZ --root <tmp>/store --dry-run
```

```text
atlas jdex migrate --rollback — ok
  migration_id: 01MA9E9N8008N55Y8ZBJWT0NNZ
  moves: 2
    {"from": "10 Projects/10.01 Inbox/inbox-item.md", "to": "inbox-item.md"}
    {"from": "10 Projects/10.11 Alpha", "to": "notes"}
```

```bash
atlas jdex migrate --rollback 01MA9E9N8008N55Y8ZBJWT0NNZ --root <tmp>/store --now 2026-12-20T10:00:00Z
```

```text
atlas jdex migrate --rollback — ok
  migration_id: 01MA9E9N8008N55Y8ZBJWT0NNZ
  commit: d7cd2efd9d1fb65b037c5614a936abb366bfd466
  moves: 2
    {"from": "10 Projects/10.01 Inbox/inbox-item.md", "to": "inbox-item.md"}
    {"from": "10 Projects/10.11 Alpha", "to": "notes"}
```

```text
$ atlas jdex compliance --root <tmp>/store --attest --now 2026-12-20T10:00:00Z
atlas jdex compliance — example.org/test-owner/test-store (unmanaged): ok
```

What rollback does depends on whether the migration was published:

- **Not yet published.** Rollback deletes the `atlas-migration/<id>` branch.
- **Published.** Rollback reverses the moves with `reason: migration-rollback` redirects. It copies `capabilities.jdex` from the baseline tag, writes `.atlas/jdex-migration/<id>.rollback.json`, runs compile and commits `atlas jdex migrate: rollback <id>`. It does not push.

If a moved path no longer exists, or the original path is occupied, rollback refuses with `steward resolution required` (exit 3). A migration that was already rolled back refuses with exit 3. A rolled-back migration no longer counts as migration evidence, so it does not trigger `JDEX-REGRESSION`.

## Step 8: Archive and close IDs

Never move content into `.09` by hand. Use `atlas jdex archive`:

```bash
# whole-ID closure: mark 10.12 closed in the registry, no files move
atlas jdex archive --close 10.12 --root <tmp>/store --dry-run

# partial archival: move one path into 10.09 Archive/<year>/
atlas jdex archive "10 Projects/10.11 Alpha/old-notes.memory.md" --year 2026 --root <tmp>/store --dry-run
```

Partial archival runs a transactional `atlas mv` with `reason: archived`. Archived and closed content is left out of recall unless you pass `atlas recall run --include-archived`.

## Command exit codes

| Exit | `jdex migrate` / `jdex archive` meaning |
| --- | --- |
| 0 | ok |
| 1 | plan has blockers or triage items |
| 2 | usage, for example a missing registry, a bad mapping, or `--out` inside the store |
| 3 | refusal, for example `PLAN-DIGEST`, `PLAN-STALE`, a blocked plan or a rollback conflict |
| 4 | verification failure in staging, publication or rollback |
| 5 | dirty tree or writer lock busy |
| 6 | policy or confidentiality refusal |

For recovery from each refusal, see [Moves and JDex](/atlas/troubleshooting/moves-and-jdex/). Full options are in [atlas jdex](/atlas/reference/cli/jdex/).

## Sources

- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/core/fleet_policy.py`
- `scripts/atlas_cli/core/redirects.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `scripts/atlas_cli/commands/mv.py`
- `references/raw-jdex.md`
- `CHANGELOG.md`

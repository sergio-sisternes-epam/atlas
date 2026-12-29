---
title: Migrate a store to JDex
description: Plan, approve, apply, publish and verify a JDex migration — coordinated through origin or local-only — with a sealed plan, a protected baseline tag and a tested rollback path.
---

JDex gives a store a Johnny.Decimal-style address space. Categories
(`10 Projects`) hold numbered IDs (`10.11 Payments API`), with a `.01` inbox
and a `.09` archive in each category. Migration is a reviewed transaction:

1. you plan it as a dry run, which writes a private, sealed plan;
2. a steward approves the plan;
3. you apply it, either **coordinated** through `origin` or **local-only**;
4. a coordinated migration is published from the local `atlas` branch;
5. you verify the published result.

Every step leaves a receipt, every move leaves a redirect, and a baseline tag
makes rollback possible. For the model, read [JDex](/atlas/concepts/jdex/) and
[Fleet policy](/atlas/concepts/fleet-policy/). The bundled reference
`$ATLAS_SKILL/references/raw-jdex.md`
([on GitHub](https://github.com/sergio-sisternes-epam/atlas/blob/main/references/raw-jdex.md))
stays authoritative for these rules.

The outputs below were captured from a scratch copy of the store
`github.com/example-org/example-atlas`, whose `origin` was a local bare
repository and whose host deployment pinned the JDex checker. Scratch paths
are shown as the `mktemp -d` directory. The examples use the `atlas`
shorthand from [Install](/atlas/getting-started/install/#a-shorter-command).

## Before you start

- **Contract support.** Every reader and writer of the store must understand
  capabilities. `--apply` sets the
  [capability stamp](/atlas/reference/contract/#atlas_release-stamps) `0.14.0`
  (a contract stamp, not an Atlas release) in `atlas_release` and writes
  `capabilities.jdex`, which a reader without capability support rejects. See
  [Upgrade a store](/atlas/guides/upgrade-a-store/).
- **Host deployment.** The host `deployment.json` must pin the official JDex
  checker under `jdex_checker` (`path`, `version` `0.1.1`, `sha256`); planning
  fails with `JD018` without it. A coordinated apply also needs
  `migration_holder`, the authenticated operator. If the baseline revision
  contains Git LFS pointers, `lfs_backups` must map the store ID to that exact
  baseline commit, in both modes. See
  [Host deployment and trust](/atlas/reference/deployment/).
- **Git.** The store is a Git repository with a clean working tree and the
  local branch `atlas` checked out. A coordinated migration also needs an
  `origin` remote whose `atlas` branch is at the same commit as your local
  `atlas`. Server-side ref protection, lock enforcement, backup and admission
  remain mandatory; Atlas does not replace them.
- **Steward.** The approver is a steward slug matching
  `^[a-z0-9][a-z0-9-]*$`, for example `docs-steward`.
- **Fleet policy.** If a fleet policy binds the store, a coordinated apply
  and publication need the live policy. A store on the
  `confidential_local_only` boundary must use the
  [local-only procedure](#local-only-migration).
- **Paths.** Plans (`--out`) and staging (`--staging`) must be outside the
  store.

Set up the variables once. Every later snippet uses `"$store"`, `"$WORK"`,
`"$MIGRATION_ID"` and `"$PLAN"` from here:

```bash
set -euo pipefail
store="$(atlas resolve github.com/example-org/example-atlas)"
test -n "$store"
WORK="$(mktemp -d)"
```

## Step 1: Assess

Use `jq` to distinguish a store that needs migration from a failed
assessment. Only the two migration findings below are expected here. The
checks after publication must pass without either finding.

```bash
rc=0
assessment="$(atlas jdex compliance --root "$store" --json)" || rc=$?
printf '%s\n' "$assessment"
if (( rc != 0 )); then
  test -n "$assessment" || exit "$rc"
  jq -e --argjson rc "$rc" '
    ($rc == 1 and .findings == ["JDEX-MIGRATION-PENDING"]) or
    ($rc == 2 and .findings == ["JDEX-REQUIRED"])
  ' <<<"$assessment" >/dev/null || exit "$rc"
fi
atlas jdex check --root "$store"
```

Excerpt from the unmanaged example:

```text
  "management_classification": "unmanaged",
  "findings": [],
  "ok": true
atlas jdex check — ok
```

The store's `management_classification` comes from the fleet policy:
`unknown` when it cannot be established, and `unmanaged` when no
policy covers the store. With a policy
bound, a managed store that has not migrated reports
`JDEX-MIGRATION-PENDING` (exit 1) before enforcement and `JDEX-REQUIRED`
(exit 2) after it. While JDex is disabled, neither command runs the checker,
so `ok` here says nothing about the checker pin; the dry run in Step 3 does
need it. For fleet-wide assessment, see
[Compliance reporting](/atlas/concepts/fleet-policy/#compliance-reporting).

## Step 2: Draft the registry and the mapping

The registry is a `type: document` page with a fenced YAML index. Its default
location in the store is `00 System/00.00 JDex/jdex.md`. Draft it outside the
store first (the "JDex first" rule): `--dry-run` reads it from `--jdex`. Save
this as `"$WORK/jdex.md"`:

````markdown
---
type: document
title: JDex
created: 2026-12-01
---

# JDex

Registry for the Example Atlas team store: project work under 10, operational runbooks under 20.

## Index

```yaml
jdex: 1
store: github.com/example-org/example-atlas
inbox_stale_days: 7
systems:
  - name: Team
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
            name: Payments API
          - id: "10.12"
            name: Mobile app
      - ac: "20"
        name: Operations
        zeros: [".01"]
        ids:
          - id: "20.11"
            name: On-call
```
````

The mapping is JSON Lines, one row per tracked source. This store has a
`payments/` folder, two loose pages and an unsorted meeting note:

```bash
cat > "$WORK/mapping.jsonl" <<'JSONL'
{"src": "payments", "id": "10.11", "legacy": true}
{"src": "mobile-launch.md", "id": "10.12"}
{"src": "oncall.md", "id": "20.11", "to": "20 Operations/20.11 On-call/escalation.md"}
{"src": "meeting-scratch.md", "inbox": "10", "reason": "owner files it after review"}
JSONL
```

Every row needs `src` and exactly one placement: `id`, `inbox` or `triage`.

| Row | Result |
| --- | --- |
| `{"src": F, "id": "10.12"}` | Moves file `F` into the ID folder, keeping its basename. An unregistered ID is `PLAN-UNVERIFIED-DEPENDENCY`; a closed ID or `.06`–`.09` is `PLAN-RESERVED-ADDRESS`. If the ID exists in more than one system, write `S01.10.12`. |
| `{"src": D, "id": "10.11", "legacy": true}` | Maps folder `D` onto the ID folder itself and marks the ID `legacy` in the registry, so its internal structure is kept. Without `legacy`, a folder lands *inside* the ID folder under its own name, which only passes placement if that name is a dated level. |
| `{"src": F, "id": "20.11", "to": PATH}` | `to` overrides the destination path. It is valid only together with a valid `id`; keep `PATH` inside that ID's folder. `to` on its own is not a placement. |
| `{"src": F, "inbox": "10", "sys": "S01", "reason": TEXT}` | Moves a *file* into the category's `.01 Inbox`. `sys` and `reason` are optional. A folder becomes a triage item instead, and a source with inbound cross-store references is the blocker `JDEX-LINK-UNRESOLVED`. The move records a redirect like any other. |
| `{"src": X, "triage": TEXT}` | Leaves `X` in place and lists it for a steward decision; a string is recorded as the reason. Any triage item blocks apply. |

While JDex is disabled, every tracked file that no row covers and that is not
already validly placed becomes a triage item with the reason
`no placement supplied; assign an ID or category`. Reserved paths such as
`CONTRACT.json`, `index.md`, `log.md` and `templates/` are never moved.

## Step 3: Plan with a dry run

```bash
plan_migration() {
  local summary
  unset MIGRATION_ID PLAN
  plan_rc=0
  summary="$(atlas jdex migrate --dry-run "$@" --root "$store" \
    --jdex "$WORK/jdex.md" --mapping "$WORK/mapping.jsonl" --out "$WORK/plans")" || plan_rc=$?
  printf '%s\n' "$summary"
  case "$plan_rc" in
    0) ;;
    1)
      [[ "$summary" == *"plan_path: $WORK/plans/"* ]] || return "$plan_rc"
      echo 'Blocked: fix the mapping or registry and repeat the dry run.' >&2 ;;
    *) return "$plan_rc" ;;
  esac
}
plan_migration
```

```text
atlas jdex migrate --dry-run — ok
  migration_id: 01MAR2MSN3YSBAKSRVNQGB28EZ
  plan_path: /tmp/tmp.q3XcVb8DnR/plans/01MAR2MSN3YSBAKSRVNQGB28EZ.plan.json
  store_key: github.com/example-org/example-atlas
  moves: 4
    {"from": "payments", "to": "10 Projects/10.11 Payments API", "kind": "folder", "raw": false, "blob_oid": "f745e34abefbbb6f2fbbbde3becc76e83403886b"}
    {"from": "mobile-launch.md", "to": "10 Projects/10.12 Mobile app/mobile-launch.md", "kind": "file", "raw": false, "blob_oid": "85d5c4c225418e506bbe3e22cee47ed8b9c6b0a7"}
    {"from": "oncall.md", "to": "20 Operations/20.11 On-call/escalation.md", "kind": "file", "raw": false, "blob_oid": "e7e0fb766318f142dd685878fc434ad45f17c7c5"}
    {"from": "meeting-scratch.md", "to": "10 Projects/10.01 Inbox/meeting-scratch.md", "kind": "file", "raw": false, "blob_oid": "05b5ca87104a1f6347a211e8b5e29edfc289e4c2"}
  inbox: 1
    {"src": "meeting-scratch.md", "to": "10.01", "reason": "owner files it after review"}
```

Every completed dry run mints a new migration ID and writes a new plan, even
when the plan is blocked. Only carry a successful dry run's ID forward:

```bash
if (( plan_rc == 0 )); then
  MIGRATION_ID="01MAR2MSN3YSBAKSRVNQGB28EZ"   # the migration_id printed above
  PLAN="$WORK/plans/$MIGRATION_ID.plan.json"
fi
```

The plan file is created with mode `0600`. It contains the full registry
text, every moved path and the base revision, so treat it as being as
confidential as the store. Without `--out`, the dry run writes it to a new
private temporary directory and prints that location as `plan_path`; delete
plans you no longer need. Excerpt of the plan (the registry text is omitted):

```json
{
  "plan_version": 1,
  "migration_id": "01MAR2MSN3YSBAKSRVNQGB28EZ",
  "store_key": "github.com/example-org/example-atlas",
  "base_revision": "861486cef944ba5a16a8150d1983ee8a6595b3e2",
  "tool_version": "atlas 0.15.0 / jdex 0.1.1",
  "confidentiality_boundary": "standard",
  "legacy_units": [{"src": "payments", "id": "10.11", "legacy": true}],
  "triage": [],
  "link_impact": {"outbound": 7, "inbound": []},
  "blockers": [],
  "expected_redirects": 4,
  "registry_path": "00 System/00.00 JDex/jdex.md",
  "local_only": false,
  "digest": "sha256:26c8381f5653de28f6d9275ab4aa5b085f5dcdcb124b72b5ec60e70c7027be5c"
}
```

`expected_redirects` counts every move, including the inbox move. A dry run
with blockers or triage items exits `1`; fix the mapping or the registry and
plan again:

| Blocker | Cause |
| --- | --- |
| `PLAN-COLLISION` | Two sources map to one destination, a destination already exists, or one move sits inside another moved folder. |
| `PLAN-RESERVED-ADDRESS` | A source is a reserved Atlas path, the target ID is closed or reserved, or a destination is a `.09` archive. |
| `PLAN-UNVERIFIED-DEPENDENCY` | The source is untracked, the category or ID is not in the registry, or the ID is registered in more than one system. |
| `JDEX-LINK-UNRESOLVED` | A source with inbound cross-store references is mapped into a `.01` inbox, or a mounted consumer could not be scanned completely. |

## Step 4: Approve

The steward reviews `"$PLAN"`: the moves, inbox and triage lists, the link
impact and the blockers. The plan is sealed by its `digest`; if anyone edits
it, `--apply` refuses with `PLAN-DIGEST`. To change anything, change the
registry or mapping and plan again, then carry the new `MIGRATION_ID`.

## Step 5: Apply (coordinated)

:::danger[Coordinated apply writes to origin]
Without `--local-only`, `--apply` contacts `origin` before it stages anything:

- it refuses unless the remote `atlas` branch is still at the plan's
  `base_revision`;
- it acquires the remote migration lock `refs/atlas-lock/migration` for
  **24 hours**, recording the `migration_holder`, the migration ID and the plan
  digest;
- it creates the protected baseline tag `atlas-migration/pre-jdex-<ULID>`
  locally and pushes it to `origin`.

The tool does not stop other pushes to `atlas`; server-side lock enforcement
must. If the remote `atlas` moves before publication, publication stops and a
steward must reconcile. Publish within the 24-hour lock window. The baseline
tag stays on `origin` after publication and after rollback.
:::

```bash
atlas jdex migrate --apply "$PLAN" --root "$store" --approved-by docs-steward
```

```text
atlas jdex migrate --apply — ok
  migration_id: 01MAR2MSN3YSBAKSRVNQGB28EZ
  branch: atlas-migration/01MAR2MSN3YSBAKSRVNQGB28EZ
  commit: bcedd107cc7d0ba6b4607bfa02e023b20a525544
  baseline_tag: atlas-migration/pre-jdex-01MAR2MSN3YSBAKSRVNQGB28EZ
  receipt: .atlas/jdex-migration/01MAR2MSN3YSBAKSRVNQGB28EZ.json
  compliance_state: migrated
```

At this point `origin` holds the lock and the baseline tag; its `atlas`
branch has not moved:

```text
$ git -C "$store" ls-remote origin
e12576d4294e6c425584a0a948333e651e7d70c1	refs/atlas-lock/migration
861486cef944ba5a16a8150d1983ee8a6595b3e2	refs/heads/atlas
861486cef944ba5a16a8150d1983ee8a6595b3e2	refs/tags/atlas-migration/pre-jdex-01MAR2MSN3YSBAKSRVNQGB28EZ
```

Apply checks the approver, the plan digest, the plan's `store_key` and
`base_revision` (`PLAN-STALE`), a clean tree, the writer lock, and that the
plan has no blockers or triage items. It then builds the migration in a
private staging worktree outside the store:

- moves the files and keeps raw blob IDs identical;
- writes the registry, ID index pages and `.atlas/redirects.yaml`, and
  rewrites links;
- sets `capabilities.jdex` and the capability stamp in `atlas_release`;
- writes the receipt `.atlas/jdex-migration/<ULID>.json`;
- runs the rule checks, re-checks consumer references and requires
  `atlas compile --migration-check` to exit `0` on the staged result.

Only then does it create **one commit** on `atlas-migration/<ULID>`, with the
message `atlas jdex migrate: <ULID> (approved by docs-steward)`. Your checked
out `atlas` branch does not move. Review the result before you publish:

```text
$ git -C "$store" diff --stat atlas "atlas-migration/$MIGRATION_ID"
 .../jdex-migration/01MAR2MSN3YSBAKSRVNQGB28EZ.json | 48 ++++++++++++++++++++++
 .atlas/redirects.yaml                              | 23 +++++++++++
 00 System/00.00 JDex/index.md                      |  3 ++
 00 System/00.00 JDex/jdex.md                       | 40 ++++++++++++++++++
 10 Projects/10.01 Inbox/index.md                   |  3 ++
 .../10.01 Inbox/meeting-scratch.md                 |  0
 .../10.11 Payments API}/index.md                   |  0
 .../10.11 Payments API}/retry-policy.md            |  2 +-
 10 Projects/10.12 Mobile app/index.md              |  1 +
 .../10.12 Mobile app/mobile-launch.md              |  2 +-
 .../20.11 On-call/escalation.md                    |  0
 20 Operations/20.11 On-call/index.md               |  1 +
 CONTRACT.json                                      | 11 ++++-
 index.md                                           |  6 +--
 14 files changed, 134 insertions(+), 6 deletions(-)
```

Do not run `jdex verify` yet. The receipt exists only on the migration
branch, so verify on the store exits `2` with
`receipt .atlas/jdex-migration/01MAR2MSN3YSBAKSRVNQGB28EZ.json not found`.

**If apply is interrupted** (lost connection, crash), rerun exactly the same
command with the same approved plan. Apply resumes its own lock and staging;
if the branch already holds this plan's commit, it verifies and returns that
same commit. Never re-plan to get past an interrupted coordinated apply: a new
plan has a new ID and cannot take the lock this one still holds. If apply
reports `publication pending; retry --publish to verify it`, go to
[Step 6](#step-6-publish). Other states are covered by the
[migration recovery decision tree](/atlas/troubleshooting/moves-and-jdex/#migration-recovery-decision-tree).

## Step 6: Publish

:::caution
`--publish` pushes the store's `atlas` branch to `origin`. Confirm that the
receiving branch rules and CI expect a JDex layout first.
:::

Publication runs from the local `atlas` branch:

```bash
test "$(git -C "$store" branch --show-current)" = atlas
atlas jdex migrate --publish "$MIGRATION_ID" --root "$store"
```

```text
atlas jdex migrate --publish — ok
  migration_id: 01MAR2MSN3YSBAKSRVNQGB28EZ
  commit: 9c93bcedb0bfda4405ec157bcb6cf59dc045a1d0
  compliance_state: validated
```

Publication requires a clean tree, the local `atlas` branch, a migration
commit that fast-forwards it, an `origin` remote, the protected baseline tag
on both sides, `origin`'s `atlas` still at the baseline, and this migration's
unexpired lock. It then:

1. checks out the migration in a private worktree under the system temporary
   directory (its parent directory must be mode `0700`, not a symlink and owned by you);
2. writes `published_revision` into the receipt, re-verifies the migration
   and commits `atlas jdex migrate: publish <ULID>`;
3. records the pending-publication ref `refs/atlas-client-publication/<ULID>`,
   fast-forwards the local `atlas` and pushes it to `origin`;
4. fetches `origin` and confirms its `atlas` tip is the publication commit,
   then re-validates consumer references;
5. releases the remote lock and deletes the pending ref.

Success always means the commit is pushed and the state is `validated`.

**If publication fails after the push may have happened**, the message ends
with `; publication unverified, retry --publish`. Retry `--publish` with the
same `MIGRATION_ID`; it detects a publication that already landed and
finishes it. Do not re-apply, roll back, rewind `atlas` or delete the lock.
See the
[migration recovery decision tree](/atlas/troubleshooting/moves-and-jdex/#migration-recovery-decision-tree).

Publication is refused with exit `6` when the fleet policy is unknown
(`fleet policy unavailable: …`), when it came from the cache
(`fleet policy unavailable: publication requires the current authoritative policy`),
for `confidential_local_only` stores, and for any `--local-only` migration.

## Step 7: Verify the published store

```bash
atlas jdex verify "$MIGRATION_ID" --root "$store"
atlas jdex check --root "$store"
atlas jdex compliance --root "$store"
```

```text
atlas jdex verify — 01MAR2MSN3YSBAKSRVNQGB28EZ: ok
atlas jdex check — ok
atlas jdex compliance — github.com/example-org/example-atlas (unmanaged): ok
```

`jdex verify` looks up `.atlas/jdex-migration/<ULID>.json` in the working tree
(by ID or receipt basename) and checks:

- the receipt is bound to this store and `capabilities.jdex` names it;
- the baseline tag points at `base_revision`;
- `published_revision` is the migration commit, a direct child of
  `base_revision`, and an ancestor of `HEAD`;
- the receipt committed in the migration commit equals the current one apart
  from `published_revision`, and the publication commit extends it;
- every former address redirects to a live artefact;
- raw blobs present at the baseline are still present;
- mounted consumers resolve, and `atlas compile --migration-check` exits `0`.

It exits `0` when valid, `4` when it finds problems, and `2` when the ID or
receipt is wrong or missing. With JDex enabled, `jdex check` runs the pinned
checker against the registry and the tracked tree.

After publication the redirect file holds one entry per move, including the
inbox move. Excerpt of `.atlas/redirects.yaml`:

```yaml
# Atlas redirects (append-only). Managed by atlas mv / atlas jdex migrate.
version: 1
entries:
- from: payments
  to: 10 Projects/10.11 Payments API
  moved_at: '2026-12-26'
  reason: jdex-migration
  migration_id: 01MAR2MSN3YSBAKSRVNQGB28EZ
- from: meeting-scratch.md
  to: 10 Projects/10.01 Inbox/meeting-scratch.md
  moved_at: '2026-12-26'
  reason: jdex-migration
  migration_id: 01MAR2MSN3YSBAKSRVNQGB28EZ
```

Excerpt of `CONTRACT.json`. `atlas_release` now carries the capability stamp
`0.14.0`, a contract stamp rather than an Atlas release:

```json
{
  "atlas_release": "0.14.0",
  "capabilities": {
    "jdex": {
      "enabled": true,
      "profile": "0.1.1",
      "registry": "00 System/00.00 JDex/jdex.md",
      "redirects": ".atlas/redirects.yaml",
      "migrated_at": "2026-12-26",
      "migration_receipt": ".atlas/jdex-migration/01MAR2MSN3YSBAKSRVNQGB28EZ.json"
    }
  }
}
```

Clean up the plan directory when the migration is complete:
`rm -r "$WORK"`.

## Local-only migration

Use `--local-only` for a store on the `confidential_local_only` boundary
(required) or when a steward decides the migration must not contact
`origin`. Follow Steps 1–4, replacing the call to `plan_migration` in Step 3
with this call to the same function:

```bash
plan_migration --local-only
```

Set `MIGRATION_ID` and `PLAN` from that successful dry run as in Step 3,
then apply the approved plan with the flag again:

```bash
atlas jdex migrate --apply "$PLAN" --local-only --root "$store" --approved-by docs-steward
```

- The plan records `"local_only": true`, and its inbound link impact is
  aggregated to a count. Applying it without `--local-only` is refused with
  `this plan requires --local-only` (exit `6`).
- Apply never contacts `origin`: no remote lock and no pushed tag. It still
  creates the local baseline tag and the `atlas-migration/<ULID>` branch, runs
  the same staged checks, and checks `lfs_backups` coverage for Git LFS stores.
- `--publish` refuses a local-only migration
  (`--publish is refused under --local-only; publish through the store's normal workflow`
  or `confidential_local_only stores are never published by the tool`,
  exit `6`). Merge the migration branch through the store's own reviewed
  workflow instead.
- `jdex verify` requires a `published_revision` written by `--publish`, so it
  reports `published_revision is missing or invalid` for a local-only
  migration merged by hand. Use `atlas jdex check` and
  `atlas compile --migration-check` as the gate.
- Rollback of a local-only migration also needs `--local-only`.

## Work in the migrated store

After the migration, move content with `atlas mv` so that links and
redirects stay correct. Filing the inbox note into its permanent ID:

```text
$ atlas mv "10 Projects/10.01 Inbox/meeting-scratch.md" "10 Projects/10.12 Mobile app/planning-notes.md" --root "$store" --dry-run
atlas mv — plan: 1 file(s), 1 link rewrite(s)
  10 Projects/10.01 Inbox/meeting-scratch.md -> 10 Projects/10.12 Mobile app/planning-notes.md
```

Never move content into `.09` by hand. Use `atlas jdex archive`:

```text
$ atlas jdex archive "10 Projects/10.12 Mobile app/mobile-launch.md" --year 2026 --root "$store" --dry-run
atlas mv — plan: 1 file(s), 4 link rewrite(s)
  10 Projects/10.12 Mobile app/mobile-launch.md -> 10 Projects/10.09 Archive/2026/10.12 mobile-launch.md

$ atlas jdex archive --close 10.12 --root "$store" --dry-run --json
{
  "ok": true,
  "scope": "whole_id_closure",
  "id": "10.12",
  "closed": "2026-12-26",
  "path_churn": 0,
  "dry_run": true,
  "commit": null
}
```

Partial archival moves exactly the path you name, through `atlas mv` with
reason `archived`, so its output uses the `atlas mv` format and exit codes. It
does not pick aged memories or their evidence for you: select each item,
archive exclusive raw envelopes explicitly, and keep gist coverage valid so the
compile gate passes. Archived and closed content is left out of recall unless
you pass `atlas recall run --include-archived`.

## Roll back a migration

Rollback is an alternative to keeping the migration, not a step in the normal
procedure. Run it only with steward approval, from the local `atlas` branch,
and always preview it first. The preview takes the writer lock too.

**Unpublished migration** (applied, not yet published). Rollback discards the
migration: for a coordinated migration it requires `origin`'s `atlas` to still
be at the baseline, releases the remote lock and deletes the
`atlas-migration/<ULID>` branch. The baseline tag is kept.

**Published migration.** Rollback reverses the migration file by file:

```text
$ atlas jdex migrate --rollback "$MIGRATION_ID" --root "$store" --dry-run
atlas jdex migrate --rollback — ok
  migration_id: 01MAR2MSN3YSBAKSRVNQGB28EZ
  moves: 5
    {"from": "10 Projects/10.11 Payments API/index.md", "to": "payments/index.md"}
    {"from": "10 Projects/10.11 Payments API/retry-policy.md", "to": "payments/retry-policy.md"}
    {"from": "10 Projects/10.12 Mobile app/mobile-launch.md", "to": "mobile-launch.md"}
    {"from": "20 Operations/20.11 On-call/escalation.md", "to": "oncall.md"}
    {"from": "10 Projects/10.01 Inbox/meeting-scratch.md", "to": "meeting-scratch.md"}
```

```bash
atlas jdex migrate --rollback "$MIGRATION_ID" --root "$store"
```

A published rollback:

- checks that the receipt is bound to this store, the baseline tag matches
  `base_revision`, and the migration lies on the baseline-to-`HEAD` lineage;
- moves each migrated baseline file back, with its later edits; files added
  after the migration stay where they are, and an ID `index.md` that still
  lists them keeps a generated index;
- marks the original `jdex-migration` redirects `restored_at` and appends
  `migration-rollback` redirects;
- restores `capabilities.jdex` from the baseline tag and writes
  `.atlas/jdex-migration/<ULID>.rollback.json`;
- requires consumer references to resolve and `atlas compile --migration-check`
  to exit `0`, then makes a local commit `atlas jdex migrate: rollback <ULID>`
  and fast-forwards `atlas`. It does not push; publish the rollback through
  the store's normal workflow.

Rollback refuses (exit `3`) when a migrated path is missing or its original
path is occupied, when a path was deleted after the migration
(`steward resolution required`), when the migration is already rolled back,
and when a publication is still unverified
(`publication unverified; retry --publish before rollback`). A validated
rollback stops the migration counting as migration evidence; see
[Regression evidence](/atlas/concepts/fleet-policy/#regression-evidence).

Exit codes for every mode are in
[`atlas jdex`](/atlas/reference/cli/jdex/#exit-codes). For recovery, see
[Moves and JDex](/atlas/troubleshooting/moves-and-jdex/).

## Sources

- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/core/migration_refs.py`
- `scripts/atlas_cli/core/migration_history.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/core/fleet_policy.py`
- `scripts/atlas_cli/core/redirects.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/cli.py`
- `references/raw-jdex.md`

---
title: JDex numbering
description: The JDex contract capability — Johnny.Decimal addresses, the registry, zero slots, inboxes and archives, redirects, the pinned rule checker and the receipt-backed migration lifecycle.
---

A free-layout store lets every team invent its own folders. That is fine for
one store and painful for a fleet: nobody can guess where knowledge lives,
links break when folders are renamed, and archives pile up. The **JDex**
contract capability organises a store with
[Johnny.Decimal](https://johnnydecimal.com/) addresses owned by a registry,
moves content only through transactional, redirect-recording tools, and
migrates existing stores through a reviewed plan → apply → publish → verify
lifecycle with a recorded rollback path.

Johnny.Decimal is an upstream organisation pattern, not copied code. See
[Licence and credits](/atlas/project/licence-and-credits/) for attribution.

JDex is opt-in through `capabilities.jdex` (profile `0.1.1`). Atlas consumes
the JDex v0.1.1 rules R1–R11 through the official checker and never redefines
them. The operational rules on this page derive from the bundled reference
`references/raw-jdex.md`, which stays authoritative: the installed copy is
`$ATLAS_SKILL/references/raw-jdex.md`, and the repository copy is
[on GitHub](https://github.com/sergio-sisternes-epam/atlas/blob/main/references/raw-jdex.md).

## Addresses

| Level | Folder name pattern | Example |
| --- | --- | --- |
| System (optional) | `^[A-Z][0-9]{2}` + name | `S01 Team` |
| Category (area) | `^[0-9]{2}` + name | `10 Projects` |
| ID | `^[0-9]{2}\.[0-9]{2}` + name | `10.11 Payments API` |
| Dated level inside an ID | `YYYY`, `YYYY-MM` or `YYYY-MM-DD`, optionally followed by a space and a description | `20.11 On-call/2027-01 Rota` |

An ID always belongs to its category (`10.11` lives in `10 Projects`). A
subfolder inside an ID folder must be a single dated level; nothing may sit
two or more folder levels below the ID folder. Three exceptions apply:

- `00.00`, the registry's own ID, needs no zero-slot declaration.
- An ID marked `legacy: true` keeps its internal structure. Depth and
  dated-level rules do not apply inside it.
- Inside a `.09 Archive` folder the only allowed subfolder is one `YYYY`
  level.

### Zero slots

The first IDs of every category are reserved *zero slots* with fixed meanings:

| Slot | Meaning |
| --- | --- |
| `.00` | Management |
| `.01` | Inbox |
| `.02` | Tasks |
| `.03` | Templates |
| `.04` | Links |
| `.05` | AI |
| `.09` | Archive |

`.06`–`.08` are never used. A zero folder must be declared in its category's
`zeros` list in the registry, and a zero slot can never be registered as an
ordinary ID.

## The registry

The registry is a Markdown page, by default `00 System/00.00 JDex/jdex.md`,
with a YAML block under `## Index`. It owns systems, addresses, allocation,
status, closure and archive triggers. The root `index.md` still owns semantic
navigation and schema cues; each ID's own `index.md` cues that folder's
schemas and gists. A team store that keeps project work under `10` and
operational runbooks under `20` might use:

````text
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

Each ID has a `status` of `open` or `closed` (a closed ID needs a valid
`closed` date) and may be marked `legacy: true`. Every registered ID must have
a folder, and every ID folder must have a registry entry. Category `00` with
ID `00.00` is mandatory.

`inbox_stale_days` defaults to 7. It is a configurable threshold with no upper
limit, unlike the maximum limits that apply to raw evidence.

## Placement, inboxes and archives

- **Registry first.** Placement consults the registry. Uncertain placement
  goes to the category's `.01` inbox.
- **Inboxes are local, not mesh addresses.** Moving a file into or out of a
  `.01` inbox inside the store, with `atlas mv` or a migration `inbox` row,
  records a redirect like any other move, so old local links keep resolving.
  What is prohibited is *cross-store addressing* into an inbox: any
  `atlas://` reference into an inbox path, inbound or outbound, is the
  critical `LINK-INTO-INBOX`, and `atlas mv` refuses to move a page with
  inbound cross-store references into an inbox.
- **Stale inbox items.** Items older than `inbox_stale_days` raise the
  non-blocking `JDEX-RULE` warning `JD013`. Age comes from the Git committer
  time of the item's last commit, with the file modification time as a
  fallback.
- **Whole-ID closure.** `atlas jdex archive --close AC.ID` marks the ID
  `closed` in the registry with the current UTC date and zero path churn; the
  subtree becomes cold.
- **Partial archival.** `atlas jdex archive PATH` moves exactly the file or
  folder you name, which must sit inside a registered ID, to
  `<category>/<AC>.09 Archive/<YYYY>/<ID> <name>` with reason `archived`. It
  does not select aged memories, find the evidence that only they use, or
  regenerate gists. Choose the items yourself, archive each raw envelope
  explicitly (envelope basenames are kept, not prefixed), and repair gist
  coverage so that the move's compile gate passes. Raw evidence shared with
  pages outside the move stays at its canonical home.
- **Restoration.** `atlas mv --restore` returns an artefact to an address
  recorded as a redirect source, after conflict checks.
- **Legacy units.** Legacy subtrees keep their internal structure and are
  marked `legacy: true`; they are never cosmetically renumbered.

Archival needs JDex to stay enabled. Closed IDs and `.09 Archive/` subtrees
leave the default recall set; pass `--include-archived` to search them.

## Identity and redirects

JDex identity is **path-first**: there is no mandatory UUID registry. To keep
paths trustworthy, every move goes through
[`atlas mv`](/atlas/reference/cli/mv/) or a migration. The move rewrites
supported path references in the store's tracked Markdown pages and appends
to the tracked, store-local `.atlas/redirects.yaml`:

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

Redirect invariants:

- **Append-only.** Once committed, an entry's `from`, `moved_at`, `reason`
  and `migration_id` never change, and the entry is never removed. Compile
  compares the file with every committed revision and reports
  `REDIRECT-MALFORMED` otherwise. Only `to` (flattened by a later move) and
  `restored_at` (set by a restore or a rollback) may change. `reason` is one
  of `renamed`, `archived`, `jdex-migration`, `restored` or
  `migration-rollback`; `jdex-migration` and `migration-rollback` entries
  also require a `migration_id`.
- **One hop where possible.** When a target moves again, `atlas mv` rewrites
  the `to` of active entries that point at or inside the moved path, so they
  resolve in one hop. Compile does not flatten: a longer chain is reported as
  the non-blocking warning `REDIRECT-CHAIN` until the next move.
- **Addresses are reserved.** An active `from` may not be reused by a live
  artefact (`REDIRECT-ADDRESS-REUSE`); `atlas mv --restore` is the only way
  back into it.
- **No cycles, no dangling targets, no escape** from the store root
  (`REDIRECT-CYCLE`, `REDIRECT-DANGLING`, `REDIRECT-ESCAPE`).
- **No widening.** Resolution enforces the destination's visibility,
  eligibility and authorisation.

An entry that has not been committed yet can still be corrected before you
commit. A wrong committed redirect is repaired with another move or with
`atlas mv --restore`; if neither fits, stop and ask a steward rather than
editing the file.

Remote stores resolve historical addresses through the target store's own
redirects, so no simultaneous multi-store update is needed. Cross-store
checks only see what is mounted: compile and `atlas mv` scan the participating
mesh members of the project, skip staging, raw files and workspace aliases,
and withhold restricted referring pages. A scan that cannot complete blocks a
move or a migration with `JDEX-LINK-UNRESOLVED` rather than passing silently.
`atlas compile --migration-check` adds `JDEX-LINK-UNRESOLVED` for any
inbound reference from a mounted consumer that no longer resolves.

## The migration lifecycle

Planning, execution, publication and rollback are separate operations of
[`atlas jdex migrate`](/atlas/reference/cli/jdex/), each needing exactly one
of `--dry-run`, `--apply`, `--publish` or `--rollback`:

```text
 jdex compliance / jdex check         assess (read-only)
          │
 migrate --dry-run                    private plan <ULID>.plan.json (mode 0600)
          │                           outside the store; steward reviews it
          ▼
 migrate --apply PLAN --approved-by   coordinated: contacts origin, takes the
          │                           remote migration lock, pushes the
          │                           baseline tag; stages and checks the
          │                           migration on branch atlas-migration/<ULID>
          ▼
 migrate --publish <ULID>             from the local atlas branch: fast-forward,
          │                           push to origin, validate, release the lock
          ▼
 jdex verify <ULID>                   receipt, lineage, redirects, raw bytes,
          │                           compile, on the published store
          │
 migrate --rollback <ULID>            unpublished: discard the branch;
                                      published: inverse moves in a local commit
```

`--local-only` replaces the coordinated steps: it never contacts origin, and
`--publish` refuses it. The [migration guide](/atlas/guides/jdex-migration/)
walks through both procedures.

Safety properties enforced by the code:

- **Plans are sealed.** `--apply` refuses a modified plan (`PLAN-DIGEST`), a
  plan for another store or another base revision (`PLAN-STALE`), and any
  plan that still has blockers or triage items. Blockers are
  `PLAN-COLLISION`, `PLAN-RESERVED-ADDRESS`, `PLAN-UNVERIFIED-DEPENDENCY` and
  `JDEX-LINK-UNRESOLVED`.
- **A named steward approves.** `--approved-by` must match
  `^[a-z0-9][a-z0-9-]*$`; the commit message records it.
- **Coordinated apply writes to origin.** It refuses unless the remote
  `atlas` branch is still at the plan's base revision, takes the 24-hour
  remote lock `refs/atlas-lock/migration` and pushes the protected baseline
  tag `atlas-migration/pre-jdex-<ULID>`. The host deployment must name the
  authenticated `migration_holder`.
- **Clean tree and a writer lock** are required.
- **Staged compile must exit 0.** Apply, publish, rollback, archive and
  `atlas mv` all require `atlas compile --migration-check` to exit `0` on the
  staged result. Pre-existing actionable warnings block them too.
- **Plans never archive** and never map into `.09`; folders never go to a
  `.01` inbox.
- **Publishing needs the live policy.** `--publish` refuses when the fleet
  policy is unknown or only cached, and stores on the
  `confidential_local_only` boundary are never published by the tool.
- **Rollback is a migration too.** It writes `<ULID>.rollback.json` and
  redirect entries with reason `migration-rollback`. A validated rollback
  stops the migration counting as migration evidence for
  [`JDEX-REGRESSION`](/atlas/concepts/fleet-policy/#regression-evidence).

Exit codes differ by mode; see the
[per-mode matrix](/atlas/reference/cli/jdex/#exit-codes). When a step fails
part-way, follow the
[migration recovery decision tree](/atlas/troubleshooting/moves-and-jdex/#migration-recovery-decision-tree).

## Rule checks and diagnostics

`atlas jdex check` runs the JDex rules (check-index, check-tree in live mode
and inbox age) through the **official JDex 0.1.1 checker** pinned by the host
deployment under `jdex_checker` (`path`, `version` `0.1.1` and `sha256`).
There is no discovery and no built-in fallback. `ATLAS_JDEX_CHECKER` is a
match-only guard: if it is set and differs from the pin, the command fails
closed; it can never select another executable. See
[Host deployment and trust](/atlas/reference/deployment/) for the file
locations and trust requirements.

The checker reads the Git-tracked file listing, including staged additions,
not the raw working tree. A missing, mismatched or failing checker is the
critical `JDEX-RULE` finding with code `JD018`, for example
`JD018: JDex v0.1.1 checker unavailable: no pinned jdex_checker in deployment configuration`.
That blocks `jdex check` and `jdex compliance` for a JDex-enabled store, and
every `jdex migrate --dry-run`. A store with JDex disabled needs no checker for
`check` or `compliance`: `check` reports `ok` with `"enabled": false`.

| Code | Severity | Meaning |
| --- | --- | --- |
| `JDEX-RULE` | critical, or warning for `JD013` | A JDex rule violation; `jd_code` names the rule. `JD018` means the checker or registry could not be used. |
| `JDEX-MIGRATION-PENDING` | warning (non-blocking) | A managed store has not migrated yet; the enforcement instant is shown. |
| `JDEX-REQUIRED` | critical | A managed store lacks JDex after enforcement, or was provisioned on or after the new-store date. |
| `JDEX-REGRESSION` | critical | JDex is disabled despite migration evidence. |
| `JDEX-POLICY-UNKNOWN` | compile: warning (non-blocking), critical with `--fleet-compliance`; `jdex compliance`: always critical | Managed status cannot be established. |
| `JDEX-LINK-UNRESOLVED` | critical (`--migration-check` only) | A cross-store reference does not resolve after moves, or the consumer scan was incomplete. |
| `LINK-INTO-INBOX` | critical | An `atlas://` reference targets a `.01 Inbox` path. |

`jdex check` exits `1` for warning-only results such as `JD013`, while
`jdex compliance` counts only critical rule findings, so the same store can
show a `JD013` warning in `check` and `ok` in `compliance`.

Whether a store *must* use JDex is decided by fleet policy, not by the
contract: a contract parser never fails a store because JDex is absent. See
[Fleet policy](/atlas/concepts/fleet-policy/).

## Related pages

- [Migrate to JDex](/atlas/guides/jdex-migration/): the walkthrough with real output.
- [`atlas jdex`](/atlas/reference/cli/jdex/) and [`atlas mv`](/atlas/reference/cli/mv/)
- [Moves and JDex runbook](/atlas/troubleshooting/moves-and-jdex/)
- [Host deployment and trust](/atlas/reference/deployment/)

## Sources

`scripts/atlas_cli/core/jdex.py`, `scripts/atlas_cli/commands/jdex_cmd.py`,
`scripts/atlas_cli/commands/mv.py`, `scripts/atlas_cli/core/redirects.py`,
`scripts/atlas_cli/core/xref.py`, `scripts/atlas_cli/core/migration_refs.py`,
`scripts/atlas_cli/core/compile_v015.py`, `scripts/atlas_cli/core/fleet_policy.py`,
`scripts/atlas_cli/core/capabilities.py`, `scripts/atlas_cli/core/deployment.py`,
the locked store contract under `references/contracts/` (`jdex_overlay`, `redirects`,
`diagnostics`), `references/raw-jdex.md`

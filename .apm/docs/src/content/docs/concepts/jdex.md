---
title: JDex numbering
description: The v0.15.0 JDex capability — Johnny.Decimal addresses, the registry, zero slots, inboxes and archives, redirects, identity invariants and the receipt-backed migration lifecycle.
---

A free-layout store lets every team invent its own folders. That is fine for
one store and painful for a fleet: nobody can guess where knowledge lives,
links break when folders are renamed, and archives pile up. The **JDex**
capability (v0.15.0, draft) organises a store with
[Johnny.Decimal](https://johnnydecimal.com/) addresses owned by a registry,
moves content only through transactional, redirect-recording tools, and
migrates existing stores through a plan → apply → verify → publish lifecycle
that can always be rolled back.

Johnny.Decimal is an upstream organisation pattern, not copied code. See
[Licence and credits](/atlas/project/licence-and-credits/) for attribution.

JDex is opt-in through `capabilities.jdex` (profile `0.1.1`). Atlas consumes
the JDex v0.1.1 rules R1–R11; it never redefines them.

## Addresses

| Level | Folder name pattern | Example |
| --- | --- | --- |
| System (optional) | `^[A-Z][0-9]{2}` + name | `S01 Store` |
| Category (area) | `^[0-9]{2}` + name | `10 Projects` |
| ID | `^[0-9]{2}\.[0-9]{2}` + name | `10.11 Alpha` |
| Dated level inside an ID | `YYYY`, `YYYY-MM` or `YYYY-MM-DD` | `10.11 Alpha/2026-12` |

An ID always belongs to its category (`10.11` lives in `10 Projects`,
`JD004`). A subfolder inside an ID folder must be a dated level, and nothing
may sit two or more folder levels below the ID folder (`JD008`).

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

`.06`–`.08` are never used (`JD006`). A zero folder must be declared in the
registry (`JD009E`), and a zero slot can never be registered as an ordinary ID.

## The registry

The registry is a markdown page — by default `00 System/00.00 JDex/jdex.md` —
with a YAML block under `## Index`. It owns systems, addresses, allocation,
status, closure and archive triggers. The root `index.md` still owns semantic
navigation and schema cues; each ID's own `index.md` cues that folder's
schemas and gists.

````text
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

Each ID has a `status` of `open` or `closed` (a closed ID needs a valid
`closed` date), may be marked `legacy: true`, and must have a folder
(`JD009A`); every ID folder must have a registry entry (`JD009B`). Category
`00` with ID `00.00` is mandatory (`JD016`).

## Placement, inboxes and archives

- **Registry first.** Placement consults the registry. Uncertain placement
  goes to the category's `.01` inbox.
- **Inboxes are private.** A `.01 Inbox` path is never a publishable mesh
  address: any `atlas://` link into an inbox, inbound or outbound, is the
  critical `LINK-INTO-INBOX`, and `atlas mv` refuses to move something with
  inbound cross-store references into an inbox. Inbox items older than
  `inbox_stale_days` (default 7) raise the non-blocking `JD013`.
- **Whole-ID closure.** `atlas jdex archive --close <AC.ID>` marks the ID
  `closed` in the registry with zero path churn; the subtree becomes cold.
- **Partial archival.** `atlas jdex archive <path>` moves aged memories (and
  raw evidence used only by them) into `XX.09 Archive/YYYY/`, prefixed with
  the originating ID, with redirects. Shared raw evidence stays at its
  canonical home while any active consumer remains.
- **Restoration.** `atlas mv --restore` returns an artefact to an address
  recorded as a redirect source, after conflict checks.
- **Legacy units.** Legacy subtrees keep their internal structure and are
  marked `legacy: true`; they are never cosmetically renumbered.

Closed IDs and `XX.09 Archive/` subtrees leave the default recall set; pass
`--include-archived` to search them.

## Identity and redirects

JDex identity is **path-first**: there is no mandatory UUID registry in
v0.15.0. To keep paths trustworthy, every move goes through
[`atlas mv`](/atlas/reference/cli/mv/) (or a migration), which rewrites
frontmatter path scalars and inline and reference-style links, and appends to
the tracked, store-local `.atlas/redirects.yaml`:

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

Redirect invariants:

- **Append-only.** `from`, `moved_at` and `reason` (`renamed`, `archived`,
  `jdex-migration`, `restored`, `migration-rollback`) are immutable.
- **One hop.** When a target moves again, earlier entries' `to` is flattened
  in the same transaction so every `from` resolves in one hop.
- **Addresses are reserved forever.** A `from` may never be reused by a
  different artefact.
- **No cycles, no dangling targets, no escape** from the store root.
- **No widening.** Resolution enforces the destination's visibility,
  eligibility and authorisation.

Remote stores resolve historical addresses through the target store's own
redirects; no simultaneous multi-store update is needed. After moves,
`atlas compile --migration-check` verifies cross-store references in both
directions and reports `JDEX-LINK-UNRESOLVED` for any that no longer resolve.

## The migration lifecycle

Planning, execution, publication and rollback are separate operations of
[`atlas jdex migrate`](/atlas/reference/cli/jdex/), each needing exactly one
of `--dry-run`, `--apply`, `--publish` or `--rollback`:

```text
 jdex compliance / jdex check        assess (read-only)
          │
 migrate --dry-run --jdex <draft> --mapping <jsonl> --out <dir>
          │   writes <ULID>.plan.json outside the store (digest, moves,
          │   inbox, triage, link_impact, blockers, expected_redirects)
          ▼
 migrate --apply <plan> --approved-by <steward> --staging <dir>
          │   branch atlas-migration/<ULID>, tag atlas-migration/pre-jdex-<ULID>,
          │   one commit with moves, redirects, registry, capabilities.jdex,
          │   atlas_release 0.14.0 and receipt .atlas/jdex-migration/<ULID>.json
          ▼
 jdex verify <ULID>                  redirects, raw bytes, compile
          │
 migrate --publish <ULID>            fast-forward + push (unless --local-only)
          │
 migrate --rollback <ULID>           inverse moves, reason migration-rollback,
                                     <ULID>.rollback.json
```

Safety properties enforced by the code:

- **Plans are sealed.** `--apply` refuses a modified plan (`PLAN-DIGEST`), a
  plan for another store or another base revision (`PLAN-STALE`), and any
  plan that still has blockers or triage items. Blockers are
  `PLAN-COLLISION`, `PLAN-RESERVED-ADDRESS`, `PLAN-UNVERIFIED-DEPENDENCY` and
  `JDEX-LINK-UNRESOLVED`.
- **A named steward approves.** `--approved-by` must match
  `^[a-z0-9][a-z0-9-]*$`; the commit message records it.
- **Clean tree and a writer lock** are required (exit `5` otherwise).
- **Plans never archive** and never map into `.09`; folders never go to a
  `.01` inbox.
- **Publishing needs the live policy.** `--publish` refuses when the fleet
  policy is unknown or only cached, and stores on the
  `confidential_local_only` boundary are never published by the tool.
- **Rollback is a migration too.** It writes `<ULID>.rollback.json` and
  redirect entries with reason `migration-rollback`; rolled-back migrations
  no longer count as migration evidence.

`jdex migrate` exit codes: `0` ok, `1` the dry-run plan has blockers or
triage, `2` usage, `3` refusal, `4` verification failure, `5` dirty tree or
busy lock, `6` policy or confidentiality refusal.

## Rule checks and diagnostics

`atlas jdex check` runs the JDex rules (check-index, check-tree in live mode
and inbox age). Atlas runs the JDex v0.1.1 checker when one is available
(`ATLAS_JDEX_CHECKER` or an installed `jdex` skill) and maps its `JD` codes to
`JDEX-RULE` findings; otherwise it runs a built-in subset covering the checks
Atlas depends on and reports `checker: builtin`.

| Code | Severity | Meaning |
| --- | --- | --- |
| `JDEX-RULE` | critical, or warning for `JD013` | A JDex rule violation; `jd_code` names the rule. |
| `JDEX-MIGRATION-PENDING` | warning (non-blocking) | A managed store has not migrated yet; enforcement date shown. |
| `JDEX-REQUIRED` | critical | A managed store lacks JDex after enforcement, or was provisioned on or after the new-store date. |
| `JDEX-REGRESSION` | critical | JDex is disabled despite migration evidence. |
| `JDEX-POLICY-UNKNOWN` | warning (non-blocking); critical with `--fleet-compliance` | Managed status cannot be established. |
| `JDEX-LINK-UNRESOLVED` | critical (`--migration-check` only) | A cross-store reference does not resolve after moves. |
| `LINK-INTO-INBOX` | critical | An `atlas://` reference targets a `.01 Inbox` path. |

Whether a store *must* use JDex is decided by fleet policy, not by the
contract: a contract parser never fails a store because JDex is absent. See
[Fleet policy](/atlas/concepts/fleet-policy/).

## Related pages

- [Migrate to JDex](/atlas/guides/jdex-migration/) — the walkthrough with real output.
- [`atlas jdex`](/atlas/reference/cli/jdex/) and [`atlas mv`](/atlas/reference/cli/mv/)
- [Moves and JDex runbook](/atlas/troubleshooting/moves-and-jdex/)

## Sources

`scripts/atlas_cli/core/jdex.py`, `scripts/atlas_cli/commands/jdex_cmd.py`,
`scripts/atlas_cli/commands/mv.py`, `scripts/atlas_cli/core/redirects.py`,
`scripts/atlas_cli/core/compile_v015.py`, `scripts/atlas_cli/core/fleet_policy.py`,
`scripts/atlas_cli/core/capabilities.py`,
`references/contracts/0.14.0/CONTRACT.json` (`jdex_overlay`, `redirects`,
`diagnostics`), `references/raw-jdex.md`, `CHANGELOG.md`

---
title: Fleet policy
description: How Atlas decides whether a managed store must use JDex. Covers the policy document, bindings and digest pinning, the decision order, regression evidence, the 14-day last-known-good cache and compliance reporting.
---

A single store decides its own capabilities. A **fleet** of stores needs a
rule from outside any one of them, such as "every managed store must be on JDex
by a given date". Atlas expresses that rule as an authoritative **fleet policy**
document. It reads the policy, decides at most one `JDEX-*` finding per store,
and does not let a checkout talk its way out of the policy.

Two principles shape everything below:

- **The policy decides whether a store is managed; the store never does.** A
  store is managed only when the authoritative policy or inventory says
  `management_classification: managed`. Repository names are never used to
  infer status. Store-local configuration can make a store stricter, but it
  cannot exempt it.
- **Unknown is not unmanaged.** If Atlas cannot establish a store's status
  from an authentic, fresh policy, the answer is `JDEX-POLICY-UNKNOWN`. That
  is a visible warning by default and a hard failure in compliance reporting.

With no binding at all, the product default applies: no fleet policy, and no
policy findings (except [regression evidence](#regression-evidence), which is
always checked).

## The policy document

A policy is a JSON document, or YAML when the file name ends in `.yaml` or
`.yml`. It must be a regular file without hard links, and it cannot be a store
page or raw payload. This example lists one managed store provisioned before
the new-store date:

```json
{
  "policy_version": "2027.1",
  "issued_at": "2026-12-20T00:00:00Z",
  "issuer": "example-org",
  "namespaces": [{ "prefix": "github.com/example-org/", "complete": true }],
  "enforcement": { "enforcement_at": "2027-06-01T00:00:00+02:00", "status": "published" },
  "new_store_rule": { "effective_from": "2027-02-12", "status": "published" },
  "stores": [
    {
      "store_key": "github.com/example-org/example-atlas",
      "steward": "docs-steward",
      "management_classification": "managed",
      "confidentiality_boundary": "standard",
      "migration_wave": 1,
      "compliance_state": "inventoried",
      "provisioned_on": "2027-01-01"
    }
  ]
}
```

| Field | Rule |
| --- | --- |
| `policy_version`, `issued_at`, `issuer` | Required. `issued_at` is an RFC 3339 timestamp with an offset. `issuer` is a non-empty string and names the cache folder. |
| `namespaces[]` | Required list of `{prefix, complete}`, where `complete` is a boolean. When `complete` is `true`, a store under the prefix that the policy does not list is `JDEX-POLICY-UNKNOWN`, never unmanaged. |
| `enforcement.enforcement_at` | Required. An RFC 3339 instant equal to the approved Wave 3 instant, `2027-06-01T00:00:00+02:00`. A bare date or a different instant makes the policy invalid. |
| `new_store_rule.effective_from` | Required, and must be exactly `2027-02-12`. |
| `enforcement.status`, `new_store_rule.status` | Optional, `proposed` or `published`. They are reported, not used in the decision. |
| `stores[]` | Each row needs `store_key`, `steward`, `management_classification` (`managed`, `unmanaged`, `retired` or `archived`), `confidentiality_boundary` (`standard`, `internal`, `epam` or `confidential_local_only`), `migration_wave` and `compliance_state`. |
| `compliance_state` | One of `inventoried`, `planned`, `backed-up`, `migrated`, `validated`, `steward-approved` or `enforced`. A row may also carry the `migration_id` of the migration it describes. |
| `provisioned_on`, `provisioned_at` | When the store was provisioned: a `YYYY-MM-DD` date, or an RFC 3339 instant read as a Europe/Madrid calendar date. A managed store without JDex needs exactly one such date before enforcement; if both fields are present they must agree. |

An invalid document is never used: the store becomes `JDEX-POLICY-UNKNOWN`
with the validation message as the reason, for example
`policy unavailable (policy enforcement.enforcement_at is not RFC 3339)`.
Two rows for the same `store_key` that disagree also make the store unknown
(`contradictory entries for this store`).

## Binding a policy

Atlas resolves one **binding** in this order:

1. `--fleet-policy` on the command line, a file path or an `atlas://` URI;
2. the `ATLAS_FLEET_POLICY` environment variable;
3. the host binding file `$XDG_CONFIG_HOME/atlas/fleet-policy.binding.json`
   (default `~/.config/atlas/`), outside every store and installed by
   provisioning;
4. none: the product default.

The host binding names the source and pins its digest. The digest is
`sha256:` followed by the 64 lowercase hexadecimal digits of the SHA-256 of
the policy file's bytes. Excerpt:

```json
{
  "source": "atlas://github.com/example-org/fleet-policy/fleet-policy.json",
  "digest": "sha256:2aba458e41f4f4517339c08e752bc6f504e657f486c563e20c84e22f45889263"
}
```

An `atlas://` source is resolved through the project's mesh. When a binding
carries a `digest`, the live policy must match it, or the policy is rejected
(`policy digest does not match the binding`). A host binding file that cannot
be read or parsed is itself a policy signal: the store is unknown
(`host policy binding file is unreadable`), not unbound.

Even with no binding, Atlas checks the local policy caches. If a cached
policy declares a **complete** namespace that covers this store's `atlas_id`,
the store is unknown rather than silently unmanaged.

The commands that read a binding are `atlas compile`, `atlas mv`,
`atlas jdex migrate` and `atlas jdex compliance`, which all accept
`--fleet-policy`, and `atlas recall run`, which accepts it but is never
blocked by policy. Raw ingestion reads only the environment and host
bindings, and refuses with `ADM-POLICY-UNKNOWN` when the store's
confidentiality cannot be established.

## The decision order

Compile evaluates at most one `JDEX-*` policy finding, in this order:

| Order | Code | Severity | When |
| --- | --- | --- | --- |
| 1 | `JDEX-REGRESSION` | critical | JDex is disabled but the store carries [migration evidence](#regression-evidence). This applies even with no binding. |
| — | *(none)* | — | No binding and no complete namespace covers the store. |
| 2 | `JDEX-REQUIRED` | critical | A store the policy classifies as `managed` has JDex disabled, and either the clock is at or after `2027-06-01T00:00:00+02:00`, or its provisioning date is on or after `2027-02-12`. |
| 3 | `JDEX-POLICY-UNKNOWN` | warning, non-blocking; critical with `--fleet-compliance` | The status cannot be established, including a managed store with a missing or contradictory provisioning date before enforcement. This is reported even when JDex is enabled. |
| — | *(none)* | — | JDex is enabled, or the store is not `managed`. |
| 4 | `JDEX-MIGRATION-PENDING` | warning, non-blocking | A managed store that has not migrated yet, before enforcement. |

`JDEX-REQUIRED` needs a known `managed` classification. When the policy is
unavailable, the classification is unknown, so the result is
`JDEX-POLICY-UNKNOWN`, not `JDEX-REQUIRED`.

The provisioning date is compared as a calendar day in Europe/Madrid: a
store provisioned at `2027-02-11T23:30:00Z` counts as provisioned on
`2027-02-12`. There is no legacy exemption without exactly one provisioning
date. Before enforcement the store is unknown; after enforcement it is
required.

`--now` pins the clock to an RFC 3339 instant, so the same store can be
evaluated before and after enforcement:

```text
$ atlas compile --root "$store" --fleet-policy fleet-policy.json --now 2027-01-15T09:00:00Z
atlas validate — root=…
WARNINGS (1):
  [JDEX-MIGRATION-PENDING] CONTRACT.json: managed store has not migrated to JDex; enforcement at 2027-06-01T00:00:00+02:00
…
ok — non-blocking external dependency warnings only

$ atlas compile --root "$store" --fleet-policy fleet-policy.json --now 2027-06-01T09:00:00+02:00
atlas validate — root=…
CRITICAL (1):
  [JDEX-REQUIRED] CONTRACT.json: managed store lacks JDex after enforcement (2027-06-01T00:00:00+02:00)
…
FAIL — critical issues present
```

The first exits `0` and the second exits `2`. If the same store row had
`"provisioned_on": "2027-03-01"`, the first run would already be critical:
`managed store provisioned on or after 2027-02-12 requires JDex immediately (B18)`.
Without any provisioning date, it would warn:
`managed status cannot be established: missing or contradictory managed-store provisioning date`.

## Regression evidence

A store that migrated to JDex cannot quietly turn it off. When
`capabilities.jdex.enabled` is `false`, compile looks for evidence of an
earlier migration and reports `JDEX-REGRESSION` (critical) if it finds any:

- `capabilities.jdex.migrated_at` is still set;
- a migration receipt `.atlas/jdex-migration/<ULID>.json`;
- redirects with reason `jdex-migration`;
- the JDex registry, or redirects between JDex addresses, kept after a
  commit disabled JDex;
- a policy or inventory row with `compliance_state` of `migrated` or later;
- `could not verify JDex downgrade history`, when the Git history cannot be
  read.

Evidence from a migration with a completed, validated rollback
(`<ULID>.rollback.json`) does not count. A policy row's `compliance_state`
counts unless the row's `migration_id` names such a rollback. For example,
after disabling JDex in a migrated store:

```text
CRITICAL (1):
  [JDEX-REGRESSION] CONTRACT.json: JDex disabled despite migration evidence (capabilities.jdex.migrated_at; migration receipt 01MAR2MSN3YSBAKSRVNQGB28EZ.json; redirects with reason jdex-migration; retained JDex registry after disablement; retained JDex address redirects after disablement)
```

To leave JDex, roll the migration back with
`atlas jdex migrate --rollback`; see
[Migrate a store to JDex](/atlas/guides/jdex-migration/#roll-back-a-migration).

## Outages: the last-known-good cache

When a live compile reads a valid policy, it saves a copy at
`<project>/.atlas/policy/<issuer>/fleet-policy.json`. `<project>` is the
project that mounts the store; for a standalone store, it is the folder that
contains the store. The cache is never inside a store, is never committed
(in a Git project, Atlas adds `/.atlas/policy/` to `.git/info/exclude`), and holds
the policy bytes, their digest, the source and `cached_at`. For a pinned
binding, Atlas also writes host-local freshness state under
`$XDG_STATE_HOME/atlas/fleet-policy-freshness/` (default
`~/.local/state/atlas/`).

Only `atlas compile` (or `atlas validate`) refreshes the cache, and only when
it reads the live policy without `--dry-run` and without `--now`. These never
refresh it:

- `atlas jdex compliance`, `atlas recall run` and raw ingestion;
- `atlas jdex migrate` and `atlas mv`, including their internal compile gates;
- any compile with `--dry-run` or `--now`.

The cache stands in for the live policy only during a genuine outage: the
source file cannot be found or read, or its `atlas://` store is not mounted.
A malformed policy, a digest mismatch or an unsafe source is never replaced
by the cache. During an outage, all of these must hold:

| Condition | Why |
| --- | --- |
| The binding pins a `digest`. | An unpinned cache cannot be authenticated. |
| Freshness state exists for this project, source and digest, and its `cached_at` equals the cache's. | The checkout cannot vouch for its own timestamp. The freshness state lives outside it. |
| `0 ≤ now − cached_at ≤ 14 days`. | The last-known-good window. Future timestamps fail. |
| The digest recomputed from the stored bytes equals the stored and the pinned digest, and the document validates. | The cached copy is re-derived, never trusted as stored. |
| The cache file is not tracked by Git and its path crosses no symlink. | A committed or redirected cache could be attacker-controlled. |

Otherwise the store is `JDEX-POLICY-UNKNOWN`, for example:

```text
[JDEX-POLICY-UNKNOWN] CONTRACT.json: managed status cannot be established: policy unavailable (policy source unreadable: [Errno 2] No such file or directory: '/srv/policy/fleet-policy.json') and no last-known-good cache within 14 days
```

`XDG_STATE_HOME` must be an absolute path, and the freshness state must
resolve outside the project folder. If either fails, compile does not report
it: the cache is simply unusable at the next outage.

## Where policy is enforced

| Where | Unknown status | Cached policy |
| --- | --- | --- |
| `atlas compile` | Non-blocking warning; exit unaffected. | Used. |
| `atlas compile --fleet-compliance` | Critical; exit `2`. | Used. |
| `atlas jdex compliance` | Always critical; exit `2`. | Used. |
| `atlas jdex migrate --dry-run` and `--apply --local-only` | Not checked, except that a `confidential_local_only` store must use `--local-only`. | Used for the boundary. |
| Coordinated `atlas jdex migrate --apply`, `--publish` and `--rollback` | Refused, exit `6` (`fleet policy unavailable: …`). | Refused, exit `6`: publication requires the current authoritative policy. |
| `atlas recall run` | Never blocked. | Used. |

## Compliance reporting

[`atlas jdex compliance`](/atlas/reference/cli/jdex/) reports one store, or a
whole fleet. It treats `JDEX-POLICY-UNKNOWN` as critical, and adds the store's
critical `JDEX-RULE` findings when JDex is enabled. It exits `0` when there
are no findings, `1` for `JDEX-MIGRATION-PENDING` only, `2` for
`JDEX-REQUIRED`, `JDEX-REGRESSION`, `JDEX-POLICY-UNKNOWN` or a critical
`JDEX-RULE`, and `3` for usage errors. It never writes the cache.

```text
$ atlas jdex compliance --root "$store" --fleet-policy fleet-policy.json --now 2027-01-15T09:00:00Z
atlas jdex compliance — github.com/example-org/example-atlas (managed): JDEX-MIGRATION-PENDING
  [JDEX-MIGRATION-PENDING] managed store has not migrated to JDex; enforcement at 2027-06-01T00:00:00+02:00
```

That run exits `1`. With `--attest --json`, it prints a content-free
attestation with no paths or titles:

```json
{
  "attestation_version": 1,
  "store_key": "github.com/example-org/example-atlas",
  "state": "inventoried",
  "classification": "managed",
  "codes": ["JDEX-MIGRATION-PENDING"],
  "counts": { "JDEX-MIGRATION-PENDING": 1 },
  "plan_digest": null,
  "revision": "36ae6d8c476c11aae469b156cab59bfdb75336dd",
  "tool_version": "atlas 0.14.2 / jdex 0.1.1",
  "time": "2027-01-15T09:00:00Z"
}
```

### Fleet runs

`--fleet` takes an **inventory**: a YAML or JSON document with `namespaces`,
`enforcement`, `new_store_rule` and `stores`, validated like a policy but
without the `policy_version`, `issued_at` and `issuer` header. `--checkouts`
names a folder that Atlas searches, up to three levels deep and skipping
hidden folders and symlinks, for store checkouts by `atlas_id`.

- Without `--fleet-policy`, the inventory itself is the policy.
- With `--fleet-policy`, the policy must be complete, and every inventory row
  is reconciled with it. A managed store missing from the policy is unknown
  (`enrolled managed store is missing from the fleet policy`), and so is a
  row whose required fields differ
  (`fleet policy contradicts the authoritative inventory`).
- A managed store whose checkout is not found is reported as
  `JDEX-POLICY-UNKNOWN` with `"note": "checkout not found under --checkouts"`.
  An unmanaged store with no checkout is not reported as a finding.

```text
$ atlas jdex compliance --fleet inventory.yaml --checkouts "$WORK/checkouts" --now 2027-01-15T09:00:00Z
atlas jdex compliance — 3 store(s)
  github.com/example-org/example-atlas: JDEX-MIGRATION-PENDING
  github.com/example-org/team-notes: JDEX-POLICY-UNKNOWN
  github.com/example-org/sandbox: ok
```

The fleet exits with the worst result, here `2`.

### The `policy` block

`atlas compile --json` always includes a `policy` key. It is `null` when no
binding or complete namespace applies, or when the contract's capabilities
cannot be read. Otherwise it reports the binding and the policy it used:

```json
{
  "binding": "flag",
  "source": "live",
  "digest": "sha256:2aba458e41f4f4517339c08e752bc6f504e657f486c563e20c84e22f45889263",
  "classification": "managed",
  "compliance_state": "inventoried",
  "enforcement_at": "2027-06-01T00:00:00+02:00",
  "enforcement_status": "published",
  "unknown_reason": null
}
```

`binding` is `flag`, `env` or `host`. `source` is `live` or `cache`, so a
report built during an outage shows that it relied on the cache.

## Related pages

- [Policy unknown runbook](/atlas/troubleshooting/policy-unknown/)
- [JDex numbering](/atlas/concepts/jdex/)
- [Migrate a store to JDex](/atlas/guides/jdex-migration/)
- [`atlas jdex`](/atlas/reference/cli/jdex/)
- [Environment variables](/atlas/reference/environment/)

## Sources

- `scripts/atlas_cli/core/fleet_policy.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/core/migration_history.py`
- `scripts/atlas_cli/cli.py`
- `references/raw-jdex.md`
- The locked store contract under `references/contracts/` (`managed_store_policy`)

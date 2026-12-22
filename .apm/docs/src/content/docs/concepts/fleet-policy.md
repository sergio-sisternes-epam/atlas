---
title: Fleet policy
description: How Atlas decides whether a store is managed and must use JDex — policy bindings, digest pinning, the 14-day last-known-good cache, host-local freshness state and fail-closed compliance.
---

A single store decides its own capabilities. A **fleet** of stores needs a
rule from outside any one of them: "every managed store must be on JDex by
this date". Atlas expresses that rule as an authoritative **fleet policy**
document. Atlas reads it, decides at most one `JDEX-*` finding per store, and
is careful never to let a checkout talk its way out of the policy.

Two principles shape everything below:

- **Managed is decided by the policy, never by the store.** A store is
  managed if and only if the authoritative inventory says
  `management_classification: managed`. Repository names are never used to
  infer status, and store-local configuration can make a store stricter but
  never exempt it.
- **Unknown is not unmanaged.** If Atlas cannot establish a store's status
  from an authentic, fresh policy, the answer is `JDEX-POLICY-UNKNOWN` — a
  visible warning by default, and a hard failure in fleet-compliance mode.

Recall is never blocked by policy: `atlas recall run` accepts
`--fleet-policy`, but JDex policy findings never block it.

## The policy document

A policy is JSON or YAML with these required fields:

```json
{
  "policy_version": "2027.1",
  "issued_at": "2026-12-20T00:00:00Z",
  "issuer": "example-issuer",
  "namespaces": [{ "prefix": "example.org/", "complete": true }],
  "enforcement": { "enforcement_at": "2027-06-01T00:00:00+02:00", "status": "published" },
  "new_store_rule": { "effective_from": "2027-02-12", "status": "published" },
  "stores": [
    {
      "store_key": "example.org/test-owner/test-store",
      "steward": "docs-steward",
      "management_classification": "managed",
      "confidentiality_boundary": "standard",
      "migration_wave": 1,
      "compliance_state": "inventoried"
    }
  ]
}
```

| Field | Rule |
| --- | --- |
| `namespaces[]` | `{prefix, complete}`. When `complete` is `true`, any store under the prefix that the policy does not list is `JDEX-POLICY-UNKNOWN`, never unmanaged. |
| `enforcement` | `enforcement_at` is required (an RFC 3339 instant with an offset; a bare `YYYY-MM-DD` means midnight UTC); the contract's Wave 3 instant is `2027-06-01T00:00:00+02:00`. `status` is `proposed` or `published` in the contract; it is reported, not used in the decision. |
| `new_store_rule.effective_from` | A managed store provisioned on or after this date (from the entry's `provisioned_at` or `provisioned_on`) needs JDex immediately. Default `2027-02-12`. |
| `stores[]` | Each entry needs `store_key`, `steward`, `management_classification` (`managed`, `unmanaged`, `retired`, `archived`), `confidentiality_boundary` (`standard`, `internal`, `epam`, `confidential_local_only`), `migration_wave` and `compliance_state`. |
| `compliance_state` | One of `inventoried`, `planned`, `backed-up`, `migrated`, `validated`, `steward-approved`, `enforced`. |

Two entries for the same `store_key` that disagree make the store unknown
("contradictory entries for this store").

## Finding the policy: bindings

Atlas resolves one **binding** in this order:

1. `--fleet-policy <file|atlas-uri>` on the command line;
2. the `ATLAS_FLEET_POLICY` environment variable;
3. the host binding file
   `${XDG_CONFIG_HOME:-~/.config}/atlas/fleet-policy.binding.json`, outside
   every store and installed by provisioning;
4. none — the product default: no fleet policy applies.

The host binding names the source and pins its digest:

```json
{
  "source": "atlas://example.org/policy-org/policy-atlas/fleet-policy.json",
  "digest": "sha256:<64 lowercase hex of the policy bytes>"
}
```

A source is a file path or an `atlas://` URI resolved through the mesh. When
the binding carries a `digest`, the live policy's SHA-256 must equal it or the
policy is rejected. An unreadable binding file is itself a policy signal
(unknown), not "no policy".

With no binding at all, Atlas still checks local caches: if a cached policy
declares a **complete** namespace that covers this store's `atlas_id`, the
store is unknown rather than silently unmanaged.

## Outages: the last-known-good cache

Every successful live read writes a cache record to
`<project>/.atlas/policy/<issuer>/fleet-policy.json` (derived, added to
`.git/info/exclude`, never committed). It stores the raw document bytes
(base64), their digest, the source, the format and `cached_at`.

When the live source is unavailable, the cache is used **only if all of
these hold**:

| Condition | Why |
| --- | --- |
| The binding pins a `digest`. | An unpinned cache cannot be authenticated. |
| Host-local freshness state exists for this project, source and digest under `$XDG_STATE_HOME/atlas/fleet-policy-freshness/` (default `~/.local/state/atlas/fleet-policy-freshness/`), and its `cached_at` equals the cache's. | Checkout-controlled timestamps cannot vouch for themselves; the freshness file lives outside the checkout and is written only for pinned bindings. |
| `0 ≤ now − cached_at ≤ 14 days`. | The last-known-good window (`CACHE_MAX_AGE_DAYS = 14`). Future timestamps fail. |
| The digest recomputed from the stored bytes equals both the stored digest and the pinned digest, and the document validates. | The cached `policy` field is never trusted on its own. |
| The cache file is not tracked by git and its path crosses no symlink. | A committed or redirected cache could be attacker-controlled. |

Anything else is `JDEX-POLICY-UNKNOWN` with a reason such as:

```text
[JDEX-POLICY-UNKNOWN] CONTRACT.json: managed status cannot be established: policy unavailable (policy source unreadable: [Errno 2] No such file or directory: '<tmp>/nope.json') and no last-known-good cache within 14 days
```

`XDG_STATE_HOME` must be absolute, and the freshness state must resolve
outside the checkout.

## The decision table

Compile evaluates at most one `JDEX-*` policy finding, in this order:

| Order | Code | Severity | When |
| --- | --- | --- | --- |
| 1 | `JDEX-REGRESSION` | critical | JDex is disabled but the store carries migration evidence: policy `compliance_state` of `migrated` or later, `capabilities.jdex.migrated_at`, a `.atlas/jdex-migration/<ULID>.json` receipt, or `jdex-migration` redirects — ignoring rolled-back migrations. |
| — | *(none)* | — | No binding and no complete namespace: the product default applies. |
| — | *(none)* | — | JDex is enabled and the status is known. |
| 2 | `JDEX-POLICY-UNKNOWN` | warning, non-blocking; **critical** with `--fleet-compliance` | Status cannot be established. |
| — | *(none)* | — | The store is not `managed`. |
| 3 | `JDEX-REQUIRED` | critical | `now ≥ enforcement_at`, or the store is new under `new_store_rule`. |
| 4 | `JDEX-MIGRATION-PENDING` | warning, non-blocking | A managed store that has not migrated yet, before enforcement. |

`--now <RFC 3339>` pins the clock, so the same store can be evaluated before
and after enforcement deterministically:

```text
$ atlas compile --root <store> --fleet-policy fleet-policy.json --now 2027-01-15T09:00:00Z
WARNINGS (1):
  [JDEX-MIGRATION-PENDING] CONTRACT.json: managed store has not migrated to JDex; enforcement at 2027-06-01T00:00:00+02:00
ok — non-blocking external dependency warnings only
[exit 0]

$ atlas compile --root <store> --fleet-policy fleet-policy.json --now 2027-06-01T09:00:00+02:00
CRITICAL (1):
  [JDEX-REQUIRED] CONTRACT.json: managed store lacks JDex after enforcement (2027-06-01T00:00:00+02:00)
FAIL — critical issues present
[exit 2]
```

## Fail-closed modes

| Where | Behaviour on unknown policy |
| --- | --- |
| `atlas compile` (default) | Non-blocking warning; exit unaffected. |
| `atlas compile --fleet-compliance` | Critical; exit `2`. |
| `atlas jdex compliance --fleet-compliance` | Critical; always on with `--fleet`. |
| `atlas jdex migrate --publish` | Refused with exit `6` when the policy is unknown **or only cached** — publication needs the current authoritative policy. |
| `atlas recall run` | Never blocked. |

## Compliance reporting

[`atlas jdex compliance`](/atlas/reference/cli/jdex/) reports one store (or a
whole fleet with `--fleet <inventory> --checkouts <dir>`) and exits `0` ok,
`1` pending, `2` required/regression/unknown, `3` usage. `--attest` produces a
content-free attestation — no paths, no titles:

```json
{
  "attestation_version": 1,
  "store_key": "example.org/test-owner/test-store",
  "state": "inventoried",
  "classification": "managed",
  "codes": ["JDEX-MIGRATION-PENDING"],
  "counts": { "JDEX-MIGRATION-PENDING": 1 },
  "plan_digest": null,
  "revision": "033bbd958f5876e8a90a25132a780cfb8410109c",
  "tool_version": "atlas 0.15.0 / jdex 0.1.1",
  "time": "2027-01-15T09:00:00Z"
}
```

When capability surfaces are active, `atlas compile --json` also includes a
`policy` block with `binding` (`flag`, `env` or `host`), `source` (`live` or
`cache`), `digest`, `classification`, `compliance_state`, `enforcement_at`,
`enforcement_status` and `unknown_reason`.

## Related pages

- [Policy unknown runbook](/atlas/troubleshooting/policy-unknown/)
- [JDex numbering](/atlas/concepts/jdex/)
- [Environment variables](/atlas/reference/environment/)

## Sources

`scripts/atlas_cli/core/fleet_policy.py`, `scripts/atlas_cli/core/capabilities.py`,
`scripts/atlas_cli/core/compile_v015.py`, `scripts/atlas_cli/commands/jdex_cmd.py`,
`scripts/atlas_cli/cli.py`, `references/raw-jdex.md`,
the locked store contract under `references/contracts/` (`managed_store_policy`)

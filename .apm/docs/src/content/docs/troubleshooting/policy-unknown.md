---
title: Policy unknown
description: Runbook for JDEX-POLICY-UNKNOWN. Covers what each reason means, when the 14-day last-known-good cache applies and how to refresh it, and why fleet compliance fails closed.
---

`JDEX-POLICY-UNKNOWN` means Atlas was asked whether a store is **managed**
under the fleet policy, and could not establish the answer. It is the most
cautious finding Atlas has. In an ordinary compile it is a non-blocking
warning, so a policy outage never stops authors. In compliance reporting it is
critical, so an unknown state is never reported as compliant. For the model
behind this page, read [Fleet policy](/atlas/concepts/fleet-policy/).

The examples set `store` once:

```bash
set -euo pipefail
store="$(atlas resolve github.com/example-org/example-atlas)"
test -n "$store"
```

## The finding

```text
$ atlas compile --root "$store" --fleet-policy fleet-policy.json --now 2027-01-15T09:00:00Z
atlas validate — root=…
WARNINGS (1):
  [JDEX-POLICY-UNKNOWN] CONTRACT.json: managed status cannot be established: policy unavailable (policy source unreadable: [Errno 2] No such file or directory: 'fleet-policy.json') and no last-known-good cache within 14 days
…
mesh: no mesh fragments found — mesh step skipped
ok — non-blocking external dependency warnings only
```

The finding is always reported against `CONTRACT.json`. The text after
`managed status cannot be established:` is the **reason**. Atlas evaluates the
policy only when one of these holds:

- a binding exists: `--fleet-policy`, `ATLAS_FLEET_POLICY`, or the host
  binding file `$XDG_CONFIG_HOME/atlas/fleet-policy.binding.json`;
- with no binding, an untracked cached policy declares a complete namespace
  that covers this store's `atlas_id`.

A store with neither gets no policy finding. The unknown finding is reported
even when JDex is enabled, because the policy may still say something about
the store. Two findings take precedence: `JDEX-REGRESSION`, for a store that
switched JDex off after migrating, and `JDEX-REQUIRED`, when the policy is
readable and classifies the store as managed.

## Step 1: read the policy block

```bash
atlas compile --root "$store" --dry-run --json | jq '.policy'
rc=0
report="$(atlas jdex compliance --root "$store" --json)" || rc=$?
printf '%s\n' "$report"
case "$rc" in
  0) ;;
  2)
    test -n "$report" || exit "$rc"
    jq -e '.findings == ["JDEX-POLICY-UNKNOWN"]' <<<"$report" >/dev/null || exit "$rc" ;;
  *) exit "$rc" ;;
esac
```

This diagnostic block lets you continue investigating exit `2` only for
`JDEX-POLICY-UNKNOWN` alone. The store still fails compliance.

The compile `policy` block shows:

- `binding`: `flag`, `env` or `host`;
- `source`: `live` or `cache`, or `null` when neither worked;
- `digest`, `classification`, `compliance_state`, `enforcement_at` and
  `enforcement_status`;
- `unknown_reason`, the same reason as the finding.

## Step 2: match the reason

| Reason | What happened | Fix |
| --- | --- | --- |
| `policy unavailable (…) and no last-known-good cache within 14 days` | The source was missing or unreachable, and no cache passed the [outage checks](#step-3-understand-the-outage-cache). | Restore access to the source, then refresh the cache. |
| `policy unavailable (…)` with no cache clause | The source was read but cannot be trusted. The cache is never used for this. | Fix the inner error from the next table. |
| `host policy binding file is unreadable` | The host binding file exists but cannot be read, is not JSON, has no non-empty string `source`, or has a malformed `digest`. | Rewrite it as `{"source": "…", "digest": "sha256:…"}`, with 64 lowercase hexadecimal digits. |
| `contradictory entries for this store` | The policy lists this `store_key` more than once, with different values. | Ask the policy issuer to correct the document. |
| `store is missing from a complete namespace` | A namespace with `complete: true` covers this `atlas_id`, but `stores[]` has no row for it. | Ask the issuer to add the store, or check that `atlas_id` is correct. |
| `no policy binding, but the atlas_id lies under a complete namespace` | A cached policy says this store is governed, but nothing binds it on this host. | Configure the binding (`ATLAS_FLEET_POLICY` or the host file). |
| `missing or contradictory managed-store provisioning date` / `invalid managed-store provisioning date or calendar` | A managed store without JDex, before enforcement, has no `provisioned_on` or `provisioned_at`, or values that disagree or do not parse. | Ask the issuer to record exactly one provisioning date. There is no legacy exemption without it. |
| `enrolled managed store is missing from the fleet policy` / `fleet policy contradicts the authoritative inventory` | A fleet run with `--fleet-policy`: an inventory row is not in the policy, or its required fields differ. | Reconcile the inventory and the policy. |

The inner errors split into two groups. Only the first can fall back to the
cache:

| Inner error | Cause | Cache fallback |
| --- | --- | --- |
| `policy source unreadable: …` | The file does not exist, or the read timed out or lost its connection. | Yes |
| `atlas://…: store … is not mounted` | The `atlas://` source's store is in the mesh but not mounted. | Yes |
| `invalid policy source: …` | Any other read error, such as `Permission denied`. | No |
| `cannot resolve atlas://…: …` / `…: store is not a mesh member` / `invalid or excluded fleet policy source` / `unsafe fleet policy pointer` | The `atlas://` source cannot be resolved safely in this project's mesh. | No |
| `fleet policy cannot be a store page or raw payload` / `fleet policy must be a regular file without hard links` | The source is a page, a raw payload, a special file or a hard link. | No |
| `policy source unparseable: …` / `policy document must be an object` / `invalid policy document` | The document is not valid JSON or YAML (YAML is used for `.yaml` and `.yml` sources), or not a mapping. | No |
| `policy document missing …`, `stores[N] missing …`, `… is invalid`, `policy enforcement.enforcement_at is not RFC 3339`, `… differs from the approved Wave 3 instant`, `… differs from the approved B18 date` | The document failed validation. | No |
| `policy digest does not match the binding` | The live bytes changed, but the binding still pins the old `digest`. | No |

:::caution
Do not "fix" a digest mismatch by deleting the `digest` from the binding. An
unpinned binding works while the source is live, but its cache can never be
used during an outage. Review the new policy, then update the pin to its
digest.
:::

## Step 3: understand the outage cache

A live compile saves a last-known-good copy at
`<project>/.atlas/policy/<issuer>/fleet-policy.json`, where `<project>` is the
project that mounts the store (for a standalone store, the folder that
contains it). When the binding pins a `digest`, it also records the time in a
host-local freshness file under
`$XDG_STATE_HOME/atlas/fleet-policy-freshness/` (default
`~/.local/state/atlas/`).

During an outage, the cache is used only if **all** of these hold:

1. The binding pins a `digest`.
2. The cache's `source` equals the binding's source.
3. The freshness file exists, and its `cached_at` equals the cache's.
4. That instant is between 0 and 14 days before `--now`, or before the
   current time.
5. The cached bytes re-hash to the stored digest **and** to the pinned
   digest, and the document still validates.
6. The cache file is not tracked by Git, and no path component is a symlink.

If any check fails, the reason stays `policy unavailable (…) and no
last-known-good cache within 14 days`. Copying a cache between machines, or
committing one, never helps: the freshness file lives outside the checkout,
and tracked caches are never trusted.

**To refresh the cache**, run `atlas compile --root "$store"` while the live
source is reachable, **without** `--dry-run` and **without** `--now`. Nothing
else refreshes it: not `atlas jdex compliance`, `atlas recall run`, raw
ingestion, `atlas jdex migrate` or `atlas mv`, and not a compile with
`--dry-run` or `--now`. A compile that cannot save the cache does not say so,
for example when `XDG_STATE_HOME` is a relative path or resolves inside the
project folder. You find out at the next outage.

- Before a planned outage, run a live compile first. You then have up to 14
  days of cached decisions.
- In CI, give the job a stable, absolute `XDG_STATE_HOME` and project folder
  if the cache must survive between jobs. Otherwise expect the live source to
  be required.

## Fleet compliance fails closed

The same store, the same missing source, with `--fleet-compliance`:

```text
$ atlas compile --root "$store" --fleet-policy fleet-policy.json --fleet-compliance --now 2027-01-15T09:00:00Z
atlas validate — root=…
CRITICAL (1):
  [JDEX-POLICY-UNKNOWN] CONTRACT.json: managed status cannot be established: policy unavailable (policy source unreadable: [Errno 2] No such file or directory: 'fleet-policy.json') and no last-known-good cache within 14 days
…
FAIL — critical issues present
```

That compile exits `2`. `atlas jdex compliance` always treats the finding as
critical and exits `2`, with or without `--fleet-compliance`:

```text
$ atlas jdex compliance --root "$store" --fleet-policy fleet-policy.json --now 2027-01-15T09:00:00Z
atlas jdex compliance — github.com/example-org/example-atlas (unknown): JDEX-POLICY-UNKNOWN
  [JDEX-POLICY-UNKNOWN] managed status cannot be established: policy unavailable (policy source unreadable: [Errno 2] No such file or directory: 'fleet-policy.json') and no last-known-good cache within 14 days
```

In a `--fleet` run, a managed store whose checkout is not under
`--checkouts` is also `JDEX-POLICY-UNKNOWN`, with the note
`checkout not found under --checkouts`.

Only the fleet reporting job should pass `--fleet-compliance` to
`atlas compile`. Its purpose is to prove compliance, so "unknown" must fail.
Authors' local compiles and ordinary merge gates should leave it off. If a
fleet job is red while local compiles are green, this flag is the difference.
Fix the policy access in the fleet job; do not remove the flag.

Other commands react to an unknown policy too:

- A coordinated `atlas jdex migrate --apply`, `--publish` or `--rollback`
  refuses with exit `6`: `fleet policy unavailable: <reason>`. It also
  refuses a cached policy:
  `fleet policy unavailable: publication requires the current authoritative policy`.
  Restore the live source and retry the same command.
- Raw ingestion refuses with `ADM-POLICY-UNKNOWN` (`cannot establish store
  confidentiality`).
- `atlas recall run` evaluates the same policy, but JDex policy findings
  never block recall.

## Related pages

- [Fleet policy](/atlas/concepts/fleet-policy/)
- [Migrate a store to JDex](/atlas/guides/jdex-migration/)
- [`atlas jdex`](/atlas/reference/cli/jdex/) and [`atlas compile`](/atlas/reference/cli/compile/)
- [Environment variables](/atlas/reference/environment/)

## Sources

- `scripts/atlas_cli/core/fleet_policy.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/commands/ingest.py`
- `references/raw-jdex.md`
- The locked store contract under `references/contracts/` (`managed_store_policy`)

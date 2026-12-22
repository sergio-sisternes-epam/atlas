---
title: Policy unknown
description: Runbook for JDEX-POLICY-UNKNOWN — what each reason means, how the 14-day cache decides, and why fleet compliance fails closed.
---

`JDEX-POLICY-UNKNOWN` means Atlas was asked to decide whether a store is **managed** by the fleet policy, and could not. It is deliberately the most cautious finding Atlas has. In an ordinary compile it is a non-blocking warning, so an outage never stops authors. In a fleet compliance run it is critical, so an unknown state is never reported as compliant. For the model behind this page, read [Fleet policy](/atlas/concepts/fleet-policy/).

## The finding

```text
$ atlas compile --root <store> --fleet-policy <tmp>/nope.json --now 2027-01-15T09:00:00Z
atlas validate — root=<store>
WARNINGS (1):
  [JDEX-POLICY-UNKNOWN] CONTRACT.json: managed status cannot be established: policy unavailable (policy source unreadable: [Errno 2] No such file or directory: '<tmp>/nope.json') and no last-known-good cache within 14 days
INFO (1):
  [missing_gist] notes/alpha.memory.md: no gist is derived_from this memory page.
mesh: no mesh fragments found — mesh step skipped
ok — non-blocking external dependency warnings only
```

The finding is always reported against `CONTRACT.json`. The text after `managed status cannot be established:` is the **reason**. Atlas raises it only when a policy question is actually in play. That means one of these holds:

- a binding exists: `--fleet-policy`, `ATLAS_FLEET_POLICY`, or the host binding file `${XDG_CONFIG_HOME:-~/.config}/atlas/fleet-policy.binding.json`;
- with no binding, an untracked cached policy declares a complete namespace that covers this store's `atlas_id`.

A store with no binding and no complete namespace gets no policy finding at all. `JDEX-REGRESSION` is evaluated first, so a store that switched JDex off after migrating reports that instead.

## Step 1: read the policy block

```bash
atlas compile --root <store> --dry-run --json | jq '.policy'
atlas jdex compliance --root <store> --json
```

The compile `policy` block shows:

- `binding`: `flag`, `env` or `host`;
- `source`: `live` or `cache`, or `null` when neither worked;
- `digest`, `classification`, `compliance_state`, `enforcement_at` and `enforcement_status`;
- `unknown_reason`.

`atlas jdex compliance` exits `2` whenever `JDEX-POLICY-UNKNOWN` is present, with or without `--fleet-compliance`.

## Step 2: match the reason

| Reason (after the colon) | What happened | Fix |
| --- | --- | --- |
| `policy unavailable (<error>) and no last-known-good cache within 14 days` | The live policy could not be used, and no cache passed the checks below. | Fix the inner `<error>`, then re-run while the source is reachable to refresh the cache. |
| `host policy binding file is unreadable` | The host binding file exists but is not JSON, or has no string `source`. | Rewrite it as `{"source": "…", "digest": "sha256:…"}`. |
| `contradictory entries for this store` | The policy lists this `store_key` more than once, with different values. | Ask the policy issuer to correct the document. |
| `store is missing from a complete namespace` | A namespace with `complete: true` covers this `atlas_id`, but `stores[]` has no row for it. | Ask the issuer to add the store, or check that `atlas_id` is correct. |
| `no policy binding, but the atlas_id lies under a complete namespace` | A cached policy says this store should be governed, but nothing binds it on this host. | Configure the binding (`ATLAS_FLEET_POLICY` or the host file). |

The inner `<error>` of the first reason is one of these:

| Inner error | Cause |
| --- | --- |
| `policy source unreadable: …` | The file is missing or unreadable. |
| `policy source unparseable: …` / `policy document must be an object` | The document is not valid JSON or YAML (YAML is used for `.yaml`/`.yml` sources), or not a mapping. |
| `policy document missing …`, `stores[N] missing …`, `… is invalid`, `policy enforcement.enforcement_at is not RFC 3339` | The document failed validation. |
| `policy digest does not match the binding` | The live bytes changed but the binding still pins the old `digest`. |
| `cannot resolve atlas://…: …` / `atlas://…: store … is not mounted` | An `atlas://` source points at a store that is not mounted and `ok` in this project's mesh. |
| `XDG_STATE_HOME must be absolute` / `policy freshness state must be outside the checkout` | The host freshness directory is misconfigured. |

:::caution
Do not "fix" a digest mismatch by deleting the `digest` from the binding. An unpinned binding still works while the source is live, but its cache can never be used during an outage. Update the pin to the new, reviewed digest instead.
:::

## Step 3: understand the outage cache

Every successful live load writes a last-known-good copy to `<project>/.atlas/policy/<issuer>/fleet-policy.json`. Atlas also adds `/.atlas/policy/` to the local `.git/info/exclude`. When the binding pins a `digest`, it also records the time in a host-local freshness file, `$XDG_STATE_HOME/atlas/fleet-policy-freshness/<sha256>.json` (default `~/.local/state/…`).

When the live load fails, a cache is used only if **all** of these hold:

1. The binding pins a `digest`.
2. The cache's `source` equals the binding's source.
3. The freshness file exists, and its `cached_at` equals the cache's `cached_at`.
4. That instant is between 0 and 14 days before `--now` (or the wall clock).
5. The cached document bytes re-hash to the stored digest **and** to the pinned digest, and the document still validates.
6. The cache file is not tracked by Git, and no path component is a symlink.

If any check fails, the cache is ignored and the reason stays `policy unavailable …`. This is why copying a cache between machines, or committing one, never helps: the freshness file lives outside the checkout, and tracked caches are never trusted.

**To recover:**

- Restore access to the policy source and run any compile. A successful live load refreshes both the cache and the freshness file.
- For a planned outage, run a compile against the live source first. You then have up to 14 days of cached decisions.
- In CI, give the job a stable `XDG_STATE_HOME` if you want the cache to survive between steps. Otherwise expect the live source to be required.

## Fleet compliance fails closed

The same store, the same missing source, with `--fleet-compliance`:

```text
$ atlas compile --root <store> --fleet-policy <tmp>/nope.json --fleet-compliance --now 2027-01-15T09:00:00Z
atlas validate — root=<store>
CRITICAL (1):
  [JDEX-POLICY-UNKNOWN] CONTRACT.json: managed status cannot be established: policy unavailable (policy source unreadable: [Errno 2] No such file or directory: '<tmp>/nope.json') and no last-known-good cache within 14 days
INFO (1):
  [missing_gist] notes/alpha.memory.md: no gist is derived_from this memory page.
mesh: no mesh fragments found — mesh step skipped
FAIL — critical issues present
```

Only the fleet reporting job should pass `--fleet-compliance`. Its purpose is to prove compliance, so "unknown" must fail. Authors' local compiles and ordinary merge gates should leave it off. If a fleet job is red while local compiles are green, this flag is the difference. Fix the policy access in the fleet job. Do not remove the flag.

Two other commands react to an unknown policy:

- `atlas jdex migrate --publish` refuses with exit `6`: `fleet policy unavailable: <reason>`. It also refuses when the policy came from the cache: `fleet policy unavailable: publication requires the current authoritative policy`. Publication always needs the live policy.
- `atlas recall run --fleet-policy` evaluates the same policy, but JDex policy findings never block recall.

## Related pages

- [Fleet policy](/atlas/concepts/fleet-policy/)
- [Migrate to JDex](/atlas/guides/jdex-migration/)
- [atlas jdex](/atlas/reference/cli/jdex/) and [atlas compile](/atlas/reference/cli/compile/)
- [Environment variables](/atlas/reference/environment/)

## Sources

- `scripts/atlas_cli/core/fleet_policy.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/commands/validate.py`
- `references/contracts/` (the locked store contract)

---
title: Recall across a mesh
description: Search several mounted stores in one request with tiered reciprocal rank fusion, and resolve the atlas:// hits it returns.
---

A project that mounts more than one store can search all of them at once. `atlas recall run --scope mesh` runs each member's own recall pipeline, with that member's engine and index, and then merges the ranked lists. Nothing is copied between stores and no shared index is built. Pages marked `sensitivity: restricted` are never returned at mesh scope.

This walkthrough uses one project throughout, with three rows in `atlas-mesh.json`:

- `alpha`: mounted. It holds a runbook, a plan in the JDex folder `10 Projects/10.11 Alpha/`, an archived page and one restricted page, `notes/rotation-secret.memory.md`.
- `beta`: mounted, with one public page.
- `gamma`: listed but not mounted.

Where a step changes the fixture, it shows the change and then puts the file back. The outputs are real, with the project path shortened to `<project>`. Commands run from the project root. `atlas` here is the [shorthand](/atlas/getting-started/install/#a-shorter-command) for `python3 "$ATLAS_SKILL/scripts/atlas.py"`. For the model, read [Mesh and privacy](/atlas/concepts/mesh-and-privacy/) and [Compile and recall](/atlas/concepts/compile-and-recall/).

## Step 1: Describe the mesh

`atlas mount` writes the rows for you (see [Organise stores](/atlas/guides/organise-stores/)). The fixture's project file is:

```json
{
  "version": 1,
  "stores": [
    { "id": "example.org/example-org/alpha-atlas", "path": "alpha" },
    { "id": "example.org/example-org/beta-atlas", "path": "beta" },
    { "id": "example.org/example-org/gamma-atlas", "path": "gamma" }
  ],
  "recall": { "scope": "store", "rrf_k": 60 }
}
```

The `recall` block sets project defaults:

- **`scope`.** Either `store` or `mesh`.
- **`rrf_k`.** An integer from 1 to 1000. The built-in default is 60.

Command-line flags override the file, and the file overrides the built-in defaults. The full schema is in [atlas-mesh.json](/atlas/reference/atlas-mesh-json/).

## Step 2: Run a mesh query

```bash
atlas recall run rotation --root . --scope mesh
```

```text
example.org/example-org/alpha-atlas 10 Projects/10.11 Alpha/rotation plan.memory.md tier=1 Rotation plan
example.org/example-org/beta-atlas notes/rotation-public.memory.md tier=1 Public rotation summary
example.org/example-org/alpha-atlas notes/rotation.memory.md tier=1 Key rotation runbook
members (complete=true rrf_k=60): example.org/example-org/alpha-atlas ok grep hits=2; example.org/example-org/beta-atlas ok grep hits=1; example.org/example-org/gamma-atlas unmounted
```

Each hit line starts with the member's atlas id. The last line reports every row:

| Status | Meaning |
| --- | --- |
| `ok` | Mounted, with a contract. Searched with its own engine (`grep` here). `hits=N` is the number of candidates it returned, which can be more than appear in the fused list. |
| `excluded` | The row has `"mesh_member": false`. It is never read. |
| `unmounted` | Listed but not on disk. It is reported and never mounted automatically. Run `atlas mount` to add it. |
| `invalid` | The row's root is unsafe or unusable: an invalid atlas id, a symlinked root, a root outside the project, or a root that overlaps another row. The reason is shown in brackets. |
| `error` | The member's own search failed. The other members still answer. |

`complete=true` means that no member errored. An `error` member sets `complete=false` and the command exits 1. Statuses `unmounted`, `excluded` and `invalid` do not make the result incomplete.

To opt `beta` out, add `"mesh_member": false` to its row:

```json
{ "id": "example.org/example-org/beta-atlas", "path": "beta", "mesh_member": false }
```

The same query then reads only `alpha`:

```text
example.org/example-org/alpha-atlas 10 Projects/10.11 Alpha/rotation plan.memory.md tier=1 Rotation plan
example.org/example-org/alpha-atlas notes/rotation.memory.md tier=1 Key rotation runbook
members (complete=true rrf_k=60): example.org/example-org/alpha-atlas ok grep hits=2; example.org/example-org/beta-atlas excluded; example.org/example-org/gamma-atlas unmounted
```

Remove the key again to bring `beta` back; the rest of this guide uses the original file.

To make mesh the default for a project, set `"recall": {"scope": "mesh"}`. Then `atlas recall run rotation --root alpha` federates without the flag, and `--scope store` searches one store only.

## Step 3: Read the fused ranking

`--json` shows how each hit was ranked. The Step 2 query with `--json`, trimmed: the `project` key and the `beta` and `gamma` member records are omitted.

```json
{
  "scope": "mesh",
  "scope_source": "cli",
  "rrf_k": 60,
  "rrf_k_source": "project",
  "query": "rotation",
  "limit": 10,
  "complete": true,
  "count": 3,
  "hits": [
    {
      "atlas_id": "example.org/example-org/alpha-atlas",
      "path": "10 Projects/10.11 Alpha/rotation plan.memory.md",
      "uri": "atlas://example.org/example-org/alpha-atlas/10%20Projects/10.11%20Alpha/rotation%20plan.memory.md",
      "title": "Rotation plan",
      "member_rank": 1,
      "tier": 1,
      "rrf_score": 0.01639344262295082,
      "engine_used": "grep"
    },
    {
      "atlas_id": "example.org/example-org/beta-atlas",
      "path": "notes/rotation-public.memory.md",
      "uri": "atlas://example.org/example-org/beta-atlas/notes/rotation-public.memory.md",
      "title": "Public rotation summary",
      "member_rank": 1,
      "tier": 1,
      "rrf_score": 0.01639344262295082,
      "engine_used": "grep"
    },
    {
      "atlas_id": "example.org/example-org/alpha-atlas",
      "path": "notes/rotation.memory.md",
      "uri": "atlas://example.org/example-org/alpha-atlas/notes/rotation.memory.md",
      "title": "Key rotation runbook",
      "member_rank": 2,
      "tier": 1,
      "rrf_score": 0.016129032258064516,
      "engine_used": "grep"
    }
  ],
  "members": [
    {
      "atlas_id": "example.org/example-org/alpha-atlas",
      "status": "ok",
      "engine_requested": "grep",
      "engine_used": "grep",
      "driver_note": null,
      "match": null,
      "hits": 2
    }
  ],
  "eligibility": {
    "mode": "default",
    "manifest_digest": "sha256:b631230c725a026f0402d82a8f846d5a203ed7e018c96d57845e3b61a031014b",
    "excluded_counts": {"raw": 0, "staging": 0, "closed_id": 0, "archive": 2, "exits": 0, "log": 2}
  }
}
```

Hits are ordered by these keys, in turn:

1. **Tier.** Tier 1 hits come from all-words matching, `grep` or `nanograph`. Tier 2 hits come from a member's any-word retry (`"match": "any"`).
2. **RRF score.** The score is `sum(1 / (rrf_k + member_rank))`, where `member_rank` starts at 1. With `rrf_k` = 60, a first-ranked hit scores `1/61 ≈ 0.01639` and a second-ranked hit `1/62 ≈ 0.01613`.
3. **Mesh row order.** The two first-ranked hits tie on score, so `alpha`'s comes first because its row is first.
4. **Path.**

A smaller `rrf_k` rewards top ranks more strongly. Page ids never repeat across stores, so within a tier the result reads like an interleave of the members' lists.

`eligibility` is one aggregate for the members that answered: the exclusion counts are summed, `manifest_digest` is a digest over each member's id and manifest digest, and there is no `source` key. Per-store detail comes from store-scope recall.

Each member is asked for up to twice `--limit` candidates, so `members[].hits` can exceed what the fused list keeps. `--limit 0` returns every hit from every member:

```bash
atlas recall run rotation --root . --scope mesh --rrf-k 10 --limit 0
```

Any other `--limit` must be a positive integer.

## Step 4: Know what is withheld

Pages with `sensitivity: restricted` are removed from each member's eligible set **before** ranking, so they never appear in hits, never take a member rank and are not counted in `members[].hits`. This filters what is returned: a member that uses `bm25` still keeps the page in its own FTS5 index and corpus statistics.

Store-scope recall in `alpha` lists the restricted page, which the Step 2 mesh query did not return. Excerpt, with the agentic guidance that follows the hits trimmed:

```text
$ atlas recall run rotation --root alpha
atlas recall run — root=<project>/alpha
query: rotation
engine: requested=grep (default) used=grep
1. 10 Projects/10.11 Alpha/rotation plan.memory.md  score=10 [memory]
   title: Rotation plan
   ## Content The next rotation window opens in March and closes after two weeks of overlap for every c
2. notes/rotation-secret.memory.md  score=10 [memory]
   title: Rotation secrets inventory
   ## Content The rotation material inventory lives with the platform team and is not shared outside th
3. notes/rotation.memory.md  score=10 [memory]
   title: Key rotation runbook
   relates_to: relates:atlas://example.org/example-org/beta-atlas/notes/rotation-public.memory.md
   ## Content Rotation happens every ninety days. The plan for the next window is in 10 Projects/10.11
```

`alpha`'s archived page, `10 Projects/10.09 Archive/old rotation.memory.md`, is missing in both scopes: it and that folder's `index.md` make up the `archive: 2` count in Step 3. `--include-archived` brings archived pages back, at mesh scope too:

```text
$ atlas recall run rotation --root . --scope mesh --include-archived
example.org/example-org/alpha-atlas 10 Projects/10.09 Archive/old rotation.memory.md tier=1 Old rotation schedule
example.org/example-org/beta-atlas notes/rotation-public.memory.md tier=1 Public rotation summary
example.org/example-org/alpha-atlas 10 Projects/10.11 Alpha/rotation plan.memory.md tier=1 Rotation plan
example.org/example-org/alpha-atlas notes/rotation.memory.md tier=1 Key rotation runbook
members (complete=true rrf_k=60): example.org/example-org/alpha-atlas ok grep hits=3; example.org/example-org/beta-atlas ok grep hits=1; example.org/example-org/gamma-atlas unmounted
```

The JSON `eligibility.mode` is then `historical` instead of `default`.

Raw evidence (`*.raw.md`), staging, `log.md` and receipts are never recall results in any scope, and evidence paths mentioned in a page's text are shown as `[redacted]`. See [atlas recall](/atlas/reference/cli/recall/#eligibility-and-redaction) for the full redaction rules.

## Step 5: Open a hit

`atlas resolve` is a literal file lookup under a member's mount. It does not decode the percent escapes in a hit's `uri`, so the plan's URI fails:

```text
$ atlas resolve "atlas://example.org/example-org/alpha-atlas/10%20Projects/10.11%20Alpha/rotation%20plan.memory.md"
atlas resolve: missing path: <project>/alpha/10%20Projects/10.11%20Alpha/rotation%20plan.memory.md
```

Resolve the hit's `atlas_id` to the store root instead, and join the hit's `path`, quoted:

```bash
store="$(atlas resolve example.org/example-org/alpha-atlas)" && test -n "$store"
head -3 "$store/10 Projects/10.11 Alpha/rotation plan.memory.md"
```

```text
---
type: memory
title: Rotation plan
```

A URI without escapes, such as the runbook's, resolves directly:

```text
$ atlas resolve atlas://example.org/example-org/alpha-atlas/notes/rotation.memory.md
<project>/alpha/notes/rotation.memory.md
```

`atlas resolve` exits 2 when it cannot give you a file. `gamma` is listed but not on disk, and `zeta` is not listed at all:

```text
$ atlas resolve atlas://example.org/example-org/gamma-atlas/notes/rotation.memory.md
atlas resolve: missing path: <project>/gamma/notes/rotation.memory.md

$ atlas resolve atlas://example.org/example-org/zeta-atlas/notes/x.md
atlas resolve: not mounted: example.org/example-org/zeta-atlas
```

It also does not follow JDex redirects, so an address from before a page moved may not resolve. To turn a Git URL into the atlas id used in rows and URIs, use `atlas id`:

```text
$ atlas id https://example.org/example-org/beta-atlas.git
example.org/example-org/beta-atlas
```

See [atlas id and resolve](/atlas/reference/cli/id-and-resolve/).

## Step 6: Link between stores

`alpha`'s runbook links to `beta` with an `atlas://` URI in `relates_to` and in its body. Compile checks that each `atlas://` id is listed in the nearest `atlas-mesh.json`, found by walking up from the store root until a folder holds `.git` or `atlas-mesh.json`. Here the walk reaches the project file, which lists `beta`, so there is no warning:

```text
$ atlas compile --root alpha --dry-run
atlas validate — root=<project>/alpha
INFO (4):
  [missing_gist] 10 Projects/10.09 Archive/old rotation.memory.md: no gist is derived_from this memory page.
  [missing_gist] 10 Projects/10.11 Alpha/rotation plan.memory.md: no gist is derived_from this memory page.
  [missing_gist] notes/rotation-secret.memory.md: no gist is derived_from this memory page.
  [missing_gist] notes/rotation.memory.md: no gist is derived_from this memory page.
mesh: no mesh fragments found — mesh step skipped
ok — informational findings only
```

A store that is its own Git repository, as a cloned mount is, stops the walk at its own root. Unless that repository has its own `atlas-mesh.json`, its cross-store ids are reported as not listed. Excerpt, captured after running `git init` inside `alpha` (the `.git` folder was removed again afterwards):

```text
WARNINGS (1):
  [atlas_uri_unmounted] notes/rotation.memory.md: atlas:// id not in atlas-mesh.json: example.org/example-org/beta-atlas
...
ok — non-blocking external dependency warnings only
```

`atlas_uri_unmounted` is a non-blocking listing check (exit 0). It does not test whether `beta` is mounted or whether the target page exists. The JDex cross-reference checks are separate: `LINK-INTO-INBOX` is always critical, because inbox items are not stable addresses, and `JDEX-LINK-UNRESOLVED`, reported only with `--migration-check`, flags `atlas://` references that no longer resolve. Both read only the `ok` members mounted on this machine. See [Cross-store diagnostics](/atlas/concepts/mesh-and-privacy/#cross-store-diagnostics) and [JDex](/atlas/concepts/jdex/).

## Step 7: Check member indexes

```bash
atlas index status --root .
```

```text
project default: - (atlas-mesh.json)
ID                                   MOUNTED  CONFIGURED   EFFECTIVE  FRESHNESS        INDEX
example.org/example-org/alpha-atlas  yes      - (default)  grep       no index needed  -
example.org/example-org/beta-atlas   yes      - (default)  grep       no index needed  -
example.org/example-org/gamma-atlas  no       - (default)  grep       n/a              -
ignore: ok
```

Each member keeps its own engine preference and index, under its own path. Build or refresh one member's index with `atlas index build --store ATLAS-ID`, for example `atlas index build --store example.org/example-org/alpha-atlas`. See [Engine and index](/atlas/reference/cli/engine-index/).

## Flags that do not apply at mesh scope

These combinations exit 2 before any store is read:

| Command | Message |
| --- | --- |
| `--scope mesh --profile atlas:ranked` | `--profile cannot be used with --scope mesh: recall profiles are per store` |
| `--scope mesh --allow-partial` | `--allow-partial cannot be used with --scope mesh: partial projection is a per-store profile option` |
| `--scope mesh --limit -1` | `--limit with --scope mesh must be 0 (all hits) or a positive integer` |
| `--scope mesh --rrf-k 0` | `--rrf-k '0' is not allowed; use an integer from 1 to 1000` |
| `--rrf-k 10` at store scope | `--rrf-k applies only to --scope mesh; this request resolved to store scope` |

`--engine` is different. It applies to every member, and a member whose SCHEMA 2.0 recall profile is enabled refuses it. That member reports `error`, the others still answer, and the command exits 1 with `complete=false`. [atlas recall](/atlas/reference/cli/recall/#examples) shows a captured run.

Full options are in [atlas recall](/atlas/reference/cli/recall/).

## Sources

- `scripts/atlas_cli/core/mesh_recall.py`
- `scripts/atlas_cli/core/mesh_scope.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/core/identity.py`
- `scripts/atlas_cli/core/eligibility.py`
- `scripts/atlas_cli/commands/search.py`
- `scripts/atlas_cli/commands/resolve.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `references/paths/recall.md`
- `references/paths/mount.md`

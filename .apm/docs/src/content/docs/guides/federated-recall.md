---
title: Recall across a mesh
description: Search several mounted stores in one request with tiered reciprocal rank fusion, and resolve the atlas:// hits it returns.
---

A project that mounts more than one store can search all of them at once. `atlas recall run --scope mesh` runs each member's own recall pipeline, with that member's engine and index, and then merges the ranked lists. Nothing is copied between stores and no shared index is built. Restricted pages never leave their store.

This walkthrough uses a project with three rows in `atlas-mesh.json`:

- `alpha`: mounted
- `beta`: mounted but opted out
- `gamma`: listed but not mounted

The outputs are real, with the project path shortened to `<project>`. For the model, read [Mesh and privacy](/atlas/concepts/mesh-and-privacy/) and [Compile and recall](/atlas/concepts/compile-and-recall/).

## Step 1: Describe the mesh

`atlas mount` writes the rows for you (see [Organise stores](/atlas/guides/organise-stores/)). A minimal project file looks like this:

```json
{
  "version": 1,
  "stores": [
    { "id": "example.org/docs-org/alpha-atlas", "path": "alpha" },
    { "id": "example.org/docs-org/beta-atlas", "path": "beta", "mesh_member": false },
    { "id": "example.org/docs-org/gamma-atlas", "path": "gamma" }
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
example.org/docs-org/alpha-atlas notes/rotation.memory.md tier=1 alpha rotation note
members (complete=true rrf_k=60): example.org/docs-org/alpha-atlas ok grep hits=1; example.org/docs-org/beta-atlas excluded; example.org/docs-org/gamma-atlas unmounted
```

Each hit line starts with the member's atlas id. The last line reports every row:

| Status | Meaning |
| --- | --- |
| `ok` | Mounted, with a contract. Searched with its own engine (`grep` here) and its hit count is shown. |
| `excluded` | The row has `"mesh_member": false`. It is never read. |
| `unmounted` | Listed but not on disk. It is reported and never mounted automatically. Run `atlas mount` to add it. |
| `invalid` | The row's root is unsafe or unusable: an invalid atlas id, a symlinked root, a root outside the project, or a root that overlaps another row. The reason is shown in brackets. |
| `error` | The member's own pipeline failed, for example because of a broken index. |

`complete=true` means that no member errored. An `error` member sets `complete=false` and the command exits 1. Statuses `unmounted`, `excluded` and `invalid` do not make the result incomplete.

To make mesh the default for a project, set `"recall": {"scope": "mesh"}`. Then `atlas recall run rotation --root alpha` federates without the flag, and `--scope store` searches one store only.

## Step 3: Read the fused ranking

`--json` shows how each hit was ranked:

```json
{
  "scope": "mesh",
  "scope_source": "cli",
  "rrf_k": 60,
  "rrf_k_source": "project",
  "query": "rotation",
  "limit": 10,
  "complete": true,
  "count": 2,
  "hits": [
    {
      "atlas_id": "example.org/docs-org/alpha-atlas",
      "path": "notes/rotation.memory.md",
      "uri": "atlas://example.org/docs-org/alpha-atlas/notes/rotation.memory.md",
      "title": "alpha rotation note",
      "member_rank": 1,
      "tier": 1,
      "rrf_score": 0.01639344262295082,
      "engine_used": "grep"
    }
  ],
  "members": [
    { "atlas_id": "example.org/docs-org/alpha-atlas", "status": "ok", "engine_requested": "grep", "engine_used": "grep", "driver_note": null, "match": null, "hits": 1 }
  ]
}
```

This capture is from a run with both `alpha` and `beta` included, trimmed to one hit. Hits are ordered by these keys, in turn:

1. **Tier.** Tier 1 hits come from all-words matching, `grep` or `nanograph`. Tier 2 hits come from a member's any-word retry (`"match": "any"`).
2. **RRF score.** The score is `sum(1 / (rrf_k + member_rank))`, where `member_rank` starts at 1. With `rrf_k` = 60, a first-ranked hit scores `1/61 ≈ 0.01639`.
3. **Mesh row order.**
4. **Path.**

A smaller `rrf_k` rewards top ranks more strongly. Page ids never repeat across stores, so within a tier the result reads like an interleave of the members' lists.

```bash
atlas recall run rotation --root . --scope mesh --rrf-k 10 --limit 0
```

`--limit 0` returns all hits. Any other value must be a positive integer.

## Step 4: Know what is withheld

Pages with `sensitivity: restricted` are removed from each member's eligible set **before** ranking. Their hits, ranks and member hit counts never reveal them. In the captured demo, store-scope recall in `beta` listed `notes/rotation-secret.memory.md` (a restricted page), but the same query at mesh scope did not:

```text
$ atlas recall run rotation --root <project> --scope mesh
example.org/docs-org/alpha-atlas notes/rotation.memory.md tier=1 Key rotation runbook
example.org/docs-org/beta-atlas notes/rotation-public.memory.md tier=1 Public rotation summary
example.org/docs-org/alpha-atlas notes/index.md tier=1 index
example.org/docs-org/beta-atlas notes/index.md tier=1 index
members (complete=true rrf_k=60): example.org/docs-org/alpha-atlas ok grep hits=2; example.org/docs-org/beta-atlas ok grep hits=2
```

Raw evidence (`*.raw.md`), staging, `log.md` and receipts are never recall results in any scope.

## Step 5: Open a hit

Each mesh hit has an `atlas://<host>/<org>/<repo>/<path>` URI. Resolve it to a local file before reading:

```bash
atlas resolve atlas://example.org/docs-org/alpha-atlas/notes/rotation.memory.md --cwd .
```

```text
<project>/alpha/notes/rotation.memory.md
```

`atlas resolve` exits 2 when it cannot give you a file:

```text
atlas resolve: not mounted: example.org/docs-org/zeta-atlas
atlas resolve: missing path: <project>/gamma/notes/rotation.memory.md
```

To turn a Git URL into the atlas id used in rows and URIs, use `atlas id`:

```bash
atlas id https://example.org/docs-org/beta-atlas.git
```

```text
example.org/docs-org/beta-atlas
```

See [atlas id and resolve](/atlas/reference/cli/id-and-resolve/).

## Step 6: Link between stores

Pages may point at other stores with `atlas://` links or `relates_to` paths. Compile checks each id against the nearest `atlas-mesh.json`. It finds that file by walking up from the store root until it reaches a folder that holds `.git` or `atlas-mesh.json`. A store that is its own Git repository therefore stops at its own root, and its cross-store ids show up as unmounted:

```text
WARNINGS (1):
  [atlas_uri_unmounted] notes/rotation-public.memory.md: atlas:// id not in atlas-mesh.json: example.org/docs-org/alpha-atlas
...
ok — non-blocking external dependency warnings only
```

The warning is non-blocking (exit 0). Links into another store's `.01` inbox are always critical (`LINK-INTO-INBOX`), because inbox items are not stable addresses. See [Compile failures](/atlas/troubleshooting/compile-failures/).

## Step 7: Check member indexes

```bash
atlas index status --root .
```

```text
project default: - (atlas-mesh.json)
ID                                MOUNTED  CONFIGURED   EFFECTIVE  FRESHNESS        INDEX
example.org/docs-org/alpha-atlas  yes      - (default)  grep       no index needed  -
example.org/docs-org/beta-atlas   yes      - (default)  grep       no index needed  -
ignore: ok
```

Each member keeps its own engine preference and index, under its own path. Build or refresh a member's index with `atlas index build --store <id>`. See [Engine and index](/atlas/reference/cli/engine-index/).

## Flags that do not apply at mesh scope

These combinations exit 2 before any store is read:

| Command | Message |
| --- | --- |
| `--scope mesh --profile atlas:ranked` | `--profile cannot be used with --scope mesh: recall profiles are per store` |
| `--scope mesh --allow-partial` | `--allow-partial cannot be used with --scope mesh: partial projection is a per-store profile option` |
| `--scope mesh --limit -1` | `--limit with --scope mesh must be 0 (all hits) or a positive integer` |
| `--scope mesh --rrf-k 0` | `--rrf-k '0' is not allowed; use an integer from 1 to 1000` |
| `--rrf-k 10` at store scope | `--rrf-k applies only to --scope mesh; this request resolved to store scope` |

Full options are in [atlas recall](/atlas/reference/cli/recall/).

## Sources

- `scripts/atlas_cli/core/mesh_recall.py`
- `scripts/atlas_cli/core/mesh_scope.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/core/identity.py`
- `scripts/atlas_cli/core/eligibility.py`
- `scripts/atlas_cli/commands/search.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `references/paths/recall.md`
- `references/paths/mount.md`

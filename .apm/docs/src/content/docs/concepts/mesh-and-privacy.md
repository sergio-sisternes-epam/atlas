---
title: Mesh and privacy
description: How several stores form a mesh — atlas-mesh.json, mesh membership, atlas:// addressing, the strict cross-store resolver — and how sensitivity keeps restricted knowledge inside its own store.
---

One store rarely holds everything. A project may mount its own store, a
team's shared store and an organisation-wide one. Atlas calls the set of
stores a project mounts a **mesh**. The mesh lets knowledge link and recall
across stores without ever merging them: each store keeps its own contract,
its own index and its own boundaries, and **restricted pages never leave the
store they live in**.

## The mesh file

A project lists its stores in `atlas-mesh.json` at the project root. This is
the Atlas repository's own file:

```json
{
  "version": 1,
  "stores": [
    {
      "id": "github.com/sergio-sisternes-epam/atlas-atlas",
      "ref": "docs/skill-help-pilot",
      "path": ".atlas/github.com/sergio-sisternes-epam/atlas-atlas"
    },
    {
      "id": "github.com/sergio-sisternes-epam/atlas-cartograph-atlas",
      "ref": "docs/atlas-help-connection",
      "path": ".atlas/github.com/sergio-sisternes-epam/atlas-cartograph-atlas"
    }
  ]
}
```

Each row names a store by its canonical `id` (`<host>/<org>/<repo>`) and
where it is mounted (`path`, or `subpath` for a store inside the project
repository). Rows can set `strategy` (`shared` or `dedicated`), a per-store
`recall.engine`, and `mesh_member: false` to keep a mounted store out of the
mesh. Top-level `recall` sets the default engine, `scope` (`store` or
`mesh`) and `rrf_k`; `graph` sets the graph `scope` and `driver`. The full
schema is in the [atlas-mesh.json reference](/atlas/reference/atlas-mesh-json/).
[`atlas mount`](/atlas/reference/cli/mount/) mounts stores at
`.atlas/<host>/<org>/<repo>/` by default.

## Membership: who is in the mesh

Membership is computed by the `mesh_scope` core module before anything is
read. Every row gets exactly one status:

| Status | When | What Atlas reads |
| --- | --- | --- |
| `ok` | The root is a directory holding a contract file and passes every check below. | Its pages, through its own index location. |
| `unmounted` | The root is not a directory with a contract file. | Nothing. It is never mounted and no git or network call is made for it. |
| `excluded` | `mesh_member: false`. | Nothing — no stat, open, listdir or projection. |
| `invalid` | One of the reasons below. | Nothing. |

| `invalid` reason | Cause |
| --- | --- |
| `outside_project` | An absolute `path`/`subpath` or a `..` segment escapes the project. |
| `invalid_atlas_id` | The id is not a canonical `<host>/<org>/<repo>` that is also a safe index path (for example a host with a port, or an IPv6 literal). |
| `overlapping_root` | The row's root equals or contains another row's root, so reading it would read the other store too. |
| `symlinked_root` | The root, or any parent component inside the project, is a symlink (checked with `lstat`, without following it). |

## Addressing: `atlas://` URIs

A page anywhere in the mesh is addressed as:

```text
atlas://<atlas-id>/<store-relative path>[#fragment]
```

- Path segments percent-encode only `%`, `#`, `?`, whitespace and
  non-printable characters; `/` stays the separator. A literal `#` in an
  authored link starts a fragment — write `%23`.
- The fragment is always dropped, so one page always has one id.
- The first segment is a **host** when it is host-shaped (a dot, a `:port`,
  an IP literal or `localhost`) or is the host of a mesh row id. Otherwise
  `atlas://<name>/<path>` is a **short form**: it is never resolved as an
  alias. If exactly one mesh store has that repository name, the resolver
  suggests the canonical URI.

[`atlas id`](/atlas/reference/cli/id-and-resolve/) normalises any pointer to an
id, and `atlas resolve` maps an `atlas://` URI to a file:

```text
$ atlas id https://example.org/docs-org/beta-atlas.git
example.org/docs-org/beta-atlas

$ atlas resolve atlas://example.org/docs-org/alpha-atlas/notes/rotation.memory.md --cwd <project>
<project>/alpha/notes/rotation.memory.md
```

## The strict resolver

Every `relates_to` target of every included page is classified exactly once,
in this order: a local edge; a canonical `atlas://` URI; a mesh-relative path;
otherwise unresolved with exactly one reason.

| Reason | Meaning |
| --- | --- |
| `unmounted` | The target store is not in the mesh file, or is listed but not mounted. |
| `excluded_member` | The target store has `mesh_member: false`. |
| `missing_page` | The store is readable but the page does not exist. |
| `withheld` | The page exists but is `sensitivity: restricted`. |
| `outside_mesh` | The target escapes every member root, or lands in an `invalid` member. |
| `noncanonical_atlas_uri` | A short-form or malformed `atlas://` URI. |

Edge records carry `from`, `to`, `kind`, `cross` (the target is in another
store), `resolved`, `resolution` (`local`, `atlas_uri` or `mesh_path`) and,
when relevant, `reason` and `suggest`.

## Privacy: sensitivity boundaries

Pages carry a recommended `sensitivity` of `public`, `internal` or
`restricted`. The value is compared case-insensitively after trimming.

| Value | Inside its own store | Across the mesh |
| --- | --- | --- |
| `public` | Normal page. | Normal page. |
| `internal` | Normal page. | Normal page — the mesh is assembled locally from stores you already have mounted. |
| `restricted` | Normal page for that store's own `atlas recall run`, `atlas graph` and compile. | **Withheld.** Dropped from every mesh view before anything else happens. |

What "withheld" means in practice:

- **Mesh recall** removes restricted pages from each member's eligible set
  *before ranking*, so they never appear in hits, never affect ranks and are
  not counted in `members[].hits`.
- **The mesh view** that `mesh_scope` builds for the resolver keeps only the
  set of withheld paths. Links to a restricted page resolve with the reason
  `withheld` — the linking store learns that the page exists, never what it
  says.
- **Node records are structure-only** in the mesh view: id, `atlas_id`,
  path, `type` and lifecycle scalars such as `kva`, `status` and `work_id`.
  No title, description, body or tags cross a store boundary that way.
- **Raw evidence** is stricter still: provenance edges are same-store only, raw
  envelopes are never recall results, and reading restricted evidence with
  `atlas evidence` requires `ATLAS_EVIDENCE_AUTHORISED=1`.

A real run with two stores, where the `beta` store holds one public and one
restricted page about key rotation:

```text
$ atlas recall run rotation --root <project> --scope mesh
example.org/docs-org/alpha-atlas notes/rotation.memory.md tier=1 Key rotation runbook
example.org/docs-org/beta-atlas notes/rotation-public.memory.md tier=1 Public rotation summary
example.org/docs-org/alpha-atlas notes/index.md tier=1 index
example.org/docs-org/beta-atlas notes/index.md tier=1 index
members (complete=true rrf_k=60): example.org/docs-org/alpha-atlas ok grep hits=2; example.org/docs-org/beta-atlas ok grep hits=2
```

The restricted `notes/rotation-secret.memory.md` does not appear. Recalling inside
`beta` itself, with the default store scope, still finds it — the store's own
users are not affected:

```text
$ atlas recall run rotation --root <project>/beta
1. notes/rotation-public.memory.md  score=8 [memory]
   title: Public rotation summary
   relates_to: related:atlas://example.org/docs-org/alpha-atlas/notes/rotation.memory.md
2. notes/rotation-secret.memory.md  score=8 [memory]
   title: Restricted rotation detail
3. notes/index.md  score=4
```

:::caution[Sensitivity is not access control]
`sensitivity: restricted` governs what Atlas surfaces across a mesh and
through evidence commands. Anyone who can read the store's git repository can
read the file. Keep material that must not be read by a team out of that
team's repositories altogether; the fleet policy's
`confidential_local_only` boundary additionally stops `atlas jdex migrate
--publish` from ever publishing such a store.
:::

## Cross-store diagnostics

Compile checks references across mounted members in both directions, using
the pattern `atlas://[^\s)\]"'<>`]+`:

- **Outbound** — `atlas://` references in this store's pages.
- **Inbound** — references in other `ok` members that point into this
  store.

The scan reads only markdown, skips `.git`, `.atlas`, symlinks and every
`*.raw.md` envelope, and findings name the referring store and page path and
the target path — never page content.

Inbound references from a page that is itself `sensitivity: restricted` in
another store still count for validation, but the page is never named. The
finding reads `atlas:// reference from a withheld restricted page in another
mesh store targets a .01 Inbox path`, and an `atlas mv` plan lists the
unresolved reference with `consumer: null` and page `<withheld>`. Outbound
findings name only this store's own pages.

| Finding | Severity | When |
| --- | --- | --- |
| `atlas_uri_unmounted` | warning, non-blocking (exit `0`) | An `atlas://` id is not in `atlas-mesh.json`; the dependency may be transient. |
| `LINK-INTO-INBOX` | critical | Any inbound or outbound `atlas://` reference targets a JDex `.01 Inbox` path. |
| `JDEX-LINK-UNRESOLVED` | critical, only with `--migration-check` | After moves, an inbound reference no longer resolves, or an outbound target store is unavailable or the target path does not resolve. |

## Federated recall

`atlas recall run --scope mesh` searches every `ok` member **with its own
engine, recall profile and exclusions**, reading only that member's own index
— no shared or combined text index is ever created. Results are fused with
tiered Reciprocal Rank Fusion:

1. Tier 1 holds hits from all-words matching, `grep` or nanograph; tier 2
   holds hits from an FTS5 any-word retry (`match: "any"`).
2. Within a tier, `rrf_score = Σ 1 / (k + rank)` with 1-based member ranks
   and `k` from `--rrf-k`, `recall.rrf_k` or the default `60` (range
   1–1000).
3. Ties break on mesh row order, then path. `--limit 0` returns all hits.

`complete` is `false` (and the exit code `1`) only when an `ok` member fails
to answer; unmounted and excluded members are reported but do not make the
result incomplete. `--profile` and `--allow-partial` are per-store options
and exit `2` with `--scope mesh`:

```text
$ atlas recall run rotation --root <project> --scope mesh --profile atlas:ranked
--profile cannot be used with --scope mesh: recall profiles are per store
```

## Related pages

- [Federated recall](/atlas/guides/federated-recall/) — the step-by-step guide.
- [Mount and organise stores](/atlas/guides/organise-stores/)
- [atlas-mesh.json reference](/atlas/reference/atlas-mesh-json/)

## Sources

`atlas-mesh.json`, `scripts/atlas_cli/core/mesh_scope.py`,
`scripts/atlas_cli/core/mesh_recall.py`, `scripts/atlas_cli/core/xref.py`,
`scripts/atlas_cli/core/compile_v015.py`, `scripts/atlas_cli/core/meshfile.py`,
`scripts/atlas_cli/schemas/atlas-mesh.schema.json`,
`scripts/atlas_cli/commands/evidence.py`, `scripts/atlas_cli/core/provenance.py`,
`SKILL.md`

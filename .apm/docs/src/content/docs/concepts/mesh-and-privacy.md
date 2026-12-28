---
title: Mesh and privacy
description: How several stores form a mesh — atlas-mesh.json, mesh membership, atlas:// addressing, the strict cross-store resolver — and how sensitivity keeps restricted pages out of mesh views.
---

One store rarely holds everything. A project may mount its own store, a
team's shared store and an organisation-wide one. Atlas calls the set of
stores a project mounts a **mesh**. The mesh lets knowledge link and recall
across stores without ever merging them: each store keeps its own contract,
its own index and its own boundaries, and **mesh views withhold restricted
pages**: federated recall never returns them, and other stores' diagnostics
never name them. That is a rule about what Atlas surfaces, not access
control; see [Privacy](#privacy-sensitivity-boundaries).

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
read. First Atlas has to find a listing it can use. No `atlas-mesh.json`, an
empty one, one that does not name the store, and one that is malformed or a
symlink each behave differently; the
[Discovery states](/atlas/reference/atlas-mesh-json/#discovery-states) table
lists what store-scope and mesh-scope recall do in each case. In short, a
missing or empty listing means "no mesh", while a listing that is unusable or
does not name the store keeps recall in a conservative mode that withholds
plain-text paths and cross-store previews it cannot check.

Once a usable listing names the store, every row gets exactly one status:

| Status | When | What Atlas reads |
| --- | --- | --- |
| `ok` | The root is a directory holding a contract file and passes every check below. | Its pages, through its own index location. |
| `unmounted` | The root is not a directory with a contract file. | Nothing. It is never mounted and no Git or network call is made for it. |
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
id, and `atlas resolve` maps an `atlas://` URI to a file. Run from the
project root of the three-store fixture used in
[Federated recall](/atlas/guides/federated-recall/):

```text
$ atlas id https://example.org/example-org/beta-atlas.git
example.org/example-org/beta-atlas

$ atlas resolve atlas://example.org/example-org/alpha-atlas/notes/rotation.memory.md
<project>/alpha/notes/rotation.memory.md
```

`atlas resolve` is a literal file lookup under the member's mount. It does
not decode percent escapes such as `%20` and does not follow JDex redirects,
so a mesh hit `uri` for a page in a JDex folder, or an address from before a
move, may not resolve. The strict resolver described next belongs to the
mesh core and is not exposed as a command.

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
  *before ranking*, so they never appear in hits, never take a member rank
  and are not counted in `members[].hits`. This filters what is returned: a
  member that uses `bm25` still keeps the page in its own FTS5 index and
  corpus statistics.
- **The mesh view** that `mesh_scope` builds for the resolver keeps only the
  set of withheld paths. Links to a restricted page resolve with the reason
  `withheld` — the linking store learns that the page exists, never what it
  says.
- **Node records are structure-only** in the mesh view: id, `atlas_id`,
  path, `type` and lifecycle scalars such as `kva`, `status` and `work_id`.
  No title, description, body or tags cross a store boundary that way.
- **Evidence paths are redacted.** Recall output, in store and mesh scope,
  replaces evidence paths with `[redacted]` in snippets, metadata and mesh
  titles, including plain-text paths into another permitted member. A path
  that leads into an excluded or unmounted member is hidden without being
  read. A relation preview that cannot be shown safely is left out, so a
  missing edge is not proof that there is no evidence behind a page. The
  full rules are in
  [atlas recall](/atlas/reference/cli/recall/#eligibility-and-redaction),
  summarised from the bundled recall path (`$ATLAS_SKILL/references/paths/recall.md`;
  on GitHub [references/paths/recall.md](https://github.com/sergio-sisternes-epam/atlas/blob/main/references/paths/recall.md)).
- **Raw evidence** is stricter still: provenance edges are same-store only, raw
  envelopes are never recall results, and reading restricted evidence with
  `atlas evidence` requires the effective user ID to be granted for that
  store under `restricted_evidence` in the host's deployment file. See
  [Host deployment and trust](/atlas/reference/deployment/).

A real run over the same fixture, run from the project root. The `alpha`
store holds a restricted page, `notes/rotation-secret.memory.md`, and `gamma`
is listed but not mounted:

```text
$ atlas recall run rotation --root . --scope mesh
example.org/example-org/alpha-atlas 10 Projects/10.11 Alpha/rotation plan.memory.md tier=1 Rotation plan
example.org/example-org/beta-atlas notes/rotation-public.memory.md tier=1 Public rotation summary
example.org/example-org/alpha-atlas notes/rotation.memory.md tier=1 Key rotation runbook
members (complete=true rrf_k=60): example.org/example-org/alpha-atlas ok grep hits=2; example.org/example-org/beta-atlas ok grep hits=1; example.org/example-org/gamma-atlas unmounted
```

The restricted page does not appear. Recalling inside `alpha` itself, with
the default store scope, still finds it; the store's own users are not
affected. The agentic guidance that follows the hits is trimmed:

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

:::caution[Sensitivity is not access control]
`sensitivity: restricted` governs what Atlas surfaces across a mesh and
through evidence commands. Anyone who can read the store's Git repository can
read the file, and the store's own
[graph exports](/atlas/reference/cli/graph/#what-graph-shows-compared-with-recall)
include it. Keep material
that must not be read by a team out of that team's repositories altogether;
the fleet policy's
`confidential_local_only` boundary additionally stops `atlas jdex migrate
--publish` from ever publishing such a store.
:::

## Cross-store diagnostics

Compile runs two separate cross-store checks: a check of the mesh listing,
and the JDex cross-reference checks that protect inboxes and moved pages. Do
not read one as the other. The JDex findings are also listed with the other
JDex rules in
[JDex](/atlas/concepts/jdex/#rule-checks-and-diagnostics).

**Listing check.** The warning `atlas_uri_unmounted` is reported once per
store id when a page names an `atlas://` id that the project's
`atlas-mesh.json` does not list. It checks only the listing, not whether the
store is mounted, and with no mesh file every id is reported. It never changes
the exit code.

**JDex cross-reference checks.** These read pages in this store and in the
other mounted members:

- **Outbound**: `atlas://` references in this store's pages.
- **Inbound**: references in other `ok` members that point into this store.

Only `ok` members are read. Excluded, unmounted and invalid member roots are
never entered, even when they sit inside another member, and with no mesh
file there are no other members. The scan reads Markdown pages only. It skips
`.git`, `.atlas`, the folders every walk skips, staging, private ingestion
workspaces and symlinks, and it skips raw evidence: `.raw.md` files, pages
with a `type: raw` header and hard links to captures. A reference is any text
that matches this expression:

```text
atlas://[^\s)\]"'<>`]+
```

Findings name the referring store and page path and the target path, never
page content.

Inbound references from a page that is itself `sensitivity: restricted` in
another store still count for validation, but the page is never named. The
finding reads `atlas:// reference from a withheld restricted page in another
mesh store targets a .01 Inbox path`, and an `atlas mv` plan lists the
unresolved reference with `consumer: null` and page `<withheld>`. Outbound
findings name only this store's own pages.

| Finding | Severity | When |
| --- | --- | --- |
| `LINK-INTO-INBOX` | critical | An inbound reference targets a JDex `.01 Inbox` path in this store, as written or after following this store's redirects; or an outbound reference, as written, targets a `.01 Inbox` path in another store. |
| `JDEX-LINK-UNRESOLVED` | critical, only with `--migration-check` | An inbound reference no longer resolves through this store's redirects; an outbound reference into a mounted store does not resolve there; an outbound reference from a page this store has moved points to a store that is not mounted; or the scan was incomplete. |

With `--migration-check` the scan is strict: if member discovery fails or a
page cannot be read, compile reports `JDEX-LINK-UNRESOLVED` with
`consumer unavailable: incomplete link scan` rather than passing. Without
`--migration-check`, an incomplete scan produces no link findings at all.

These checks can only see what is mounted on this machine. A consumer store
that is not mounted here is invisible to them, so a clean compile is not
proof that nothing else links into the store. A JDex migration records the
consumers it found and stops when a recorded consumer is no longer mounted;
see [Moves and JDex](/atlas/troubleshooting/moves-and-jdex/#migration-recovery-decision-tree).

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
`scripts/atlas_cli/core/recall.py`, `scripts/atlas_cli/commands/validate.py`,
`scripts/atlas_cli/commands/jdex_cmd.py`, `references/paths/recall.md`, `SKILL.md`

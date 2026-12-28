---
title: atlas-mesh.json
description: Reference for the project-side atlas-mesh.json file, covering store rows, the recall and graph blocks, validation rules, member statuses, and the canonical atlas:// URI grammar.
---

`atlas-mesh.json` lives at the root of a project, the repository that uses one or more Atlas stores. It lists the stores the project mounts, where each one is checked out, and the project's recall preferences. Commands find it in different ways; see [How commands find the file](#how-commands-find-the-file).

The file is created and maintained by `atlas mount`, `atlas store init`, `atlas store rehost` and `atlas index set/unset`. You can also edit it by hand. Every load validates the whole file, and every error is listed in the message. An invalid file makes the command that loaded it fail, with one exception: index location and `atlas index` targeting still read the store rows when only a `recall`, `graph` or `mesh_member` value is bad (see [Validation messages](#validation-messages)). The concepts are in [mesh and privacy](/atlas/concepts/mesh-and-privacy/).

## How commands find the file

| Command | Which `atlas-mesh.json` it uses |
|---|---|
| `atlas mount`, `atlas store init`, `atlas store rehost` | The one at the Git top level of the current directory (or of the project directory the command is given). |
| `atlas resolve` | The one at the Git top level of the current directory; it must exist there. |
| `atlas index` | The nearest one at or above `--root`, or the one whose row `path` is the store. |
| `atlas recall run` and `atlas graph` index lookups, `atlas compile` index refresh | The first one, walking up from the store's parent, with a row whose `path` resolves to the store. Otherwise the store is standalone. |
| `atlas recall run --scope mesh` | The one in `--root` if `--root` is a project; otherwise the first one above the store with a row that names the store. |
| `atlas compile` (`atlas_uri_unmounted` check) | The first folder at or above `--root` that holds `.git` or `atlas-mesh.json`. |

A row matches a store by its `path` (plus `subpath` for mesh scope) only. Because `atlas index` and store-scope index lookups compare the row's `path` alone, a pathless row or a row with `subpath` never matches there; use an explicit `path` to the store root for stores whose engine you manage with `atlas index`.

## Discovery states

What store-scope and mesh-scope recall do depends on what discovery finds. These were checked against a store with a plain-text page path in its body and an `atlas://` relation:

| State | Example | `--scope store` | `--scope mesh` |
|---|---|---|---|
| No mesh | No `atlas-mesh.json` above the store, or only listings with `"stores": []` | Searches normally. `atlas://` relation previews are dropped because no member can be checked. | Exit `2`: `no atlas-mesh.json lists this store: …` |
| Listing does not name the store | A non-empty listing above the store, but no row's root is the store | Searches, but the mesh boundary is unverified, so plain-text page paths in snippets are replaced by `[redacted]` and cross-store previews and aliases are withheld | Exit `2`: `no atlas-mesh.json lists this store: …` |
| Unusable listing | Malformed JSON, invalid document, unreadable file, or a symlinked `atlas-mesh.json` (never followed; `warning: mesh scope skipped symlink atlas-mesh.json: …`) | As above: searches, with conservative withholding | Exit `2`. A symlinked listing gives `… is a symlink; mesh scope does not follow it`. A malformed listing gives the file error when `--root` is the project, and `no atlas-mesh.json lists this store: …` from a store below it. |
| Listed | A row whose root is the store | Searches normally. A preview into another member is kept only after its destination is checked. | Federates over every row, each with a [member status](#member-statuses) |

A listed mesh can still contain rows that are never read: `excluded` (`mesh_member: false`), `unmounted` (no contract file) and `invalid` rows are reported with their status in mesh scope and are not opened. Withholding a preview or alias in store scope is about what a hit may display. It does not change which pages are searched or returned, and it is not proof that a withheld target exists.


## A real example

This is the `atlas-mesh.json` at the root of the Atlas repository itself. It mounts two dedicated stores on non-default branches:

```json
{"version": 1, "stores": [
 {"id": "github.com/sergio-sisternes-epam/atlas-atlas", "ref": "docs/skill-help-pilot", "path": ".atlas/github.com/sergio-sisternes-epam/atlas-atlas"},
 {"id": "github.com/sergio-sisternes-epam/atlas-cartograph-atlas", "ref": "docs/atlas-help-connection", "path": ".atlas/github.com/sergio-sisternes-epam/atlas-cartograph-atlas"}]}
```

Neither row sets `strategy`, so both are `dedicated`. Neither sets `mesh_member`, so both are mesh members. There is no `recall` block, so recall uses the built-in defaults: store scope, `rrf_k` 60, and each store's own `query.search_engine`.

## A two-store example

This example shows every key. It has a shared store on the project's own `atlas` branch, a dedicated store that keeps its contract under `atlas/` and is excluded from mesh scope, and project-wide preferences:

```json
{
  "version": 1,
  "stores": [
    {
      "id": "github.com/example-org/example-app",
      "ref": "atlas",
      "path": ".atlas/github.com/example-org/example-app",
      "strategy": "shared"
    },
    {
      "id": "github.com/example-org/example-atlas",
      "ref": "main",
      "path": ".atlas/github.com/example-org/example-atlas",
      "subpath": "atlas",
      "strategy": "dedicated",
      "recall": { "engine": "bm25" },
      "mesh_member": false
    }
  ],
  "recall": { "engine": "grep", "scope": "mesh", "rrf_k": 60 },
  "graph": { "scope": "store", "driver": "native" }
}
```

This document passes validation unchanged. With `recall.scope: mesh`, `atlas recall run` in either store searches the mesh. Because the second row has `mesh_member: false`, mesh recall reports it as `excluded` and never reads it. It is still searched when you run `atlas recall run --scope store` inside it. Its row `recall.engine` applies only in mesh scope, which this row is excluded from: because the row has a `subpath`, store-scope recall and `atlas index` do not match it to the store (see [How commands find the file](#how-commands-find-the-file)).

## Top-level keys

The document is validated against `scripts/atlas_cli/schemas/atlas-mesh.schema.json` (`additionalProperties: false`) and then by `core/meshfile.py` rules.

| Key | Value | Default | Meaning |
|---|---|---|---|
| `version` | integer, const `1` | required | File format version. Any other value gives `version must be 1`. |
| `stores` | array of store rows | required | The mounted stores, in order. Row order breaks ties in mesh recall. |
| `recall` | object | none | Project-wide recall preferences. See [recall block](#recall-block). |
| `graph` | object | none | Project-wide graph preferences. These are validated but have no effect. |

A missing file counts as `{"version": 1, "stores": []}`.

## Store rows

| Key | Value | Default | Meaning |
|---|---|---|---|
| `id` | string, at least 3 characters | required | Canonical atlas id `host/org/repo`. It must already be in normalised form (see [identity](#atlas-ids)), and it must be unique, compared case-insensitively. |
| `ref` | string | none | The branch or tag checked out at the mount. `atlas mount --ref` sets it; otherwise it is the ref that was actually checked out. |
| `path` | string | `.atlas/<host>/<org>/<repo>` | Mount folder, relative to the project root. Mesh recall and `atlas resolve` use the default for a row without `path`. `atlas index` treats a pathless row as not mounted, and store-scope index lookups never match it. `atlas mount` always writes `path`. |
| `subpath` | string | `""` | The store root within the mount. `atlas mount` picks `""`, `atlas` or `references/atlas`, whichever holds the contract file first. Empty values are not written. |
| `strategy` | `shared` or `dedicated` | `dedicated` | `shared`: the store lives on the `atlas` branch of the consumer repository, and `ref` must be `atlas`. `dedicated`: a separate store repository. A missing strategy is never guessed from `id` and `ref`. |
| `recall` | object `{"engine": …}` | none | Preferred recall engine for this store: `grep`, `bm25` or `nanograph`. `engine` is the only key allowed here. |
| `mesh_member` | boolean | `true` | `false` leaves the store out of mesh scope entirely: it is never read, projected or searched there. Only the JSON value `false` excludes a store. Any value that is not a boolean is an error. |

The fields `token`, `pat`, `password`, `secret` and `credential` are always refused (`stores[i] forbids field '…'`). Credentials never go in this file. Any other unknown key is refused by the schema.

Commands that write a row (`atlas mount`, `atlas store init`, `atlas store rehost`) replace it as a whole, even when `atlas mount` reports `noop` for the checkout:

- the old row with the same `id` is removed and the new one is appended at the end of `stores`, which changes member order and so mesh recall tie-breaks;
- of the old row's keys, only `recall` and `mesh_member` are carried over;
- empty values are not written;
- the file is rewritten with two-space indentation.

`atlas index set/unset` changes only `recall.engine` on one row or at the top level. It keeps the row order, every other key, the file's indentation and its trailing newline.

## recall block

| Key | Where | Value | Default | Meaning |
|---|---|---|---|---|
| `engine` | top level or store row | `grep`, `bm25`, `nanograph` | none | Preferred engine. A store row's value beats the top-level value. Both lose to `ATLAS_RECALL_ENGINE` and `--engine`. See [engine precedence](/atlas/reference/environment/#recall-engine-precedence). |
| `scope` | top level only | `store`, `mesh` | `store` | Default recall scope for every store in the project. |
| `rrf_k` | top level only | integer 1–1000 | `60` | The `k` in Reciprocal Rank Fusion, `sum(1 / (k + rank))`, used by mesh recall. Booleans and floats such as `60.0` are refused. |

For both `scope` and `rrf_k`, the `atlas recall run` flag wins, then the top-level value, then the default. The recall JSON reports which one applied, in `scope_source` and `rrf_k_source` (`cli`, `project` or `default`). Passing `--rrf-k` when the request resolves to store scope is an error.

`scope` or `rrf_k` on a store row is an error that names the row:

```text
atlas-mesh.json: store github.com/example-org/x: recall.scope is a mesh-level setting and is not allowed on a store row; set it in the top-level recall block
```

## graph block

| Key | Value | Meaning |
|---|---|---|
| `scope` | `store`, `mesh` | Intended graph scope. |
| `driver` | `native`, `nanograph` | Intended mesh graph driver. |

:::note
The `graph` block is accepted and validated, but has no effect: `atlas graph` has no mesh mode. An invalid value is still an error.
:::

## Validation messages

Errors are joined with `; ` into one message. For example, this document:

```json
{
  "version": 1,
  "stores": [
    { "id": "GitHub.com/Example-Org/example-atlas.git", "token": "x" },
    { "id": "github.com/example-org/x", "strategy": "shared", "ref": "main" },
    { "id": "github.com/example-org/X" }
  ],
  "recall": { "rrf_k": 60.0 }
}
```

produces these errors:

```text
Additional properties are not allowed ('token' was unexpected)
atlas-mesh.json: project default: recall.rrf_k 60.0 is not allowed; expected an integer from 1 to 1000
stores[0] forbids field 'token'
stores[0] id is not canonical: GitHub.com/Example-Org/example-atlas.git
stores[1] strategy shared requires ref atlas, have main
duplicate store id github.com/example-org/X: stores[1] (path None) and stores[2] (path None)
```

The other messages are:

- `version must be 1`;
- `stores must be a list`;
- `stores[i] must be an object`;
- `stores[i] missing id`;
- `stores[i] id is not host/org/repo: …`;
- `strategy must be shared or dedicated`;
- `… mesh_member must be true or false, got …`;
- `unknown key '…' in recall; allowed keys: …`;
- `recall.engine '…' is not allowed; allowed values: grep, bm25, nanograph`;
- `graph.scope …` and `graph.driver … is not allowed`.

A bad `recall`, `graph` or `mesh_member` value does not move a store's index location. The store rows still resolve, and only the recall preference resolver reports the error.

## Writes and locking

Every write takes `atlas-mesh.json.lock` next to the file. A lock older than 60 seconds is treated as abandoned. A writer waits at most 10 seconds for the lock, then gives up with exit 2: `… is held by another atlas process (waited 10s)`.

The new content goes to a temporary file `.atlas-mesh.json.<random>.tmp` in the same folder. It is flushed and fsynced, then moved into place with an atomic rename. The file's mode is kept.

The first write also adds `/atlas-mesh.json.lock*` and `/.atlas-mesh.json.*.tmp` to `.git/info/exclude`. If that fails, the write still happens and reports the warning `atlas_mesh_lock_ignore_failed`.

## Atlas ids

`id` is the store's identity. `atlas mount`, `atlas id` and `atlas resolve` accept many spellings. They all normalise to `host/org/repo`:

| Input | Normalised |
|---|---|
| `git@github.com:Example-Org/example-atlas.git` | `github.com/Example-Org/example-atlas` |
| `https://www.GitHub.com/Example-Org/example-atlas.git` | `github.com/Example-Org/example-atlas` |
| `https://git.example.org:8443/test-owner/test-store` | `git.example.org:8443/test-owner/test-store` |
| `atlas://github.com/example-org/example-atlas/notes/a.md` | `github.com/example-org/example-atlas` (plus the in-store path `notes/a.md`) |

Normalisation:

- strips a leading `atlas://`;
- lower-cases the host (ASCII only) and drops a leading `www.`;
- in a URL with a scheme, drops port 80, 443 or 22 and keeps any other port; a scheme-free pointer keeps whatever port it spells (see [atlas id](/atlas/reference/cli/id-and-resolve/));
- strips a trailing `.git` from the repository name;
- keeps the case of the org and repository.

Rows in `atlas-mesh.json` must already be normalised. Duplicates are compared case-insensitively.

Mesh scope is stricter than file validation. A row id must also be a filesystem-safe index path: no empty host, no port, no IPv6 literal, no empty, `.` or `..` segment. Otherwise the member is `invalid` with reason `invalid_atlas_id`, even though the file itself validates.

## Canonical atlas:// URIs

A page in a mesh has one node id:

```text
atlas://<host>/<org>/<repo>/<store-relative path>[#fragment]
```

The path is percent-encoded as UTF-8 bytes in upper-case hex. Only these characters are encoded:

- `%`
- `#`
- `?`
- every whitespace character
- every non-printable character

`/` stays the separator; everything else, including non-ASCII letters, is kept as written. Decoding is the exact inverse. A `#fragment` is always dropped when resolving, so one page has one id. To link to a file whose name contains `#`, write `%23`.

```text
notes/My Page #2?.md  →  atlas://github.com/example-org/example-atlas/notes/My%20Page%20%232%3F.md
```

### Short forms are not aliases

The first segment after `atlas://` is treated as a host only if it is host-shaped or is the host of a mesh row id. A host-shaped segment contains a dot, a `:port` or a bracketed IP literal, or is `localhost`. Anything else is a short form, such as `atlas://example-atlas/notes/a.md`. Short forms are never resolved as aliases: the link stays unresolved with reason `noncanonical_atlas_uri`. If exactly one mesh row has that repository name, the edge carries a `suggest` with the canonical URI.

A page that reaches another store through a mesh-relative path (`../…`) resolves, but gets the warning `noncanonical_cross_store_link` with the `atlas://` URI to use instead. Such paths break as soon as the stores are mounted somewhere else.

## Member statuses

`core/mesh_scope.py` gives every row exactly one status. The checks run in this order: invalid id, symlinked root, overlapping root, `mesh_member: false`, outside the project, then contract present (`ok`) or not (`unmounted`). A symlinked `CONTRACT.json` is skipped with a warning, so the row is `unmounted`. So an excluded row with an invalid id is reported as `invalid`. `atlas recall run --scope mesh` reports each member with its `status` and, where there is one, a `reason`. Only `ok` members are read.

| Status | Reason | When |
|---|---|---|
| `ok` | — | The member root (`project / path / subpath`) is a directory holding a contract file. |
| `unmounted` | — | No contract file at the member root. It is never mounted automatically, and no Git or network call is made. |
| `excluded` | — | `mesh_member: false`. Nothing inside is listed or opened. |
| `invalid` | `invalid_atlas_id` | The id is not a filesystem-safe index path. |
| `invalid` | `outside_project` | `path` or `subpath` is absolute, or uses `..` to leave the project. |
| `invalid` | `symlinked_root` | The root, or any folder above it inside the project, is a symlink. This is checked with `lstat` before anything is read. |
| `invalid` | `overlapping_root` | The root equals or contains another row's root, so reading it would also read the other store. The contained row keeps its own status. |
| `error` | — | Mesh recall only: searching an `ok` member failed, for example because an explicit `--engine` conflicts with that member's enabled recall profile. The member's `error` holds the message (at most 200 characters), the other members still answer, and recall reports `complete: false` and exits `1`. |

Overlap compares lexical paths only. A contained root does not count if the containing store's walks never reach it, for example because it lies below `.atlas/`, which every walk skips. So a store at the project root stays `ok` beside stores mounted under `.atlas/<host>/<org>/<repo>/`. A row that cannot contain others because its root escapes the project is still counted as a contained root.

When a link is resolved across the mesh, an unresolved target gets one of these reasons: `unmounted`, `excluded_member`, `missing_page`, `withheld` (the target has `sensitivity: restricted`), `outside_mesh` or `noncanonical_atlas_uri`. No command prints these resolver reasons directly; compile's cross-store findings are described in [Mesh and privacy](/atlas/concepts/mesh-and-privacy/#cross-store-diagnostics). The full tables are in [diagnostics](/atlas/reference/diagnostics/#mesh-member-statuses-and-resolver-reasons).

## Sources

- `atlas-mesh.json`
- `scripts/atlas_cli/schemas/atlas-mesh.schema.json`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/core/mesh_scope.py`
- `scripts/atlas_cli/core/mesh_recall.py`
- `scripts/atlas_cli/core/identity.py`
- `scripts/atlas_cli/core/index_location.py`
- `scripts/atlas_cli/core/engine_preference.py`
- `scripts/atlas_cli/core/ignore_guard.py`
- `scripts/atlas_cli/commands/mount.py`
- `scripts/atlas_cli/commands/storecmd.py`
- `scripts/atlas_cli/commands/index.py`
- `CHANGELOG.md`

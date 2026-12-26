---
title: Files and layout
description: Where every Atlas file lives — inside a store, in the project that mounts it, and on the user's host — and which paths are reserved, derived or never committed.
---

Atlas keeps its truth in plain files under Git. This page lists every file and folder that Atlas reads or writes, grouped by where it lives:

- **the store**: the folder with the contract file;
- **the project** that mounts one or more stores;
- **the user's host**, outside any checkout, including the operator-owned deployment configuration.

The same tree drives several rules. Compile skips reserved folders, `atlas mv` refuses to move them, and derived files are kept out of commits. For what the contract itself says, see [CONTRACT.json](/atlas/reference/contract/).

## The store

A store is any folder that holds exactly one root contract file. It is usually the root of its own Git repository, or a folder inside a mounted repository (see `subpath` in [atlas-mesh.json](/atlas/reference/atlas-mesh-json/)).

```text
<store>/
├── CONTRACT.json                  # the store contract
├── schema.d/                      # contract overlays: <id>.json, with <id>.receipt.json
├── index.md                       # root index page
├── log.md                         # append-only change log page
├── templates/                     # page templates copied by atlas init
├── staging/                       # unpromoted material; must be empty for compile to pass
├── <your folders>/                # memory, gist and schema pages (*.md)
│   ├── 2026-12-01-meeting-eecabea4.raw.md   # raw capture envelope (immutable)
│   ├── 2026-12-01-scan-1a2b3c4d.raw.md      # envelope whose bytes live in a payload
│   └── 2026-12-01-scan-1a2b3c4d.raw.blob    # Git LFS pointer to that payload (immutable)
├── 00 System/00.00 JDex/jdex.md   # JDex registry (default capabilities.jdex.registry)
├── mesh.partial.json              # optional mesh fragment (other names below)
├── mesh/fragments/*.json          # optional mesh fragments
├── mesh.json                      # merged from fragments by compile
├── .gitattributes                 # must carry the raw lines when raw is enabled
├── .atlas/
│   ├── receipts/<YYYY>/<ULID>.receipt.json  # signed admission receipts (UTC year of issued_at)
│   ├── redirects.yaml                       # append-only move history
│   └── jdex-migration/<migration-id>.json   # migration receipt (+ .rollback.json)
└── .atlas-upgrade.lock            # present only while a writer runs
```

| Path | Written by | Committed | Notes |
| --- | --- | --- | --- |
| `CONTRACT.json` | `atlas init`, `atlas schema`, `atlas memory-migrate`, `jdex migrate --apply` | yes | Must exist at the root as a regular file. A missing or symlinked contract is the critical finding `schema_present`. |
| `schema.d/<id>.json`, `<id>.receipt.json` | `atlas schema install` / `uninstall` / `upgrade` | yes | Overlays are merged into the contract in name order. Receipts record what was installed. |
| `index.md`, `log.md` | `atlas init` (if missing, or with `--force`) | yes | Reserved names. Exempt from `not_just_links`. |
| `templates/` | `atlas init` copies `references/templates/*.md` from the skill | yes | Not walked as pages. |
| `staging/` | you, or an agent | usually no | The folder name comes from `structure.staging_dir` (default `staging`). Any file in it is the critical finding `no_answerable_in_staging`. |
| `*.raw.md`, `*.raw.blob` | `atlas ingest` only | yes | Envelopes are named `YYYY-MM-DD-SLUG-HASH8.raw.md`, where `HASH8` is the first eight hex digits of `content_hash`. A payload is `STEM.raw.blob` and an external extraction is `STEM.extracted.raw.blob`, in the envelope's folder. Never edited once committed (`RAW-MUTATED`). See [raw envelopes](/atlas/reference/page-types/#raw-envelopes). |
| `.atlas/receipts/YYYY/ULID.receipt.json` | `atlas ingest` | yes | One signed admission receipt per capture, at most 8192 bytes. `YYYY` is the UTC year of the receipt's `issued_at`. |
| `.atlas/redirects.yaml` | `atlas mv`, `atlas jdex migrate` | yes | `version: 1` plus `entries` with `from`, `to`, `moved_at`, `reason` (`archived`, `jdex-migration`, `renamed`, `restored`, `migration-rollback`). Never hand-edit. |
| `.atlas/jdex-migration/<id>.json`, `<id>.rollback.json` | `jdex migrate --apply` / `--rollback` | yes | Migration and rollback receipts. |
| JDex registry | you, then `jdex migrate --apply` | yes | Path set by `capabilities.jdex.registry`. Default `00 System/00.00 JDex/jdex.md`. |
| mesh fragments | you | yes | Any file named `mesh.fragment.json`, `mesh.partial.json`, `mesh-fragment.json` or `*.mesh.fragment.json` anywhere in the store, plus every `.json` file under `mesh/fragments/` or `mesh/partial/`. See [mesh fragments](#mesh-fragments). |
| `mesh.json` | `atlas compile` (not with `--dry-run`) | your choice | Written only when fragments exist and do not conflict. It is the store's merged fragment list, not the project's `atlas-mesh.json`. |
| `.atlas-upgrade.lock` | every contract or history writer | never | The store writer lock. A busy lock makes `ingest`, `mv`, `jdex migrate --apply`/`--publish` and `jdex archive --close` exit `5`, `jdex migrate --rollback` exit `3`, and `init`, `schema` and `memory-migrate` exit `2`. |
| `.atlas-index/` | nothing (legacy) | never | Legacy in-store recall index. Recall reads it read-only with a `legacy_index_location` warning; `atlas index build` writes the current index under `.atlas/indexes/`. Support will be removed in a future release. |

### Mesh fragments

A fragment lists other stores this store works with. It is a JSON object with an `atlases` (or `entries`, or `mesh`) list, a single entry object with an `id`, or a top-level array of entries. Each entry needs `id`, `root` and `access` (`read` or `read/write`), and may carry a `contribution` object.

```json
{
  "atlases": [
    {"id": "github.com/example-org/team-atlas", "root": "../team-atlas", "access": "read"},
    {"id": "github.com/example-org/platform-atlas", "root": "../platform-atlas", "access": "read/write"}
  ]
}
```

With that `mesh.partial.json` at the store root, compile prints `mesh: mesh.json` and writes the merged, id-sorted list:

```json
{
  "schema_version": "1.0",
  "atlases": [
    {
      "id": "github.com/example-org/platform-atlas",
      "root": "../platform-atlas",
      "access": "read/write"
    },
    {
      "id": "github.com/example-org/team-atlas",
      "root": "../team-atlas",
      "access": "read"
    }
  ],
  "consolidated_from": [
    "mesh.partial.json"
  ]
}
```

Two fragments that give the same `id` different values are the critical finding `mesh_conflict`, for example `conflict on 'access': mesh/fragments/team.json has 'read/write', mesh.partial.json has 'read'`. A malformed fragment or entry is `mesh_fragment` or `mesh_schema`, and then `mesh.json` is not rewritten.

### Reserved names

These are never treated as content:

| Rule | Paths |
| --- | --- |
| Compile does not walk them for pages | `.git`, `.atlas`, `.atlas-index`, `mesh`, `schema.d`, `templates` and the staging folder |
| `atlas mv` refuses to move them | the files `CONTRACT.json`, `index.md`, `log.md`, `atlas-mesh.json`, `.gitattributes` and `.gitignore`, and the folders `.git`, `.atlas`, `staging`, `schema.d`, `tasks`, `templates`, `.atlas-index` and `mesh` |
| JDex migration never moves them | the same reserved files and top-level folders |

`tasks/` is reserved because the optimise helper writes its task lists under that name (in its own `--out-dir`, outside the store).

## `.gitattributes`

When `capabilities.raw.enabled` is `true`, the store's root `.gitattributes` must contain these two lines **exactly**, including the three spaces after `*.raw.md`:

```text
*.raw.md   -filter -text
*.raw.blob filter=lfs diff=lfs merge=lfs -text
```

| Line | Why |
| --- | --- |
| `*.raw.md   -filter -text` | Envelopes are hashed byte for byte. No filter, and no line-ending normalisation, may ever rewrite them. |
| `*.raw.blob filter=lfs diff=lfs merge=lfs -text` | Payloads are stored in Git LFS: every commit holds the **pointer**. In the working tree, Atlas accepts either the pointer (with the object in `.git/lfs/objects/`) or the hydrated bytes after `git lfs pull`. Plain compile accepts hydrated bytes when Git tracks the pointer and the file has the pointer's size; `--verify-payloads`, ingest and `atlas evidence` hash them against the pointer. |

Compile and `atlas ingest` check both the literal lines and what `git check-attr` resolves for each raw path. A later rule that overrides either pattern is reported as `RAW-ATTRIBUTES`. Atlas does not add these lines for you. See [Evidence and LFS](/atlas/troubleshooting/evidence-and-lfs/#raw-attributes).

## The project

A project is the repository where you work and where stores are mounted. A standalone store is its own project.

```text
<project>/
├── atlas-mesh.json                          # mesh membership: which stores are mounted where
└── .atlas/
    ├── <host>/<org>/<repo>/                 # default mount path for a store
    ├── indexes/                             # derived, never committed
    │   ├── fts5/<atlas-id path>/            # recall index: current.json + generations/
    │   ├── nanograph/<atlas-id path>/       # optional graph engine index
    │   ├── tgrep/<atlas-id path>/           # optional tgrep engine index
    │   ├── graph/_mesh/, nanograph/_mesh/   # federated (mesh) indexes
    │   └── eligibility/<atlas-id path>/     # eligibility.json + page-cache.json (external project root)
    └── policy/<issuer>/fleet-policy.json    # last-known-good fleet policy cache, never committed
```

| Path | Written by | Notes |
| --- | --- | --- |
| `atlas-mesh.json` | `atlas mount`, `atlas store init` | Schema and fields: [atlas-mesh.json](/atlas/reference/atlas-mesh-json/). |
| `.atlas/<host>/<org>/<repo>/` | `atlas mount` | The default `path` of a mesh row. The store root inside it is `path/subpath`. |
| `.atlas/indexes/fts5/…` | `atlas compile` (when SCHEMA 2.0 recall is enabled), `atlas recall` | Immutable generations plus a `current.json` pointer. |
| `.atlas/indexes/<engine>/…` | `atlas index build`, compile's preferred-engine refresh | See [atlas index](/atlas/reference/cli/engine-index/). |
| `.atlas/indexes/eligibility/<atlas-id path>/eligibility.json`, `page-cache.json` | `atlas compile`, on every run that is not `--dry-run` and has no critical findings, including focused runs and stores without capabilities | Which pages recall and evidence may return. Lives in the external project root; see below. |
| `.atlas/policy/<issuer>/fleet-policy.json` | commands that load a live fleet policy with cache writes enabled | Trusted only when untracked. Lives in the external project root. See [Policy unknown](/atlas/troubleshooting/policy-unknown/). |

For a store that is mounted, the project is the folder that holds `atlas-mesh.json`. For a standalone store, it is the Git top level, or the store itself.

### Index locations

Engine indexes go under the **project root**. The eligibility manifest, its page cache and the fleet-policy cache go under the **external project root**, which is the project root unless that is the store itself, in which case it is the store's parent folder.

| Store setup | Project root and index id | Engine indexes | Eligibility and policy cache |
| --- | --- | --- | --- |
| Mounted: a row in the nearest ancestor `atlas-mesh.json` lists it | The folder holding `atlas-mesh.json`; the row's `id` | `PROJECT/.atlas/indexes/TYPE/ID/` | `PROJECT/.atlas/indexes/eligibility/ID/`, `PROJECT/.atlas/policy/` |
| Standalone, the store is its own Git top level | The store; the id comes from the `origin` URL, or `local/NAME-HASH8` | `STORE/.atlas/indexes/TYPE/ID/`, inside the store's working tree and kept out of commits by `.git/info/exclude` | `PARENT/.atlas/indexes/eligibility/ID/`, `PARENT/.atlas/policy/` |
| Standalone, inside a larger Git repository | That repository's top level; `local/NAME-HASH8` | `TOP/.atlas/indexes/TYPE/ID/` | `TOP/.atlas/indexes/eligibility/ID/`, `TOP/.atlas/policy/` |
| Standalone, not in Git | The store; `local/NAME-HASH8` | `STORE/.atlas/indexes/TYPE/ID/` | `PARENT/.atlas/…` |
| `ATLAS_INDEX_ROOT` set (absolute) | The override replaces the project root; the id is unchanged | `OVERRIDE/.atlas/indexes/TYPE/ID/` | `OVERRIDE/.atlas/…`, or the store's parent when the override is the store |

The eligibility id is the contract's `atlas_id` when it has one, otherwise the index id. Some consequences:

- The external project root must be writable, so a standalone store needs a writable parent folder.
- An `ATLAS_INDEX_ROOT` inside the store is refused for eligibility with `project root must be outside the store`, while engine indexes still use it.
- A symlinked `.atlas` or `.atlas/indexes` is refused, and so is an eligibility folder that Git tracks (`eligibility index directory is tracked by Git`).
- When the external project root differs from the project root, compile also adds the ignore rule in its repository; if it cannot, it refuses with `cannot keep eligibility manifest out of Git`.

Compile reports these refusals as the critical finding `recall_index`: `failed to publish eligibility manifest: …`.

### Ingest workspaces

`atlas ingest` stages each capture in a private folder **beside** the store, named `.atlas-ingest-` followed by a request digest, with mode `0700`. It holds the request, a checkpoint `manifest.json` and a private copy of the checkout, so the store's parent must be writable and have room for that copy. A finished ingest removes it, and so does a refusal before the capture is verified. Once a verified capture is saved there, the folder stays until the identical command completes; see [checkpoint and resume](/atlas/reference/cli/ingest/#checkpoint-and-resume). Recall and cross-reference scans skip folders named `.atlas-ingest-*`. Never commit or edit one.

### Git ignore rules

Compile and the policy loader add these lines to the local `.git/info/exclude`, never to a committed `.gitignore`:

```text
/.atlas/indexes/
/.atlas-index/
/.atlas/policy/
```

Compile reports each one it adds as an `info` finding (`atlas_indexes_ignored`, `atlas_index_ignored`). `atlas mv` and `atlas jdex` ignore these paths, and the lock file, when they check for a clean working tree.

## User-side files

These live on the host, outside every checkout, under the XDG base directories:

| Path | Purpose |
| --- | --- |
| `${XDG_CONFIG_HOME:-~/.config}/atlas/auth.json` | Host, backend, SSH and organisation records for `atlas auth` (`version: 1`). Token fields are refused. |
| `${XDG_CONFIG_HOME:-~/.config}/atlas/fleet-policy.binding.json` | The host fleet-policy binding, `{"source": "…", "digest": "sha256:…"}`. Overridden by `ATLAS_FLEET_POLICY` and `--fleet-policy`. |
| `${XDG_STATE_HOME:-~/.local/state}/atlas/fleet-policy-freshness/HASH.json` | When the last-known-good policy cache was written, for pinned bindings only. Must be absolute and outside the checkout. |
| `/etc/atlas-client/deployment.json` | The operator-owned [deployment configuration](/atlas/reference/deployment/): admission and checker pins, signers, raw grants, restricted-evidence grants. When this file exists, Atlas uses it and never falls back, even if it is invalid. |
| `${XDG_CONFIG_HOME:-~/.config}/atlas/deployment.json` | Per-user deployment configuration, read only when the system file does not exist. |

The binding and both deployment files, and every file a deployment names, must pass the [file safety rules](/atlas/reference/deployment/#file-safety-rules): absolute, non-symlink, outside every store, owned by root or you, and not group- or world-writable. Agents never create or edit them. See [Environment variables](/atlas/reference/environment/) for the variables that move these paths.

## The installed skill

With the APM `agent-skills` target, the skill is installed at `.agents/skills/atlas/` in the consuming project. The CLI is `scripts/atlas.py` in that folder, and these docs abbreviate it to `atlas`. The skill folder also holds `SKILL.md`, `references/` (including `references/templates/`, the source for `atlas init`) and `scripts/atlas_optimise.py`. The documentation site itself lives in the package's `.apm/` tree, which APM never installs.

## Related pages

- [The store contract](/atlas/concepts/store-contract/)
- [How Atlas works](/atlas/concepts/how-atlas-works/)
- [atlas init](/atlas/reference/cli/init/) and [atlas mount](/atlas/reference/cli/mount/)
- [Environment variables](/atlas/reference/environment/)

## Sources

- `scripts/atlas_cli/core/paths.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/core/raw.py`
- `scripts/atlas_cli/core/redirects.py`
- `scripts/atlas_cli/core/overlay.py`
- `scripts/atlas_cli/core/schema.py`
- `scripts/atlas_cli/core/mesh.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/core/index_location.py`
- `scripts/atlas_cli/core/recall_index.py`
- `scripts/atlas_cli/core/eligibility.py`
- `scripts/atlas_cli/core/fleet_policy.py`
- `scripts/atlas_cli/core/ignore_guard.py`
- `scripts/atlas_cli/core/deployment.py`
- `scripts/atlas_cli/core/ingest_workspace.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/core/authstore.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `references/paths/atlas-optimise.md`

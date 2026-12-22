---
title: Files and layout
description: Where every Atlas file lives — inside a store, in the project that mounts it, and on the user's host — and which paths are reserved, derived or never committed.
---

Atlas keeps its truth in plain files under Git. This page lists every file and folder that Atlas reads or writes, grouped by where it lives:

- **the store**: the folder with the contract file;
- **the project** that mounts one or more stores;
- **the user's host**, outside any checkout.

The same tree drives several rules. Compile skips reserved folders, `atlas mv` refuses to move them, and derived files are kept out of commits. For what the contract itself says, see [CONTRACT.json](/atlas/reference/contract/).

## The store

A store is any folder that holds exactly one root contract file. It is usually the root of its own Git repository, or a folder inside a mounted repository (see `subpath` in [atlas-mesh.json](/atlas/reference/atlas-mesh-json/)).

```text
<store>/
├── CONTRACT.json                  # the store contract (or legacy SCHEMA.json — never both)
├── schema.d/                      # contract overlays: <id>.json, with <id>.receipt.json
├── index.md                       # root index page
├── log.md                         # append-only change log page
├── templates/                     # page templates copied by atlas init
├── staging/                       # unpromoted material; must be empty for compile to pass
├── <your folders>/                # memory, gist and schema pages (*.md)
│   ├── 2026-12-01-meeting-87ec10d2.raw.md   # raw capture envelope (immutable)
│   └── 2026-12-01-scan-1a2b3c4d.raw.blob    # Git LFS pointer to a raw payload (immutable)
├── 00 System/00.00 JDex/jdex.md   # JDex registry (default capabilities.jdex.registry)
├── mesh/fragments/*.json          # optional mesh fragments
├── mesh.json                      # merged from fragments by compile
├── .gitattributes                 # must carry the raw lines when raw is enabled
├── .atlas/
│   ├── receipts/<year>/<ULID>.receipt.json  # signed admission receipts
│   ├── redirects.yaml                       # append-only move history
│   └── jdex-migration/<migration-id>.json   # migration receipt (+ .rollback.json)
└── .atlas-upgrade.lock            # present only while a writer runs
```

| Path | Written by | Committed | Notes |
| --- | --- | --- | --- |
| `CONTRACT.json` / `SCHEMA.json` | `atlas init`, `atlas schema`, `atlas memory-migrate`, `jdex migrate --apply` | yes | Exactly one must exist at the root. Both, or neither, is the critical finding `schema_present`. |
| `schema.d/<id>.json`, `<id>.receipt.json` | `atlas schema install` / `uninstall` / `upgrade` | yes | Overlays are merged into the contract in name order. Receipts record what was installed. |
| `index.md`, `log.md` | `atlas init` (if missing, or with `--force`) | yes | Reserved names. Exempt from `not_just_links`. |
| `templates/` | `atlas init` copies `references/templates/*.md` from the skill | yes | Not walked as pages. |
| `staging/` | you, or an agent | usually no | The folder name comes from `structure.staging_dir` (default `staging`). Any file in it is the critical finding `no_answerable_in_staging`. |
| `*.raw.md`, `*.raw.blob` | `atlas ingest` only | yes | Named `YYYY-MM-DD-<slug>-<hash8>`. Never edited after publication (`RAW-MUTATED`). |
| `.atlas/receipts/<year>/<ULID>.receipt.json` | `atlas ingest` | yes | One admission receipt per capture. |
| `.atlas/redirects.yaml` | `atlas mv`, `atlas jdex migrate` | yes | `version: 1` plus `entries` with `from`, `to`, `moved_at`, `reason` (`archived`, `jdex-migration`, `renamed`, `restored`, `migration-rollback`). Never hand-edit. |
| `.atlas/jdex-migration/<id>.json`, `<id>.rollback.json` | `jdex migrate --apply` / `--rollback` | yes | Migration and rollback receipts. |
| JDex registry | you, then `jdex migrate --apply` | yes | Path set by `capabilities.jdex.registry`. Default `00 System/00.00 JDex/jdex.md`. |
| `mesh.json` | `atlas compile` (not with `--dry-run`) | your choice | Written only when fragments exist and do not conflict. Fragments are `mesh.fragment.json`, `mesh-fragment.json`, `*.mesh.fragment.json`, or `mesh/fragments/*.json` / `mesh/partial/*.json`. |
| `.atlas-upgrade.lock` | every contract or history writer | never | The store writer lock. A busy lock makes `ingest`, `mv` and `jdex` exit `5`, and `init`, `schema` and `memory-migrate` exit `2`. |
| `.atlas-index/` | older releases | never | Legacy in-store recall index. Read-only, and support will be removed in a future release; new indexes live in the project. |

### Reserved names

These are never treated as content:

| Rule | Paths |
| --- | --- |
| Compile does not walk them for pages | `.git`, `.atlas`, `.atlas-index`, `mesh`, `schema.d`, `templates` and the staging folder |
| `atlas mv` refuses to move them | the files `CONTRACT.json`, `SCHEMA.json`, `index.md`, `log.md`, `atlas-mesh.json`, `.gitattributes` and `.gitignore`, and the folders `.git`, `.atlas`, `staging`, `schema.d`, `tasks`, `templates`, `.atlas-index` and `mesh` |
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
| `*.raw.blob filter=lfs diff=lfs merge=lfs -text` | Payloads are stored in Git LFS: every commit holds the **pointer**. In the working tree, Atlas accepts either the pointer (with the object in `.git/lfs/objects/`) or the hydrated bytes after `git lfs pull`, as long as they hash to the tracked pointer. |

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
    │   └── eligibility/<atlas-id path>/eligibility.json
    └── policy/<issuer>/fleet-policy.json    # last-known-good fleet policy cache, never committed
```

| Path | Written by | Notes |
| --- | --- | --- |
| `atlas-mesh.json` | `atlas mount`, `atlas store init` | Schema and fields: [atlas-mesh.json](/atlas/reference/atlas-mesh-json/). |
| `.atlas/<host>/<org>/<repo>/` | `atlas mount` | The default `path` of a mesh row. The store root inside it is `path/subpath`. |
| `.atlas/indexes/fts5/…` | `atlas compile` (when SCHEMA 2.0 recall is enabled), `atlas recall` | Immutable generations plus a `current.json` pointer. |
| `.atlas/indexes/<engine>/…` | `atlas index build`, compile's preferred-engine refresh | See [atlas index](/atlas/reference/cli/engine-index/). |
| `.atlas/indexes/eligibility/<atlas-id path>/eligibility.json` | `atlas compile` (contract 0.14.0 surfaces active) | Which pages may be returned by recall and evidence. |
| `.atlas/policy/<issuer>/fleet-policy.json` | any command that loads a live fleet policy | Trusted only when untracked. See [Policy unknown](/atlas/troubleshooting/policy-unknown/). |

For a store that is mounted, the project is the folder that holds `atlas-mesh.json`. For a standalone store, it is the Git top level, or the store itself.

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
| `${XDG_STATE_HOME:-~/.local/state}/atlas/fleet-policy-freshness/<sha256>.json` | When the last-known-good policy cache was written, for pinned bindings only. Must be absolute and outside the checkout. |

See [Environment variables](/atlas/reference/environment/) for the variables that move these paths.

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
- `scripts/atlas_cli/core/authstore.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `references/paths/atlas-optimise.md`

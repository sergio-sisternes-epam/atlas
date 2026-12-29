---
title: Organise stores
description: Choose between one store and a multi-store mesh, then lay out store roots, mounts, folders and atlas ids so they stay valid.
---

An Atlas *store* is a folder whose root holds exactly one contract file. New stores use `CONTRACT.json`; an older store may still carry a legacy contract file, which [Upgrade a store](/atlas/guides/upgrade-a-store/) migrates. A *project* is the Git repository you work in. It can mount one store or several, and it records each mount as a row in `atlas-mesh.json`. This guide covers when one store is enough, when to split, and how to lay out roots, mounts and folders so that `atlas compile` and `atlas recall` keep working.

For the model behind these choices, read [How Atlas works](/atlas/concepts/how-atlas-works/) and [Mesh and privacy](/atlas/concepts/mesh-and-privacy/).

## Single store or mesh

Start with one store. Split only when one of these is true:

| Reason to split | Why a separate store helps |
| --- | --- |
| Sensitivity | A store has one confidentiality posture. Raw evidence is admitted against the store's `capabilities.raw.security_domain`, and the fleet policy records one `confidentiality_boundary` per store. Restricted material that must never leave a boundary belongs in its own store. |
| Ownership | Each store has one steward and one review path. A team that needs to approve its own changes should own its own store. |
| Cadence | Store writers such as `atlas mv`, JDex migrations and `atlas ingest` take one writer lock per store (compile does not). Each store also has one review and publication path. Fast-moving notes should not queue behind a slow, curated reference store. |
| Audience | Mesh recall fuses several stores at query time, but each store is still read and ranked on its own. You can mount a store into many projects without copying it. |

Do **not** split simply to make folders. Folders, folder schemas and index pages organise one store. A mesh is for content with different owners, sensitivity or cadence.

## Day-one topology

Start with a **shared** store. `atlas store init` creates (or reuses) an orphan `atlas` branch on the project's own `origin` and mounts it at `.atlas/<id>/`. It is the default strategy of both the CLI and the Atlas skill's init path. A shared mount covers reading, recall, compile, authoring, `atlas mv` and coordinated JDex migration. The [Quickstart](/atlas/getting-started/quickstart/) explains how its walkthrough relates to this default.

Branch out only when you need something the default mount cannot do:

- **A dedicated repository** (`--strategy dedicated`) when several projects mount the same store or the store needs its own permissions. A dedicated store on `main` can run JDex migration only with `--local-only`.
- **A standalone, self-contained checkout** of the store's branch for raw evidence ingest. A mounted submodule cannot ingest.
- **A separate checkout for a migration**, if you prefer not to run JDex migration inside the project's mount. It must be on `atlas` and have an `origin`.

The matrix below shows exactly which operations each layout supports.

## Store topology capability matrix

Columns:

- **Embedded root.** The contract sits in a subfolder of a project repository, for example `atlas/`. The store has no Git repository of its own.
- **Shared submodule.** A mount of the `atlas` branch on the project's `origin`, created by `atlas store init`.
- **Dedicated submodule.** A mount of a separate store repository, usually on `main`.
- **Standalone clone.** The store repository cloned on its own: a real `.git` directory at the store root and no linked worktrees.

| Operation | Embedded root | Shared submodule (`atlas`) | Dedicated submodule (`main`) | Standalone clone |
| --- | --- | --- | --- | --- |
| Read, `atlas recall`, mesh recall | Yes | Yes | Yes | Yes |
| `atlas compile` | Yes | Yes | Yes | Yes |
| Author and commit pages | Yes, in the project repository | Yes. Commit and push in the mount, then commit the new gitlink in the project. | Yes, as for shared | Yes |
| `atlas mv` | No | Yes | Yes | Yes |
| `atlas ingest` | No | No | No | Yes |
| `atlas jdex migrate --dry-run` | No | Yes | Yes | Yes |
| `atlas jdex migrate --apply` (coordinated) | No | Yes | No; `--local-only` only | Only on `atlas` with `origin`; otherwise `--local-only` |
| `atlas jdex migrate --publish` | No | Yes | No | Only on `atlas` with `origin` |
| Publication branch | The project's own branches | `atlas` on the project's `origin` | The store repository's branch (`main` after `store init`) | The branch it tracks; trusted raw publication and JDex publication use `atlas` |
| Derived indexes | The enclosing work tree's `.atlas/indexes/`, under a `local/...` id unless a mesh row lists the store | The project's `.atlas/indexes/<type>/<mesh id>/` | As for shared | The clone's own `.atlas/indexes/<type>/<id>/`, with the id taken from `origin` |

What the cells mean:

- **`atlas mv` and `atlas jdex migrate`** need the store root to be the top of a Git repository with at least one commit. In an embedded root they refuse, for example `atlas mv needs the store root to be a Git repository with at least one commit` (exit `2`). `atlas mv` and JDex apply also need a clean working tree and the store's writer lock, and they commit locally only.
- **`atlas ingest`** needs a self-contained checkout. An embedded root fails the preflight with `RAW-ATTRIBUTES` (`raw ingestion needs the store to be a Git repository root`, exit `3`); a submodule (whose `.git` is a file) or a linked worktree is refused with `atomic ingest requires a self-contained Git checkout` (exit `4`). Ingest also needs `capabilities.raw` enabled, a deployment grant and Linux. It never pushes: a trusted publisher pushes `atlas`. See [Capture evidence](/atlas/guides/capture-evidence/).
- **Coordinated JDex apply** requires `origin`'s `atlas` branch to be at the plan's base revision, otherwise it stops with `remote atlas is not at baseline; reconcile publication before retrying` (exit `4`). **Publish** also requires the local `atlas` branch to be checked out (`publication requires the local atlas branch`), an `origin` (`publication requires origin`) and the current authoritative fleet policy. Coordinated apply also needs the deployment's `migration_holder`; see [Host deployment and trust](/atlas/reference/deployment/). Stores with the `confidential_local_only` boundary always use `--local-only` and are never published by the tool. See [JDex migration](/atlas/guides/jdex-migration/).
- **The shared branch ruleset.** When `atlas store init` could protect `atlas` on GitHub, pushes to it go through a pull request. On other hosts protect the branch yourself.
- **Derived indexes** belong to the consuming project, never to the store's history. Atlas adds them to the local `info/exclude` file so that they stay out of commits.

### Moving between columns

`atlas store rehost` moves a mounted store between the shared and dedicated columns. It removes the old mount, including its `.git/modules` directory, and it can reuse an existing `atlas` branch without moving any history. Before every rehost, follow the [rehost preflight](/atlas/reference/cli/store/#before-you-rehost): make an independent `git bundle` backup and check the destination's history. To recover from a bad rehost, clone that bundle (`git clone "$BACKUP" restored-store`) and push the branch you need to a remote you control.

To get a standalone clone for ingest, clone the store repository on its own. For a shared store, clone the project repository with `--branch atlas --single-branch`. Never run ingest inside the project's mount.

## Step 1: Pick the storage strategy

`atlas store init` bootstraps a store and mounts it in the current project. It never creates a host repository.

| Strategy | Where history lives | When to use |
| --- | --- | --- |
| `shared` (default) | An orphan `atlas` branch on the consumer repository's own `origin` | One project, one team, and you want the store next to the code without a second repository. |
| `dedicated` | A separate repository, which must already exist, given with `--remote` | Several projects mount the same store, or the store needs its own permissions. |

```bash
# shared: orphan branch "atlas" on this repository's origin
atlas store init --strategy shared

# dedicated: the remote must already exist; Atlas never creates it
atlas store init --strategy dedicated --remote https://github.com/example-org/example-atlas.git
```

For `shared`, what happens depends on the branch that already exists:

- **No `atlas` branch.** Atlas creates an empty orphan `atlas` branch, pushes it, mounts it, runs `atlas init` in the mount, commits `Initialize Atlas SCHEMA` and pushes that commit.
- **An `atlas` branch with a contract file.** Atlas reuses it as it is and only mounts it.
- **An `atlas` branch without a contract file.** Atlas refuses (exit `2`) and never populates it.

A failed push is only a warning, so a command that exits `0` may still have left the branch unpushed. After a successful push, Atlas asks GitHub to protect `atlas` with a ruleset, but only for `github.com` or `*.ghe.com` remotes with the `gh` CLI installed; everywhere else it warns. Read every warning, and check the branch on the host.

Both strategies leave the project with uncommitted changes: the submodule, `.gitmodules` and `atlas-mesh.json`. Review and commit them. A dedicated init also leaves its contract commit unpushed in the mount. Options, exact messages and output are in [atlas store](/atlas/reference/cli/store/).

You can move a store's history between strategies later with `atlas store rehost --destination-strategy shared|dedicated`. It moves history only, does not import pages, and removes the old mount, so run its preflight first (see [Moving between columns](#moving-between-columns)).

:::note
If you already have a store, mount it instead of creating a new one. Mounting is covered next.
:::

## Step 2: Mount existing stores

`atlas mount` adds a store to the project as a Git submodule. By default it goes in `.atlas/<host>/<org>/<repo>/`, which is the store's atlas id used as a path.

```bash
atlas mount https://github.com/example-org/example-atlas.git
atlas mount https://github.com/example-org/example-atlas.git --ref atlas
atlas mount git@github.com:example-org/example-atlas.git --ssh --target .atlas/github.com/example-org/example-atlas
```

| Option | Value | Default | Meaning |
| --- | --- | --- | --- |
| `--ref` | branch or tag | remote default | Ref to check out. Shared stores use `atlas`. |
| `--target` | path | `.atlas/<id>/` | Mount path. It must be inside the active Git repository. |
| `--ssh` | flag | off | Use an SSH remote. |
| `--cwd` | path | current directory | Project directory. |
| `--json` | flag | off | Machine-readable output. |

How mounting behaves:

- **Empty remote.** If the remote is empty, Atlas makes a local bootstrap commit so the mount has a store root.
- **Missing ref.** If the remote has content but not the requested ref, the mount fails.
- **Failed mount.** A failed mount is rolled back.
- **Remount.** Remounting keeps the row's existing `strategy`. A row with no `strategy` is treated as `dedicated`.
- **Shared stores in the same repository.** Mounting a shared store from the same repository duplicates the object store on a recursive clone. Atlas accepts this cost.

:::caution
Never write a store into the installed skill package, for example `references/atlas` inside `.agents/skills/atlas`. Package updates replace that tree. Mount stores into the consuming project instead.
:::

## Step 3: Read the mesh rows

Both `atlas store init` and `atlas mount` add or replace one row in `atlas-mesh.json` at the project root. Rows are written under a mesh lock, and a row's existing `recall` and `mesh_member` keys are kept.

```json
{
  "version": 1,
  "stores": [
    {
      "id": "github.com/example-org/example-atlas",
      "ref": "atlas",
      "path": ".atlas/github.com/example-org/example-atlas",
      "subpath": "",
      "strategy": "shared"
    },
    {
      "id": "example.org/test-owner/test-store",
      "ref": "main",
      "path": ".atlas/example.org/test-owner/test-store",
      "subpath": "",
      "strategy": "dedicated",
      "mesh_member": false
    }
  ],
  "recall": {
    "scope": "store",
    "rrf_k": 60
  }
}
```

| Field | Meaning |
| --- | --- |
| `id` | Canonical atlas id, `host/org/repo`. Required, and unique within the file. |
| `ref` | Branch or tag that is checked out. A `shared` row must use `ref: "atlas"`. Any other value is an error: `strategy shared requires ref atlas`. |
| `path` | Mount path, relative to the project root. |
| `subpath` | Where the contract sits inside the mount. Atlas infers `""` when the contract is at the mount root. It infers `atlas` or `references/atlas` for embedded stores. |
| `strategy` | `shared` or `dedicated`. If missing, the row is treated as `dedicated`. |
| `mesh_member` | Optional boolean, default `true`. If `false`, the store is left out of mesh scope entirely: it is never read, projected or searched there. |
| `recall` | Optional per-row `{ "engine": "grep" \| "bm25" \| "nanograph" }`. `scope` and `rrf_k` are allowed only in the top-level `recall` block. |

Rows must not carry credential-like fields. `token`, `pat`, `password`, `secret` and `credential` are all rejected. The full schema is in [atlas-mesh.json](/atlas/reference/atlas-mesh-json/).

## Step 4: Choose the store root

The store root is the folder that holds the store's contract file. Pass it with `--root` (the default is the current directory):

- **Dedicated repository.** The root is the repository root (`subpath: ""`).
- **Shared branch.** The root is the `atlas` branch checkout at `.atlas/<id>/`.
- **Embedded store.** The contract sits in a subfolder such as `atlas/` or `references/atlas/`. Point `--root`, and the CI `ATLAS_ROOT` or `root` input, at that folder. CI refuses a root that does not hold exactly one contract file. An embedded root cannot run `atlas mv`, JDex migration or ingest; see the [matrix](#store-topology-capability-matrix).

To create a contract in an empty folder, run `atlas init`. It writes `CONTRACT.json`, a `templates/` folder with the default page templates, a root `index.md` and a `log.md`:

```bash
mkdir -p atlas && atlas init --root atlas
atlas compile --root atlas
```

A fresh contract carries the [base stamp](/atlas/reference/contract/#atlas_release-stamps) in `atlas_release` and `schema_version: "1.0"`. It takes `atlas_id` from the folder name, so set the real `host/org/repo` id before you share the store. `atlas store init` stamps the id for you.

## Step 5: Lay out folders

Inside one store, organise by topic folders. Each folder that holds concept pages needs an `index.md`, otherwise compile warns with `[index_md_present] <folder>: folder has concept pages but no index.md`. The recommended shape for a topic folder is:

```text
retries/
  index.md                     # cues the folder schema and its pages
  retries.schema.md            # type: schema — cues the gists in this folder
  backoff.gist.md              # type: gist — short, recall-friendly summary
  backoff-ceiling.memory.md    # type: memory — the durable claim, with provenance
decisions/
  index.md
  retry-delays.memory.md       # type: decision
staging/                       # inbound material only; must be empty before green
```

`compile.structure.mode` in `CONTRACT.json` controls how strictly compile enforces the folder structure:

| Mode | Effect |
| --- | --- |
| `off` | Default for new stores. No structure findings. |
| `warn` | Structure problems such as `schema_cue_claim` are warnings. |
| `error` | The same problems are critical. |

Any other value is a critical `structure_mode` finding. There is no CLI writer for this key, and agents must not hand-edit it. Change it in a reviewed commit by the store steward. For the page types themselves, see [Author knowledge](/atlas/guides/author-knowledge/) and [Page types](/atlas/reference/page-types/).

## Step 6: Get atlas ids right

An atlas id is always `host/org/repo`. `atlas id` normalises any Git URL, SSH remote or `atlas://` URI into one:

```bash
atlas id https://GitHub.com/example-org/example-atlas/
atlas id git@github.com:example-org/example-atlas.git
atlas id atlas://github.com/example-org/example-atlas/notes/a.md#h
```

```text
github.com/example-org/example-atlas
github.com/example-org/example-atlas
github.com/example-org/example-atlas
notes/a.md
```

The rules, from `scripts/atlas_cli/core/identity.py`:

- **Host.** The host is lower-cased (ASCII only), and a leading `www.` is dropped.
- **Ports.** Ports other than 80, 443 and 22 are kept in the host.
- **Org and repo.** Their case is preserved, and a trailing `.git` on the repo is removed.
- **Extra segments.** Segments after `org/repo` become the in-store path. A `#fragment` is kept apart.
- **Too short.** A pointer without both org and repo is rejected with `atlas id: need org and repo` (exit 2).

Mesh rows must use the canonical form. A non-canonical id gives the error `stores[i] id is not canonical: <id>`. If two rows normalise to the same id, the file is rejected as a duplicate.

## Step 7: Check the layout

Resolve the store id to its mount root first, stop if it does not resolve, and then pass the quoted path on:

```bash
set -euo pipefail
store="$(atlas resolve github.com/example-org/example-atlas)"
test -n "$store"
atlas compile --root "$store"
atlas index status
```

`atlas resolve` maps an id to its mount root through the mesh row's `path` and `subpath`. It looks up live files only; it does not follow redirects or historical addresses. `atlas index status` lists every mesh row with a `MOUNTED` column and the effective recall engine. In mesh recall, a row whose mount is missing is reported as `unmounted` and is never read. To search several stores at once, continue with [Federated recall](/atlas/guides/federated-recall/).

## Sources

- `scripts/atlas_cli/commands/storecmd.py`
- `scripts/atlas_cli/core/gitops.py`
- `scripts/atlas_cli/core/github_driver.py`
- `scripts/atlas_cli/commands/mount.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/core/ingest_workspace.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/core/index_location.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/schemas/atlas-mesh.schema.json`
- `scripts/atlas_cli/core/identity.py`
- `scripts/atlas_cli/commands/validate.py`
- `references/paths/init.md`
- `references/paths/mount.md`
- `references/paths/migrate.md`
- `references/ci/github-actions.compile.yml`
- `SKILL.md`

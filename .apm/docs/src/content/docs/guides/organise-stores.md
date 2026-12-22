---
title: Organise stores
description: Choose between one store and a multi-store mesh, then lay out store roots, mounts, folders and atlas ids so they stay valid.
---

An Atlas *store* is a folder whose root holds exactly one `CONTRACT.json` (or a legacy `SCHEMA.json`). A *project* is the Git repository you work in. It can mount one store or several, and it records each mount as a row in `atlas-mesh.json`. This guide covers when one store is enough, when to split, and how to lay out roots, mounts and folders so that `atlas compile` and `atlas recall` keep working.

For the model behind these choices, read [How Atlas works](/atlas/concepts/how-atlas-works/) and [Mesh and privacy](/atlas/concepts/mesh-and-privacy/).

## Single store or mesh

Start with one store. Split only when one of these is true:

| Reason to split | Why a separate store helps |
| --- | --- |
| Sensitivity | A store has one confidentiality posture. Raw evidence is admitted against the store's `capabilities.raw.security_domain`, and the fleet policy records one `confidentiality_boundary` per store. Restricted material that must never leave a boundary belongs in its own store. |
| Ownership | Each store has one steward and one review path. A team that needs to approve its own changes should own its own store. |
| Cadence | Compile gates, JDex migrations and `atlas mv` all take a writer lock on one store. Fast-moving notes should not block a slow, curated reference store. |
| Audience | Mesh recall fuses several stores at query time, but each store is still read and ranked on its own. You can mount a store into many projects without copying it. |

Do **not** split simply to make folders. Folders, folder schemas and index pages organise one store. A mesh is for content with different owners, sensitivity or cadence.

## Step 1: Pick the storage strategy

`atlas store init` bootstraps a store and mounts it in the current project. It never creates a host repository.

| Strategy | Where history lives | When to use |
| --- | --- | --- |
| `shared` (default) | An orphan `atlas` branch on the consumer repository's own `origin` | One project, one team, and you want the store next to the code without a second repository. |
| `dedicated` | A separate, already existing repository given with `--remote` | Several projects mount the same store, or the store needs its own permissions. |

```bash
# shared: orphan branch "atlas" on this repository's origin
atlas store init --strategy shared

# dedicated: the remote must already exist; Atlas never creates it
atlas store init --strategy dedicated --remote https://github.com/example-org/example-atlas.git
```

For `shared`, Atlas creates the orphan `atlas` branch and runs `atlas init` on it. It commits `Initialize Atlas SCHEMA`, pushes the branch and then asks GitHub to protect it with a ruleset. On self-hosted hosts the ruleset step only warns.

| Option | Value | Default | Meaning |
| --- | --- | --- | --- |
| `--strategy` | `shared` or `dedicated` | `shared` | Storage strategy. |
| `--remote` | Git URL | consumer `origin` (shared) | Required for `dedicated`. It must already exist. |
| `--ssh` | flag | off | Use an SSH remote. |
| `--cwd` | path | current directory | Project directory. |
| `--schema-version` | `1.0` or `2.0` | `1.0` | Envelope version of the new contract. |
| `--json` | flag | off | Machine-readable output. |

You can move a store's history between strategies later with `atlas store rehost --destination-strategy shared|dedicated`. It moves history only and does not import pages. See [atlas store](/atlas/reference/cli/store/).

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

The store root is the folder that holds `CONTRACT.json`. Pass it with `--root` (the default is the current directory):

- **Dedicated repository.** The root is the repository root (`subpath: ""`).
- **Shared branch.** The root is the `atlas` branch checkout at `.atlas/<id>/`.
- **Embedded store.** The contract sits in a subfolder such as `atlas/` or `references/atlas/`. Point `--root`, and the CI `ATLAS_ROOT` or `root` input, at that folder. CI refuses a root that does not hold exactly one of `SCHEMA.json` or `CONTRACT.json`.

To create a contract in an empty folder, run `atlas init`. It writes `CONTRACT.json`, a `templates/` folder with the default page templates, a root `index.md` and a `log.md`:

```bash
mkdir -p atlas && atlas init --root atlas
atlas compile --root atlas
```

A fresh contract is stamped `atlas_release: "0.13.0"` with `schema_version: "1.0"`. It takes `atlas_id` from the folder name, so set the real `host/org/repo` id before you share the store. `atlas store init` stamps the id for you.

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

```bash
atlas compile --root .atlas/github.com/example-org/example-atlas
atlas resolve github.com/example-org/example-atlas
atlas index status
```

`atlas resolve` maps an id to its mount root. `atlas index status` lists every mesh row with a `MOUNTED` column and the effective recall engine. In mesh recall, a row whose mount is missing is reported as `unmounted` and is never read. To search several stores at once, continue with [Federated recall](/atlas/guides/federated-recall/).

## Sources

- `scripts/atlas_cli/commands/storecmd.py`
- `scripts/atlas_cli/commands/mount.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/schemas/atlas-mesh.schema.json`
- `scripts/atlas_cli/core/identity.py`
- `scripts/atlas_cli/commands/validate.py`
- `references/paths/init.md`
- `references/paths/mount.md`
- `references/ci/github-actions.compile.yml`
- `SKILL.md`

---
title: atlas store
description: Bootstrap a store with the shared or dedicated storage strategy, or move a store's history between the two.
---

`atlas store` manages *where* a store's Git history lives. A **shared** store lives on an orphan branch named `atlas` in the consumer project's own repository. A **dedicated** store lives in a separate repository that already exists. Both are mounted as a Git submodule under `.atlas/<atlas-id>/` and recorded as a row in the project's `atlas-mesh.json`. Neither verb ever creates a repository on the Git host. See [Organise stores](/atlas/guides/organise-stores/) for choosing a strategy, and the [store topology capability matrix](/atlas/guides/organise-stores/#store-topology-capability-matrix) for what each layout supports.

## Synopsis

```text
atlas store init [--strategy shared|dedicated] [--remote URL] [--ssh] [--cwd PROJECT] [--schema-version V] [--json]
atlas store rehost --destination-strategy shared|dedicated [--remote URL] [--id ATLAS_ID] [--ssh] [--cwd PROJECT] [--json]
```

## atlas store init

Bootstrap a store and mount it. The default strategy is shared. It never creates a host repository.

### Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--strategy` | `shared` or `dedicated` | `shared` | Storage strategy (case-insensitive). |
| `--remote` | Git URL | — | Shared: used only when the consumer repository has no `origin`; when `origin` exists it wins and `--remote` is ignored. Dedicated: required; the existing store repository. |
| `--ssh` | flag | off | Use an SSH remote. |
| `--cwd` | path | current directory | Project directory (its Git root is used). |
| `--json` | flag | off | Machine-readable output. |
| `--schema-version` | text | `1.0` | Passed to the internal `atlas init`. |
| `--help` | flag | | Show help and exit. |

### Behaviour

Both strategies require `git` on `PATH` and a Git repository at or above `--cwd`.

**Shared** (`--strategy shared`):

1. Derives the atlas id from the consumer's `origin` URL (or `--remote` when there is no `origin`), with any `user:password@` userinfo redacted.
2. Finds a branch named `atlas`: a local branch first, otherwise one fetched from the remote.
   - **Reused.** An existing branch is reused only when its tree holds exactly one contract file at the root (`CONTRACT.json`, or a legacy contract file; see [Upgrade a store](/atlas/guides/upgrade-a-store/)). `branch_status` is `reused`, and no history is pushed.
   - **Refused.** An existing branch without a contract file fails closed with `atlas store: branch atlas exists but is not an Atlas root (...)` (exit `2`). Atlas never populates it.
   - **Created.** With no branch anywhere, Atlas creates an **empty orphan branch** whose only commit is `Initialize empty Atlas mount`. It is never a copy of your default branch.
3. If the branch was just created, it **pushes** the empty branch before anything else, so that a later branch ruleset cannot block the first push. A non-fast-forward refusal exits `2`. Any other push failure is only a warning, and the command carries on, so the mount in the next step can still fail because the branch is not on the remote.
4. Mounts the branch as a submodule at `.atlas/<atlas-id>/` (through [`atlas mount`](/atlas/reference/cli/mount/)) and attaches the checkout to `atlas`.
5. If the mount has no contract file, runs `atlas init` silently, restamps `atlas_id` with the real id, commits `Initialize Atlas SCHEMA` and **pushes** that commit. A failed push is a warning, and it also skips step 6.
6. Asks GitHub to protect the branch, but only when the contract commit was pushed in step 5 or the reused branch already had a contract. Protection needs a `github.com` or `*.ghe.com` remote and the `gh` CLI on `PATH`. It creates a ruleset named `atlas-no-direct-push` on `refs/heads/atlas`: pull request required, deletion and non-fast-forward blocked. In every other case it warns and continues. Protection is never guaranteed, so check the branch settings on the host.
7. Upserts the mesh row `{id, ref: "atlas", path, subpath, strategy: "shared"}` in `atlas-mesh.json`. An empty `subpath` is omitted.

**Dedicated** (`--strategy dedicated --remote URL`):

1. Mounts the existing remote at `.atlas/<atlas-id>/`.
2. If the checkout has no contract file, runs `atlas init`, restamps `atlas_id` and commits `Initialize Atlas SCHEMA` locally. It does **not** push this commit; push it from the mount through the store's normal review path.
3. Upserts the mesh row with `strategy: "dedicated"` and the landed branch (usually `main`) as `ref`.

Every push is fast-forward only. Atlas lists the destination head, and if that head is not an ancestor of what would be pushed it refuses with `destination is not a fast-forward of this history; refuse to rewrite` (exit `2`).

Neither strategy commits in the consumer project. Real output of a shared init on a self-hosted remote:

```text
$ atlas store init
atlas store init: github driver skipped: self-hosted git has no Atlas ruleset; protect branch 'atlas' on the server if you can
<project>/.atlas/example.org/example-org/app
$ git status --short
AM .atlas/example.org/example-org/app
A  .gitmodules
?? atlas-mesh.json
```

Review and commit `.gitmodules`, the new gitlink and `atlas-mesh.json` in the consumer project.

:::caution
Shared `store init` pushes to the consumer repository's remote (the new `atlas` branch and the first contract commit) and may create a branch ruleset on GitHub. Run it only where you are allowed to push.
:::

## atlas store rehost

Move a mounted store between shared and dedicated hosting. It does not import pages. Rehost **removes the previous mount**, and in one case it does so without moving any history, so always run the [preflight](#before-you-rehost) first.

### Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--destination-strategy` | `shared` or `dedicated` | — (required) | Target strategy. Must differ from the source row's strategy, otherwise `source and destination strategy are both shared` (or `dedicated`). |
| `--remote` | Git URL | — | Existing dedicated remote. Required when the destination is dedicated. |
| `--id` | atlas id | sole mesh row | Source store id. Required when the mesh does not have exactly one store. |
| `--ssh` | flag | off | Use SSH. |
| `--cwd` | path | current directory | Project directory. |
| `--json` | flag | off | Machine-readable output. |
| `--help` | flag | | Show help and exit. |

A source row without `strategy` counts as **dedicated**.

### Branch reuse versus history transfer

Whether history moves depends on what the destination already holds:

| Destination | Destination state | History transfer | Outcome |
|---|---|---|---|
| shared (needs `origin` on the consumer) | No `atlas` branch, locally or on `origin` | Pushes the source's **current branch** to `origin` `atlas`, fast-forward only | The new mount holds the source history. |
| shared | An `atlas` branch with a contract file | **None** | The new mount holds the branch's existing content. The source history is not moved, yet the source mount is still removed. |
| shared | An `atlas` branch without a contract file | — | Refused, exit `2`. Nothing is removed. |
| dedicated | Empty, or the branch is an ancestor of the source | Pushes the source's current branch. A source on `atlas` or a detached head lands on `main`; any other branch keeps its name. | The new mount holds the source history. |
| dedicated | Unrelated or newer history | — | Refused with `destination is not a fast-forward of this history; refuse to rewrite` (exit `2`). Nothing is removed. |

After the transfer or reuse, rehost:

1. Mounts the destination at `.atlas/<destination-id>/`. For a shared destination the id is the consumer's own id.
2. Removes the previous submodule: `git submodule deinit -f`, `git rm -f`, then deletes its `.git/modules/<path>` directory. Uncommitted changes, stashes, unpushed commits and every other local branch in the old mount are deleted with it.
3. Replaces the source mesh row with a row for the destination id. The contract's `atlas_id` is **not** restamped.
4. For a shared destination, runs the same GitHub ruleset step as `store init`, with the same conditions and warnings.
5. Leaves the old remote branch untouched and leaves the consumer project changes uncommitted.

Only the current branch's committed history moves. Tags, other branches and stashes do not. If a step fails after the new mount exists (for example while removing the old submodule or writing the mesh row), both mounts may remain; read `git status` before you retry.

It moves Git history only. It does not copy pages into another store; use [`atlas migrate`](/atlas/reference/cli/migrate-and-promote/) for staging imports.

### Before you rehost

:::danger[Make an independent backup first]
Committing or stashing inside the old mount is not enough: rehost deletes the old mount's Git directory. Take a backup that lives outside the project, and check the destination history, before every rehost.
:::

```bash
set -euo pipefail
store="$(atlas resolve github.com/example-org/example-atlas)"
test -n "$store"

# 1. The source must be clean; note the branch and tip that rehost will push.
test -z "$(git -C "$store" status --porcelain)"
git -C "$store" branch --show-current
TIP="$(git -C "$store" rev-parse HEAD)"

# 2. Independent backup of every ref (branches, tags, stash), kept outside the project.
BACKUP="$HOME/atlas-rehost-backup.bundle"
git -C "$store" bundle create "$BACKUP" --all
git -C "$store" bundle verify "$BACKUP"

# 3a. Shared destination: both commands must print nothing for history to move.
git ls-remote --heads origin atlas
git branch --list atlas

# 3b. Dedicated destination: expect no heads, or a branch that the source tip already contains.
DEST=https://github.com/example-org/example-atlas-dedicated.git
git ls-remote --heads "$DEST"
```

If step 3a prints a branch, rehost to shared will **not** transfer your history. Either publish the store's history to that branch through its normal review path first, or choose a different destination.

### After you rehost

In the same shell as the preflight:

```bash
# The destination id; for a shared destination it is the consumer project's own id.
NEW_ID=github.com/example-org/example-atlas-dedicated
new_root="$(atlas resolve "$NEW_ID")"
test -n "$new_root"
atlas compile --root "$new_root"
git -C "$new_root" merge-base --is-ancestor "$TIP" HEAD
git status --short
```

Compile must exit `0`, and `merge-base` must succeed, which proves that the new mount contains the tip you backed up. Then commit `.gitmodules`, the removed and added gitlinks and `atlas-mesh.json` in the consumer project. Keep the backup bundle until the new location has been reviewed. When moving back from shared to dedicated, leave the `atlas` branch ruleset in place.

## Output

Text output prints the mount path (or the id). Warnings go to stderr prefixed `atlas store init:` or `atlas store rehost:`; errors are printed as `atlas store: <message>`.

| Verb | `--json` success keys |
|---|---|
| `store init` (shared) | `ok`, `strategy`, `id`, `ref`, `path`, `branch_status` (`created` or `reused`), `schema` (true when a contract was created), `warnings` |
| `store init` (dedicated) | `ok`, `strategy`, `id`, `ref`, `path`, `schema`, `warnings` |
| `store rehost` | `ok`, `strategy`, `id`, `from`, `path`, `warnings` |

Failures print `{"ok": false, "error": "..."}`. `warnings` may include the mesh-writer item `atlas_mesh_lock_ignore_failed`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Store bootstrapped or rehosted, possibly with warnings. A warning can mean that a push failed or that the branch is not protected; read it before relying on the remote. |
| `2` | Any failure: `git` missing, no Git repository, missing `--remote`, unparseable id, branch exists without a contract, non-fast-forward push refused, mount or mesh write failed, same source and destination strategy. |

## Examples

```bash
# Shared store on this project's own repository (atlas branch)
atlas store init --json

# Dedicated store in an existing, empty repository
atlas store init --strategy dedicated --remote https://github.com/example-org/example-atlas.git

# Move the sole shared store into a dedicated repository (run the preflight first)
atlas store rehost --destination-strategy dedicated --remote https://github.com/example-org/example-atlas.git
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/storecmd.py`
- `scripts/atlas_cli/commands/mount.py`
- `scripts/atlas_cli/core/gitops.py`
- `scripts/atlas_cli/core/github_driver.py`
- `scripts/atlas_cli/core/meshfile.py`
- `references/paths/init.md`
- `references/paths/migrate.md`
- `CHANGELOG.md`

---
title: atlas store
description: Bootstrap a store with the shared or dedicated storage strategy, or move a store's history between the two.
---

`atlas store` manages *where* a store's Git history lives. A **shared** store lives on an orphan branch named `atlas` in the consumer project's own repository; a **dedicated** store lives in a separate, already-existing repository. Both are mounted as a Git submodule under `.atlas/<atlas-id>/` and recorded as a row in the project's `atlas-mesh.json`. Neither verb ever creates a repository on the Git host. See [Organise stores](/atlas/guides/organise-stores/) for choosing a strategy.

## Synopsis

```bash
atlas store init [--strategy shared|dedicated] [--remote <url>] [--ssh] [--cwd <project>] [--schema-version <v>] [--json]
atlas store rehost --destination-strategy shared|dedicated [--remote <url>] [--id <atlas-id>] [--ssh] [--cwd <project>] [--json]
```

## atlas store init

Bootstrap a store. The default strategy is shared. Never creates a host repo.

### Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--strategy` | `shared` or `dedicated` | `shared` | Storage strategy (case-insensitive). |
| `--remote` | git URL | — | Shared: defaults to the consumer's `origin`. Dedicated: required; the existing store repository. |
| `--ssh` | flag | off | Use an SSH remote. |
| `--cwd` | path | current directory | Project directory (its Git root is used). |
| `--json` | flag | off | Machine-readable output. |
| `--schema-version` | text | `1.0` | Passed to the internal `atlas init`. |
| `--help` | flag | | Show help and exit. |

### Behaviour

Both strategies require `git` on `PATH` and a Git repository at or above `--cwd`.

**Shared** (`--strategy shared`):

1. Derives the atlas id from the consumer's `origin` URL (or `--remote` if there is no origin), with any `user:password@` userinfo redacted.
2. Ensures a local branch `atlas`: fetches it from the remote if it exists there; reuses it only if its tree contains `SCHEMA.json` or `CONTRACT.json` at the root; otherwise creates an **empty orphan branch** (never a copy of your default branch). An existing `atlas` branch without a contract file fails closed.
3. If the branch was just created, **pushes** the empty `atlas` branch to the remote before anything else, so a later branch ruleset cannot block the first push.
4. Mounts the branch as a submodule at `.atlas/<atlas-id>/` (via [`atlas mount`](/atlas/reference/cli/mount/)) and attaches the checkout to `atlas`.
5. If the mount has no contract file, runs `atlas init` silently, restamps `atlas_id` with the real id, commits `Initialize Atlas SCHEMA` and **pushes** it.
6. On `github.com` or `*.ghe.com` with the `gh` CLI available, creates a ruleset named `atlas-no-direct-push` on `refs/heads/atlas` (pull request required, deletion and non-fast-forward blocked). On self-hosted hosts or without `gh`, it warns and continues.
7. Upserts the mesh row `{id, ref: "atlas", path, subpath, strategy: "shared"}` in `atlas-mesh.json`.

**Dedicated** (`--strategy dedicated --remote <url>`):

1. Mounts the existing remote at `.atlas/<atlas-id>/`.
2. If the checkout has no contract file, runs `atlas init`, restamps `atlas_id` and commits `Initialize Atlas SCHEMA` locally. It does **not** push this commit.
3. Upserts the mesh row with `strategy: "dedicated"` and the landed branch as `ref`.

Every push is fast-forward only: Atlas lists the destination head, and if it is not an ancestor of what would be pushed it refuses with "destination is not a fast-forward of this history; refuse to rewrite". A failed push of the empty branch or the contract commit becomes a warning (the command still exits `0`); a non-fast-forward refusal exits `2`.

:::caution
Shared `store init` pushes to the consumer repository's remote (the new `atlas` branch and the first contract commit) and may create a branch ruleset on GitHub. Run it only where you are allowed to push.
:::

## atlas store rehost

Move store history between shared and dedicated. Does not import pages.

### Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--destination-strategy` | `shared` or `dedicated` | — (required) | Target strategy. Must differ from the source row's strategy. |
| `--remote` | git URL | — | Existing dedicated remote; required when the destination is dedicated. |
| `--id` | atlas id | sole mesh row | Source store id; required when the mesh does not have exactly one store. |
| `--ssh` | flag | off | Use SSH. |
| `--cwd` | path | current directory | Project directory. |
| `--json` | flag | off | Machine-readable output. |
| `--help` | flag | | Show help and exit. |

### Behaviour

- A source row without `strategy` counts as **dedicated**.
- **To shared:** requires `origin` on the consumer. Ensures the `atlas` branch; if it is new or has no contract file, **pushes** the source store's history to the consumer's `atlas` branch (fast-forward only) and fetches it back. Mounts the new location, removes the old submodule and its mesh row, applies the GitHub ruleset, and upserts the shared row.
- **To dedicated:** **pushes** the source history to `--remote` (a source on `atlas` lands on `main`; otherwise the same branch name), mounts the remote, removes the old submodule and mesh row, and upserts a dedicated row.
- It moves Git history only. It does not copy pages into another store; use [`atlas migrate`](/atlas/reference/cli/migrate-and-promote/) for staging imports.

:::caution
`rehost` pushes history to a remote and removes the previous submodule from the consumer project. Commit or stash outstanding work first.
:::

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
| `0` | Store bootstrapped or rehosted (possibly with warnings). |
| `2` | Any failure: `git` missing, no Git repository, missing `--remote`, unparseable id, branch exists without a contract, non-fast-forward push refused, mount or mesh write failed, same source and destination strategy. |

## Examples

```bash
# Shared store on this project's own repository (atlas branch)
atlas store init --json

# Dedicated store in an existing, empty repository
atlas store init --strategy dedicated --remote https://github.com/example-org/example-atlas.git

# Move the sole shared store into a dedicated repository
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
- `CHANGELOG.md`

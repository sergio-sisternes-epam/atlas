---
title: atlas mount
description: Mount a git-backed Atlas into the active repository as a submodule and record it in atlas-mesh.json.
---

`atlas mount` makes another Atlas store available inside your project. It adds the store's repository as a Git submodule — by default at `.atlas/<host>/<org>/<repo>/` — and upserts a row in the project-root `atlas-mesh.json` catalogue. Mounting is idempotent ("mount-if-missing"): a clean, correctly-identified existing checkout is a no-op. Once mounted, [`atlas resolve`](/atlas/reference/cli/id-and-resolve/) maps the id to its root, and the store can take part in [federated recall](/atlas/guides/federated-recall/).

## Synopsis

```bash
atlas mount <source> [--ref <branch-or-tag>] [--target <path>] [--ssh] [--cwd <project>] [--json]
```

## Arguments

| Argument | Meaning |
|---|---|
| `SOURCE` | Any pointer that normalises to an atlas id: `host/org/repo`, an HTTPS or `git@host:org/repo.git` URL, or an `atlas://` URI. See [`atlas id`](/atlas/reference/cli/id-and-resolve/). |

## Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--ref` | text | — | Branch or tag to check out. |
| `--target` | path | `.atlas/<id>/` | Override the mount path (must stay inside the active Git repository). |
| `--ssh` | flag | off | Use an SSH remote (`git@host:org/repo.git`). |
| `--cwd` | path | current directory | Project directory. |
| `--json` | flag | off | Machine-readable output. |
| `--help` | flag | | Show help and exit. |

## Behaviour

**Preconditions.** `git` must be on `PATH` and `--cwd` must be inside a Git repository; otherwise mount refuses ("persist requires an active repo"). The target must resolve inside that repository.

**Credentials.** Mount looks up the host (and org) in the user auth catalogue written by [`atlas auth`](/atlas/reference/cli/auth/); a recorded SSH backend switches to SSH unless you already passed `--ssh`. HTTPS credentials then resolve in this order: an environment token, `gh auth token`, an interactive `gh auth login --web` (TTY only). Generic GitHub token variables only apply to `github.com` and `*.ghe.com`; a GitHub Enterprise Server host needs an exact `GH_HOST` match. An unmatched host uses anonymous HTTPS with Git credential helpers disabled. Tokens are injected for the single Git process only and redacted from error output — they are never written to `atlas-mesh.json` or `.gitmodules`.

**Existing checkout at the target.**

- A dirty worktree is refused.
- The checkout's `origin` must normalise to the requested id, otherwise mount refuses ("existing checkout origin is … ; expected …").
- If the checkout is on a different branch from `--ref` (or the mesh row's stored `ref`), mount refuses with `wrong branch: have X want Y`.
- A checkout that is not yet registered as a gitlink is registered as a submodule.

**New mount.** The target directory must be absent or empty. Mount runs `git submodule add` (with `-b <ref>` when given), or `git submodule update --init` when `.gitmodules` already lists the path.

**Empty remotes.** A completely empty remote is a valid new-store mount. Because Git cannot register a submodule without a commit, mount creates a deterministic local bootstrap commit on `--ref` and registers the gitlink, leaving the remote untouched. A non-empty remote that lacks the requested ref still fails — Atlas never creates a divergent branch.

**Rollback.** Any failure after the submodule step rolls back the target directory, submodule metadata, index and local Git configuration. If rollback itself fails, the error says `rollback failed: …`.

**Mesh row.** On success mount writes `{id, ref, path, subpath}` to `atlas-mesh.json`, where `subpath` is `""`, `atlas` or `references/atlas` depending on where the contract file is found. An existing row's `strategy` is preserved; a row without `strategy` is treated as dedicated. Mesh writes are serialised by `atlas-mesh.json.lock`.

:::note
Mount never pushes and never creates a remote repository. Continue with [`atlas init`](/atlas/reference/cli/init/) (or `atlas store init`) when the mounted store has no contract yet.
:::

## Output

Text output prints the absolute mount path. Mesh-writer warnings print to stderr as `atlas mount: warning: …`; errors as `atlas mount: <message>`.

`--json` success keys: `ok`, `path`, `id`, `ref`, `status` (`mounted` for a new or newly-registered mount, `noop` when it was already in place) and, when present, `warnings`. Failures print `{"ok": false, "error": "..."}`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Mounted, or already mounted (`noop`). |
| `2` | Any refusal or failure: unparseable pointer, no `git`, no repository, target outside the repository, target not a directory or not empty, dirty worktree, wrong origin, wrong branch, empty remote without a branch, submodule add/update failure, mesh write failure. |

## Examples

```bash
# Mount-if-missing at the default location
atlas mount github.com/example-org/example-atlas --ref main

# Same, using SSH and JSON output
atlas mount git@github.com:example-org/example-atlas.git --ssh --json
```

```json
{"ok": true, "path": "<project>/.atlas/github.com/example-org/example-atlas", "id": "github.com/example-org/example-atlas", "ref": "main", "status": "mounted"}
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/mount.py`
- `scripts/atlas_cli/core/auth.py`
- `scripts/atlas_cli/core/authstore.py`
- `scripts/atlas_cli/core/gitops.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/core/translate.py`
- `references/paths/mount.md`

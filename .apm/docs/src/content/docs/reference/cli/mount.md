---
title: atlas mount
description: Mount a git-backed Atlas into the active repository as a submodule and record it in atlas-mesh.json.
---

`atlas mount` makes another Atlas store available inside your project. It adds the store's repository as a Git submodule — by default at `.atlas/<host>/<org>/<repo>/` — and upserts a row in the project-root `atlas-mesh.json` catalogue. Mounting is "mount-if-missing": a clean, correctly identified, registered checkout is left as it is (`noop`), but its mesh row is still rewritten (see [Mesh row](#mesh-row)). Once mounted, [`atlas resolve`](/atlas/reference/cli/id-and-resolve/) maps the id to its root, and the store can take part in [federated recall](/atlas/guides/federated-recall/).

## Synopsis

```text
atlas mount SOURCE [--ref BRANCH_OR_TAG] [--target PATH] [--ssh] [--cwd DIR] [--json]
```

Examples on this page use the `atlas` shorthand from [Install](/atlas/getting-started/install/#a-shorter-command).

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

**Credentials.** Mount selects a transport and a credential source. It does not test them first; the Git step that clones or fetches is the first real access check.

1. It looks up the host (without a port) and org in the user auth catalogue written by [`atlas auth`](/atlas/reference/cli/auth/). An org row wins over a host row. A recorded `ssh` backend switches to SSH. With SSH, Git uses your SSH configuration and no token is involved.
2. For HTTPS it tries, in order: an environment token, `gh auth token`, and an interactive `gh auth login --web` (terminal only). Generic GitHub token variables apply only to `github.com` and `*.ghe.com`; a GitHub Enterprise Server host needs an exact `GH_HOST` match.
3. An environment token is passed to that one Git process through a process-local URL rewrite for the remote host. A `gh` credential is not injected: Git asks `gh auth git-credential` for the host it is contacting. Token variables are removed from Git's environment in both cases.
4. With no credential, mount continues with anonymous HTTPS and Git credential helpers disabled. A public repository mounts; a private one fails at the Git step.

Tokens are redacted from error output and never written to `atlas-mesh.json` or `.gitmodules`.

**Existing checkout at the target.**

- A dirty worktree is refused.
- The checkout's `origin` must normalise to the requested id, otherwise mount refuses ("existing checkout origin is … ; expected …").
- A checkout that is not yet registered as a gitlink is registered as a submodule (status `mounted`). The branch is not compared; `--ref` is passed to the registration. An empty local repository whose remote is also empty gets the bootstrap commit described under **Empty remotes** below.
- A checkout that is already registered is a `noop`. Mount compares its current branch with `--ref`, or with the mesh row's stored `ref` when `--ref` is absent, and refuses a mismatch with `wrong branch: have X want Y`. A detached checkout (`HEAD`) is not compared, so a detached submodule at any commit passes, and the row then records the requested or stored `ref` unchecked.
- Mount does not fetch, pull or move a registered checkout. `noop` means the checkout was left alone, not that it is up to date.

**New mount.** The target directory must be absent or empty. Mount runs `git submodule add` (with `-b <ref>` when given), or `git submodule update --init` when `.gitmodules` already lists the path.

**Empty remotes.** A completely empty remote is a valid new-store mount. Because Git cannot register a submodule without a commit, mount creates a deterministic local bootstrap commit on `--ref` and registers the gitlink, leaving the remote untouched. A non-empty remote that lacks the requested ref still fails — Atlas never creates a divergent branch.

**Rollback.** Any failure after the submodule step rolls back the target directory, submodule metadata, index and local Git configuration. If rollback itself fails, the error says `rollback failed: …`.

### Mesh row

On success, including `noop`, mount rewrites the store's row in `atlas-mesh.json` as `{id, ref, path, subpath}`:

- `ref` is the checkout's current branch, or the requested or stored `ref` when the checkout is detached.
- `subpath` is `atlas` or `references/atlas` when the contract file is found there.
- Empty values are left out, for example `subpath` when the contract is at the checkout root.
- The existing row's `strategy`, `recall` and `mesh_member` keys are kept. A row without `strategy` is treated as dedicated.
- The row is removed and appended, so it moves to the **end** of `stores`. Row order is a tie-breaker in [federated recall](/atlas/guides/federated-recall/) fusion and sets the order of members in its output, so re-running mount on an earlier row can change how tied mesh hits are ordered. Check the `stores` order after mounting if it matters to you.

Mesh writes are serialised by `atlas-mesh.json.lock`.

:::note
Mount never pushes and never creates a remote repository. Continue with [`atlas init`](/atlas/reference/cli/init/) (or `atlas store init`) when the mounted store has no contract yet.
:::

## Output

Text output prints the absolute mount path. Mesh-writer warnings print to stderr as `atlas mount: warning: …`; errors as `atlas mount: <message>`.

`--json` success keys: `ok`, `path`, `id`, `ref`, `status` (`mounted` for a new or newly registered mount, `noop` when a registered checkout was left in place) and, when present, `warnings`. `status` describes the checkout only; the mesh row is rewritten in both cases. Failures print `{"ok": false, "error": "..."}`.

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

Running mount again on a clean, registered checkout on the requested branch reports `noop`. The project path is shortened to `<project>`:

```text
$ atlas mount example.org/example-org/m1-atlas --json
{"ok": true, "path": "<project>/.atlas/example.org/example-org/m1-atlas", "id": "example.org/example-org/m1-atlas", "ref": "main", "status": "noop"}
$ atlas mount example.org/example-org/m1-atlas --ref release
atlas mount: wrong branch: have main want release
```

The first command also moved the `example.org/example-org/m1-atlas` row to the end of `stores`.

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/mount.py`
- `scripts/atlas_cli/core/auth.py`
- `scripts/atlas_cli/core/authstore.py`
- `scripts/atlas_cli/core/gitops.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/core/translate.py`
- `references/paths/mount.md`

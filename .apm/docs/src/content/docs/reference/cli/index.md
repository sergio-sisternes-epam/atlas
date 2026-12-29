---
title: CLI conventions
description: How to invoke the Atlas CLI, the options many commands share, exit-code families, the writer lock, commits and which commands contact or push to a remote, and an index of the command pages.
---

The Atlas CLI is a Click application shipped inside the Atlas skill. It runs deterministic gates and mechanical writes on a local checkout. A few named commands also contact a remote, and some of them push; they are listed under [Remotes and pushes](#remotes-and-pushes). This page covers the conventions that the command pages assume. For the overall model, see [How Atlas works](/atlas/concepts/how-atlas-works/).

## Invocation

The CLI entry point is `scripts/atlas.py` in the installed skill directory (`$ATLAS_SKILL`):

```bash
python3 "$ATLAS_SKILL/scripts/atlas.py" compile --root .
```

`scripts/atlas.py` is a shim that imports `atlas_cli.cli.main`. These docs write the shorthand `atlas` for it; [A shorter command](/atlas/getting-started/install/#a-shorter-command) defines `ATLAS_SKILL` and the `atlas` function. The one exception is the separate optimise helper, `scripts/atlas_optimise.py`.

**Requirements:**

- Python 3.10 or newer.
- `apm.yml` declares `jsonschema>=4.0` and `click>=8.0`.
- `scripts/requirements.txt` pins `jsonschema>=4.18`, `click>=8.0` and `PyYAML>=6.0.5`. PyYAML is imported by ingest, evidence, mv and jdex.

See [Install](/atlas/getting-started/install/).

```text
$ atlas --version
atlas, version 0.15.0
```

`--version` is accepted at the top level. `-h` and `--help` work on every command and group. The top-level help lists the commands and ends with the gate legend. The usage line names the script that was run, so through the shorthand it shows `atlas.py`:

```text
$ atlas --help
Usage: atlas.py [OPTIONS] COMMAND [ARGS]...

  Atlas CLI — lean deterministic gates for OKF v0.2 knowledge substrates.

Options:
  --version   Show the version and exit.
  -h, --help  Show this message and exit.

Commands:
  auth            login | list | logout | status.
  compile         Alias for validate (compile success = validate green +...
  evidence        Bounded, integrity-checked raw evidence (default:...
  graph           Structural lookups over relates_to and frontmatter...
  id              Normalise a pointer to a scheme-free atlas-id...
  index           Manage the preferred recall engine...
  ingest          Prepare a complete local raw, memory, gist and schema...
  init            Write a first CONTRACT.json and default templates.
  jdex            JDex capability: migration, compliance, archival and...
  memory-migrate  Pre-beta -> 0.13.0 contract-file migration and opt-in...
  migrate         Copy external/old content into staging/ only (no compile).
  mount           Mount a git-backed Atlas in-repo; default: .atlas/<id>/.
  mv              Transactional move with link rewrites and a redirect...
  promote         Scaffold staging file into durable page; agent finishes...
  recall          Discover (recall run), inspect, validate, activate, or...
  resolve         Map an id to the mount root, or a page URI to a file.
  schema          Create, install, or uninstall SCHEMA overlays (CLI is...
  store           Shared (consumer atlas branch) or dedicated (separate...
  validate        Hard gate: SCHEMA contract, staging empty, OKF type,...

  Exit: 0 ok/non-blocking dependency warnings · 1 actionable warnings · 2
  critical
```

In the `memory-migrate` line, `0.13.0` is the base [contract stamp](/atlas/reference/contract/#atlas_release-stamps) that the migration writes, not an Atlas release.

### Experimental native engine

The repository also contains `atlas-rs`, an experimental native port of this CLI under `rust/`. It accepts the same commands, options, output and exit codes, and reports the same version. The Python CLI stays the default; `scripts/atlas.py` hands over to the binary only when `ATLAS_CLI_ENGINE=rust` (or `ATLAS_EXPERIMENTAL_RUST=1`) is set, and `ATLAS_CLI_ENGINE=parallel` runs both engines and reports differences while returning the Python result. See [Install](/atlas/getting-started/install/#optional-the-experimental-native-cli) and [Environment variables](/atlas/reference/environment/#experimental-native-engine).

Run `python3 "$ATLAS_SKILL/scripts/install_rust_binary.py"` with no arguments to install the package's version into the user cache: `$XDG_CACHE_HOME/atlas/bin/<version>/atlas-rs` (fallback `~/.cache`) on Unix or `%LOCALAPPDATA%\atlas\bin\<version>\atlas-rs.exe` (fallback `~/AppData/Local`) on Windows. The launcher checks `ATLAS_RUST_BIN`, local release and debug builds, the versioned cache, then `PATH`. Only the `PATH` binary is checked with `--version`; a mismatch exits `2`.

## Shared options

| Option | Convention |
|---|---|
| `--root PATH` | Store root. If omitted, the current working directory is used as-is (no walk-up search). On `mount` and `store`, the project is located with `--cwd` instead. On `index` and `graph`, it can be a store or a project directory. |
| `--json` | Machine-readable output on stdout. Payloads carry `ok` and command-specific keys. Click usage errors stay plain text on stderr. |
| `--now RFC3339` | Deterministic clock. It replaces the wall clock for enforcement windows and inbox-age decisions in `validate`/`compile`, `mv` (`moved_at`), and `jdex` (`check`, `compliance`, `migrate`, `archive`; the default `--year`). On compile it also stops the fleet policy cache from being refreshed. |
| `--dry-run` | Compute and report without changing the store. `compile` skips all of its writes (`mesh.json`, ignore entries, the policy cache, the eligibility manifest and the recall index). `mv` and `jdex archive` print a plan. `jdex migrate --dry-run` writes a private plan file outside the store, in `--out` or a new temporary directory. `schema upgrade` previews by default. |
| `--fleet-policy SRC` | Explicit fleet policy file or `atlas://` URI. It overrides `ATLAS_FLEET_POLICY` and the host binding. See [Fleet policy](/atlas/concepts/fleet-policy/). |

## Exit-code families

| Code | Family | Typical commands |
|---|---|---|
| `0` | OK, or non-blocking warnings | all |
| `1` | Actionable warnings or incomplete results | `validate`/`compile`, `jdex check`, `jdex compliance`, `jdex migrate --dry-run`, `--allow-partial` in `graph`/`recall`, mesh recall with a failed member, `index` (`build`, `status`, `show`, `set --build`), `atlas_optimise.py` (tasks remain) |
| `2` | Critical finding, usage error or refusal | all; the only failure code for most simple commands, including `memory-migrate` refusals |
| `3` | Refused: a rule or the store's state forbids the request | `ingest`, `evidence`, `mv`, `jdex` (in `jdex compliance`, `3` means usage or input error) |
| `4` | Integrity, verification or execution failure | `ingest`, `evidence`, `mv`, `jdex` |
| `5` | Not ready: dirty tree, writer lock busy, unhydrated payload, or admission command untrusted or not runnable | `ingest`, `evidence`, `mv`, `jdex` (except `jdex migrate --rollback`, which exits `3` for these) |
| `6` | Policy, confidentiality or local-only boundary refusal | `jdex migrate` |

Exit 2 does not by itself mean that nothing was written. See [Exit codes](/atlas/reference/exit-codes/) for each command and [Diagnostics](/atlas/reference/diagnostics/) for the finding codes.

## Writes, commits and pushes

**Store writer lock.** Contract and history writers serialise on `.atlas-upgrade.lock` in the store root. These are:

- `init --force`
- `ingest`
- `mv`
- `jdex migrate --apply`, `--publish` and `--rollback`
- `jdex archive --close` (an archive move takes the lock through `mv`)
- `schema new`, `install`, `uninstall`, `memory-rung` and `upgrade --apply`
- `memory-migrate --operation apply`
- `recall activate` and `recall disable`

If the lock is busy, `ingest`, `mv`, `jdex migrate --apply`, `jdex migrate --publish` and `jdex archive` exit `5`; `jdex migrate --rollback` exits `3`; `init`, `schema`, `memory-migrate` and `recall` exit `2`.

**Local commits.** These commands record their result as a local commit:

- `ingest`: `atlas ingest: FILE`, made in a private checkout before the atomic exchange. With `--no-commit`, the files are staged but not committed.
- `mv`: `atlas mv: SRC -> DST`, unless you pass `--no-commit`.
- `jdex migrate --apply`: one commit on the branch `atlas-migration/MIGRATION_ID`, made in a separate worktree, plus the local tag `atlas-migration/pre-jdex-MIGRATION_ID`. The current branch does not move.
- `jdex migrate --publish`: the commit `atlas jdex migrate: publish MIGRATION_ID`, fast-forwarded onto the local `atlas` branch.
- `jdex archive --close`: `atlas jdex archive: close ID`, unless you pass `--no-commit`.

They refuse to start on a dirty tree. `ingest` allows a dirty tree when you pass `--no-commit`; `mv` and `jdex` do not. Index, policy and lock paths are ignored for this check.

If a command fails partway, it undoes its own changes to the store. `ingest` builds and verifies its result in a private checkout outside the store, so a failure before the final exchange leaves the store's checkout as it was and keeps the workspace for a `--bundle` resume. `mv` and `jdex archive --close` restore the original files and Git index. A failed `jdex migrate --apply` leaves the current branch untouched.

### Remotes and pushes

These commands never contact a remote: `init`, `compile`/`validate`, `ingest`, `mv`, `jdex archive`, `jdex check`, `jdex compliance`, `jdex verify`, `jdex migrate --dry-run`, `schema`, `migrate`, `promote` and `memory-migrate`. `ingest` prepares a capture for a trusted publisher and pushes nothing. `evidence show --fetch` downloads one Git LFS object.

These commands contact a remote:

- **`atlas mount`** adds or initialises a Git submodule, so it clones or fetches the store remote. It does not push.
- **`atlas store init`** in shared mode fetches the `atlas` branch from the remote, or creates it and pushes it. If the branch has no contract yet, it commits one and pushes that commit too, then tries to protect the branch with a GitHub ruleset. In dedicated mode it clones the `--remote` store as a submodule and commits the contract locally, without pushing.
- **`atlas store rehost`** pushes the store's history to its new home, and removes the old submodule.
- **`atlas jdex migrate --apply`** without `--local-only` pushes the migration lock `refs/atlas-lock/migration` and the baseline tag `refs/tags/atlas-migration/pre-jdex-MIGRATION_ID` to `origin`. It does not push the `atlas` branch. With `--local-only` it writes only local refs.
- **`atlas jdex migrate --publish`** needs an `origin` remote. It pushes the publication commit to the remote `atlas` branch, fetches it back to verify, and releases the remote migration lock. It returns `pushed: true` and the compliance state `validated`. If the push fails, the command exits `4`, after resetting the local branch to the baseline when that is safe. `--publish` is refused (exit `6`) under `--local-only` or `confidential_local_only`, and when the fleet policy is unknown or not live.
- **`atlas jdex migrate --rollback`** of an unpublished coordinated migration releases the remote migration lock, which is a push. Rolling back a published migration makes a local commit only.
- Coordinated `jdex migrate --apply`, `--publish` and `--rollback` also read remote refs with `git ls-remote` to check the baseline and the lock.

:::caution
`store init` (shared), `store rehost`, a coordinated `jdex migrate --apply`, `jdex migrate --publish` and the rollback of an unpublished coordinated migration write to a remote. Run them only where you are allowed to push, and with a clean working tree. If a migration step fails partway, follow the [migration recovery decision tree](/atlas/troubleshooting/moves-and-jdex/#migration-recovery-decision-tree).
:::

## Command index

| Page | Commands |
|---|---|
| [init](/atlas/reference/cli/init/) | `atlas init` |
| [store](/atlas/reference/cli/store/) | `atlas store init`, `atlas store rehost` |
| [mount](/atlas/reference/cli/mount/) | `atlas mount` |
| [auth](/atlas/reference/cli/auth/) | `atlas auth login\|list\|logout\|status` |
| [id and resolve](/atlas/reference/cli/id-and-resolve/) | `atlas id`, `atlas resolve` |
| [compile](/atlas/reference/cli/compile/) | `atlas compile`, `atlas validate` |
| [recall](/atlas/reference/cli/recall/) | `atlas recall run\|status\|profiles\|show\|validate\|activate\|disable`, `atlas recall index build` (deprecated) |
| [atlas index](/atlas/reference/cli/engine-index/) | `atlas index set\|unset\|show\|status\|build` |
| [graph](/atlas/reference/cli/graph/) | `atlas graph nodes\|edges\|neighbours\|export\|drivers` |
| [ingest](/atlas/reference/cli/ingest/) | `atlas ingest` |
| [evidence](/atlas/reference/cli/evidence/) | `atlas evidence [show]\|selector\|inspect\|verify` |
| [mv](/atlas/reference/cli/mv/) | `atlas mv` |
| [jdex](/atlas/reference/cli/jdex/) | `atlas jdex check\|compliance\|migrate\|verify\|archive` |
| [schema](/atlas/reference/cli/schema/) | `atlas schema new\|install\|uninstall\|upgrade\|memory-rung` |
| [migrate and promote](/atlas/reference/cli/migrate-and-promote/) | `atlas migrate`, `atlas promote` |
| [memory-migrate](/atlas/reference/cli/memory-migrate/) | `atlas memory-migrate --operation assess\|inventory\|apply` |
| [atlas_optimise.py](/atlas/reference/cli/atlas-optimise/) | `atlas_optimise.py plan\|apply` |

## Sources

- `scripts/atlas.py`
- `scripts/atlas_cli/__init__.py`
- `scripts/atlas_cli/experimental_rust.py`
- `rust/PARITY.md`
- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/core/paths.py`
- `scripts/atlas_cli/core/schema_upgrade.py`
- `scripts/atlas_cli/core/migration_refs.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/commands/storecmd.py`
- `scripts/atlas_cli/commands/mount.py`
- `scripts/requirements.txt`
- `apm.yml`

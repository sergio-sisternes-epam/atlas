---
title: CLI conventions
description: How to invoke the Atlas CLI, the options every command shares, exit-code families, commit and push rules, and an index of every command page.
---

The Atlas CLI is a Click application shipped inside the Atlas skill. It runs deterministic gates and mechanical writes. Every command works on a local checkout, and only a few named commands talk to a remote. This page covers the conventions that all command pages assume. For the overall model, see [How Atlas works](/atlas/concepts/how-atlas-works/).

## Invocation

```bash
python3 <atlas-skill>/scripts/atlas.py <command> [options]
```

`scripts/atlas.py` is a shim that imports `atlas_cli.cli.main`. These docs write the shorthand `atlas` for it. The one exception is the separate optimise helper, `scripts/atlas_optimise.py`.

**Requirements:**

- Python 3.10 or newer.
- `apm.yml` declares `jsonschema>=4.0` and `click>=8.0`.
- `scripts/requirements.txt` pins `jsonschema>=4.18`, `click>=8.0` and `PyYAML>=6.0`. PyYAML is imported by ingest, evidence, mv and jdex.

See [Install](/atlas/getting-started/install/).

### Experimental native engine

The repository also contains `atlas-rs`, an experimental native port of this CLI under `rust/`. It accepts the same commands, options, output and exit codes, and reports the same version. The Python CLI stays the default; `scripts/atlas.py` hands over to the binary only when `ATLAS_CLI_ENGINE=rust` (or `ATLAS_EXPERIMENTAL_RUST=1`) is set, and `ATLAS_CLI_ENGINE=parallel` runs both engines and reports differences while returning the Python result. See [Install](/atlas/getting-started/install/#optional-the-experimental-native-cli) and [Environment variables](/atlas/reference/environment/#experimental-native-engine).

Run `python3 scripts/install_rust_binary.py` with no arguments to install the
package's version into the user cache: `$XDG_CACHE_HOME/atlas/bin/<version>/atlas-rs`
(fallback `~/.cache`) on Unix or `%LOCALAPPDATA%\atlas\bin\<version>\atlas-rs.exe`
(fallback `~/AppData/Local`) on Windows. The launcher checks `ATLAS_RUST_BIN`,
local release and debug builds, the versioned cache, then `PATH`. Only the
`PATH` binary is checked with `--version`; a mismatch exits `2`.

```text
$ atlas --version
atlas, version 0.15.0
```

`--version` and `--help` are accepted at the top level. `-h` is an alias for `--help` on every command and group. The top-level help ends with the gate legend: `Exit: 0 ok/non-blocking dependency warnings · 1 actionable warnings · 2 critical`.

## Shared options

| Option | Convention |
|---|---|
| `--root PATH` | Store root. If omitted, the current working directory is used as-is (no walk-up search). On `mount` and `store`, the project is located with `--cwd` instead. On `index` and `graph`, it can be a store or a project directory. |
| `--json` | Machine-readable output on stdout. Payloads carry `ok` and command-specific keys. Click usage errors stay plain text on stderr. |
| `--now RFC3339` | Deterministic clock. It replaces the wall clock for enforcement windows and inbox-age decisions in `validate`/`compile`, `mv` (`moved_at`), and `jdex` (`check`, `compliance`, `migrate`, `archive`; the default `--year`). |
| `--dry-run` | Compute and report without mutating the store. `compile` never writes `mesh.json` or publishes the recall index. `mv` and `jdex archive` print a plan. `jdex migrate --dry-run` writes a plan only to `--out`. `schema upgrade` previews by default. |
| `--fleet-policy SRC` | Explicit fleet policy file or `atlas://` URI. It overrides `ATLAS_FLEET_POLICY` and the host binding. See [Fleet policy](/atlas/concepts/fleet-policy/). |

## Exit-code families

| Code | Family | Typical commands |
|---|---|---|
| `0` | OK, or non-blocking warnings | all |
| `1` | Actionable warnings or incomplete results | `validate`/`compile`, `jdex check`, `jdex migrate --dry-run`, `--allow-partial` in `graph`/`recall`, `index build`, `atlas_optimise.py` (tasks remain) |
| `2` | Critical finding, usage error or refusal | all; the only failure code for most simple commands |
| `3` | Refused: a precondition is not met | `ingest`, `evidence`, `mv`, `jdex` (except `jdex compliance`, where `3` means usage) |
| `4` | Integrity or verification failure | `ingest`, `evidence`, `mv`, `jdex` |
| `5` | Unavailable, dirty tree, or writer lock busy | `ingest`, `evidence`, `mv`, `jdex` |
| `6` | Policy or boundary refusal | `jdex migrate` |

See [Exit codes](/atlas/reference/exit-codes/) and [Diagnostics](/atlas/reference/diagnostics/).

## Writes, commits and pushes

**Store writer lock.** Contract and history writers serialise on `.atlas-upgrade.lock` in the store root. These are:

- `init --force`
- `ingest`
- `mv`
- `jdex migrate --apply/--publish/--rollback`
- `jdex archive`
- `schema`
- `memory-migrate --operation apply`
- recall configuration writes

If the lock is busy, `ingest`, `mv` and `jdex` exit `5`; `init`, `schema` and `memory-migrate` exit `2`.

**One local commit.** These commands each record their result as a single local commit:

- `ingest`: `atlas ingest: <file>`. With `--no-commit`, the files are staged but not committed.
- `mv`: `atlas mv: <src> -> <dst>`, unless you pass `--no-commit`.
- `jdex migrate --apply`: one commit on branch `atlas-migration/<id>` in a separate worktree, plus the tag `atlas-migration/pre-jdex-<id>`. The current branch does not move.
- `jdex archive --close`.

They refuse to start on a dirty tree. `ingest` allows a dirty tree when you pass `--no-commit`; `mv` and `jdex` do not. Index, policy and lock paths are ignored for this check. If a command fails partway, it undoes its own changes: `ingest` deletes the files it wrote, and `mv` and `jdex` reset to the base commit.

**Pushes.** Most commands never push, including `mount`, `ingest`, `mv`, `jdex` apply, rollback and archive, `schema`, `migrate`, `promote` and `memory-migrate`. There are three exceptions:

- **`jdex migrate --publish`** fast-forwards the current branch with the commit `atlas jdex migrate: publish <id>`.
  - If an `origin` remote exists, it then pushes to the branch that `HEAD` points to and fetches. This returns `pushed: true` and compliance state `validated`.
  - With no `origin`, it returns `pushed: false` and the state stays `migrated`.
  - If the push fails, the branch is reset and the command exits `4`.
  - `--publish` is refused (exit `6`) under `--local-only` or `confidential_local_only`, and when the fleet policy is unknown or not live.
- **`store init`** (shared strategy) pushes the new `atlas` branch and the first contract commit.
- **`store rehost`** pushes the store's history to its new home.

:::caution
`store init` (shared) and `store rehost` push to a remote, and `rehost` removes the old submodule. Run them only where you are allowed to push, and with a clean working tree.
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
- `scripts/atlas_cli/experimental_rust.py`
- `rust/PARITY.md`
- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/core/paths.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/commands/storecmd.py`
- `scripts/requirements.txt`
- `apm.yml`

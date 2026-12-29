---
title: Install Atlas
description: Install the Atlas skill with the APM CLI, define the atlas shorthand, add the Python dependencies, check the CLI runs, and optionally add the experimental native atlas-rs binary.
---

Atlas ships as an APM package: a skill (`SKILL.md`), its guided path modules
under `references/`, and a deterministic Python CLI under `scripts/`. You
install it into a project with the APM CLI from the
[Atlas marketplace](https://github.com/sergio-sisternes-epam/atlas-marketplace);
the agent then loads it like any other skill.

## Prerequisites

| Requirement | Version | Why |
| --- | --- | --- |
| APM CLI | 0.30.0 or newer | Installs the package and its `okf` dependency. |
| Python | 3.10 or newer | Runs `scripts/atlas.py`. |
| Python packages | `jsonschema>=4.18`, `click>=8.0`, `PyYAML>=6.0.5` | The CLI's runtime requirements, listed in `scripts/requirements.txt`. You install them yourself (see below). |
| Git | any recent release | Stores are Git-backed. `atlas init` only writes local files and runs in any directory, but `atlas store init`, `atlas mount` and `atlas resolve` need a Git repository. |
| Git LFS | optional | Only for stores that enable raw evidence with `*.raw.blob` payloads. |

The CLI's requirements and the agent's operating policy are separate. The
CLI needs Git only for the commands above. The skill is stricter: its
`init`, `mount` and `remember` paths stop, and the agent refuses to persist
anything, when the session has no Git repository.

:::note[Manifest declarations are not the runtime set]
The APM manifest (`apm.yml`) declares only `jsonschema>=4.0` and `click>=8.0`
under `dependencies.python`. The CLI also needs `jsonschema>=4.18` and
imports PyYAML at start-up, so without PyYAML no command runs, not even
`atlas --version`. Treat `scripts/requirements.txt` as the authoritative list
and install it as shown in
[Install the CLI dependencies](#install-the-cli-dependencies).
:::

Public GitHub consumers do not need a personal access token to install Atlas
or its `okf` dependency.

## Install the package

Consumer installs go through the Atlas marketplace:

```bash
apm marketplace add sergio-sisternes-epam/atlas-marketplace --name atlas
apm install atlas@atlas
```

APM resolves the `okf` dependency (the Open Knowledge Format authority that
Atlas defers to for format rules) from the same marketplace.

With the `agent-skills` target the skill lands in `.agents/skills/atlas/`;
other targets place the same tree in their runtime's skill folder. This site
calls that folder the installed skill directory (`$ATLAS_SKILL`).

## A shorter command

Run these two lines once from the project root, in the shell you will use for
Atlas:

```bash
ATLAS_SKILL="$PWD/.agents/skills/atlas"
atlas() { python3 "$ATLAS_SKILL/scripts/atlas.py" "$@"; }
```

`ATLAS_SKILL` holds an absolute path, so `atlas` keeps working after you `cd`
into a store or any other directory, and the function passes every argument
through unchanged. If your install target put the skill somewhere else, point
`ATLAS_SKILL` at that folder instead. Both definitions last for the current
shell session.

Every `atlas <command>` example on this site assumes these two definitions.
Where a page needs the full path it writes `"$ATLAS_SKILL/scripts/atlas.py"`.
Agents do not use the shorthand: they run the CLI from the `skill_path` on
their activation card (see
[Use Atlas from an agent](/atlas/getting-started/agent-sessions/)).

## Install the CLI dependencies

Install the Python dependencies into the environment that will run Atlas:

```bash
python3 -m pip install -r "$ATLAS_SKILL/scripts/requirements.txt"
```

Then check the CLI:

```bash
atlas --version
atlas --help
```

`--version` prints the version of the package you installed, for example:

```text
atlas, version 0.15.0
```

The bundled help articles under `$ATLAS_SKILL/references/help/` carry the
same version in `references/help/VERSION`.

`--help` lists every command. Click prints the script's file name, `atlas.py`,
as the program name, so the usage line reads `atlas.py` even when you call it
through the `atlas` function:

```text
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

Run `atlas <command> --help` for a command's options. In the `memory-migrate`
line, `0.13.0` is the base
[contract stamp](/atlas/reference/contract/#atlas_release-stamps) that the
migration writes, not an Atlas release.

## What the package ships

APM copies a root-`SKILL.md` package's whole tree into consumers **except**
`.apm/`. Atlas keeps material for its own development under `.apm/`:

| Folder | Contents | Shipped to consumers |
| --- | --- | --- |
| `.apm/evals/` | Vally eval specs for the skill. | No. |
| `.apm/docs/` | The source of this documentation site. | No. |
| `.apm/skills/code-review/`, `.apm/skills/panel-review/` | Review skills for Atlas's own pull requests. | Listed under `includes` in `apm.yml`, so do not assume they are left out. CI does not check for them. |

The `Consumer install` CI job installs the checked-out package into a
disposable project with two target sets (`agent-skills`, and
`claude,codex,copilot,cursor,gemini,grok-build,kiro,opencode,windsurf`). Each
run fails unless `.agents/skills/atlas/SKILL.md` exists, and fails if the
install contains `.agents/skills/atlas/site`, any `*.eval.yaml` file or
`evals` folder, or Astro docs-site files (`astro.config.*`,
`content.config.ts` or a `src/content/docs` folder). It then runs
`apm audit --ci`. The job runs on pushes to `main`, on manual runs from
`main`, when another workflow calls CI, and on pull requests from branches in
the Atlas repository itself. It is skipped for pull requests from forks.

## Optional: the experimental native CLI

The Python CLI is the default and the one every page on this site describes.
The repository also contains an experimental native port, `atlas-rs`, under
`rust/`. It coexists with the Python CLI: nothing routes to it unless you opt
in with an environment variable, and `scripts/atlas.py` (and so the `atlas`
shorthand) behaves exactly as before when none is set. Use it to try the
native engine or to compare both engines side by side.

### Install a release binary

A GitHub Release that carries native binaries has these assets:

| Asset | Contents |
| --- | --- |
| `atlas-rs-<version>-x86_64-unknown-linux-musl.tar.gz` | Static Linux x86-64 binary, `LICENSE`, `NOTICE`. |
| `atlas-rs-<version>-aarch64-unknown-linux-musl.tar.gz` | Static Linux Arm64 binary, `LICENSE`, `NOTICE`. |
| `atlas-rs-<version>-aarch64-apple-darwin.tar.gz` | macOS Apple silicon binary, `LICENSE`, `NOTICE`. |
| `atlas-rs-<version>-x86_64-pc-windows-msvc.zip` | Windows x86-64 binary (`atlas-rs.exe`), `LICENSE`, `NOTICE`. |
| `SHA256SUMS` | SHA-256 of every archive. |
| `binary-manifest.json` | `version`, `tag` and, per target, the archive `file` and its `sha256`. |

Every archive and the manifest also carry a GitHub build-provenance
attestation. The installer downloads the archive for your platform over
`https://` (following a redirect only to another `https://` URL), checks it
against `SHA256SUMS` and installs only the binary. With no arguments it
installs the version of the Atlas package containing the script:

```bash
python3 "$ATLAS_SKILL/scripts/install_rust_binary.py"
```

The default path is `$XDG_CACHE_HOME/atlas/bin/<version>/atlas-rs` on Unix
(`~/.cache/atlas/bin/<version>/atlas-rs` if `XDG_CACHE_HOME` is unset or empty)
and `%LOCALAPPDATA%\atlas\bin\<version>\atlas-rs.exe` on Windows
(`~/AppData/Local/atlas/bin/<version>/atlas-rs.exe` if `LOCALAPPDATA` is unset or empty).
No `PATH` change is needed. Add `--verify-attestation` to verify build provenance.

| Option | Effect |
| --- | --- |
| `--version X.Y.Z` | Release to install; means tag `vX.Y.Z`. |
| `--tag TAG` | Exact release tag, `vX.Y.Z` or a binary-only `rust-vX.Y.Z`; wins over `--version`. |
| `--target TRIPLE` | One of the four targets above. Default: detected from the host. |
| `--dest DIR` | Override the versioned cache directory. |
| `--repo OWNER/NAME` | Source repository. Default: `sergio-sisternes-epam/atlas`. |
| `--verify-attestation` | Also run `gh attestation verify <archive> --repo <repo>`; needs the GitHub CLI. |
| `--dry-run` | Print the URLs and the install path; download nothing. |

To verify a manual download instead:

```bash
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify atlas-rs-<version>-x86_64-unknown-linux-musl.tar.gz \
  --repo sergio-sisternes-epam/atlas
```

### Build from source

With a Rust toolchain (1.89 or newer) in a clone of the repository:

```bash
cargo build --manifest-path rust/Cargo.toml --release
rust/target/release/atlas-rs --version
```

### Select the engine

```bash
export ATLAS_CLI_ENGINE=rust       # route scripts/atlas.py to atlas-rs
export ATLAS_CLI_ENGINE=parallel   # run both; the Python result is returned
unset ATLAS_CLI_ENGINE             # back to the Python CLI
```

The launcher checks `ATLAS_RUST_BIN`, the local release build, the local debug
build, the cache for the Atlas package's version, and finally `atlas-rs` on
`PATH`, in that order. Only the `PATH` binary is run with `--version` to check
for an exact package-version match; overrides and local builds are not checked.
A mismatch exits `2` with the matching install command and an override hint.
If no binary is found in `rust` mode, the launcher exits `2` and prints both
the install and source-build commands. See
[Environment variables](/atlas/reference/environment/#experimental-native-engine)
for every switch and the parity report format.

:::caution[Experimental]
The native engine covers every command and is checked against the Python
CLI by a parity suite, but it is not the default. `rust/PARITY.md` lists
each command and the known differences, which are confined to error paths
and optional external tools.
:::

## Where knowledge lives

Installing the package never creates or changes a store. A store is a
separate Git-backed tree that you either mount (an existing store) or
initialise (a new one). Atlas offers two equal storage choices and never
creates a host repository for you:

| Choice | What it is | Command |
| --- | --- | --- |
| Shared (default) | Knowledge on the isolated `atlas` branch of the consumer repository, mounted as a same-repo submodule at `.atlas/<id>/`. | `atlas store init --strategy shared` |
| Dedicated | Knowledge in a separate repository that already exists. | `atlas store init --strategy dedicated --remote <existing-url>` |

See [Mount and organise stores](/atlas/guides/organise-stores/) for the full
decision, and [`atlas store`](/atlas/reference/cli/store/) and
[`atlas mount`](/atlas/reference/cli/mount/) for the commands.

## Next steps

- Follow the [Quickstart](/atlas/getting-started/quickstart/) to create a
  store, compile it green and recall from it.
- Read [Use Atlas from an agent](/atlas/getting-started/agent-sessions/) to see
  how `SKILL.md` routes an agent session.

## Sources

`README.md`, `apm.yml`, `scripts/requirements.txt`, `references/help/getting-started.md`,
`CONTRIBUTING.md`, `scripts/atlas_cli/__init__.py`, `scripts/atlas_cli/cli.py`,
`scripts/atlas_cli/commands/init.py`, `references/paths/init.md`,
`references/paths/mount.md`, `.github/workflows/ci.yml`,
`scripts/atlas_cli/experimental_rust.py`, `scripts/install_rust_binary.py`,
`.github/workflows/rust-release.yml`, `rust/Cargo.toml`, `rust/README.md`,
`rust/PARITY.md`

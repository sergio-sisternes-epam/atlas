---
title: Install Atlas
description: Install the Atlas skill with the APM CLI, add the Python dependencies, check the CLI runs, and optionally add the experimental native atlas-rs binary.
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
| Python packages | `jsonschema>=4.18`, `click>=8.0`, `PyYAML>=6.0` | Listed in `scripts/requirements.txt`. The APM manifest declares `jsonschema>=4.0` and `click>=8.0`. |
| git | any recent release | Every store is a git repository; `init`, `mount` and every write need one. |
| Git LFS | optional | Only for stores that enable raw evidence with `*.raw.blob` payloads. |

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
other targets place the same tree in their runtime's skill folder. The rest of
this site calls that installed directory `<atlas-skill>`.

:::note[What is not installed]
APM copies a root-`SKILL.md` package's whole tree **except** `.apm/`. Atlas
keeps everything that must never reach a consumer under `.apm/`: the Vally
eval specs (`.apm/evals/`), the review skills and the source of this
documentation site (`.apm/docs/`). The `Consumer install` CI job installs the
package into a throwaway project on every pull request and fails if any of
them appear.
:::

## Install the CLI dependencies

Install the Python dependencies into the environment that will run Atlas:

```bash
python3 -m pip install -r <atlas-skill>/scripts/requirements.txt
```

Then check the CLI:

```bash
python3 <atlas-skill>/scripts/atlas.py --version
python3 <atlas-skill>/scripts/atlas.py --help
```

`--help` lists the command groups (upgrade-only commands are left out here):

```text
Usage: atlas [OPTIONS] COMMAND [ARGS]...

  Atlas CLI — lean deterministic gates for OKF v0.2 knowledge substrates.

Options:
  --version  Show the version and exit.
  --help     Show this message and exit.

Commands:
  auth            login | list | logout | status.
  compile         Alias for validate (compile success = validate green +...
  evidence        Bounded, integrity-checked raw evidence (default:...
  graph           Structural lookups over relates_to and frontmatter...
  id              Normalise a pointer to a scheme-free atlas-id...
  index           Manage the preferred recall engine...
  ingest          Admit a source as an SGM(R) raw capture (receipt, LFS...
  init            Write a first CONTRACT.json and default templates.
  jdex            JDex capability: migration, compliance, archival and...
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

:::tip[A shorter command]
The examples on this site write `atlas <command>` for
`python3 <atlas-skill>/scripts/atlas.py <command>`. Define a shell alias if you
work with the CLI directly:

```bash
alias atlas='python3 .agents/skills/atlas/scripts/atlas.py'
```
:::

## Optional: the experimental native CLI

The Python CLI is the default and the one every page on this site describes.
The repository also contains an experimental native port, `atlas-rs`, under
`rust/`. It coexists with the Python CLI: nothing routes to it unless you opt
in with an environment variable, and `scripts/atlas.py` behaves exactly as
before when none is set. Use it to try the native engine or to compare both
engines side by side.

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
attestation. The installer downloads the archive for your platform, checks it
against `SHA256SUMS` and installs only the binary. With no arguments it
installs the version of the Atlas package containing the script:

```bash
python3 <atlas-skill>/scripts/install_rust_binary.py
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

With a Rust toolchain (1.85 or newer) in a clone of the repository:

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
separate git-backed tree that you either mount (an existing store) or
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
`CONTRIBUTING.md`, `scripts/atlas_cli/cli.py`, `.github/workflows/ci.yml`,
`scripts/test_vally_evals.py`, `scripts/atlas_cli/experimental_rust.py`,
`scripts/install_rust_binary.py`, `.github/workflows/rust-release.yml`,
`rust/Cargo.toml`, `rust/README.md`, `rust/PARITY.md`

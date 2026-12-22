---
title: Install Atlas
description: Install the Atlas skill with the APM CLI, add the Python dependencies and check the CLI runs.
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
| Git LFS | optional | Only for stores that enable raw evidence with `*.raw.blob` payloads (v0.15.0). |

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

A native Rust CLI binary is coming and will coexist with the Python CLI for a while.

Install the Python dependencies into the environment that will run Atlas:

```bash
python3 -m pip install -r <atlas-skill>/scripts/requirements.txt
```

Then check the CLI:

```bash
python3 <atlas-skill>/scripts/atlas.py --version
python3 <atlas-skill>/scripts/atlas.py --help
```

`--help` lists every command group:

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

:::tip[A shorter command]
The examples on this site write `atlas <command>` for
`python3 <atlas-skill>/scripts/atlas.py <command>`. Define a shell alias if you
work with the CLI directly:

```bash
alias atlas='python3 .agents/skills/atlas/scripts/atlas.py'
```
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
`scripts/test_vally_evals.py`

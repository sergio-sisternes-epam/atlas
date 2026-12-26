---
title: Install Atlas
description: Install the Atlas skill with the APM CLI, define the atlas shorthand, add the Python dependencies and check the CLI runs.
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
| Python packages | `jsonschema>=4.18`, `click>=8.0`, `PyYAML>=6.0` | The CLI's runtime requirements, listed in `scripts/requirements.txt`. You install them yourself (see below). |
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

A native Rust CLI binary is coming and will coexist with the Python CLI for a while.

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
atlas, version 0.14.2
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

Run `atlas <command> --help` for a command's options.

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
`references/paths/mount.md`, `.github/workflows/ci.yml`

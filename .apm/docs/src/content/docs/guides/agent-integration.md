---
title: Integrate Atlas with agents
description: Install the Atlas skill package with the APM CLI, understand how the SKILL.md router and path playbooks steer an agent, and run the skill's evals.
---

Atlas ships as an APM package, which bundles a skill, its CLI and the reference playbooks. An agent loads `SKILL.md` as a router. The router tells it which **path** playbook to load (mount, recall, remember, ci and so on), and each playbook tells it which `atlas` commands to run. This page covers installation, the router contract, what is and is not shipped, and the skill evals. For a first session, see [Agent sessions](/atlas/getting-started/agent-sessions/).

## Step 1: Install the package

You need the APM CLI 0.30.0 or newer and Python 3.10 or newer. Register the Atlas marketplace under the name `atlas`, then install:

```bash
apm marketplace add sergio-sisternes-epam/atlas-marketplace --name atlas
apm install atlas@atlas
```

The `--name atlas` flag is required: the dependency on `okf@atlas` resolves through that catalogue name. Public github.com consumers need no personal access token for either command.

Contributors checking a release can install an immutable tag directly once it exists:

```bash
apm install sergio-sisternes-epam/atlas#vX.Y.Z
```

The package manifest (`apm.yml`) declares:

```yaml
name: atlas
version: 0.14.2
type: hybrid
dependencies:
  apm:
    - name: okf
      marketplace: atlas
  python:
    - jsonschema>=4.0
    - click>=8.0
```

| Dependency | Role |
| --- | --- |
| `okf@atlas` | The Open Knowledge Format skill, which is the format authority. Atlas defers pure format questions to it and does not re-implement OKF rules. |
| `jsonschema`, `click` | Required by the CLI. Declared in `apm.yml`. |
| `PyYAML` | Imported when the CLI loads `atlas compile`, `ingest`, `evidence`, `mv`, `jdex` and `memory-migrate`, through the v0.15 raw, JDex and policy modules. Listed in `scripts/requirements.txt` (`jsonschema>=4.18`, `click>=8.0`, `PyYAML>=6.0`) and pinned in `scripts/requirements-ci.txt`, but **not** declared in `apm.yml`. |

Install the full requirements into the interpreter your agent uses:

```bash
python3 -m pip install -r <atlas-skill>/scripts/requirements.txt
```

## Step 2: Pick install targets

APM deploys the skill into each target runtime's skill folder. The repository's CI installs the package into disposable consumers with two target sets and requires `.agents/skills/atlas/SKILL.md` to exist in both. For example:

```bash
apm install atlas@atlas --target agent-skills
apm install atlas@atlas --target claude,codex,copilot,cursor,gemini,grok-build,kiro,opencode,windsurf
```

The `agent-skills` target is the shared Agent Skills layout, `.agents/skills/atlas/`. Packages are cached under `apm_modules/`, and resolved versions are recorded in `apm.lock.yaml`.

`<atlas-skill>` on these pages is the installed skill folder, for example `.agents/skills/atlas`. Agents run the CLI from there: `python3 <atlas-skill>/scripts/atlas.py <verb>`. They never resolve it relative to the consumer project.

:::caution
The installed skill folder is not a store. Never initialise, mount or write knowledge under `<atlas-skill>/references/atlas` or anywhere else in the skill package. Stores live in your project's Git repository, for example `.atlas/<host>/<org>/<repo>/`. See [Organise stores](/atlas/guides/organise-stores/).
:::

## Step 3: Invoke the skill

In an agent session, address the skill by name:

```text
/atlas How can I get started?
/atlas Recall what we know about <topic> from the project Atlas.
/atlas Remember this decision and its source: <decision and source>.
```

The skill's own process memory lives in a default store, `github.com/sergio-sisternes-epam/atlas-atlas`. When the skill works on that store, it mounts it at `<git-root>/.atlas/github.com/sergio-sisternes-epam/atlas-atlas`.

## Step 4: Understand the router

`SKILL.md` does not operate a store by itself. Before any query or store change, the agent must:

1. **Activate.** Emit an **activation card** as a fenced `text` block. An unfenced card counts as incomplete.
2. **Load the playbook.** Load the playbook named by `path_module`.
3. **Follow it.** Run only the `atlas` commands that playbook prescribes.

A formal query or write always starts with path `mount`:

```text
skill: atlas
skill_path: <resolved Atlas skill directory>
mode: run
subject: <project>
path: mount
path_module: references/paths/mount.md
intent: <one line>
atlas_id: example.org/docs-org/alpha-atlas
ref: main
root: <set after resolve>
```

Once `root` is resolved, the agent emits the operational card (`path: recall | remember | work | landscape | schema | configure | ci | memory-migrate`) and loads that module. Explanation paths (`help`, `getting-started`) use `mode: discussion`, skip mount and never run the operation they explain.

The path registry in `SKILL.md`:

| path_id | When | Module |
| --- | --- | --- |
| `mount` | Mount-if-missing and resolve `--root` | `references/paths/mount.md` |
| `init` | New store; default shared (`atlas` branch) or dedicated existing remote | `references/paths/init.md` |
| `migrate` | Relocate `references/atlas`, or rehost shared ↔ dedicated | `references/paths/migrate.md` |
| `memory-migrate` | Assess, inventory or apply a named batch toward memory; opt-in restamp | `references/paths/memory-migrate.md` |
| `recall` | Find and answer from a store | `references/paths/recall.md` |
| `remember` | Write experiences, decisions, lessons, recipes; compile green | `references/paths/remember.md` |
| `atlas-memorise` | Choose the four-layer write target, then load `remember` | `references/paths/atlas-memorise.md` |
| `atlas-recall` | Navigate the four-layer model by loading `recall` | `references/paths/atlas-recall.md` |
| `atlas-forget` | Drop memory with keep, vary or abandon | `references/paths/atlas-forget.md` |
| `atlas-optimise` | Operator-chosen fill and tidy of a named target | `references/paths/atlas-optimise.md` |
| `work` | Open, update or close `work_id` hubs | `references/paths/work.md` |
| `landscape` | On-demand competitor and symbiont research | `references/paths/landscape.md` |
| `schema` | Init, overlay install/new/uninstall, compile merge | `references/paths/schema.md` |
| `configure` | SCHEMA 2.0 recall inspect, upgrade, explicit profile selection | `references/paths/configure.md` |
| `ci` | Assess, install or repair CI for a mount | `references/paths/ci.md` |
| `help` | Explain installed modules without running them | `references/paths/help.md` |
| `getting-started` | First-use purpose, prerequisites, first journey, storage choices | `references/paths/getting-started.md` |

Raw admission, evidence and JDex operations add `references/raw-jdex.md`. Paths are not separate skills, and CLI verbs are tools used inside paths.

Several hard rules in `SKILL.md` shape every session:

- **Formal lookup.** It always goes through path `recall` and `atlas recall run` or `atlas graph`. A whole-tree `grep` is not recall.
- **Staging.** `staging/` never answers.
- **Writes.** A write is complete only when `atlas compile` exits 0.
- **Schema changes.** These go through path `schema` and the CLI. Agents never hand-edit `CONTRACT.json`, `SCHEMA.json` or `schema.d/`.
- **Help.** Help explains; it never executes.

## What is not shipped

APM installs the package's whole tree into consumers **except** `.apm/`. Everything that must not reach consumers lives there:

| Folder | Contents |
| --- | --- |
| `.apm/evals/` | Vally eval specs for the skill. |
| `.apm/docs/` | The source of this documentation site. |
| `.apm/skills/` | The `code-review` and `panel-review` skills used to review Atlas's own pull requests. `apm.yml` lists them under `includes`. |

The repository's CI installs the package into disposable consumers and fails if any `*.eval.yaml`, `evals` folder or Astro docs source appears in the install. It also fails if a `site/` folder is installed.

## Step 5: Run the skill evals

The evals are [Vally](/atlas/project/contributing/) capability specs:

| Spec | Name | What it checks |
| --- | --- | --- |
| `.apm/evals/triggers.eval.yaml` | `atlas-triggers` | 19 prompts with `skill-invocation` graders. 13 must invoke `atlas` (mount, init, recall, remember, compile, overlays, help, raw admission, JDex). 6 lookalikes must not: generic help, school atlases, OKF format-only questions, TypeScript compile, RAW photos and plain Johnny.Decimal folders. |
| `.apm/evals/behavior.eval.yaml` | `atlas-behavior` | 11 scenarios graded by `skill-invocation` plus a binary `prompt` rubric. They cover help that does not operate, mount-then-recall routing, dedicated init without a remote, schema changes through the CLI, compile-gated remember, fail-closed raw admission, raw provenance, raw recall isolation, JDex registry-first, steward-approved relocation and archive scopes. |

Lint the specs locally with the Vally CLI:

```bash
vally lint --strict -e .apm/evals/triggers.eval.yaml
vally lint --strict -e .apm/evals/behavior.eval.yaml
```

`scripts/test_vally_evals.py` checks the specs' structure without the `vally` binary and runs as part of the repository tests:

```bash
python3 scripts/run_tests.py
python3 scripts/release_readiness.py
```

:::note
Do not run live `vally eval` trials in CI. The specs run against a real agent and are for local, deliberate runs.
:::

## Sources

- `README.md`
- `CONTRIBUTING.md`
- `apm.yml`
- `SKILL.md`
- `references/paths/help.md`
- `references/raw-jdex.md`
- `scripts/requirements.txt`
- `scripts/requirements-ci.txt`
- `scripts/atlas_cli/core/compile_v015.py`
- `.apm/evals/triggers.eval.yaml`
- `.apm/evals/behavior.eval.yaml`
- `.github/workflows/ci.yml`

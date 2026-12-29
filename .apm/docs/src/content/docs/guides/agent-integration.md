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

The `--name atlas` flag is required: the dependency on `okf@atlas` resolves through that catalogue name. Public GitHub consumers need no personal access token for either command.

Contributors checking a release can install its immutable tag directly, for
example the current release:

```bash
apm install sergio-sisternes-epam/atlas#v0.15.0
```

The package manifest (`apm.yml`) declares, in excerpt (metadata such as
`description`, `author` and `keywords` omitted):

```yaml
name: atlas
version: 0.15.0
type: hybrid
includes:
  - .apm/skills/code-review/
  - .apm/skills/panel-review/
dependencies:
  apm:
    - name: okf
      marketplace: atlas
  python:
    - jsonschema>=4.0
    - click>=8.0
```

The manifest's `dependencies.python` list is what APM records; it is not the
set the CLI needs at runtime. `scripts/requirements.txt` is the authoritative
runtime list:

| Dependency | Declared in `apm.yml` | Needed at runtime |
| --- | --- | --- |
| `okf@atlas` | Yes, as an APM dependency. | Not by the CLI. It is the Open Knowledge Format skill, the format authority: Atlas defers pure format questions to it and does not re-implement OKF rules. |
| `jsonschema` | `>=4.0` | `>=4.18`, from `scripts/requirements.txt`. |
| `click` | `>=8.0` | `>=8.0`. |
| `PyYAML` | No. | `>=6.0.5` (earlier releases combine repeated YAML merge keys differently). The CLI imports it at start-up, so no command runs without it, not even `--version`. `scripts/requirements-ci.txt` pins it for CI. |

Install the runtime requirements into the interpreter your agent uses. From
the project root, with `ATLAS_SKILL` set as in
[A shorter command](/atlas/getting-started/install/#a-shorter-command):

```bash
python3 -m pip install -r "$ATLAS_SKILL/scripts/requirements.txt"
```

## Step 2: Pick install targets

APM deploys the skill into each target runtime's skill folder. The repository's `Consumer install` CI job installs the package into disposable consumers with these two target sets and requires `.agents/skills/atlas/SKILL.md` to exist after each:

```bash
apm install atlas@atlas --target agent-skills
apm install atlas@atlas --target claude,codex,copilot,cursor,gemini,grok-build,kiro,opencode,windsurf
```

The `agent-skills` target is the shared Agent Skills layout, `.agents/skills/atlas/`. Packages are cached under `apm_modules/`, and resolved versions are recorded in `apm.lock.yaml`.

The installed skill folder, for example `.agents/skills/atlas`, is what these pages call `$ATLAS_SKILL`; the [`atlas` shorthand](/atlas/getting-started/install/#a-shorter-command) runs `python3 "$ATLAS_SKILL/scripts/atlas.py"`. Agents run the CLI from the card's `skill_path` and never resolve it relative to the consumer project.

:::caution
The installed skill folder is not a store. Never initialise, mount or write knowledge under `$ATLAS_SKILL/references/atlas` or anywhere else in the skill package. Stores live in your project's Git repository, for example `.atlas/<host>/<org>/<repo>/`. See [Organise stores](/atlas/guides/organise-stores/).
:::

## Step 3: Invoke the skill

In an agent session, address the skill by name:

```text
/atlas How can I get started?
/atlas Recall what we know about <topic> from the project Atlas.
/atlas Remember this decision and its source: <decision and source>.
```

For your project, the agent works on your store, such as the Quickstart's `github.com/example-org/example-project`.

`SKILL.md` also names a **maintainers' default store**, `github.com/sergio-sisternes-epam/atlas-atlas` on `main`, which holds process memory about the Atlas skill itself. It applies when the subject is Atlas; it is not a continuation of your project's store. When the skill works on it, it mounts it at `<git-root>/.atlas/github.com/sergio-sisternes-epam/atlas-atlas`.

## Step 4: Understand the router

`SKILL.md` does not operate a store by itself. Before any query or store change, the agent must:

1. **Activate.** Emit an **activation card** as a fenced `text` block. An unfenced card counts as incomplete.
2. **Load the playbook.** Load the playbook named by `path_module`.
3. **Follow it.** Run only the `atlas` commands that playbook prescribes.

A formal query or write on an existing store starts with path `mount`. For the Quickstart's shared store:

```text
skill: atlas
skill_path: <project>/.agents/skills/atlas
mode: run
subject: example-project
path: mount
path_module: references/paths/mount.md
intent: recall what we know about CLI pinning
atlas_id: github.com/example-org/example-project
ref: atlas
root: <set after resolve>
```

Once `root` is resolved, the agent emits the operational card (`path: recall | remember | work | landscape | schema | configure | ci | memory-migrate`) and loads that module. Mount-first is not the whole routing model: creating a store starts with path `init`, relocating or rehosting one starts with path `migrate`, and the explanation paths (`help`, `getting-started`) use `mode: discussion`, skip mount and never run the operation they explain.

[Agent sessions](/atlas/getting-started/agent-sessions/#worked-scenarios) walks through worked scenarios: creating a store, the designed inventory an agent writes before a `lesson`, live `decision` or `recipe`, a human's request to review first, declined persistence, and handing a rejected thesis to the companion `discuss` skill.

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
- **Current-theory writes.** A `lesson`, live `decision` or `recipe` needs a designed inventory (path, type, one-line claim, source URIs) before the write. Human approval is not a default gate, but a requested review holds the write.
- **Wrong frame.** When the human explicitly rejects a comparison or thesis, the agent hands over to the companion `discuss` skill's terminate path, or stops if `discuss` is not installed.
- **Write home.** Persistence happens only in the active Git repository, never in the skill package.
- **Schema changes.** These go through path `schema` and the CLI. Agents never hand-edit `CONTRACT.json` or `schema.d/`.
- **Help.** Help explains; it never executes.

## What is and is not shipped

APM installs the package's whole tree into consumers **except** `.apm/`. Atlas keeps material for its own development there:

| Folder | Contents | Shipped to consumers |
| --- | --- | --- |
| `.apm/evals/` | Vally eval specs for the skill. | No. |
| `.apm/docs/` | The source of this documentation site. | No. |
| `.apm/skills/code-review/`, `.apm/skills/panel-review/` | Skills used to review Atlas's own pull requests. | `apm.yml` lists them under `includes`, so do not assume they are left out. |

The `Consumer install` CI job checks only specific patterns. After each install it fails if `.agents/skills/atlas/SKILL.md` is missing, or if the install contains `.agents/skills/atlas/site`, a `*.eval.yaml` file, an `evals` folder or Astro docs-site files. It does not check for the review skills. It runs on pushes to `main` and on pull requests from branches in the Atlas repository, and is skipped for pull requests from forks. See [What the package ships](/atlas/getting-started/install/#what-the-package-ships) for the full list of triggers.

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
- `references/paths/mount.md`
- `references/paths/remember.md`
- `references/recipes/gated-memory-building.md`
- `references/recipes/terminate-wrong-path.md`
- `references/paths/help.md`
- `references/raw-jdex.md`
- `scripts/requirements.txt`
- `scripts/requirements-ci.txt`
- `scripts/atlas_cli/core/compile_v015.py`
- `.apm/evals/triggers.eval.yaml`
- `.apm/evals/behavior.eval.yaml`
- `.github/workflows/ci.yml`

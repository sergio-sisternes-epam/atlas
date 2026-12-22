---
title: Optimise a store
description: Use the standalone atlas_optimise.py helper to plan, review and apply evidence-gated gist and schema fills and four-layer tidy repairs for one target folder.
---

`scripts/atlas_optimise.py` is an operator-run helper that fills and tidies a store's upper layers. It fills missing gists and schemas, but only from text already on disk, and it repairs index cues and schema coverage. It is **not** an `atlas` verb. Install, init, compile and memory-migrate never call it, and it never writes `CONTRACT.json` or `SCHEMA.json`. Every run is a dry-run plan first, then an explicit apply of the tasks you selected.

The outputs below come from a real run on a scratch store whose `retries/` folder had a memory page without a gist. For the layer model, read [Memory layers](/atlas/concepts/memory-layers/). The full option list is in [atlas_optimise.py](/atlas/reference/cli/atlas-optimise/).

:::caution
Optimise is never automatic. Run it only when an operator has chosen a target. Cost scales with scope. The default ceiling is 200 pages examined, and a plan over the ceiling is refused. A whole-store `full` run must be serial: never start a second `full` on any store until the first has finished.
:::

## Step 1: Start from a clean, committed store

The plan records the Git tip and the sha256 of every file each task touches. Commit first so that the receipt has a tip and the dirty flag is false. Uncommitted parents are excluded from fill.

```bash
git status --short          # nothing to commit
atlas compile --root . --dry-run
```

## Step 2: Plan (dry run)

```bash
python3 <atlas-skill>/scripts/atlas_optimise.py plan \
  --root . --target retries --out-dir ../optimise-retries
```

`--out-dir` must be outside the store. Otherwise the helper refuses: `atlas-optimise: refused: --out-dir must be outside the store root (plan never writes in the store)` (exit 2). The plan writes:

| File | Contents |
| --- | --- |
| `plan.json` | `atlas-optimise-plan/v1`: the source (root, target, head, dirty, mode, contract file and sha256), tasks per folder, counts, security summary, residuals and cost. |
| `receipt.json` | `atlas-optimise-receipt/v1`: fetch OK, tip, counts, residuals, security scan and cost against the ceiling. `fleet_ready` is always `false`. |
| `tasks/<folder>.md` | One checklist per top-level folder, plus `tasks/root.md` for root files. |

The task list for `retries/`:

```markdown
# atlas-optimise tasks: retries/

Source: `<store>` at `df5a194495a83d89ac063ee52109f60ff7ccdcab` (dirty: False); target `retries`; mode `path`; contract `CONTRACT.json` `0.13.0`; helper 0.14.2.

Classes: auto = apply does it; opt-in = needs --include-opt-in; confirm = needs --confirm <id>; handoff = another path does it; report = information; blocked = a gate failed.

- [ ] **confirm** `layer-skip-cue:retries/index.md:jitter.memory.md`
  - remove line 4 of retries/index.md: index cues memory page retries/jitter.memory.md directly; recall reaches it through the folder schema
- [ ] **confirm** `missing-gist-fill:retries/jitter.memory.md`
  - create gist for retries/jitter.memory.md from the evidence pack (plain parent description)
```

Plan exits 0 when there are no tasks, 1 when tasks are listed, and 2 when refused.

If the store still uses `SCHEMA.json` or has `type: frame` pages, the plan contains a `contract-precondition` task and every other task is blocked. Run path `memory-migrate` with `--batch contract-file` first (see [Upgrade a store](/atlas/guides/upgrade-a-store/)), then plan again.

## Step 3: Review every task

Read each folder's list before any apply. Each task has a class:

| Class | Applied by |
| --- | --- |
| `auto` | `apply` with no extra flags |
| `opt-in` | `apply --include-opt-in` (suffix renames) |
| `confirm` | `apply --confirm <task-id>` for each id |
| `handoff` | another path (`remember`, `memory-migrate`); never applied here |
| `report` | information only |
| `blocked` | a gate failed, such as security, restricted text or contract precondition |

Fill tasks are evidence-gated, and none are planned with `--tidy-only`:

| Kind | What it does |
| --- | --- |
| `missing-gist-fill` | Creates a gist for a parent of type `experience`, `decision`, `lesson`, `recipe`, `document`, `memory` or `page`. Same-folder peers that already relate or share a `work_id` share one gist, with up to five parents. The description is the parent's own description or its first complete claim sentence. |
| `gist-body-enrich` | Fixes a gist description that is missing or no longer present in its parent. |
| `schema-fill` | Writes a minimal schema for a folder that has gists but no schema, citing gist titles and descriptions. |

Tidy repairs:

| Kind | Class | What it does |
| --- | --- | --- |
| `dead-index-cue` | auto | Removes an `index.md` line whose only link is to a missing page. |
| `schema-index-cue` | auto | Cues a schema at the top of its folder `index.md`. |
| `uncovered-gist` | auto or handoff | Adds the gist to the folder's only schema `relates_to`. It is handoff when the folder has no schema or several. |
| `dead-schema-member` | auto | Drops a schema `relates_to` entry whose gist is gone. |
| `stale-gist-description` | auto or handoff | Copies the memory's `description` verbatim into the gist. |
| `layer-skip-cue` | confirm | Removes an index line that cues a gist or memory page directly. |
| `layer-suffix` | opt-in | Renames an unsuffixed `type: gist`, `schema` or `memory` page and rewrites inbound links. |

Subject clustering (`--subject-folder <folder>:<stem>`) plans confirm-class moves for same-stem pages. Layer pages hand off to path `remember`.

`plan.json` shows the evidence behind each fill:

```json
{
  "id": "missing-gist-fill:retries/jitter.memory.md",
  "kind": "missing-gist-fill",
  "class": "confirm",
  "folder": "retries",
  "paths": ["retries/jitter.gist.md", "retries/jitter.memory.md"],
  "action": "create gist for retries/jitter.memory.md from the evidence pack (plain parent description)",
  "evidence": {
    "parent": "retries/jitter.memory.md",
    "sufficient": true,
    "reason": "plain parent description",
    "extract": "Workers add up to 20 percent random jitter to each retry delay.",
    "excerpt_rule": "parent-description",
    "auto_eligible": true
  }
}
```

## Step 4: Apply the selected tasks

```bash
python3 <atlas-skill>/scripts/atlas_optimise.py apply \
  --root . --target retries --plan ../optimise-retries/plan.json \
  --confirm missing-gist-fill:retries/jitter.memory.md
```

```json
{
  "applied": ["missing-gist-fill:retries/jitter.memory.md"],
  "residual_counts": { "tasks": 2, "confirm": 1, "auto": 1 }
}
```

The new gist quotes its parent verbatim:

```markdown
---
type: gist
title: Retry jitter for the sync worker gist
created: 2026-11-05
description: Workers add up to 20 percent random jitter to each retry delay.
origin: derived
sensitivity: internal
relates_to:
  - path: retries/jitter.memory.md
    kind: derived_from
---

## Content

Workers add up to 20 percent random jitter to each retry delay.
```

Apply follows these rules:

- **Stale plans.** It re-checks HEAD and the sha256 of every file the selected tasks touch, including evidence sources. Any change means a stale plan: exit 2, nothing written. For example: `atlas-optimise: refused: stale plan: retries/jitter.gist.md changed since plan; re-run plan`.
- **Security scan.** It scans again before writing and refuses to promote secret-class or `sensitivity: restricted` text.
- **Parent pages.** It never edits parent claim text.
- **Commits.** It never commits or pushes.
- **Exit codes.** 0 means no residual tasks, 1 means residual tasks remain, and 2 means refused with nothing written.

## Step 5: Verify, then re-plan

```bash
atlas compile --root . --dry-run
```

One fill can create the next task. Here the new gist was not yet listed by the folder schema:

```text
CRITICAL (1):
  [schema_folder] retries/jitter.gist.md: gist retries/jitter.gist.md is not listed by any same-folder type=schema page via relates_to kind=related
FAIL — critical issues present
```

Plan again into a fresh out-dir. The plan now lists an `auto` task:

```markdown
- [ ] **auto** `uncovered-gist:retries/jitter.gist.md`
  - add retries/jitter.gist.md to relates_to (kind related) of the only folder schema retries/retries.schema.md
```

Apply it (no `--confirm` is needed for `auto`) and compile again:

```text
ok — no issues
```

Repeat plan → review → apply → compile until only `handoff`, `report` or `blocked` tasks remain. A residual `missing_gist` caused by insufficient evidence is expected, and it is not a failure. Commit the result under the store's normal remember rules.

## Modes

| Option | Value | Default | Meaning |
| --- | --- | --- | --- |
| `--optimise-mode` | `path`, `full`, `custom`, `incremental` | `path` | `path` fills inside `--target`. `full` requires `--target .` and is serial only. `custom` needs at least one `--custom-tree`. `incremental` reads the committer-clock Git window. |
| `--since-hours` | integer | 24 (incremental) | Incremental window. Also filters `custom`. Refused with `path` and `full`. |
| `--custom-tree` | path prefix | — | Repeatable. Refused with `path` and `full`. |
| `--tidy-only` | flag | off | Plan tidy repairs only. |
| `--auto-verbatim` | flag | off | Lets a verbatim evidence fill be `auto` rather than `confirm`. |
| `--fill-sensible` | flag | on (named default) | States the default posture. It does not force a gist on every page. |
| `--cost-ceiling` | pages | 200 | Maximum pages examined in the resolved scope. |
| `--pilot` | flag | off | Records the run as a pilot. It still does not authorise fleet use. |

`--optimise-mode full --target retries` is refused: `optimise_mode=full requires --target . so whole-store cost is never accidental; Full is serial only`.

Before claiming a store is fleet-ready, follow the pilot sequence in `references/paths/atlas-optimise.md`:

1. Run one subject with `path` or `incremental`.
2. Run a heavier pilot with `path` or `incremental`.
3. Only then run `full`.

Have the operator spot-check ten filled gists along the way.

## Sources

- `scripts/atlas_optimise.py`
- `references/paths/atlas-optimise.md`
- `SKILL.md`

---
title: Optimise a store
description: Use the standalone atlas_optimise.py helper to plan, review and apply evidence-gated gist and schema fills and four-layer tidy repairs for one target folder.
---

`scripts/atlas_optimise.py` is an operator-run helper that fills and tidies a store's upper layers. It fills missing gists and schemas, but only from text already on disk, and it repairs index cues and schema coverage. It is **not** an `atlas` verb. Install, init, compile and memory-migrate never call it, and it never writes `CONTRACT.json`. Every run is a dry-run plan first, then an explicit apply of the tasks you selected.

The outputs below come from a real run on a scratch store at `/work/example-atlas`. Its `retries/` folder had a memory page without a gist, a gist whose description no longer matched its parent, and an index line that cued a memory page directly. For the layer model, read [Memory layers](/atlas/concepts/memory-layers/). The full option list is in [atlas_optimise.py](/atlas/reference/cli/atlas-optimise/). The examples use `$ATLAS_SKILL` and the `atlas` shorthand from [A shorter command](/atlas/getting-started/install/#a-shorter-command).

:::caution
Optimise is never automatic. Run it only when an operator has chosen a target. Cost scales with scope. The default ceiling is 200 pages examined, and a plan over the ceiling is refused. A whole-store `full` run must be serial: never start a second `full` on any store until the first has finished.
:::

:::danger[Plans contain store text]
`plan.json`, the task lists and the receipts quote page text: evidence extracts, source lines, proposed gist bodies and index lines. Only promotion tasks that the security scan blocks or hands off are redacted. Treat the out-dir as being as sensitive as the store itself: keep it out of every repository, do not attach it to tickets or pull requests, and delete it when you are done.
:::

## Step 1: Start from a clean, committed store

The plan records the Git tip and the sha256 of every file each task touches. Commit first so that the receipt has a tip and the dirty flag is `False`.

In `path` mode (the default), in `full` mode and in `custom` mode without `--since-hours`, uncommitted pages are **not** left out: an uncommitted edit to a parent page is used as evidence and can be quoted into a new gist. Only `incremental` mode, and `custom` mode with `--since-hours`, leave uncommitted parents out of fill. A clean tree is the only way to be sure that every fill quotes reviewed text.

Run the blocks in the same Bash shell, starting at the project root. The `review` function prints the command's JSON and uses `jq` to check a non-zero result. It lets the walkthrough continue only for the specified exit code **and** finding. A refusal, an unexpected finding or a missing report still stops the shell.

```bash
set -euo pipefail
store="$(atlas resolve github.com/example-org/example-atlas)"
test -n "$store"
cd "$store"
changes="$(git status --porcelain)"
test -z "$changes"

review() {
  local expected=$1 filter=$2 result rc=0
  shift 2
  result="$("$@")" || rc=$?
  printf '%s\n' "$result"
  case "$rc" in
    0) ;;
    "$expected")
      test -n "$result" || return "$rc"
      jq -e "$filter" <<<"$result" >/dev/null || return "$rc" ;;
    *) return "$rc" ;;
  esac
}

review 2 '[.critical[] | [.id, .path]] == [["stale_upper_page", "retries/backoff.gist.md"]]' \
  atlas compile --root . --dry-run --json
```

This store starts with one critical finding: the stale description on `backoff.gist.md` (compile exit 2). Review the report before planning. A clean compile exits 0; blocking warnings alone (exit 1) or any other critical findings need attention first.

The examples below run inside the store and write the plan to `../optimise-out`. `--out-dir` only has to be outside the store root. If the store is mounted inside a project, `../optimise-out` is inside that project's work tree; pick a directory outside every repository instead, and use the same path in the `apply` step.

## Step 2: Plan (dry run)

```bash
review 1 '.counts.tasks > 0' python3 "$ATLAS_SKILL/scripts/atlas_optimise.py" plan \
  --root . --target retries --out-dir ../optimise-out
```

An out-dir inside the store is refused: `atlas-optimise: refused: --out-dir must be outside the store root (plan never writes in the store)` (exit 2). Excerpt of the plan's standard output (the full `receipt` object is trimmed):

```json
{
  "target": "retries",
  "counts": { "tasks": 4, "confirm": 3, "auto": 1 },
  "optimise_mode": "path",
  "precondition": false,
  "written": [
    "/work/optimise-out/plan.json",
    "/work/optimise-out/tasks/retries.md",
    "/work/optimise-out/receipt.json"
  ],
  "per_folder": { "retries": 4 }
}
```

The plan writes:

| File | Contents |
| --- | --- |
| `plan.json` | `atlas-optimise-plan/v1`: the source (root, target, head, dirty, mode, contract file and sha256), tasks per folder, counts, `unreadable` pages, security summary, residuals and cost. |
| `receipt.json` | `atlas-optimise-receipt/v1`: fetch OK, tip, counts, residuals, security scan and cost against the ceiling. `fleet_ready` is always `false`. |
| `tasks/<folder>.md` | One checklist per folder that has tasks; `tasks/root.md` for files at the store root. |

The task list for `retries/`, verbatim:

```markdown
# atlas-optimise tasks: retries/

Source: `/work/example-atlas` at `ee5fcc1a5547550c31280263a191142c6c21b781` (dirty: False); target `retries`; mode `path`; contract `CONTRACT.json` `0.13.0`; helper 0.15.0.

Classes: auto = apply does it; opt-in = needs --include-opt-in; confirm = needs --confirm <id>; handoff = another path does it; report = information; blocked = a gate failed.

- [ ] **auto** `stale-gist-description:retries/backoff.gist.md`
  - set gist description of retries/backoff.gist.md to the memory description of retries/backoff.memory.md verbatim (copy up; the memory page is not edited)
- [ ] **confirm** `gist-body-enrich:retries/ceiling.gist.md`
  - rewrite retries/ceiling.gist.md description from the evidence pack (plain parent description); parent text is not edited
- [ ] **confirm** `layer-skip-cue:retries/index.md:jitter.memory.md`
  - remove line 4 of retries/index.md: index cues memory page retries/jitter.memory.md directly; recall reaches it through the folder schema
- [ ] **confirm** `missing-gist-fill:retries/jitter.memory.md`
  - create gist for retries/jitter.memory.md from the evidence pack (plain parent description)
```

`helper 0.15.0` is the helper's package version, the Atlas release. `0.13.0` is the contract's [base stamp](/atlas/reference/contract/#atlas_release-stamps), written by `atlas init`; it is a contract-format version, not a release.

Plan exits 0 when there are no tasks (skip review and apply), 1 when tasks are listed, and 2 when refused.

### What the plan reads

The plan reads Markdown under the store root, and leaves out:

- **Other stores.** Paths of mesh members that are excluded, invalid or not mounted are never read. If the store root itself is such a member, the plan is refused with `store root is not a permitted mesh member`.
- **Raw evidence.** `*.raw.md` envelopes, hard-link aliases of raw envelopes or payloads, and `type: raw` pages.
- **Unclassifiable pages.** A concept page whose front matter cannot be read is skipped and listed under `unreadable` in `plan.json`.

If the project's mesh cannot be discovered (for example, `atlas-mesh.json` is malformed), the helper prints this on stderr and carries on:

```text
warning: consumer discovery failed; optimiser is skipping nested paths
```

It then reads only the files directly in the store root, so every folder is invisible. The task list shows `dirty: None`, and a plan for a folder can exit 0 with no tasks. A run that printed this warning is incomplete, not clean: fix the mesh and plan again.

### Contract precondition

The plan opens a `contract-precondition` handoff task when the contract is not `CONTRACT.json` with a current stamp and the current memory layers, **or** when any `type: frame` page remains, even under a current contract. Its paths name the contract file and every frame page. While it is open, every other task is blocked, and apply refuses with `contract precondition open: run path memory-migrate (operator-chosen) and re-plan`. Upgrade the store first (see [Upgrade a store](/atlas/guides/upgrade-a-store/)), then plan again.

## Step 3: Review every task

Read each folder's list, and the matching entries in `plan.json`, before any apply. Each task has a class:

| Class | Applied by |
| --- | --- |
| `auto` | Every `apply` of the plan, with no extra flags |
| `opt-in` | `apply --include-opt-in` (suffix renames) |
| `confirm` | `apply --confirm TASK_ID` for each id |
| `handoff` | another path (`remember`, `memory-migrate`); never applied here |
| `report` | information only |
| `blocked` | a gate failed, such as security, restricted text or contract precondition |

Fill tasks are evidence-gated, and none are planned with `--tidy-only`:

| Kind | What it does |
| --- | --- |
| `missing-gist-fill` | Creates a gist for a parent of type `experience`, `decision`, `lesson`, `recipe`, `document`, `memory` or `page`. Same-folder peers that already relate or share a `work_id` share one gist, with up to five parents. The description is the parent's own description or its first complete claim sentence. |
| `gist-body-enrich` | For a gist whose description is missing or no longer found in any parent: sets the description from the evidence **and replaces the whole gist body** with a generated `## Content` section. Everything after the front matter is lost, including authored notes and `## Related` sections. |
| `schema-fill` | Writes a minimal schema for a folder that has gists but no schema, citing gist titles and descriptions. Always `confirm`. |

:::danger[gist-body-enrich replaces the authored body]
The task's action text only mentions the description, but apply rewrites the entire body. `evidence.proposed.body` in `plan.json` is the complete new body. With `--auto-verbatim`, this task can become `auto` and is applied without `--confirm`. Before you apply it, read the proposed body, copy anything authored that must survive, and restore it afterwards in a reviewed edit.
:::

From the run above, `git diff` after confirming `gist-body-enrich:retries/ceiling.gist.md`:

```diff
@@ -2,7 +2,7 @@
 type: gist
 title: Retry ceiling
 created: 2026-11-05
-description: Our hand-written summary of the retry ceiling.
+description: We cap the sync worker retry delay at 60 seconds.
 origin: derived
 sensitivity: internal
 relates_to:
@@ -12,8 +12,4 @@ relates_to:
 
 ## Content
 
-Authored note: the March incident review explains why we chose 60 seconds.
-
-## Related
-
-- [Retries schema](retries.schema.md)
+We cap the sync worker retry delay at 60 seconds.
```

A `schema-fill` may list gists that the same plan creates. Apply refuses it unless those fill tasks are applied in the same run. Confirming the schema alone fails:

```text
atlas-optimise: refused: schema-fill:queues: schema member queues/depth.gist.md is not on disk and is not created by this apply
```

Confirm the gist fill and the schema fill together: `--confirm missing-gist-fill:queues/depth.memory.md --confirm schema-fill:queues`.

Tidy repairs:

| Kind | Class | What it does |
| --- | --- | --- |
| `dead-index-cue` | auto | Removes an `index.md` line whose only link is to a missing page. |
| `schema-index-cue` | auto | Cues a schema at the top of its folder `index.md`. |
| `uncovered-gist` | auto or handoff | Adds the gist to the folder's only schema `relates_to`. It is handoff when the folder has no schema or several. |
| `dead-schema-member` | auto | Drops a schema `relates_to` entry whose gist is gone. |
| `stale-gist-description` | auto or handoff | Copies the memory's `description` verbatim into the gist. |
| `layer-skip-cue` | confirm | Removes an index line that cues a gist or memory page directly. |
| `layer-suffix` | opt-in | Renames an unsuffixed `type: gist`, `schema` or `memory` page and rewrites inbound links anywhere in the readable store. |

Subject clustering (`--subject-folder FOLDER:STEM`) plans confirm-class moves for same-stem pages. Moves also rewrite links anywhere in the readable store. Layer pages hand off to path `remember`.

Excerpt of `plan.json`: the evidence behind the gist fill (`hashes`, `sources` and the rest of `evidence` are trimmed):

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

Apply applies every `auto` task in the plan, plus the tasks you name. In this run, confirming two tasks also applied the `auto` stale-description fix:

```bash
review 1 '.residual_counts.tasks > 0' python3 "$ATLAS_SKILL/scripts/atlas_optimise.py" apply \
  --root . --target retries --plan ../optimise-out/plan.json \
  --confirm missing-gist-fill:retries/jitter.memory.md \
  --confirm gist-body-enrich:retries/ceiling.gist.md
```

Excerpt (the `receipt` object is trimmed):

```json
{
  "applied": [
    "missing-gist-fill:retries/jitter.memory.md",
    "gist-body-enrich:retries/ceiling.gist.md",
    "stale-gist-description:retries/backoff.gist.md"
  ],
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

- **Stale plans.** It re-checks HEAD and the sha256 of every file the selected tasks touch, including evidence sources. Any change means a stale plan, and nothing is written. For example: `atlas-optimise: refused: stale plan: retries/jitter.gist.md changed since plan; re-run plan`.
- **Inventory.** A plan that names a path outside the permitted inventory is refused with `plan uses a path outside the permitted optimiser inventory`. A plan file kept inside another mesh member's path is refused too. Ids passed to `--confirm` must exist in the plan and be confirm-class.
- **Security scan.** It scans again before writing and refuses to promote secret-class or `sensitivity: restricted` text.
- **Parent pages and contract.** It never edits parent claim text and never writes the contract file. If either changes during apply, the run is refused and rolled back.
- **Rollback.** Writes go through a journal, and any failure rolls them back. If the rollback itself fails, the refusal includes `rollback incomplete; failed paths: ...`, and those files are left in an unknown state: compare them with `git status` and `git diff` before doing anything else.
- **Apply receipt.** When the plan sits outside the store, `receipt-apply.json` is written next to it after the edits are complete. A failure at that point leaves the edits in place without a receipt.
- **Commits.** It never commits or pushes. Review the whole store diff, not only the target folder: renames and moves rewrite links in other folders too.
- **Exit codes.** 0 means no residual tasks, 1 means residual tasks remain, and 2 means refused with nothing written, or rolled back.

## Step 5: Verify, then re-plan

A successful apply does not mean the store compiles. This apply left two tasks (exit 1). Compile again to see what still needs repair:

```bash
review 2 '[.critical[] | [.id, .path]] == [["schema_folder", "retries/jitter.gist.md"]]' \
  atlas compile --root . --dry-run --json
```

One fill can create the next task. Here compile exited 2 because the folder schema did not yet list the new gist. Excerpt:

```json
{
  "critical": [{
    "id": "schema_folder",
    "path": "retries/jitter.gist.md",
    "msg": "gist retries/jitter.gist.md is not listed by any same-folder type=schema page via relates_to kind=related"
  }]
}
```

Plan again into a fresh out-dir (for example `../optimise-out-2`). This time the plan lists an `auto` task:

```markdown
- [ ] **auto** `uncovered-gist:retries/jitter.gist.md`
  - add retries/jitter.gist.md to relates_to (kind related) of the only folder schema retries/retries.schema.md
```

Review and apply that plan using the new out-dir and the task IDs from the new plan. No `--confirm` is needed for `auto`. Once the repairs are complete, run the final compile **without** `review`: it must exit 0.

```bash
atlas compile --root . --dry-run
```

```text
ok — informational findings only
```

Repeat plan → review → apply → compile until compile exits 0 and only `handoff`, `report` or `blocked` tasks remain. A residual `missing_gist` caused by insufficient evidence is expected, and it is not a failure. Commit the result under the store's normal remember rules, then delete the out-dirs.

## Modes

| Option | Value | Default | Meaning |
| --- | --- | --- | --- |
| `--optimise-mode` | `path`, `full`, `custom`, `incremental` | `path` | `path` fills inside `--target`. `full` requires `--target .` and is serial only. `custom` needs at least one `--custom-tree`. `incremental` reads the committer-clock Git window. |
| `--since-hours` | integer | 24 (incremental) | Incremental window. Also filters `custom`. Refused with `path` and `full`. |
| `--custom-tree` | path prefix | — | Repeatable. Refused with `path` and `full`. With `incremental`, it narrows the Git window. |
| `--tidy-only` | flag | off | Plan tidy repairs only. |
| `--auto-verbatim` | flag | off | Lets a verbatim evidence fill, including `gist-body-enrich`, be `auto` rather than `confirm`. |
| `--fill-sensible` | flag | off | Names the default posture: fill is planned unless `--tidy-only` is given, with or without this flag. It does not force a gist on every page. |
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

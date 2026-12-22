---
title: atlas_optimise.py
description: The operator-chosen optimise helper — plan (dry-run) and apply tidy and fill tasks for one target folder, with every flag and exit code.
---

`scripts/atlas_optimise.py` plans and applies optimisation tasks for one operator-named target folder. These are tidy repairs, plus gist and schema fills built from evidence packs. It is a standalone helper, not an `atlas` subcommand. Install, init, compile and memory-migrate never call it. It never writes a contract file, never invents text and never commits. See [Optimise a store](/atlas/guides/optimise-a-store/) for the procedure.

## Synopsis

```bash
python3 <atlas-skill>/scripts/atlas_optimise.py plan --root <store> --target <folder|.> \
  [--optimise-mode path|full|custom|incremental] [--since-hours N] [--custom-tree PREFIX]... \
  [--tidy-only] [--auto-verbatim] [--fill-sensible] [--cost-ceiling PAGES] [--pilot] \
  [--out-dir DIR] [--subject-folder FOLDER:STEM]... [--json]
python3 <atlas-skill>/scripts/atlas_optimise.py apply --root <store> --target <folder|.> \
  --plan plan.json [--include-opt-in] [--confirm ID]... [--json]
```

## Options

| Option | Verb | Default | Meaning |
|---|---|---|---|
| `--root` | both | required | Atlas store root. |
| `--target` | both | required | Folder inside the store, or `.` for the store root. A symlink or non-directory is refused. |
| `--json` | both | off | Print the full JSON result instead of the summary. |
| `--out-dir` | plan | — | Write `plan.json`, `receipt.json` and `tasks/<folder>.md` here. Must be outside the store. |
| `--subject-folder` | plan | — | Operator-named subject folder as `<folder>:<stem>`; plans confirm-class moves. Repeatable. |
| `--optimise-mode` | plan | `path` | `path` (fill on), `full` (target must be `.`; serial only), `custom` (`--custom-tree` prefixes), `incremental` (Git commit window). |
| `--since-hours` | plan | 24 in `incremental` | Committer-clock window in hours. Also filters `custom`. Refused with `path` and `full`. Must be ≥ 1. |
| `--custom-tree` | plan | — | Path prefix for `custom` mode. Repeatable. Refused with `path` and `full`. With `incremental`, it intersects the Git window. |
| `--tidy-only` | plan | off | Plan tidy repairs only, no fill tasks. |
| `--auto-verbatim` | plan | off | Opt in to auto-class verbatim evidence-pack fills (fills are confirm-class by default). |
| `--fill-sensible` | plan | off | Names the default posture: useful same-folder gists when evidence supports them. The receipt's `fill_sensible` is `true` unless `--tidy-only` is set. |
| `--cost-ceiling` | plan | `200` | Maximum pages examined in the resolved scope. |
| `--pilot` | plan | off | Record the run as a pilot. The receipt still does not authorise a fleet-wide apply. |
| `--plan` | apply | required | `plan.json` produced by `plan`. |
| `--include-opt-in` | apply | off | Also apply opt-in tasks (suffix renames). |
| `--confirm` | apply | — | Apply this confirm-class task id. Repeatable. |
| `-h`, `--help` | both | — | Show help and exit. |

## Behaviour

**plan** writes nothing in the store. It refuses (exit 2) when:

- the root or target is invalid;
- `--out-dir` is inside the store;
- a mode and flag conflict (e.g. `--since-hours` with `path`);
- `full` is used without `--target .`;
- `custom` is used without `--custom-tree`;
- `--cost-ceiling` is negative or exceeded;
- a `--subject-folder` value is malformed.

`full` prints a "serial only" warning on stderr. Each task has a class: `blocked`, `handoff`, `auto`, `opt-in`, `confirm` or `report`.

Task kinds:

- Fills: `missing-gist-fill`, `gist-body-enrich`, `schema-fill`.
- Tidies: `dead-index-cue`, `layer-skip-cue`, `dead-schema-member`, `uncovered-gist`, `stale-gist-description`, `schema-index-cue`.
- Moves: `layer-suffix`, `subject-cluster`, `work-cluster`.

The plan is a `handoff` with a contract precondition when the store is not on the current contract shape or still has `frame` pages. In that case, run [`atlas memory-migrate`](/atlas/reference/cli/memory-migrate/) first. Text with secrets, PII or restricted sensitivity is blocked and never copied into the plan.

**apply** refuses (exit 2, nothing written) when:

- the plan was made for a different root or target;
- the contract precondition is open;
- `HEAD` or any selected task's file hashes changed since the plan was made;
- a `--confirm` id is unknown or not confirm-class.

It applies `auto` tasks, `opt-in` tasks with `--include-opt-in`, and confirm tasks named with `--confirm`, in a fixed kind order. It never applies `handoff`, `report` or `blocked` tasks. Move tasks are gated again at apply time. All writes are journalled. If an apply fails, edits parent claim text, or changes the contract file, it rolls the touched paths back and refuses. When the plan file is outside the store, the apply receipt is written next to it as `receipt-apply.json`.

:::caution
`apply` edits and renames pages in the working tree without committing. Review the diff, run [`atlas compile`](/atlas/reference/cli/compile/), and commit yourself. Re-plan after every apply.
:::

## Output

Structured JSON goes to stdout; diagnostics go to stderr. A refusal prints `{"ok": false, "refused": "<reason>"}` on stdout and `atlas-optimise: refused: <reason>` on stderr.

- **plan** summary keys: `target`, `counts`, `optimise_mode`, `precondition`, `written`, `per_folder`, `receipt`.
- **apply** summary keys: `applied`, `residual_counts`, `receipt`.
- **apply** with `--json`: `schema` (`atlas-optimise-apply/v1`), `root`, `target`, `applied`, `residual_counts`, `residual`, `receipt`.
- **Receipt** (`atlas-optimise-receipt/v1`):
  - run settings: `phase`, `optimise_mode`, `target`, `since_hours`, `custom_tree`, `tidy_only`, `auto_verbatim`, `pilot`, `fill_sensible`;
  - results: `counts`, `applied`, `residuals`, `security`, `cost`, `gates`;
  - fleet and version: `fleet_ready` (always `false`), `package_version`.

## Exit codes

| Verb | `0` | `1` | `2` |
|---|---|---|---|
| `plan` | No tasks | Tasks listed | Refused |
| `apply` | Applied, no residual tasks | Applied, residual tasks remain | Refused (nothing written, or rolled back) |

A residual `missing_gist` is not a failure.

## Examples

Real output (trimmed) for a folder with three decisions:

```text
$ python3 <atlas-skill>/scripts/atlas_optimise.py plan --root <store> --target decisions
{
  "target": "decisions",
  "counts": {"tasks": 4, "confirm": 3, "handoff": 1},
  "optimise_mode": "path",
  "precondition": false,
  "written": [],
  "per_folder": {"decisions": 4},
  "receipt": {"schema": "atlas-optimise-receipt/v1", "phase": "plan", ... }
}
# exit 1

$ python3 <atlas-skill>/scripts/atlas_optimise.py plan --root <store> --target decisions --since-hours 5
atlas-optimise: refused: --since-hours conflicts with optimise_mode=path
{"ok": false, "refused": "--since-hours conflicts with optimise_mode=path"}
# exit 2
```

Apply the auto tasks plus one confirmed task:

```bash
python3 <atlas-skill>/scripts/atlas_optimise.py apply --root <store> --target decisions \
  --plan ../optimise-out/plan.json --confirm <task-id>
```

## Sources

- `scripts/atlas_optimise.py`
- `references/paths/atlas-optimise.md`

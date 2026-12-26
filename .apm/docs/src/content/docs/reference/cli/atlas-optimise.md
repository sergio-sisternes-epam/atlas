---
title: atlas_optimise.py
description: The operator-chosen optimise helper — plan (dry-run) and apply tidy and fill tasks for one target folder, with every flag and exit code.
---

`scripts/atlas_optimise.py` plans and applies optimisation tasks for one operator-named target folder. These are tidy repairs, plus gist and schema fills built from evidence packs. It is a standalone helper, not an `atlas` subcommand. Install, init, compile and memory-migrate never call it. It never writes a contract file, never invents text and never commits. See [Optimise a store](/atlas/guides/optimise-a-store/) for the procedure.

## Synopsis

```text
python3 "$ATLAS_SKILL/scripts/atlas_optimise.py" plan --root STORE --target FOLDER \
  [--optimise-mode path|full|custom|incremental] [--since-hours N] [--custom-tree PREFIX]... \
  [--tidy-only] [--auto-verbatim] [--fill-sensible] [--cost-ceiling PAGES] [--pilot] \
  [--out-dir DIR] [--subject-folder FOLDER:STEM]... [--json]
python3 "$ATLAS_SKILL/scripts/atlas_optimise.py" apply --root STORE --target FOLDER \
  --plan PLAN_JSON [--include-opt-in] [--confirm ID]... [--json]
```

`FOLDER` is a folder inside the store, or `.` for the store root. `$ATLAS_SKILL` is the installed skill directory; see [A shorter command](/atlas/getting-started/install/#a-shorter-command).

## Options

| Option | Verb | Default | Meaning |
|---|---|---|---|
| `--root` | both | required | Atlas store root. |
| `--target` | both | required | Folder inside the store, or `.` for the store root. A symlink or non-directory is refused. |
| `--json` | both | off | Print the full JSON result instead of the summary. |
| `--out-dir` | plan | — | Write `plan.json`, `receipt.json` and `tasks/<folder>.md` here. Must be outside the store. Without it, nothing is written and `written` is `[]`. |
| `--subject-folder` | plan | — | Operator-named subject folder as `<folder>:<stem>`; plans confirm-class moves. Repeatable. |
| `--optimise-mode` | plan | `path` | `path` (fill on), `full` (target must be `.`; serial only), `custom` (`--custom-tree` prefixes), `incremental` (Git commit window). |
| `--since-hours` | plan | 24 in `incremental` | Committer-clock window in hours. Also filters `custom`. Refused with `path` and `full`. Must be ≥ 1. |
| `--custom-tree` | plan | — | Path prefix for `custom` mode. Repeatable. Refused with `path` and `full`. With `incremental`, it intersects the Git window. |
| `--tidy-only` | plan | off | Plan tidy repairs only, no fill tasks. |
| `--auto-verbatim` | plan | off | Opt in to auto-class verbatim evidence-pack fills, including `gist-body-enrich` (fills are confirm-class by default). |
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
- the store root is an excluded, invalid or unmounted mesh member;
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
- Moves: `layer-suffix`, `subject-cluster`, `work-cluster`. They rewrite inbound links anywhere in the readable store.

**Inventory.** The plan reads Markdown under the store root. It skips paths of mesh members that are excluded, invalid or not mounted; raw evidence (`*.raw.md`, hard-link aliases of raw envelopes or payloads, and `type: raw` pages); and concept pages whose front matter cannot be classified, which are listed under `unreadable` in `plan.json`. If mesh discovery fails, it prints `warning: consumer discovery failed; optimiser is skipping nested paths` on stderr, reads only the files directly in the store root and reports `dirty` as `None`. A folder plan from such a run can exit 0 with no tasks; treat it as incomplete.

**Uncommitted pages.** In `path`, `full` and `custom` mode without `--since-hours`, uncommitted parent pages are fill evidence. Only `incremental` mode, and `custom` with `--since-hours`, leave them out.

**Contract precondition.** The plan opens a `contract-precondition` handoff when the contract is not `CONTRACT.json` with a current stamp and the current memory layers, or when any `type: frame` page remains. Every other task is then blocked. Upgrade the store first; see [Upgrade a store](/atlas/guides/upgrade-a-store/).

**gist-body-enrich.** For a gist whose description is missing or no longer found in any parent, the task sets the description **and replaces the whole body after the front matter** with a generated `## Content` section (`evidence.proposed.body`). Authored notes and sections in that gist are lost. Its action text only mentions the description, and `--auto-verbatim` can make it `auto`. Review the proposed body and keep a copy of authored material before you apply it.

**schema-fill** is always confirm-class. When its members are gists that the same plan creates, apply refuses it unless those fill tasks are applied in the same run (`schema member ... is not on disk and is not created by this apply`).

**Security.** For promotion tasks that the security scan blocks (secrets, PII or `sensitivity: restricted`) or hands off, the plan drops the extract, body, proposed page and source spans. Every other task, and other plan fields such as index lines, still quote page text, so treat plans, task lists and receipts as sensitive.

**apply** refuses (exit 2) when:

- the plan was made for a different root or target;
- the plan file sits inside a blocked mesh-member path, or the plan names a path outside the permitted inventory;
- the contract precondition is open;
- `HEAD` or any selected task's file hashes changed since the plan was made;
- a `--confirm` id is unknown or not confirm-class;
- a selected `schema-fill` depends on a gist that this apply does not create.

It applies every `auto` task, `opt-in` tasks with `--include-opt-in`, and confirm tasks named with `--confirm`, in a fixed kind order. It never applies `handoff`, `report` or `blocked` tasks. Move tasks are gated again at apply time. All writes are journalled. If an apply fails, edits parent claim text, or changes the contract file, it rolls the touched paths back and refuses. If the rollback itself fails, the refusal includes `rollback incomplete; failed paths: ...`, and those paths need manual repair. When the plan file is outside the store, the apply receipt is written next to it as `receipt-apply.json`, after the journal has closed; if that write fails, the edits stay without a receipt.

:::caution
`apply` edits and renames pages in the working tree without committing. Review the whole store diff (moves rewrite links in other folders), run [`atlas compile`](/atlas/reference/cli/compile/) and commit yourself. Exit 0 from apply does not mean compile passes. Re-plan after every apply.
:::

## Output

Structured JSON goes to stdout; diagnostics go to stderr. A refusal prints `{"ok": false, "refused": "<reason>"}` on stdout and `atlas-optimise: refused: <reason>` on stderr. Discovery warnings also go to stderr.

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

Plan one folder from inside the store into `../optimise-out`. Excerpt of the real output (the `receipt` object is trimmed):

```text
$ python3 "$ATLAS_SKILL/scripts/atlas_optimise.py" plan --root . --target retries --out-dir ../optimise-out
{
  "target": "retries",
  "counts": {"tasks": 4, "confirm": 3, "auto": 1},
  "optimise_mode": "path",
  "precondition": false,
  "written": [
    "/work/optimise-out/plan.json",
    "/work/optimise-out/tasks/retries.md",
    "/work/optimise-out/receipt.json"
  ],
  "per_folder": {"retries": 4},
  "receipt": {"schema": "atlas-optimise-receipt/v1", "phase": "plan", "package_version": "0.14.2"}
}
# exit 1

$ python3 "$ATLAS_SKILL/scripts/atlas_optimise.py" plan --root . --target retries --since-hours 5
atlas-optimise: refused: --since-hours conflicts with optimise_mode=path
{"ok": false, "refused": "--since-hours conflicts with optimise_mode=path"}
# exit 2
```

Apply the plan's auto tasks plus one confirmed task, reading the plan from the same out-dir:

```bash
python3 "$ATLAS_SKILL/scripts/atlas_optimise.py" apply --root . --target retries \
  --plan ../optimise-out/plan.json --confirm missing-gist-fill:retries/jitter.memory.md
```

## Sources

- `scripts/atlas_optimise.py`
- `references/paths/atlas-optimise.md`

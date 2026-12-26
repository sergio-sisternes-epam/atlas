---
title: atlas migrate and atlas promote
description: Copy external content into staging/ with provenance sidecars, then scaffold a durable page from a template and clear the staging item.
---

Together, `atlas migrate` and `atlas promote` bring outside material into a store in two steps. `migrate` copies files into the staging directory without touching anything else. `promote` then creates a durable page skeleton from a template and removes the staging item and its provenance sidecar. Neither command commits, takes the store lock or runs compile. While anything remains in staging, including a sidecar, `atlas compile` fails. For authoring guidance, see [Author knowledge](/atlas/guides/author-knowledge/).

## Synopsis

```text
atlas migrate [--root <store>] [--into DIR] [--json] SOURCE
atlas promote [--root <store>] --to PATH [--type TYPE] [--json] STAGING_FILE
```

## Arguments

| Argument | Command | Meaning |
|---|---|---|
| `SOURCE` | `migrate` | File or directory to copy (`~` is expanded). |
| `STAGING_FILE` | `promote` | File under the store's staging directory. An absolute path is accepted if it resolves inside that directory; a relative path is tried against the store root first, then against the staging directory. |

## Options

| Option | Command | Default | Meaning |
|---|---|---|---|
| `--root TEXT` | both | current directory | Atlas store root. |
| `--into TEXT` | `migrate` | the contract's `structure.staging_dir`, or `staging` | Directory to copy into, relative to the store root. See the caution below. |
| `--to TEXT` | `promote` | required | Target path relative to the store root, e.g. `decisions/foo.memory.md`. |
| `--type TEXT` | `promote` | — | Template type hint, e.g. `experience` or `decision`. |
| `--json` | both | off | Machine-readable output. |
| `--help` | both | — | Show help and exit. |

## Behaviour

**migrate** refuses without a contract file or when `SOURCE` is missing. Otherwise it creates the staging directory and copies files into it:

- A single file is copied to the top level of staging.
- A directory is copied recursively, keeping its relative structure.
- A name that already exists gets a suffix (`name-1.md`, `name-2.md`, …), so nothing is overwritten.
- Each copied file gets a sidecar, `<file>.provenance.json`, holding `migrated_at` (UTC), `source` and `original_name`.

The source is never modified. The sidecar is itself a file in staging, so `atlas compile` reports a critical `no_answerable_in_staging` finding for each copied file and another for its sidecar until both are gone.

:::caution[`--into` does not move the staging directory]
`--into` only changes where `migrate` copies to. `atlas compile` and `atlas promote` always use the contract's `structure.staging_dir`. Files copied anywhere else are walked as ordinary content pages by compile (usually failing with `frontmatter` findings), and `promote` refuses them with `source is not under staging/`.
:::

**promote** resolves `STAGING_FILE` and refuses (exit 2) when:

- there is no contract;
- the file is missing;
- the file is not under the contract's staging directory;
- `--to` resolves outside the store;
- the target already exists.

It then picks a template from the first available directory: the store's `templates.directory` (default `templates/`), then the skill's bundled `references/templates/`, then `<store>/templates`. Within that directory it tries, in order:

1. `<--type>.md`.
2. A file mapped from the target's folder name: `experience` or `experiences`→`experience`, `decision` or `decisions`→`decision`, `recipes`→`recipe`, `work`→`work`.
3. `<target-stem>.md`.
4. The first `*.md` in the directory.

Without any template it writes a minimal `type: note` page.

From the template, `promote`:

- fills in empty `title` (derived from the file name), `created` (today) and `status` (`raw`);
- inserts the comment `<!-- promoted from staging:<name> on <date> — complete claims and links -->`;
- appends `- [<title>](<file>) — promoted (complete me)` to the folder's `index.md`, creating the index if needed;
- deletes the staging file and its `.provenance.json` sidecar, and nothing else. Any other staging material stays, and compile keeps failing until you clear it.

:::caution
`promote` does **not** copy the staging file's content into the new page. It scaffolds from the template and then deletes the staging file. Move the substance into the page (or keep the original `SOURCE`) before promoting, and then finish the agent checklist it prints.
:::

## Output

`migrate` text output names the root, source and staging directory, lists each copied file as `+ <path>`, and then prints a next-steps note. Its `--json` keys are `root`, `source`, `staging_dir`, `copied`, `count` and `note`.

`promote` text output names the root, the `from`/`to` paths, the template and the index touched, followed by the agent checklist. Its `--json` keys are `root`, `from`, `to`, `template`, `index_updated`, `removed_staging`, `checklist` and `note`.

On failure, both commands print `CRITICAL: <reason>` as plain text, even with `--json`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Copied / scaffolded. |
| `2` | Missing contract, missing source, staging file not found or outside staging, target outside the store or already present. |

## Examples

Real output (paths shortened), with `old-notes` holding a single `retro.md`:

```text
$ atlas migrate ../old-notes
atlas migrate — root=<store>
source: <project>/old-notes
staging: staging/ (1 file(s))
  + staging/retro.md

Next: agent turns staging items into claim-bearing OKF pages,
      then `atlas compile` must go green (staging empty).

$ atlas compile
atlas validate — root=<store>
CRITICAL (2):
  [no_answerable_in_staging] staging/retro.md: staging is not empty — compile-in-place required before green
  [no_answerable_in_staging] staging/retro.md.provenance.json: staging is not empty — compile-in-place required before green
mesh: no mesh fragments found — mesh step skipped
FAIL — critical issues present

$ atlas promote retro.md --to decisions/cache-ttl.memory.md --type decision
atlas promote — root=<store>
from: staging/retro.md
to:   decisions/cache-ttl.memory.md
template: <store>/templates/decision.md
index: decisions/index.md (stub entry added)

Agent checklist (promote only scaffolds — you must finish compilation):
  [ ] Complete required frontmatter (type, title, … per template / SCHEMA)
  ...
  [ ] Run: atlas compile --root <atlas>  → must be green
```

The new page starts like this:

```markdown
---
type: decision
title: cache ttl.memory
created: 2026-12-22
status: proposed
work_id: 
description: 
---
<!-- promoted from staging:retro.md on 2026-12-22 — complete claims and links -->
```

Excerpt of the `--json` output when promoting through an absolute staging path into a singular `experience/` folder; both removed files are listed:

```text
$ atlas promote "$PWD/staging/retro.md" --to experience/retry-backoff.md --json
  "from": "staging/retro.md",
  "to": "experience/retry-backoff.md",
  "template": "<store>/templates/experience.md",
  "index_updated": "experience/index.md",
  "removed_staging": [
    "staging/retro.md",
    "staging/retro.md.provenance.json"
  ],
  "note": "Scaffold only. atlas compile will still fail until body/links satisfy schema."
```

Afterwards, run [`atlas compile`](/atlas/reference/cli/compile/). Use [`atlas ingest`](/atlas/reference/cli/ingest/) instead when the material must become admitted raw evidence.

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/migrate.py`
- `scripts/atlas_cli/commands/promote.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/core/schema.py`

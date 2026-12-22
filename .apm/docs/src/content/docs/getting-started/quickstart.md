---
title: Quickstart
description: Initialise a store, write a memory, a gist and a schema, compile green and recall what you wrote.
---

This walkthrough creates a throwaway store inside a git repository, writes the
three SGM layers for one piece of knowledge, compiles the store green and
recalls it. Every command and output below comes from a real run of the Atlas
CLI (version 0.14.2 with the v0.15.0 draft surfaces); only the temporary path
has been replaced with `<project>`.

:::note
In an agent session you would not run these commands by hand: the agent
follows the `init`, `remember` and `recall` paths from `SKILL.md`. Doing it
once manually is the quickest way to see what those paths guarantee. See
[Use Atlas from an agent](/atlas/getting-started/agent-sessions/).
:::

## Step 1: Create a store

`atlas init` writes a first `CONTRACT.json`, `index.md`, `log.md` and the
default templates. It needs a git repository.

```bash
git init project && cd project
atlas init --root knowledge
```

```text
atlas init — root=<project>/knowledge
wrote CONTRACT.json and 11 templates
```

```text
knowledge/
├── CONTRACT.json
├── index.md
├── log.md
└── templates/   decision, document, experience, frame, gist, lesson,
                 memory, protostar, recipe, schema, work (.md)
```

The generated contract starts like this (`atlas_id` defaults to the directory
name; mounted stores use a `host/org/repo` id):

```json
{
  "schema_version": "1.0",
  "atlas_id": "knowledge",
  "title": "New Atlas",
  "atlas_release": "0.13.0",
  "structure": {
    "free_layout": true,
    "staging_dir": "staging",
    "require_index_in_folders": true,
    "reserved_names": ["index.md", "log.md", "staging", "schema.d"]
  },
  "compile": {
    "hard_fail": true,
    "allow_inline_ignores": true,
    "min_body_chars": 40,
    "structure": { "mode": "off" },
    "core_checks": [
      "okf_compliance", "frontmatter", "internal_links", "not_just_links",
      "schema_present", "no_answerable_in_staging", "index_md_present",
      "index_md_listing"
    ]
  }
}
```

The full file also carries `templates`, `types`, `memory` (`"layers":
["schema", "gist", "memory"]`) and `query` (`"search_engine": "grep"`). See
[CONTRACT.json](/atlas/reference/contract/).

## Step 2: Write a memory

A memory is the durable, human-readable record. Create
`knowledge/release/pin-cli-version.md`:

```markdown
---
type: memory
title: Pin the Atlas CLI in CI
created: 2026-12-20
description: CI pins the Atlas CLI to an immutable tag so compile results are reproducible.
origin: internal
sensitivity: internal
relates_to: []
---

# Pin the Atlas CLI in CI

CI pins the Atlas CLI to an immutable tag so compile results are reproducible.
A floating branch such as `main` would let the gate change underneath a store
without any commit in that store.
```

## Step 3: Distil a gist and cue a schema

A gist is a short claim derived from one or more same-folder parents. Its
`description` must appear (after whitespace normalisation) in a parent, so a
gist can never drift away from its evidence. Create
`knowledge/release/pin-cli-version.gist.md`:

```markdown
---
type: gist
title: CLI pinning gist
created: 2026-12-20
description: CI pins the Atlas CLI to an immutable tag so compile results are reproducible.
relates_to:
  - path: release/pin-cli-version.md
    kind: derived_from
---

# CLI pinning gist

The compile gate stays reproducible because the CLI version is pinned.
```

Every gist must be covered by a same-folder schema that lists it with
`kind: related`. Create `knowledge/release/release.schema.md`:

```markdown
---
type: schema
title: Release engineering
created: 2026-12-20
description: How this team keeps release gates reproducible.
relates_to:
  - path: release/pin-cli-version.gist.md
    kind: related
---

# Release engineering

Cue for release-gate knowledge: pinning, tagging and verification.
```

:::tip[Suffixes are search handles]
`.gist.md` and `.schema.md` make files easy to find, but the frontmatter
`type` is authoritative. `relates_to` paths are store-root-relative.
:::

## Step 4: Cue the folder in an index

The folder's `index.md` must list its concept pages, and must cue the schema.
Create `knowledge/release/index.md`:

```markdown
# Release

- [Release engineering](release.schema.md)
- [Pin the Atlas CLI in CI](pin-cli-version.md)
- [CLI pinning gist](pin-cli-version.gist.md)
```

and add the folder to the root `knowledge/index.md`:

```markdown
# knowledge

Initialised by atlas init.

- [Release](release/index.md)
```

## Step 5: Compile green

```bash
atlas compile --root knowledge
```

```text
atlas validate — root=<project>/knowledge
INFO (2):
  [atlas_indexes_ignored] <project>/.git/info/exclude: added '/.atlas/indexes/' to git info/exclude so derived indexes stay untracked
  [atlas_index_ignored] <project>/.git/info/exclude: added '/knowledge/.atlas-index/' to git info/exclude so the recall index stays untracked
mesh: no mesh fragments found — mesh step skipped
ok — informational findings only
```

Exit code `0` means green. The two `info` findings record that compile added
ignore rules to `.git/info/exclude` so derived recall indexes are never
committed; later runs print `ok — no issues`.

## Step 6: See what compile protects

Break one rule at a time and compile again.

**Remove the schema cue** from `release/index.md`:

```text
CRITICAL (1):
  [schema_missing_from_index] release/release.schema.md: type=schema page release/release.schema.md is not cued by release/index.md
FAIL — critical issues present
```

**Rewrite the memory** so the gist's claim is no longer in it:

```text
CRITICAL (1):
  [stale_upper_page] release/pin-cli-version.gist.md: gist description is not present in its memory parent release/pin-cli-version.md
FAIL — critical issues present
```

**Leave a draft in `staging/`** (staging never answers):

```text
CRITICAL (1):
  [no_answerable_in_staging] staging/draft.md: staging is not empty — compile-in-place required before green
FAIL — critical issues present
```

**Write a page that is only links**, one of them broken, and ask for JSON:

```bash
atlas compile --root knowledge --json
```

```json
{
  "ok": false,
  "critical": [
    {
      "id": "not_just_links",
      "path": "release/links-only.md",
      "msg": "body has < 40 non-link prose chars (thin / link-list page)"
    },
    {
      "id": "internal_links",
      "path": "release/links-only.md",
      "msg": "broken link: missing.md"
    }
  ],
  "warnings": []
}
```

Each of these exits `2`. Fix the page, compile again, and the store is green.
The [compile failures runbook](/atlas/troubleshooting/compile-failures/)
covers every finding.

## Step 7: Recall

Recall uses `grep` until you opt into a ranked engine:

```bash
atlas recall run "pin CLI" --root knowledge
```

```text
atlas recall run — root=<project>/knowledge
query: pin CLI
engine: requested=grep (default) used=grep
1. release/pin-cli-version.gist.md  score=22 [gist]
   title: CLI pinning gist
   relates_to: derived_from:release/pin-cli-version.md
   # CLI pinning gist The compile gate stays reproducible because the CLI version is pinned.
2. release/pin-cli-version.md  score=22 [memory]
   title: Pin the Atlas CLI in CI
   # Pin the Atlas CLI in CI CI pins the Atlas CLI to an immutable tag so compile results are reproduci
3. release/index.md  score=8
   title: index
   ease engineering](release.schema.md) - [Pin the Atlas CLI in CI](pin-cli-version.md) - [CLI pinning 
4. release/release.schema.md  score=1 [schema]
   title: Release engineering
   relates_to: related:release/pin-cli-version.gist.md
   eering Cue for release-gate knowledge: pinning, tagging and verification.
```

In grep mode the output ends with the agentic search pattern an agent must
follow (use the hits as a candidate map, read one to three pages, expand via
`relates_to`, never answer from `staging/`).

Filter with query tokens (`type:`, `kva:`, `status:`, `work_id:`, `path:`):

```bash
atlas recall run "type:gist pinned" --root knowledge
```

```text
1. release/pin-cli-version.gist.md  score=1 [gist]
   title: CLI pinning gist
   relates_to: derived_from:release/pin-cli-version.md
   reproducible because the CLI version is pinned.
```

Or rank with SQLite FTS5 and machine-readable output:

```bash
atlas recall run "reproducible tag" --root knowledge --engine bm25 --json
```

```json
{
  "query": "reproducible tag",
  "engine_requested": "bm25",
  "engine_source": "cli",
  "engine_used": "sqlite-fts5",
  "count": 2,
  "hits": [
    {
      "path": "release/pin-cli-version.gist.md",
      "score": -0.44822207298155425,
      "score_orientation": "lower_better",
      "title": "CLI pinning gist",
      "type": "gist",
      "driver": "sqlite-fts5",
      "relates_to": [{ "path": "release/pin-cli-version.md", "kind": "derived_from" }]
    }
  ],
  "fast_path": true,
  "match": "all",
  "index_dir": ".atlas/indexes/fts5/local/knowledge-8afca13a",
  "index_rebuilt": true
}
```

(Trimmed: the real output also lists the memory hit, snippets and index
location details.) The FTS5 index is derived data under
`.atlas/indexes/fts5/<atlas-id>/` in the project, never inside the store.

## Step 8: Walk the graph

Structural questions use `atlas graph`, which reads `relates_to` without any
index:

```bash
atlas graph neighbours release/pin-cli-version.md --root knowledge --direction both
```

```text
seed release/pin-cli-version.md
hop=1 release/pin-cli-version.gist.md	gist	CLI pinning gist
hop=1 release/pin-cli-version.gist.md -[derived_from]-> release/pin-cli-version.md (in)
# count=1 fast_path=false
```

## What you have now

- A store whose rules live in one versioned file, `CONTRACT.json`.
- Three layers of the SGM model, mechanically tied together by `relates_to`.
- A compile gate that exits `0`, `1` or `2`, ready for
  [CI](/atlas/guides/ci-compile-gate/).
- Deterministic recall with no external service.

Continue with [How Atlas works](/atlas/concepts/how-atlas-works/) or
[Author knowledge](/atlas/guides/author-knowledge/).

## Sources

`scripts/atlas_cli/commands/init.py`, `scripts/atlas_cli/commands/validate.py`,
`scripts/atlas_cli/commands/search.py`, `scripts/atlas_cli/commands/graph.py`,
`references/templates/`, `SKILL.md`

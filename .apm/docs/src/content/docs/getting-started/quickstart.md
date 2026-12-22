---
title: Quickstart
description: Create a dedicated Atlas repository, mount it in your project, write a memory, a gist and a schema, then compile and recall what you wrote.
---

Start at the root of an existing Git project with [Atlas installed](/atlas/getting-started/install/).
You'll keep the knowledge in a **separate Git repository** and mount it in
the project as a submodule. Other projects can then use the same store
without copying its pages.

:::note
In an agent session you would not run these commands by hand: the agent
follows the `init`, `mount`, `remember` and `recall` paths from `SKILL.md`. Doing it
once manually is the quickest way to see what those paths guarantee. See
[Use Atlas from an agent](/atlas/getting-started/agent-sessions/).
:::

## Before and after Atlas

Picture a typical project spread across four systems: an **issue tracker**
for tickets, a **wiki** for decisions and designs, a **file share** for
specifications and spreadsheets, and a **code host** for repositories and
pull requests. The knowledge an agent needs is spread across all four, and
the links between them live mostly in people's heads.

**Without Atlas**, every session starts cold. To answer "why did we change
the retry policy?", an agent searches the tracker, opens the wiki, downloads
the specification and reads the pull request, then spends inference working
out how they connect. The next session — or the next agent — does the same
again. The same documents are fetched repeatedly and the same correlations
are re-derived each time, so every answer costs more tokens and takes longer.
Nothing learnt along the way survives the session.

**With Atlas**, an agent uses inference **once** to write durable memories:
what happened, which ticket the decision answered, which pull request
implemented it and where the evidence lives. Those memories are markdown
pages in git, linked by typed `relates_to` pointers and checked by
`atlas compile`. Later sessions start from the memory and follow its
pointers straight to the relevant pages, so recall is fast and cheap and
needs no external search index. The original systems are only revisited
when the memory says the answer is there.

Indexing and search stay an **optional layer on top**. Recall uses plain
`grep` by default; you can opt into the built-in BM25 ranking (SQLite FTS5)
or use an external index (such as the optional nanograph engine) over the
same markdown. Every index is a rebuildable
projection of the pages, never the source of truth.

The steps below build the smallest version of this: one memory, the gist
distilled from it and the schema that cues it.

## Step 1: Create and mount a dedicated store

Create an **empty** repository called `example-atlas` on GitHub, without a
README, licence or `.gitignore`. Atlas does not create the remote. Replace
`example-org` with your account or organisation throughout.

Run these commands from the project root. `../example-atlas` is a sibling
repository, not a folder in the project. `atlas init` writes `CONTRACT.json`,
`index.md`, `log.md` and the default templates at the root of that repository.

```bash
git init -b main ../example-atlas
atlas init --root ../example-atlas
atlas compile --root ../example-atlas
git -C ../example-atlas add CONTRACT.json index.md log.md templates
git -C ../example-atlas commit -m "Initialise Atlas store"
git -C ../example-atlas remote add origin https://github.com/example-org/example-atlas.git
git -C ../example-atlas push -u origin main
```

Now mount the published branch in your project and resolve the store root:

```bash
atlas mount github.com/example-org/example-atlas --ref main
store=$(atlas resolve github.com/example-org/example-atlas)
printf '%s\n' "$store"
```

```text
<project>/.atlas/github.com/example-org/example-atlas
```

`atlas mount` registers the submodule in `.gitmodules` and the store in
`atlas-mesh.json`. Keep running commands from the project root in this shell.
From now on, edit the **mounted checkout** (`$store`), not the sibling
checkout you used to initialise it. All page paths below are relative to
`$store`.

## Step 2: Write a memory

A memory is the durable, human-readable record. Create its folder:

```bash
mkdir -p "$store/release"
```

Write `release/pin-cli-version.memory.md`:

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
`release/pin-cli-version.gist.md`:

```markdown
---
type: gist
title: CLI pinning gist
created: 2026-12-20
description: CI pins the Atlas CLI to an immutable tag so compile results are reproducible.
relates_to:
  - path: release/pin-cli-version.memory.md
    kind: derived_from
---

# CLI pinning gist

The compile gate stays reproducible because the CLI version is pinned.
```

Every gist must be covered by a same-folder schema that lists it with
`kind: related`. Create `release/release.schema.md`:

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
`.memory.md`, `.gist.md` and `.schema.md` make files easy to find, but the frontmatter
`type` is authoritative. `relates_to` paths are store-root-relative.
:::

## Step 4: Cue the folder in an index

Point readers to the schema rather than listing every gist and memory.
Create `release/index.md`:

```markdown
# Release

- [Release engineering](release.schema.md)
```

Add the folder to the store's root `index.md`:

```markdown
# example-atlas

Initialised by atlas init.

- [Release](release/index.md)
```

## Step 5: Compile green

```bash
atlas compile --root "$store"
```

Exit code `0` means green. On the first run, compile may report that it
added Git exclude rules to keep derived recall indexes out of commits.

Commit and push the pages **in the store first**. Then commit the mount
in the project so that it points to the published store commit:

```bash
git -C "$store" add release index.md
git -C "$store" commit -m "Record the CLI pinning decision"
git -C "$store" push origin main
git add .gitmodules atlas-mesh.json "$store"
git commit -m "Mount the Atlas store"
```

## Step 6: See what compile protects

Break one rule at a time in the mounted checkout, run `atlas compile --root "$store"`
and undo each experiment before trying the next. Do not commit these changes.

**Remove the schema cue** from `release/index.md`:

```text
CRITICAL (1):
  [schema_missing_from_index] release/release.schema.md: type=schema page release/release.schema.md is not cued by release/index.md
FAIL — critical issues present
```

**Rewrite the memory** so the gist's claim is no longer in it:

```text
CRITICAL (1):
  [stale_upper_page] release/pin-cli-version.gist.md: gist description is not present in its memory parent release/pin-cli-version.memory.md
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
atlas compile --root "$store" --json
```

```json
{
  "ok": false,
  "critical": [
    {
      "id": "not_just_links",
      "path": "release/links-only.memory.md",
      "msg": "body has < 40 non-link prose chars (thin / link-list page)"
    },
    {
      "id": "internal_links",
      "path": "release/links-only.memory.md",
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
atlas recall run "pin CLI" --root "$store"
```

```text
atlas recall run — root=<project>/.atlas/github.com/example-org/example-atlas
query: pin CLI
engine: requested=grep (default) used=grep
1. release/pin-cli-version.gist.md  score=22 [gist]
   title: CLI pinning gist
   relates_to: derived_from:release/pin-cli-version.memory.md
   # CLI pinning gist The compile gate stays reproducible because the CLI version is pinned.
2. release/pin-cli-version.memory.md  score=22 [memory]
   title: Pin the Atlas CLI in CI
   # Pin the Atlas CLI in CI CI pins the Atlas CLI to an immutable tag so compile results are reproduci
3. release/release.schema.md  score=1 [schema]
   title: Release engineering
   relates_to: related:release/pin-cli-version.gist.md
   eering Cue for release-gate knowledge: pinning, tagging and verification.
```

In grep mode the output ends with the agentic search pattern an agent must
follow (use the hits as a candidate map, read one to three pages, expand via
`relates_to`, never answer from `staging/`).

Filter with query tokens (`type:`, `kva:`, `status:`, `work_id:`, `path:`):

```bash
atlas recall run "type:gist pinned" --root "$store"
```

```text
1. release/pin-cli-version.gist.md  score=1 [gist]
   title: CLI pinning gist
   relates_to: derived_from:release/pin-cli-version.memory.md
   reproducible because the CLI version is pinned.
```

Or rank with SQLite FTS5 and machine-readable output:

```bash
atlas recall run "reproducible tag" --root "$store" --engine bm25 --json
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
      "score": -0.43415922127117224,
      "score_orientation": "lower_better",
      "title": "CLI pinning gist",
      "type": "gist",
      "driver": "sqlite-fts5",
      "relates_to": [{ "path": "release/pin-cli-version.memory.md", "kind": "derived_from" }]
    }
  ],
  "fast_path": true,
  "match": "all",
  "index_dir": ".atlas/indexes/fts5/github.com/example-org/example-atlas",
  "index_rebuilt": true
}
```

(Trimmed: the real output also lists the memory hit, snippets and index
location details.) The FTS5 index is derived data under
`.atlas/indexes/fts5/<atlas-id>/` in the project, never inside the store.

## Step 8: Walk the graph

Use `atlas graph` to find the gist that cites the memory through `relates_to`:

```bash
atlas graph neighbours release/pin-cli-version.memory.md --root "$store" --direction both
```

```text
seed release/pin-cli-version.memory.md
hop=1 release/pin-cli-version.gist.md	gist	CLI pinning gist
hop=1 release/pin-cli-version.gist.md -[derived_from]-> release/pin-cli-version.memory.md (in)
# count=1 fast_path=true
```

## What you have now

- A dedicated repository with a versioned [store contract](/atlas/reference/contract/), mounted in your project.
- Three layers of the SGM model, mechanically tied together by `relates_to`.
- A compile gate that exits `0`, `1` or `2`, ready for
  [CI](/atlas/guides/ci-compile-gate/).
- Deterministic recall with no external service.

Continue with [How Atlas works](/atlas/concepts/how-atlas-works/) or
[Author knowledge](/atlas/guides/author-knowledge/).

## Sources

`references/paths/init.md`, `references/paths/mount.md`,
`scripts/atlas_cli/commands/init.py`, `scripts/atlas_cli/commands/mount.py`,
`scripts/atlas_cli/commands/resolve.py`, `scripts/atlas_cli/commands/validate.py`,
`scripts/atlas_cli/commands/search.py`, `scripts/atlas_cli/commands/graph.py`,
`references/templates/`, `SKILL.md`

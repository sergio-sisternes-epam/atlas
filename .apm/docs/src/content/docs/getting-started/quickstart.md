---
title: Quickstart
description: Create a shared Atlas store on your project's atlas branch, write a memory, a gist and a schema, then compile, publish and recall what you wrote.
---

Start at the root of an existing Git project with
[Atlas installed](/atlas/getting-started/install/) and the `atlas` shorthand
from [A shorter command](/atlas/getting-started/install/#a-shorter-command)
defined in your shell. The project needs an `origin` remote that you can push
to. You'll keep the knowledge on a separate `atlas` branch of that same
repository, mounted in the project as a submodule, so you do not need a
second repository. Run every command below from the project root.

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
implemented it and where the evidence lives. Those memories are Markdown
pages in Git, linked by typed `relates_to` pointers and checked by
`atlas compile`. Later sessions start from the memory and follow its
pointers straight to the relevant pages, so recall is fast and cheap and
needs no external search index. The original systems are only revisited
when the memory says the answer is there.

Indexing and search stay an **optional layer on top**. Recall uses plain
`grep` by default; you can opt into the built-in BM25 ranking (SQLite FTS5)
or use an external index (such as the optional nanograph engine) over the
same Markdown. Every index is a rebuildable
projection of the pages, never the source of truth.

The steps below build the smallest version of this: one memory, the gist
distilled from it and the schema that cues it.

## Step 1: Create the shared store

The examples use a project whose `origin` is
`https://github.com/example-org/example-project.git`. Atlas derives the store
id from that URL, so your id will name your own repository.

```bash
atlas store init --json
```

The shared strategy is the default, so `--strategy shared` is optional. The
command printed one warning line on standard error and then its JSON result,
shown here formatted, with the project path shortened to `<project>`:

```text
atlas store init: github driver skipped: gh not on PATH; protect branch atlas manually
```

```json
{
  "ok": true,
  "strategy": "shared",
  "id": "github.com/example-org/example-project",
  "ref": "atlas",
  "path": "<project>/.atlas/github.com/example-org/example-project",
  "branch_status": "created",
  "schema": true,
  "warnings": ["github driver skipped: gh not on PATH; protect branch atlas manually"]
}
```

`atlas store init` did the following:

- Derived the store id `github.com/example-org/example-project` from the
  project's `origin` URL.
- Created the orphan branch `atlas` (`branch_status: created`). It shares no
  files with your default branch. Atlas pushed it to `origin`.
- Mounted that branch as a same-repo submodule at
  `.atlas/github.com/example-org/example-project/`. `.gitmodules` records
  `branch = atlas`, and `atlas-mesh.json` gets a row with
  `"strategy": "shared"`.
- Wrote the [store contract](/atlas/reference/contract/) (`CONTRACT.json`),
  `index.md`, `log.md` and the default templates, stamped the contract's
  `atlas_id` with the store id, committed them on `atlas` and pushed again.
  `"schema": true` records that it created the contract.
- Tried to protect the branch. On GitHub, with the `gh` CLI installed and
  signed in, Atlas creates a repository ruleset named `atlas-no-direct-push`
  on `atlas`: changes reach the branch only through pull requests, and
  deletion and force-pushes are blocked. When it cannot, for example without
  `gh`, without permission or on another Git host, it reports the reason in
  `warnings`, as above, and you protect the branch yourself.

Resolve the store root once and keep it in `store`:

```bash
store="$(atlas resolve github.com/example-org/example-project)" && test -n "$store" && printf '%s\n' "$store"
```

```text
<project>/.atlas/github.com/example-org/example-project
```

If this prints an error or nothing at all, stop here. Every later step writes
under `$store`, and an empty `--root` means the current directory.

The mesh row and the contract carry the same id:

```bash
cat atlas-mesh.json
grep '"atlas_id"' "$store/CONTRACT.json"
```

```json
{
  "version": 1,
  "stores": [
    {
      "id": "github.com/example-org/example-project",
      "ref": "atlas",
      "path": ".atlas/github.com/example-org/example-project",
      "strategy": "shared"
    }
  ]
}
```

```text
  "atlas_id": "github.com/example-org/example-project",
```

The mount is staged in the project but not yet committed:

```bash
git status --short
```

```text
AM .atlas/github.com/example-org/example-project
A  .gitmodules
?? atlas-mesh.json
```

You commit it in Step 5, after the first pages are published. All page paths
below are relative to `$store`.

:::note[Day-one topology vs raw/migration checkouts]
This Quickstart uses the shared topology: the `atlas` branch of your project
repository, mounted as a same-repo submodule at `.atlas/<id>/`. Writing,
compiling, publishing and recall all work from that mount. Cloning the
project with `--recurse-submodules` fetches the repository a second time for
the store; that cost is expected.

- **A dedicated repository.** To keep knowledge in a repository of its own,
  create that repository yourself (Atlas never creates it) and run
  `atlas store init --strategy dedicated --remote URL` instead. It commits
  the new contract in the mount but does not push it.
- **Raw evidence.** `atlas ingest` needs a self-contained clone of the store
  with its own `.git` directory. It refuses the mounted submodule and linked
  worktrees. See [Capture evidence](/atlas/guides/capture-evidence/).
- **JDex migration.** Coordinated JDex publication and rollback run only from
  a checkout whose current branch is `atlas`. See
  [Migrate a store to JDex](/atlas/guides/jdex-migration/).

The [store topology capability matrix](/atlas/guides/organise-stores/#store-topology-capability-matrix)
shows which operations each kind of checkout supports.
:::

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

A gist is a short claim derived from one or more parents. When a parent is
typed `memory`, compile checks that the gist's `description` still appears in
that memory's body or `description`, after whitespace and common markup are
normalised, so the gist cannot silently drift away from its evidence.

Keep a gist in the same folder as its parents. This is authoring policy from
the store contract. Compile currently checks only that all of a gist's
`derived_from` parents share one folder with each other, not that the gist
sits beside them, so a misplaced gist can still compile green. Enforcing gist
placement in compile is a planned follow-up.

Create `release/pin-cli-version.gist.md`:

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

## Step 4: Compile, then cue the folder in the indexes

Compile before you touch any index:

```bash
atlas compile --root "$store"
```

```text
atlas validate — root=<project>/.atlas/github.com/example-org/example-project
CRITICAL (1):
  [schema_missing_from_index] release/release.schema.md: type=schema page release/release.schema.md is not cued by release/index.md
WARNINGS (1):
  [index_md_present] release: folder has concept pages but no index.md
INFO (2):
  [atlas_indexes_ignored] <project>/.git/info/exclude: added '/.atlas/indexes/' to git info/exclude so derived indexes stay untracked
  [atlas_index_ignored] <project>/.git/modules/.atlas/github.com/example-org/example-project/info/exclude: added '/.atlas-index/' to git info/exclude so the recall index stays untracked
mesh: no mesh fragments found — mesh step skipped
FAIL — critical issues present
```

The exit code is `2`, and that is expected here. Both findings are about
indexes, and the index edit below is what fixes them. If compile reports
anything else, fix that first. The two `INFO` lines appear on the first
compile that is not a dry run: Atlas adds Git exclude rules so derived recall
indexes stay out of commits.

Point readers to the schema rather than listing every gist and memory.
Create `release/index.md`:

```markdown
# Release

- [Release engineering](release.schema.md) — schema for the release folder: decisions and gists about release gates.
```

In the store's root `index.md`, keep the heading and line that
`atlas store init` wrote, cue the schema under `Folder schemas` and list the
folder:

```markdown
# example-project

Initialised by atlas init.

## Folder schemas

- [Release engineering](release/release.schema.md) — release folder.

## Folders

- [Release](release/index.md)
```

A new folder with its own schema is a structural change, so append one
bullet to `log.md`:

```markdown
# Log

- init
- 2026-12-20: added release/ with its folder schema
```

## Step 5: Compile green and publish

```bash
atlas compile --root "$store"
```

```text
atlas validate — root=<project>/.atlas/github.com/example-org/example-project
mesh: no mesh fragments found — mesh step skipped
ok — no issues
```

Exit code `0` means green. Publish the pages **in the store first**. Once the
ruleset is in place, `atlas` accepts changes only through pull requests, so
push a topic branch from the mounted checkout:

```bash
git -C "$store" switch -c add-cli-pinning
git -C "$store" add release index.md log.md
git -C "$store" commit -m "Record the CLI pinning decision"
git -C "$store" push -u origin add-cli-pinning
```

Open a pull request from `add-cli-pinning` into `atlas`, not into your
default branch, and merge it. If Atlas could not create the ruleset, protect
`atlas` yourself before other people start writing to it.

Then switch the mounted checkout back to `atlas` and commit the mount in the
project, so that the project's submodule pointer records the published store
commit:

```bash
git -C "$store" switch atlas
git -C "$store" pull --ff-only origin atlas
git add .gitmodules atlas-mesh.json "$store"
git commit -m "Mount the Atlas store"
git push
```

## Step 6: See what compile protects

Break one rule at a time in the mounted checkout and run
`atlas compile --root "$store"`. Undo each experiment before you try the
next: restore changed files with `git -C "$store" restore .` and delete any
file you added. Do not commit these changes. The outputs below start after
the `atlas validate — root=…` header line.

**Remove the schema cue** from `release/index.md`:

```text
CRITICAL (1):
  [schema_missing_from_index] release/release.schema.md: type=schema page release/release.schema.md is not cued by release/index.md
mesh: no mesh fragments found — mesh step skipped
FAIL — critical issues present
```

**Rewrite the memory** so that neither its `description` nor its body
contains the gist's claim any more, for example
`CI installs whichever Atlas CLI the default branch provides.`:

```text
CRITICAL (1):
  [stale_upper_page] release/pin-cli-version.gist.md: gist description is not present in its memory parent release/pin-cli-version.memory.md
mesh: no mesh fragments found — mesh step skipped
FAIL — critical issues present
```

Compile looks for the claim in the memory's body **and** its `description`.
Rewriting only the body leaves the claim in the `description`, and compile
stays green.

**Leave a draft in `staging/`**, for example `staging/draft.md` (staging never
answers):

```text
CRITICAL (1):
  [no_answerable_in_staging] staging/draft.md: staging is not empty — compile-in-place required before green
mesh: no mesh fragments found — mesh step skipped
FAIL — critical issues present
```

**Write a page that is only links**, one of them broken, as
`release/links-only.memory.md`:

```markdown
---
type: memory
title: Release links
created: 2026-12-20
---

- [Pinning](pin-cli-version.memory.md)
- [Missing](missing.md)
```

Ask for JSON:

```bash
atlas compile --root "$store" --json
```

Excerpt (the full report also carries `root`, `staging_dir`, `mesh`,
`recall_index`, `memory_rung`, `capabilities`, `policy`, `jdex`, `raw`,
`eligibility` and other keys):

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
  "warnings": [],
  "info": [
    {
      "id": "missing_gist",
      "path": "release/links-only.memory.md",
      "msg": "no gist is derived_from this memory page.",
      "severity": "info"
    }
  ]
}
```

Each of these exits `2`. Undo the change, compile again, and the store is
green. The [compile failures runbook](/atlas/troubleshooting/compile-failures/)
covers every finding.

## Step 7: Recall

Recall uses `grep` until you opt into a ranked engine:

```bash
atlas recall run "pin CLI" --root "$store"
```

```text
atlas recall run — root=<project>/.atlas/github.com/example-org/example-project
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

Agentic search pattern (grep mode):
  Protocol is path recall (B17 card). Engine is atlas recall run. Do not merge the names.
  1. Formal lookup: Enter card path=recall, load references/paths/recall.md, then run this command.
  2. Use these ranked hits as the candidate map — do not run unbounded whole-tree grep/rg/find.
  3. Select with traffic on the hit (type, kva, status, work_id). Exit states are not current guidance.
  4. Read 1–3 pages, including a spine or work hub when it ranks. Expand via frontmatter relates_to.
  5. At most one glossary-alias rewrite search (recall path step). Do not invent synonyms.
  6. Never treat staging/ as an answer source. Gap if nothing relevant.
```

The closing block is the search pattern an agent must follow in grep mode.

Filter with query tokens (`type:`, `kva:`, `status:`, `work_id:`, `path:`):

```bash
atlas recall run "type:gist pinned" --root "$store"
```

The hit list (the same header and search-pattern block surround it):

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

Excerpt (trimmed: snippets, warnings, eligibility counts and other keys are
omitted):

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
      "score": -0.4530209178028852,
      "score_orientation": "lower_better",
      "title": "CLI pinning gist",
      "type": "gist",
      "driver": "sqlite-fts5",
      "relates_to": [{ "path": "release/pin-cli-version.memory.md", "kind": "derived_from" }]
    },
    {
      "path": "release/pin-cli-version.memory.md",
      "score": -0.44178165418968407,
      "score_orientation": "lower_better",
      "title": "Pin the Atlas CLI in CI",
      "type": "memory",
      "driver": "sqlite-fts5",
      "relates_to": []
    }
  ],
  "fast_path": true,
  "match": "all",
  "index_dir": ".atlas/indexes/fts5/github.com/example-org/example-project",
  "index_location": {
    "mode": "mesh",
    "atlas_id": "github.com/example-org/example-project",
    "id_source": "mesh"
  },
  "index_rebuilt": true
}
```

Scores depend on the store's contents, so yours will differ. The FTS5 index
is derived data under `.atlas/indexes/fts5/<atlas-id>/` in the project, never
inside the store, and the exclude rule from Step 4 keeps it out of commits.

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

- A store on your project's `atlas` branch, mounted at
  `.atlas/github.com/example-org/example-project/`, whose contract `atlas_id`
  matches its mesh id.
- The schema, gist and memory layers of the
  [SGM(R) model](/atlas/concepts/memory-layers/), mechanically tied together
  by `relates_to`.
- A compile gate that exits `0`, `1` or `2`, ready for
  [CI](/atlas/guides/ci-compile-gate/).
- Changes published to `atlas` through pull requests.
- Deterministic recall with no external service.

Continue with [Use Atlas from an agent](/atlas/getting-started/agent-sessions/),
which carries this store into an agent session, or with
[How Atlas works](/atlas/concepts/how-atlas-works/) and
[Author knowledge](/atlas/guides/author-knowledge/).

## Sources

`references/paths/init.md`, `references/paths/mount.md`,
`references/paths/remember.md`, `scripts/atlas_cli/commands/storecmd.py`,
`scripts/atlas_cli/core/github_driver.py`, `scripts/atlas_cli/commands/init.py`,
`scripts/atlas_cli/commands/mount.py`, `scripts/atlas_cli/commands/resolve.py`,
`scripts/atlas_cli/commands/validate.py`, `scripts/atlas_cli/commands/search.py`,
`scripts/atlas_cli/commands/graph.py`, `scripts/atlas_cli/core/ingest_workspace.py`,
`scripts/atlas_cli/commands/jdex_cmd.py`, `references/templates/`, `SKILL.md`

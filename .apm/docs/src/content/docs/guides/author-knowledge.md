---
title: Author knowledge
description: Write memories, gists, folder schemas, decisions and overlay types that compile cleanly, with working links and relates_to edges.
---

This guide builds one small topic folder from scratch. It covers a memory page, the decision it cites, a gist that summarises it, a folder schema that cues the gist, and the index cues that tie them together. It then shows how to bring outside material in through `staging/` and how to add your own page type with a schema overlay.

Every step was run in order in the store from the [Quickstart](/atlas/getting-started/quickstart/), and the outputs shown are what `atlas compile` printed. Step 5 starts with a compile that fails on purpose, and Step 7 and Step 8 show the findings you meet before each fix; every step ends at exit 0. For the reasoning behind the layers, read [Memory layers](/atlas/concepts/memory-layers/). For every type's fields, see [Page types](/atlas/reference/page-types/).

## Before you start

- You need a mounted store with `CONTRACT.json` and the `atlas` shorthand from [A shorter command](/atlas/getting-started/install/#a-shorter-command). The examples use the Quickstart store; to use another store, change the id. From the project root, resolve the store and create a scratch directory outside it:

  ```bash
  store="$(atlas resolve github.com/example-org/example-project)" && test -n "$store" && printf '%s\n' "$store"
  WORK="$(mktemp -d)"
  ```

  If the first command prints an error or nothing, stop: every later step writes under `$store`, and an empty `--root` means the current directory. `$WORK` holds the material you import in Step 7 and the overlay source in Step 8. Page paths below are relative to `$store`. See [Organise stores](/atlas/guides/organise-stores/) to mount a different store.
- Page templates live in the store's `templates/` folder, which `atlas init` copies from the skill's `references/templates/`. Start every page from its template.
- New stores recommend these types: `experience`, `decision`, `lesson`, `recipe`, `work`, `protostar`, `gist`, `schema` and `memory`. Every type requires `type`, `title` and `created`. `experience` and `work` also require `work_id`.

:::tip[Naming]
On current `CONTRACT.json` stores, name layered pages with a search-handle suffix: `<name>.memory.md`, `<name>.gist.md` or `<name>.schema.md`. The suffix is only a handle. The frontmatter `type` is what compile checks.
:::

## Step 1: Write the memory page

A memory page holds one durable claim and says where it came from. Create the two folders this guide uses:

```bash
mkdir -p "$store/retries" "$store/decisions"
```

Then create `retries/backoff-ceiling.memory.md`:

```markdown
---
type: memory
title: Retry backoff ceiling for the sync worker
created: 2026-12-21
description: The sync worker caps exponential backoff at 300 seconds.
origin: internal
sensitivity: internal
relates_to:
  - path: decisions/retry-delays.memory.md
    kind: records
---

## Content

The sync worker caps exponential backoff at 300 seconds. Longer ceilings left
queues stalled for hours after an upstream outage ended, and shorter ones
hammered the upstream while it was still recovering.

## Provenance

Observed during the November incident review; see the [retry decision][dec].

## Related

- [Retry delays decision](../decisions/retry-delays.memory.md)

[dec]: ../decisions/retry-delays.memory.md
```

Rules this page follows:

- **`origin`.** One of `internal`, `third-party`, `user` or `derived`.
- **`sensitivity`.** One of `public`, `internal` or `restricted`. `restricted` pages are withheld from mesh recall. See [Mesh and privacy](/atlas/concepts/mesh-and-privacy/).
- **`relates_to` paths.** These are relative to the store root, not to the page. Compile resolves each one against the root. A page-relative path such as `../decisions/retry-delays.memory.md` fails with `relates_to broken path: ../decisions/retry-delays.memory.md`. `http(s)://` and `atlas://` targets are not checked on disk.
- **Edge kinds.** Use `records`, `follows`, `supersedes`, `implements`, `derived_from` or `related`.
- **Body links.** These are relative to the page, as in normal Markdown. Compile checks inline links *and* reference-style definitions such as `[dec]: ../decisions/retry-delays.memory.md`. External URLs and `atlas://` links are skipped.
- **Body length.** The body needs at least 40 characters of prose that is not link text (`min_body_chars` in the contract). A page that is only a list of links fails `not_just_links`.

## Step 2: Record the decision

Create `decisions/retry-delays.memory.md` from the `decision` template. The `.memory.md` suffix identifies the layer; `type: decision` tells compile which fields to check. `status` defaults to `proposed` in the template. Set it to the real state.

```markdown
---
type: decision
title: Cap retry delays at five minutes
created: 2026-12-21
status: accepted
description: Background workers cap retry backoff at 300 seconds.
---

## Decision

Background workers cap exponential retry backoff at 300 seconds.

## Rationale

A five-minute ceiling recovers quickly after an outage without overloading the
upstream service while it restarts.
```

The full decision template also has `## Alternatives considered` and `## Consequences` sections and a `work_id` field. Use them when you have the content, and do not leave empty headings behind.

## Step 3: Add a gist

A gist is a short, recall-friendly summary of one or more memory-layer parents. Keep a gist in the same folder as its parents. This is authoring policy from the store contract. Compile currently checks only that all of a gist's `derived_from` parents share one folder with each other, not that the gist sits beside them, so a misplaced gist can still compile green. Enforcing gist placement in compile is a planned follow-up.

Create `retries/backoff.gist.md`:

```markdown
---
type: gist
title: Backoff ceiling
created: 2026-12-21
description: The sync worker caps exponential backoff at 300 seconds.
origin: derived
sensitivity: internal
relates_to:
  - path: retries/backoff-ceiling.memory.md
    kind: derived_from
---

## Content

The sync worker caps exponential backoff at 300 seconds; see the memory page for
why longer and shorter ceilings were rejected.
```

Gist rules:

- **Parents.** Each `derived_from` parent must be a `memory`, `experience`, `decision`, `lesson`, `recipe`, `document`, `protostar` or legacy `page` page, and all of a gist's parents must share one folder. A parent may never be another gist or a schema. A shared cluster gist lists every parent.
- **Description match.** Compile checks this against parents typed `memory` only. A non-empty gist `description` must appear in the body or `description` of at least one of its `memory` parents, either verbatim or exactly after whitespace and common markup are normalised. If you edit the memory and the sentence disappears from both, compile reports `stale_upper_page`. A gist whose parents are all other types, such as `decision`, is not checked this way, so keep its claim traceable by hand.
- **No placeholder gists.** Never write a title-only gist just to clear `missing_gist`. That finding is informational by default.

## Step 4: Add the folder schema

On the current contract shape, every gist must be listed by at least one `type: schema` page in the same folder, with `kind: related`. Create `retries/retries.schema.md`:

```markdown
---
type: schema
title: Retry behaviour
created: 2026-12-21
description: Cues the gists that describe how workers retry failed calls.
origin: internal
sensitivity: internal
relates_to:
  - path: retries/backoff.gist.md
    kind: related
---

## Content

This folder records how background workers retry failed upstream calls,
including backoff ceilings and jitter.
```

A folder may have more than one schema when the subjects differ. Create a new `<name>.schema.md` rather than rewriting an unrelated sibling schema.

## Step 5: Cue the schema in the indexes

Compile first, then edit indexes:

```bash
atlas compile --root "$store"
```

```text
atlas validate — root=<project>/.atlas/github.com/example-org/example-project
CRITICAL (1):
  [schema_missing_from_index] retries/retries.schema.md: type=schema page retries/retries.schema.md is not cued by retries/index.md
WARNINGS (2):
  [index_md_present] decisions: folder has concept pages but no index.md
  [index_md_present] retries: folder has concept pages but no index.md
INFO (1):
  [missing_gist] decisions/retry-delays.memory.md: no gist is derived_from this memory page.
mesh: no mesh fragments found — mesh step skipped
FAIL — critical issues present
```

In the outputs on this page, `<project>` stands for your project root and `<work>` for `$WORK`. The exit code is `2`. Path `remember` calls this result index-only: every critical finding is `schema_missing_from_index` and every warning is `index_md_present`, so the index edit below is what fixes them. If compile reports anything else, fix that first and leave the indexes alone.

`retries/index.md`:

```markdown
# Retries

- [Retry behaviour](retries.schema.md) — schema for the retries folder: memories and gists about worker retry policy.
```

`decisions/index.md`:

```markdown
# Decisions

- [Cap retry delays at five minutes](retry-delays.memory.md)
```

The root `index.md` keeps the heading that `atlas store init` wrote and the Quickstart's `release/` entries:

```markdown
# example-project

Initialised by atlas init.

## Folder schemas

- [Release engineering](release/release.schema.md) — release folder.
- [Retry behaviour](retries/retries.schema.md) — retries folder.

## Folders

- [Decisions](decisions/index.md)
- [Release](release/index.md)
- [Retries](retries/index.md)
```

Index cues name the folder and the kinds of page it holds. They do not copy memory claims, and they do not list every gist.

Compile enforces two index rules: a folder with concept pages needs an `index.md` (`index_md_present`, a warning), and every schema page must be cued by its own folder's `index.md` (`schema_missing_from_index`, critical). The root `Folder schemas` entry and the listing of individual pages are authoring guidance from path `remember`; compile does not check them.

## Step 6: Compile

```bash
atlas compile --root "$store"
```

```text
atlas validate — root=<project>/.atlas/github.com/example-org/example-project
INFO (1):
  [missing_gist] decisions/retry-delays.memory.md: no gist is derived_from this memory page.
mesh: no mesh fragments found — mesh step skipped
ok — informational findings only
```

Exit 0 means the pages are stored. `missing_gist` is informational at the default memory rung (`info`). A gist is optional for any page.

If a page should never get a gist, add an inline ignore to that page:

```markdown
<!-- atlas-ignore: missing_gist -->
```

Inline ignores apply only to the page that contains them. The contract setting `compile.allow_inline_ignores: false` stops them from silencing memory-ladder findings such as `missing_gist` and the index cue finding `schema_cue_claim`. Ordinary page checks such as `not_just_links` and `internal_links` still honour an inline ignore, and the schema gates (`schema_folder`, `schema_missing_from_index` and `stale_upper_page`) cannot be ignored inline at all.

:::note
The first compile that is not a dry run adds `/.atlas/indexes/` to the project's Git exclude file and `/.atlas-index/` to the store checkout's, so derived indexes stay untracked. It reports this as `atlas_indexes_ignored` and `atlas_index_ignored` info lines; the Quickstart store already has both. Use `atlas compile --dry-run` to check without writing anything.
:::

## Step 7: Bring in outside material through staging

`staging/` is a short-lived inbox. Copy external content into it with `atlas migrate`, then promote it into a typed page. Here the outside material is a short note in `$WORK`:

```bash
printf '# Import note\n\nWorkers add up to 20 percent random jitter to each retry delay.\n' > "$WORK/import-note.md"
atlas migrate "$WORK/import-note.md" --root "$store"
```

```text
atlas migrate — root=<project>/.atlas/github.com/example-org/example-project
source: <work>/import-note.md
staging: staging/ (1 file(s))
  + staging/import-note.md

Next: agent turns staging items into claim-bearing OKF pages,
      then `atlas compile` must go green (staging empty).
```

`migrate` also writes a provenance sidecar, `staging/import-note.md.provenance.json`, which its output does not list. While anything is in `staging/`, compile fails, and it reports the sidecar too:

```text
CRITICAL (2):
  [no_answerable_in_staging] staging/import-note.md: staging is not empty — compile-in-place required before green
  [no_answerable_in_staging] staging/import-note.md.provenance.json: staging is not empty — compile-in-place required before green
```

Promote the file to its destination and type:

```bash
atlas promote staging/import-note.md --to retries/jitter.memory.md --type memory --root "$store"
```

```text
atlas promote — root=<project>/.atlas/github.com/example-org/example-project
from: staging/import-note.md
to:   retries/jitter.memory.md
template: <project>/.atlas/github.com/example-org/example-project/templates/memory.md
index: retries/index.md (stub entry added)

Agent checklist (promote only scaffolds — you must finish compilation):
  [ ] Complete required frontmatter (type, title, … per template / SCHEMA)
  [ ] Write claim-bearing body (not just links)
  [ ] Write relates_to frontmatter (authoritative) with kinds: follows, records, supersedes, implements, derived_from, related
  [ ] Optionally mirror in ## Related for human body reading; agents use frontmatter
  [ ] Update targets' relates_to (backlinks) when the relationship is important
  [ ] Update folder index.md if the stub is insufficient
  [ ] Remove any leftover staging material
  [ ] Run: atlas compile --root <atlas>  → must be green
```

`promote` only scaffolds. It writes the page from the type's template, using the file stem as the title (`jitter.memory`) and today's date as `created`, and adds the index stub `- [jitter.memory](jitter.memory.md) — promoted (complete me)` to `retries/index.md`. It removes the staged file and its provenance sidecar, but not any other file left in `staging/`. Until you write the claim, compile reports:

```text
CRITICAL (1):
  [not_just_links] retries/jitter.memory.md: body has < 40 non-link prose chars (thin / link-list page)
```

Complete the page:

```markdown
---
type: memory
title: Retry jitter for the sync worker
created: 2026-12-21
description: Workers add up to 20 percent random jitter to each retry delay.
origin: internal
sensitivity: internal
relates_to:
  - path: retries/backoff-ceiling.memory.md
    kind: related
---

## Content

Workers add up to 20 percent random jitter to each retry delay so that clients
do not retry in lock-step after a shared outage.
```

Then replace the index stub in `retries/index.md` with a real cue:

```markdown
- [Retry jitter](jitter.memory.md) — memory about retry jitter.
```

Check that `staging/` is empty and compile again:

```bash
test -z "$(ls -A "$store/staging" 2>/dev/null)" && echo "staging empty"
atlas compile --root "$store"
```

```text
staging empty
atlas validate — root=<project>/.atlas/github.com/example-org/example-project
INFO (2):
  [missing_gist] decisions/retry-delays.memory.md: no gist is derived_from this memory page.
  [missing_gist] retries/jitter.memory.md: no gist is derived_from this memory page.
mesh: no mesh fragments found — mesh step skipped
ok — informational findings only
```

:::caution
Never treat `staging/` as an answer source, and never leave material in it. Recall does not search it, and compile stays red until it is empty.
:::

## Step 8: Add your own type with a schema overlay

Core types are fixed by the contract. To add a type such as `runbook`, contribute a schema overlay. The CLI is the only writer of `CONTRACT.json` and `schema.d/`, so do not hand-edit them.

First claim the folder:

```bash
atlas schema new runbooks --claim runbooks/ --root "$store"
```

```text
atlas schema — ok
```

This writes `schema.d/runbooks.json` (with `contribution_id`, `claimed_folders: ["runbooks"]` and an empty `templates.by_type`) and `schema.d/runbooks.receipt.json`.

Next, author the overlay **outside** the store, in `"$WORK/overlay-src/SCHEMA.overlay.json"`:

```json
{
  "contribution_id": "runbooks",
  "claimed_folders": ["runbooks"],
  "templates": {
    "by_type": {
      "runbook": {
        "file": "templates/runbook.md",
        "frontmatter": {
          "required": ["type", "title", "created", "owner"],
          "recommended": ["description"]
        },
        "sections": { "required": [], "recommended": ["Steps"] }
      }
    }
  },
  "types": { "recommended": ["runbook"] }
}
```

Put its template at `"$WORK/overlay-src/templates/runbook.md"`:

```markdown
---
type: runbook
title: ""
created: ""
owner: ""
description: ""
---

## Steps
```

Install it. `--force` is needed here because `schema new` already created the overlay:

```bash
atlas schema install "$WORK/overlay-src" --root "$store" --force
```

```text
atlas schema — ok
```

The receipt, `schema.d/runbooks.receipt.json`, lists what the install wrote:

```json
{
  "id": "runbooks",
  "written": [
    "schema.d/runbooks.json",
    "schema.d/runbooks.receipt.json",
    "templates/runbook.md"
  ],
  "added_types": [
    "runbook"
  ]
}
```

Now write a page in `runbooks/`. Create the folder with `mkdir -p "$store/runbooks"`, then `runbooks/drain-sync-queue.md`:

```markdown
---
type: runbook
title: Drain the sync queue
created: 2026-12-21
owner: docs-steward
description: How to drain the sync queue safely after an upstream outage.
---

## Steps

Pause the producers, let the workers drain the queue under the 300 second
backoff ceiling, then resume the producers one at a time.
```

A new folder needs its own `index.md`. Without one, compile exits `1` with `[index_md_present] runbooks: folder has concept pages but no index.md`. Create `runbooks/index.md`:

```markdown
# Runbooks

- [Drain the sync queue](drain-sync-queue.md) — runbook for recovering the sync queue after an outage.
```

Add the folder to the root `index.md` under `Folders`:

```markdown
- [Runbooks](runbooks/index.md)
```

Then compile:

```bash
atlas compile --root "$store"
```

```text
atlas validate — root=<project>/.atlas/github.com/example-org/example-project
INFO (2):
  [missing_gist] decisions/retry-delays.memory.md: no gist is derived_from this memory page.
  [missing_gist] retries/jitter.memory.md: no gist is derived_from this memory page.
mesh: no mesh fragments found — mesh step skipped
ok — informational findings only
```

If a required field is missing, compile exits `1` with a `page_contract` warning such as `[page_contract] runbooks/drain-sync-queue.md: type runbook missing required frontmatter 'owner'`.

An overlay must not set core contract keys such as `schema_version`, `atlas_id`, `compile`, `structure`, `recall` or `memory` (`overlay_core_clash`), and it must not define a core type such as `memory`, `gist`, `schema` or `decision` (`overlay_core_type`). See [atlas schema](/atlas/reference/cli/schema/).

## Step 9: Append to log.md when the structure changes

`log.md` records structural changes only: a new folder schema, a first overlay, a layout migration, or work opened or closed. This guide made two: the `retries/` folder schema and the runbook overlay. Append one bullet for each:

```markdown
# Log

- init
- 2026-12-20: added release/ with its folder schema
- 2026-12-21: added retries/ with its folder schema
- 2026-12-21: added runbooks/ with the runbook overlay
```

Do not log every new memory page. Compile once more; it exits `0` with the same two `missing_gist` info lines. Publish the changes as in [Quickstart Step 5](/atlas/getting-started/quickstart/#step-5-compile-green-and-publish): commit on a topic branch in `$store`, push it, merge a pull request into `atlas`, then commit the updated mount in the project. Remove the scratch directory when you are done:

```bash
rm -rf "$WORK"
```

## Other recommended types

Each template below is copied from `references/templates/`. Fill every required field and remove the comment lines.

| Type | Required | Recommended | Body sections |
| --- | --- | --- | --- |
| `experience` | `type`, `title`, `created`, `work_id` | `description`, `tags`, `status` (`raw`) | Context, What happened, Outcome, Related, Follow-ups |
| `lesson` | `type`, `title`, `created` | `description`, `relates_to` | Content ("What to do or avoid.") |
| `recipe` | `type`, `title`, `created` | `description`, `relates_to` | Content ("Reusable how-to.") |
| `work` | `type`, `title`, `created`, `work_id` | `status`, `description` | Scope, Status, Outcomes, Related |
| `protostar` | `type`, `title`, `created` | `work_id`, `kva` (`forming`), `growth`, `star_kind`, `origin`, `sensitivity`, `status` (`open`) | Pending, Origin |
| `document` (legacy) | `type`, `title`, `created` | `description`, `tags`, `origin`, `sensitivity`, `status` | Content, Provenance, Related |

When a page has a `work_id`, add an edge to its work hub:

```yaml
relates_to:
  - path: work/<work_id>.md
    kind: implements
```

A protostar also links its origin page with `kind: derived_from`. `document` is a legacy durable type: compile reports `legacy_document` (info) and suggests moving toward memory and gist through path `memory-migrate`.

## Sources

- `references/templates/memory.md`
- `references/templates/gist.md`
- `references/templates/schema.md`
- `references/templates/decision.md`
- `references/templates/experience.md`
- `references/templates/lesson.md`
- `references/templates/recipe.md`
- `references/templates/work.md`
- `references/templates/protostar.md`
- `references/templates/document.md`
- `references/paths/remember.md`
- `references/paths/schema.md`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/commands/migrate.py`
- `scripts/atlas_cli/commands/promote.py`
- `scripts/atlas_cli/commands/schema_cmd.py`
- `scripts/atlas_cli/core/overlay.py`
- `SKILL.md`

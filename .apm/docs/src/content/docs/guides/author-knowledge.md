---
title: Author knowledge
description: Write memories, gists, folder schemas, decisions and overlay types that compile cleanly, with working links and relates_to edges.
---

This guide builds one small topic folder from scratch. It covers a memory page, the decision it cites, a gist that summarises it, a folder schema that cues the gist, and the index cues that tie them together. It then shows how to bring outside material in through `staging/` and how to add your own page type with a schema overlay.

Every example on this page was compiled in a scratch store with `atlas compile`, and each reached exit 0. For the reasoning behind the layers, read [Memory layers](/atlas/concepts/memory-layers/). For every type's fields, see [Page types](/atlas/reference/page-types/).

## Before you start

- You need a store root with `CONTRACT.json`. See [Organise stores](/atlas/guides/organise-stores/).
- Page templates live in the store's `templates/` folder, which `atlas init` copies from the skill's `references/templates/`. Start every page from its template.
- New stores recommend these types: `experience`, `decision`, `lesson`, `recipe`, `work`, `protostar`, `gist`, `schema` and `memory`. Every type requires `type`, `title` and `created`. `experience` and `work` also require `work_id`.

:::tip[Naming]
On current `CONTRACT.json` stores, name layered pages with a search-handle suffix: `<name>.memory.md`, `<name>.gist.md` or `<name>.schema.md`. The suffix is only a handle. The frontmatter `type` is what compile checks.
:::

## Step 1: Write the memory page

A memory page holds one durable claim and says where it came from. Create `retries/backoff-ceiling.memory.md`:

```markdown
---
type: memory
title: Retry backoff ceiling for the sync worker
created: 2026-11-02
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
created: 2026-11-01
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

A gist is a short, recall-friendly summary of one or more memory-layer parents **in the same folder**. Create `retries/backoff.gist.md`:

```markdown
---
type: gist
title: Backoff ceiling
created: 2026-11-02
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

- **Parents.** Each `derived_from` parent must be a `memory`, `experience`, `decision`, `lesson`, `recipe`, `document` or `protostar` page in the same folder. A parent may never be another gist, a schema or a frame. A shared cluster gist lists every parent.
- **Description match.** A non-empty gist `description` must appear in the body or description of at least one parent. The match is exact after whitespace and common markup are normalised. If you edit the parent and the sentence disappears, compile reports `stale_upper_page`.
- **No placeholder gists.** Never write a title-only gist just to clear `missing_gist`. That finding is informational by default.

## Step 4: Add the folder schema

On the current contract shape, every gist must be listed by at least one `type: schema` page in the same folder, with `kind: related`. Create `retries/retries.schema.md`:

```markdown
---
type: schema
title: Retry behaviour
created: 2026-11-02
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

Compile first, then edit indexes. Findings that only concern the index, such as `schema_missing_from_index`, are expected at this point, and the index edit is what fixes them.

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

The root `index.md` (keep the heading `atlas init` wrote):

```markdown
# store

Initialised by atlas init.

## Folder schemas

- [Retry behaviour](retries/retries.schema.md) — retries folder.

## Folders

- [Decisions](decisions/index.md)
- [Retries](retries/index.md)
```

Index cues name the folder and the kinds of page it holds. They do not copy memory claims, and they do not list every gist.

## Step 6: Compile

```bash
atlas compile --root .
```

```text
atlas validate — root=<store>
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

Inline ignores apply only to the page that contains them. A steward can turn them off store-wide with `compile.allow_inline_ignores: false` in the contract.

:::note
The first compile that is not a dry run adds `/.atlas/indexes/` and `/.atlas-index/` to `.git/info/exclude`, so derived indexes stay untracked. It reports this as `atlas_indexes_ignored` and `atlas_index_ignored` info lines. Use `atlas compile --dry-run` to check without writing anything.
:::

## Step 7: Bring in outside material through staging

`staging/` is a short-lived inbox. Copy external content into it with `atlas migrate`, then promote it into a typed page:

```bash
atlas migrate ../import-note.md --root .
```

```text
staging: staging/ (1 file(s))
  + staging/import-note.md
```

While anything is in `staging/`, compile fails:

```text
CRITICAL (1):
  [no_answerable_in_staging] staging/import-note.md: staging is not empty — compile-in-place required before green
```

Promote the file to its destination and type:

```bash
atlas promote staging/import-note.md --to retries/jitter.memory.md --type memory --root .
```

`promote` only scaffolds. It writes the page from the type's template, using the file stem as the title (`jitter.memory`). It adds an index stub `- [jitter.memory](jitter.memory.md) — promoted (complete me)`, empties `staging/` and prints a checklist. Until you write the claim, compile reports `not_just_links`. Complete the page:

```markdown
---
type: memory
title: Retry jitter for the sync worker
created: 2026-11-05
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

Then fix the index stub's title and compile again.

:::caution
Never treat `staging/` as an answer source, and never leave material in it. Recall does not search it, and compile stays red until it is empty.
:::

## Step 8: Add your own type with a schema overlay

Core types are fixed by the contract. To add a type such as `runbook`, contribute a schema overlay. The CLI is the only writer of `CONTRACT.json` and `schema.d/`, so do not hand-edit them.

First claim the folder:

```bash
atlas schema new runbooks --claim runbooks/ --root .
```

```text
atlas schema — ok
```

This writes `schema.d/runbooks.json` (with `contribution_id`, `claimed_folders: ["runbooks"]` and an empty `templates.by_type`) and `schema.d/runbooks.receipt.json`.

Next, author the overlay **outside** the store, for example in `../overlay-src/SCHEMA.overlay.json`:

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

Put its template at `../overlay-src/templates/runbook.md`:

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
atlas schema install ../overlay-src --root . --force
```

The receipt lists the written files (`schema.d/runbooks.json`, `schema.d/runbooks.receipt.json` and `templates/runbook.md`) and `added_types: [runbook]`. Now a page in `runbooks/` compiles:

```markdown
---
type: runbook
title: Drain the sync queue
created: 2026-11-04
owner: docs-steward
description: How to drain the sync queue safely after an upstream outage.
---

## Steps

Pause the producers, let the workers drain the queue under the 300 second
backoff ceiling, then resume the producers one at a time.
```

An overlay must not set `atlas_id`, `compile`, `structure` or `schema_version`, and it must not redeclare a core type. If a required field is missing, compile reports a `page_contract` warning such as `type runbook missing required frontmatter 'owner'`. See [atlas schema](/atlas/reference/cli/schema/).

## Step 9: Append to log.md when the structure changes

`log.md` records structural changes only: a new folder schema, a first overlay, a layout migration, or work opened or closed. Append one bullet:

```markdown
# Log

- init
- 2026-11-04: added runbooks/ with the runbook overlay
```

Do not log every new memory page.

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

:::note[Frames]
`frame` pages belong to the older `SCHEMA.json` beta shapes. Frame rules (`frame_members`) run only when the contract is not on the current stamp. On current `CONTRACT.json` stores, use `type: schema` pages as shown above.
:::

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
- `references/templates/frame.md`
- `references/paths/remember.md`
- `references/paths/schema.md`
- `scripts/atlas_cli/commands/validate.py`
- `SKILL.md`

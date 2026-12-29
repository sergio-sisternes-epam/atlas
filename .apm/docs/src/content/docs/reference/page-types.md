---
title: Page types and frontmatter
description: Reference for Atlas page types, the frontmatter each one needs, relates_to kinds, the page contract rules, and the raw envelope fields.
---

Every Atlas page is a Markdown file that starts with a YAML frontmatter block. The `type` key says what kind of record the page is. Other keys carry its title, dates, links and lifecycle state.

Types are recommendations, not a closed list. Compile accepts any `type` value. It enforces required keys only for types that the contract lists under `templates.by_type`. `atlas init` copies one template per type into `templates/`.

This page lists each type with its role, what compile requires, and the template as shipped. For the memory model behind `memory`, `gist` and `schema`, see [memory layers](/atlas/concepts/memory-layers/).

## Rules for every page

| Rule | Finding | Severity |
|---|---|---|
| The page starts with a frontmatter block. On SCHEMA 2.0 pages it must also parse as safe YAML; see [how frontmatter is read](#how-frontmatter-is-read). | `frontmatter` | critical |
| The frontmatter has a `type`. | `okf_compliance` (`missing type`) | critical |
| The body has at least `compile.min_body_chars` (default 40) characters of prose that is not a link. | `not_just_links` | critical |
| Every `relates_to` entry has a `path` that exists. | `relates_to` | critical |
| Every key listed in `templates.by_type.<type>.frontmatter.required` has a non-empty value. | `page_contract` | warning (blocking) |

These rules apply to concept pages: every `*.md` file in the store. The exceptions are raw envelopes (`*.raw.md`) and anything under the top-level `templates/`, staging folder, `schema.d/`, `mesh/`, `.atlas/`, `.atlas-index/` or `.git/`. `index.md` and `log.md` are skipped too, but a frontmatter block that does not parse is still reported for them. A page can silence a finding with an inline ignore; see [inline ignores](/atlas/reference/diagnostics/#inline-ignores).

### How frontmatter is read

The store contract's `schema_version` decides how page headers are read. The frontmatter opens with a first line that is exactly `---`. Compile's page reader closes it at the first later line that begins with `---`, while the classification reader closes it at the first line that is exactly `---`. Close the header with a line that is exactly `---` and start no other header line with `---`. LF, CRLF and CR line endings are all accepted.

| | SCHEMA 1.x pages | SCHEMA 2.0 pages |
|---|---|---|
| Compile's page reader | A legacy line reader. Plain scalars may contain colons, so `title: Retry: policy` is the string `Retry: policy`. It never fails on YAML syntax. | Strict safe YAML. A header that is not a YAML mapping is critical `frontmatter`. |
| Classification (`type`, `sensitivity`) for recall, eligibility, mesh views and raw detection | The legacy reading, cross-checked against YAML. If YAML spells `type: raw` or `sensitivity: restricted` differently from the legacy reading, the stricter value wins. An entry that YAML cannot read safely fails closed: these readers withhold the page or treat it as raw, never as ordinary content. | The YAML reading. `type` must be a string. |
| `kva`, `status` in those readers | YAML's reading when the whole header is valid YAML, otherwise the legacy reading. | YAML's reading. |
| `relates_to` for raw provenance | YAML first. If the header is not valid YAML, the top-level `relates_to` block is read as YAML on its own, so nested selectors survive; if that also fails, the page has no raw edges. | YAML only. A header that is not valid YAML has no raw edges. |
| YAML limits | Apply to the YAML cross-checks. | Header at most 1,000,000 bytes, at most 20,000 YAML events and nesting depth 32. No aliases or custom tags; duplicate keys are rejected. Dates and booleans stay strings. |

A `...` line inside a SCHEMA 1.x header is not a field and does not end the header.

## Types at a glance

The roles are taken from the reference contract. "Required by compile" is the `templates.by_type` list that `atlas init` writes. Fields marked "Recommended" in the templates are not checked.

| Type | Role | Required by compile | Template | Status |
|---|---|---|---|---|
| `experience` | Episodic: a session, phase or challenge that happened. | `type`, `title`, `created`, `work_id` | `templates/experience.md` | recommended |
| `decision` | Semantic: a pinned choice. | `type`, `title`, `created` | `templates/decision.md` | recommended |
| `lesson` | Semantic: do X, avoid Y. Usually distilled from experiences. | `type`, `title`, `created` | `templates/lesson.md` | recommended |
| `recipe` | Procedural: a reusable how-to. | `type`, `title`, `created` | `templates/recipe.md` | recommended |
| `work` | Task hub: scope, status, and the `relates_to` cluster for one `work_id`. | `type`, `title`, `created`, `work_id` | `templates/work.md` | recommended |
| `protostar` | A forming idea worth chasing later, linked to its origin and its work hub. It is not authority to implement. | `type`, `title`, `created`, plus a `derived_from` edge | `templates/protostar.md` | recommended |
| `memory` | A memory episode: the record a gist may summarise. | `type`, `title`, `created` | `templates/memory.md` | recommended |
| `gist` | A short summary of one or more parent pages in the same folder, linked to each with `derived_from`. | `type`, `title`, `created` | `templates/gist.md` | recommended |
| `schema` | Owns the gists in its folder (`related` edges) and is cued from the folder's `index.md`. | `type`, `title`, `created` | `templates/schema.md` | recommended |
| `document` | Legacy durable object. Still valid to read. Reported on the memory rung (`legacy_document`). | `type`, `title`, `created` | `templates/document.md` | legacy |
| `raw` | A raw evidence envelope (`*.raw.md`). Checked by the raw validator, not by the page rules. | see [raw envelopes](#raw-envelopes) | none | current (needs `capabilities.raw`) |

`types.recommended` in a fresh contract lists `experience`, `decision`, `lesson`, `recipe`, `work`, `protostar`, `gist`, `schema` and `memory`. `templates.by_type` also keeps `document`, so legacy pages still need `type`, `title` and `created`.

A type listed in `types.recommended` without a `by_type` block, and not listed in `types.unconstrained`, is reported as `schema_type_contract`. See the [contract reference](/atlas/reference/contract/#templates-and-types).

## Common keys

| Key | Value | Meaning |
|---|---|---|
| `type` | string | The page type. Required on every page. |
| `title` | string | Human title. Required by every `by_type` entry. |
| `created` | string, usually `YYYY-MM-DD` | Creation date. Required by every `by_type` entry. The format is not checked. |
| `description` | string | One-line summary. Recall ranks it and shows it. For a gist under the current contract it must also occur in its `memory` parent (`stale_upper_page`). |
| `tags` | list of strings | Free-form tags. |
| `status` | string | Lifecycle state. The templates use `proposed` (decision), `raw` (experience) and `open` (protostar). Values are free text, except for the [exit values](#exit-values). |
| `work_id` | string | Ties the page to a `work` hub. See [the work_id rule](#the-work_id-rule). |
| `kva` | string | Discussion state from the KVA fabric. `forming` is reserved for protostars; the exit values hide a page from recall. |
| `growth`, `star_kind` | boolean, string | Protostar descriptors. `star_kind` is one of `refine`, `question`, `counter`, `probe`, `tension` or `action`. |
| `origin` | `internal`, `third-party`, `user`, `derived` | Where the content came from. Recommended on concept pages; required and enforced on raw envelopes. |
| `sensitivity` | `public`, `internal`, `restricted` | Handling class. Recommended on concept pages; required and enforced on raw envelopes. |
| `relates_to` | list of `{path, kind}` | Typed links to other pages. This is the authoritative link list. See [relates_to](#relates_to). |

`sensitivity: restricted` has an effect on any page. Mesh views and mesh recall withhold the page, and a link to it from another store resolves with reason `withheld`. A raw capture whose receipt says `restricted` can be read through `atlas evidence` only by a user whose effective user ID the host grants for that store under `restricted_evidence` in [`deployment.json`](/atlas/reference/deployment/). No variable or flag grants it.

The mesh view (library code; no command prints it yet) keeps only these frontmatter scalars on a node: `kva`, `status`, `work_id`, `sensitivity`, `growth`, `consolidation`, `star_kind`, `kva_role` and `origin`. Titles, descriptions, bodies and tags never leave the store through it.

## relates_to

`relates_to` in the frontmatter is the authoritative link list. Graph commands, recall projection and compile all read it. A `## Related` section in the body may repeat the links for human readers, but agents should prefer the frontmatter.

```yaml
relates_to:
  - path: work/W-0042.md
    kind: implements
  - path: decisions/2026-03-01-pin-cli.memory.md
    kind: related
```

| Field | Meaning |
|---|---|
| `path` | The target, relative to the store root, with forward slashes. `http://`, `https://` and `atlas://` targets are not checked for existence. To link to another store, use a canonical `atlas://<host>/<org>/<repo>/<path>` URI (see [atlas-mesh.json](/atlas/reference/atlas-mesh-json/#canonical-atlas-uris)). |
| `kind` | The relation. `role` is accepted as an alias. Compile does not enforce a fixed list; use one of the recommended kinds below. |

| Kind | Meaning |
|---|---|
| `follows` | This page continues or comes after the target in a sequence, for example phase N follows phase N-1. |
| `records` | This page, usually a decision, captures the outcome of the target experience or session. |
| `supersedes` | This page replaces the target; prefer it for current guidance. |
| `implements` | This page carries out the target plan, decision or `work_id` scope. |
| `derived_from` | This page was distilled or extracted from the target. Gists use it for their parents. A `derived_from` edge to a `*.raw.md` file is a [raw edge](#raw-derived_from-edges). |
| `related` | A generic association when no tighter kind fits. Schemas use it for their gists. |

`relates_to` must be a list. Otherwise compile reports `relates_to must be a list of {path, role} objects`. An entry with no `path` is also a `relates_to` finding.

## The page contract

The `page_contract` block of `CONTRACT.json` adds rules beyond the required keys. `atlas init` writes this block, shown here wrapped in an object on its own:

```json
{
  "page_contract": {
    "when_work_id": { "require_kind": "implements" },
    "when_type": { "protostar": { "require_kind": "derived_from" } },
    "forming_requires_type": "protostar"
  }
}
```

All three rules report `page_contract`, which is a blocking warning (exit 1). An edge counts only if its `kind` (or `role`) matches and its `path` is not empty.

### The work_id rule

A page that is not of type `work` and has a non-empty `work_id` needs at least one `relates_to` entry of kind `implements` (`when_work_id.require_kind`, default `implements`). The usual target is `work/<work_id>.md`. The message is `work_id set but no relates_to kind=implements`.

`work` and `experience` pages must have a `work_id` under the `by_type` lists that `atlas init` writes. So every `experience` also needs an `implements` edge. A `work` page is exempt from the edge rule.

### Protostar origin

A `protostar` needs a `relates_to` entry of kind `derived_from` that points at the page the idea came from: `type protostar missing relates_to kind=derived_from`.

### kva: forming

`kva: forming` marks an idea that is still forming, and is reserved for the type named by `forming_requires_type` (`protostar`). A page whose type is listed in `page_contract.forming_from_types` (default `["document"]`) and has `kva: forming` gets `kva=forming requires type=protostar (got document)`. Set `forming_from_types` to `[]` to apply the rule to every type.

## Exit values

A page whose `kva` or `status` is `terminated`, `deprecated` or `superseded` is an exit page. The comparison ignores case. Exit pages stay in the store and still count for compile. They are hidden from:

- `atlas recall run`, unless you pass `--include-exits` or the query filters on an exit value (for example `kva:terminated` or `status:superseded`);
- `atlas graph` lookups, unless you pass `--include-exits`.

To retire guidance, give the replacement page a `supersedes` edge to the old page and set the old page's `status` to `superseded`.

### Historical pages

A page is historical when it sits under a closed JDex ID folder, or when any folder on its path is a JDex `.09` archive slot such as `11.09 Archive`. A folder that is merely called `archive/` is not historical. `atlas recall run` hides historical pages unless you pass `--include-archived`.

The two flags are independent:

| | without `--include-archived` | with `--include-archived` |
|---|---|---|
| without `--include-exits` | current pages | current and historical pages |
| with `--include-exits` | current pages and exit pages that are not historical | every eligible page |

Raw envelopes, the staging folder and `log.md` are never eligible.

### The eligibility manifest

Each `atlas compile` run that is not `--dry-run` and has no critical findings writes an eligibility manifest that recall and `atlas evidence` read. Where it lives is described in [index locations](/atlas/reference/files-and-layout/#index-locations). This one was written for a store with two memory pages in `notes/`, one of them superseded, and two more in `notes/11.09 Archive/`, one of them terminated:

```json
{
  "version": 1,
  "atlas_id": "github.com/example-org/example-atlas",
  "store_revision": "d33a5906c68e8c5487a4b29865d5c25a9fca324d",
  "contract_digest": "sha256:858aa940f1fd3b768812c0a5c14b92e898a0f6356d50e85f8e53f27db0ee350f",
  "policy_digest": null,
  "registry_digest": null,
  "rules_version": "0.14.0",
  "generated_at": "2026-12-26T02:43:15Z",
  "default": [
    "index.md",
    "notes/index.md",
    "notes/pin-cli.memory.md"
  ],
  "historical_extra": [
    "notes/11.09 Archive/2025-pin.memory.md",
    "notes/11.09 Archive/index.md"
  ],
  "exits_extra": [
    {
      "path": "notes/11.09 Archive/2025-retired.memory.md",
      "historical": true
    },
    {
      "path": "notes/old-pin.memory.md",
      "historical": false
    }
  ],
  "excluded_counts": {
    "raw": 0,
    "staging": 0,
    "closed_id": 0,
    "archive": 3,
    "exits": 2,
    "log": 1
  },
  "digest": "sha256:01d1b5080b4652d69957ece69c592f19b5e53a07b7ec8bc9249ac32aef3a1773"
}
```

| Key | Meaning |
|---|---|
| `default` | Pages recall may answer from with neither flag. |
| `historical_extra` | Historical pages that are not exit pages. Added by `--include-archived`. |
| `exits_extra` | Exit pages, each with `historical` set when it is also historical. Added by `--include-exits`; a historical exit page also needs `--include-archived`. |
| `excluded_counts` | How many files were kept out of `default`, by reason. `raw` counts envelopes and payloads. `closed_id` and `archive` count historical pages, so an exit page inside an archive slot counts under both `archive` and `exits`. |
| `contract_digest`, `policy_digest`, `registry_digest`, `store_revision`, `rules_version` | What the manifest was computed from. `policy_digest` is `null` when no fleet policy is available, and `registry_digest` is `null` when no JDex registry applies. `rules_version` is the store contract version whose rules Atlas applied, `0.14.0` whatever the store's own [contract stamp](/atlas/reference/contract/#atlas_release-stamps); it is not an Atlas release. |
| `digest` | A SHA-256 over the manifest without `generated_at` and `digest`. |

Recall computes eligibility afresh for every query and uses the stored manifest only when its `digest` equals the fresh result. A stale or missing manifest never widens what recall can return.

`atlas evidence` starts only from a page that is in `default`, `historical_extra` or `exits_extra`.

## Memory-layer rules

The memory-layer types are checked by folder. Some checks are always critical in a store with the current store contract; others sit on the configurable memory ladder.

**Always critical in a store with the current store contract** (layers `schema`, `gist` and `memory`):

| Rule | Finding |
|---|---|
| Every gist is listed by at least one `schema` page in the same folder, with a `relates_to` entry of kind `related`. | `schema_folder` |
| Every `schema` page is cued from its folder's `index.md` by a Markdown link or a wikilink. | `schema_missing_from_index` |
| A gist with a non-empty `description` and one or more `derived_from` parents of type `memory` repeats that description in the body or description of at least one of those parents. | `stale_upper_page` |

A folder may hold more than one schema, for example when the subjects differ, and a schema does not need gists. Name schema files with the `.schema.md` suffix to make them easy to find; the type stays `schema`.

**On the memory ladder** (info by default; `memory.rung` makes them warnings or critical; see [diagnostics](/atlas/reference/diagnostics/#memory-layer-ladder)):

| Rule | Finding |
|---|---|
| A `gist` lists one or more `derived_from` parents. Every parent exists in the store, appears once, has a parent type (`experience`, `decision`, `lesson`, `recipe`, `document`, `memory`, `protostar`, or the older `page` type) and is never another gist. All parents share one folder. | `gist_parent` |
| A page of type `experience`, `decision`, `lesson`, `recipe`, `document`, `memory` or `page` has a gist that derives from it with valid parents. | `missing_gist` |
| A `document` page is a legacy type. | `legacy_document` |

Keep a gist in the same folder as its parents. This is authoring policy from the store contract. Compile currently checks only that all of a gist's `derived_from` parents share one folder with each other, not that the gist sits beside them, so a misplaced gist can still compile green. Enforcing gist placement in compile is a planned follow-up.

**Older frame-based stores** also run `frame_members`: a folder with gists must have exactly one `frame` page, and it must list each of those gists exactly once and nothing else. Stores with the current store contract do not run it.

## Templates

`atlas init` copies these files from `references/templates/` into the store's `templates/` folder. The `# Required` and `# Recommended` comments are guidance for authors; compile reads `templates.by_type` in the contract instead.

### experience

```markdown
---
# Required: type, title, created, work_id
# Recommended: description, tags, status
type: experience
title: ""
created: ""
work_id: ""
status: raw
description: ""
tags: []
---
```

Body sections: `## Context`, `## What happened`, `## Outcome`, `## Related`, `## Follow-ups`.

### decision

```markdown
---
# Required: type, title, created
# Recommended: status, work_id, description
type: decision
title: ""
created: ""
status: proposed
work_id: ""
description: ""
---
```

Body sections: `## Decision`, `## Rationale`, `## Alternatives considered`, `## Consequences`.

### lesson

```markdown
---
# Required: type, title, created
type: lesson
title: ""
created: ""
description: ""
relates_to: []
---
```

Body section: `## Content` ("What to do or avoid.").

### recipe

```markdown
---
# Required: type, title, created
type: recipe
title: ""
created: ""
description: ""
relates_to: []
---
```

Body section: `## Content` ("Reusable how-to.").

### work

```markdown
---
# Required: type, title, created, work_id
# Recommended: status, description
type: work
title:
created:
work_id:
status:
description:
relates_to: []
---
```

Body sections: `## Scope`, `## Status`, `## Outcomes`, `## Related`.

### protostar

```markdown
---
# Required: type, title, created
# Recommended: work_id, kva, growth, star_kind, origin, sensitivity, status
type: protostar
title: ""
created: ""
work_id: ""
status: open
kva: forming
growth: true
star_kind: ""  # refine | question | counter | probe | tension | action
origin:  # internal | third-party | user | derived
sensitivity:  # public | internal | restricted
description: ""
relates_to:
  - path: ""  # origin page
    kind: derived_from
  - path: work/<work_id>.md
    kind: implements
---
```

Body sections: `## Pending` (what remains open, in one short claim) and `## Origin` (where the idea came from).

### memory

```markdown
---
# Required: type, title, created
# Recommended: description, origin, sensitivity
type: memory
title:
created:
description:
origin:  # internal | third-party | user | derived
sensitivity:  # public | internal | restricted
relates_to: []
---
```

Body sections: `## Content`, `## Provenance`, `## Related`.

### gist

```markdown
---
# Required: type, title, created
# Recommended: description, origin, sensitivity
type: gist
title:
created:
description:
origin:  # internal | third-party | user | derived
sensitivity:  # public | internal | restricted
relates_to: []  # [{path: <parent memory page>, kind: derived_from}]
---
```

Body sections: `## Content`, `## Provenance`, `## Related`. The template's comment adds: a gist can summarise several parents in the same folder, but must not be a gist of a gist, and must not be a title-only stub.

### schema

```markdown
---
# Required: type, title, created
# Recommended: description, origin, sensitivity
type: schema
title:
created:
description:
origin:  # internal | third-party | user | derived
sensitivity:  # public | internal | restricted
relates_to: []  # [{path: <gist>, kind: related}, ...] — one or more gists
---
```

Body sections: `## Content`, `## Provenance`, `## Related`. The index cues schemas; it is not a copy of their memories.

### document (legacy)

```markdown
---
# Required: type, title, created
# Recommended: description, tags, origin, sensitivity, status
type: document
title:
created:
description:
tags: []
origin:  # internal | third-party | user | derived
sensitivity:  # public | internal | restricted
status:
relates_to: []
---
```

Body sections: `## Content`, `## Provenance`, `## Related`. To move document pages to the memory model, see [atlas memory-migrate](/atlas/reference/cli/memory-migrate/).

## Raw envelopes

:::note[Opt-in capability]
Raw evidence is an opt-in capability and needs `capabilities.raw.enabled: true` in the store contract. See [turning it on](/atlas/concepts/raw-evidence/#turning-it-on) and the [`capabilities.raw` block](/atlas/reference/contract/#capabilitiesraw).
:::

A raw envelope is a `*.raw.md` file that holds one admitted capture: a transcript, a document, or a pointer to a binary. [`atlas ingest`](/atlas/reference/cli/ingest/) writes it from the bundle that the host's pinned admission command returns, and can override only `title`, `origin` and `description`. Nobody writes or edits an envelope by hand; a committed change is `RAW-MUTATED`. Envelopes are evidence. They are never gists, schemas or index cues, and they never appear in ordinary recall.

The file name is `YYYY-MM-DD-<slug>-<hash8>.raw.md`. `<slug>` is 1–80 characters of `[a-z0-9-]` starting with a letter or digit. `<hash8>` is the first 8 hex digits of `content_hash`. The envelope name without `.raw.md` is its stem. Payloads sit in the same folder, as Git LFS pointers, with exactly these names:

| Payload | File name | Named by |
|---|---|---|
| The original bytes | `<stem>.raw.blob` | `payload` |
| An extraction stored outside the envelope | `<stem>.extracted.raw.blob` | `extraction.payload` |

`payload` and `extraction.payload` hold the bare file name, with no folder. Any other value is `RAW-PAYLOAD-MISSING` (`payload must name …`).

An envelope for a synthetic test capture:

```markdown
---
type: raw
title: Synthetic capture meeting
origin: user
sensitivity: internal
captured_at: '2026-12-01T09:00:00Z'
representation: verbatim
content_hash: sha256:eecabea4c702b4eb10d816c4b982fbae9d9c6e09d62235154d255cd67f013809
content_bytes: 113
redaction: none
admission:
  receipt_id: 01J00000000000000QWB9BFN1K
  security_domain: example-domain
  policy_version: '2026.2'
---
Line one of the meeting transcript.
We agreed to pin the CLI to an immutable tag.
Line three closes the meeting.
```

Its file name is `2026-12-01-meeting-eecabea4.raw.md`. A receipt for it issued during 2026 (UTC) is filed as `.atlas/receipts/2026/01J00000000000000QWB9BFN1K.receipt.json`.

### Required fields

Every violation below is a critical `frontmatter` finding unless another code is named.

| Field | Value | Rule |
|---|---|---|
| `type` | `raw` | Must be exactly `raw`. |
| `title` | string | Descriptive. `atlas ingest --title` can set it. |
| `origin` | `internal`, `third-party`, `user`, `derived` | Enum. `atlas ingest --origin` can set it. |
| `sensitivity` | `public`, `internal`, `restricted` | Enum. Comes from admission; `atlas ingest --sensitivity` (default `internal`) is the value requested from it. |
| `captured_at` | string | An RFC 3339 timestamp with a zero UTC offset, such as `2026-12-01T09:00:00Z`. Anything else is `captured_at must be an RFC 3339 UTC timestamp`. |
| `representation` | `verbatim`, `extracted`, `none` | What the inline body holds. See [body and representation](#body-and-representation). |
| `content_hash` | `sha256:` and 64 lowercase hex digits | Hash of the admitted source bytes only, never of the envelope. |
| `content_bytes` | non-negative integer | Byte length of the admitted source. |
| `redaction` | `none`, `transformed` | `transformed` requires `redaction_policy`. |
| `admission` | mapping | `receipt_id`, `security_domain` and `policy_version` are all required. `receipt_id` is a 26-character Crockford ULID: digits and capital letters other than `I`, `L`, `O` and `U`. |

### Conditional and optional fields

| Field | When | Meaning |
|---|---|---|
| `payload` | Required when `representation` is `extracted` or `none`; not allowed for `verbatim`. | `<stem>.raw.blob`. |
| `extraction` | Required when `representation` is `extracted`; optional for `none`; not allowed for `verbatim`. | Mapping: `method`, `version`, `content_hash` (`sha256:…` of the extraction bytes, always required), `extracted_at` (RFC 3339 UTC, when present), `payload` and `page_map`. |
| `extraction.payload` | Required when `representation` is `none` and an extraction exists; not allowed for `extracted`, whose extraction is the inline body. | `<stem>.extracted.raw.blob`. |
| `extraction.page_map` | Required by any selector that uses pages. | List of `{page, line_start, line_end}`, 1-based and inclusive. Pages must be unique positive integers, and line ranges must be in bounds and follow page order. |
| `redaction_policy` | Required when `redaction` is `transformed`. | The admission policy version that produced the transformation. |
| `supersedes` | Optional, on a correction capture. | Names the capture it corrects, by path and `content_hash`. Compile does not check it. Committed envelopes are immutable, so a correction is always a new capture. |
| `source` | Optional. | Mapping `{uri, filename, media_type}`. A `uri` with user info, token-like query parameters or a token in its fragment is critical `RAW-SOURCE-CREDENTIAL`. |
| `description`, `tags` | Optional. | Descriptive. `atlas ingest --description` can set `description`. |

The receipt for an envelope lives at `.atlas/receipts/YYYY/RECEIPT_ID.receipt.json`, where `YYYY` is the UTC year of the receipt's `issued_at`. `issued_at` may carry any offset, so the folder year can differ from the local date: a receipt issued at `2026-12-31T23:30:00-02:00` is filed under `2027/`.

### Body and representation

| `representation` | Inline body | `payload` | `extraction` | Binding (`RAW-HASH-MISMATCH` when broken) |
|---|---|---|---|---|
| `verbatim` | The admitted UTF-8 bytes, when they fit in `inline_max_bytes` (default 262144). | not allowed | not allowed | `sha256(body) == content_hash` and the body length equals `content_bytes`. |
| `extracted` | The extraction text, for a binary whose extraction fits inline. | the original | required, without `extraction.payload` | `sha256(body) == extraction.content_hash`. |
| `none` | Empty. Used for text over the inline limit, or a binary without an inline extraction. | the original | optional; when present it names `<stem>.extracted.raw.blob` | The body must be empty. |

The body starts right after the newline that ends the closing `---`. Its bytes are never normalised (no end-of-line, whitespace or Unicode changes) and must be valid UTF-8. A payload pointer's object ID and size must match `content_hash` and `content_bytes` (or the extraction's hash), and the receipt's payload list.

### Raw diagnostics

Compile checks envelopes, payload pointers and receipts on every run. A plain compile checks LFS pointers but does not hash the stored objects; `atlas compile --verify-payloads`, `atlas evidence verify` and `atlas ingest` do. The full list of codes is in [diagnostics](/atlas/reference/diagnostics/), and fixes are in [evidence and Git LFS](/atlas/troubleshooting/evidence-and-lfs/).

| Problem | Code |
|---|---|
| The file name does not match `YYYY-MM-DD-<slug>-<hash8>.raw.md` | `page_contract` (`envelope filename must be YYYY-MM-DD-<slug>-<hash8>.raw.md`) |
| A missing or malformed field, a bad timestamp or ULID, a body that is not UTF-8 | `frontmatter` |
| `<hash8>` differs from `content_hash`, the inline body does not match its hash or size, or a pointer's object ID or size does not match | `RAW-HASH-MISMATCH` |
| The inline body is over `inline_max_bytes` (default 262144) | `RAW-OVERSIZE`. It applies to the inline body only, never to payloads. |
| The frontmatter is over `frontmatter_max_bytes` (default 16384) | `RAW-FRONTMATTER-OVERSIZE` |
| A payload is wrongly named, absent, not an LFS pointer, or its object is missing when hashed | `RAW-PAYLOAD-MISSING` |
| The raw lines are missing from the root `.gitattributes`, or Git resolves the wrong attributes: envelopes need `-filter -text`, payloads `filter=lfs diff=lfs merge=lfs -text` | `RAW-ATTRIBUTES` |
| No receipt with the envelope's `receipt_id` | `RAW-RECEIPT-MISSING` |
| A receipt that is malformed, over 8192 bytes, in the wrong year folder, for another envelope, or that disagrees with the envelope | `ADM-RECEIPT-INVALID` |
| An admitted object over `approval_threshold_bytes` (default 100 MiB) without `large_object_approval.ref_id` in its receipt, or over the 2 GiB absolute cap | `ADM-RECEIPT-INVALID` |
| A payload blob that no envelope names and whose pointer is over the 2 GiB cap | `page_contract` |
| A receipt verdict of `transformed` on an envelope whose `redaction` is not `transformed` | `RAW-REDACTION-UNDISCLOSED` |
| A `source.uri` that carries credentials | `RAW-SOURCE-CREDENTIAL` |
| Raw files in a store whose contract does not enable raw | `RAW-CAPABILITY-DISABLED` |
| A committed envelope, payload or receipt changed or deleted | `RAW-MUTATED` |
| A payload blob no envelope names, or a capture no page derives from | `RAW-ORPHAN` (non-blocking warning) |
| A broken raw edge | `SELECTOR-INVALID`; overlapping ranges are `SELECTOR-OVERLAP` (non-blocking warning) |

At ingest time, a denial code from the admission command that Atlas does not recognise is reported as `ADM-INTERNAL`; see [atlas ingest](/atlas/reference/cli/ingest/).

## Raw derived_from edges

A memory page cites evidence with a `relates_to` entry whose `kind` is `derived_from` and whose `path` ends in `.raw.md`. Raw edges are numbered from 1 in the order they appear; `atlas evidence show PAGE --edge N` reads edge N. `atlas evidence selector` prints a paste-ready edge:

```yaml
relates_to:
- path: notes/2026-12-01-meeting-eecabea4.raw.md
  kind: derived_from
  target_hash: sha256:eecabea4c702b4eb10d816c4b982fbae9d9c6e09d62235154d255cd67f013809
  selector:
    representation: verbatim
    line_start: 2
    line_end: 2
    quote_hash: sha256:4695737f05c954acd46a02af4cedcc9b7b963c5752d057b516656dc0d38639fa
```

| Field | Required | Rule |
|---|---|---|
| `path` | yes | An envelope in the same store. Compile tries the path from the store root first, then from the page's folder, then follows `.atlas/redirects.yaml` for a capture moved by `atlas mv`. A path that starts with `/` never resolves. Any `atlas://` or other `://` target is rejected: cross-store raw edges are invalid. |
| `kind` | yes | `derived_from`. `role: derived_from` is accepted as an alias. |
| `target_hash` | yes | Must equal the envelope's `content_hash`. |
| `selector` | no | Without a selector the edge cites the whole capture, and is valid on any representation. |
| `selector.representation` | with any range | `verbatim` or `extracted`. It must match the envelope's representation; `extracted` is also accepted on a `none` envelope with an extraction payload. A selector on a `none` envelope without one is invalid: `representation none has no addressable text`. |
| `selector.line_start`, `selector.line_end` | as a pair | 1-based, inclusive integers. Start ≤ end ≤ line count. |
| `selector.page_start`, `selector.page_end` | as a pair | 1-based, inclusive. Needs `extraction.page_map`. Every page in the range must be in the map. With pages and lines both set, the lines must fall inside the pages. |
| `selector.heading` | no | A string that must occur in the selected bytes. |
| `selector.quote_hash` | no | `sha256:` of exactly the selected bytes. `atlas evidence selector` computes it. |

Write `selector` as a nested mapping, as above. On a SCHEMA 1.x page whose header is not valid YAML as a whole, compile still reads the top-level `relates_to` block as YAML on its own, so a nested selector survives; on a SCHEMA 2.0 page the whole header must be valid YAML. See [how frontmatter is read](#how-frontmatter-is-read).

Any violation is critical `SELECTOR-INVALID`. Two ranged selectors on the same page that overlap on the same envelope are reported as `SELECTOR-OVERLAP`, a non-blocking warning. An envelope that no page derives from is `RAW-ORPHAN`, also a non-blocking warning.

## Sources

- `references/templates/decision.md`
- `references/templates/document.md`
- `references/templates/experience.md`
- `references/templates/gist.md`
- `references/templates/lesson.md`
- `references/templates/memory.md`
- `references/templates/protostar.md`
- `references/templates/recipe.md`
- `references/templates/schema.md`
- `references/templates/work.md`
- `references/SCHEMA.contract.json`
- `references/contracts/` (the locked store contract)
- `scripts/atlas_cli/commands/init.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/commands/search.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/evidence.py`
- `scripts/atlas_cli/core/raw.py`
- `scripts/atlas_cli/core/receipts.py`
- `scripts/atlas_cli/core/provenance.py`
- `scripts/atlas_cli/core/frontmatter.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/core/retrieve.py`
- `scripts/atlas_cli/core/eligibility.py`
- `scripts/atlas_cli/core/mesh_scope.py`
- `scripts/atlas_cli/cli.py`
- `SKILL.md`

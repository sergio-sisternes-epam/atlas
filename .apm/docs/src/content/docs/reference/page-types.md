---
title: Page types and frontmatter
description: Reference for Atlas page types, the frontmatter each one needs, relates_to kinds, the page contract rules, and the v0.15.0 raw envelope fields.
---

Every Atlas page is a Markdown file that starts with a YAML frontmatter block. The `type` key says what kind of record the page is. Other keys carry its title, dates, links and lifecycle state.

Types are recommendations, not a closed list. Compile accepts any `type` value. It enforces required keys only for types that the contract lists under `templates.by_type`. `atlas init` copies one template per type into `templates/`.

This page lists each type with its role, what compile requires, and the template as shipped. For the memory model behind `memory`, `gist` and `schema`, see [memory layers](/atlas/concepts/memory-layers/).

## Rules for every page

| Rule | Finding | Severity |
|---|---|---|
| The page starts with a frontmatter block that parses as YAML. | `frontmatter` | critical |
| The frontmatter has a `type`. | `okf_compliance` (`missing type`) | critical |
| The body has at least `compile.min_body_chars` (default 40) characters of prose that is not a link. | `not_just_links` | critical |
| Every `relates_to` entry has a `path` that exists. | `relates_to` | critical |
| Every key listed in `templates.by_type.<type>.frontmatter.required` has a non-empty value. | `page_contract` | warning (blocking) |

These rules apply to concept pages: every `*.md` file in the store. The exceptions are raw envelopes (`*.raw.md`) and anything under the top-level `templates/`, staging folder, `schema.d/`, `mesh/`, `.atlas/`, `.atlas-index/` or `.git/`. `index.md` and `log.md` are skipped too, but a frontmatter block that does not parse is still reported for them. A page can silence a finding with an inline ignore; see [inline ignores](/atlas/reference/diagnostics/#inline-ignores).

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
| `frame` | The memory-layer grouping type of the shipped 0.13.0-beta `SCHEMA.json` shapes. It lists every gist in its folder with `related` edges. | none (no `by_type` entry) | `templates/frame.md` | shipped beta |
| `page` | The memory episode type of shipped 0.13.0-beta. It is still accepted as a gist parent and checked by `missing_gist`. | none | none | shipped beta |
| `raw` | A v0.15.0 (draft) raw evidence envelope (`*.raw.md`). Checked by the raw validator, not by the page rules. | see [raw envelopes](#raw-envelopes) | none | v0.15.0 (draft) |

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

`sensitivity: restricted` has an effect on any page. Mesh views and mesh recall withhold the page, and a link to it from another store resolves with reason `withheld`. A restricted raw envelope can be read through `atlas evidence` only when `ATLAS_EVIDENCE_AUTHORISED=1` is set (see [environment](/atlas/reference/environment/)).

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
| `related` | A generic association when no tighter kind fits. Schemas and frames use it for their gists. |

`relates_to` must be a list. Otherwise compile reports `relates_to must be a list of {path, role} objects`. An entry with no `path` is also a `relates_to` finding.

## The page contract

The `page_contract` block of `CONTRACT.json` adds rules beyond the required keys. `atlas init` writes:

```json
"page_contract": {
  "when_work_id": { "require_kind": "implements" },
  "when_type": { "protostar": { "require_kind": "derived_from" } },
  "forming_requires_type": "protostar"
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
- `atlas graph` lookups, unless you pass `--include-exits`;
- the SCHEMA 2.0 eligibility manifest, which lists them under `exits` and not among the pages recall may answer from.

To retire guidance, give the replacement page a `supersedes` edge to the old page and set the old page's `status` to `superseded`.

## Memory-layer rules

The memory-layer types are checked by folder. These findings are info by default and are governed by `memory.rung`; see [diagnostics](/atlas/reference/diagnostics/#memory-layer-ladder).

- A `gist` lists one or more parents with `derived_from`. All of them must be in the gist's folder. A parent must be an `experience`, `decision`, `lesson`, `recipe`, `document`, `memory`, `page` or `protostar`; it is never another gist or a frame (`gist_parent`).
- A page of type `experience`, `decision`, `lesson`, `recipe`, `document`, `memory` or `page` with no gist deriving from it gets `missing_gist`.
- Under the current `CONTRACT.json` shape, every gist must be listed by a `schema` page in the same folder with kind `related` (`schema_folder`), and each schema page must be cued from its folder's `index.md` (`schema_missing_from_index`). More than one schema per folder is allowed when the subjects differ. Name schema files with the `.schema.md` suffix to make them easy to find; the type stays `schema`.
- Under the shipped beta `SCHEMA.json` shapes, a folder with gists has exactly one `frame` that lists each gist once (`frame_members`). A lone gist still gets a frame. A folder with no gists has no frame.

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

### frame (shipped beta)

```markdown
---
# Required: type, title, created
# Recommended: description, origin, sensitivity
type: frame
title:
created:
description:
origin:  # internal | third-party | user | derived
sensitivity:  # public | internal | restricted
relates_to: []  # [{path: <gist>, kind: related}, ...] — every gist in this folder
---
```

Body sections: `## Content`, `## Provenance`, `## Related`. A frame groups its folder's gists but does not rewrite them. Its members are always gists, never memory episodes or other types.

## Raw envelopes

:::note[v0.15.0 (draft)]
Raw evidence is part of the v0.15.0 (draft) feature set and needs `capabilities.raw.enabled: true` in the contract. See [raw evidence](/atlas/concepts/raw-evidence/) and the [`capabilities.raw` block](/atlas/reference/contract/#capabilitiesraw).
:::

A raw envelope is a `*.raw.md` file that holds one admitted capture: a transcript, a document, or a pointer to a binary. The admission service writes it; `atlas ingest` only overrides `title`, `origin` and `description`. Envelopes are evidence. They are never gists, schemas or index cues, and they never appear in ordinary recall.

The file name is `YYYY-MM-DD-<slug>-<hash8>.raw.md`. `<slug>` is 1–80 characters of `[a-z0-9-]` starting with a letter or digit. `<hash8>` is the first 8 hex digits of `content_hash`. Payloads sit next to the envelope as `<stem>.raw.blob` (the original) and `<stem>.extracted.raw.blob` (an extraction), and are stored as Git LFS pointers.

A real envelope (from a synthetic test capture):

```markdown
---
type: raw
title: Synthetic capture meeting
origin: user
sensitivity: internal
captured_at: '2026-12-01T09:00:00Z'
representation: verbatim
content_hash: sha256:87ec10d299dd383b79d6babdffb61fe388f6ad3514546e2368e0c4ff325eea89
content_bytes: 104
redaction: none
admission:
  receipt_id: 01J00000000000000QWB9BFN1K
  security_domain: test-domain
  policy_version: '2026.2'
---
Line one of the meeting transcript.
We agreed to pin the CLI to v0.14.2.
Line three closes the meeting.
```

### Required fields

Every violation below is a critical `frontmatter` finding unless another code is named.

| Field | Value | Rule |
|---|---|---|
| `type` | `raw` | Must be exactly `raw`. |
| `title` | string | Descriptive. |
| `origin` | `internal`, `third-party`, `user`, `derived` | Enum. `atlas ingest --origin` can set it. |
| `sensitivity` | `public`, `internal`, `restricted` | Enum. `atlas ingest --sensitivity` defaults to `internal`. |
| `captured_at` | string | RFC 3339 timestamp with `Z` or a numeric offset. The contract asks for UTC. |
| `representation` | `verbatim`, `extracted`, `none` | What the inline body holds. See below. |
| `content_hash` | `sha256:<64 lowercase hex>` | Hash of the admitted source bytes only, never of the envelope. |
| `content_bytes` | non-negative integer | Byte length of the admitted source. |
| `redaction` | `none`, `transformed` | `transformed` requires `redaction_policy`. |
| `admission` | mapping | `receipt_id` (26-character Crockford ULID), `security_domain` and `policy_version` are all required. |

### Conditional and optional fields

| Field | When | Meaning |
|---|---|---|
| `payload` | Required when `representation` is `extracted` or `none`. | Relative path to the `.raw.blob` in the same folder. |
| `extraction` | Required when `representation` is `extracted`, or when an extraction payload exists. | Mapping: `method`, `version`, `content_hash` (`sha256:…` of the extraction bytes, required whenever the mapping is present), `extracted_at`, `payload` (the `.extracted.raw.blob`, when not inline), and `page_map`. |
| `extraction.page_map` | Required by any selector that uses pages. | List of `{page, line_start, line_end}`, 1-based and inclusive. Pages must be unique positive integers, and line ranges must be in bounds and follow page order. |
| `redaction_policy` | Required when `redaction` is `transformed`. | The admission policy version that produced the transformation. |
| `supersedes` | Required on a correction capture. | The prior envelope path and its `content_hash`. Published envelopes are immutable; a correction is a new capture. |
| `source` | Optional. | Mapping `{uri, filename, media_type}`. A `uri` with user info, token-like query parameters or a token in its fragment is critical `RAW-SOURCE-CREDENTIAL`. |
| `description`, `tags` | Optional. | Descriptive. |

### Body and representation

| `representation` | Inline body | Payloads | Binding (`RAW-HASH-MISMATCH` when broken) |
|---|---|---|---|
| `verbatim` | The admitted UTF-8 bytes, when they fit in `inline_max_bytes` (default 262144). | none | `sha256(body) == content_hash` and `len(body) == content_bytes`. |
| `extracted` | The extraction text, for a binary whose extraction fits inline. | original, and the extraction if it is stored as a blob | `sha256(body) == extraction.content_hash`. |
| `none` | Empty. Used for text over the inline limit, or a binary without an inline extraction. | original, plus an optional extraction blob | The body must be empty. |

The body starts right after the newline that ends the closing `---`. Its bytes are never normalised (no end-of-line, whitespace or Unicode changes) and must be valid UTF-8. A frontmatter block over `frontmatter_max_bytes` (default 16384) is `RAW-FRONTMATTER-OVERSIZE`; a body over `inline_max_bytes` is `RAW-OVERSIZE`. A file name that does not match the pattern, or a `<hash8>` that differs from `content_hash`, is `RAW-HASH-MISMATCH`. All raw codes are listed in [diagnostics](/atlas/reference/diagnostics/).

## Raw derived_from edges

A memory page cites evidence with a `relates_to` entry whose `kind` is `derived_from` and whose `path` ends in `.raw.md`. Raw edges are numbered from 1 in the order they appear; `atlas evidence <page> --edge N` reads edge N. `atlas evidence selector` prints a paste-ready edge:

```yaml
relates_to:
- path: notes/2026-12-01-meeting-87ec10d2.raw.md
  kind: derived_from
  target_hash: sha256:87ec10d299dd383b79d6babdffb61fe388f6ad3514546e2368e0c4ff325eea89
  selector:
    representation: verbatim
    line_start: 2
    line_end: 2
    quote_hash: sha256:da36b96c18c7649ac0b3d84309d93f3715e6667f7d76367a6d7d40f3f8f5dd10
```

| Field | Required | Rule |
|---|---|---|
| `path` | yes | An envelope in the same store. It may be relative to the store root or to the page's folder. A path moved by `atlas mv` is followed through `.atlas/redirects.yaml`. Any `atlas://` or other `://` target is rejected: cross-store raw edges are invalid in v0.15.0. |
| `kind` | yes | `derived_from` (or `role: derived_from`). |
| `target_hash` | yes | Must equal the envelope's `content_hash`. |
| `selector` | no | Without a selector the edge cites the whole representation. |
| `selector.representation` | with any range | `verbatim` or `extracted`. It must match the envelope's representation; `extracted` is also accepted on a `none` envelope with an extraction. |
| `selector.line_start`, `selector.line_end` | as a pair | 1-based, inclusive integers. Start ≤ end ≤ line count. |
| `selector.page_start`, `selector.page_end` | as a pair | 1-based, inclusive. Needs `extraction.page_map`. Every page in the range must be in the map. With pages and lines both set, the lines must fall inside the pages. |
| `selector.heading` | no | A string that must occur in the selected bytes. |
| `selector.quote_hash` | no | `sha256:` of exactly the selected bytes. `atlas evidence selector` computes it. |

Any violation is critical `SELECTOR-INVALID`. Two ranged selectors on the same page that overlap on the same envelope are reported as `SELECTOR-OVERLAP`, a non-blocking warning. An envelope that no page derives from is `RAW-ORPHAN`, also a non-blocking warning.

## Sources

- `references/templates/decision.md`
- `references/templates/document.md`
- `references/templates/experience.md`
- `references/templates/frame.md`
- `references/templates/gist.md`
- `references/templates/lesson.md`
- `references/templates/memory.md`
- `references/templates/protostar.md`
- `references/templates/recipe.md`
- `references/templates/schema.md`
- `references/templates/work.md`
- `references/SCHEMA.contract.json`
- `references/contracts/0.14.0/CONTRACT.json`
- `scripts/atlas_cli/commands/init.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/commands/search.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/evidence.py`
- `scripts/atlas_cli/core/raw.py`
- `scripts/atlas_cli/core/provenance.py`
- `scripts/atlas_cli/core/retrieve.py`
- `scripts/atlas_cli/core/eligibility.py`
- `scripts/atlas_cli/core/mesh_scope.py`
- `scripts/atlas_cli/cli.py`
- `SKILL.md`

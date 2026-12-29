---
title: How Atlas works
description: The moving parts of Atlas — the skill package, stores and their contract, the project mesh, compile, recall and graph — and how a change flows through them.
---

Atlas has three kinds of things: the **package** you install, the **stores**
that hold knowledge, and the **project** that mounts one or more stores. A
deterministic CLI connects them, and the agent reaches the CLI only through
the path modules in `SKILL.md`.

Atlas builds on the LLM Wiki and OKF knowledge patterns and adapts
Johnny.Decimal for JDex. See [Why Atlas exists](/atlas/concepts/why-atlas/)
for the principles and what Atlas adds, and [Licence and credits](/atlas/project/licence-and-credits/)
for attribution.

## The three places

```text
<project>/                                  a Git repository you work in
├── atlas-mesh.json                         optional: the stores this project mounts
├── .agents/skills/atlas/                   the installed package ($ATLAS_SKILL)
│   ├── SKILL.md                            router: one path module per intent
│   ├── references/paths/*.md               guided procedures (mount, recall, remember, …)
│   ├── references/templates/, contracts/   templates and contract schemas
│   └── scripts/atlas.py → atlas_cli/       the deterministic CLI
└── .atlas/
    ├── github.com/<org>/<repo>/            a mounted store (shared or dedicated)
    │   ├── CONTRACT.json                   the store contract (exactly one contract file)
    │   ├── index.md, log.md                schema cue list and structural log
    │   ├── templates/, schema.d/           page templates and installed overlays
    │   └── <folders>/<pages>.md            memories, gists, schemas, raw envelopes …
    ├── indexes/<driver-type>/<atlas-id>/   derived recall indexes (never committed)
    ├── indexes/eligibility/<atlas-id>/     derived eligibility manifest
    └── policy/<issuer>/fleet-policy.json   derived fleet-policy cache
```

`$ATLAS_SKILL` stands for the installed package folder; see
[a shorter command](/atlas/getting-started/install/#a-shorter-command).

| Place | Owns | Changes when |
| --- | --- | --- |
| Package | `SKILL.md`, path modules, templates, the CLI | You upgrade Atlas with the APM CLI. Never written by Atlas itself. |
| Store | Pages, `CONTRACT.json`, `index.md`, `log.md`, overlays, receipts, redirects | An agent or person writes and compiles green; `ingest`, `mv` and `jdex migrate` make one local commit each. |
| Project | `atlas-mesh.json`, mounts under `.atlas/`, derived indexes | You mount stores or set an engine preference; compile and recall refresh derived data. |

## The store contract

Every store has exactly one contract file at its root: `CONTRACT.json`. It
declares the structure (free layout, the staging directory, reserved names),
the compile checks, templates per type, the memory layers, query defaults and
an optional `capabilities` block. Overlays installed under
`schema.d/` extend it, and compile merges them. Agents never hand-edit the
contract; they use [`atlas schema`](/atlas/reference/cli/schema/) through path
`schema`. See [The store contract](/atlas/concepts/store-contract/).

## How a write flows

1. The agent emits the `mount` card and resolves the store root.
2. It emits the `remember` card (or `atlas-memorise` first to choose the
   layer) and writes or edits pages — normally in place, or in `staging/`
   followed by [`atlas promote`](/atlas/reference/cli/migrate-and-promote/).
3. It runs `atlas compile --root <root>`. Anything but exit `0` means the
   write is not done.
4. The change is committed to the store's Git history and reviewed like any
   other change.

Three commands are transactional writers that make at most one local commit and never
push: [`atlas ingest`](/atlas/reference/cli/ingest/) (raw capture),
[`atlas mv`](/atlas/reference/cli/mv/) (move with link rewrites and a
redirect) and the `--apply`/`--rollback` steps of
[`atlas jdex migrate`](/atlas/reference/cli/jdex/). Only three commands
ever push: [`atlas store init`](/atlas/reference/cli/store/) with the shared
strategy (the new `atlas` branch), `atlas store rehost` (history to its new
home) and `atlas jdex migrate --publish` (only when the store has an `origin`
remote and is not confidential-local-only).

## What compile does

`atlas compile` (an alias of `atlas validate`) runs one ordered pipeline:

1. **Contract.** Find the single contract file, check its
   [contract stamp](/atlas/reference/contract/#atlas_release-stamps) and shape,
   merge the overlays and validate the result against the contract schema
   (and the SCHEMA 2.0 store schema).
2. **Focus and memory layers.** Resolve `--type`/`--path`, check the memory
   rung, and run the schema-folder, schema-cue and memory-layer checks. The
   schema-folder checks, including that each folder `index.md` links its
   schema pages, are always critical.
3. **Mesh fragments.** Consolidate mesh fragments into `mesh.json`; warn
   (non-blocking) about `atlas://` ids that `atlas-mesh.json` does not list.
4. **Staging and pages.** Require `staging/` to be empty, then check every
   page: frontmatter, `type`, body substance (`not_just_links`), inline and
   reference-style Markdown links, `relates_to` targets and page contracts.
5. **Types and indexes.** Check recommended type contracts and warn when the
   root, or a content folder while `structure.require_index_in_folders` is
   on, has no `index.md`. Compile does not check that an index lists every
   page.
6. **Capability checks.** Run on every store: capabilities (absent means raw
   and JDex off), raw envelopes and payloads, provenance selectors, redirects
   and cross-store links, JDex rules and the fleet-policy decision.
7. **Publish.** With no critical finding, publish the eligibility manifest
   for the whole store, even on a focused run. Only an unfocused run also
   publishes the recall generation (if SCHEMA 2.0 recall is enabled) or
   refreshes the preferred engine's index. Every run that is not a dry run
   makes sure derived indexes are ignored by Git, and `--dry-run` skips every
   write.

`--type` and `--path` narrow only the page-scoped findings; contract,
staging, mesh, index and capability checks always cover the whole store.

The exit code is `2` if any critical finding exists, `1` if an actionable
warning exists, otherwise `0`. Details: [Compile and
recall](/atlas/concepts/compile-and-recall/) and
[`atlas compile`](/atlas/reference/cli/compile/).

## How a read flows

- **Text and topic questions** use [`atlas recall run`](/atlas/reference/cli/recall/).
  The engine is `grep` unless an engine preference or a recall profile says
  otherwise; `bm25` ranks with SQLite FTS5. Every backend filters candidates
  through the same eligibility rules, so raw captures, staging, `log.md` and
  exit states never answer by default.
- **Structural questions** — which pages link here, what derives from this,
  which pages have `status: open` — use read-only
  [`atlas graph`](/atlas/reference/cli/graph/), which needs no index.
- **Across stores**, `atlas recall run --scope mesh` searches every mounted
  member with its own engine and fuses the results; restricted pages never
  leave their store. See [Mesh and privacy](/atlas/concepts/mesh-and-privacy/).
- **Evidence** behind a memory is read with
  [`atlas evidence`](/atlas/reference/cli/evidence/), framed as untrusted data
  and capped by a token budget.

## Identity and addressing

A store's identity is its `atlas_id`, normally `host/org/repo` (for example
`github.com/example-org/example-atlas`). [`atlas id`](/atlas/reference/cli/id-and-resolve/)
normalises any pointer — a Git URL, an SSH remote, an `atlas://` URI — to that
form, and `atlas resolve` maps an id to its mount root or a page URI to a
file. Pages are addressed across stores as
`atlas://<atlas-id>/<store-relative path>`.

## Related pages

- [Why Atlas exists](/atlas/concepts/why-atlas/)
- [Files and layout](/atlas/reference/files-and-layout/)
- [Use Atlas from an agent](/atlas/getting-started/agent-sessions/)

## Sources

`SKILL.md`, `scripts/atlas_cli/cli.py`, `scripts/atlas_cli/commands/validate.py`,
`scripts/atlas_cli/core/compile_v015.py`, `scripts/atlas_cli/core/eligibility.py`,
`scripts/atlas_cli/core/index_location.py`, `scripts/atlas_cli/core/fleet_policy.py`,
`scripts/atlas_cli/core/mesh_scope.py`, the locked store contract under
`references/contracts/`

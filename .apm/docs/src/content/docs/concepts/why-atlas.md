---
title: Why Atlas exists
description: The principles behind Atlas — Git-native truth, deterministic gates, human-readable and agent-operable knowledge, strict layers and no opaque lock-in.
---

Agents forget. A model's context window is not a memory, and an embedding
store is not a record anyone can review. Atlas starts from a different
premise: the durable memory of a team or a fleet of agents should be built
from technologies that both people and LLMs already understand — **Git** and
**Markdown** — and held to a **contract** that a deterministic CLI can check.

Atlas is a storage and knowledge-organisation substrate. It is **not** a
system of record, a closed ontology, or an automatic author of claims. Agents
create and maintain content; Atlas checks it against the store's contract.

## The invisible network

A requirement in SharePoint, a ticket in Jira, a decision in Confluence, a
spreadsheet in OneDrive and a pull request on GitHub are the leaves of the
same tree. The branches are often invisible. Only the people involved,
collectively, know which decision changed the requirement and which pull
request implemented it.

Adding retrieval-augmented generation (RAG) to disconnected systems leaves
the model to reconstruct those links on every query. Vector similarity can
find tickets that resemble each other in meaning or shape. It cannot, by
itself, tell you which change shipped a particular fix.

The fastest route is often to follow what is **semantically next**. Start
with the ticket, follow an explicit `implements` relation back to the change,
then follow its links to the decision and the evidence. Recording those
connections once makes the path visible to the next person or agent, even
when the records use different words.
The [before-and-after scenario in the Quickstart](/atlas/getting-started/quickstart/#before-and-after-atlas)
shows what that saves an agent, session after session.

## The principles

### LLM-native durability

Pages are Markdown with YAML frontmatter, organised in folders, linked with
ordinary relative links and a typed `relates_to` list. Every model already
reads and writes this format fluently, and so does every person on the team.
Nothing needs an SDK to open, and nothing becomes unreadable when a tool is
retired.

### Local-first, Git-native truth

A store is a Git repository (or an isolated `atlas` branch of one). History,
review, branching, signing and backup are plain Git. The CLI reads the
working tree; it does not phone home, and the skill's non-goals include
telemetry. Derived data — recall indexes, the eligibility manifest, the fleet
policy cache — is never part of the store's content. A mounted store's data
lives under the consuming project's `.atlas/` directory. A standalone store
at its own Git top level keeps its recall indexes in `.atlas/indexes/` inside
the checkout, and compile adds that folder to `.git/info/exclude`; its
eligibility manifest and policy cache go outside the store, in its parent
directory. See [Index locations](/atlas/reference/cli/engine-index/#index-locations).

### Deterministic compile and recall

`atlas compile` either passes or it does not, and it tells you why with a
stable finding id, a path and a message. The exit code is a contract: `0`
green, `1` actionable warnings, `2` critical. Recall is equally deterministic:
`grep` by default, SQLite FTS5 when you opt in, and a documented Reciprocal
Rank Fusion across stores. The same tree gives the same answer, so a CI gate
can depend on it and `--now` pins the clock when policy dates matter.

### Human-readable and agent-operable

The same artefact serves both audiences. A person can review a pull request
that adds a decision page; an agent can follow `SKILL.md` to the `remember`
path, write the same page and prove it is valid by compiling green. Agents
are kept inside pre-defined, extensible domains by the contract and the path
modules, not by prompt wording alone.

### Strict separation of layers

Claims are organised in the SGM(R) layers — schema, gist, memory and
optional raw evidence. Each layer has one job and compile enforces the links
between them: a gist must quote its memory parent, a schema must cue its
gists, raw evidence is immutable and never answers ordinary recall. Gists,
schemas and memories are deliberately lossy; raw captures are lossless and
verifiable byte for byte against their `content_hash`.

### No opaque vector-database lock-in

There is no hidden index that is the "real" store. Every recall index is a
rebuildable projection of the Markdown, and every hit points at a file. You
can delete `.atlas/indexes/` at any time; compile or the next recall
rebuilds what is needed. Optional engines (FTS5, and the external nanograph
and tgrep drivers where installed) are accelerators, never a dependency of the
data. FTS5 and nanograph fall back towards `grep` when they cannot answer;
tgrep fails with exit `2` instead of switching engine. See
[Compile and recall](/atlas/concepts/compile-and-recall/).

### Opt-in evolution

New surfaces arrive as capabilities that a store opts into. Raw evidence and
JDex numbering sit behind `capabilities.raw` and `capabilities.jdex`; a store
that does not enable them gets no raw or JDex rules. Machine-readable output
still grows, so parse it by key: `atlas compile --json` always includes
`capabilities`, `policy`, `jdex`, `raw` and `eligibility`, some of them
`null`, and engine `atlas recall run --json` includes `eligibility`, without a
top-level `capabilities` or `ok` key. The
[atlas recall output](/atlas/reference/cli/recall/#output) table lists each
recall JSON shape. A store may not add a
capabilities block until every reader and writer of that store understands
capabilities (the *readers-first* rule; see
[Upgrade a store](/atlas/guides/upgrade-a-store/)).

## Patterns Atlas builds on

Atlas builds on three upstream specifications and patterns, rather than
reproducing their code. Andrej Karpathy's [LLM Wiki
idea](https://gist.github.com/karpathy/442a6bf555914893e9891c11519de94f)
describes a three-layer pattern: immutable raw sources, an LLM-maintained,
interlinked Markdown wiki, and a schema that guides agent workflows. This
compounds knowledge as it is written instead of re-deriving it at query time
with RAG.

[Open Knowledge Format (OKF)](https://github.com/open-knowledge-format/open-knowledge-format)
formalises that pattern as a vendor-neutral Markdown and YAML frontmatter
specification. It defines required page types, reserved `index.md` and
`log.md` files, and provenance, trust, freshness and lifecycle conventions.
Atlas currently targets OKF v0.2.

[Johnny.Decimal](https://johnnydecimal.com/), by Johnny Noble, is the source
of the decimal area/category/ID organisation pattern adapted by Atlas's
[JDex layer](/atlas/concepts/jdex/).

## What Atlas adds

Atlas adds a deterministic CLI and `CONTRACT.json` to validate stores and
guide agent workflows. Its SGM(R) model retains immutable raw evidence, with
Git LFS payloads and signed admission receipts where needed, and lets memories
cite hashed selections of that evidence. A mesh can link and recall across
stores while withholding restricted pages, and fleet policy applies
authoritative rules across managed stores. See [How Atlas works](/atlas/concepts/how-atlas-works/),
[Raw evidence and provenance](/atlas/concepts/raw-evidence/),
[Mesh and privacy](/atlas/concepts/mesh-and-privacy/) and
[Fleet policy](/atlas/concepts/fleet-policy/).

For licence terms and full attribution, see
[Licence and credits](/atlas/project/licence-and-credits/).

## What Atlas is not

| Not this | Because |
| --- | --- |
| A replacement for the `okf` skill | `okf` is the Open Knowledge Format authority; Atlas defers format rules to it. |
| An automatic author | Atlas never invents claims. Agents write; Atlas checks. |
| A telemetry client | Phone-home telemetry is an explicit non-goal. |
| A single prescribed ontology | Atlas ships a base schema that you adapt with overlays; it does not prescribe one Semantic Knowledge Organisation. |
| A vector database | Recall indexes are derived, local and rebuildable. |

## Where to next

- [How Atlas works](/atlas/concepts/how-atlas-works/) — the moving parts.
- [SGM(R) memory layers](/atlas/concepts/memory-layers/) — the layer rules.
- [Quickstart](/atlas/getting-started/quickstart/) — see the gates in action.
- [Licence and credits](/atlas/project/licence-and-credits/) — licence and attribution.

## Sources

`README.md`, `SKILL.md`, `apm.yml`, `CHANGELOG.md`,
the locked store contract under `references/contracts/` (`compatibility`, `provenance`,
`raw_primitive`), `scripts/atlas_cli/commands/validate.py`,
`scripts/atlas_cli/commands/search.py`,
`scripts/atlas_cli/core/engine_preference.py`,
`scripts/atlas_cli/core/index_location.py`,
`scripts/atlas_cli/core/eligibility.py`,
`scripts/atlas_cli/core/fleet_policy.py`

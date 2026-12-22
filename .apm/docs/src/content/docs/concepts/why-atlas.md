---
title: Why Atlas exists
description: The principles behind Atlas — git-native truth, deterministic gates, human-readable and agent-operable knowledge, strict layers and no opaque lock-in.
---

Agents forget. A model's context window is not a memory, and an embedding
store is not a record anyone can review. Atlas starts from a different
premise: the durable memory of a team or a fleet of agents should be built
from technologies that both people and LLMs already understand — **git** and
**markdown** — and held to a **contract** that a deterministic CLI can check.

Atlas is a storage and knowledge-organisation substrate. It is **not** a
system of record, a closed ontology, or an automatic author of claims. Agents
create and maintain content; Atlas checks it against the store's contract.

## The principles

### LLM-native durability

Pages are markdown with YAML frontmatter, organised in folders, linked with
ordinary relative links and a typed `relates_to` list. Every model already
reads and writes this format fluently, and so does every person on the team.
Nothing needs an SDK to open, and nothing becomes unreadable when a tool is
retired.

### Local-first, git-native truth

A store is a git repository (or an isolated `atlas` branch of one). History,
review, branching, signing and backup are plain git. The CLI reads the
working tree; it does not phone home, and the skill's non-goals include
telemetry. Derived data — recall indexes, eligibility manifests, the fleet
policy cache — lives under the consuming project's `.atlas/` directory and is
kept out of commits automatically.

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

Claims are organised in the SGM(R) layers — schema, gist, memory and, from
v0.15.0, raw evidence. Each layer has one job and compile enforces the links
between them: a gist must quote its memory parent, a schema must cue its
gists, raw evidence is immutable and never answers ordinary recall. Gists,
schemas and memories are deliberately lossy; raw captures are lossless and
verifiable byte for byte against their `content_hash`.

### No opaque vector-database lock-in

There is no hidden index that is the "real" store. Every recall index is a
rebuildable projection of the markdown, and every hit points at a file. You
can delete `.atlas/indexes/` at any time; compile or the next recall
rebuilds what is needed. Optional engines (FTS5, nanograph on supported
platforms) are accelerators with explicit fallbacks, never a dependency of the
data.

### Opt-in evolution

New surfaces arrive as capabilities that a store opts into. v0.15.0 adds raw
evidence and JDex numbering behind `capabilities.raw` and `capabilities.jdex`;
a store that does not enable them keeps byte-identical outputs. A store may
not add a capabilities block until every reader and writer of that store runs
Atlas v0.15.0 or later (the *readers-first* rule).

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

## Sources

`README.md`, `SKILL.md`, `apm.yml`, `CHANGELOG.md`,
`references/contracts/0.14.0/CONTRACT.json` (`compatibility`, `provenance`,
`raw_primitive`), `scripts/atlas_cli/commands/validate.py`,
`scripts/atlas_cli/core/engine_preference.py`

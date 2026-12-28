# Atlas

![Atlas](docs/atlas-banner.jpg)

Atlas is a distributed knowledge network built from Git repositories and Markdown, with a store contract and CLI that help agents keep knowledge stores structured and connected.

Documentation site: <https://sergio-sisternes-epam.github.io/atlas/>, built from [`.apm/docs/`](.apm/docs/) on `main`.

## Why / what this is not

Atlas gives working knowledge durable, linked pages that can be shared across stores and reviewed as Git history. It is a storage and knowledge-organisation substrate, not a system of record, a closed ontology, or an automatic author of claims. Agents create and maintain content; Atlas checks it against the store's contract.

## Capabilities

- **Store and connect knowledge:** use Git-backed stores, organise pages into clusters, and link across stores with `atlas://`.
- **Check structure:** `atlas compile` validates the store contract, frontmatter, and required links, and checks the SGM(R) layers: schema, gist, memory and, where enabled, raw evidence.
- **Recall knowledge:** search uses `grep` by default; `atlas:ranked` enables FTS5 ranking, while `atlas:tgrep` is an advanced, limited option.
- **Work with knowledge:** initialise stores, remember experiences and decisions, manage work hubs, research landscapes, and install schema overlays.
- **Raw evidence (opt-in):** admitted `*.raw.md` captures (inline, or with Git LFS payloads) and signed receipts, prepared locally by `atlas ingest` for a trusted publisher and read through `atlas evidence`. Trust inputs are pinned by the host deployment, not by the store.
- **JDex numbering (opt-in):** Johnny.Decimal addresses, transactional `atlas mv` with redirects, and receipt-backed `atlas jdex` migrations.

Atlas includes a base schema that can be adapted to a use case. It does not prescribe a single Semantic Knowledge Organisation.

## Modules

| Module | What it does |
| --- | --- |
| Getting started | Explain first-use purpose, prerequisites, the shortest useful journey, and storage choices. |
| Help | Explain installed modules without running them. |
| Mount | Mount a store if it is missing and resolve its root. |
| Init | Create a store: shared (`atlas` branch) or a dedicated existing remote. |
| Recall | Find and answer from a store. |
| Remember | Write experiences, decisions, lessons and recipes, then compile green. |
| Work, landscape | Manage `work_id` hubs; research competitors and symbionts. |
| Schema, configure | Install or create schema overlays; inspect and configure SCHEMA 2.0 recall. |
| Migrate, memory-migrate | Relocate or rehost a store; move older stores to the current memory layers. |
| CI | Assess, install or repair the compile gate in CI. |

[`references/help/index.md`](references/help/index.md) lists every module, including the `atlas-*` helper paths.

## Install

```bash
apm marketplace add sergio-sisternes-epam/atlas-marketplace --name atlas
apm install atlas@atlas
```

## Use

After installation, invoke the skill in an agent session:

- `/atlas How can I get started?`
- `/atlas Recall what we know about <topic> from the project Atlas.`
- `/atlas Remember this decision and its source: <decision and source>.`

Atlas uses guided paths for operations such as recall, remember, schema changes, and store migration. See [`SKILL.md`](SKILL.md) for the runtime contract and path rules.

## Prerequisites

Use the APM CLI to install the package, then install the CLI's Python requirements from the installed skill directory:

```bash
python3 -m pip install -r .agents/skills/atlas/scripts/requirements.txt
```

`scripts/requirements.txt` is authoritative: `jsonschema>=4.18`, `click>=8.0` and `PyYAML>=6.0.5` (6.0.5 changed how repeated YAML merge keys combine; the Rust CLI follows it). The APM manifest (`apm.yml`) currently declares only `jsonschema>=4.0` and `click>=8.0`. The CLI imports PyYAML at start-up, so no command runs without it. Git is needed to create shared or dedicated stores, mount, publish and ingest; Git LFS only for stores that enable raw evidence with LFS payloads.

## Related

- [Atlas marketplace](https://github.com/sergio-sisternes-epam/atlas-marketplace) — package catalogue.
- [`okf`](https://github.com/sergio-sisternes-epam/okf) — format authority and separate dependency.
- [`atlas-atlas`](https://github.com/sergio-sisternes-epam/atlas-atlas) — companion process-memory store.
- [`discuss`](https://github.com/sergio-sisternes-epam/discuss) — optional companion discussion skill.
- [`SKILL.md`](SKILL.md) — runtime behaviour and module paths.

## Migrate / upgrade

Store relocation and rehosting guidance is in [`references/paths/migrate.md`](references/paths/migrate.md). Document-era or pre-beta memory migrations are covered by [`references/paths/memory-migrate.md`](references/paths/memory-migrate.md).

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for setup, validation, and release guidance. Report vulnerabilities through a [private GitHub security advisory](https://github.com/sergio-sisternes-epam/atlas/security/advisories/new).

## Licence

Atlas is licensed under the [Apache License 2.0](LICENSE), Copyright 2026 Sergio Sisternes. The separately distributed `okf` dependency remains under its own Apache-2.0 licence and notice.

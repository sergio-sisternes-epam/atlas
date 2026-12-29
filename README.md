# Atlas

![Atlas](docs/atlas-banner.jpg)

**Agents forget. Atlas remembers — in Git.**

Atlas is a distributed Semantic Knowledge Network built from technologies LLMs already know, **Git** and **Markdown**, with a store contract and a deterministic CLI that keep agents inside pre-defined, extensible domains. Agents write the pages, `atlas compile` decides whether the store is green, and `atlas recall` finds what the store already knows. Every answer traces back to a file and a commit and, when raw evidence is enabled, to a hashed quote of the original source.

[Install](https://sergio-sisternes-epam.github.io/atlas/getting-started/install/) · [Quickstart](https://sergio-sisternes-epam.github.io/atlas/getting-started/quickstart/) · [Why Atlas](https://sergio-sisternes-epam.github.io/atlas/concepts/why-atlas/) · [How it works](https://sergio-sisternes-epam.github.io/atlas/concepts/how-atlas-works/) · [CLI reference](https://sergio-sisternes-epam.github.io/atlas/reference/cli/) · [Troubleshooting](https://sergio-sisternes-epam.github.io/atlas/troubleshooting/)

![Cartograph's galaxy view of an Atlas: pages drawn as stars joined by lines for their links, next to a Copilot chat that answers "What is atlas?"](docs/atlas-cartograph-galaxy.png)

*[Cartograph](https://github.com/sergio-sisternes-epam/atlas-cartograph) is the Atlas knowledge-graph viewer. This is its galaxy view: each star is a page, each line a link.*

Without Atlas, every agent session starts cold: it searches the tracker, the wiki and the pull requests again and re-derives how they connect. With Atlas, an agent spends inference **once** to write durable, linked memories, and later sessions follow those links straight to the answer ([before and after](https://sergio-sisternes-epam.github.io/atlas/getting-started/quickstart/#before-and-after-atlas)).

## Why Atlas

- **Git-native truth.** A store is an ordinary Git repository of Markdown pages with YAML frontmatter, or an isolated `atlas` branch of the repository you already have. History, review, branching and backup are plain Git. No telemetry.
- **Deterministic compile.** `atlas compile` checks the contract, frontmatter, links and layer rules, reports each finding with a stable id, and exits `0` (green), `1` (actionable warnings) or `2` (critical). CI can gate on it.
- **Deterministic recall.** `grep` by default, SQLite FTS5 (`bm25`) ranking when you opt in, and tiered Reciprocal Rank Fusion across stores. Indexes are local, derived and rebuildable — never the source of truth, never a vector database.
- **SGM(R) memory layers.** Schema, gist, memory and optional raw evidence. Each layer compresses the one below it, and compile keeps them linked; when a gist derives from a memory, compile checks that the gist's description still appears in that memory.
- **Mesh federation.** Mount several stores, address any page as `atlas://<atlas-id>/<path>`, and recall across all of them without merging them. Restricted pages are withheld from mesh results.
- **OKF interoperability.** Pages follow the [Open Knowledge Format](https://github.com/open-knowledge-format/open-knowledge-format) (OKF v0.2), a vendor-neutral Markdown and frontmatter specification. Format rules come from the separate `okf` skill.
- **Agent-operable.** Atlas installs as an APM skill. `SKILL.md` routes every intent to one guided path, and a write counts as stored only when compile exits `0`.
- **Extensible.** Schema overlays add your own page types and templates; domain skills teach agents how to use them.
- **Opt-in raw evidence and JDex.** Keep immutable source captures with signed receipts and hashed quotes, and organise stores with Johnny.Decimal addresses and redirect-preserving moves.

Atlas is a storage and knowledge-organisation substrate, not a system of record, a closed ontology or an automatic author: agents write, Atlas checks.

## 60-second quickstart

You need the APM CLI 0.30.0 or newer, Python 3.10 or newer and Git (plus Git LFS only for raw-evidence payloads). Run everything from the root of a Git project whose `origin` you can push to.

```bash
# 1. Install the skill (APM also installs its okf dependency)
apm marketplace add sergio-sisternes-epam/atlas-marketplace --name atlas
apm install atlas@atlas

# 2. Define the atlas shorthand and install the CLI's Python requirements
ATLAS_SKILL="$PWD/.agents/skills/atlas"
atlas() { python3 "$ATLAS_SKILL/scripts/atlas.py" "$@"; }
python3 -m pip install -r "$ATLAS_SKILL/scripts/requirements.txt"
atlas --version

# 3. Create a shared store on this repository's atlas branch
atlas store init --json
store="$(atlas resolve github.com/example-org/example-project)"   # replace with the "id" printed above

# 4. Gate it, then search it ("${store:?}" refuses to run a command if the store was not resolved)
atlas compile --root "${store:?}"                      # 0 green · 1 actionable warnings · 2 critical
atlas recall run "release gates" --root "${store:?}"   # grep by default; add --engine bm25 for FTS5 ranking
```

- `.agents/skills/atlas` is where the `agent-skills` target puts the skill; point `ATLAS_SKILL` at your target's skill folder if it differs. Both definitions last for the current shell.
- `scripts/requirements.txt` is the authoritative dependency list (`jsonschema>=4.18`, `click>=8.0`, `PyYAML>=6.0.5`). `apm.yml` declares only part of it, and the CLI does not start without PyYAML.
- `atlas store init` derives the store id from `origin`, creates and pushes an orphan `atlas` branch, mounts it at `.atlas/<id>/` and writes `CONTRACT.json`, `index.md`, `log.md` and templates. For a separate repository that already exists, use `atlas store init --strategy dedicated --remote <url>`; Atlas never creates the host repository.

Next, write a memory, distil a gist, cue a schema and watch compile catch drift in the full [Quickstart](https://sergio-sisternes-epam.github.io/atlas/getting-started/quickstart/). A fresh store has no pages yet, so its first compile is green and its first recall prints `no hits`.

### Or just ask your agent

```text
/atlas How can I get started?
/atlas Recall what we know about <topic> from the project Atlas.
/atlas Remember this decision and its source: <decision and source>.
```

See [Use Atlas from an agent](https://sergio-sisternes-epam.github.io/atlas/getting-started/agent-sessions/) for activation cards and worked scenarios.

## Modules

`SKILL.md` is a router: for each intent the agent loads one guided module from [`references/paths/`](references/paths/) before it acts. The CLI verbs are tools used inside these modules.

| Module | What it does |
| --- | --- |
| Getting started | Explain first-use purpose, prerequisites, the shortest useful journey and storage choices. |
| Help | Explain installed modules without running them. |
| Mount | Mount a store if it is missing and resolve its root. |
| Init | Create a store: shared (`atlas` branch) or a dedicated existing remote. |
| Recall | Find and answer from a store. |
| Remember | Write experiences, decisions, lessons and recipes, then compile green. |
| Work, landscape | Manage `work_id` hubs; research competitors and symbionts. |
| Schema, configure | Install or create schema overlays; inspect and configure recall. |
| Migrate, memory-migrate | Relocate or rehost a store; assess and apply memory-model batches. |
| CI | Assess, install or repair the compile gate in CI. |

[`references/help/index.md`](references/help/index.md) lists every module, including the `atlas-memorise`, `atlas-recall`, `atlas-forget` and `atlas-optimise` helpers.

## Core concepts

### SGM(R): schema, gist, memory, raw

SGM(R) is a knowledge compression model. Writing climbs up: a memory records what happened, a gist distils one claim from it, and a schema cues the gists of its folder. Recall walks down from the folder's `index.md` and stops as soon as the level in hand answers.

```text
release/
├── index.md                       cue list: points readers at the schema
├── release.schema.md              S  schema   lists the folder's gists           (kind: related)
├── pin-cli-version.gist.md        G  gist     one claim distilled from a memory  (kind: derived_from)
├── pin-cli-version.memory.md      M  memory   the durable, human-readable record
└── YYYY-MM-DD-slug-hash8.raw.md   R  raw      optional, immutable source capture
```

Compile enforces the links: every gist is listed by a schema in its folder, every schema is cued by its folder's `index.md`, and, when a gist has a non-empty `description` and `derived_from` parents of `type: memory`, that description must still appear in at least one of them. Parents of other types, such as decisions or experiences, are not text-checked. Read [SGM(R) memory layers](https://sergio-sisternes-epam.github.io/atlas/concepts/memory-layers/).

### The rest, in brief

| Concept | What it is | Go deeper |
| --- | --- | --- |
| `CONTRACT.json` | The one file at a store's root that defines a valid store: structure, compile checks, templates per type, memory layers, query defaults and opt-in `capabilities`. Agents change it through `atlas schema`, never by hand-editing. | [Store contract](https://sergio-sisternes-epam.github.io/atlas/concepts/store-contract/) |
| Compile | `atlas compile` (an alias of `atlas validate`) runs the hard gate and refreshes derived recall data. The shipped GitHub Actions gate runs it on every pull request and push with a pinned CLI. | [Compile and recall](https://sergio-sisternes-epam.github.io/atlas/concepts/compile-and-recall/), [CI gate](https://sergio-sisternes-epam.github.io/atlas/guides/ci-compile-gate/) |
| Recall | `atlas recall run` with filter tokens such as `type:`, `status:` and `work_id:`. Structural questions use `atlas graph nodes\|edges\|neighbours`. If eligibility cannot be established, recall exits `2` rather than searching unfiltered. | [atlas recall](https://sergio-sisternes-epam.github.io/atlas/reference/cli/recall/) |
| Mesh | `atlas-mesh.json` lists the stores a project mounts. `atlas recall run --scope mesh` searches each member with its own engine and index and fuses the results; no shared index is built. Mesh views withhold `sensitivity: restricted` pages (a surfacing rule, not access control). | [Mesh and privacy](https://sergio-sisternes-epam.github.io/atlas/concepts/mesh-and-privacy/), [Recall across a mesh](https://sergio-sisternes-epam.github.io/atlas/guides/federated-recall/) |
| Raw evidence | Opt-in `capabilities.raw`: immutable `*.raw.md` envelopes, Git LFS payloads and signed admission receipts. Memories cite exact spans through hashed selectors computed by tooling, never by a model. `atlas ingest` prepares captures, `atlas evidence` reads them back, and raw never answers ordinary recall. | [Raw evidence](https://sergio-sisternes-epam.github.io/atlas/concepts/raw-evidence/), [Capture evidence](https://sergio-sisternes-epam.github.io/atlas/guides/capture-evidence/) |
| JDex | Opt-in `capabilities.jdex`: Johnny.Decimal addresses such as `10 Projects/10.11 Payments API`, owned by a registry, with transactional `atlas mv` and redirects, and receipt-backed `atlas jdex migrate`. Fleet policy can require it for managed stores. | [JDex numbering](https://sergio-sisternes-epam.github.io/atlas/concepts/jdex/), [Fleet policy](https://sergio-sisternes-epam.github.io/atlas/concepts/fleet-policy/) |
| Extensibility | Overlays under `schema.d/` add page types, templates and claimed folders without redefining core types. | [Extensibility](https://sergio-sisternes-epam.github.io/atlas/concepts/extensibility/) |

## Experimental native CLI

The Python CLI is the default and the reference. The repository also contains `atlas-rs`, an experimental native port under [`rust/`](rust/README.md) that accepts the same commands and is checked against the Python CLI by a parity suite; [`rust/PARITY.md`](rust/PARITY.md) tracks every command. Nothing routes to it unless you opt in. In a clone of this repository, with Rust 1.89 or newer:

```bash
cargo build --manifest-path rust/Cargo.toml --release
export ATLAS_CLI_ENGINE=rust     # or parallel: run both engines, return the Python result
python3 scripts/atlas.py --version
unset ATLAS_CLI_ENGINE           # back to the Python CLI
```

For an installed skill, point `ATLAS_RUST_BIN` at the binary or, for a release that carries native binaries, install one with `scripts/install_rust_binary.py`, which checks it against `SHA256SUMS`. See [the experimental native CLI](https://sergio-sisternes-epam.github.io/atlas/getting-started/install/#optional-the-experimental-native-cli).

## Documentation

The documentation is an Astro Starlight site whose source lives in [`.apm/docs/`](.apm/docs/), so it never ships to consumers. The documentation links in this README open the published site; you can also [run it locally](https://sergio-sisternes-epam.github.io/atlas/project/contributing/#run-it-locally).

| Section | Pages |
| --- | --- |
| Start | [Install](https://sergio-sisternes-epam.github.io/atlas/getting-started/install/) · [Quickstart](https://sergio-sisternes-epam.github.io/atlas/getting-started/quickstart/) · [Use Atlas from an agent](https://sergio-sisternes-epam.github.io/atlas/getting-started/agent-sessions/) |
| Guides | [Author knowledge](https://sergio-sisternes-epam.github.io/atlas/guides/author-knowledge/) · [Organise stores](https://sergio-sisternes-epam.github.io/atlas/guides/organise-stores/) · [Optimise a store](https://sergio-sisternes-epam.github.io/atlas/guides/optimise-a-store/) · [Migrate to JDex](https://sergio-sisternes-epam.github.io/atlas/guides/jdex-migration/) · [Upgrade a store](https://sergio-sisternes-epam.github.io/atlas/guides/upgrade-a-store/) · [Agent integration](https://sergio-sisternes-epam.github.io/atlas/guides/agent-integration/) |
| Reference | [CLI](https://sergio-sisternes-epam.github.io/atlas/reference/cli/) · [CONTRACT.json](https://sergio-sisternes-epam.github.io/atlas/reference/contract/) · [atlas-mesh.json](https://sergio-sisternes-epam.github.io/atlas/reference/atlas-mesh-json/) · [Diagnostics](https://sergio-sisternes-epam.github.io/atlas/reference/diagnostics/) · [Exit codes](https://sergio-sisternes-epam.github.io/atlas/reference/exit-codes/) |

## Related

- [Atlas marketplace](https://github.com/sergio-sisternes-epam/atlas-marketplace) — the package catalogue.
- [`okf`](https://github.com/sergio-sisternes-epam/okf) — the Open Knowledge Format authority, installed alongside Atlas.
- [`atlas-atlas`](https://github.com/sergio-sisternes-epam/atlas-atlas) — the companion store that holds knowledge about Atlas itself.
- [`discuss`](https://github.com/sergio-sisternes-epam/discuss) — optional companion discussion skill.
- [`atlas-cartograph`](https://github.com/sergio-sisternes-epam/atlas-cartograph) — the knowledge-graph viewer for the GitHub Copilot App, shown above.

## Contributing

Contributions are welcome. Read [`CONTRIBUTING.md`](CONTRIBUTING.md) first: external substantive work starts from a linked issue, and a human approves the scope before an agent implements a change. Validate locally with:

```bash
python3 -m pip install -r scripts/requirements.txt
python3 scripts/run_tests.py
python3 scripts/release_readiness.py
```

Report vulnerabilities through a [private GitHub security advisory](https://github.com/sergio-sisternes-epam/atlas/security/advisories/new), not a public issue.

## Licence

Atlas is licensed under the [Apache License 2.0](LICENSE), Copyright 2026 Sergio Sisternes; attributions are in [`NOTICE`](NOTICE). It builds on the [Open Knowledge Format](https://github.com/open-knowledge-format/open-knowledge-format), Andrej Karpathy's [LLM Wiki](https://gist.github.com/karpathy/442a6bf555914893e9891c11519de94f) pattern and [Johnny.Decimal](https://johnnydecimal.com/) — specifications and patterns, not copied code. The separately distributed `okf` skill keeps its own Apache-2.0 licence and notice. See [Licence and credits](https://sergio-sisternes-epam.github.io/atlas/project/licence-and-credits/).

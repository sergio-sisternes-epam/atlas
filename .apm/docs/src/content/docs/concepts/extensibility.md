---
title: Extensibility
description: Define custom page types, install schema overlays and explore public domain skills, tools and dedicated Atlas stores.
---

Like a database, Atlas lets you define a schema for your domain and then
populate it with structured data. The records are Markdown pages, their
fields are YAML frontmatter and their relationships are links. Whatever you
model, Git keeps the history, `atlas compile` checks the rules and
`atlas recall` finds the records.

## Define a domain

Suppose you need to find the runbook for a failed job and see who maintains
it. A **schema overlay** can add a `runbook` page type with a required `owner`
field and a template for recovery steps. A **domain skill** teaches an agent
when to create that page, how to link it to the job and how to keep it up to
date. You can reuse the same overlay and skill across independent stores.

An overlay extends the [store contract](/atlas/concepts/store-contract/).
It can add page types, templates and claimed folders. It cannot redefine a
core type such as `memory`, `gist`, `schema` or `decision`, and it cannot set
core contract keys such as `atlas_id`, `compile`, `structure` or `recall`.
Compile reports either as a critical finding (`overlay_core_type` or
`overlay_core_clash`). An overlay is distinct from a `*.schema.md` page,
which helps readers find knowledge in the
[SGM(R) layers](/atlas/concepts/memory-layers/).

## Install an overlay

Installing a package with APM makes its files available to the project.
It does **not** change any store. For example, after adding the
[Atlas marketplace](/atlas/getting-started/install/#install-the-package), install the task
skill and apply its `task-list` type to one mounted store. Run this from the
project root with the [`atlas` shorthand](/atlas/getting-started/install/#a-shorter-command):

```bash
apm install atlas-tasks@atlas
store="$(atlas resolve github.com/example-org/example-atlas)" && test -n "$store" &&
  atlas schema install apm_modules/sergio-sisternes-epam/atlas-tasks/contributions/atlas-tasks --root "$store" &&
  atlas compile --root "$store"
```

Replace the example ID with your store's ID. The `&&` chain stops if
`atlas resolve` fails or prints nothing. Without it, an empty `--root ""`
would point `schema install` at the current directory instead of the store.

The CLI writes the overlay and its receipt under `schema.d/` and copies any
new type templates. Compile checks the combined contract for clashes and
validates the pages against it.

To define your own types, author `SCHEMA.overlay.json` **outside the store**
and pass the file or its directory to `atlas schema install`. Never edit
`CONTRACT.json` or `schema.d/` by hand. See the
[worked runbook example](/atlas/guides/author-knowledge/#step-8-add-your-own-type-with-a-schema-overlay)
and the [schema commands](/atlas/reference/cli/schema/).

## Public catalogue

These projects illustrate different ways to extend or work with Atlas.
Not every skill needs a store or ships an overlay.

| Package or tool | What it does |
| --- | --- |
| [atlas-tasks](https://github.com/sergio-sisternes-epam/atlas-tasks) | Keeps tasks alongside related knowledge, organises them into lists and uses dependency links to identify blocked work. |
| [atlas-people](https://github.com/sergio-sisternes-epam/atlas-people) | Records and queries person pages and typed relationships in a store you confirm. |
| [atlas-cartograph](https://github.com/sergio-sisternes-epam/atlas-cartograph) | Visualises the knowledge graph in the GitHub Copilot App. Search across open stores, preview pages and follow declared links. |
| [okf](https://github.com/sergio-sisternes-epam/okf) | Provides the Open Knowledge Format v0.2 rules, validator and procedures for importing and exporting portable bundles. |
| [discuss](https://github.com/sergio-sisternes-epam/discuss) | Maintains a discussion as an Atlas graph so you can revisit ideas and find gaps in the argument. |
| [autogenesis](https://github.com/sergio-sisternes-epam/autogenesis) | Uses experience recorded in Atlas to design and review agent skills, then implements approved plans. |
| [think](https://github.com/sergio-sisternes-epam/think) | Bundles three skills to capture ideas, question assumptions and challenge claims with evidence. Atlas is optional. |
| [skills-cocina-esp](https://github.com/sergio-sisternes-epam/skills-cocina-esp) | A collection of Spanish-language cooking skills covering techniques, recipes, menu planning, ingredients and substitutions. |
| [atlas-marketplace](https://github.com/sergio-sisternes-epam/atlas-marketplace) | The public APM registry for Atlas packages and their dependencies. It indexes packages rather than hosting their source. |

## Public dedicated stores

[okf-atlas](https://github.com/sergio-sisternes-epam/okf-atlas) holds process
memory for OKF. [atlas-atlas](https://github.com/sergio-sisternes-epam/atlas-atlas)
holds knowledge for the Atlas skill itself. Both are Git repositories with
the store at the repository root. [Mount a store](/atlas/guides/organise-stores/)
to read its knowledge; install a package to get its tools.

## Sources

- `references/paths/schema.md`
- `scripts/atlas_cli/commands/schema_cmd.py`
- `scripts/atlas_cli/commands/resolve.py`
- `scripts/atlas_cli/core/overlay.py`
- The public READMEs linked above

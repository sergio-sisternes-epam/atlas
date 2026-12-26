---
title: Reference
description: Look-up tables for the Atlas CLI, diagnostics, exit codes, environment, contract files, page types and on-disk layout.
---

The reference section is for looking things up. The concept pages explain *why* Atlas works the way it does, and the guides walk through tasks. The pages here describe what the code accepts, emits and writes, and each page lists the source files it was written from in `scripts/atlas_cli/` and `references/`. Opt-in capabilities, such as raw evidence and JDex, are marked as opt-in on the pages that describe them. `atlas init` writes the store contract as `CONTRACT.json`, and the locked contract schemas live under `references/contracts/`. Atlas also reads some legacy contract shapes; they are covered in the [upgrade guide](/atlas/guides/upgrade-a-store/#accepted-contract-shapes).

:::note
Examples write `atlas COMMAND`, which is short for `python3 "$ATLAS_SKILL/scripts/atlas.py" COMMAND`. [A shorter command](/atlas/getting-started/install/#a-shorter-command) defines it, and the [CLI conventions page](/atlas/reference/cli/) covers the options that commands share.
:::

## Pages in this section

| Page | What it covers |
|---|---|
| [CLI reference](/atlas/reference/cli/) | One page per command group, covering its options, arguments and defaults. Start with the conventions page, then go to a command, for example [atlas compile](/atlas/reference/cli/compile/) or [atlas mv](/atlas/reference/cli/mv/). |
| [Diagnostics](/atlas/reference/diagnostics/) | Finding and refusal codes grouped by the code that emits them, with severity and fix. This includes the compile finding ids, the memory-layer ladder, `RAW-*`, `SELECTOR-*`, `REDIRECT-*`, `JDEX-*` with the `JD` checker codes, `PLAN-*` migration blockers, `ADM-*` admission codes, `atlas memory-migrate` refusals, and mesh resolver reasons. |
| [Exit codes](/atlas/reference/exit-codes/) | Exit-code tables for each command, with separate tables where a mode changes the meaning, and notes on what a command may already have written when it fails. This includes the standalone `scripts/atlas_optimise.py plan` and `apply`. |
| [Environment variables](/atlas/reference/environment/) | The environment variables the CLI reads, with their defaults, plus the per-user files under `XDG_CONFIG_HOME` and `XDG_STATE_HOME`. |
| [CONTRACT.json](/atlas/reference/contract/) | The store contract file: what each key that `atlas init` writes means, `page_contract`, the optional `capabilities` block (`raw`, `jdex`), the readers-first restamp rule, SCHEMA 1.0 and 2.0, and `schema.d/` overlays. |
| [atlas-mesh.json](/atlas/reference/atlas-mesh-json/) | The project-side mesh file: store rows, `strategy`, `mesh_member`, the `recall` and `graph` blocks, member statuses, and the canonical `atlas://` URI grammar. |
| [Page types and frontmatter](/atlas/reference/page-types/) | The recommended page types, the frontmatter each template carries, `origin` and `sensitivity`, `relates_to` kinds, raw `derived_from` edge selectors, and the `work_id` rule. |
| [Files and layout](/atlas/reference/files-and-layout/) | The files and directories Atlas reads or writes, at store, project and user level. |
| [Host deployment and trust](/atlas/reference/deployment/) | The host-owned `deployment.json` that pins the raw admission command, the JDex checker, receipt signers and per-store grants. |

## How to read the tables

- **Severity** is `critical`, `warning` or `info`. A critical finding makes `atlas compile` exit 2. A *blocking* warning makes it exit 1. A *non-blocking* warning is reported, but compile still exits 0. The [diagnostics page](/atlas/reference/diagnostics/#finding-shape-and-exit-status) lists the non-blocking warning ids.
- **Store-relative paths** are POSIX paths below the store root, which is the directory holding the store contract. **Project-relative paths** are below the consuming repository, which is the directory holding `atlas-mesh.json` or `.git`.
- In sample output, `<store>` stands in for the store root path.

## Related pages

- [How Atlas works](/atlas/concepts/how-atlas-works/) gives the end-to-end picture.
- [Store contract](/atlas/concepts/store-contract/) explains why the contract is shaped the way it is.
- [Troubleshooting](/atlas/troubleshooting/) starts from a symptom.

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/__init__.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/core/paths.py`
- `scripts/atlas_cli/core/schema.py`
- `references/contracts/` (the locked store contract)
- `CHANGELOG.md`

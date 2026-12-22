---
title: Reference
description: Look-up tables for the Atlas CLI, diagnostics, exit codes, environment, contract files, page types and on-disk layout.
---

The reference section is for looking things up. The concept pages explain *why* Atlas works the way it does, and the guides walk through tasks. The pages here list *exactly* what the code accepts, emits and writes. Every table is checked against the source in `scripts/atlas_cli/` and `references/`. Opt-in capabilities, such as raw evidence and JDex, are marked as opt-in on the pages that describe them. The store contract is `CONTRACT.json`, locked under `references/contracts/`.

:::note
Examples write `atlas <verb>`, which is short for `python3 <atlas-skill>/scripts/atlas.py <verb>`. The [CLI conventions page](/atlas/reference/cli/) explains the shorthand.
:::

## Pages in this section

| Page | What it covers |
|---|---|
| [CLI reference](/atlas/reference/cli/) | One page per command group, covering every option, argument and default. Start with the conventions page, then go to a command, for example [atlas compile](/atlas/reference/cli/compile/) or [atlas mv](/atlas/reference/cli/mv/). |
| [Diagnostics](/atlas/reference/diagnostics/) | Every finding and refusal code Atlas emits, grouped by family, with its severity. This includes the compile finding ids, the memory-layer ladder, `RAW-*`, `SELECTOR-*`, `REDIRECT-*`, `JDEX-*` with the `JD` checker codes, `PLAN-*` migration blockers, `ADM-*` admission codes, and mesh resolver reasons. |
| [Exit codes](/atlas/reference/exit-codes/) | Exit-code tables for each command. This includes the standalone `scripts/atlas_optimise.py plan` and `apply`. |
| [Environment variables](/atlas/reference/environment/) | Every environment variable the CLI reads, with its default, plus the per-user files under `XDG_CONFIG_HOME` and `XDG_STATE_HOME`. |
| [CONTRACT.json](/atlas/reference/contract/) | The store contract file: what each key that `atlas init` writes means, `page_contract`, the optional `capabilities` block (`raw`, `jdex`), the readers-first restamp rule, SCHEMA 1.0 and 2.0, and `schema.d/` overlays. |
| [atlas-mesh.json](/atlas/reference/atlas-mesh-json/) | The project-side mesh file: store rows, `strategy`, `mesh_member`, the `recall` and `graph` blocks, member statuses, and the canonical `atlas://` URI grammar. |
| [Page types and frontmatter](/atlas/reference/page-types/) | The recommended page types, the frontmatter each template carries, `origin` and `sensitivity`, `relates_to` kinds, raw `derived_from` edge selectors, and the `work_id` rule. |
| [Files and layout](/atlas/reference/files-and-layout/) | Every file and directory Atlas reads or writes, at store, project and user level. |

## How to read the tables

- **Severity** is `critical`, `warning` or `info`. A critical finding makes `atlas compile` exit 2. A *blocking* warning makes it exit 1. A *non-blocking* warning is reported, but compile still exits 0. The [diagnostics page](/atlas/reference/diagnostics/) marks every non-blocking warning.
- **Store-relative paths** are POSIX paths below the store root, which is the directory holding `CONTRACT.json`. **Project-relative paths** are below the consuming repository, which is the directory holding `atlas-mesh.json` or `.git`.
- `<store>` stands for a store root in real command output.

## Related pages

- [How Atlas works](/atlas/concepts/how-atlas-works/) gives the end-to-end picture.
- [Store contract](/atlas/concepts/store-contract/) explains why the contract is shaped the way it is.
- [Troubleshooting](/atlas/troubleshooting/) starts from a symptom.

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/__init__.py`
- `scripts/atlas_cli/commands/validate.py`
- `references/contracts/` (the locked store contract)
- `CHANGELOG.md`

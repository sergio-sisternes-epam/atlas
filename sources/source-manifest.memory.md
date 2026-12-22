---
type: "memory"
title: "Source traceability manifest (commit, PR stack, paths)"
created: "2026-12-22"
description: "Every map in this store is pinned to source commit aa2177163476fce17dce9419290bd0ff9d484a04 of the public Atlas repository, on the PR #84 -> #85 -> #86 stack."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: requirements/pr86-rust-cli-coexistence-and-release.md
    kind: related
  - path: commands/command-map.memory.md
    kind: related
  - path: modules/module-pairs.memory.md
    kind: related
  - path: parity/parity-suite.memory.md
    kind: related
---

# Source traceability manifest

Every map in this store is pinned to source commit aa2177163476fce17dce9419290bd0ff9d484a04 of the public Atlas repository, on the PR #84 -> #85 -> #86 stack.

## Pinned source

| Field | Value |
| --- | --- |
| Repository | `sergio-sisternes-epam/atlas` (public) |
| Commit | `aa2177163476fce17dce9419290bd0ff9d484a04` |
| Branch | `feat/v0.15.0-rust-cli` |
| PR stack | #84 `feat/v0.15.0-sgmr-raw-and-jdex` -> `main`; #85 `feat/v0.15.0-astro-docs` -> #84; #86 `feat/v0.15.0-rust-cli` -> #85 |
| Package version | `0.14.2` in `apm.yml`, `SKILL.md`, `scripts/atlas_cli/__init__.py`, `rust/Cargo.toml` (not bumped to 0.15.0) |
| Python CLI | `scripts/atlas.py` -> `scripts/atlas_cli/cli.py` (Click 8.1.8 in CI) |
| Rust CLI | `rust/` crate `atlas-rs`, entry `rust/src/main.rs` |
| Parity contract | `rust/PARITY.md`, `scripts/test_rust_parity.py` |
| Locked store contract | `references/contracts/0.14.0/CONTRACT.json` (revision `ws1-r2`) |

## Machine-readable index

[manifest.json](manifest.json) holds the same data in a form you can query. It has one
record per CLI command (Click declaration line, Python entry point, Rust entry point,
Rust dispatch line, parity-case count, requirement IDs) and one record per
module pair. It also holds reverse indexes for backtracking:
`python_file_to_commands`, `rust_file_to_commands` and `requirement_to_commands`.

## How to backtrack

- **Requirement -> code**: find the requirement ID (for example `R84-EVD`) in
  `requirements/`, then look it up in `reverse_index.requirement_to_commands`, then
  in [the command map](../commands/command-map.memory.md).
- **Python path -> Rust path**: use `reverse_index.python_file_to_commands`, or the
  [module pairs](../modules/module-pairs.memory.md) table.
- **Behaviour -> test**: the command map names each command's parity-case
  prefix; [the parity suite ledger](../parity/parity-suite.memory.md) counts them.
- **Divergence -> code**: [known divergences](../parity/known-divergences.memory.md)
  names the module responsible for each difference.

## Line references

Line numbers come from a scan of the commit above. They refer to the line of the
`def` / `fn` / `@main.command` declaration. If the source moves, regenerate
from the same scan rather than editing numbers by hand.

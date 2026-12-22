# Atlas project memory: SGM(R) Python-to-Rust traceability map

A public, operator-neutral project memory for the Atlas v0.15.0 native CLI port. It
records traceability between the Python CLI (`scripts/atlas_cli/`) and the
Rust CLI (`rust/`, binary `atlas-rs`), pinned to commit `aa21771`.

## Folder schemas

- [Sources](sources/sources.schema.md): pinned upstream revision and machine-readable manifest.
- [Requirements](requirements/requirements.schema.md): Pillar 1, PR #84-#86 decisions and requirement IDs.
- [Commands](commands/commands.schema.md): Pillar 2, CLI leaf-command map.
- [Modules](modules/modules.schema.md): Pillar 2, module pairs and concern map.
- [Parity](parity/parity.schema.md): Pillar 3, behaviour evidence and divergence ledger.

## Navigating

Start from a requirement ID, a command, a Python path or a Rust path. Then use the
folder schema above, or `sources/manifest.json` (reverse indexes), to reach the
other three.

Validate with either engine: `python3 scripts/atlas.py validate --root .` or `atlas-rs validate --root .`.

---
type: "schema"
title: "Schema: CLI command map"
created: "2026-12-22"
description: "Owns the gist for the command-by-command Python to Rust map (Pillar 2, command axis)."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: commands/command-map.gist.md
    kind: related
  - path: index.md
    kind: related
---

# Schema: commands

Pillar 2, command axis. One table row per CLI leaf command, which you can read
in either direction (Python handler -> Rust handler, or Rust `dispatch` arm ->
Click declaration).

## Content

- Process entry points and the engine selector.
- The full leaf-command table with parity prefixes and requirement IDs.

## Provenance

Generated from `scripts/atlas_cli/cli.py` decorators and `rust/src/commands/mod.rs` match arms at the pinned commit.

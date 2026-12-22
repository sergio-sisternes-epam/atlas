---
type: "gist"
title: "Gist: command map coverage"
created: "2026-12-22"
description: "All 46 Click leaf commands of scripts/atlas_cli/cli.py map one-to-one to a native handler routed by rust/src/commands/mod.rs dispatch; none falls through to not_implemented."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: commands/command-map.memory.md
    kind: derived_from
---

# Gist: command map coverage

## Content

All 46 Click leaf commands of scripts/atlas_cli/cli.py map one-to-one to a native handler routed by rust/src/commands/mod.rs dispatch; none falls through to not_implemented.

Each row gives the Click declaration line, the Python handler, the Rust handler, the dispatch line, the parity prefix and count, and the requirement IDs.

## Provenance

Derived from [command-map.memory.md](command-map.memory.md) at source commit `aa21771`.

---
type: "gist"
title: "Gist: module pair coverage"
created: "2026-12-22"
description: "Every Python module under scripts/atlas_cli/core, core/drivers and commands has a same-named Rust module under rust/src; 20 extra Rust files carry the CLI front end, Python-compatible serialisation and split-out helpers."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: modules/module-pairs.memory.md
    kind: derived_from
---

# Gist: module pair coverage

## Content

Every Python module under scripts/atlas_cli/core, core/drivers and commands has a same-named Rust module under rust/src; 20 extra Rust files carry the CLI front end, Python-compatible serialisation and split-out helpers.

Use the pair table to jump between a Python module and its Rust port. The Rust-only list explains files with no Python twin.

## Provenance

Derived from [module-pairs.memory.md](module-pairs.memory.md) at source commit `aa21771`.

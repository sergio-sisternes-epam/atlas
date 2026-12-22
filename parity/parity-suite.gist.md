---
type: "gist"
title: "Gist: parity suite totals"
created: "2026-12-22"
description: "The parity suite scripts/test_rust_parity.py has 309 tests: 296 generated Python-vs-Rust parity cases plus 13 launcher tests; all 309 passed when re-run at the pinned commit."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: parity/parity-suite.memory.md
    kind: derived_from
---

# Gist: parity suite totals

## Content

The parity suite scripts/test_rust_parity.py has 309 tests: 296 generated Python-vs-Rust parity cases plus 13 launcher tests; all 309 passed when re-run at the pinned commit.

Every case compares exit code, stdout or JSON, exact stderr and the filesystem tree after normalisation.

## Provenance

Derived from [parity-suite.memory.md](parity-suite.memory.md) at source commit `aa21771`.

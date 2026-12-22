---
type: "schema"
title: "Schema: behaviour, parity and divergence ledger"
created: "2026-12-22"
description: "Owns the gists for the parity suite, Rust unit tests, replay harness and divergence ledger (Pillar 3)."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: parity/parity-suite.gist.md
    kind: related
  - path: parity/rust-unit-tests.gist.md
    kind: related
  - path: parity/replay-harness.gist.md
    kind: related
  - path: parity/known-divergences.gist.md
    kind: related
  - path: index.md
    kind: related
---

# Schema: parity

Pillar 3. Evidence that the Rust engine behaves like the Python reference,
how comparisons are normalised, and where the two engines are allowed to
differ.

## Content

- Parity suite composition and the observed run.
- Rust unit test inventory.
- Replay harness mechanism and normalisations.
- Known and remaining divergences, including Click-version drift.

## Provenance

`scripts/test_rust_parity.py`, `scripts/atlas_cli/experimental_rust.py`, `rust/PARITY.md` and `rust/src/**` at the pinned commit, plus local runs.

---
type: "gist"
title: "Gist: divergence ledger"
created: "2026-12-22"
description: "Known Python-vs-Rust divergences are confined to error paths, third-party error wording, volatile values, platform tables and Click-version drift; exit codes and JSON keys stay equal."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: parity/known-divergences.memory.md
    kind: derived_from
---

# Gist: divergence ledger

## Content

Known Python-vs-Rust divergences are confined to error paths, third-party error wording, volatile values, platform tables and Click-version drift; exit codes and JSON keys stay equal.

KD-01..KD-10 mirror rust/PARITY.md. KD-11 records Click >= 8.2 usage-error drift, observed against Click 8.5.1.

## Provenance

Derived from [known-divergences.memory.md](known-divergences.memory.md) at source commit `aa21771`.

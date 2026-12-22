---
type: "gist"
title: "Gist: Rust unit test count"
created: "2026-12-22"
description: "The Rust crate carries 143 #[test] functions in #[cfg(test)] modules: 142 run under cargo test and 1 (pyyaml_dump differential_cases_from_env) is #[ignore] and opt-in."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: parity/rust-unit-tests.memory.md
    kind: derived_from
---

# Gist: Rust unit test count

## Content

The Rust crate carries 143 #[test] functions in #[cfg(test)] modules: 142 run under cargo test and 1 (pyyaml_dump differential_cases_from_env) is #[ignore] and opt-in.

The per-file table shows where Python-compatibility primitives are pinned below the CLI level.

## Provenance

Derived from [rust-unit-tests.memory.md](rust-unit-tests.memory.md) at source commit `aa21771`.

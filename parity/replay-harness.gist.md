---
type: "gist"
title: "Gist: replay harness and normalisations"
created: "2026-12-22"
description: "The replay harness runs existing Python CLI test invocations through ATLAS_CLI_ENGINE=parallel with ATLAS_PARALLEL_DIFF_LOG, and both it and the parity suite normalise program name, workspace paths, recent timestamps, generation ids, ULID tails and timings before comparing."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: parity/replay-harness.memory.md
    kind: derived_from
---

# Gist: replay harness and normalisations

## Content

The replay harness runs existing Python CLI test invocations through ATLAS_CLI_ENGINE=parallel with ATLAS_PARALLEL_DIFF_LOG, and both it and the parity suite normalise program name, workspace paths, recent timestamps, generation ids, ULID tails and timings before comparing.

The 635-call / 43-file replay figure is operator-reported; the normalisation table comes from code at the pinned commit.

## Provenance

Derived from [replay-harness.memory.md](replay-harness.memory.md) at source commit `aa21771`.

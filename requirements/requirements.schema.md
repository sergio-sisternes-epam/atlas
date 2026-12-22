---
type: "schema"
title: "Schema: requirements and architectural decisions (PR #84-#86)"
created: "2026-12-22"
description: "Owns the gists for the three stacked PR decision records that every code-map and parity row traces back to."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: requirements/pr84-sgmr-raw-and-jdex.gist.md
    kind: related
  - path: requirements/pr85-astro-docs-site.gist.md
    kind: related
  - path: requirements/pr86-rust-cli-coexistence-and-release.gist.md
    kind: related
  - path: index.md
    kind: related
---

# Schema: requirements

Pillar 1 of the traceability map. Each decision page defines stable requirement
IDs (`R84-*`, `R85-*`, `R86-*`). Command rows, module rows and parity entries
elsewhere in the store cite these IDs, so you can follow a link from code
back to the decision that required it.

## Content

- Store contract 0.14.0 decisions (raw primitive, admission, evidence, isolation, JDex).
- Documentation site contract.
- Native CLI coexistence, parallel run and release contract.

## Provenance

PR descriptions for #84, #85 and #86 plus the locked contract file at the pinned commit.

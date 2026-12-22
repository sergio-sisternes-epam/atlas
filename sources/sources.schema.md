---
type: "schema"
title: "Schema: source pinning and traceability manifest"
created: "2026-12-22"
description: "Owns the gists for the pinned source commit and the machine-readable traceability manifest."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: sources/source-manifest.gist.md
    kind: related
  - path: index.md
    kind: related
---

# Schema: sources

This folder pins the exact upstream revision that every other folder describes.
It also holds the machine-readable manifest (`manifest.json`), which has
forward and reverse indexes.

## Content

- One memory records the pin (repository, commit, branch, PR stack) and how to backtrack.
- One gist states the pin in one line.

## Provenance

Built from `git rev-parse HEAD`, the PR #84/#85/#86 descriptions and scans of `scripts/atlas_cli/` and `rust/src/`.

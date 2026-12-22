---
title: Changelog
description: What changed in recent Atlas releases, including the v0.15.0 draft that targets store contract 0.14.0.
---

This page summarises recent releases. The authoritative, complete history is
[`CHANGELOG.md`](https://github.com/sergio-sisternes-epam/atlas/blob/main/CHANGELOG.md)
in the repository; user-visible changes are recorded under `Unreleased` there
first. Atlas follows semantic versioning; while the package is below `1.0.0`,
patch releases carry compatible fixes and documentation, and minor releases
carry new capabilities or compatibility-breaking package or CLI contract
changes.

## Unreleased — v0.15.0 draft (store contract 0.14.0)

The package version on this line is still `0.14.2`; v0.15.0 is not yet
tagged. Every addition is opt-in.

- **SGM(R) raw primitive:** `*.raw.md` envelopes and `*.raw.blob` Git LFS
  pointers, `.gitattributes` validation, admission receipts under
  `.atlas/receipts/`, and `RAW-*` diagnostics in `atlas compile`
  (`--verify-payloads`). See [Raw evidence and provenance](/atlas/concepts/raw-evidence/).
- **`atlas ingest`**, which runs an external admission CLI fail-closed and
  verifies receipt schema, bindings and optional SSH signatures.
- **`atlas evidence`** (`show`, `selector`, `inspect`, `verify`).
- **Recall isolation:** a compile-generated eligibility manifest keeps raw
  artefacts and receipts out of every recall backend (fts5/bm25, tgrep,
  scan). See [Compile and recall](/atlas/concepts/compile-and-recall/).
- **JDex capability:** `capabilities.jdex`, `JDEX-*` diagnostics, Wave 3
  enforcement at `2027-06-01T00:00:00+02:00`, and the new-store rule from
  `2027-02-12`. See [JDex numbering](/atlas/concepts/jdex/) and
  [Fleet policy](/atlas/concepts/fleet-policy/).
- **Transactional `atlas mv`** with `.atlas/redirects.yaml`.
- **`atlas jdex migrate|compliance|check|verify|archive`.**
- **Vally eval specs** for Atlas skill routing and behaviour, including raw
  and JDex contracts, under `.apm/evals/` so they are not installed into
  consumers; CI fails if a consumer install contains them.
- Store outputs are unchanged for stores that do not opt into
  `capabilities.raw` or `capabilities.jdex`.

This documentation site is also new on this line; its sources live under
`.apm/docs/` for the same reason as the eval specs. See
[Contributing](/atlas/project/contributing/#the-documentation-site).

## 0.14.2 — 2026-12-14

- Restored `okf` as a marketplace dependency (`okf@atlas`), matching 0.13.1.
  Version 0.14.0 pinned `okf` by commit; 0.14.2 restores the marketplace
  form. No other behaviour change.

## 0.14.1 — 2026-12-03

- Fixed: a test fixture uses a non-key-shaped placeholder.

## 0.14.0 — 2026-12-02

Highlights (see the full changelog for every item):

- Navigation lines are no longer evidence for gist descriptions, and combined
  gist/schema apply operations roll back partial filesystem changes.
- Wrapped gist claims: compile and optimise match exactly after whitespace
  and common markdown normalisation.
- SGM (Schema, Gist, Memory) index-cue guidance and memory-page recall receipt
  rules. New stores default `compile.structure.mode` to `off`; opt-in `warn`
  or `error` checks copied memory prose in schema cues.
- `atlas index show|status|build` in mesh mode no longer invent a store:
  `show` without `--store` at a multi-store project root exits `2` with
  `code: store_required`; a `--root` that does not exist exits `2` with
  `code: root_not_found`.

## Sources

`CHANGELOG.md`, `CONTRIBUTING.md`, `apm.yml`

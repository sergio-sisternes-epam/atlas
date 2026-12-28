---
title: Changelog
description: What changed in recent Atlas releases, including v0.15.0, which targets store contract 0.14.0.
---

This page summarises recent releases. The authoritative, complete history is
[`CHANGELOG.md`](https://github.com/sergio-sisternes-epam/atlas/blob/main/CHANGELOG.md)
in the repository; user-visible changes are recorded under `Unreleased` there
first. Atlas follows semantic versioning; while the package is below `1.0.0`,
patch releases carry compatible fixes and documentation, and minor releases
carry new capabilities or compatibility-breaking package or CLI contract
changes.

## 0.15.0 — 2026-12-28 (store contract 0.14.0)

The CLI, the APM package and `SKILL.md` report `0.15.0`
(`atlas, version 0.15.0`), and the shipped CI caller pins `v0.15.0` (see
[CI compile gate](/atlas/guides/ci-compile-gate/)).

- **SGM(R) raw primitive:** `*.raw.md` envelopes and `*.raw.blob` Git LFS
  pointers, `.gitattributes` validation, admission receipts under
  `.atlas/receipts/`, and `RAW-*` diagnostics in `atlas compile`
  (`--verify-payloads`). See [Raw evidence and provenance](/atlas/concepts/raw-evidence/).
- **`atlas ingest` and `atlas evidence`** with deployment-pinned admission,
  mandatory trusted receipt signatures, store-specific access for restricted
  evidence and bounded passage reads. The host deployment configuration
  (`deployment.json`) pins the admission command, the JDex checker, the
  receipt host and the allowed signers; see
  [Host deployment and trust](/atlas/reference/deployment/).
- **Atomic local ingest:** `atlas ingest` prepares the complete raw, memory,
  gist and schema chain in a private sibling checkout, swaps it in atomically
  and hands it to a trusted publisher (`awaiting_trusted_publisher`,
  `remote_published: false`). It never pushes.
- **Recall isolation:** raw evidence and staging are excluded before indexing
  or searching (FTS5, tgrep, scan and nanograph). Recall redacts raw paths in
  titles, snippets and relation previews, recognises whole paths with spaces,
  cuts snippets after redaction and exits `2` when eligibility cannot be
  established. See [Compile and recall](/atlas/concepts/compile-and-recall/).
- **SCHEMA 1.x pages** keep legacy frontmatter parsing, but a YAML spelling of
  `type: raw` or `sensitivity: restricted` still classifies the page.
- **JDex capability:** `capabilities.jdex`, `JDEX-*` diagnostics, the
  deployment-pinned official JDex checker `0.1.1`, Wave 3 enforcement at
  `2027-06-01T00:00:00+02:00`, and the new-store rule for managed stores
  provisioned from `2027-02-12` (Europe/Madrid calendar). See
  [JDex numbering](/atlas/concepts/jdex/) and
  [Fleet policy](/atlas/concepts/fleet-policy/).
- **Transactional `atlas mv`** with `.atlas/redirects.yaml`, and
  **`atlas jdex migrate|compliance|check|verify|archive`.** Moves and
  migration gates require compile exit `0`. Coordinated migrations reserve a
  remote lock and baseline tag, publish to the `atlas` branch, verify the
  published tip and its consumers, and reverse only migrated files during
  rollback. See [Migrate to JDex](/atlas/guides/jdex-migration/).
- **Vally eval specs** for Atlas skill routing and behaviour, including raw
  and JDex contracts, under `.apm/evals/` so they are not installed into
  consumers; CI fails if a consumer install contains them.
- **Report shape:** compile JSON includes `capabilities`, `policy`, `jdex`,
  `raw` and `eligibility` summaries, and recall JSON includes an
  `eligibility` summary, even when the store has not opted into raw or JDex.
  Non-dry compile also publishes the recall eligibility manifest for every
  store when there are no prior critical findings.
- **Experimental native CLI (`atlas-rs`):** a Rust port of the CLI under
  `rust/`. The Python CLI stays the default; `ATLAS_CLI_ENGINE=rust` runs the
  binary and `ATLAS_CLI_ENGINE=parallel` runs both engines and reports parity
  differences. Each release attaches Linux musl (x86_64, aarch64), macOS
  aarch64 and Windows x86_64 binaries with `SHA256SUMS`,
  `binary-manifest.json` and build-provenance attestations;
  `scripts/install_rust_binary.py` downloads and verifies them. See
  [Install](/atlas/getting-started/install/).

This documentation site is also new in this release; its sources live under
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
  and common Markdown normalisation.
- SGM (Schema, Gist, Memory) index-cue guidance and memory-page recall receipt
  rules. New stores default `compile.structure.mode` to `off`; opt-in `warn`
  or `error` checks copied memory prose in schema cues.
- `atlas index show|status|build` in mesh mode no longer invent a store:
  `show` without `--store` at a multi-store project root exits `2` with
  `code: store_required`; a `--root` that does not exist exits `2` with
  `code: root_not_found`.

## Sources

`CHANGELOG.md`, `CONTRIBUTING.md`, `apm.yml`, `scripts/atlas_cli/__init__.py`,
`references/ci/github-actions.caller.yml`, `references/raw-jdex.md`

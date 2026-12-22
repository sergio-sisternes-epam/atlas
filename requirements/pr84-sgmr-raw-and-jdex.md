---
type: "decision"
title: "PR #84: SGM(R) raw primitive and JDex capability (store contract 0.14.0)"
created: "2026-12-22"
description: "PR #84 locks store contract 0.14.0 for Atlas v0.15.0: an opt-in SGM(R) raw primitive with fail-closed admission receipts and an opt-in JDex capability, with 0.13.0 stores unchanged."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: requirements/pr86-rust-cli-coexistence-and-release.md
    kind: related
  - path: commands/command-map.memory.md
    kind: related
  - path: modules/concern-map.memory.md
    kind: related
  - path: sources/source-manifest.memory.md
    kind: related
---

# PR #84: SGM(R) raw primitive and JDex capability

PR #84 locks store contract 0.14.0 for Atlas v0.15.0: an opt-in SGM(R) raw primitive with fail-closed admission receipts and an opt-in JDex capability, with 0.13.0 stores unchanged.

Source: `sergio-sisternes-epam/atlas` at commit `aa2177163476fce17dce9419290bd0ff9d484a04` (branch `feat/v0.15.0-rust-cli`, PR #86 stacked on #85 and #84). The locked contract is `references/contracts/0.14.0/CONTRACT.json`
(`status: locked`, `revision: ws1-r2`, `locked_on: 2026-12-19`, `target_release: Atlas v0.15.0`).

## Decisions

| ID | Decision | Evidence (repo path) |
| --- | --- | --- |
| R84-DV | Ratified decision vector **Q1-B, Q2-C, Q3-B, Q4-B** (ratified 2026-12-19). The public contract annotates only **Q3-B**: maintenance tooling *proposes*, and execution requires steward approval (JDex archival). The option texts for Q1, Q2 and Q4 are in a design document that is not in the public repository, so this store records the vector only. | `CONTRACT.json` `ratification.decision_vector`; `jdex_overlay.archival.authority` |
| R84-W3 | Wave 3 dates: JDex enforcement starts `2027-06-01T00:00:00+02:00`; the new-store JDex rule (B18) applies from `2027-02-12`, judged by the store's `provisioned_at` / `provisioned_on`. | `CONTRACT.json` `lock.release_gates_satisfied`; `scripts/atlas_cli/core/fleet_policy.py` |
| R84-COMPAT | No 0.13.0 store has to change. v0.15.0 readers accept `atlas_release` `0.13.0` and `0.14.0`; a restamp is needed only when a store writes a `capabilities` block. A missing capability block means disabled. New compile/recall JSON keys (`capabilities`, `policy`, `jdex`, `raw`, `eligibility`) appear only for stores that opt in, so existing goldens stay byte-identical. | `CONTRACT.json` `compatibility`; `scripts/atlas_cli/core/compile_v015.py` |
| R84-RAW | Raw primitive: `*.raw.md` envelopes (body <= 256 KiB, frontmatter <= 16 KiB, filename `YYYY-MM-DD-<slug>-<hash8>.raw.md`) and `*.raw.blob` Git LFS payloads (<= 100 MiB without approval, 2 GiB hard cap). `.gitattributes` is checked. Diagnostics: `RAW-HASH-MISMATCH`, `RAW-OVERSIZE`, `RAW-FRONTMATTER-OVERSIZE`, `RAW-MUTATED`, `RAW-PAYLOAD-MISSING`, `RAW-ATTRIBUTES`, `RAW-RECEIPT-MISSING`, `RAW-CAPABILITY-DISABLED`, `RAW-SOURCE-CREDENTIAL`, `RAW-REDACTION-UNDISCLOSED` (critical), `RAW-ORPHAN` (warning), `RAW-STAGED` (info), `SELECTOR-INVALID`, `SELECTOR-OVERLAP`. `atlas compile --verify-payloads` streams and hashes payloads. | `scripts/atlas_cli/core/raw.py`; `rust/src/core/raw.rs` |
| R84-ADM | Raw admission and the evidence contract: `atlas ingest` is fail-closed and calls an external admission CLI (`--admission-cmd` / `ATLAS_RAW_ADMISSION_CMD`) or takes a pre-admitted `--bundle`. Receipts (`atlas-admission-receipt-v1`, <= 8 KiB) live at `.atlas/receipts/YYYY/<receipt_id>.receipt.json` and are OpenSSH SSHSIG `ssh-ed25519` signatures, optionally checked with `--allowed-signers`. Ingest makes one commit (`--link`, `--no-commit`) and uses Atlas-defined exit codes 0, 2, 3, 4 and 5 (an untrusted signer gives 4). | `scripts/atlas_cli/commands/ingest.py`, `core/receipts.py`; `rust/src/commands/ingest.rs`, `rust/src/core/receipts.rs` |
| R84-EVD | `atlas evidence` has `show` (default), `selector`, `inspect` and `verify`. Output is token-budgeted and untrusted. Restricted-boundary content requires `ATLAS_EVIDENCE_AUTHORISED=1`, and `show`/`selector` enforce `ATLAS_ADMISSION_ALLOWED_SIGNERS`. Provenance edges are `relates_to` `kind: derived_from` from a memory to a same-store `.raw.md`. | `scripts/atlas_cli/commands/evidence.py`, `core/provenance.py`; `rust/src/commands/evidence.rs`, `rust/src/core/provenance.rs` |
| R84-ISO | Recall isolation: `compile` writes an eligibility manifest (`.atlas/indexes/eligibility/<atlas_id>/eligibility.json`, derived and never committed). The fts5/bm25, tgrep, scan and nanograph backends admit only eligible concept pages; raw files, receipts and staging never appear. Recall fails closed (exit 2) if eligibility cannot be computed. | `scripts/atlas_cli/core/eligibility.py`; `rust/src/core/eligibility.rs` |
| R84-JDX | JDex capability: `capabilities.jdex` (profile 0.1.1, registry `00 System/00.00 JDex/jdex.md`, `inbox_stale_days: 7`), `JDEX-*` diagnostics (`JDEX-MIGRATION-PENDING`, `JDEX-REQUIRED`, `JDEX-REGRESSION`, `JDEX-POLICY-UNKNOWN`, `JDEX-LINK-UNRESOLVED`, `JDEX-RULE`). Fleet policy binding uses `--fleet-policy`, then `ATLAS_FLEET_POLICY`, then a host binding file; there is a 14-day last-known-good cache and freshness state under `$XDG_STATE_HOME/atlas/fleet-policy-freshness/`. It fails closed to policy-unknown. `jdex compliance` (`--root`/`--fleet`, `--attest`) and `jdex check`. | `scripts/atlas_cli/core/jdex.py`, `core/fleet_policy.py`; `rust/src/core/jdex.rs`, `rust/src/core/fleet_policy.rs` |
| R84-MV | `atlas mv` is transactional: it holds a store lock, rewrites links, appends to `.atlas/redirects.yaml` (append-only, cycle detection, <= 8 hops), runs a compile gate (no new critical issue and no worse than the base exit) and restores the store fully on failure. Moves into a `.01` Inbox publish no redirect (`LINK-INTO-INBOX`). | `scripts/atlas_cli/commands/mv.py`, `core/redirects.py`; `rust/src/commands/mv.rs`, `rust/src/commands/mv_yaml.rs`, `rust/src/core/redirects.rs` |
| R84-JMIG | JDex migration: a plan with a digest (`--dry-run`), apply in a pre-tag plus worktree branch, publish, and roll back with a compensating receipt at `.atlas/jdex-migration/<ULID>.rollback.json`. `--publish`/`--rollback` require the receipt to be bound to the store. `jdex verify` checks migration receipts. | `scripts/atlas_cli/commands/jdex_cmd.py`; `rust/src/commands/jdex_migrate.rs` |
| R84-JARC | JDex archive has two scopes: whole-ID `--close` (registry `status: closed`, zero path churn), or partial archival into `XX.09 Archive/YYYY/`. | `scripts/atlas_cli/commands/jdex_cmd.py` `archive`; `rust/src/commands/jdex_cmd.rs` `archive` |

## Consequences for the Rust port

Every behaviour above is implemented natively in `atlas-rs` and checked by the
parity fixtures `raw` (22 cases), `jdex` (15) and `jdex-legacy` (1); see
[the parity suite ledger](../parity/parity-suite.memory.md) and the
[command map](../commands/command-map.memory.md). The built-in JDex rules are native.
An optional external JDex checker (`ATLAS_JDEX_CHECKER`) is still run through
`python3`; see [known divergences](../parity/known-divergences.memory.md).

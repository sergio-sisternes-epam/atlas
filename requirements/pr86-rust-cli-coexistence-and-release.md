---
type: "decision"
title: "PR #86: coexisting Rust CLI, parallel run and cross-platform release"
created: "2026-12-22"
description: "PR #86 adds atlas-rs, a native Rust port that coexists with the default Python CLI, with an opt-in parallel-run parity mode and a four-target release pipeline with checksums and build-provenance attestations."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: requirements/pr84-sgmr-raw-and-jdex.md
    kind: related
  - path: requirements/pr85-astro-docs-site.md
    kind: related
  - path: commands/command-map.memory.md
    kind: related
  - path: parity/parity-suite.memory.md
    kind: related
  - path: parity/replay-harness.memory.md
    kind: related
  - path: sources/source-manifest.memory.md
    kind: related
---

# PR #86: coexisting Rust CLI, parallel run and cross-platform release

PR #86 adds atlas-rs, a native Rust port that coexists with the default Python CLI, with an opt-in parallel-run parity mode and a four-target release pipeline with checksums and build-provenance attestations.

Source: `sergio-sisternes-epam/atlas` at commit `aa2177163476fce17dce9419290bd0ff9d484a04` (branch `feat/v0.15.0-rust-cli`, PR #86 stacked on #85 and #84).

## Decisions

| ID | Decision | Evidence (repo path) |
| --- | --- | --- |
| R86-COEX | Python stays the default. `scripts/atlas.py` and `python -m atlas_cli` import the selector only when `ATLAS_CLI_ENGINE` or `ATLAS_EXPERIMENTAL_RUST` is set. `ATLAS_CLI_ENGINE=python` (or unset) runs Click; `rust` (or `ATLAS_EXPERIMENTAL_RUST=1/true/rust`) hands argv, stdin, stdout, stderr and the exit code to `atlas-rs`. Binary lookup order: `ATLAS_RUST_BIN`, `rust/target/release/atlas-rs`, `rust/target/debug/atlas-rs`, then `PATH`. With no binary, the launcher prints a message naming the env vars and the build command, and exits 2. | `scripts/atlas_cli/experimental_rust.py` (`selected_engine`, `resolve_binary`, `dispatch`) |
| R86-PAR | `ATLAS_CLI_ENGINE=parallel` runs both engines and returns Python's result. One `atlas-parity: {...}` JSON line goes to stderr, or to the JSONL file in `ATLAS_PARALLEL_DIFF_LOG`. Read-only commands share the tree. Mutating commands run Rust on a temporary copy with `--root`/`--cwd`/`--out` rewritten. Commands with external effects report `"rust": "skipped (mutating command, store not isolatable)"`. The user's tree is never mutated twice. | `experimental_rust.py` `run_parallel`, `prepare_isolation`, `emit_report` |
| R86-CI | `.github/workflows/rust-ci.yml`: `cargo fmt --check`, `cargo clippy --all-targets --locked -D warnings`, `cargo test --locked`, then a release build and the parity suite with `ATLAS_REQUIRE_RUST_PARITY=1` (a missing binary fails instead of skipping). Existing `ci.yml` jobs are unchanged. | `.github/workflows/rust-ci.yml` |
| R86-REL | `.github/workflows/rust-release.yml` runs on `v*` / `rust-v*` tags and `workflow_dispatch`. Four targets: `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` (both via `cargo zigbuild`, hash-pinned through pip), `aarch64-apple-darwin` (`.tar.gz`) and `x86_64-pc-windows-msvc` (`.zip`). Each archive holds the binary, `LICENSE` and `NOTICE`. The publish job writes `SHA256SUMS` and `binary-manifest.json`, runs `actions/attest-build-provenance` (SLSA-format provenance generated in the release workflow; explicitly **not** claimed as SLSA Build L3, since there is no isolated reusable builder) and uploads with `gh release`. Top-level permission is `contents: read`; `contents: write`, `id-token: write` and `attestations: write` are granted only to the publish job. Every action is pinned to a 40-character SHA. | `.github/workflows/rust-release.yml` |
| R86-INST | Installer `scripts/install_rust_binary.py` (stdlib only) chooses the host archive (or `--target`), checks it against `SHA256SUMS`, can run `gh attestation verify` (`--verify-attestation`), refuses plain HTTP, supports `--dry-run` and never executes the download. It prints how to set `ATLAS_RUST_BIN` / `ATLAS_CLI_ENGINE`. Tested offline in `scripts/test_install_rust_binary.py`. | `scripts/install_rust_binary.py` |
| R86-VER | `rust/Cargo.toml` `version = "0.14.2"` tracks `apm.yml` / `SKILL.md` / `scripts/atlas_cli/__init__.py`. `scripts/release_readiness.py` checks this surface, and `atlas-rs --version` prints the same banner as Python. | `rust/Cargo.toml`, `scripts/release_readiness.py` |
| R86-PRIV | No private references. A scan of `rust/src`, `rust/*.md`, the installer, the launcher and `rust-*.yml` at this commit found no real IP addresses, tokens, secret-store references or private hostnames. The only repository identifier is the public repo slug, used as the installer default and in the attestation example. One confidentiality-boundary enum literal mirrors the locked contract's Python enum value. | scan of the paths listed |

## Architecture (as decided)

- `rust/` is one crate with one binary, `atlas-rs` (edition 2024, rust-version 1.85). It has
  65 Python-paired modules plus 20 Rust-only
  support files; see [module pairs](../modules/module-pairs.memory.md).
- Dependencies are pure Rust except bundled SQLite (`rusqlite` `bundled`, FTS5). No OpenSSL.
- External tools (`git`, `gh`, `ssh-keygen`, `git-lfs`, `rg`, `tgrep`, `nanograph`, the
  admission CLI) are invoked exactly as Python invokes them. Python is never called at
  runtime, except for an optional configured external JDex checker.
- The Click-compatible front end transcribes the whole command tree from `cli.py`;
  see [command map](../commands/command-map.memory.md).

## Verification recorded

From the PR description: `cargo test` 142 passed / 1 ignored; parity 309 passed
(296 + 13); full Python suite: 77 entrypoints passed. This store re-ran the parity
suite at the pinned commit and got `309 passed in 64.60s`; see
[parity suite](../parity/parity-suite.memory.md).

---
type: "memory"
title: "Replay harness and intentional normalisations"
created: "2026-12-22"
description: "The replay harness runs existing Python CLI test invocations through ATLAS_CLI_ENGINE=parallel with ATLAS_PARALLEL_DIFF_LOG, and both it and the parity suite normalise program name, workspace paths, recent timestamps, generation ids, ULID tails and timings before comparing."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: parity/parity-suite.memory.md
    kind: related
  - path: parity/known-divergences.memory.md
    kind: related
  - path: requirements/pr86-rust-cli-coexistence-and-release.md
    kind: related
---

# Replay harness and intentional normalisations

The replay harness runs existing Python CLI test invocations through ATLAS_CLI_ENGINE=parallel with ATLAS_PARALLEL_DIFF_LOG, and both it and the parity suite normalise program name, workspace paths, recent timestamps, generation ids, ULID tails and timings before comparing.

Source: `sergio-sisternes-epam/atlas` at commit `aa2177163476fce17dce9419290bd0ff9d484a04` (branch `feat/v0.15.0-rust-cli`, PR #86 stacked on #85 and #84).

## Replay harness (parallel-run over the Python test suite)

- **Mechanism.** Set `ATLAS_CLI_ENGINE=parallel` (or `ATLAS_EXPERIMENTAL_RUST=parallel`) and
  `ATLAS_PARALLEL_DIFF_LOG=<file.jsonl>` while existing Python tests shell out to `scripts/atlas.py`.
  Each CLI call runs both engines (`experimental_rust.run_parallel`). Python's result is returned,
  so the tests still assert against Python, and one JSON report per call is appended to the log.
- **Reported scale.** 635 replayed CLI calls across 43 test files. This figure comes from the operator's
  replay run. No artefact at the pinned commit records it, and this store did not reproduce it. The
  replay is not part of CI; CI runs the 309-test suite.
- **Report shape** (`emit_report`, `REPORT_VERSION = 1`): `atlas_parity`, `command`, `argv` (URL
  userinfo redacted), `classification` (`read-only` / `mutating` / `not-isolatable`), `reason`,
  `python` `{exit_code, duration_ms}`, `rust` (object, or a skip string), `mode`
  (`shared-tree` / `isolated`), `exit_code_equal`, `stdout_equal`, `stderr_equal`, `json_diff`,
  `fs_diff`, and `status` (`match` / `diverged` / `skipped` / `error`).
- **Isolation.** Mutating commands run Rust on a copy of the isolation root, bounded by
  `MAX_COPY_FILES = 20000` and `MAX_COPY_BYTES = 512 MiB`. Commands that start with `mount`,
  `resolve`, `store init` or `store rehost`, or that have remote, credential or admission effects,
  are `not-isolatable`, and Rust is skipped.

## Intentional normalisations

| Normalisation | Applied by | Detail |
| --- | --- | --- |
| Program name | launcher + suite | `normalise_prog`: `atlas-rs` / `atlas-rs.exe` in usage text reads as the Python prog (`atlas.py`) |
| Temp / workspace paths | launcher + suite | `normalise_paths`: the isolated copy path, or the suite's `<tmp>/ws` and its realpath, reads as the source path or `<WS>` |
| Recent timestamps | launcher + suite | `normalise_recent_timestamps`: ISO date-times within 15 min of the wall clock read as `<NOW>`; fixed fixture and `--now` values are kept |
| Index generation ids | suite | `YYYYMMDDTHHMMSS-xxxxxxxx` reads as `<GENERATION>` |
| JDex migration ULIDs | suite | the random 16-character tail reads as `<ULID>` (the `--now` time prefix is kept), also in snapshot file names |
| Plan digest | suite | `"digest": "sha256:..."` reads as `<PLAN-DIGEST>` when the text carries a `"migration_id"` |
| Timings | suite | `*_ms`, `elapsed*`, `duration*`, `took*`, `seconds` keys and `12 ms` / `0.4 s` text read as `<TIME>` |
| Volatile files | suite + launcher | `.atlas/indexes/<type>/` and `.atlas-index/` compared by existence only; `.git/` compared structurally |

Everything outside this table must match byte-for-byte; a difference that is not listed in
[known divergences](known-divergences.memory.md) counts as a bug (`rust/PARITY.md`).

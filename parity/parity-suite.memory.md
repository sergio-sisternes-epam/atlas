---
type: "memory"
title: "Parity suite ledger (309 tests)"
created: "2026-12-22"
description: "The parity suite scripts/test_rust_parity.py has 309 tests: 296 generated Python-vs-Rust parity cases plus 13 launcher tests; all 309 passed when re-run at the pinned commit."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: parity/rust-unit-tests.memory.md
    kind: related
  - path: parity/replay-harness.memory.md
    kind: related
  - path: parity/known-divergences.memory.md
    kind: related
  - path: commands/command-map.memory.md
    kind: related
  - path: requirements/pr86-rust-cli-coexistence-and-release.md
    kind: related
---

# Parity suite ledger (309 tests)

The parity suite scripts/test_rust_parity.py has 309 tests: 296 generated Python-vs-Rust parity cases plus 13 launcher tests; all 309 passed when re-run at the pinned commit.

Source: `sergio-sisternes-epam/atlas` at commit `aa2177163476fce17dce9419290bd0ff9d484a04` (branch `feat/v0.15.0-rust-cli`, PR #86 stacked on #85 and #84).

## Observed run

Command (run from the source checkout; read-only, with bytecode writes disabled):

```text
PYTHONDONTWRITEBYTECODE=1 ATLAS_REQUIRE_RUST_PARITY=1 ATLAS_RUST_BIN=$PWD/rust/target/release/atlas-rs \
  python3 -m pytest -p no:cacheprovider -q scripts/test_rust_parity.py
```

Output tail:

```text
309 passed in 64.60s (0:01:04)
```

`git status --porcelain` in the source checkout was empty before and after the run.

## Composition

| Part | Count | Where |
| --- | --- | --- |
| `RustParity` generated cases | 296 | `CASES` + `_help_cases()`; `--list` prints them |
| of which help screens | 56 | `help-root`, `help-root-short` and one `help-<path>` per command and group |
| of which behaviour cases | 240 | per command below |
| `ExperimentalLauncher` tests | 13 | engine selector, binary lookup, parallel mode (fake engine script) |
| **Total** | **309** | |

## Behaviour cases by command group

The `mesh-default-` prefix is stripped before grouping; root = `version`, `no-arguments` and `usage-*`.

| Group | Cases |
| --- | --- |
| root | 13 |
| `recall` | 40 |
| `validate` | 27 |
| `index` | 22 |
| `compile` | 19 |
| `graph` | 18 |
| `evidence` | 15 |
| `schema` | 15 |
| `jdex` | 12 |
| `auth` | 7 |
| `init` | 7 |
| `mount` | 7 |
| `mv` | 7 |
| `store` | 6 |
| `id` | 5 |
| `memory-migrate` | 5 |
| `resolve` | 5 |
| `migrate` | 4 |
| `ingest` | 3 |
| `promote` | 3 |

Per-command counts are in the [command map](../commands/command-map.memory.md).

## Cases by fixture (`setup`)

| Fixture | Cases |
| --- | --- |
| `empty` | 91 |
| `mesh-default` | 52 |
| `raw` | 22 |
| `mini` | 21 |
| `init1` | 20 |
| `init2` | 16 |
| `jdex` | 15 |
| `search-nav` | 11 |
| `mesh` | 10 |
| `git-store` | 7 |
| `mount` | 7 |
| `contrib` | 6 |
| `store-init` | 6 |
| `legacy-source` | 4 |
| `mesh-default-git` | 4 |
| `contrib-installed` | 3 |
| `jdex-legacy` | 1 |

## What each case asserts

From `compare()` in `scripts/test_rust_parity.py`:

1. Same exit code.
2. Same stdout after normalisation; for `--json`, the same parsed JSON including key order (`json_diff`).
3. Same stderr after normalisation. `Case.stderr` can relax this to `nonempty` or `ignore`, but
   **no case at this commit does**: all 296 use `stderr="exact"`.
4. An identical resulting filesystem tree (`fs=True` for every case). The snapshot ignores `.git/`
   internals (it compares branch, `HEAD^{tree}`, commit count, the last 20 ids and subjects, porcelain
   status and `info/exclude`), bare remotes (refs only), derived index dirs (existence only),
   `__pycache__/` and gh state.

Both engines run, one after the other, in the same absolute workspace (`<tmp>/ws`), restored from a
pristine copy before each run. Git dates are pinned (`2026-12-20T10:00:00+00:00`) and the environment is
hermetic (HOME and XDG inside the workspace; GH/GIT tokens and `ATLAS_*` dropped).

Normalisations are listed in [replay harness](replay-harness.memory.md); remaining differences are in
[known divergences](known-divergences.memory.md).

## Rust unit tests

See [Rust unit tests](rust-unit-tests.memory.md): 142 runnable plus 1 ignored.

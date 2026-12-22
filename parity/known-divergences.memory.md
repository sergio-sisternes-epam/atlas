---
type: "memory"
title: "Known and remaining divergence ledger"
created: "2026-12-22"
description: "Known Python-vs-Rust divergences are confined to error paths, third-party error wording, volatile values, platform tables and Click-version drift; exit codes and JSON keys stay equal."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: parity/parity-suite.memory.md
    kind: related
  - path: parity/replay-harness.memory.md
    kind: related
  - path: modules/concern-map.memory.md
    kind: related
  - path: requirements/pr86-rust-cli-coexistence-and-release.md
    kind: related
---

# Known and remaining divergence ledger

Known Python-vs-Rust divergences are confined to error paths, third-party error wording, volatile values, platform tables and Click-version drift; exit codes and JSON keys stay equal.

Source: `sergio-sisternes-epam/atlas` at commit `aa2177163476fce17dce9419290bd0ff9d484a04` (branch `feat/v0.15.0-rust-cli`, PR #86 stacked on #85 and #84). Primary source: `rust/PARITY.md` (`<!-- divergences -->` block). The rule there:
"A divergence that is not listed here is a bug."

## Accepted divergences (from `rust/PARITY.md`)

| ID | Area | Difference | Responsible Rust code |
| --- | --- | --- | --- |
| KD-01 | Uncaught Python exceptions | Where Python dies with a traceback (unreadable files, invalid UTF-8 in a strictly-read page, `jdex check --now garbage`), Rust prints `Error: <message>` (or a `Traceback` header plus `Type: message`) and exits 1; in a few cases it skips the item | per command module |
| KD-02 | Third-party error wording | PyYAML location lines, some `json.JSONDecodeError` texts and rare `jsonschema` messages are approximated; exit codes and JSON keys are equal | `pyyaml.rs`, `core/jsonutil.rs`, `core/jsonschema.rs` |
| KD-03 | Program name | Usage text says `atlas-rs`, not `atlas.py`; normalised by both harnesses | `main.rs`, `cli/mod.rs` |
| KD-04 | Volatile values | Generation ids, `built_at`, lock ids, temp names and migration ids differ run to run in both engines | `core/index_publish.rs`, `core/owned_lock.rs`, `commands/jdex_migrate.rs` |
| KD-05 | SQLite build | Bundled `rusqlite` SQLite (FTS5) instead of the interpreter's; schemas, rows and bm25 ranking are identical for the same SQL | `core/drivers/fts5.rs`, `core/recall_index.rs` |
| KD-06 | Unicode tables | Case folding and general categories come from Rust's tables and may differ from Python 3.13 on rare characters | `core/claimtext.rs`, `unicode-*` crates |
| KD-07 | Optional external tools | `rg`, `tgrep`, `nanograph`, `gh`, `git-lfs`, `ssh-keygen` and the admission CLI are invoked identically with the same fallbacks; an optional external JDex checker is still run with `python3` | `core/drivers/*.rs`, `core/jdex.rs` |
| KD-08 | Malformed YAML in `mv` | Textual `path` rewrites handle anchored, tagged or aliased values and non-ASCII block scalars approximately; non-string mapping keys are stringified | `commands/mv_yaml.rs` |
| KD-09 | Symlinks | A symlink with a missing target is not followed (Python `Path.resolve()` follows it lexically) | `core/paths.rs` |
| KD-10 | Large integers / NaN | Integers beyond 64 bits are read as floats; `NaN`/`Infinity` in JSON are rejected | `pyjson.rs`, `core/jsonutil.rs` |

## Click-version usage-error drift (observed; not listed in `rust/PARITY.md`)

`scripts/requirements.txt` allows `click>=8.0`; CI pins `click==8.1.8`
(`scripts/requirements-ci.txt`). `rust/src/cli/mod.rs` is documented as reproducing Click 8.1. Under a
newer Click, the **Python reference itself** changes its usage-error stderr, and Rust (which follows 8.1)
then differs from that Python.

Observed on 2026-12-22. The script runs the Python CLI with Click 8.1.8 and with Click 8.5.1 (fresh
venv), and `atlas-rs`, with `atlas-rs` rewritten to `atlas.py`; it compares stderr plus exit code:

| Invocation | Click 8.1.8 = atlas-rs | Click 8.1.8 = Click 8.5.1 |
| --- | --- | --- |
| `bogus` | YES | NO |
| `recall bogus` | YES | NO |
| `validate --bogus` | YES | NO |
| `validate --roo` | YES | NO |
| `validate --root` (missing value) | YES | YES |
| `id` (missing argument) | YES | NO |
| `recall run q --engine nope` | YES | NO |
| `recall run q --limit many` | YES | NO |
| `id a b` | YES | NO |
| `graph` (group, no subcommand) | YES | NO |

Exact differing lines (8.1.8 first, then 8.5.1):

```text
< Try 'atlas.py validate -h' for help.
> Try 'atlas.py validate --help' for help.
< Error: No such option: --bogus
> Error: No such option '--bogus'.
< Error: No such option: --roo (Possible options: --now, --root)
> Error: No such option '--roo'. (Did you mean one of: '--now', '--root'?)
```

`atlas.py graph` with no subcommand prints group help to stdout and exits 0 under 8.1.8; under 8.5.1
it prints the help to stderr and exits 2.

- **KD-11 (proposed ledger addition).** With Click >= 8.2, Python's `Try '... -h'` hint becomes
  `--help`, `No such option: X` becomes `No such option 'X'.`, the suggestion wording changes, and
  bare groups exit 2. `atlas-rs` keeps Click 8.1 output. Mitigation at this commit: CI pins 8.1.8,
  so the parity suite's 11 `usage-*` cases and all help cases are meaningful only against Click 8.1.x.

## Status

No unlisted divergence was observed: the parity suite re-run at the pinned commit passed 309/309.

---
type: "memory"
title: "Command-by-command Python to Rust map"
created: "2026-12-22"
description: "All 46 Click leaf commands of scripts/atlas_cli/cli.py map one-to-one to a native handler routed by rust/src/commands/mod.rs dispatch; none falls through to not_implemented."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: requirements/pr86-rust-cli-coexistence-and-release.md
    kind: related
  - path: requirements/pr84-sgmr-raw-and-jdex.md
    kind: related
  - path: modules/module-pairs.memory.md
    kind: related
  - path: parity/parity-suite.memory.md
    kind: related
  - path: sources/source-manifest.memory.md
    kind: related
---

# Command-by-command Python to Rust map

All 46 Click leaf commands of scripts/atlas_cli/cli.py map one-to-one to a native handler routed by rust/src/commands/mod.rs dispatch; none falls through to not_implemented.

Source: `sergio-sisternes-epam/atlas` at commit `aa2177163476fce17dce9419290bd0ff9d484a04` (branch `feat/v0.15.0-rust-cli`, PR #86 stacked on #85 and #84).

## Entry points

| Layer | Python | Rust |
| --- | --- | --- |
| Process entry | `scripts/atlas.py` (shim) and `scripts/atlas_cli/__main__.py` (`python -m atlas_cli`) | `rust/src/main.rs` `main` |
| Engine selector | `scripts/atlas_cli/experimental_rust.py` `dispatch` (Python-only by design) | - |
| Root group, `--version`, `--help`, usage errors | `scripts/atlas_cli/cli.py:27` `@click.group` / `main` | `rust/src/cli/mod.rs:550` `parse`; tree in `rust/src/cli/spec.rs:74` `tree` |
| Command routing | Click decorators in `cli.py` | `rust/src/commands/mod.rs:39` `dispatch` (match on command path) |

Root-level parity: 13 cases (`version`, `no-arguments`, 11 `usage-*`) + 2 help cases (`help-root`, `help-root-short`).

## Command table

Paths: Python column relative to `scripts/atlas_cli/`, Rust column relative to
`rust/src/`. Line = declaration line of the `def` / `fn`. "Parity" = cases in
`scripts/test_rust_parity.py` whose name starts with the prefix, after stripping
`mesh-default-` (`ATLAS_PARITY_ONLY=<prefix>` selects them). Every command also
traces to R86-COEX and R86-PAR.

| Command | Click decl | Python entry | Rust entry | Dispatch | Parity prefix | Parity | Requirements |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `atlas validate` | `cli.py:36` | `commands/validate.py:1108` `run` | `commands/validate.rs:54` `run` | `mod.rs:39` | `validate` | 27 + 1 help | R84-RAW, R84-ISO, R84-JDX, R84-COMPAT |
| `atlas compile` | `cli.py:85` | `commands/validate.py:1108` `run` | `commands/validate.rs:54` `run` | `mod.rs:39` | `compile` | 19 + 1 help | R84-RAW, R84-ISO, R84-JDX, R84-COMPAT |
| `atlas id` | `cli.py:134` | `commands/idcmd.py:9` `run` | `commands/idcmd.rs:8` `run` | `mod.rs:40` | `id` | 5 + 1 help | - |
| `atlas auth` | `cli.py:142` | `commands/authcmd.py:11` `run` | `commands/authcmd.rs:12` `run` | `mod.rs:41` | `auth` | 7 + 1 help | - |
| `atlas mount` | `cli.py:153` | `commands/mount.py:39` `run` | `commands/mount.rs:25` `run` | `mod.rs:42` | `mount` | 7 + 1 help | - |
| `atlas resolve` | `cli.py:172` | `commands/resolve.py:19` `run` | `commands/resolve.rs:21` `run` | `mod.rs:43` | `resolve` | 5 + 1 help | - |
| `atlas init` | `cli.py:181` | `commands/init.py:100` `run` | `commands/init.rs:116` `run` | `mod.rs:44` | `init` | 7 + 1 help | - |
| `atlas store init` | `cli.py:206` | `commands/storecmd.py:87` `run_init` | `commands/storecmd.rs:89` `run_init` | `mod.rs:45` | `store-init` | 3 + 1 help | - |
| `atlas store rehost` | `cli.py:235` | `commands/storecmd.py:111` `run_rehost` | `commands/storecmd.rs:133` `run_rehost` | `mod.rs:46` | `store-rehost` | 3 + 1 help | - |
| `atlas migrate` | `cli.py:261` | `commands/migrate.py:12` `run` | `commands/migrate.rs:53` `run` | `mod.rs:47` | `migrate` | 4 + 1 help | - |
| `atlas memory-migrate` | `cli.py:280` | `commands/memory_migrate.py:620` `run` | `commands/memory_migrate.rs:45` `run` | `mod.rs:48` | `memory-migrate` | 5 + 1 help | - |
| `atlas promote` | `cli.py:311` | `commands/promote.py:113` `run` | `commands/promote.rs:147` `run` | `mod.rs:49` | `promote` | 3 + 1 help | - |
| `atlas schema new` | `cli.py:345` | `commands/schema_cmd.py:60` `run_new` | `commands/schema_cmd.rs:106` `run_new` | `mod.rs:50` | `schema-new` | 2 + 1 help | - |
| `atlas schema install` | `cli.py:355` | `commands/schema_cmd.py:141` `run_install` | `commands/schema_cmd.rs:201` `run_install` | `mod.rs:51` | `schema-install` | 5 + 1 help | - |
| `atlas schema uninstall` | `cli.py:365` | `commands/schema_cmd.py:270` `run_uninstall` | `commands/schema_cmd.rs:344` `run_uninstall` | `mod.rs:52` | `schema-uninstall` | 2 + 1 help | - |
| `atlas schema memory-rung` | `cli.py:374` | `commands/schema_cmd.py:402` `run_memory_rung` | `commands/schema_cmd.rs:514` `run_memory_rung` | `mod.rs:53` | `schema-memory-rung` | 2 + 1 help | - |
| `atlas schema upgrade` | `cli.py:389` | `commands/schema_cmd.py:477` `run_upgrade` | `commands/schema_cmd.rs:573` `run_upgrade` | `mod.rs:54` | `schema-upgrade` | 4 + 1 help | - |
| `atlas recall run` | `cli.py:414` | `commands/search.py:639` `run_scoped` | `commands/search.rs:825` `run_scoped` | `mod.rs:55` | `recall-grep`, `recall-bm25`, `recall-mesh`, `mesh-default-recall` | 25 + 1 help | R84-ISO |
| `atlas recall profiles` | `cli.py:483` | `commands/recall.py:100` `run_profiles` | `commands/recall.rs:145` `run_profiles` | `mod.rs:56` | `recall-profiles` | 2 + 1 help | - |
| `atlas recall show` | `cli.py:490` | `commands/recall.py:144` `run_show` | `commands/recall.rs:201` `run_show` | `mod.rs:57` | `recall-show` | 2 + 1 help | - |
| `atlas recall status` | `cli.py:497` | `commands/recall.py:174` `run_status` | `commands/recall.rs:241` `run_status` | `mod.rs:58` | `recall-status` | 2 + 1 help | - |
| `atlas recall validate` | `cli.py:504` | `commands/recall.py:226` `run_validate` | `commands/recall.rs:333` `run_validate` | `mod.rs:59` | `recall-validate` | 2 + 1 help | - |
| `atlas recall activate` | `cli.py:512` | `commands/recall.py:278` `run_activate` | `commands/recall.rs:406` `run_activate` | `mod.rs:60` | `recall-activate` | 4 + 1 help | - |
| `atlas recall disable` | `cli.py:520` | `commands/recall.py:310` `run_disable` | `commands/recall.rs:436` `run_disable` | `mod.rs:61` | `recall-disable` | 1 + 1 help | - |
| `atlas recall index build` | `cli.py:532` | `commands/recall.py:335` `run_index_build` | `commands/recall.rs:462` `run_index_build` | `mod.rs:62` | `recall-index-build` | 2 + 1 help | R84-ISO |
| `atlas index set` | `cli.py:549` | `commands/index.py:592` `run_set` | `commands/index.rs:958` `run_set` | `mod.rs:63` | `index-set` | 6 + 1 help | - |
| `atlas index unset` | `cli.py:561` | `commands/index.py:601` `run_unset` | `commands/index.rs:983` `run_unset` | `mod.rs:64` | `index-unset` | 1 + 1 help | - |
| `atlas index show` | `cli.py:571` | `commands/index.py:678` `run_show` | `commands/index.rs:1127` `run_show` | `mod.rs:65` | `index-show` | 6 + 1 help | - |
| `atlas index status` | `cli.py:580` | `commands/index.py:728` `run_status` | `commands/index.rs:1270` `run_status` | `mod.rs:66` | `index-status` | 5 + 1 help | - |
| `atlas index build` | `cli.py:588` | `commands/index.py:434` `run_build` | `commands/index.rs:750` `run_build` | `mod.rs:67` | `index-build` | 4 + 1 help | R84-ISO |
| `atlas graph nodes` | `cli.py:609` | `commands/graph.py:112` `run_nodes` | `commands/graph.rs:165` `run_nodes` | `mod.rs:68` | `graph-nodes` | 5 + 1 help | - |
| `atlas graph edges` | `cli.py:633` | `commands/graph.py:141` `run_edges` | `commands/graph.rs:188` `run_edges` | `mod.rs:69` | `graph-edges` | 6 + 1 help | - |
| `atlas graph neighbours` | `cli.py:660` | `commands/graph.py:169` `run_neighbours` | `commands/graph.rs:232` `run_neighbours` | `mod.rs:70` | `graph-neighbours` | 3 + 1 help | - |
| `atlas graph drivers` | `cli.py:707` | `commands/graph.py:274` `run_drivers` | `commands/graph.rs:389` `run_drivers` | `mod.rs:71` | `graph-drivers` | 2 + 1 help | - |
| `atlas graph export` | `cli.py:715` | `commands/graph.py:246` `run_export` | `commands/graph.rs:355` `run_export` | `mod.rs:72` | `graph-export` | 2 + 1 help | - |
| `atlas ingest` | `cli.py:732` | `commands/ingest.py:272` `run` | `commands/ingest.rs:655` `run` | `mod.rs:73` | `ingest` | 3 + 1 help | R84-ADM, R84-RAW |
| `atlas evidence show` | `cli.py:777` | `commands/evidence.py:124` `show` | `commands/evidence.rs:208` `show` | `mod.rs:74` | `evidence-show` | 4 + 1 help | R84-EVD |
| `atlas evidence selector` | `cli.py:788` | `commands/evidence.py:256` `selector` | `commands/evidence.rs:428` `selector` | `mod.rs:75` | `evidence-selector` | 4 + 1 help | R84-EVD |
| `atlas evidence inspect` | `cli.py:800` | `commands/evidence.py:336` `inspect` | `commands/evidence.rs:583` `inspect` | `mod.rs:76` | `evidence-inspect` | 3 + 1 help | R84-EVD |
| `atlas evidence verify` | `cli.py:810` | `commands/evidence.py:425` `verify` | `commands/evidence.rs:757` `verify` | `mod.rs:77` | `evidence-verify` | 4 + 1 help | R84-EVD |
| `atlas mv` | `cli.py:820` | `commands/mv.py:467` `run` | `commands/mv.rs:1007` `run` | `mod.rs:78` | `mv` | 7 + 1 help | R84-MV |
| `atlas jdex migrate` | `cli.py:841` | `commands/jdex_cmd.py:742` `migrate_rollback`<br>`commands/jdex_cmd.py:390` `migrate_apply`<br>`commands/jdex_cmd.py:652` `migrate_publish`<br>`commands/jdex_cmd.py:334` `migrate_dry_run` | `commands/jdex_cmd.rs:615` `migrate` | `mod.rs:79` | `jdex-migrate` | 2 + 1 help | R84-JMIG |
| `atlas jdex compliance` | `cli.py:871` | `commands/jdex_cmd.py:982` `compliance` | `commands/jdex_cmd.rs:893` `compliance` | `mod.rs:80` | `jdex-compliance` | 2 + 1 help | R84-JDX |
| `atlas jdex check` | `cli.py:885` | `commands/jdex_cmd.py:1069` `check` | `commands/jdex_cmd.rs:1069` `check` | `mod.rs:81` | `jdex-check` | 3 + 1 help | R84-JDX |
| `atlas jdex verify` | `cli.py:895` | `commands/jdex_cmd.py:1087` `verify` | `commands/jdex_cmd.rs:1117` `verify` | `mod.rs:82` | `jdex-verify` | 1 + 1 help | R84-JMIG |
| `atlas jdex archive` | `cli.py:904` | `commands/jdex_cmd.py:1264` `archive` | `commands/jdex_cmd.rs:1186` `archive` | `mod.rs:83` | `jdex-archive` | 4 + 1 help | R84-JARC |

Group help screens (`help-evidence`, `help-graph`, `help-index`, `help-jdex`, `help-recall`, `help-recall-index`, `help-schema`, `help-store`) add 8 more cases.
Totals: 240 behaviour cases + 56 help cases = 296.

## Notes on non-trivial rows

- **`atlas validate` / `atlas compile`** share one handler on both sides (`validate.py:1108 run`;
  `validate.rs:54 run` -> `run_args`). Python's 1532-line `commands/validate.py` is split in Rust into
  `commands/validate.rs` (orchestration) and `commands/validate_checks.rs` (page, link, memory-layer and
  schema-folder checks). For example, `_memory_findings` (py:714) maps to `memory_findings` (rs:1015),
  `_schema_folder_findings` (py:907) to `schema_folder_findings` (rs:1187), `_schema_cue_findings`
  (py:1048) to `schema_cue_findings` (rs:1318), and `_memory_rung` (py:574) to `memory_rung` (rs:832).
  The v0.15 additions run through `core/compile_v015.py` `run` and `core/compile_v015.rs` `run`.
- **`atlas jdex migrate`**: Click picks one of four Python functions by flag (`migrate_dry_run` py:334,
  `migrate_apply` py:390, `migrate_publish` py:652, `migrate_rollback` py:742). Rust routes through
  `jdex_cmd.rs:615 migrate` into `commands/jdex_migrate.rs` (`dry_run` rs:503, `apply` rs:589,
  `publish` rs:1015, `rollback` rs:1246).
- **`atlas auth`** is one Click command with an action argument (`login`, `list`, `logout`, `status`);
  the parity cases are `auth-status-*`, `auth-list-*`, `auth-login-ssh`, `auth-logout-unknown-host` and
  `auth-unknown-action`.
- **`atlas recall run`** is handled by `commands/search.py` `run_scoped` in both engines (the command
  was renamed from search; the module name was kept). The other `recall` subcommands live in
  `commands/recall.*`.
- **`atlas recall index build`** is a deprecated alias of `atlas index build`, kept in both engines.

## Backtracking

- Requirement -> command: see the Requirements column, or `reverse_index.requirement_to_commands` in
  [manifest.json](../sources/manifest.json).
- Command -> module internals: [concern map](../modules/concern-map.memory.md).
- Command -> behaviour evidence: [parity suite](../parity/parity-suite.memory.md).

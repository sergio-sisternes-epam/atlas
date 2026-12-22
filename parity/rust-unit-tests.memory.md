---
type: "memory"
title: "Rust unit test inventory (142 + 1 ignored)"
created: "2026-12-22"
description: "The Rust crate carries 143 #[test] functions in #[cfg(test)] modules: 142 run under cargo test and 1 (pyyaml_dump differential_cases_from_env) is #[ignore] and opt-in."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: parity/parity-suite.memory.md
    kind: related
  - path: modules/module-pairs.memory.md
    kind: related
---

# Rust unit test inventory (142 + 1 ignored)

The Rust crate carries 143 #[test] functions in #[cfg(test)] modules: 142 run under cargo test and 1 (pyyaml_dump differential_cases_from_env) is #[ignore] and opt-in.

Source: `sergio-sisternes-epam/atlas` at commit `aa2177163476fce17dce9419290bd0ff9d484a04` (branch `feat/v0.15.0-rust-cli`, PR #86 stacked on #85 and #84).

## Counting method

A static count of `#[test]` attributes per file under `rust/src/`, cross-checked against the PR #86
verification line `cargo test ... # 142 passed, 1 ignored (opt-in YAML differential)`. The ignored
test is `rust/src/pyyaml_dump.rs` `differential_cases_from_env` (`#[test] #[ignore]`). It replays
externally generated PyYAML cases, which is how the PR's "145k random cases" claim for `safe_dump`
parity was exercised. CI runs the tests with `cargo test --manifest-path rust/Cargo.toml --workspace --locked`
(`.github/workflows/rust-ci.yml`).

Totals by area: (crate root): 20 / cli: 7 / commands: 22 / core: 94.

## Per file

| File (`rust/src/`) | `#[test]` |
| --- | --- |
| `pyyaml_dump.rs` | 11 |
| `cli/mod.rs` | 5 |
| `commands/validate_checks.rs` | 5 |
| `core/mesh_scope.rs` | 5 |
| `core/meshfile.rs` | 5 |
| `commands/jdex_cmd.rs` | 4 |
| `core/gitops.rs` | 4 |
| `core/raw.rs` | 4 |
| `core/fleet_policy.rs` | 3 |
| `core/frontmatter.rs` | 3 |
| `core/gitcmd.rs` | 3 |
| `core/graph.rs` | 3 |
| `core/index_location.rs` | 3 |
| `core/owned_lock.rs` | 3 |
| `pyjson.rs` | 3 |
| `pyyaml.rs` | 3 |
| `cli/textwrap.rs` | 2 |
| `commands/jdex_migrate.rs` | 2 |
| `commands/memory_migrate.rs` | 2 |
| `commands/mv.rs` | 2 |
| `commands/mv_yaml.rs` | 2 |
| `commands/search.rs` | 2 |
| `core/compile_v015.rs` | 2 |
| `core/drivers/fts5.rs` | 2 |
| `core/drivers/nanograph.rs` | 2 |
| `core/drivers/scan.rs` | 2 |
| `core/eligibility.rs` | 2 |
| `core/github_driver.rs` | 2 |
| `core/ignore_guard.rs` | 2 |
| `core/index_publish.rs` | 2 |
| `core/jdex.rs` | 2 |
| `core/jsonschema.rs` | 2 |
| `core/mesh_recall.rs` | 2 |
| `core/overlay.rs` | 2 |
| `core/paths.rs` | 2 |
| `core/provenance.rs` | 2 |
| `core/pydt.rs` | 2 |
| `core/raw_util.rs` | 2 |
| `core/recall_config.rs` | 2 |
| `core/recall_index.rs` | 2 |
| `core/receipts.rs` | 2 |
| `core/schema.rs` | 2 |
| `core/schema_upgrade.rs` | 2 |
| `util.rs` | 2 |
| `commands/index.rs` | 1 |
| `commands/ingest.rs` | 1 |
| `commands/migrate.rs` | 1 |
| `core/capabilities.rs` | 1 |
| `core/claimtext.rs` | 1 |
| `core/driver_overlay.rs` | 1 |
| `core/drivers/subprocess_env.rs` | 1 |
| `core/drivers/tgrep.rs` | 1 |
| `core/engine_preference.rs` | 1 |
| `core/identity.rs` | 1 |
| `core/jsonutil.rs` | 1 |
| `core/markdown_links.rs` | 1 |
| `core/mesh.rs` | 1 |
| `core/projection.rs` | 1 |
| `core/pyval.rs` | 1 |
| `core/recall_filters.rs` | 1 |
| `core/redirects.rs` | 1 |
| `core/retrieve.rs` | 1 |
| `core/xref.rs` | 1 |
| `out.rs` | 1 |

## Role relative to parity

Unit tests pin Python-compatibility primitives that the CLI-level suite can't reach cheaply: Click
short-help truncation (`cli/mod.rs`), `textwrap`, `json.dumps` float repr (`pyjson.rs`), the YAML 1.1
resolvers and emitter, `datetime.fromisoformat` (`core/pydt.rs`), mesh scope encoding, lock ownership
and fleet-policy decisions. Observable CLI behaviour is checked by the
[parity suite](parity-suite.memory.md).

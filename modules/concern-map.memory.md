---
type: "memory"
title: "Core and support module map by concern"
created: "2026-12-22"
description: "Core behaviour is grouped into nine concerns (serialisation, frontmatter, OKF validation, mesh, FTS5/BM25 recall, graph, JDex, raw/evidence, gitops); each concern names its Python and Rust entry points."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: modules/module-pairs.memory.md
    kind: related
  - path: commands/command-map.memory.md
    kind: related
  - path: requirements/pr84-sgmr-raw-and-jdex.md
    kind: related
  - path: parity/known-divergences.memory.md
    kind: related
---

# Core and support module map by concern

Core behaviour is grouped into nine concerns (serialisation, frontmatter, OKF validation, mesh, FTS5/BM25 recall, graph, JDex, raw/evidence, gitops); each concern names its Python and Rust entry points.

Source: `sergio-sisternes-epam/atlas` at commit `aa2177163476fce17dce9419290bd0ff9d484a04` (branch `feat/v0.15.0-rust-cli`, PR #86 stacked on #85 and #84). Paths: Python under `scripts/atlas_cli/`, Rust under `rust/src/`. `file:line fn`.

## 1. YAML / JSON serialisation

| Concern | Python | Rust |
| --- | --- | --- |
| JSON output | stdlib `json.dumps` | `pyjson.rs` (byte-identical) |
| Strict JSON load | `core/jsonutil.py:` `loads_strict`, `load_strict` | `core/jsonutil.rs` `loads_strict`, `load_strict` |
| YAML load | PyYAML `SafeLoader` | `pyyaml.rs` |
| YAML dump | PyYAML `safe_dump` | `pyyaml_dump.rs` |
| JSON Schema | `jsonschema` package + `schemas/*.json` | `core/jsonschema.rs` (Draft 2020-12 subset; schemas embedded) |
| Canonical JSON for receipts | `core/receipts.py` `jcs`, `signed_bytes` | `core/receipts.rs` `jcs`, `signed_bytes` |

## 2. Frontmatter

`core/frontmatter.py` `split_fm`, `split_fm_v2`, `read_page`, `leftover_prose` -> `core/frontmatter.rs` (same names).
Claim text normalisation: `core/claimtext.py` `normalise_claim_text`, `normalised_contains` -> `core/claimtext.rs`.

## 3. OKF validation / compile

| Concern | Python | Rust |
| --- | --- | --- |
| Command orchestration | `commands/validate.py:1108 run` | `commands/validate.rs:54 run`, `:96 run_args` |
| Memory layers (missing gist, gist parents) | `commands/validate.py:714 _memory_findings` | `commands/validate_checks.rs:1015 memory_findings` |
| Schema folder + index cue | `:907 _schema_folder_findings`, `:1048 _schema_cue_findings` | `:1187 schema_folder_findings`, `:1318 schema_cue_findings` |
| Memory rung / contract shape | `:574 _memory_rung`, `:652 _memory_contract` | `:832 memory_rung`, `:928 memory_contract` |
| Internal links | `:212 _check_internal_links` + `core/markdown_links.py` | `:363 check_internal_links` + `core/markdown_links.rs` |
| Contract / schema loading | `core/schema.py` `find_contract_path`, `load_schema` | `core/schema.rs` (same names) |
| Capabilities (0.14.0) | `core/capabilities.py` `locked_contract`, `contract_codes` | `core/capabilities.rs` |
| v0.15 compile add-ons | `core/compile_v015.py` `run`, `write_eligibility`, `link_findings` | `core/compile_v015.rs` (same names) |
| Overlays / schema install | `core/overlay.py`, `core/schema_upgrade.py` | `core/overlay.rs`, `core/schema_upgrade.rs` |

## 4. Mesh

`core/mesh.py` `discover_fragments`, `consolidate`; `core/meshfile.py` `find_project_root`, `load`;
`core/mesh_scope.py` `node_id`, `encode_path`; `core/mesh_recall.py` `fuse` (RRF), `resolve_settings`;
`core/xref.py` `inbound`; `core/index_location.py` `mesh_match` -> the same-named `rust/src/core/*.rs` modules
and functions. The `mesh` and `mesh-default` fixtures (62 parity cases) cover them.

## 5. FTS5 / BM25 recall

| Concern | Python | Rust |
| --- | --- | --- |
| Query pipeline | `commands/search.py:639 run_scoped`, `search`, `render` | `commands/search.rs:825 run_scoped` |
| Recall core | `core/recall.py` `run_recall` | `core/recall.rs` `run_recall`; filters in `core/recall_filters.rs` |
| FTS5 driver | `core/drivers/fts5.py` `query_tokens`, `escape_query`, `search_eligible` | `core/drivers/fts5.rs` (rusqlite bundled SQLite, FTS5) |
| Index build / publish | `core/recall_index.py`, `core/index_publish.py` | `core/recall_index.rs`, `core/index_publish.rs` |
| Engine choice | `core/engine_preference.py` `resolve_engine`; `core/recall_config.py` | `core/engine_preference.rs`; `core/recall_config.rs` |
| Eligibility / projection | `core/eligibility.py` `compute`; `core/projection.py` `eligible_paths` | `core/eligibility.rs`; `core/projection.rs` |
| Other drivers | `core/drivers/scan.py`, `tgrep.py`, `nanograph.py`, `subprocess_env.py` | `core/drivers/*.rs` (same names) |

## 6. Graph

`core/graph.py` `load_source`, `relation_vocabulary` + `commands/graph.py` `run_nodes`/`run_edges`/`run_neighbours`/`run_drivers`/`run_export`
-> `core/graph.rs` + `commands/graph.rs` (same names). Platform matrix: `core/driver_overlay.py` -> `core/driver_overlay.rs`.

## 7. JDex

`core/jdex.py` `parse_registry_text`, `registry_path`; `core/fleet_policy.py` `resolve_binding`, `validate_document`, `parse_now`;
`core/redirects.py` `load`, `dump`, `is_inbox_path`; `commands/jdex_cmd.py` `compliance`/`check`/`verify`/`archive`
-> `core/jdex.rs`, `core/fleet_policy.rs`, `core/redirects.rs`, `commands/jdex_cmd.rs`, with migration in `commands/jdex_migrate.rs`
and the `mv` YAML rewriting in `commands/mv_yaml.rs`. Requirements R84-JDX, R84-JMIG, R84-JARC, R84-MV.

## 8. Raw / evidence

`core/raw.py` `split_envelope`, `validate_store` (py:823), `is_raw_path`; `core/receipts.py`; `core/provenance.py` `raw_edges`, `line_range`;
`commands/ingest.py:272 run`; `commands/evidence.py` `show`/`selector`/`inspect`/`verify`
-> `core/raw.rs` (+ `core/raw_util.rs`), `core/receipts.rs`, `core/provenance.rs`, `commands/ingest.rs:655 run`, `commands/evidence.rs`.
Requirements R84-RAW, R84-ADM, R84-EVD.

## 9. Gitops, auth and locking

`core/gitops.py` (28 shared functions, e.g. `has_git`, `run_git`, `git_root`, `is_dirty`), `core/gitcmd.py`, `core/auth.py` `resolve_auth`,
`core/authstore.py`, `core/github_driver.py`, `core/identity.py`, `core/translate.py`, `core/owned_lock.py` (class-based),
`core/ignore_guard.py` `guard_indexes` -> the same-named Rust modules. `commands/mount.py`, `resolve.py`, `storecmd.py`, `authcmd.py`
-> `commands/*.rs`.

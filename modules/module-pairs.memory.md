---
type: "memory"
title: "Module-by-module Python to Rust pairs"
created: "2026-12-22"
description: "Every Python module under scripts/atlas_cli/core, core/drivers and commands has a same-named Rust module under rust/src; 20 extra Rust files carry the CLI front end, Python-compatible serialisation and split-out helpers."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: commands/command-map.memory.md
    kind: related
  - path: modules/concern-map.memory.md
    kind: related
  - path: sources/source-manifest.memory.md
    kind: related
---

# Module-by-module Python to Rust pairs

Every Python module under scripts/atlas_cli/core, core/drivers and commands has a same-named Rust module under rust/src; 20 extra Rust files carry the CLI front end, Python-compatible serialisation and split-out helpers.

Source: `sergio-sisternes-epam/atlas` at commit `aa2177163476fce17dce9419290bd0ff9d484a04` (branch `feat/v0.15.0-rust-cli`, PR #86 stacked on #85 and #84).

## Paired modules

"Shared" = public top-level functions with the same name in both files
(Python `def name` at module level, Rust `pub fn name`), shown as `name`
(python line/rust line); up to four are listed. A low ratio means Python
helpers became private Rust functions or moved to a split-out file, not that
the module is missing.

| Python (`scripts/atlas_cli/`) | Py lines | Rust (`rust/src/`) | Rs lines | Shared | Shared entry points (py/rs line) |
| --- | --- | --- | --- | --- | --- |
| `core/auth.py` | 139 | `core/auth.rs` | 126 | 4/4 | `env_token` (71/59), `gh_token` (88/78), `interactive_login` (100/88), `resolve_auth` (112/99) |
| `core/authstore.py` | 79 | `core/authstore.rs` | 159 | 6/6 | `auth_path` (13/32), `load` (19/41), `save` (34/73), `upsert_host` (41/101) |
| `core/capabilities.py` | 179 | `core/capabilities.rs` | 252 | 10/10 | `contract_path` (61/64), `locked_contract` (66/73), `contract_codes` (75/87), `finding` (89/113) |
| `core/claimtext.py` | 503 | `core/claimtext.rs` | 643 | 5/5 | `normalise_claim_text` (308/421), `normalised_contains` (324/437), `is_navigation_line` (365/454), `navigation_only_lines` (411/516) |
| `core/compile_v015.py` | 236 | `core/compile_v015.rs` | 338 | 4/4 | `mesh_context` (45/46), `link_findings` (63/69), `run` (136/167), `write_eligibility` (228/301) |
| `core/driver_overlay.py` | 252 | `core/driver_overlay.rs` | 248 | 4/9 | `normalise_machine` (52/76), `current_platform` (85/101), `platform_label` (91/106), `describe_all` (245/179) |
| `core/eligibility.py` | 361 | `core/eligibility.rs` | 559 | 8/8 | `compute` (153/256), `digest` (261/393), `allowed_paths` (266/406), `manifest_path` (283/443) |
| `core/engine_preference.py` | 377 | `core/engine_preference.rs` | 553 | 10/10 | `allowed_text` (77/104), `schema_default` (88/124), `resolve_engine` (94/141), `fallback_note` (138/208) |
| `core/fleet_policy.py` | 618 | `core/fleet_policy.rs` | 1100 | 9/9 | `parse_instant` (54/77), `parse_now` (64/92), `resolve_binding` (111/208), `validate_document` (199/357) |
| `core/frontmatter.py` | 224 | `core/frontmatter.rs` | 314 | 5/5 | `split_fm` (25/88), `split_fm_v2` (123/216), `read_page` (202/243), `leftover_prose` (212/256) |
| `core/gitcmd.py` | 137 | `core/gitcmd.rs` | 380 | 12/12 | `git` (22/155), `out` (41/188), `is_repo` (45/193), `head_commit` (59/214) |
| `core/github_driver.py` | 155 | `core/github_driver.rs` | 207 | 5/5 | `github_hostname` (16/12), `host_is_github` (28/28), `ruleset_targets_branch` (33/37), `ruleset_payload` (41/53) |
| `core/gitops.py` | 827 | `core/gitops.rs` | 1099 | 28/28 | `has_git` (21/23), `run_git` (25/63), `git_root` (49/67), `is_dirty` (56/75) |
| `core/graph.py` | 623 | `core/graph.rs` | 1034 | 22/22 | `load_source` (48/80), `relation_vocabulary` (100/166), `normalise_text` (111/186), `scalar_fields` (124/196) |
| `core/identity.py` | 94 | `core/identity.rs` | 227 | 3/3 | `normalise` (20/106), `parse_pointer` (24/110), `fold_host` (66/166) |
| `core/ignore_guard.py` | 349 | `core/ignore_guard.rs` | 533 | 7/7 | `is_warning` (83/108), `guard_index` (220/359), `guard_indexes` (234/370), `ensure_mesh_lock_ignored` (263/392) |
| `core/index_location.py` | 481 | `core/index_location.rs` | 659 | 18/18 | `require_directory` (95/95), `clear_cache` (121/149), `safe_id_path` (125/154), `mesh_match` (160/219) |
| `core/index_publish.py` | 226 | `core/index_publish.rs` | 340 | 12/12 | `new_name` (56/72), `fsync_path` (60/77), `fsync_tree` (79/97), `write_json_atomic` (88/117) |
| `core/jdex.py` | 593 | `core/jdex.rs` | 1150 | 21/21 | `extract_index_block` (94/141), `parse_registry_text` (118/249), `registry_rel` (166/329), `registry_path` (170/334) |
| `core/jsonutil.py` | 49 | `core/jsonutil.rs` | 219 | 2/3 | `loads_strict` (35/86), `load_strict` (44/171) |
| `core/markdown_links.py` | 71 | `core/markdown_links.rs` | 154 | 1/1 | `reference_destinations` (14/49) |
| `core/mesh.py` | 225 | `core/mesh.rs` | 367 | 3/3 | `discover_fragments` (21/51), `validate_entry` (80/140), `consolidate` (103/179) |
| `core/mesh_recall.py` | 394 | `core/mesh_recall.rs` | 589 | 8/8 | `parse_rrf_k` (82/56), `resolve_settings` (96/70), `tier_of` (165/154), `fuse` (170/180) |
| `core/mesh_scope.py` | 876 | `core/mesh_scope.rs` | 1366 | 15/15 | `encode_path` (183/263), `decode_path` (197/302), `node_id` (202/311), `parse_node_id` (210/325) |
| `core/meshfile.py` | 592 | `core/meshfile.rs` | 1365 | 23/24 | `find_project_root` (121/313), `mesh_path` (129/323), `load` (133/331), `load_for_location` (147/346) |
| `core/overlay.py` | 545 | `core/overlay.rs` | 719 | 21/21 | `extension_key` (58/66), `overlay_dir` (75/78), `overlay_path` (79/82), `receipt_path` (83/86) |
| `core/owned_lock.py` | 379 | `core/owned_lock.rs` | 553 | 0/0 | (class-based; see file) |
| `core/paths.py` | 300 | `core/paths.rs` | 449 | 18/18 | `store_root` (26/146), `has_contract_file` (32/153), `skipping_symlinks` (47/162), `mesh_walks` (59/168) |
| `core/projection.py` | 369 | `core/projection.rs` | 521 | 11/11 | `eligible_paths` (77/111), `projection_inputs` (122/169), `inputs_digest` (179/227), `cheap_fingerprint` (184/249) |
| `core/provenance.py` | 287 | `core/provenance.rs` | 496 | 7/7 | `page_meta` (38/48), `resolve_target` (53/69), `raw_edges` (71/90), `line_range` (128/171) |
| `core/raw.py` | 895 | `core/raw.rs` | 1691 | 25/25 | `load_yaml` (107/94), `sha256_hex` (134/148), `sha256_tag` (138/152), `split_envelope` (142/170) |
| `core/recall.py` | 342 | `core/recall.rs` | 528 | 1/2 | `run_recall` (88/160) |
| `core/recall_config.py` | 326 | `core/recall_config.rs` | 418 | 12/13 | `validate_against` (123/121), `fts5_available` (137/128), `driver_supported` (150/136), `default_recall_block` (161/154) |
| `core/recall_index.py` | 588 | `core/recall_index.rs` | 871 | 17/17 | `index_root` (47/104), `legacy_root` (51/108), `current_pointer` (59/114), `has_new_index` (86/147) |
| `core/receipts.py` | 121 | `core/receipts.rs` | 263 | 6/6 | `jcs` (24/19), `signed_bytes` (51/47), `schema` (61/59), `schema_errors` (66/66) |
| `core/redirects.py` | 245 | `core/redirects.rs` | 548 | 9/9 | `is_inbox_path` (38/73), `path_problem` (42/77), `load` (60/124), `dump` (83/203) |
| `core/retrieve.py` | 138 | `core/retrieve.rs` | 236 | 7/7 | `is_exit_value` (14/15), `is_exit_page` (18/21), `is_visible` (23/25), `build_incoming` (31/40) |
| `core/schema.py` | 458 | `core/schema.rs` | 534 | 18/18 | `find_contract_path` (47/64), `contract_filename` (92/108), `load_schema` (97/115), `is_unstamped_full_beta2_init` (144/139) |
| `core/schema_upgrade.py` | 289 | `core/schema_upgrade.rs` | 420 | 5/5 | `acquire_store_lock` (77/66), `release_store_lock` (92/82), `lock_held_message` (103/95), `preview` (133/118) |
| `core/translate.py` | 23 | `core/translate.rs` | 25 | 2/2 | `remote_url` (9/6), `git_env` (17/18) |
| `core/xref.py` | 102 | `core/xref.rs` | 195 | 4/4 | `members` (48/71), `refs_in` (60/102), `inbound` (90/148), `member_root` (98/161) |
| `core/drivers/fts5.py` | 150 | `core/drivers/fts5.rs` | 254 | 4/4 | `query_tokens` (30/30), `escape_query` (56/59), `search` (67/90), `search_eligible` (131/202) |
| `core/drivers/nanograph.py` | 793 | `core/drivers/nanograph.rs` | 1225 | 4/5 | `query_ident` (79/59), `infer_init_project_dir` (83/72), `scrub_generation` (103/102), `generate_queries` (138/174) |
| `core/drivers/scan.py` | 62 | `core/drivers/scan.rs` | 143 | 3/3 | `tokenise` (13/27), `score_page` (17/40), `search` (39/73) |
| `core/drivers/subprocess_env.py` | 81 | `core/drivers/subprocess_env.rs` | 102 | 4/4 | `set_test_passthrough_prefixes` (54/48), `reset_test_passthrough` (60/52), `denied` (65/57), `external_driver_env` (70/63) |
| `core/drivers/tgrep.py` | 322 | `core/drivers/tgrep.rs` | 451 | 7/7 | `find_binary` (43/41), `capability` (48/46), `index_dir` (74/84), `legacy_index_dir` (81/88) |
| `commands/authcmd.py` | 63 | `commands/authcmd.rs` | 121 | 1/1 | `run` (11/12) |
| `commands/evidence.py` | 465 | `commands/evidence.rs` | 834 | 7/7 | `tokens` (39/38), `effective_budget` (51/57), `show` (124/208), `selector` (256/428) |
| `commands/graph.py` | 296 | `commands/graph.rs` | 458 | 5/5 | `run_nodes` (112/165), `run_edges` (141/188), `run_neighbours` (169/232), `run_export` (246/355) |
| `commands/idcmd.py` | 33 | `commands/idcmd.rs` | 31 | 1/1 | `run` (9/8) |
| `commands/index.py` | 806 | `commands/index.rs` | 1435 | 6/9 | `unavailable_warning` (292/433), `run_build` (434/750), `run_set` (592/958), `run_unset` (601/983) |
| `commands/ingest.py` | 632 | `commands/ingest.rs` | 1281 | 3/3 | `admission_command` (64/147), `append_derived_from` (102/256), `run` (272/655) |
| `commands/init.py` | 200 | `commands/init.rs` | 245 | 1/1 | `run` (100/116) |
| `commands/jdex_cmd.py` | 1339 | `commands/jdex_cmd.rs` | 1400 | 4/13 | `compliance` (982/893), `check` (1069/1069), `verify` (1087/1117), `archive` (1264/1186) |
| `commands/memory_migrate.py` | 1295 | `commands/memory_migrate.rs` | 1584 | 1/1 | `run` (620/45) |
| `commands/migrate.py` | 101 | `commands/migrate.rs` | 180 | 1/1 | `run` (12/53) |
| `commands/mount.py` | 420 | `commands/mount.rs` | 506 | 2/2 | `default_mount` (35/21), `run` (39/25) |
| `commands/mv.py` | 558 | `commands/mv.rs` | 1242 | 3/3 | `plan_move` (241/509), `execute` (414/880), `run` (467/1007) |
| `commands/promote.py` | 219 | `commands/promote.rs` | 274 | 1/1 | `run` (113/147) |
| `commands/recall.py` | 354 | `commands/recall.rs` | 464 | 7/8 | `run_profiles` (100/145), `run_show` (144/201), `run_status` (174/241), `run_validate` (226/333) |
| `commands/resolve.py` | 75 | `commands/resolve.rs` | 86 | 2/2 | `default_mount` (15/13), `run` (19/21) |
| `commands/schema_cmd.py` | 502 | `commands/schema_cmd.rs` | 623 | 5/5 | `run_new` (60/106), `run_install` (141/201), `run_uninstall` (270/344), `run_memory_rung` (402/514) |
| `commands/search.py` | 1000 | `commands/search.rs` | 1459 | 3/4 | `run_scoped` (639/825), `search` (682/889), `render` (908/1281) |
| `commands/storecmd.py` | 567 | `commands/storecmd.rs` | 731 | 2/2 | `run_init` (87/89), `run_rehost` (111/133) |
| `commands/validate.py` | 1532 | `commands/validate.rs` | 588 | 1/1 | `run` (1108/54) |

## Rust-only support files

| Rust file | Lines | Role (Python counterpart) |
| --- | --- | --- |
| `main.rs` | 33 | Process entry (`scripts/atlas.py`, `atlas_cli/__main__.py`) |
| `cli/mod.rs` | 841 | Click 8.1-compatible parser, usage errors (exit 2), help layout (Click itself) |
| `cli/spec.rs` | 714 | Command tree transcribed from `cli.py` decorators |
| `cli/textwrap.rs` | 183 | Python `textwrap` / Click `wrap_text` |
| `commands/mod.rs` | 86 | Command-path dispatch (Click routing) |
| `commands/validate_checks.rs` | 1447 | Split from `commands/validate.py` (page/link/layer/schema checks) |
| `commands/jdex_migrate.rs` | 1481 | Split from `commands/jdex_cmd.py` (migrate plan/apply/publish/rollback) |
| `commands/mv_yaml.rs` | 424 | Split from `commands/mv.py` (`_path_scalars` / `_yaml_scalar` textual YAML rewrites) |
| `pyjson.rs` | 254 | Byte-identical `json.dumps` (indent, `sort_keys`, `ensure_ascii`, float repr) |
| `pyyaml.rs` | 488 | PyYAML `SafeLoader` YAML 1.1 resolvers over `yaml-rust2` |
| `pyyaml_dump.rs` | 1151 | PyYAML `safe_dump` emitter (identical on 145k random cases per PR #86) |
| `core/jsonschema.rs` | 611 | Draft 2020-12 subset validator (the `jsonschema` package); embeds `scripts/atlas_cli/schemas/*.json` via `include_str!` |
| `core/pydt.rs` | 310 | `datetime.fromisoformat` (3.13 grammar) and formatting |
| `core/pyval.rs` | 261 | Python dict/list truthiness and comparison semantics over `serde_json::Value` |
| `core/raw_util.rs` | 261 | Stdlib helpers shared by the raw/provenance/JDex ports |
| `core/recall_filters.rs` | 74 | `_FIELD_TOKEN` filters shared by `core/recall.py` and `commands/search.py` |
| `out.rs` | 87 | `print()` / `print(file=sys.stderr)` buffering |
| `util.rs` | 167 | `shutil.which` and similar stdlib equivalents |
| `core/mod.rs`, `core/drivers/mod.rs` | 47, 7 | Module declarations |

## Python-only files

- `scripts/atlas_cli/experimental_rust.py`: the engine selector and parallel-run harness. It has no Rust
  counterpart by design, because it is what runs Rust.
- `scripts/atlas_optimise.py`: a separate helper outside the native port (stated in `rust/PARITY.md`).
- `scripts/testing/atlas_test_cli.py`: a test-only entry (`ATLAS_TEST_PLATFORM`), never shipped as a native path.

## Size

At this commit `scripts/atlas_cli/**/*.py` totals 26,381 lines, and `rust/src/**/*.rs` totals 44,910 lines
(including `#[cfg(test)]` modules).

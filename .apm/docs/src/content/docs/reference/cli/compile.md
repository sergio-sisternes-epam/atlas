---
title: atlas compile and atlas validate
description: The hard gate for an Atlas store — options, ordered pipeline, what it writes, JSON output and exit codes.
---

`atlas compile` is the gate every write ends on: a store change is not "stored" until compile exits `0`. It checks the contract file, that `staging/` is empty, every page's frontmatter, type, body and links, page contracts, memory layers, and — on stores using contract 0.14.0 features (v0.15.0, draft) — raw evidence, provenance edges, redirects, JDex rules and fleet policy. When the store is green it also publishes derived artefacts. `atlas validate` is the same command: both call one implementation with identical options. See [Compile and recall](/atlas/concepts/compile-and-recall/) for the concepts and [Compile failures](/atlas/troubleshooting/compile-failures/) for fixes.

## Synopsis

```bash
atlas compile [--root <store>] [--type <type>] [--path <prefix>] [--dry-run] [--verify-payloads]
              [--fleet-policy <src>] [--fleet-compliance] [--migration-check] [--now <rfc3339>] [--json]
atlas validate [same options]
```

## Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--root` | path | current directory | Atlas store root. |
| `--json` | flag | off | Machine-readable output. |
| `--type` | text | — | Focus the page walk on this frontmatter type. |
| `--path` | text | — | Focus the page walk on this store-relative prefix. |
| `--dry-run` | flag | off | Report findings only; never write `mesh.json` or publish the recall index. |
| `--verify-payloads` | flag | off | Stream every referenced LFS object and inline body and verify SHA-256 and size (default: pointers only, no downloads). |
| `--fleet-policy` | file or `atlas://` URI | — | Fleet policy source; overrides `ATLAS_FLEET_POLICY` and the host binding. |
| `--fleet-compliance` | flag | off | Fleet reporting mode: `JDEX-POLICY-UNKNOWN` is critical. |
| `--migration-check` | flag | off | Verify cross-store references after moves (`JDEX-LINK-UNRESOLVED`). |
| `--now` | RFC 3339 | wall clock (UTC) | Deterministic clock for enforcement and inbox-age decisions. |
| `--help` | flag | | Show help and exit. |

## Behaviour

### Ordered pipeline

1. **Clock.** Parse `--now`; an invalid value fails immediately with exit `2`.
2. **Contract.** Load the single root contract (`CONTRACT.json` or `SCHEMA.json`; both or neither is `schema_present`). Check stamp and shape (`stamp_shape`, `schema_shape`), merge `schema.d/` overlays and their receipts, validate against the shipped contract (`schema_contract`) and, for SCHEMA 2.0, the store schema (`schema_v2`).
3. **Focus.** Resolve `--path` (an invalid prefix is critical `focus_path` and skips the page walk).
4. **Memory layers.** Check `memory.rung` and the memory contract, schema-folder rules (`schema_folder`, `schema_missing_from_index`, `stale_upper_page`), schema-cue claims when `compile.structure.mode` is not `off`, and memory findings (`legacy_document`, `missing_gist`, `gist_parent`, `frame_members`) at the severity set by the rung (default `info`).
5. **Mesh fragments.** Merge `mesh.fragment.json`-style fragments into `mesh.json`; warn `atlas_uri_unmounted` for `atlas://` ids that are not in `atlas-mesh.json`.
6. **Staging.** Any file in the staging directory is critical `no_answerable_in_staging`.
7. **Pages.** For each concept page: `frontmatter`, `okf_compliance` (missing `type`), `not_just_links`, `internal_links`, `relates_to`, and page-contract warnings. A page can suppress one of its own findings with `<!-- atlas-ignore: rule_id -->`.
8. **Store cues.** `schema_type_contract` and `index_md_present` warnings.
9. **Contract 0.14.0 checks.** Capabilities, raw envelopes and receipts, provenance selectors and `RAW-ORPHAN`, redirects and cross-store links (`LINK-INTO-INBOX`; `JDEX-LINK-UNRESOLVED` with `--migration-check`), JDex rules when the capability is enabled, then the fleet policy decision.
10. **Publish** (see below).

### What is written, and when

| Artefact | Written when |
|---|---|
| `mesh.json` at the store root | Fragments exist and are conflict-free, and not `--dry-run`. |
| Recall generation (FTS5) under the project's `.atlas/indexes/` | Not `--dry-run`, not focused, no critical findings, and SCHEMA 2.0 recall is enabled. A publish failure is critical `recall_index`. |
| Eligibility manifest `.atlas/indexes/eligibility/<atlas-id>/eligibility.json` | Contract 0.14.0 surfaces are active (capabilities block, redirects file, raw files, or a fleet-policy binding / `--fleet-policy`), not `--dry-run`, not focused, no critical findings. A failure is only `info` `eligibility_manifest`. |
| Preferred-engine index refresh | A preferred engine is configured (see [atlas index](/atlas/reference/cli/engine-index/)), recall is not enabled, not `--dry-run`, not focused, no critical findings. Never changes the exit code. |
| Git `info/exclude` rules `/.atlas/indexes/` and `/.atlas-index/` | Every non-dry run, if not already ignored. Reported as `info` (`atlas_indexes_ignored`, `atlas_index_ignored`); a failure is a non-blocking warning. |

Compile never edits pages, commits or pushes. `.atlas/indexes/` is derived data in the consuming project and is kept out of commits by the ignore rules.

:::note
A focused run (`--type` or `--path`) never publishes anything: a recall generation must cover the whole store.
:::

## Output

Text output lists `CRITICAL`, `WARNINGS` and `INFO` groups as `[id] path: message`, a `mesh:` line, and a verdict: `ok — no issues`, `ok — informational findings only`, `ok — non-blocking external dependency warnings only`, `ok — warnings only` or `FAIL — critical issues present`. Focused runs add `scope: type=… path=… pages=N` and the matching pages.

`--json` top-level keys:

| Key | Content |
|---|---|
| `root`, `ok` | Store root; `true` when there are no critical findings. |
| `critical`, `warnings`, `info` | Arrays of `{id, path, msg, …}` findings. |
| `staging_dir`, `staging_count` | Staging folder name and file count. |
| `type`, `path`, `page_count`, `pages` | Focus inputs and matched pages (`null` when unfocused). |
| `mesh` | `fragment_count`, `written`, `atlas_count`, `note`. |
| `recall_index` | Publish result, `{"published": false, "reason": "dry_run"}`, or `null`. |
| `dry_run`, `memory_rung` | Echoed flag; effective rung (`info`, `warn`, `error`). |
| `capabilities`, `policy`, `jdex`, `raw`, `eligibility` | Only when contract 0.14.0 surfaces are active. |

## Exit codes

| Code | Meaning |
|---|---|
| `0` | No critical findings and no actionable warnings. Info findings and non-blocking warnings are allowed. |
| `1` | At least one actionable warning (for example `index_md_present`, `page_contract`). |
| `2` | At least one critical finding, or an invalid `--now`. |

Non-blocking warnings: `atlas_uri_unmounted`, `preferred_engine_invalid`, `preferred_index_failed`, `atlas_indexes_ignore_failed`, `atlas_index_ignore_failed`, `JDEX-MIGRATION-PENDING`, `JDEX-POLICY-UNKNOWN` (unless `--fleet-compliance`), `RAW-ORPHAN`, `SELECTOR-OVERLAP`, `REDIRECT-CHAIN`, `JDEX-RULE`. Full lists: [Diagnostics](/atlas/reference/diagnostics/) and [Exit codes](/atlas/reference/exit-codes/).

## Examples

A first run on a store with a raw capture nobody cites yet:

```text
$ atlas compile --root <store>
atlas validate — root=<store>
WARNINGS (1):
  [RAW-ORPHAN] notes/2026-12-01-meeting-87ec10d2.raw.md: no memory derives from this capture
INFO (3):
  [missing_gist] notes/alpha.memory.md: no gist is derived_from this memory page.
  [atlas_indexes_ignored] <store>/.git/info/exclude: added '/.atlas/indexes/' to git info/exclude so derived indexes stay untracked
  [atlas_index_ignored] <store>/.git/info/exclude: added '/.atlas-index/' to git info/exclude so the recall index stays untracked
mesh: no mesh fragments found — mesh step skipped
ok — non-blocking external dependency warnings only
[exit 0]
```

Fleet policy evaluated at a fixed instant, after the enforcement date:

```text
$ atlas compile --root <store> --fleet-policy <tmp>/fleet-policy.json --now 2027-06-01T09:00:00+02:00
atlas validate — root=<store>
CRITICAL (1):
  [JDEX-REQUIRED] CONTRACT.json: managed store lacks JDex after enforcement (2027-06-01T00:00:00+02:00)
INFO (1):
  [missing_gist] notes/alpha.memory.md: no gist is derived_from this memory page.
mesh: no mesh fragments found — mesh step skipped
FAIL — critical issues present
[exit 2]
```

Preview without writing anything, focused on one folder, for CI logs:

```bash
atlas compile --root <store> --path notes --dry-run --json
```

For a merge gate, see [CI compile gate](/atlas/guides/ci-compile-gate/).

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/core/mesh.py`
- `scripts/atlas_cli/core/eligibility.py`
- `scripts/atlas_cli/core/engine_preference.py`
- `scripts/atlas_cli/core/ignore_guard.py`
- `scripts/atlas_cli/core/recall_index.py`
- `SKILL.md`

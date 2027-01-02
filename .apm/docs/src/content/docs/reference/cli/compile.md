---
title: atlas compile and atlas validate
description: The hard gate for an Atlas store — options, ordered pipeline, what it writes, JSON output and exit codes.
---

`atlas compile` is the gate every write ends on: a store change is not "stored" until compile exits `0`. It checks the contract file, that `staging/` is empty, every page's frontmatter, type, body and links, page contracts and memory layers. On every store with a loadable contract it also runs the capability checks: raw evidence, provenance edges, redirects, cross-store links, JDex rules (when JDex is enabled) and the fleet-policy decision. A run that is not `--dry-run` also writes derived artefacts, as described in [What is written, and when](#what-is-written-and-when). `atlas validate` is the same command: both call one implementation with identical options. See [Compile and recall](/atlas/concepts/compile-and-recall/) for the concepts and [Compile failures](/atlas/troubleshooting/compile-failures/) for fixes.

## Synopsis

```text
atlas compile [--root <store>] [--type <type>] [--path <prefix>] [--dry-run] [--verify-payloads]
              [--fleet-policy <src>] [--fleet-compliance] [--migration-check] [--now <rfc3339>] [--json]
atlas validate [same options]
```

## Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--root` | path | current directory | Atlas store root. |
| `--json` | flag | off | Machine-readable output. |
| `--type` | text | — | Narrow page-scoped findings to this frontmatter type. See [Focus and inline ignores](#focus-and-inline-ignores). |
| `--path` | text | — | Narrow page-scoped findings to this path inside the store (relative to the root, or an absolute path under it). |
| `--dry-run` | flag | off | Report findings only and write nothing: no `mesh.json`, eligibility manifest, recall generation, preferred-engine refresh, fleet-policy cache or Git ignore rules. |
| `--verify-payloads` | flag | off | Stream every referenced LFS object and inline body and verify SHA-256 and size (default: pointers only, no downloads). |
| `--fleet-policy` | file or `atlas://` URI | — | Fleet policy source; overrides `ATLAS_FLEET_POLICY` and the host binding. |
| `--fleet-compliance` | flag | off | Fleet reporting mode: `JDEX-POLICY-UNKNOWN` is critical. |
| `--migration-check` | flag | off | Verify cross-store references after moves (`JDEX-LINK-UNRESOLVED`). |
| `--now` | RFC 3339 | wall clock (UTC) | Deterministic clock for enforcement and inbox-age decisions. |
| `--help` | flag | | Show help and exit. |

## Behaviour

### Ordered pipeline

1. **Clock.** Parse `--now`; an invalid value fails immediately with exit `2`.
2. **Contract.** Load the root `CONTRACT.json` (a missing, symlinked or unreadable contract is `schema_present`). Check stamp and shape (`stamp_shape`, `schema_shape`), merge `schema.d/` overlays and check their receipts, validate against the shipped contract (`schema_contract`) and, for SCHEMA 2.0, the store schema (`schema_v2`). A contract finding does not stop the page walk. Older contract files and stamps that compile still accepts are listed in [Upgrade a store](/atlas/guides/upgrade-a-store/#accepted-contract-shapes).
3. **Focus.** Resolve `--path`. A path that does not exist or escapes the store is critical `focus_path` and skips every page-scoped check.
4. **Memory layers.** Check `memory.rung` (`memory_rung`) and the `memory` block (`memory_contract`). Then run the schema-folder rules (`schema_folder`, `schema_missing_from_index`, `stale_upper_page`), which are always critical. Next come schema-cue claims (`schema_cue_claim`), only when `compile.structure.mode` is not `off`. Last are the memory-ladder findings (`legacy_document`, `missing_gist`, `gist_parent`) at the severity set by the rung (default `info`).
5. **Mesh fragments.** Merge mesh fragments into `mesh.json` (see [Mesh fragments](#mesh-fragments)); warn `atlas_uri_unmounted` for `atlas://` ids that are not in `atlas-mesh.json`.
6. **Staging.** Any file in the staging directory is critical `no_answerable_in_staging`.
7. **Pages.** For each concept page: `frontmatter`, `okf_compliance` (missing `type`), `not_just_links`, `internal_links`, `relates_to`, and page-contract warnings. Frontmatter that cannot be parsed is critical `frontmatter` for every page, inside the focus or not.
8. **Store cues.** `schema_type_contract` warnings for the contract, an `index_md_present` warning for every content folder without an `index.md` (only while `structure.require_index_in_folders` is `true`, the default), and an `index_md_present` warning for a missing root `index.md` (always). Compile checks that a folder index exists and that it cues each schema page; it does not check that an index lists every page.
9. **Capability checks.** Capabilities, raw envelopes and receipts, provenance selectors and `RAW-ORPHAN`, redirects and cross-store links (`LINK-INTO-INBOX`; `JDEX-LINK-UNRESOLVED` with `--migration-check`), JDex rules when the capability is enabled, then the fleet policy decision.
10. **Publish** (see below).

### Focus and inline ignores

`--type` and `--path` narrow page-scoped findings only. Contract, staging, mesh, store-cue and capability checks always cover the whole store. A page silences one of its own findings with `<!-- atlas-ignore: rule_id -->`, but only some findings honour it:

| Findings | Narrowed by `--type` / `--path` | Silenced by an inline ignore |
|---|---|---|
| Contract and overlay findings (`schema_present`, `stamp_shape`, `schema_shape`, `schema_contract`, `schema_v2`, `overlay_*`, `memory_rung`, `memory_contract`, `structure_mode`) | No | No |
| Schema-folder rules (`schema_folder`, `schema_missing_from_index`, `stale_upper_page`) | Yes | No |
| `schema_cue_claim` | Yes | Yes, while `compile.allow_inline_ignores` is `true` |
| Memory-ladder findings (`legacy_document`, `missing_gist`, `gist_parent`) | Yes | Yes, in the page the finding names, while `compile.allow_inline_ignores` is `true` |
| Mesh fragments, `atlas_uri_unmounted` and `no_answerable_in_staging` | No | No |
| Unparseable frontmatter (`frontmatter`) | No | No |
| Other page checks (missing frontmatter, `okf_compliance`, `not_just_links`, `internal_links`, `relates_to`, page-contract warnings) | Yes | Yes, whatever `compile.allow_inline_ignores` says |
| `schema_type_contract`, `index_md_present` | No | No |
| Capability checks (raw, provenance, redirects, cross-store links, JDex, fleet policy) | No | No |

### Mesh fragments

Compile collects fragments anywhere in the store named `mesh.fragment.json`, `mesh.partial.json`, `mesh-fragment.json` or `*.mesh.fragment.json`, plus any `.json` file other than `mesh.json` under `mesh/fragments/` or `mesh/partial/`. A fragment is an object with an `atlases`, `entries` or `mesh` list, a single entry object with an `id`, or an array of entries. Each entry needs `id`, `root` and `access` (`read` or `read/write`):

```json
{
  "atlases": [
    {
      "id": "github.com/example-org/team-notes",
      "root": ".atlas/github.com/example-org/team-notes",
      "access": "read"
    }
  ]
}
```

Unreadable JSON or a fragment with no entry list is critical `mesh_fragment`; a missing field or an invalid `access` is critical `mesh_schema`. Two fragments that give the same `id` a different `root`, `access` or `contribution` are critical `mesh_conflict`. Any of these findings means `mesh.json` is not written. Otherwise compile writes `mesh.json` at the store root with `schema_version`, the merged `atlases` sorted by `id`, and `consolidated_from` (the fragment paths). The generated `mesh.json` is store data; the project's mounts live in `atlas-mesh.json`. See [Files and layout](/atlas/reference/files-and-layout/#the-store).

### What is written, and when

| Artefact | Written when |
|---|---|
| `mesh.json` at the store root | Not `--dry-run`, fragments exist and there are no mesh findings. This happens before the staging and page checks, so a run that ends with exit `2` can still have written it. |
| Eligibility manifest `.atlas/indexes/eligibility/<atlas-id>/eligibility.json` in the consuming project | Not `--dry-run` and no critical findings, on every store and also on focused runs. The manifest always covers the whole store. Atlas refuses to publish it into a Git-tracked or unignorable location, and a publish failure is critical `recall_index` (path `.atlas/indexes/eligibility`). |
| Recall generation (FTS5) under the project's `.atlas/indexes/` | Not `--dry-run`, not focused, no critical findings, and SCHEMA 2.0 recall is enabled. A publish failure is critical `recall_index`. |
| Preferred-engine index refresh | A preferred engine is configured (see [atlas index](/atlas/reference/cli/engine-index/)), recall is not enabled, not `--dry-run`, not focused, no critical findings. Never changes the exit code. |
| Fleet-policy cache | A fleet policy is fetched, not `--dry-run` and no `--now`. |
| Git `info/exclude` rules `/.atlas/indexes/` and `/.atlas-index/` | Every non-dry run, even one with critical findings, if not already ignored. Reported as `info` (`atlas_indexes_ignored`, `atlas_index_ignored`); a failure is a non-blocking warning. |

Compile never edits pages, commits or pushes. `.atlas/indexes/` is derived data in the consuming project and is kept out of commits by the ignore rules. Exit `2` therefore means "not green", not "nothing written": use `--dry-run` when a run must write nothing.

:::note
A focused run (`--type` or `--path`) never publishes a recall generation or refreshes the preferred engine index, because those must cover the whole store. It does publish the eligibility manifest when it finds no critical findings, and page findings outside the focus do not count. Run an unfocused compile before you rely on a published manifest.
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
| `capabilities` | The effective `raw` and `jdex` capability settings, with defaults filled in. `null` only when the contract could not be loaded or its capabilities are invalid. |
| `policy` | The fleet-policy state (`binding`, `source`, `digest`, `classification`, `compliance_state`, `enforcement_at`, `enforcement_status`, `unknown_reason`), or `null` when no fleet policy is bound. |
| `jdex`, `raw` | JDex counts (`enabled`, `registry`, `ids`, `closed_ids`, `inbox_stale`) and raw counts (`envelopes`, `payload_pointers`, `verified_payloads`). `null` only when the contract could not be loaded or its capabilities are invalid. |
| `eligibility` | The published manifest's `path`, `digest`, `default_count` and `historical_extra_count`; `null` with `--dry-run` or when there are critical findings. |

These five keys are present on every store. Excerpt of `atlas compile --json` on a store fresh from `atlas init`, inside a Git repository:

```json
{
  "capabilities": {
    "raw": {
      "enabled": false,
      "inline_max_bytes": 262144,
      "frontmatter_max_bytes": 16384,
      "approval_threshold_bytes": 104857600
    },
    "jdex": {
      "enabled": false,
      "profile": "0.1.1",
      "registry": "00 System/00.00 JDex/jdex.md",
      "inbox_stale_days": 7,
      "redirects": ".atlas/redirects.yaml"
    }
  },
  "policy": null,
  "jdex": {
    "enabled": false,
    "registry": "00 System/00.00 JDex/jdex.md",
    "ids": 0,
    "closed_ids": 0,
    "inbox_stale": 0
  },
  "raw": {
    "envelopes": 0,
    "payload_pointers": 0,
    "verified_payloads": 0
  },
  "eligibility": {
    "path": "<project>/.atlas/indexes/eligibility/example-atlas/eligibility.json",
    "digest": "sha256:b18b19c4e8bb584142c11d7fcb90c9ea7266fc31f1bbb1ebd67ea9ce72cb69c9",
    "default_count": 1,
    "historical_extra_count": 0
  }
}
```

## Exit codes

| Code | Meaning |
|---|---|
| `0` | No critical findings and no actionable warnings. Info findings and non-blocking warnings are allowed. |
| `1` | At least one actionable warning (for example `index_md_present`, `page_contract`). |
| `2` | At least one critical finding, or an invalid `--now`. |

Non-blocking warnings: `atlas_uri_unmounted`, `preferred_engine_invalid`, `preferred_index_failed`, `atlas_indexes_ignore_failed`, `atlas_index_ignore_failed`, `JDEX-MIGRATION-PENDING`, `JDEX-POLICY-UNKNOWN` (unless `--fleet-compliance`), `RAW-ORPHAN`, `RAW-LEGACY-PAGE`, `SELECTOR-OVERLAP`, `REDIRECT-CHAIN`, `JDEX-RULE`. Full lists: [Diagnostics](/atlas/reference/diagnostics/) and [Exit codes](/atlas/reference/exit-codes/).

## Examples

A first run on a store with a raw capture nobody cites yet:

```text
$ atlas compile --root "$store"
atlas validate — root=<store>
WARNINGS (1):
  [RAW-ORPHAN] notes/2026-12-01-meeting-a3a00eaa.raw.md: no memory derives from this capture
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
$ atlas compile --root "$store" --fleet-policy "$WORK/fleet-policy.json" --now 2027-06-01T09:00:00+02:00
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
atlas compile --root "$store" --path notes --dry-run --json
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
- `scripts/atlas_cli/core/fleet_policy.py`
- `scripts/atlas_cli/core/ignore_guard.py`
- `scripts/atlas_cli/core/recall_index.py`
- `SKILL.md`

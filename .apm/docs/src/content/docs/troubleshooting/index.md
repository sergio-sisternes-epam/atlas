---
title: Troubleshooting
description: Triage Atlas failures by symptom, read compile findings in text and JSON, and map severities to exit codes.
---

Most Atlas problems show up first as a compile finding or as a refused write. Find your symptom in the triage table, then follow the link to its runbook. Every message quoted in these pages is real Atlas output. `<store>` stands for your store root.

## Triage table

| Symptom (what you see) | Likely cause | Go to |
| --- | --- | --- |
| `FAIL — critical issues present`, exit 2 | At least one critical finding | The runbook for that finding id, below |
| `[internal_links] …: broken link: …` | Inline or reference-style link to a missing file | [Compile failures](/atlas/troubleshooting/compile-failures/#internal_links) |
| `[relates_to] …: relates_to broken path: …` | Edge path not relative to the store root, or target moved | [Compile failures](/atlas/troubleshooting/compile-failures/#relates_to) |
| `[no_answerable_in_staging] …: staging is not empty` | Unpromoted files in `staging/` | [Compile failures](/atlas/troubleshooting/compile-failures/#no_answerable_in_staging) |
| `[schema_folder] …: gist … is not listed by any same-folder type=schema page` | New gist without a schema edge | [Compile failures](/atlas/troubleshooting/compile-failures/#schema_folder-and-other-schema-findings) |
| `[stamp_shape] CONTRACT.json: a capabilities block requires atlas_release '…'` | Capabilities added without the capability stamp | [Upgrade a store](/atlas/guides/upgrade-a-store/#step-6-turn-on-v0150-draft-capabilities) |
| `.atlas-upgrade.lock present: …` | Another writer is running or was interrupted | [Upgrade a store](/atlas/guides/upgrade-a-store/#the-writer-lock) |
| `[RAW-ATTRIBUTES] .gitattributes: root .gitattributes must contain the exact line …` | Raw capability on, attributes missing | [Evidence and LFS](/atlas/troubleshooting/evidence-and-lfs/#raw-attributes) |
| `[RAW-PAYLOAD-MISSING] …: payload … is not a Git LFS pointer` | A hydrated `.raw.blob` was edited, or the blob is untracked | [Evidence and LFS](/atlas/troubleshooting/evidence-and-lfs/#raw-payload-missing) |
| `[RAW-MUTATED] …` | A published raw file changed in the tree or in history | [Evidence and LFS](/atlas/troubleshooting/evidence-and-lfs/#raw-mutated) |
| `atlas ingest — FAIL [ADM-INTERNAL]: no admission available …` | No admission command configured | [Evidence and LFS](/atlas/troubleshooting/evidence-and-lfs/#adm-internal) |
| `atlas evidence show` exits 3, 4 or 5 | Restricted evidence, an untrusted receipt signature, or an LFS payload that is not available | [Evidence and LFS](/atlas/troubleshooting/evidence-and-lfs/#evidence-show-exit-codes) |
| `[JDEX-POLICY-UNKNOWN] CONTRACT.json: managed status cannot be established: …` | Fleet policy unreadable, stale or digest mismatch | [Policy unknown](/atlas/troubleshooting/policy-unknown/) |
| Compile is green locally but exits 2 in the fleet job | `--fleet-compliance` makes `JDEX-POLICY-UNKNOWN` critical | [Policy unknown](/atlas/troubleshooting/policy-unknown/#fleet-compliance-fails-closed) |
| `atlas mv — refused: …` | Dirty tree, lock, collision, inbox or link rule | [Moves and JDex](/atlas/troubleshooting/moves-and-jdex/) |
| `LINK-INTO-INBOX` | A cross-store reference targets a `.01 Inbox` path | [Moves and JDex](/atlas/troubleshooting/moves-and-jdex/#link-into-inbox) |
| `atlas jdex migrate --apply` exits 3 | Plan edited, stale or still blocked | [Moves and JDex](/atlas/troubleshooting/moves-and-jdex/#jdex-migrate-apply-refusals) |
| `[atlas_uri_unmounted] …` (exit 0) | `atlas://` id not in `atlas-mesh.json` | [Compile failures](/atlas/troubleshooting/compile-failures/#atlas_uri_unmounted) |
| Mesh recall misses a store | Member `unmounted` or `excluded`, or a page is restricted | [Federated recall](/atlas/guides/federated-recall/) |
| CI exits 2 with `stamp_shape` but local compile is green | CI pins an older `atlas_ref` | [CI compile gate](/atlas/guides/ci-compile-gate/) |

## Step 1: Reproduce without side effects

```bash
atlas compile --root . --dry-run
```

By default compile writes `mesh.json` and publishes the recall index, but `--dry-run` reports findings only. To keep the output short, focus it:

```bash
atlas compile --root . --path decisions/ --dry-run
atlas compile --root . --type decision --dry-run
```

Focused runs drop findings for out-of-scope pages, so a focused run passing does **not** make the store green. To get deterministic decisions about enforcement dates and inbox age, pass `--now 2027-01-15T09:00:00Z`.

## Step 2: Read the text output

```text
atlas validate — root=<store>
CRITICAL (2):
  [internal_links] decisions/retry-delay.memory.md: broken link: ceiling.md
  [internal_links] decisions/retry-delay.memory.md: broken link: ./backoff.md
INFO (1):
  [missing_gist] decisions/retry-delay.memory.md: no gist is derived_from this memory page.
mesh: no mesh fragments found — mesh step skipped
FAIL — critical issues present
```

Each line reads `[finding id] store-relative path: message`. Findings are grouped by severity. The last line summarises the outcome:

| Summary line | Exit | Meaning |
| --- | --- | --- |
| `ok — no issues` | 0 | Nothing found. |
| `ok — informational findings only` | 0 | Only INFO findings. |
| `ok — non-blocking external dependency warnings only` | 0 | Warnings exist, but all of them are non-blocking. |
| `ok — warnings only` | 1 | At least one blocking warning. |
| `FAIL — critical issues present` | 2 | At least one critical finding. |

Non-blocking warnings never change the exit code:

- `atlas_uri_unmounted`
- `preferred_engine_invalid` and `preferred_index_failed`
- `atlas_indexes_ignore_failed` and `atlas_index_ignore_failed`
- `JDEX-MIGRATION-PENDING`
- `JDEX-POLICY-UNKNOWN`, except under `--fleet-compliance`
- `RAW-ORPHAN`, `SELECTOR-OVERLAP`, `REDIRECT-CHAIN` and `JDEX-RULE` warnings

## Step 3: Read the JSON output

```bash
atlas compile --root . --json > compile.json
jq '{ok, critical: (.critical|length), warnings: (.warnings|length), info: (.info|length)}' compile.json
jq -r '.critical[] | "\(.id)\t\(.path)\t\(.msg)"' compile.json
```

```text
{
  "ok": false,
  "critical": 2,
  "warnings": 0,
  "info": 1
}
internal_links	decisions/retry-delay.memory.md	broken link: ceiling.md
internal_links	decisions/retry-delay.memory.md	broken link: ./backoff.md
```

Findings sit in three arrays: `critical`, `warnings` and `info`. The array a finding sits in gives its severity. Core findings carry `id`, `path` and `msg`. Rung-controlled findings, such as `missing_gist`, also carry `severity`. Capability findings (`RAW-*`, `SELECTOR-*`, `JDEX-*`, `REDIRECT-*`, `LINK-INTO-INBOX`) use the full shape, where `id` duplicates `code`:

```json
{"id":"RAW-ATTRIBUTES","code":"RAW-ATTRIBUTES","severity":"critical","blocking":true,"path":".gitattributes","msg":"root .gitattributes must contain the exact line '*.raw.md   -filter -text'","store_key":"store"}
```

`blocking` tells you whether the finding affects the exit code. `store_key` is the store's `atlas_id`. Stores with capabilities also get top-level `capabilities`, `policy`, `jdex`, `raw` and `eligibility` blocks. The full list of ids is in [Diagnostics](/atlas/reference/diagnostics/).

## Step 4: Fix, do not suppress

Fix the cause, then re-run compile. Where a finding is a deliberate exception on one page, an inline comment silences that rule id for that file:

```markdown
<!-- atlas-ignore: not_just_links -->
```

The comment works for per-page core checks: `frontmatter`, `okf_compliance`, `not_just_links`, `internal_links`, `relates_to` and `page_contract`. It also works for schema-cue and memory-rung findings reported against a file. Setting `compile.allow_inline_ignores: false` in the contract switches off ignores for the schema-cue and memory-rung findings only; the per-page core checks still honour the comment. Capability findings (`RAW-*`, `JDEX-*`, `LINK-INTO-INBOX`) cannot be ignored inline.

:::caution
An ignore comment hides the finding from CI as well. Use it only for a deliberate, reviewed exception, never to make a red build green.
:::

## Exit codes at a glance

The evidence, move and JDex commands share one convention:

| Exit | Meaning | Typical commands |
| --- | --- | --- |
| 0 | Success | All |
| 1 | Warnings, blockers or pending state; nothing was written that should not have been | `compile`, `jdex migrate --dry-run`, `jdex compliance`, `jdex check` |
| 2 | Usage error, or critical compile findings | All; `compile` |
| 3 | Refused before writing (store not ready, rule violation, stale plan) | `ingest`, `mv`, `jdex migrate --apply`, `evidence show` |
| 4 | Integrity or verification failure; any partial work rolled back | `ingest`, `evidence`, `mv`, `jdex migrate`, `jdex verify` |
| 5 | Dirty working tree, writer lock busy, or a dependency unavailable (admission, LFS object) | `ingest`, `mv`, `jdex migrate`, `evidence show` |
| 6 | Policy or confidentiality boundary | `jdex migrate` |

`atlas jdex compliance` is the exception: it uses 3 for usage errors. For the per-command tables, see [Exit codes](/atlas/reference/exit-codes/).

## Sources

- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `references/contracts/` (the locked store contract)
- `SKILL.md`

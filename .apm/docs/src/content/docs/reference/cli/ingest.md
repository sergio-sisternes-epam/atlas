---
title: atlas ingest
description: Admit a source as a raw evidence capture — admission, verification, deduplication and one local commit.
---

`atlas ingest` turns a source file into a published **raw capture**: an envelope (`*.raw.md`), any Git LFS payload pointers, and a signed admission receipt under `.atlas/receipts/`, all in one local commit. Atlas never decides admission itself. It runs an external admission command (by default `atlas-raw-admission` on `PATH`), or accepts a bundle that has already been admitted, then verifies everything before it writes. If anything fails, the store is left unchanged. Nothing is pushed. See [Raw evidence](/atlas/concepts/raw-evidence/) and [Capture evidence](/atlas/guides/capture-evidence/).

## Synopsis

```bash
atlas ingest SOURCE --dir <folder> --slug <slug> --policy <file> --signing-key <key> --public-key <key> --audit-log <file> [OPTIONS]
atlas ingest --bundle <dir> [--lfs-objects <dir>] [OPTIONS]
```

## Arguments

| Argument | Meaning |
|---|---|
| `SOURCE` | Source file to admit. Required unless `--bundle` is given. |

## Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--root` | text | current directory | Atlas store root. |
| `--dir` | text | — | Store-relative folder for the envelope (required with `SOURCE`). |
| `--slug` | text | — | Envelope slug, `[a-z0-9][a-z0-9-]{0,79}` (required with `SOURCE`). |
| `--date` | text | today (UTC) | Capture date `YYYY-MM-DD`. |
| `--title` | text | — | Envelope title (descriptive frontmatter). |
| `--origin` | `internal`, `third-party`, `user`, `derived` | — | Origin override. |
| `--description` | text | — | Description override. |
| `--sensitivity` | `public`, `internal`, `restricted` | `internal` | Passed to admission. |
| `--media-type` | text | `text/plain` | Passed to admission. |
| `--source-uri` | text | — | Passed to admission. |
| `--bundle` | text | — | Pre-admitted bundle directory (envelope, pointers, receipt). |
| `--lfs-objects` | text | — | LFS object directory for `--bundle` payloads. |
| `--admission-cmd` | text | `$ATLAS_RAW_ADMISSION_CMD` or `atlas-raw-admission` | Admission command. |
| `--policy` | text | — | Admission policy JSON (required with `SOURCE`). |
| `--signing-key` | text | — | Admission signing key, held by the admission service (required with `SOURCE`). |
| `--public-key` | text | — | Required with `SOURCE`. |
| `--audit-log` | text | — | Required with `SOURCE`. |
| `--quota-approvals` | text | — | Passed to admission when set. |
| `--policy-version` | text | — | Passed to admission when set. |
| `--large-object-approval-ref-id` | text | — | Passed to admission when set. |
| `--allowed-signers` | text | — | Verify the receipt signature with `ssh-keygen -Y verify`. |
| `--link` | text | — | Memory page to receive a `derived_from` edge. |
| `--no-commit` | flag | off | Stage instead of committing. |
| `--json` | flag | off | Machine-readable output. |
| `--help` | flag | | Show help and exit. |

## Behaviour

1. **Lock and preflight.** Ingest takes the store writer lock `.atlas-upgrade.lock` (busy → exit `5`). It refuses with exit `3` unless the contract loads, `capabilities.raw.enabled` is true, the store is a Git repository root, and `.gitattributes` has the raw rules. A dirty working tree is also refused unless you pass `--no-commit`; paths under `.atlas/indexes`, `.atlas/policy` and the lock file are ignored for this check.
2. **Admission command.** The command is taken from `--admission-cmd`, then `$ATLAS_RAW_ADMISSION_CMD` (split shell-style), then `atlas-raw-admission` on `PATH`. If none is found, ingest exits `5`. The command runs in a private temporary workspace outside the store, with a 300 s timeout, as:
   `<cmd> admit <source> --artifact-path <dir>/<date>-<slug>-<hash8>.raw.md --policy … --signing-key … --public-key … --audit-log … --output-dir <workspace> --sensitivity … --media-type …`, plus `--source-uri`, `--quota-approvals`, `--policy-version` and `--large-object-approval-ref-id` when set. A non-zero exit, or a `DENY` or missing verdict on the last stdout line, exits `4`. If admission transforms the bytes, ingest re-admits under the new hash name.
3. **Bundle mode.** `--bundle` skips admission. The bundle must hold exactly one envelope and one receipt and must not cross any symlinks. LFS objects are looked up in the bundle's `.git/lfs/objects/` and in `--lfs-objects`.
4. **Verification (fail closed).** Ingest checks the envelope fields, the receipt schema, path and `artifact_path` binding, the receipt-to-envelope match, each payload pointer, and the SHA-256 and size of each LFS object. It also checks that the declared payloads equal the bundle's pointers. When `--allowed-signers` (or `$ATLAS_ADMISSION_ALLOWED_SIGNERS`) is set, it verifies the embedded signature with `ssh-keygen -Y verify -I kings-guard-admission -n atlas-admission-receipt-v1`; the signer must be `ssh-ed25519`.
5. **Deduplication.** If a capture with the same `content_hash` already exists in the same `security_domain`, ingest verifies the existing capture and returns it. Repeat acquisitions never mutate the canonical capture. With `--link`, the edge is added and committed as `atlas ingest: link <file>`.
6. **Publish.** Ingest writes the LFS objects, pointers, envelope and receipt with exclusive create (it never overwrites), adds an idempotent `derived_from` edge with `target_hash` to the `--link` page, re-runs the store-side raw checks, then stages and commits exactly those paths as `atlas ingest: <envelope file>`. On any failure the written files are removed, the link page is restored and new LFS objects are deleted.

:::caution
A published raw capture is immutable: compile reports any later edit as `RAW-MUTATED`. Check `--dir`, `--slug` and `--sensitivity` before you admit. `restricted` evidence is shown only when `ATLAS_EVIDENCE_AUTHORISED=1`.
:::

## Output

Text: `atlas ingest — published <envelope> (receipt <receipt>)`, one `payload:` line per payload, then `commit: <sha>`. A dedup prints `atlas ingest — deduplicated: <envelope>`. A failure prints `atlas ingest — FAIL [<code>]: <message>`.

`--json` on success: `ok`, `root`, `deduplicated`, `envelope`, `receipt`, `receipt_id`, `verdict`, `content_hash`, `representation`, `payloads`, `signature_verified`, `linked`, `commit` (`null` with `--no-commit`). Dedup: `ok`, `root`, `deduplicated: true`, `envelope`, `content_hash`, `linked`, `commit`. Failure: `ok: false`, `code`, `error`, `root`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Published, or deduplicated. |
| `2` | Usage: missing source or required flag, bad `--slug`/`--date`/`--dir`, bad `--link` page or frontmatter. |
| `3` | Refused: raw capability disabled, no contract, not a Git root, `.gitattributes` problems, dirty tree, conflicted `--link`. |
| `4` | Admission denied or verification failed (`ADM-*`, `RAW-*`, destination already exists). |
| `5` | Admission unavailable, or store writer lock busy. |

## Examples

```bash
atlas ingest ~/exports/meeting.txt --dir notes --slug meeting \
  --policy admission/policy.json --signing-key admission/key --public-key admission/key.pub \
  --audit-log admission/audit.jsonl --allowed-signers admission/allowed_signers \
  --link notes/decision.memory.md
```

A store without the raw capability:

```text
$ atlas ingest ../src.txt --dir notes --slug meeting --json
{
  "ok": false,
  "code": "RAW-CAPABILITY-DISABLED",
  "error": "capabilities.raw.enabled is false; raw ingestion is refused",
  "root": "<store>"
}
[exit 3]
```

Next: cite the capture with [atlas evidence selector](/atlas/reference/cli/evidence/) and gate with [atlas compile](/atlas/reference/cli/compile/). For failures, see [Evidence and LFS](/atlas/troubleshooting/evidence-and-lfs/).

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/core/raw.py`
- `scripts/atlas_cli/core/receipts.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/core/schema_upgrade.py`

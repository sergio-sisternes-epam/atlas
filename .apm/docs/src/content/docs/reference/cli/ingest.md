---
title: atlas ingest
description: Prepare a verified raw capture and its memory, gist and schema chain in a local checkout, ready for the trusted publisher.
---

`atlas ingest` prepares one raw capture locally. The capture is an envelope (`*.raw.md`), any Git LFS payload pointers, and a signed admission receipt under `.atlas/receipts/`. Ingest also builds the memory, gist and schema pages that cite the capture. Atlas never decides admission itself. In source mode it runs the admission executable pinned by the host deployment. In bundle mode it imports a capture that was admitted elsewhere. Either way it verifies everything in a private copy of the store, checks that the copy compiles, and only then swaps the copy in.

Ingest pushes nothing. A successful run ends in `awaiting_trusted_publisher` (or `staged` with `--no-commit`). The capture is published only when a trusted publisher has pushed it and the server has accepted it. See [Raw evidence](/atlas/concepts/raw-evidence/), [Capture evidence](/atlas/guides/capture-evidence/) and [Host deployment and trust](/atlas/reference/deployment/).

## Synopsis

```text
atlas ingest SOURCE --dir FOLDER --slug SLUG --policy FILE --signing-key FILE --public-key FILE --audit-log FILE [OPTIONS]
atlas ingest --bundle DIR [--lfs-objects DIR] [OPTIONS]
```

## Requirements

- **Host deployment.** `deployment.json` grants this store's `atlas_id` and security domain in `raw_ingest_stores`, names `admission_allowed_signers`, and sets `receipt_host`. Source mode also needs the `raw_admission` pin. Bundle mode needs everything except that pin. See [Host deployment and trust](/atlas/reference/deployment/).
- **Raw enabled.** `capabilities.raw.enabled` is true in a valid contract, and the root `.gitattributes` has the raw lines. See [raw activation](/atlas/concepts/raw-evidence/#turning-it-on).
- **A self-contained checkout.** The store is the root of a plain Git clone: `.git` is a real directory, not a file, and the repository has no linked worktrees. A mounted submodule or a linked worktree is refused. The store must not sit inside another store.
- **Room beside the store.** Ingest writes its workspace and a full copy of the store into the store's parent directory. It needs write permission there and enough space for the copy.
- **Atomic exchange.** Ingest swaps the prepared copy and the live store with Linux `renameat2(RENAME_EXCHANGE)`. There is no fallback on other platforms or filesystems.
- **A green store.** The prepared copy must compile with exit 0 (no critical findings and no blocking warnings), including `--verify-payloads`. Every existing payload's LFS object must be present locally, and the store must hold no orphan captures.
- **A clean tree.** The working tree must be clean unless you pass `--no-commit`. Paths under `.atlas/indexes`, `.atlas/policy` and the lock file are ignored.
- **`ssh-keygen`**, to verify receipt signatures.

## Arguments

| Argument | Meaning |
|---|---|
| `SOURCE` | File to admit. Required unless `--bundle` is given. |

## Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--root` | path | current directory | Store root: the self-contained checkout. |
| `--dir` | folder | — | Store-relative folder for the envelope. Required with `SOURCE`. Must not start with `.` or lie inside the staging folder. |
| `--slug` | `[a-z0-9][a-z0-9-]{0,79}` | — | Envelope slug. Required with `SOURCE`. |
| `--date` | `YYYY-MM-DD` | today (UTC) | Date in the envelope file name. |
| `--title` | text | admission's value | Overrides the envelope `title`. |
| `--origin` | `internal`, `third-party`, `user`, `derived` | admission's value | Overrides the envelope `origin`. |
| `--description` | text | admission's value | Overrides the envelope `description`. |
| `--sensitivity` | `public`, `internal`, `restricted` | `internal` | Passed to admission. |
| `--media-type` | MIME type | `text/plain` | Passed to admission. |
| `--source-uri` | URI | — | Passed to admission. Must not carry credentials (`RAW-SOURCE-CREDENTIAL`). |
| `--policy` | path | — | Admission policy. Required in source mode. |
| `--signing-key` | path | — | The admission service's signing key. Required in source mode. |
| `--public-key` | path | — | Required in source mode. |
| `--audit-log` | path | — | Required in source mode. |
| `--quota-approvals` | path | — | Passed to admission when set. |
| `--policy-version` | text | — | Passed to admission when set. |
| `--large-object-approval-ref-id` | text | — | Passed to admission when set. |
| `--bundle` | directory | — | Import a pre-admitted bundle, or resume from an `.atlas-ingest-*` workspace. |
| `--lfs-objects` | directory | — | Extra LFS objects for `--bundle` payloads, laid out as `aa/bb/OID` or flat. |
| `--link` | page | — | Existing memory page to receive the `derived_from` edge. |
| `--admission-cmd` | path | — | Match-only guard. If set, it must equal the deployment's `raw_admission.path` exactly; it cannot select another executable. |
| `--allowed-signers` | path | — | Match-only guard. If set, it must equal the deployment's `admission_allowed_signers`; it cannot supply a signers file. |
| `--no-commit` | flag | off | Leave the chain staged instead of committing. |
| `--json` | flag | off | Machine-readable output. |
| `--help` | flag | | Show help and exit. |

Pass the policy, key and audit-log paths as absolute paths that your operators provide. Atlas does not read them; it hands them to the admission executable.

## Behaviour

1. **Lock.** Ingest takes the store writer lock `.atlas-upgrade.lock` for this exact request. A busy lock exits 5.
2. **Preflight** (exit 3). In order: the contract loads and its stamp matches its shape; no overlay changes raw capabilities; `capabilities.raw.enabled` is true (`RAW-CAPABILITY-DISABLED`); the store is a Git repository root (`RAW-ATTRIBUTES`); the deployment grants this store and domain (`ADM-RAW-DISABLED`); fleet policy can establish the store's confidentiality (`ADM-POLICY-UNKNOWN`); the store is not `confidential_local_only` (`ADM-RAW-DISABLED`); `.gitattributes` is correct (`RAW-ATTRIBUTES`).
3. **Request checks.** `--link` must name a page of a gist-parent type (`memory`, `experience`, `decision`, `lesson`, `recipe`, `document`, `page` or `protostar`) inside the store, outside staging, not a symlink and not a raw file (exit 2). The tree must be clean (exit 3, `dirty`). Source mode needs `--dir`, `--slug` and the four admission paths (exit 2).
4. **Admission** (source mode). Ingest checks the pinned executable (exit 5) and the signer trust (exit 4) before it runs anything. It then runs, with a 300-second timeout:
   `PIN admit SOURCE --artifact-path DIR/DATE-SLUG-HASH8.raw.md --policy … --signing-key … --public-key … --audit-log … --output-dir WORKSPACE --sensitivity … --media-type …`, plus `--source-uri`, `--quota-approvals`, `--policy-version` and `--large-object-approval-ref-id` when set. `HASH8` is the first eight hex digits of the source's SHA-256. The last line on stdout must be a JSON object with a `verdict`. A non-zero exit, a missing verdict or `DENY` is a denial: exit 4 with the message `admission denied`. The admission's `code` is kept only if Atlas recognises it, otherwise it becomes `ADM-INTERNAL`. The admission's message is never shown. If admission transformed the bytes, ingest re-admits under the new hash name.
5. **Bundle mode.** `--bundle` skips the admission run. The bundle holds exactly one envelope at its store-relative path, exactly one receipt under `.atlas/receipts/` and any payload pointers. LFS objects come from the bundle's `.git/lfs/objects/` or from `--lfs-objects`. Preflight, the deployment grant and signer trust still apply.
6. **Verification** (exit 4, code of the first problem). Ingest checks the envelope fields, the receipt schema (including `receipt_host`), the receipt path `.atlas/receipts/YEAR/ID.receipt.json`, the receipt's `artifact_path`, the receipt-to-envelope match and the payload pointers. It then verifies the mandatory receipt signature, hashes every LFS object, and checks that the declared payloads equal the bundle's pointers.
7. **Deduplication.** If a capture with the same `content_hash` and security domain already exists, ingest re-verifies that capture, including its signature and payload bytes, and reuses it. A different sensitivity is refused (`ADM-RECEIPT-MISMATCH`). Repeat acquisitions never change the existing capture.
8. **Chain.** In a private copy of the store, ingest writes the capture and completes the chain:
   - **memory**: the `--link` page, which gets a `derived_from` edge with `target_hash`; otherwise an existing page that already derives from the capture; otherwise a new `admission-ID.memory.md` beside the envelope.
   - **gist**: an existing gist in the memory's folder that derives from it, or a new `STEM.gist.md` (for example `notes/summary.memory.gist.md`).
   - **schema**: an existing schema in that folder related to the gist, or a new `STEM.schema.md`, with a cue line appended to the folder's `index.md`.
9. **Gate.** Ingest stages the paths and validates the copy: raw checks with payload hashing, provenance, no orphan capture (`RAW-ORPHAN`), a complete chain (`page_contract`), then a dry-run compile with `--verify-payloads` that must exit 0 (`validation`). With `--no-commit`, it validates exactly what is staged.
10. **Install.** Unless `--no-commit`, ingest commits the paths as `atlas ingest: ENVELOPE-FILE-NAME`. If the live store changed meanwhile, it stops (exit 3, `dirty`). It then exchanges the copy with the live store directory. When nothing changed, for example a duplicate whose chain already exists, there is no commit and no exchange.

`--link` rewrites the linked page's frontmatter as plain YAML, so comments in that frontmatter are lost.

:::caution[Reopen the store after ingest]
The exchange replaces the store directory. A shell or editor that was inside the old directory still sees the old tree. Run `cd "$store"` again, also after `--no-commit`.
:::

## Checkpoint and resume

Ingest keeps its working state in a private sibling directory, `.atlas-ingest-REQUEST`, next to the store. It is mode `0700` and is named after a digest of the full request: store, source bytes and every option. Once the capture is verified, ingest saves it in `capture/` and records its progress in `manifest.json`. The manifest holds a `phase` and an info finding `RAW-STAGED` (`verified capture pending local publication`).

- **Interrupted or failed after verification.** The workspace stays, and the error ends with `resume verified capture with --bundle WORKSPACE`. Rerun the same command with the same options, or pass that workspace to `--bundle`. Ingest re-verifies the saved capture and rebuilds the copy. An interrupted run's lock is reclaimed only by the identical request.
- **Failed before verification, or succeeded.** The workspace is removed.

Recall and mesh scans skip `.atlas-ingest-*` directories.

## Output

Text, on success:

```text
atlas ingest — prepared notes/2026-12-20-meeting-notes-97361c02.raw.md (receipt .atlas/receipts/2026/01MAES5KN07ZZRKPGAK0MHMFSC.receipt.json)
commit: 9f2c4e1a7b3d5f60817a2b4c6d8e0f1a2b3c4d5e
awaiting_trusted_publisher; not pushed
```

The line format comes from `commands/ingest.py`; the names and hashes are illustrative. One `  payload: PATH` line follows the first line for each payload. A duplicate prints `atlas ingest — deduplicated: ENVELOPE` instead. With `--no-commit`, there is no `commit:` line and the last line is `staged; not pushed`. A failure prints `atlas ingest — FAIL [CODE]: MESSAGE`.

`--json` on success has `ok`, `root`, `deduplicated`, `envelope`, `receipt`, `receipt_id`, `verdict`, `content_hash`, `representation`, `payloads`, `signature_verified` (always `true`), `linked`, `commit`, `chain` and `handoff`. Excerpt:

```text
"chain": {"raw": "notes/…raw.md", "memory": "notes/summary.memory.md", "gist": "notes/summary.memory.gist.md", "schema": "notes/summary.memory.schema.md"},
"handoff": {"state": "awaiting_trusted_publisher", "revision": "9f2c4e1a…", "lfs_oids": [], "remote_published": false}
```

`handoff.revision` is the local `HEAD` (`null` with `--no-commit`) and `lfs_oids` lists the payload objects the publisher must upload. `remote_published` is always `false`. On failure: `ok: false`, `code`, `error`, `root`.

## Exit codes

| Stage | Code | Exit |
|---|---|---|
| Lock busy | `lock` | `5` |
| Contract or stamp problem | the contract finding, for example `stamp_shape` | `3` |
| Raw not enabled | `RAW-CAPABILITY-DISABLED` | `3` |
| Not a Git root, or `.gitattributes` wrong | `RAW-ATTRIBUTES` | `3` |
| No deployment grant, or a confidential local store | `ADM-RAW-DISABLED` | `3` |
| Fleet policy cannot establish confidentiality | `ADM-POLICY-UNKNOWN` | `3` |
| Dirty tree, `--link` conflict, or the store changed during ingest | `dirty` | `3` |
| Missing or bad argument, bad `--link` | `usage` | `2` |
| Admission executable not pinned, untrusted, timed out or failed to start | `ADM-INTERNAL` | `5` |
| Signers not configured or a guard mismatch | `ADM-SIGNER-UNTRUSTED` | `4` |
| Admission denied | a recognised `ADM-*` code, otherwise `ADM-INTERNAL` | `4` |
| Capture failed verification | `frontmatter`, `page_contract`, `RAW-*`, `ADM-RECEIPT-*`, `ADM-UNSIGNED`, `ADM-SIGNATURE-INVALID` | `4` |
| Duplicate differs or fails re-verification | `ADM-RECEIPT-MISMATCH`, `ADM-RECEIPT-INVALID` | `4` |
| Destination exists | `destination` | `4` |
| Prepared copy fails the gate | `RAW-ORPHAN`, `page_contract`, `validation`, or the first critical finding | `4` |
| Unexpected error: checkout not self-contained, unsafe workspace, exchange unavailable, Git failure | `ADM-INTERNAL` | `4` |

`0` means prepared locally, or deduplicated. For each code, see [Evidence and LFS](/atlas/troubleshooting/evidence-and-lfs/).

## Examples

Admit a text file into a self-contained clone and link it to an existing memory page. The paths are operator-provided:

```bash
set -euo pipefail
store=/srv/admission/example-atlas
SOURCE=/srv/admission/inbox/meeting-notes.txt
ADM=/etc/atlas-client/admission
test -d "$store/.git"
atlas ingest "$SOURCE" --root "$store" --dir notes --slug meeting-notes \
  --policy "$ADM/policy.json" --signing-key "$ADM/admission-ed25519" \
  --public-key "$ADM/admission-ed25519.pub" --audit-log "$ADM/audit.log" \
  --link notes/summary.memory.md
cd "$store"
```

`test -d "$store/.git"` fails for a mounted submodule, whose `.git` is a file.

Real refusals from scratch stores. A store without raw enabled:

```text
$ atlas ingest "$SOURCE" --root "$store" --dir notes --slug meeting-notes --json
{
  "ok": false,
  "code": "RAW-CAPABILITY-DISABLED",
  "error": "capabilities.raw.enabled is false; raw ingestion is refused",
  "root": "/srv/admission/example-atlas"
}
[exit 3]
```

Raw enabled, but `ATLAS_RAW_ADMISSION_CMD` names a different file from the pin:

```text
atlas ingest — FAIL [ADM-INTERNAL]: untrusted admission command: ATLAS_RAW_ADMISSION_CMD differs from the deployment pin
[exit 5]
```

An admission executable that prints `{"verdict":"DENY","code":"VENDOR-SECRET-HIT","message":"token found at line 3"}` and exits 1. The unrecognised code and the message are not passed through:

```text
atlas ingest — FAIL [ADM-INTERNAL]: admission denied
[exit 4]
```

Next: cite the capture with [atlas evidence selector](/atlas/reference/cli/evidence/) and hand the revision to your trusted publisher.

## Sources

- `references/raw-jdex.md`
- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/core/ingest_workspace.py`
- `scripts/atlas_cli/core/deployment.py`
- `scripts/atlas_cli/core/raw.py`
- `scripts/atlas_cli/core/receipts.py`
- `scripts/atlas_cli/core/schema_upgrade.py`

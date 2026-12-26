---
title: Evidence, receipts and LFS
description: Runbooks for raw-capture failures — Git attributes, LFS pointers, immutability, host deployment and admission, receipts, selectors and the atlas evidence exit codes.
---

Raw captures are the one part of an Atlas store that must never change once committed, so their checks fail closed. This page covers the failures you will meet when you ingest, cite or read raw evidence. Each runbook starts with the text Atlas prints. For the model behind it, read [Raw evidence and provenance](/atlas/concepts/raw-evidence/); for the full walkthrough, read [Capture raw evidence](/atlas/guides/capture-evidence/). In the commands, `store` holds your store root.

:::caution
Never "fix" a raw finding by editing the `.raw.md` envelope, the `.raw.blob` pointer or the receipt. A committed capture is immutable. Corrections are new captures that set `supersedes`.
:::

## Which check reports what

Plain `atlas compile` checks structure: envelopes, file names, inline hashes, pointer shape and bindings, receipt structure, `.gitattributes`, provenance edges and orphans. It does not hash LFS objects, check selectors against text held in LFS objects, or verify receipt signatures.

- `atlas compile --verify-payloads` also hashes every LFS object and checks those selectors.
- `atlas evidence verify` also verifies every receipt signature; add `--verify-payloads` to hash objects too.
- `atlas ingest` always hashes every LFS object in the store and verifies the new capture's receipt signature before it hands anything on.

| Problem | Code |
| --- | --- |
| Envelope file name does not match `YYYY-MM-DD-SLUG-HASH8.raw.md` | `page_contract` |
| Well-formed name whose `HASH8` differs from `content_hash` | `RAW-HASH-MISMATCH` |
| Inline body, pointer `oid` or size does not match the declared hash or size | `RAW-HASH-MISMATCH` |
| Inline body larger than `inline_max_bytes` | `RAW-OVERSIZE` |
| Frontmatter larger than `frontmatter_max_bytes` | `RAW-FRONTMATTER-OVERSIZE` |
| No receipt file for the envelope's `receipt_id` | `RAW-RECEIPT-MISSING` |
| Receipt malformed, misplaced, over 8192 bytes, failing the schema (including `receipt_host`), or not matching the envelope | `ADM-RECEIPT-INVALID` |
| Object above `approval_threshold_bytes` without `large_object_approval.ref_id`, or above the 2 GiB cap | `ADM-RECEIPT-INVALID` |
| Unreferenced pointer above the 2 GiB cap | `page_contract` |
| Unreferenced `.raw.blob`, or a capture no memory cites | `RAW-ORPHAN` (warning) |
| `redaction: transformed` without disclosure | `RAW-REDACTION-UNDISCLOSED` |

## `RAW-ATTRIBUTES`

**Severity:** critical (compile); exit `3` (ingest).

```text
CRITICAL (1):
  [RAW-ATTRIBUTES] .gitattributes: root .gitattributes must contain the exact line '*.raw.md   -filter -text'
```

Other forms of the same finding:

```text
[RAW-ATTRIBUTES] .gitattributes: root .gitattributes must contain the exact line '*.raw.blob filter=lfs diff=lfs merge=lfs -text'
[RAW-ATTRIBUTES] sample.raw.md: git check-attr shows filter=lfs text=unset (expected unset/unset)
[RAW-ATTRIBUTES] sample.raw.blob: git check-attr expected filter=lfs diff=lfs merge=lfs -text
```

**Cause.** With `capabilities.raw.enabled: true`, the root `.gitattributes` must contain both raw lines **byte for byte**, including the three spaces after `*.raw.md`. Compile then asks `git check-attr` how the probes `sample.raw.md`, `sample.raw.blob` and every real raw file resolve. Envelopes must resolve to `filter` and `text` both unset, so Git never rewrites them. Payloads must resolve to `filter=lfs`, `diff=lfs`, `merge=lfs` with `text` unset. A later line in `.gitattributes`, or a nested `.gitattributes`, that overrides either pattern produces the `check-attr` form.

`atlas ingest` runs the same check during preflight and refuses with exit `3`. It also refuses with `RAW-ATTRIBUTES` when the store is not the root of a Git repository:

```text
atlas ingest — FAIL [RAW-ATTRIBUTES]: raw ingestion needs the store to be a Git repository root
```

**Fix.**

1. Add the two lines exactly as shown in [Files and layout](/atlas/reference/files-and-layout/#gitattributes):

   ```text
   *.raw.md   -filter -text
   *.raw.blob filter=lfs diff=lfs merge=lfs -text
   ```

2. Remove any later rule that re-sets `filter` or `text` for these patterns.
3. Confirm what Git resolves:

   ```bash
   git check-attr filter text -- sample.raw.md sample.raw.blob
   ```

4. Commit `.gitattributes`, then re-run `atlas compile`.

## `RAW-PAYLOAD-MISSING`

**Severity:** critical.

```text
[RAW-PAYLOAD-MISSING] notes/2026-12-01-scan-1a2b3c4d.raw.md: payload notes/2026-12-01-scan-1a2b3c4d.raw.blob is not a Git LFS pointer
```

Other forms:

| Message ends with | Meaning |
| --- | --- |
| `must name a .raw.blob in the envelope folder` | `payload` or `extraction.payload` points outside the envelope's folder. |
| `must name STEM.raw.blob` (or `STEM.extracted.raw.blob`) | The field is not exactly the expected file name. |
| `must be a non-symlink path inside the store` | The payload path crosses a symlink or leaves the store. |
| `… is absent` | The pointer file is not in the working tree. |
| `… is not a Git LFS pointer` | The working-tree file is neither a pointer nor a tracked file of the pointer's size. |
| `…: LFS object OID12 is missing` | With `--verify-payloads`, and always in ingest: the object is neither in `.git/lfs/objects/` nor hydrated in the working tree. |
| `payload blob is not a Git LFS pointer` | An unreferenced `.raw.blob` that is not a pointer. It is also reported as `RAW-ORPHAN`. |

**Cause.** Every commit stores a `.raw.blob` as a Git LFS **pointer**. In the working tree, Atlas accepts two forms:

- **The pointer itself.** When Atlas needs the bytes, it reads the object from `.git/lfs/objects/`.
- **Hydrated bytes**, as left by `git lfs pull` or `git lfs checkout`. Plain compile accepts them when the path is tracked, its Git index entry is a valid pointer, and the file has the pointer's size. Only `--verify-payloads`, ingest or a read with `atlas evidence` hashes them.

So `… is not a Git LFS pointer` means one of three things:

- a hydrated payload was edited and changed length;
- the `.raw.blob` holds raw bytes but is not tracked by Git;
- it was committed without the LFS filter (for example, before the `.gitattributes` lines existed), so the index holds the raw bytes instead of a pointer.

An edit that keeps the length shows up only as `RAW-HASH-MISMATCH … is corrupt (sha256 or size mismatch)` under `--verify-payloads`.

**Fix.**

1. If a hydrated payload was edited and the change is not committed, restore the tracked content:

   ```bash
   git -C "$store" restore --source=HEAD --staged --worktree -- notes/2026-12-01-scan-1a2b3c4d.raw.blob
   ```

2. If the blob is untracked and no envelope cites it, remove it. Payloads only enter a store through `atlas ingest`.
3. If it was committed without LFS, fix `.gitattributes` first (see [`RAW-ATTRIBUTES`](#raw-attributes)), then escalate as for a [committed mutation](#raw-mutated).
4. For a `… is missing` finding, download the object with `git lfs fetch`, then check again:

   ```bash
   git -C "$store" lfs fetch
   atlas compile --root "$store" --verify-payloads
   ```

   If the remote does not have the object, do not push it yourself. Missing admitted objects are a publication incident: report the capture and object id to the store steward and the trusted publisher.

## `RAW-MUTATED`

**Severity:** critical.

Excerpt of real compile output after one phrase of a committed envelope was edited:

```text
  [RAW-HASH-MISMATCH] notes/2026-12-01-meeting-eecabea4.raw.md: sha256(inline body) != content_hash
  [RAW-HASH-MISMATCH] notes/2026-12-01-meeting-eecabea4.raw.md: inline body is 108 bytes != content_bytes 113
  [RAW-MUTATED] notes/2026-12-01-meeting-eecabea4.raw.md: published raw file modified in working tree
```

Other forms:

```text
[RAW-MUTATED] PATH: published raw file modified in commit SHA10
[RAW-MUTATED] PATH: published raw file deleted in working tree (no identical-blob relocation)
[RAW-MUTATED] NEW_PATH: raw file relocated with changed bytes (OLD_PATH -> NEW_PATH) in working tree
[RAW-MUTATED] PATH: published raw pointer modified in working tree
```

**Cause.** Compile checks envelopes, payloads and receipts in first-parent history (`git log --first-parent -M100% --diff-filter=MDRT`), the index and the working tree. Any modification, deletion, type change or rename with changed bytes is a mutation. Only a byte-identical move passes, which is what `atlas mv` and `atlas jdex migrate` perform. Deleting every raw file and turning the capability off does not hide the finding, and nor does a revert: the mutating commit stays in reachable history.

**Fix.** Which fix applies depends on whether the change was committed.

- **Uncommitted change:** restore the file in both the index and the working tree with `git -C "$store" restore --source=HEAD --staged --worktree -- PATH`.
- **Moved by hand, not committed:** move it back, then use [`atlas mv`](/atlas/reference/cli/mv/), which moves the envelope with its payloads and records a redirect.
- **Committed change:** this is an integrity incident. Do not revert, rewrite or force-push history yourself, and do not re-ingest the same source: ingest re-verifies a duplicate and refuses a damaged one. Stop and report the commit to the store steward and the trusted publisher.
- **The capture really was wrong:** ingest a corrected capture and set `supersedes` on the new envelope. The old capture stays.

## `ADM-INTERNAL`

**Exit:** `5` or `4` (ingest).

```text
atlas ingest — FAIL [ADM-INTERNAL]: untrusted admission command: no pinned raw_admission in deployment configuration
```

**Cause.** Atlas never decides admission itself, and it trusts only the host's [`deployment.json`](/atlas/reference/deployment/). `atlas ingest SOURCE` runs the single executable pinned in `raw_admission` (path and SHA-256). There is no `PATH` lookup and no other way to choose it. `ADM-INTERNAL` means one of these:

| Message | Exit | Cause |
| --- | --- | --- |
| `untrusted admission command: no pinned raw_admission in deployment configuration` | `5` | No `raw_admission` in the deployment, or no deployment file. |
| `untrusted admission command: ATLAS_RAW_ADMISSION_CMD differs from the deployment pin` | `5` | The variable is set to something other than the pinned path. |
| `--admission-cmd differs from trusted deployment` | `5` | The flag is set to something other than the pinned path. |
| `untrusted admission command: cannot read raw_admission`, `… raw_admission digest differs from the deployment pin`, `… unsafe owner or permissions on deployment input`, `… invalid deployment configuration` | `5` | The pinned file is missing, replaced or unsafe, or `deployment.json` fails the [file safety rules](/atlas/reference/deployment/#file-safety-rules). |
| `admission command timed out`, `admission command failed to run` | `5` | The pinned executable ran longer than 300 seconds or could not start. |
| `admission denied` | `4` | The admission executable denied the source with a code Atlas does not recognise, or gave no valid verdict. |
| `atomic ingest requires a self-contained Git checkout`, `unsafe ingest workspace`, `atomic directory exchange unavailable on this platform` | `4` | The checkout cannot host an atomic ingest. See [where ingest runs](/atlas/guides/capture-evidence/#where-ingest-runs). |

Real output from a scratch store whose admission executable printed `{"verdict":"DENY","code":"VENDOR-SECRET-HIT","message":"token found at line 3"}`:

```text
atlas ingest — FAIL [ADM-INTERNAL]: admission denied
```

The vendor code is not on Atlas's list, so it becomes `ADM-INTERNAL`, and the vendor message is never shown. Read the admission service's own audit log for the reason.

**Fix.**

- Ask your operators to pin the admission executable in `deployment.json`. Agents never edit that file.
- Unset `ATLAS_RAW_ADMISSION_CMD` and drop `--admission-cmd`, or set them to the exact pinned path. They are match-only guards: they can only refuse.
- For a pinned file that fails its digest or safety check, report it to your operators; it may have been replaced.
- For `admission denied`, check the admission service's audit log, then fix the source or ask for an approval.
- For a checkout error, ingest from a standalone clone instead of a mounted submodule or linked worktree.
- Or admit the source elsewhere and import the bundle with `atlas ingest --bundle`. Bundle mode does not need the pin, but it still needs the store grant and signer trust.

### Deployment, admission and receipt codes

| Code | Where | Exit | Meaning |
| --- | --- | --- | --- |
| `RAW-CAPABILITY-DISABLED` | ingest preflight | `3` | `capabilities.raw.enabled` is false. |
| `ADM-RAW-DISABLED` | ingest preflight | `3` | The deployment does not grant this store and security domain in `raw_ingest_stores`, the deployment file is invalid, or the store is `confidential_local_only`. |
| `ADM-POLICY-UNKNOWN` | ingest preflight | `3` | [Fleet policy](/atlas/concepts/fleet-policy/) cannot establish the store's confidentiality, for example because a bound policy is unavailable or has no entry for the store. |
| `ADM-SIGNER-UNTRUSTED` | ingest; every `evidence` verb | `4` | No trusted allowed-signers file (`… allowed-signers file is not configured`), an override that differs from it, no matching principal in it, or a verified key that differs from the receipt's signer. |
| `ADM-UNSIGNED` | ingest; `evidence` | `4` | The receipt has no embedded signature. Signatures are mandatory. |
| `ADM-SIGNATURE-INVALID` | ingest; `evidence` | `4` | `ssh-keygen -Y verify` rejected the signature, including a signing key that is not in the allowed-signers file. |
| `ADM-RECEIPT-INVALID` | compile; ingest; `evidence` | critical / `4` | Receipt malformed, misplaced or failing the schema, including `$.store_key: missing or mismatched deployment receipt host`; unsafe bundle path; wrong signer namespace or algorithm; non-ASCII signature; missing large-object approval; duplicate that fails re-verification. |
| `ADM-RECEIPT-MISMATCH` | ingest | `4` | The receipt's `artifact_path` does not name the envelope, or a duplicate has a different sensitivity. |
| `ADM-RECEIPT-MISSING` | ingest `--bundle` | `4` | The bundle does not hold exactly one envelope and one receipt. |
| a recognised `ADM-*` code | ingest | `4` | Admission denied the source with that code, for example `ADM-OVER-THRESHOLD-UNAPPROVED`. The message is always `admission denied`. |
| `ADM-INTERNAL` | ingest; `evidence` | `5` / `4` | See above. In signature checks it also means `ssh-keygen` or the signers file is unavailable. |

Signatures are verified with `ssh-keygen -Y verify -I kings-guard-admission -n atlas-admission-receipt-v1` against the deployment's `admission_allowed_signers`. The signer key must be `ssh-ed25519`. `--allowed-signers` and `ATLAS_ADMISSION_ALLOWED_SIGNERS` cannot supply another file; they must match the configured one. Plain compile never verifies signatures.

## `SELECTOR-INVALID`

**Severity:** critical.

```text
[SELECTOR-INVALID] notes/decision.memory.md: relates_to[0] -> notes/2026-12-01-meeting-eecabea4.raw.md: quote_hash does not match the selected lines
```

**Cause.** A `derived_from` edge to a `.raw.md` envelope is a provenance claim. Compile checks it in this order. The message after the colon tells you which check failed:

| Message | Fix |
| --- | --- |
| A cross-store raw edge message | Cite raw evidence only from a page in the same store. |
| `target raw envelope does not exist in this store` | Correct the path, or follow the redirect with `atlas mv`. |
| `target_hash is required` / `target_hash does not match the envelope content_hash` | Regenerate the edge with `atlas evidence selector`. |
| `representation none has no addressable text` | The capture has no text to quote. Drop the selector and keep a bare edge. |
| `line_end N > line count M`, `inverted page range …`, `page selector requires extraction.page_map` | Choose a range that exists in the capture. |
| `heading '…' does not occur within the selected range` | Widen the range or drop `heading`. |
| `quote_hash does not match the selected lines` | The range moved; regenerate the edge. |

When the text is in an LFS object, plain compile checks only the selector's structure. Bounds, headings and `quote_hash` are checked against the bytes by `atlas compile --verify-payloads` and when the edge is read, so a broken selector can pass plain compile. A second, non-blocking finding, `SELECTOR-OVERLAP`, warns when two edges on the same page cite overlapping line ranges of the same capture.

**Fix.** Do not hand-write selectors. Generate them:

```bash
atlas evidence selector notes/2026-12-01-meeting-eecabea4.raw.md --lines 2-2 --root "$store"
```

```text
relates_to:
- path: notes/2026-12-01-meeting-eecabea4.raw.md
  kind: derived_from
  target_hash: sha256:eecabea4c702b4eb10d816c4b982fbae9d9c6e09d62235154d255cd67f013809
  selector:
    representation: verbatim
    line_start: 2
    line_end: 2
    quote_hash: sha256:4695737f05c954acd46a02af4cedcc9b7b963c5752d057b516656dc0d38639fa
```

Paste the edge into the memory page's `relates_to`, then run compile.

## `evidence show` exit codes

`atlas evidence show` (and the shorthand `atlas evidence PAGE --edge N --max-tokens N`) prints `atlas evidence — FAIL: MESSAGE`, or `{"ok": false, "exit": N, "error": "…"}` with `--json`.

| Exit | Typical message | What to do |
| --- | --- | --- |
| `2` | `--edge and --max-tokens are required`; `edge N out of range (M raw derived_from edges)`; `evidence starts from a memory page, not a raw file`; `selector: …` | Fix the arguments. Start from the citing memory page, not the envelope. |
| `3` | `restricted evidence requires authorisation for this store and user` | The receipt says `restricted` and your effective user ID is not listed for this store under `restricted_evidence` in the deployment. Ask your operators for a grant; no variable or flag grants access. |
| `3` | `page … is not eligible for recall`; `staging evidence is not eligible`; `raw evidence is not enabled under a valid contract`; `page is outside the store`; a cross-store edge | The page or capture is outside the evidence boundary. Promote it out of `staging/`, or cite it from the right store. |
| `4` | `receipt signature unchecked: trusted admission allowed-signers file is not configured` | The deployment names no signers file. Ask your operators. |
| `4` | `target receipt signature is not trusted (ADM-SIGNATURE-INVALID: …)` (or another `ADM-*` code) | The receipt does not verify against the trusted signers. Investigate with `atlas evidence inspect`. |
| `4` | `edge target … does not exist`; `edge target_hash does not match the envelope content_hash`; `target receipt is missing, invalid, or inconsistent with the envelope`; `representation none has no addressable text`; `… object is corrupt`; `selector: quote_hash …` | An integrity failure. Run `atlas compile --verify-payloads` and `atlas evidence verify --verify-payloads` to find the cause. |
| `5` | `extraction payload PATH is not hydrated; pass --fetch to download this single object` | The object is neither in `.git/lfs/objects/` nor hydrated in the working tree. Re-run with `--fetch`, or run `git lfs fetch` first. |
| `5` | `LFS fetch failed for PATH`; `no extraction payload to fetch` | Check LFS remote access, then retry. |

Once they start their report, `inspect` and `verify` exit `0` or `4` and print every finding. A store whose deployment names no signers file fails `verify` even when it holds no captures. Real output:

```text
$ atlas evidence verify --root "$store"
atlas evidence verify — 0 envelopes, 0 payloads verified, 0/0 signatures
  CRITICAL [ADM-SIGNER-UNTRUSTED] .atlas/receipts: signatures unchecked: trusted admission allowed-signers file is not configured
FAIL
```

## Related pages

- [Raw evidence and provenance](/atlas/concepts/raw-evidence/)
- [Capture raw evidence](/atlas/guides/capture-evidence/)
- [Host deployment and trust](/atlas/reference/deployment/)
- [atlas ingest](/atlas/reference/cli/ingest/) and [atlas evidence](/atlas/reference/cli/evidence/)
- [Diagnostics](/atlas/reference/diagnostics/) and [Exit codes](/atlas/reference/exit-codes/)

## Sources

- `references/raw-jdex.md`
- `scripts/atlas_cli/core/raw.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/core/provenance.py`
- `scripts/atlas_cli/core/receipts.py`
- `scripts/atlas_cli/core/deployment.py`
- `scripts/atlas_cli/core/gitcmd.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/evidence.py`

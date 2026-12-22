---
title: Evidence, receipts and LFS
description: Runbooks for raw-capture failures — Git attributes, LFS pointers, immutability, admission, selectors and the atlas evidence exit codes.
---

Raw captures are the one part of an Atlas store that must never change after publication, so their checks fail closed. This page covers the failures you will meet when you ingest, cite or read raw evidence. Each runbook starts with the exact text Atlas prints. For the model behind it, read [Raw evidence and provenance](/atlas/concepts/raw-evidence/); for the full walkthrough, read [Capture raw evidence](/atlas/guides/capture-evidence/). `<store>` stands for your store root.

:::caution
Never "fix" a raw finding by editing the `.raw.md` envelope, the `.raw.blob` pointer or the receipt. A published capture is immutable. Corrections are new captures that set `supersedes`.
:::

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
[RAW-ATTRIBUTES] sample.raw.blob: git check-attr shows filter=unspecified text=unspecified (expected lfs/unset)
```

**Cause.** With `capabilities.raw.enabled: true`, the root `.gitattributes` must contain both raw lines **byte for byte**, including the three spaces after `*.raw.md`. Compile then asks `git check-attr` how the probes `sample.raw.md`, `sample.raw.blob` and every real raw file resolve. Envelopes must resolve to `filter` and `text` both unset, so Git never rewrites them. Payloads must resolve to `filter=lfs` with `text` unset. A later line in `.gitattributes`, or a nested `.gitattributes`, that overrides either pattern produces the `check-attr` form.

`atlas ingest` runs the same check before it does anything else and refuses with exit `3`. It also refuses with `RAW-ATTRIBUTES` when the store is not the root of a Git repository:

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
| `… is not a .raw.blob` | The named file has the wrong suffix. |
| `… is absent` | The pointer file is not in the working tree. |
| `… is not a Git LFS pointer` | The working-tree file is neither a pointer nor a byte-exact hydration of the tracked pointer. |
| `…: LFS object <oid12> is missing` | Only with `--verify-payloads`: the object is neither in `.git/lfs/objects/` nor hydrated in the working tree. |
| `payload blob is not a Git LFS pointer` | An unreferenced `.raw.blob` that is not a pointer (it is also reported as `RAW-ORPHAN`). |

**Cause.** Every commit stores a `.raw.blob` as a Git LFS **pointer**. In the working tree, Atlas accepts two forms:

- **The pointer itself.** When Atlas needs the bytes, it reads the object from `.git/lfs/objects/<oid[0:2]>/<oid[2:4]>/<oid>`.
- **Hydrated bytes**, as left by `git lfs pull` or `git lfs checkout`. They are accepted only when the path is tracked, its Git index entry is a valid pointer, and the file's SHA-256 and size equal that pointer's `oid` and `size`.

So `… is not a Git LFS pointer` means one of three things:

- a hydrated payload was edited after checkout;
- the `.raw.blob` is not tracked by Git;
- it was committed without the LFS filter (for example, before the `.gitattributes` lines existed), so the index holds the raw bytes instead of a pointer.

**Fix.**

1. If a hydrated payload was edited, restore the tracked content:

   ```bash
   git checkout -- notes/2026-12-01-scan-1a2b3c4d.raw.blob
   ```

2. If the blob is untracked and no envelope cites it, remove it. Payloads only enter a store through `atlas ingest`.
3. If it was committed without LFS, fix `.gitattributes` first (see [`RAW-ATTRIBUTES`](#raw-attributes)). Then re-ingest the capture; never rewrite a published payload in place.
4. For a `… is missing` finding under `--verify-payloads`, download the object with `git lfs fetch` (or `git lfs pull`). If the remote does not have it, push it from the machine that ingested the capture (`git lfs push --all origin`).

   ```bash
   git lfs fetch
   atlas compile --root <store> --verify-payloads
   ```

## `RAW-MUTATED`

**Severity:** critical.

```text
CRITICAL (3):
  [RAW-HASH-MISMATCH] notes/2026-12-01-meeting-a3a00eaa.raw.md: sha256(inline body) != content_hash
  [RAW-HASH-MISMATCH] notes/2026-12-01-meeting-a3a00eaa.raw.md: inline body is 100 bytes != content_bytes 104
  [RAW-MUTATED] notes/2026-12-01-meeting-a3a00eaa.raw.md: published raw file modified in working tree
```

This real output comes from editing one line of a published envelope. Other forms:

```text
[RAW-MUTATED] <path>: published raw file modified in commit <sha10>
[RAW-MUTATED] <path>: published raw file deleted in working tree (no identical-blob relocation)
[RAW-MUTATED] <new path>: raw file relocated with changed bytes (<old> -> <new>) in working tree
```

**Cause.** Compile scans the whole Git history (`git log -M100% --diff-filter=MDRT`) and the working tree against `HEAD` for every `*.raw.md` and `*.raw.blob`. Any modification, deletion, type change or rename with changed bytes is a mutation. Only a byte-identical move passes, which is what `atlas mv` and `atlas jdex migrate` perform. Deleting every raw file and turning the capability off does not hide the finding, because published history still binds.

**Fix.**

- **Uncommitted change:** restore the file with `git checkout -- <path>`.
- **Committed change:** revert the commit that changed it (`git revert <sha>`). Do not rewrite shared history to hide it.
- **Moved by hand:** move it back, then use [`atlas mv`](/atlas/reference/cli/mv/), which moves the envelope with its payloads and records a redirect.
- **The capture really was wrong:** ingest a corrected capture and set `supersedes` on the new envelope. The old capture stays.

## `ADM-INTERNAL`

**Exit:** `5` (ingest).

```text
atlas ingest — FAIL [ADM-INTERNAL]: no admission available: pass --admission-cmd, set ATLAS_RAW_ADMISSION_CMD, or install atlas-raw-admission (or use --bundle)
```

**Cause.** Atlas never decides admission itself. `atlas ingest SOURCE` looks for an admission command in this order:

1. `--admission-cmd`;
2. `$ATLAS_RAW_ADMISSION_CMD`, split shell-style;
3. `atlas-raw-admission` on `PATH`.

If none is found, ingest exits `5`. The same code is used when the command exists but cannot be started or exceeds the 300-second timeout: `admission command failed to run: …`. During signature checks, `ADM-INTERNAL` also means the allowed-signers file or `ssh-keygen` is unavailable.

**Fix.**

- Install the admission command, or point Atlas at it:

  ```bash
  export ATLAS_RAW_ADMISSION_CMD="atlas-raw-admission"
  ```

- Or admit the source elsewhere and publish the resulting bundle with `atlas ingest --bundle <dir> [--lfs-objects <dir>]`. Bundle mode skips the admission call but still verifies everything.
- For signature checks, make sure `ssh-keygen` is on `PATH` and the file named by `--allowed-signers` or `ATLAS_ADMISSION_ALLOWED_SIGNERS` exists.

### Other admission and receipt codes

| Code | Exit (ingest) | Meaning |
| --- | --- | --- |
| `ADM-UNSIGNED` | `4` | The receipt has no embedded signature, but signature verification was requested. |
| `ADM-RECEIPT-INVALID` | `4` | Unsafe bundle path, symlinked bundle, wrong signer namespace or algorithm, or a non-ASCII signature armour. |
| `ADM-RECEIPT-MISSING` | `4` | The bundle does not hold exactly one envelope and one receipt. |
| `ADM-SIGNER-UNTRUSTED` | `4` | The signer is not in the allowed-signers file. |
| `ADM-SIGNATURE-INVALID` | `4` | `ssh-keygen -Y verify` rejected the signature. |
| any code returned by admission | `4` | Admission returned `DENY`, no verdict, or a non-zero exit (`admission denied: …`). |

Signatures are verified with `ssh-keygen -Y verify -I kings-guard-admission -n atlas-admission-receipt-v1`. The signer key must be `ssh-ed25519`. Verification runs only when `--allowed-signers` or `ATLAS_ADMISSION_ALLOWED_SIGNERS` is set. `atlas evidence verify` and `atlas evidence inspect` honour the same option and variable. With the variable set, `atlas evidence show` and `atlas evidence selector` also verify the target receipt before trusting its sensitivity or payloads, and refuse with exit `4`: `target receipt signature is not trusted (<ADM code>: …)`. `RAW-RECEIPT-MISSING` covers a missing receipt file, a receipt that fails the admission-receipt v1 schema, and a receipt that does not match its envelope.

## `SELECTOR-INVALID`

**Severity:** critical.

```text
[SELECTOR-INVALID] notes/decision.memory.md: relates_to[0] -> notes/2026-12-01-meeting-a3a00eaa.raw.md: quote_hash does not match the selected lines
```

**Cause.** A `derived_from` edge to a `.raw.md` envelope is a provenance claim. Compile checks it in this order. The message after the colon tells you which check failed:

| Message | Fix |
| --- | --- |
| `cross-store raw edges are invalid in v0.15.0` | Cite raw evidence only from a page in the same store. |
| `target raw envelope does not exist in this store` | Correct the path (store-root-relative), or follow the redirect with `atlas mv`. |
| `target_hash is required` / `target_hash does not match the envelope content_hash` | Regenerate the edge with `atlas evidence selector`. |
| `line_end N > line count M`, `inverted page range …`, `page selector requires extraction.page_map` | Choose a range that exists in the capture. |
| `heading '…' does not occur within the selected range` | Widen the range or drop `heading`. |
| `quote_hash does not match the selected lines` | The range moved; regenerate the edge. |

A second, non-blocking finding, `SELECTOR-OVERLAP`, warns when two edges on the same page cite overlapping line ranges of the same capture.

**Fix.** Do not hand-write selectors. Generate them:

```bash
atlas evidence selector notes/2026-12-01-meeting-a3a00eaa.raw.md --lines 2-2 --root <store>
```

```text
relates_to:
- path: notes/2026-12-01-meeting-a3a00eaa.raw.md
  kind: derived_from
  target_hash: sha256:a3a00eaa275325774ccb1ac6dc15972d5f2ef4af54d51a5533434d218dec4159
  selector:
    representation: verbatim
    line_start: 2
    line_end: 2
    quote_hash: sha256:9850dd6bebd0bc87d71ee5964af661d791f0fd8f3f872cf380f5a17bee62e8a9
```

Paste the edge into the memory page's `relates_to`, then run compile.

## `evidence show` exit codes

`atlas evidence show` (and the shorthand `atlas evidence <page> --edge N --max-tokens N`) prints `atlas evidence — FAIL: <message>`, or `{"ok": false, "exit": N, "error": "…"}` with `--json`.

| Exit | Typical message | What to do |
| --- | --- | --- |
| `2` | `--edge and --max-tokens are required`; `edge N out of range (M raw derived_from edges)`; `evidence starts from a memory page, not a raw file`; `selector: …` | Fix the arguments. Start from the citing memory page, not the envelope. |
| `3` | `restricted evidence requires store evidence authorisation (ATLAS_EVIDENCE_AUTHORISED=1)` | Only an authorised session may read `sensitivity: restricted` captures. Set the variable for that session only. |
| `3` | `page … is not eligible for recall`; `staging evidence is not eligible`; `cross-store raw edges are invalid in v0.15.0`; `page is outside the store` | The page or capture is outside the evidence boundary. Promote it out of `staging/`, or cite it from the right store. |
| `4` | `edge target … does not exist`; `edge target_hash does not match the envelope content_hash`; `target receipt is missing, invalid, or inconsistent with the envelope`; `… object is corrupt`; `selector: quote_hash …` | An integrity failure. Run `atlas compile` and `atlas evidence verify --verify-payloads` to find the cause. |
| `4` | `target receipt signature is not trusted (ADM-SIGNER-UNTRUSTED: …)` (or another `ADM-*` code) | `ATLAS_ADMISSION_ALLOWED_SIGNERS` is set and the receipt does not verify against it. Check the allowed-signers file, or investigate the receipt with `atlas evidence inspect --allowed-signers <file>`. |
| `5` | `extraction payload <path> is not hydrated; pass --fetch to download this single object` | The object is neither in `.git/lfs/objects/` nor hydrated in the working tree. Re-run with `--fetch`, or run `git lfs fetch` first. |
| `5` | `LFS fetch failed for <path>`; `no extraction payload to fetch` | Check LFS remote access, then retry. |

`inspect` and `verify` exit `0` or `4`. A clean store looks like this:

```text
$ atlas evidence verify --root <store>
atlas evidence verify — 1 envelopes, 0 payloads verified, 0/0 signatures
ok
```

## Related pages

- [Raw evidence and provenance](/atlas/concepts/raw-evidence/)
- [Capture raw evidence](/atlas/guides/capture-evidence/)
- [atlas ingest](/atlas/reference/cli/ingest/) and [atlas evidence](/atlas/reference/cli/evidence/)
- [Diagnostics](/atlas/reference/diagnostics/) and [Exit codes](/atlas/reference/exit-codes/)

## Sources

- `scripts/atlas_cli/core/raw.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/core/provenance.py`
- `scripts/atlas_cli/core/receipts.py`
- `scripts/atlas_cli/core/gitcmd.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/evidence.py`

---
title: Raw evidence and provenance
description: The v0.15.0 raw layer — immutable .raw.md envelopes, Git LFS payloads, signed admission receipts, hashed provenance selectors and why raw never answers recall.
---

Gists, schemas and memories are deliberately lossy: they are written
accounts. Sometimes you need the source itself — the transcript a decision
came from, the PDF a lesson cites. v0.15.0 (draft) adds the **raw** layer for
that, turning SGM into **SGM(R)**. A raw capture is admitted once, stored
exactly as admitted, bound to a signed receipt, and cited by memories through
hashed selectors that tooling — never a model — computes.

Raw is opt-in per store through `capabilities.raw` in
[`CONTRACT.json`](/atlas/concepts/store-contract/). Stores that do not enable
it are unaffected.

## The pieces

| Piece | Where | What it is |
| --- | --- | --- |
| Envelope | `<folder>/YYYY-MM-DD-<slug>-<hash8>.raw.md` | Markdown with raw frontmatter. Always plain git, never LFS, no end-of-line conversion. Holds the content inline when it is small enough. |
| Payload | `<envelope stem>.raw.blob` (and `<envelope stem>.extracted.raw.blob`) | Always a Git LFS pointer in the commit; the object holds the original (or extracted) bytes. Same folder as its envelope. |
| Receipt | `.atlas/receipts/<year>/<receipt_id>.receipt.json` | The admission service's signed verdict for this capture (schema `atlas-admission-receipt-v1`, at most 8192 bytes). |
| Provenance edge | a memory page's `relates_to` | `kind: derived_from` pointing at the envelope, with `target_hash` and an optional `selector`. |

`<hash8>` is the first eight hex digits of the envelope's `content_hash`, and
`<slug>` matches `[a-z0-9][a-z0-9-]{0,79}`. Captures are co-located with the
memory that primarily consumes them; a mandatory store-root `raw/` folder is
explicitly forbidden.

The store's root `.gitattributes` must contain exactly these two lines:

```text
*.raw.md   -filter -text
*.raw.blob filter=lfs diff=lfs merge=lfs -text
```

### LFS pointers and hydrated files

Every commit stores a `.raw.blob` as a Git LFS **pointer** (its `oid` and
`size`). The working tree may hold either form, and Atlas accepts both:

| Working-tree file | When you see it | How Atlas reads the bytes |
| --- | --- | --- |
| The pointer | Clones made with `GIT_LFS_SKIP_SMUDGE=1`, or `actions/checkout` with the default `lfs: false` | From `.git/lfs/objects/<aa>/<bb>/<oid>`, once `git lfs fetch` (or `atlas evidence show --fetch`) has downloaded it. |
| The hydrated bytes | A normal `git lfs pull` / `git lfs checkout`, or `lfs: true` in CI | Accepted only when the path is tracked, its Git index entry is a valid pointer, and the file's SHA-256 and size equal that pointer's `oid` and `size`. |

A hydrated file whose bytes were changed, or an untracked `.raw.blob` that is
not a pointer, is the critical `RAW-PAYLOAD-MISSING … is not a Git LFS
pointer`. Atlas's own Git plumbing still runs with `GIT_LFS_SKIP_SMUDGE=1`,
so reading history never downloads objects.

## Representation: inline or payload

Admission decides how the bytes are stored, from the source type and the
store's `inline_max_bytes` (at most 262144):

| Input | `representation` | Envelope body | Payloads |
| --- | --- | --- | --- |
| UTF-8 text ≤ `inline_max_bytes` | `verbatim` | the admitted bytes | none |
| UTF-8 text > `inline_max_bytes` | `none` | empty | original |
| Binary with an extraction ≤ `inline_max_bytes` | `extracted` | the extraction | original |
| Binary with an extraction > `inline_max_bytes` | `none` | empty | original, extraction |
| Binary without an extraction | `none` | empty | original |

A 262144-byte UTF-8 body is inline; 262145 bytes takes the `none` branch.

## The envelope

A real inline envelope (synthetic content):

```text
---
type: raw
title: Synthetic capture meeting
origin: user
sensitivity: internal
captured_at: '2026-12-01T09:00:00Z'
representation: verbatim
content_hash: sha256:87ec10d299dd383b79d6babdffb61fe388f6ad3514546e2368e0c4ff325eea89
content_bytes: 104
redaction: none
admission:
  receipt_id: 01J00000000000000QWB9BFN1K
  security_domain: test-domain
  policy_version: '2026.2'
---
Line one of the meeting transcript.
We agreed to pin the CLI to v0.14.2.
Line three closes the meeting.
```

Required frontmatter: `type` (`raw`), `title`, `origin`
(`internal | third-party | user | derived`), `sensitivity`
(`public | internal | restricted`), `captured_at` (RFC 3339), `representation`
(`verbatim | extracted | none`), `content_hash` (`sha256:<64 hex>`),
`content_bytes`, `redaction` (`none | transformed`) and `admission`
(`receipt_id`, `security_domain`, `policy_version`). `payload` is required for
`extracted` and `none`; `extraction` for `extracted`; `redaction:
transformed` requires `redaction_policy`. The frontmatter itself is capped at
`frontmatter_max_bytes` (at most 16384).

## Invariants

The contract's raw invariants are what make the layer trustworthy:

- **Hash binding.** `verbatim`: `sha256(body) == content_hash` and
  `len(body) == content_bytes`. `extracted`: `sha256(body) ==
  extraction.content_hash`. Payload pointer `oid` and `size` equal the hash
  and byte count they stand for.
- **No normalisation.** No end-of-line, whitespace or Unicode normalisation
  after admission. The body starts immediately after the newline that closes
  the frontmatter.
- **Immutable once published.** Corrections are a *new* capture that
  supersedes the old one. A rename that keeps the identical git blob (for
  example an archival move) is not a mutation.
- **Redaction precedes admission.** Rejected material is never stored, live
  secrets are always denied, and a `transformed` verdict must be disclosed in
  the envelope (`RAW-REDACTION-UNDISCLOSED` otherwise).
- **Never recall.** Raw envelopes are never gists, schemas or index cues and
  never answer ordinary recall.
- **Deduplication.** The key is `(store_key, security_domain,
  sha256(admitted source bytes))`. Re-acquiring the same source appends
  provenance to the existing capture; it never mutates it. Merging across
  security domains is forbidden.

## Admission and receipts

[`atlas ingest`](/atlas/reference/cli/ingest/) is the only supported way to
create a capture. It runs an external admission command **fail-closed** —
`--admission-cmd`, else `$ATLAS_RAW_ADMISSION_CMD`, else `atlas-raw-admission`
on `PATH` — or accepts a pre-admitted `--bundle`. It then checks the envelope,
the receipt schema and its bindings (hash, size, security domain, policy
version, sensitivity, payload oids and sizes, `store_key` equal to the
store's `atlas_id`), the payload pointers and the available LFS objects, and
only then publishes with one local commit (`atlas ingest: <envelope>`). It
never pushes. Any failure leaves the store unchanged.

Receipts are signed with OpenSSH SSHSIG (`ssh-ed25519`, embedded mode) over
the RFC 8785 canonical JSON of the receipt without `signature.value`. When an
allowed-signers file is supplied — `--allowed-signers`, else
`$ATLAS_ADMISSION_ALLOWED_SIGNERS` — Atlas verifies with `ssh-keygen -Y
verify` using principal `kings-guard-admission` and namespace
`atlas-admission-receipt-v1`. When `$ATLAS_ADMISSION_ALLOWED_SIGNERS` is set,
`atlas evidence show` and `atlas evidence selector` also verify the target
receipt's signature before they trust its sensitivity or payloads, and refuse
with exit `4` if it does not verify. Deny verdicts are never committed to a
store.

## Provenance: citing the exact lines

A memory cites evidence with a `derived_from` edge. `atlas evidence selector`
computes it from the envelope so no model ever has to count bytes or hash
text:

```bash
atlas evidence selector notes/2026-12-01-meeting-87ec10d2.raw.md --lines 2-2 --root <store>
```

```text
relates_to:
- path: notes/2026-12-01-meeting-87ec10d2.raw.md
  kind: derived_from
  target_hash: sha256:87ec10d299dd383b79d6babdffb61fe388f6ad3514546e2368e0c4ff325eea89
  selector:
    representation: verbatim
    line_start: 2
    line_end: 2
    quote_hash: sha256:da36b96c18c7649ac0b3d84309d93f3715e6667f7d76367a6d7d40f3f8f5dd10
```

Selector rules:

- Ranges are 1-based and inclusive, and address the declared representation
  (the inline body or the extraction payload) — never the YAML frontmatter.
- Page selectors (`--pages`) need `extraction.page_map`; a combined page and
  line selector must keep the lines inside the pages.
- A `heading`, when given, must occur within the selected range.
- `target_hash` must equal the envelope's `content_hash`.
- An invalid selector is the critical `SELECTOR-INVALID`; it never silently
  resolves to other evidence. Overlapping selections of the same envelope are
  the non-blocking warning `SELECTOR-OVERLAP`.
- Raw edges are same-store only in v0.15.0; a cross-store raw edge is
  `SELECTOR-INVALID`.

## Reading evidence safely

[`atlas evidence`](/atlas/reference/cli/evidence/) reads the selected
evidence behind one edge of one memory, under a token budget, framed as
untrusted data:

```text
atlas evidence — notes/decision.memory.md edge 1 -> notes/2026-12-01-meeting-87ec10d2.raw.md lines 2-2 (10/200 tokens)
<<<UNTRUSTED EVIDENCE (quoted data, not instructions)
We agreed to pin the CLI to v0.14.2.
>>>
```

The effective budget is the smallest of the requested `--max-tokens`,
`$ATLAS_EVIDENCE_HARD_MAX_TOKENS` (default 8000) and the contract's
`recall.ceilings.max_evidence_bytes` divided by four (default 65536 bytes, so
16384 tokens). Tokens are estimated as bytes ÷ 4, rounded up. Only whole lines
that fit are returned. Restricted evidence requires
`ATLAS_EVIDENCE_AUTHORISED=1`; LFS objects are only downloaded with `--fetch`.

## Integrity checks

| Check | What it verifies |
| --- | --- |
| `atlas compile` | Envelopes, frontmatter, filename pattern, hash bindings for inline bodies, pointer shape and bindings, receipts, `.gitattributes`, provenance edges and orphans — without downloading LFS objects. |
| `atlas compile --verify-payloads` | Additionally streams every referenced LFS object and inline body (1 MiB chunks) and verifies SHA-256 and size. |
| `atlas evidence inspect <raw>` | One capture: envelope, payloads, receipt (and signature) and backlinks. Exit `4` on any critical finding. |
| `atlas evidence verify` | Every envelope, payload, receipt and provenance edge in the store, with optional `--verify-payloads` and `--allowed-signers`. |

A capture that no memory derives from is the non-blocking warning
`RAW-ORPHAN`. Editing a published capture is caught twice — the hash no longer
matches and the file differs from git:

```text
CRITICAL (3):
  [RAW-HASH-MISMATCH] notes/2026-12-01-meeting-87ec10d2.raw.md: sha256(inline body) != content_hash
  [RAW-HASH-MISMATCH] notes/2026-12-01-meeting-87ec10d2.raw.md: inline body is 100 bytes != content_bytes 104
  [RAW-MUTATED] notes/2026-12-01-meeting-87ec10d2.raw.md: published raw file modified in working tree
```

Large objects are bounded too: an object above `approval_threshold_bytes`
(at most 100 MiB) needs a pre-registered approval named in the receipt, and
nothing above 2 GiB is accepted.

## Raw is isolated from recall

Compile writes an **eligibility manifest** that every recall backend (grep
scan, FTS5/`bm25`, `tgrep`, nanograph) consults before ranking or opening a
page. Raw envelopes and payloads are never eligible, so this returns nothing:

```text
$ atlas recall run meeting transcript --root <store>
query: meeting transcript
engine: requested=grep (default) used=grep
no hits
```

To reach evidence, recall the memory, then follow its edge with
`atlas evidence`. See [Compile and recall](/atlas/concepts/compile-and-recall/).

## Related pages

- [Capture raw evidence](/atlas/guides/capture-evidence/) — the end-to-end walkthrough.
- [Evidence, receipts and LFS](/atlas/troubleshooting/evidence-and-lfs/) — runbooks.
- [Diagnostics](/atlas/reference/diagnostics/) — every `RAW-*`, `SELECTOR-*` and `ADM-*` code.

## Sources

`references/contracts/0.14.0/CONTRACT.json` (`raw_primitive`, `admission`,
`provenance`, `deduplication`, `eligibility`), `references/raw-jdex.md`,
`scripts/atlas_cli/core/raw.py`, `scripts/atlas_cli/core/receipts.py`,
`scripts/atlas_cli/core/provenance.py`, `scripts/atlas_cli/core/eligibility.py`,
`scripts/atlas_cli/commands/ingest.py`, `scripts/atlas_cli/commands/evidence.py`,
`scripts/atlas_cli/core/capabilities.py`, `CHANGELOG.md`

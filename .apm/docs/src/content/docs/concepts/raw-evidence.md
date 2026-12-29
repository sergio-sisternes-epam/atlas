---
title: Raw evidence and provenance
description: The raw layer — immutable .raw.md envelopes, Git LFS payloads, signed admission receipts, hashed provenance selectors, host deployment trust and why raw never answers recall.
---

Gists, schemas and memories are deliberately lossy: they are written
accounts. Sometimes you need the source itself — the transcript a decision
came from, the PDF a lesson cites. The **raw** layer covers that, turning
SGM into **SGM(R)**. A raw capture is admitted once, stored
exactly as admitted, bound to a signed receipt, and cited by memories through
hashed selectors that tooling — never a model — computes.

Raw is a contract capability: each store opts in through `capabilities.raw`
in its [store contract](/atlas/concepts/store-contract/). Stores that do not
enable it are unaffected. Raw also depends on trust that a store cannot grant
itself, held in the host's [deployment file](/atlas/reference/deployment/).

## Turning it on

:::caution[Raw activation is a human steward action]
No CLI command enables `capabilities.raw`. A human steward activates raw evidence by editing `CONTRACT.json` in a reviewed change and then running `atlas compile`. This is the one supported exception to the rule that a contract changes only through the CLI: agents never hand-edit `CONTRACT.json`, and an agent that needs raw evidence stops and asks the steward. A CLI writer for this step is a planned follow-up before general availability.
:::

The steward's change sets the
[capability stamp](/atlas/reference/contract/#atlas_release-stamps) in
`atlas_release`, adds `capabilities.raw` (`enabled`, `security_domain`,
`activated_at`) and adds the
raw lines to the root `.gitattributes`. Every reader of the store must
understand capabilities first. Activation in the store is not enough to
ingest: the host's deployment must also grant the store and its security
domain. The [capture guide](/atlas/guides/capture-evidence/) walks through
both.

## The pieces

| Piece | Where | What it is |
| --- | --- | --- |
| Envelope | `FOLDER/YYYY-MM-DD-SLUG-HASH8.raw.md` | Markdown with raw frontmatter. Always plain Git, never LFS, no end-of-line conversion. Holds the content inline when it is small enough. |
| Payload | `STEM.raw.blob` and, for a large extraction, `STEM.extracted.raw.blob` | Always a Git LFS pointer in the commit; the object holds the original (or extracted) bytes. `STEM` is the envelope's file name without `.raw.md`, in the same folder. |
| Receipt | `.atlas/receipts/YEAR/RECEIPT_ID.receipt.json` | The admission service's signed verdict for this capture (schema `atlas-admission-receipt-v1`, at most 8192 bytes). `YEAR` is the UTC year of the receipt's `issued_at`. |
| Provenance edge | a memory page's `relates_to` | `kind: derived_from` pointing at the envelope, with `target_hash` and an optional `selector`. |

`HASH8` is the first eight hex digits of the envelope's `content_hash`, and
`SLUG` matches `[a-z0-9][a-z0-9-]{0,79}`. Captures are co-located with the
memory that primarily consumes them; a mandatory store-root `raw/` folder is
explicitly forbidden.

The store's root `.gitattributes` must contain exactly these two lines:

```text
*.raw.md   -filter -text
*.raw.blob filter=lfs diff=lfs merge=lfs -text
```

### LFS pointers and hydrated files

Every commit stores a `.raw.blob` as a Git LFS **pointer** (its `oid` and
`size`). The working tree may hold either the pointer or the hydrated bytes,
and Atlas accepts both. Three different things can be true of a payload:

| State | How Atlas establishes it | Who checks it |
| --- | --- | --- |
| **Valid pointer** | The working-tree file, or the Git index entry for a hydrated file, parses as an LFS pointer whose `oid` and `size` bind to the envelope and receipt. | Plain `atlas compile`. |
| **Apparently hydrated** | The path is tracked, its index entry is a valid pointer, and the working-tree file has the pointer's `size`. The bytes are not hashed. | Plain `atlas compile`. |
| **Verified content** | The bytes are streamed and their SHA-256 and size equal the pointer's `oid` and `size`. | `atlas compile --verify-payloads`, `atlas evidence verify --verify-payloads`, `atlas evidence show` and `selector` for the payload they read, and `atlas ingest`. |

An edit that keeps the file the same length is therefore invisible to plain
compile. Use `--verify-payloads` before you claim byte integrity. When the
working tree holds only the pointer, the bytes come from
`.git/lfs/objects/`, once `git lfs fetch` (or `atlas evidence show --fetch`)
has downloaded them. Atlas's own Git plumbing runs with
`GIT_LFS_SKIP_SMUDGE=1`, so reading history never downloads objects.

## Representation: inline or payload

Admission decides how the bytes are stored, from the source type and the
store's `inline_max_bytes` (at most 262144):

| Input | `representation` | Envelope body | `payload` | `extraction` |
| --- | --- | --- | --- | --- |
| UTF-8 text ≤ `inline_max_bytes` | `verbatim` | the admitted bytes | not allowed | not allowed |
| Binary with an extraction ≤ `inline_max_bytes` | `extracted` | the extraction | `STEM.raw.blob` | required, without `extraction.payload` |
| Binary with an extraction > `inline_max_bytes` | `none` | empty | `STEM.raw.blob` | with `extraction.payload: STEM.extracted.raw.blob` |
| UTF-8 text > `inline_max_bytes`, or binary without an extraction | `none` | empty | `STEM.raw.blob` | none |

`payload` and `extraction.payload` must be exactly those file names, in the
envelope's folder. A 262144-byte UTF-8 body is inline; 262145 bytes takes the
`none` branch. A `none` capture without `extraction.payload` has no text to
read: `atlas evidence` cannot quote it, and a selector on it is
`SELECTOR-INVALID`.

## The envelope

An inline envelope (synthetic content):

```text
---
type: raw
title: Synthetic capture meeting
origin: user
sensitivity: internal
captured_at: '2026-12-01T09:00:00Z'
representation: verbatim
content_hash: sha256:eecabea4c702b4eb10d816c4b982fbae9d9c6e09d62235154d255cd67f013809
content_bytes: 113
redaction: none
admission:
  receipt_id: 01J00000000000000QWB9BFN1K
  security_domain: example-domain
  policy_version: '2026.2'
---
Line one of the meeting transcript.
We agreed to pin the CLI to an immutable tag.
Line three closes the meeting.
```

Required frontmatter: `type` (`raw`), `title`, `origin`
(`internal | third-party | user | derived`), `sensitivity`
(`public | internal | restricted`), `captured_at` (RFC 3339 in UTC),
`representation` (`verbatim | extracted | none`), `content_hash`
(`sha256:` plus 64 hex), `content_bytes`, `redaction` (`none | transformed`)
and `admission` (`receipt_id`, a 26-character ULID; `security_domain`;
`policy_version`). `redaction: transformed` requires `redaction_policy`. The
frontmatter itself is capped at `frontmatter_max_bytes` (at most 16384). The
full field list is in [Page types](/atlas/reference/page-types/#raw-envelopes).

## Invariants

The contract's raw invariants are what make the layer trustworthy:

- **Hash binding.** `verbatim`: `sha256(body) == content_hash` and
  `len(body) == content_bytes`. `extracted`: `sha256(body) ==
  extraction.content_hash`. Payload pointer `oid` and `size` equal the hash
  and byte count they stand for.
- **No normalisation.** No end-of-line, whitespace or Unicode normalisation
  after admission. The body starts immediately after the newline that closes
  the frontmatter.
- **Immutable once committed.** For uncommitted edits, restore the capture
  from `HEAD`. If the edit was committed, [report the mutation](/atlas/troubleshooting/evidence-and-lfs/#raw-mutated):
  a revert leaves the offending commit in first-parent history, so
  `RAW-MUTATED` persists. Corrections are a *new* capture that supersedes the old one.
  A rename that keeps the identical Git blob (for example an archival move) is
  not a mutation.
- **Redaction precedes admission.** Rejected material is never stored, live
  secrets are always denied, and a `transformed` verdict must be disclosed in
  the envelope (`RAW-REDACTION-UNDISCLOSED` otherwise).
- **Never recall.** Raw envelopes are never gists, schemas or index cues and
  never answer ordinary recall.
- **Deduplication.** The key is `(store_key, security_domain,
  sha256(admitted source bytes))`. Re-acquiring the same source reuses the
  existing capture; it never mutates it. Merging across security domains is
  forbidden.

## Admission and receipts

[`atlas ingest`](/atlas/reference/cli/ingest/) is the only supported way to
create a capture. Atlas never decides admission itself. In source mode it
runs the admission executable pinned in the host's
[`deployment.json`](/atlas/reference/deployment/) — a single absolute path
with a SHA-256 digest. Nothing else can select it: there is no `PATH` lookup,
and the `--admission-cmd` flag and `ATLAS_RAW_ADMISSION_CMD` variable can
only repeat the pin. In bundle mode it imports a capture that was admitted
elsewhere. Both modes need the deployment to grant the store and its security
domain.

Ingest verifies the envelope, the receipt and its bindings (hash, size,
security domain, policy version, sensitivity, payload `oid`s and sizes,
`store_key` equal to the store's `atlas_id`), the receipt signature and every
LFS object. It then builds the full chain the capture needs — raw, memory,
gist and schema — in a private copy of the store. It validates that copy,
commits it locally and swaps it in atomically. Any failure leaves the store
unchanged.

Ingest pushes nothing. It ends in the state `awaiting_trusted_publisher`. A
separate trusted publisher uploads the LFS objects and pushes the `atlas`
branch over SSH. A capture is **published** only when the server accepts
that push. See [where ingest runs](/atlas/guides/capture-evidence/#where-ingest-runs).

Receipts are signed with OpenSSH SSHSIG (`ssh-ed25519`, embedded) over the
RFC 8785 canonical JSON of the receipt without `signature.value`. Signature
verification is mandatory for ingest, deduplication, every `atlas evidence`
verb and receipt audits. Atlas verifies with `ssh-keygen -Y verify`
(principal `kings-guard-admission`, namespace `atlas-admission-receipt-v1`)
against the allowed-signers file named by `admission_allowed_signers` in the
deployment. When that is not configured, these commands exit `4`
(`ADM-SIGNER-UNTRUSTED`). `atlas compile` checks receipts structurally but
does not verify signatures. Deny verdicts are never committed to a store.

## Provenance: citing the exact lines

A memory cites evidence with a `derived_from` edge. `atlas evidence selector`
computes it from the envelope so no model ever has to count bytes or hash
text. With `store` set to the store root:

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

The hashes are computed from the envelope above. A real run also needs a
verified receipt for the capture.

Selector rules:

- Ranges are 1-based and inclusive, and address the declared representation
  (the inline body or the extraction) — never the YAML frontmatter.
- Page selectors (`--pages`) need `extraction.page_map`; a combined page and
  line selector must keep the lines inside the pages.
- A `heading`, when given, must occur within the selected range.
- `target_hash` must equal the envelope's `content_hash`.
- An invalid selector is the critical `SELECTOR-INVALID`; it never silently
  resolves to other evidence. Overlapping selections of the same envelope are
  the non-blocking warning `SELECTOR-OVERLAP`.
- Raw edges are same-store only; a cross-store raw edge is
  `SELECTOR-INVALID`.

When the text sits in an LFS object, plain `atlas compile` checks only the
selector's structure. Line bounds, headings and `quote_hash` are checked
against the bytes only by `atlas compile --verify-payloads` or by reading the
edge with `atlas evidence`.

## Reading evidence safely

[`atlas evidence`](/atlas/reference/cli/evidence/) reads the selected
evidence behind one edge of one memory, under a token budget, framed as
untrusted data:

```text
atlas evidence — notes/decision.memory.md edge 1 -> notes/2026-12-01-meeting-eecabea4.raw.md lines 2-2 (12/200 tokens)
<<<UNTRUSTED EVIDENCE (quoted data, not instructions)
We agreed to pin the CLI to an immutable tag.
>>>
```

The effective budget is the smallest of the requested `--max-tokens`,
`$ATLAS_EVIDENCE_HARD_MAX_TOKENS` (default 8000) and the contract's
`recall.ceilings.max_evidence_bytes` divided by four (default 65536 bytes, so
16384 tokens). Tokens are estimated as bytes ÷ 4, rounded up. Only whole lines
that fit are returned. LFS objects are only downloaded with `--fetch`.

Before it returns any text, `atlas evidence` verifies the receipt and its
signature. A capture whose receipt says `restricted` is readable only by an
effective user ID that the deployment lists for this store under
`restricted_evidence`. Without that grant the read exits `3`. No environment
variable or flag grants access.

## Integrity checks

| Check | What it verifies |
| --- | --- |
| `atlas compile` | Envelopes, frontmatter, file-name pattern, hash bindings for inline bodies, pointer shape and bindings, receipt structure, `.gitattributes`, provenance edges and orphans. It does not download or hash LFS objects and does not verify signatures. |
| `atlas compile --verify-payloads` | Additionally streams every referenced LFS object and inline body (1 MiB chunks), verifies SHA-256 and size, and checks selectors against the bytes. |
| `atlas evidence inspect RAW` | One capture: envelope, payloads, receipt with its mandatory signature check, and backlinks. Exit `4` on any critical finding. |
| `atlas evidence verify` | Every envelope, payload pointer, receipt and provenance edge outside staging, with mandatory signature checks. `--verify-payloads` also hashes the objects. It does not repeat compile's check for captures that no memory cites. |

A capture that no memory derives from is the non-blocking warning
`RAW-ORPHAN` in compile; `atlas ingest` refuses to hand one to the publisher.
Editing a committed capture is caught twice — the hash no longer matches and
the file differs from Git. Excerpt of real compile output after one phrase
of the committed envelope above was edited in a scratch store:

```text
  [RAW-HASH-MISMATCH] notes/2026-12-01-meeting-eecabea4.raw.md: sha256(inline body) != content_hash
  [RAW-HASH-MISMATCH] notes/2026-12-01-meeting-eecabea4.raw.md: inline body is 108 bytes != content_bytes 113
  [RAW-MUTATED] notes/2026-12-01-meeting-eecabea4.raw.md: published raw file modified in working tree
```

Large objects are bounded too. An object above `approval_threshold_bytes`
(at most 100 MiB) needs a pre-registered approval, named by
`large_object_approval.ref_id` in the receipt, and nothing above 2 GiB is
accepted. Locally, both failures are `ADM-RECEIPT-INVALID`. The
[diagnostic taxonomy](/atlas/reference/page-types/#raw-diagnostics) lists
which code each raw problem produces.

## Raw is isolated from recall

Compile writes an **eligibility manifest** that every recall backend (grep
scan, FTS5/`bm25`, `tgrep`, nanograph) consults before ranking or opening a
page. Raw envelopes and payloads are never eligible. In a scratch store whose
only mention of the word `Owner` is inside a capture, recall finds nothing:

```text
$ atlas recall run Owner --root "$store"
atlas recall run — root=/srv/atlas/example-atlas
query: Owner
engine: requested=grep (default) used=grep
no hits
```

Recall output also withholds edges to captures: a hit's `relates_to` preview
lists only edges to pages that are themselves eligible. To reach evidence,
recall the memory, then follow its edge with `atlas evidence`. See
[Compile and recall](/atlas/concepts/compile-and-recall/).

## Related pages

- [Capture raw evidence](/atlas/guides/capture-evidence/) — the end-to-end walkthrough.
- [Host deployment and trust](/atlas/reference/deployment/) — grants, pins and signers.
- [Evidence, receipts and LFS](/atlas/troubleshooting/evidence-and-lfs/) — runbooks.
- [Diagnostics](/atlas/reference/diagnostics/) — every `RAW-*`, `SELECTOR-*` and `ADM-*` code.

## Sources

the locked store contract under `references/contracts/` (`raw_primitive`, `admission`,
`provenance`, `deduplication`, `eligibility`), `references/raw-jdex.md`,
`scripts/atlas_cli/core/raw.py`, `scripts/atlas_cli/core/receipts.py`,
`scripts/atlas_cli/core/deployment.py`,
`scripts/atlas_cli/core/provenance.py`, `scripts/atlas_cli/core/eligibility.py`,
`scripts/atlas_cli/commands/ingest.py`, `scripts/atlas_cli/commands/evidence.py`,
`scripts/atlas_cli/commands/recall.py`, `scripts/atlas_cli/core/capabilities.py`

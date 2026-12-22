---
title: Diagnostics
description: Every finding, refusal and status code Atlas emits, with its severity, the command that emits it, what it means and the usual fix.
---

This page lists every diagnostic code the Atlas CLI can emit. The codes are grouped by family, one table per group. Each table gives the code, its severity, the command that emits it, what it means and the usual fix. Severities were checked against the source, not the docs: a code's severity is whatever the emitting function hard-codes, unless the table says it is configurable.

Most codes come from `atlas compile` (and its alias `atlas validate`). The rest are refusal codes from mutating commands (`atlas mv`, `atlas ingest`, `atlas jdex`), status values in mesh views, and notices in recall, index and graph JSON.

## Finding shape and exit status

Compile prints findings in three buckets: `critical`, `warnings` and `info`. Two shapes exist side by side:

- **Core findings** use lower-case snake-case ids. The shape is `{"id", "path", "msg"}`, sometimes with `severity` or extra keys.
- **Coded findings** (such as the `RAW-*`, `SELECTOR-*`, `REDIRECT-*` and `JDEX-*` families) use upper-case kebab-case codes. The shape is `{"id", "code", "severity", "blocking", "path", "msg", "store_key"}`. `id` repeats `code` so older consumers keep working. `blocking` defaults to `true` for `critical` and `false` otherwise. `JDEX-RULE` findings also carry `jd_code`.

The exit status follows from the buckets:

| Result | Exit | Text verdict |
|---|---|---|
| Any `critical` finding | 2 | `FAIL — critical issues present` |
| Any `warning` whose id is not non-blocking | 1 | `ok — warnings only` |
| Only non-blocking warnings (plus any info) | 0 | `ok — non-blocking external dependency warnings only` |
| Only `info` findings | 0 | `ok — informational findings only` |
| Nothing | 0 | `ok — no issues` |

These warning ids are **non-blocking**. They are reported but never change the exit code (`NON_BLOCKING_WARNING_IDS` in `validate.py`, plus `NON_BLOCKING_CODES` in `core/capabilities.py`):

- `atlas_uri_unmounted`
- `preferred_engine_invalid`
- `preferred_index_failed`
- `atlas_indexes_ignore_failed`
- `atlas_index_ignore_failed`
- `JDEX-MIGRATION-PENDING`
- `JDEX-POLICY-UNKNOWN` (when emitted as a warning)
- `RAW-ORPHAN`
- `SELECTOR-OVERLAP`
- `REDIRECT-CHAIN`
- `JDEX-RULE` (when emitted as a warning, for example `JD013`)

Every other warning is **blocking**, which means it makes compile exit 1.

:::tip[CI gates]
In CI, treat exit 1 as a failure only if your policy wants warnings to block. Exit 0 already allows the non-blocking dependency warnings above. The [CI compile gate guide](/atlas/guides/ci-compile-gate/) shows both patterns.
:::

### Inline ignores

A page can suppress a finding about itself with an HTML comment. The id is case-insensitive:

```markdown
<!-- atlas-ignore: not_just_links -->
```

| Finding ids | When the comment is honoured |
|---|---|
| `frontmatter`, `okf_compliance`, `not_just_links`, `internal_links`, `relates_to`, `page_contract` | Always. The comment goes in the page the finding is about. `<!-- atlas-ignore: frontmatter -->` also silences `okf_compliance`. |
| `schema_cue_claim`, `legacy_document`, `missing_gist`, `gist_parent`, `frame_members` | Only while `compile.allow_inline_ignores` is `true`, which is the default. Folder-scoped findings, such as `frame_members` on a folder, cannot be ignored because there is no page to hold the comment. |

No other code, including every upper-case code, can be ignored inline.

## Contract and stamp findings

These come from loading `CONTRACT.json` or `SCHEMA.json`. All are critical. A broken contract usually stops page checks, because compile cannot know the page rules.

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `schema_present` | critical | compile | No contract file (`missing SCHEMA.json or CONTRACT.json`), both files present (`a store must have exactly one contract file`), or a contract file that is a symlink. Invalid JSON is reported here as well. | Keep exactly one regular file. New stores use `CONTRACT.json`; see [atlas init](/atlas/reference/cli/init/). |
| `stamp_shape` | critical | compile | `atlas_release` does not match the contract filename and `memory.layers`. For example: `SCHEMA.json` with a current stamp, an unknown stamp, `CONTRACT.json` without layers `[schema, gist, memory]`, or `a capabilities block requires atlas_release '0.14.0' (found …); restamp required`. | For a legacy shape, run `atlas memory-migrate --operation apply`. With an older accepted `0.13.0-beta.*` stamp on `CONTRACT.json`, add `--batch restamp`, which writes `0.13.0`. For a capabilities block, set `atlas_release` to `0.14.0` (`atlas jdex migrate --apply` does this for you). See the [stamp table](/atlas/reference/contract/#atlas_release-stamps). |
| `schema_shape` | critical | compile | Structural errors. A required root field is missing (`SCHEMA missing required field: …`), `atlas_id` is empty, `templates`, `templates.by_type`, `structure` or `compile` is not an object, or the `compile.simplicity_budget` is exceeded. Page checks are skipped. | Fix the named key. |
| `schema_contract` | critical | compile | The contract lacks a field that `references/SCHEMA.contract.json` lists in `required_root_fields` (`SCHEMA missing contract field: …`). | Add the field. |
| `schema_v2` | critical | compile | A SCHEMA 2.0 document fails `store-v2.schema.json`, or a `capabilities` block fails `capabilities-v1.schema.json`. Messages for the second case start with `capabilities`. | Correct the value, or remove unknown keys (2.0 forbids unevaluated properties). |
| `memory_rung` | critical | compile | `memory` is not an object, `memory.rung` is not a string, or `rung` is not `info`, `warn` or `error`. The ladder is then treated as `info`. | Use `atlas schema memory-rung info\|warn\|error`. |
| `memory_contract` | critical | compile (stores other than 2.0) | `memory` has an unexpected key. Or `memory.layers` is not exactly `[schema, gist, memory]` (on `CONTRACT.json`) or `[frame, gist, page]` (on `SCHEMA.json`; this check is skipped for the 0.13.0-beta.2 shape). Or `memory.legacy_types` is not exactly `["document"]`. | Restore the fixed values. |
| `structure_mode` | critical | compile | `compile.structure` is not an object, or `mode` is not `off`, `warn` or `error`. | Set `"structure": {"mode": "off"}` or another valid value. |

## Page and folder findings

These run for every concept page: every `*.md` outside the skipped folders (staging, `templates/`, `schema.d/`, `mesh/`, `.atlas/`, `.atlas-index/` and `.git/`). `index.md` and `log.md` are excluded.

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `focus_path` | critical | compile `--path` | The `--path` value escapes the store or does not exist. Page checks are skipped. | Pass a store-relative path that exists. |
| `no_answerable_in_staging` | critical | compile | A file is in the staging folder (`structure.staging_dir`, default `staging`). The message is `staging is not empty — compile-in-place required before green`. | Compile the staged notes into memory pages, then empty `staging/`. |
| `frontmatter` | critical | compile | The frontmatter does not parse, or is missing. | Add a valid YAML block. |
| `okf_compliance` | critical | compile | The frontmatter has no `type` (`missing type`). | Add `type:`. See [page types](/atlas/reference/page-types/). |
| `not_just_links` | critical | compile | The body has fewer than `compile.min_body_chars` (default 40) characters of non-link prose. | Write a sentence or two of real content. |
| `internal_links` | critical | compile | A Markdown or reference-style link does not resolve. Targets starting `http://`, `https://`, `mailto:`, `atlas://` or `#` are skipped. Other targets resolve against the page folder first, then the store root. | Fix the target, or use an `atlas://` URI for another store. |
| `relates_to` | critical | compile | `relates_to` is not a list, an entry has no `path`, or the path (store-root-relative) does not exist. | Fix the path. Use `atlas mv` for moves so that links are rewritten. |
| `index_md_present` | warning (blocking) | compile | The root `index.md` is missing, or a folder has concept pages but no `index.md` (when `structure.require_index_in_folders` is true, the default). | Add the index. |
| `page_contract` | warning (blocking) | compile | A required frontmatter key for the page's type is missing. Or `work_id` is set without a `relates_to` of kind `implements`. Or a `protostar` has no `derived_from` edge. Or `kva: forming` is used on a type listed in `forming_from_types`. | Add the missing field or edge. See the [page contract](/atlas/reference/contract/#page_contract). |
| `schema_type_contract` | warning (blocking) | compile | A `types.recommended` entry has no `templates.by_type.<type>.frontmatter.required` and is not listed in `types.unconstrained`. | Add a `by_type` block, or list the type as unconstrained. |
| `schema_missing_from_index` | critical | compile (current shape) | A `type: schema` page is not cued by its folder's `index.md` (`type=schema page … is not cued by …/index.md`). | Link the schema page from the folder index. |
| `schema_folder` | critical | compile (current shape) | A gist is not listed by any same-folder `type: schema` page through a `relates_to` entry of kind `related`. | Add the gist to its folder's schema page; see [memory layers](/atlas/concepts/memory-layers/). |
| `stale_upper_page` | critical | compile (current shape) | A gist's `description` no longer occurs in the body or description of any `derived_from` parent of type `memory` (`gist description is not present in its memory parent …`). | Refresh the gist after editing the memory page. |
| `schema_cue_claim` | critical when `compile.structure.mode` is `error`; warning (blocking) when `warn`; not run when `off`, which is the default | compile | A schema cue line in `index.md` copies memory-page prose (`schema cue on line N copies memory-page prose`). | Keep the cue short. Link to the schema page instead of restating claims. |
| `recall_index` | critical | compile (recall profile enabled, no other critical finding, not focused) | `failed to publish recall generation: …`. | Check the index location and permissions; see [atlas index](/atlas/reference/cli/engine-index/). |

## Memory-layer ladder

These findings help a store move to the schema → gist → memory model. Their severity is **configurable** through `memory.rung`: `info` (the default when absent) reports them as info, `warn` as warning (blocking), and `error` as critical. Set it with `atlas schema memory-rung`.

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `legacy_document` | from `memory.rung` | compile | `type document is a legacy durable object; consider migrating toward memory/gist via path memory-migrate. The file is not rewritten automatically.` | Run `atlas memory-migrate`; see [memory-migrate](/atlas/reference/cli/memory-migrate/). |
| `missing_gist` | from `memory.rung` | compile | A page of type `experience`, `decision`, `lesson`, `recipe`, `document`, `memory` or `page` has no gist deriving from it: `no gist is derived_from this memory page.` | Add a `type: gist` page in the same folder, with a `relates_to` entry of kind `derived_from` pointing at it. |
| `gist_parent` | from `memory.rung` | compile | A gist's `derived_from` parents are not all in one folder, a parent is a gist, or a parent is not one of `experience`, `decision`, `lesson`, `recipe`, `document`, `memory`, `page` or `protostar`. | Point the gist at same-folder memory parents. |
| `frame_members` | from `memory.rung` | compile (legacy `SCHEMA.json` shapes only) | A folder with gists does not have exactly one frame, or a frame does not list each gist in its folder exactly once. | Fix the frame's `relates_to`, or migrate to `CONTRACT.json`. |

## schema.d overlay findings

`schema.d/<contribution-id>.json` overlays are merged into the effective contract before validation. All overlay findings are critical.

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `overlay_json` | critical | compile | The overlay file is unreadable or not a JSON object. | Fix the JSON, or run `atlas schema uninstall`. |
| `overlay_id` | critical | compile | The filename is not a valid contribution id, or `contribution_id` does not match the filename. | Rename the file, or fix the field. |
| `overlay_claimed` | critical | compile | `claimed_folders` is not a list. | Use a list of folder prefixes. |
| `overlay_key_clash` | critical | compile | Two overlays claim the same extra key, type, binding, preset or `types` sub-key. | Uninstall one contribution. |
| `overlay_extension` | critical | compile | The extension metadata slot (the contribution id with `-` replaced by `_`) is not an object. | Make it an object. |
| `overlay_core_clash` | critical | compile | The overlay sets a core key: `schema_version`, `atlas_id`, `title`, `description`, `structure`, `compile`, `query`, `mesh`, `sources_profile`, `recall` or `memory`. | Remove the key from the overlay. |
| `overlay_templates` | critical | compile | `templates`, `templates.by_type` or a type block is not an object. | Fix the shape. |
| `overlay_type_name` | critical | compile | An added type name is invalid. | Rename the type. |
| `overlay_core_type` | critical | compile | The overlay redefines a core type, such as `experience` or `gist`. | Add a new, namespaced type instead. |
| `overlay_bindings` | critical | compile | `bindings` or `presets` (or a host entry in them) is not an object. | Fix the shape. |
| `overlay_namespace` | critical | compile | A binding or preset name is outside the contribution namespace `<contribution-id>:`. | Prefix the name. |
| `overlay_receipt` | critical | compile | `schema.d/<id>.receipt.json` is missing or unreadable, or `written` is not a list. | Reinstall with `atlas schema install`. |
| `overlay_undeclared_root` | critical | compile | The receipt lists a written path outside `schema.d/` and the overlay's `claimed_folders`, or a path that escapes the store. | Reinstall, or add the folder to `claimed_folders`. |

## Mesh fragment and cross-store link findings

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `mesh_fragment` | critical | compile | A store-side mesh fragment (`mesh.fragment.json`, `mesh.partial.json`, `mesh-fragment.json`, `*.mesh.fragment.json`, or a JSON file under `mesh/fragments/` or `mesh/partial/`) is unreadable or malformed. Compile merges valid fragments into the store-root `mesh.json`. | Fix the JSON. |
| `mesh_schema` | critical | compile | A fragment entry is missing `id`, `root` or `access`, or `access` is not `read` or `read/write`. | Add the field. |
| `mesh_conflict` | critical | compile | Two fragments declare the same id with different values. | Keep one definition. |
| `atlas_uri_unmounted` | warning (non-blocking) | compile | A page links to `atlas://<id>/…` and `<id>` is not a row in the project's `atlas-mesh.json`. | Run [atlas mount](/atlas/reference/cli/mount/), or ignore this if the link targets a store you do not mount. |

## Index, engine and eligibility notices

Compile also refreshes the preferred recall index and git ignore entries. These steps never fail the build.

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `preferred_engine_invalid` | warning (non-blocking) | compile, `atlas index build` | An engine preference (`ATLAS_RECALL_ENGINE`, a mesh row `recall.engine`, or the top-level `recall.engine`) is not `grep`, `bm25` or `nanograph`. | Fix the value where the message says it was set. |
| `preferred_index_failed` | warning (non-blocking) | compile | Refreshing the index for the preferred engine failed. | Run `atlas index build` and read the error. |
| `preferred_index_refreshed` | info | compile | The preferred engine's index was rebuilt. The notice includes the generation. | None. |
| `preferred_index_fresh` | info | compile | The preferred engine's index was already fresh. | None. |
| `atlas_indexes_ignored` | info | compile, index build | Compile added `/.atlas/indexes/` (or `/<rel>/.atlas/indexes/`) to `.git/info/exclude`. | None. |
| `atlas_index_ignored` | info | compile | Compile added the legacy `.atlas-index/` entry to the store repository's `info/exclude`. | None. |
| `atlas_indexes_ignore_failed` | warning (non-blocking) | compile, index build | The `info/exclude` entry could not be written or checked. | Add `/.atlas/indexes/` to the ignore rules yourself. |
| `atlas_index_ignore_failed` | warning (non-blocking) | compile | The legacy `.atlas-index/` entry could not be written. | Add it yourself, or remove the legacy folder. |
| `eligibility_manifest` | info | compile | The eligibility manifest under `.atlas/indexes/eligibility/` could not be written (`eligibility manifest not written: …`). Recall recomputes eligibility, so this is never fatal. | Check permissions on `.atlas/indexes/`. |

## RAW-* evidence findings

These codes run when the store has raw files or `capabilities.raw.enabled` is `true`. `RAW-MUTATED` also runs when every raw file has been deleted, because published history still binds. `atlas evidence verify` and `atlas evidence inspect` report the same codes. See [raw evidence](/atlas/concepts/raw-evidence/).

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `RAW-HASH-MISMATCH` | critical | compile, evidence verify/inspect, ingest | One of: the filename is not `YYYY-MM-DD-<slug>-<hash8>.raw.md`; `hash8` does not match `content_hash`; the inline body's sha256 or size does not match; an LFS pointer oid or size does not match; the LFS object is corrupt; or `representation: none` with a non-empty body. | Never edit a capture by hand. Re-ingest it as a new capture. |
| `RAW-OVERSIZE` | critical | compile, ingest | The inline body exceeds `inline_max_bytes`. Or an object is over the 2 GiB absolute cap. Or an object over `approval_threshold_bytes` has no `large_object_approval.ref_id` in its receipt. | Store the body as an LFS payload, or obtain approval. |
| `RAW-FRONTMATTER-OVERSIZE` | critical | compile, ingest | The envelope frontmatter exceeds `frontmatter_max_bytes`. | Shorten the description or tags. |
| `RAW-MUTATED` | critical | compile, ingest | A published envelope or payload was modified, deleted or renamed in Git history or the working tree. Only an identical-content move (`-M100%`) is allowed. | Revert the change. Corrections are new captures that set `supersedes`. |
| `RAW-PAYLOAD-MISSING` | critical | compile, evidence verify | `payload` or `extraction.payload` does not name a `.raw.blob` in the envelope folder, or the file is absent. Or the working-tree file is neither a Git LFS pointer nor a byte-exact hydration of the pointer tracked in the Git index (an untracked or modified blob). With `--verify-payloads`, also when the object is neither in `.git/lfs/objects/` nor hydrated in the working tree. | Restore the tracked file, commit the pointer, and push the LFS object. |
| `RAW-ATTRIBUTES` | critical | compile, ingest | `git check-attr` does not give the required attributes for `*.raw.md` / `*.raw.blob`. For ingest, also when the store is not a git repository root. | Add the two raw lines to `.gitattributes`; see [files and layout](/atlas/reference/files-and-layout/#gitattributes). |
| `RAW-RECEIPT-MISSING` | critical | compile, evidence verify, ingest | No receipt `.atlas/receipts/<year>/<ULID>.receipt.json`. Or the receipt fails the admission-receipt v1 schema, does not match the envelope, names a different artefact path, or has a verdict that is not committable. In `evidence verify`, a failed signature check is reported here with an `ADM-…` message. | Restore the receipt from the admission bundle. |
| `RAW-CAPABILITY-DISABLED` | critical | compile, ingest | Raw files exist while `capabilities.raw.enabled` is `false` or absent. | Enable `capabilities.raw` (with `security_domain` and `activated_at`), then restamp. |
| `RAW-SOURCE-CREDENTIAL` | critical | compile, ingest | `source.uri` contains userinfo, a token-like query parameter or a signed URL. | Strip the credential before ingest. |
| `RAW-REDACTION-UNDISCLOSED` | critical | compile | The receipt verdict is `transformed`, but the envelope says `redaction: none`. | Ingest again, so that the envelope records `redaction: transformed`. |
| `RAW-ORPHAN` | warning (non-blocking) | compile, evidence verify | No memory page has a `derived_from` edge to the capture. Or a `.raw.blob` is not referenced by any envelope in its folder. | Write a memory page that cites the capture, or accept the warning. |
| `RAW-STAGED` | info | none | Listed in the contract's diagnostics table; the CLI has no code path that emits it. | Not applicable. |

## SELECTOR-* provenance findings

These check every `relates_to` entry of kind `derived_from` that targets a `*.raw.md` envelope.

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `SELECTOR-INVALID` | critical | compile, evidence verify | One of: a cross-store raw edge; the target envelope is missing or invalid; `target_hash` is missing or differs from `content_hash`; the representation is wrong or missing while a range is given; a range is inverted, out of bounds or half-given; a page range has no `extraction.page_map`; `heading` is not inside the range; or `quote_hash` does not match the selected lines. | Recompute the selector with `atlas evidence selector`. |
| `SELECTOR-OVERLAP` | warning (non-blocking) | compile, evidence verify | Two edges on one page select overlapping lines of the same capture. | Merge the edges if they make the same claim. |

## REDIRECT-* and LINK-INTO-INBOX

`.atlas/redirects.yaml` is validated on every compile. `atlas mv` refuses with the same codes (exit 3, or exit 4 for a malformed write).

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `REDIRECT-MALFORMED` | critical | compile, mv | The file does not parse or has the wrong `version`. Or an entry is missing `from`, `to`, `moved_at` or `reason`, has a bad date or reason, lacks a ULID `migration_id` for `jdex-migration` / `migration-rollback`, or repeats an active `from`. Or the file crosses a symlink. | Restore the file from Git. It is append-only. |
| `REDIRECT-CYCLE` | critical | compile | The redirects form a cycle, or a chain longer than 8 hops. | Remove the looping entry. |
| `REDIRECT-DANGLING` | critical | compile | A redirect ends at a path that does not exist. | Restore the target, or add a redirect onward. |
| `REDIRECT-ESCAPE` | critical | compile, mv | A redirect path, or an `mv` source or destination, escapes the store or crosses a symlink. | Use store-relative paths. |
| `REDIRECT-ADDRESS-REUSE` | critical | compile, mv | `historical address … is reused by a live artifact`: a live file sits at the `from` address of an active (unrestored) redirect. | Move it elsewhere, or use `atlas mv --restore`. |
| `REDIRECT-CHAIN` | warning (non-blocking) | compile | A redirect needs more than one hop (`… needs N hops (flatten on next move)`). | Nothing. The next `atlas mv` flattens it. |
| `LINK-INTO-INBOX` | critical | compile, mv | An `atlas://` reference from another store (or to another store) targets a `.01 Inbox` path. Or an active redirect publishes an inbox address. Or `mv` would move a page with inbound cross-store references into an inbox. Always checked. A referring page that is `sensitivity: restricted` in another store is counted but never named (`a withheld restricted page in another mesh store`). | Give the item a permanent JDex ID first. |

## JDEX-* policy findings

Compile emits at most one policy finding per store. They are evaluated in the order REGRESSION → REQUIRED → POLICY-UNKNOWN → PENDING. See [fleet policy](/atlas/concepts/fleet-policy/) and [policy unknown](/atlas/troubleshooting/policy-unknown/).

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `JDEX-REGRESSION` | critical | compile, jdex compliance | JDex is off, but migration evidence exists: a migration receipt under `.atlas/jdex-migration/` that was not rolled back, `capabilities.jdex.migrated_at`, or a policy `compliance_state` of `migrated` or later. | Re-enable `capabilities.jdex`, or roll back with `atlas jdex migrate --rollback`. |
| `JDEX-REQUIRED` | critical | compile, jdex compliance | A managed store lacks JDex after `enforcement_at`, or a new store falls under the policy's new-store rule. | Migrate with `atlas jdex migrate`; see [JDex migration](/atlas/guides/jdex-migration/). |
| `JDEX-POLICY-UNKNOWN` | warning (non-blocking); critical with `--fleet-compliance` (always on with `jdex compliance --fleet`). `atlas jdex compliance` exits 2 for it either way. | compile, jdex compliance | Managed status cannot be established. The policy is unreadable, its digest does not match, the cache is older than 14 days, the store is missing from a complete namespace, or entries contradict each other. | Refresh the policy source or binding; see [policy unknown](/atlas/troubleshooting/policy-unknown/). |
| `JDEX-MIGRATION-PENDING` | warning (non-blocking) | compile, jdex compliance | A managed store has not migrated yet, and enforcement is still in the future. | Plan the migration before the enforcement date. |
| `JDEX-LINK-UNRESOLVED` | critical | compile `--migration-check`, mv, jdex migrate | After the planned moves, an inbound or outbound `atlas://` reference cannot be resolved or verified. In a migrate plan it is a blocker: a source with inbound references may not go to `.01 Inbox`. | Assign a permanent ID, or mount the other store so the reference can be checked. |

## JDEX-RULE and JD checker codes

`JDEX-RULE` runs only when `capabilities.jdex.enabled` is `true`. Atlas runs the JDex checker skill and maps each result to `JDEX-RULE`, carrying the checker's code in `jd_code`. Error results are **critical**. Warning results are **non-blocking warnings**. A result without a code gets `JD000`. Codes `JD001`–`JD020` from the external checker pass through unchanged.

The checker is found through `ATLAS_JDEX_CHECKER`, then `<skill>/apm_modules/jdex/scripts/jdex.py`, then `<skill>/../jdex/scripts/jdex.py`, then a search under `apm_modules`. It has a 120-second timeout. When no checker is installed, Atlas applies these built-in fallback rules:

| jd_code | Severity | Meaning |
|---|---|---|
| `JD002` | critical | A category must be `00` or `01`–`99`. |
| `JD004` | critical | An ID does not belong to its category, is a zero slot, or is listed twice. |
| `JD006` | critical | A zero ID that is not allowed, or a `.06`–`.08` folder exists. |
| `JD008` | critical | A subfolder inside an ID must start with `YYYY`, `YYYY-MM` or `YYYY-MM-DD`, or a folder sits two or more levels below the ID folder. |
| `JD009A` | critical | A registered ID has no folder. |
| `JD009B` | critical | An ID folder has no JDex entry. |
| `JD009E` | critical | A zero folder is not declared in the JDex. |
| `JD012` | critical | A closed ID needs a valid closed date. |
| `JD013` | warning (non-blocking) | `inbox item older than N days`, where N is `capabilities.jdex.inbox_stale_days` (default 7). |
| `JD016` | critical | There is no category `00` with ID `00.00`. |
| `JD018` | critical | An ID status must be `open` or `closed`. Also used when the registry is unreadable or the checker fails. |

`atlas mv` and `atlas jdex archive` refuse with `JDEX-RULE` (exit 3) when the destination breaks placement. Examples are `.06-.08 are never used (R4)`, `zero … is not declared in the JDex (R4)` and `ID … is not registered in the JDex`.

## PLAN-* migration blockers

`atlas jdex migrate --dry-run` writes blockers into the plan. A plan with blockers exits 1, and `--apply` refuses it (exit 3).

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `PLAN-RESERVED-ADDRESS` | blocker | jdex migrate dry-run | The source is reserved, the destination ID is closed or in `.06`–`.09`, or the destination is in `.09`. | Map the source to an open, regular ID. |
| `PLAN-UNVERIFIED-DEPENDENCY` | blocker | jdex migrate dry-run | The source is untracked in Git, the category or ID is unknown, an ID is ambiguous across systems, or a page cannot be marked legacy. | Commit the source, or register the ID in the JDex. |
| `PLAN-COLLISION` | blocker | jdex migrate dry-run | The destination exists or is used twice, or two moves are nested. | Choose distinct destinations. |
| `JDEX-LINK-UNRESOLVED` | blocker | jdex migrate dry-run | See the policy table above. | Assign a permanent ID. |
| `PLAN-DIGEST` | refusal (exit 3) | jdex migrate `--apply` | The plan file's digest does not match its content. | Do not edit plans; run the dry-run again. |
| `PLAN-STALE` | refusal (exit 3) | jdex migrate `--apply` | `store_key` or Git `HEAD` changed since the dry-run. | Run the dry-run again. |

## ADM-* admission codes

Admission is the trusted step that approves a raw capture and signs its receipt. The CLI emits a few `ADM-*` codes itself. The others come from the external admission command or the server-side pre-receive verifier.

### Emitted by the CLI

| Code | Severity | Emitted by | Meaning | Usual fix |
|---|---|---|---|---|
| `ADM-UNSIGNED` | critical | evidence inspect/verify, ingest | The receipt has no embedded signature. | Use a signed admission bundle. |
| `ADM-RECEIPT-INVALID` | critical | evidence inspect/verify, ingest | A detached signature or `.sig` sidecar (v1 allows only embedded signatures). Or a namespace or algorithm mismatch (expected `atlas-admission-receipt-v1`, `ssh-ed25519`), non-ASCII armour, an unknown transformation class, an unsafe bundle path, or an existing duplicate that fails integrity. Ingest exits 4. | Re-admit the capture. |
| `ADM-RECEIPT-MISSING` | critical | ingest `--bundle` | The bundle does not hold exactly one envelope and one receipt. | Rebuild the bundle. |
| `ADM-SIGNER-UNTRUSTED` | critical | evidence inspect/verify, ingest | The signer is not in the allowed-signers file. | Add the admission key to the allowed-signers file. |
| `ADM-SIGNATURE-INVALID` | critical | evidence inspect/verify, ingest | `ssh-keygen -Y verify` failed. | Re-admit the capture. |
| `ADM-INTERNAL` | critical | evidence inspect/verify, ingest | The allowed-signers file or `ssh-keygen` is unavailable. Or no admission command is available, or it failed to run. Ingest exits 5. | Install the admission command or pass `--admission-cmd`. |

Signatures are checked only when `--allowed-signers` or `ATLAS_ADMISSION_ALLOWED_SIGNERS` is set. When the admission command denies a capture, ingest passes the denial's own `ADM-*` code through and exits 4.

### Server-side codes

The contract's admission table also defines these codes for the admission service and the server-side pre-receive verifier. The Atlas CLI does not emit them, but you may see them in a push rejection or in an ingest denial passed through:

`ADM-ATTRIBUTES`, `ADM-RAW-DISABLED`, `ADM-RAW-MUTATION`, `ADM-FRONTMATTER-OVERSIZE`, `ADM-INLINE-OVERSIZE`, `ADM-RECEIPT-MISMATCH`, `ADM-NOT-LFS-POINTER`, `ADM-LFS-OBJECT-MISSING`, `ADM-LFS-SIZE`, `ADM-RECEIPT-MISSING`, `ADM-RECEIPT-INVALID`, `ADM-UNSIGNED`, `ADM-SIGNATURE-INVALID`, `ADM-SIGNER-UNTRUSTED`, `ADM-POLICY-UNKNOWN`, `ADM-POLICY-EXPIRED`, `ADM-RECEIPT-STALE`, `ADM-RECEIPT-FUTURE`, `ADM-VERDICT`, `ADM-REDACTION-UNDISCLOSED`, `ADM-OVER-THRESHOLD-UNAPPROVED`, `ADM-LOCKED`, `ADM-BUDGET-EXCEEDED` and `ADM-INTERNAL`.

Most map onto a `RAW-*` compile code with the same meaning. For example, `ADM-RAW-MUTATION` corresponds to `RAW-MUTATED`, and `ADM-INLINE-OVERSIZE` to `RAW-OVERSIZE`. See [evidence and LFS](/atlas/troubleshooting/evidence-and-lfs/).

## Mesh member statuses and resolver reasons

The mesh module (`core/mesh_scope.py`) gives every `atlas-mesh.json` row one status. `atlas recall run --scope mesh` reports it in its `members` list. Statuses are decided in this order:

| Status | Reason | Meaning |
|---|---|---|
| `invalid` | `invalid_atlas_id` | The row id is not a filesystem-safe index path. Examples are an empty host (`/acme/repo`), a host with a port, or an IPv6 literal. `atlas-mesh.json` validation still accepts these ids. |
| `invalid` | `symlinked_root` | A component of the mount path is a symlink. This check runs before anything inside is read. |
| `invalid` | `overlapping_root` | The store root overlaps another row's root (compared lexically). |
| `excluded` | — | The row sets `mesh_member: false`. Nothing inside is listed or opened. |
| `invalid` | `outside_project` | The row's `path` or `subpath` is absolute, has a `..` segment, or resolves outside the project. |
| `invalid` | `symlinked_root` | The store's `SCHEMA.json` is a symlink. |
| `ok` | — | The mount is a directory holding a contract file. |
| `unmounted` | — | No contract file at the mount path. |
| `error` | — | Mesh recall only: searching this member raised an error. Recall reports `complete: false` and exits 1. |

The same module also builds an in-memory, structure-only view of nodes and edges across the mesh (`build_view`). On this branch it is library code only, used by the test suite: no CLI command prints it yet. Each `relates_to` target becomes an edge `{from, to, kind, cross, resolved, resolution, reason, suggest}`. `resolution` is `local`, `atlas_uri` or `mesh_path`. An unresolved edge carries one of these reasons:

| Reason | Meaning | Usual fix |
|---|---|---|
| `unmounted` | The target store is a mesh row, but is not mounted. | `atlas mount` it. |
| `excluded_member` | The target store has `mesh_member: false`. | Leave it, or set `mesh_member: true`. |
| `missing_page` | The store is mounted, but the page does not exist. | Fix the link, or check `.atlas/redirects.yaml`. |
| `withheld` | The target page has `sensitivity: restricted`, so mesh views withhold it. | Expected behaviour. |
| `outside_mesh` | The target is not in any mesh row, is invalid, or uses `..` to leave a store. | Mount the store, or fix the link. |
| `noncanonical_atlas_uri` | The link uses a short form such as `atlas://repo/page.md`. Short forms are never aliases. When exactly one row's repository name matches, `suggest` gives the canonical URI. | Write the full `atlas://<host>/<org>/<repo>/<path>` URI. |

The view also emits the warning notice `noncanonical_cross_store_link`. It fires when a page reaches another store through a mesh-relative path (`../…`), which breaks wherever the stores are mounted elsewhere. Its `suggest` field gives the `atlas://` URI to write instead. See [mesh and privacy](/atlas/concepts/mesh-and-privacy/).

## Other notices and error codes

These appear in the `warnings`, `info` or `code` fields of recall, index, graph and mount JSON. Notices do not change exit codes. Error codes come with the command's usage-error exit (2).

| Code | Level | Emitted by | Meaning |
|---|---|---|---|
| `legacy_index_location` | warning | recall, graph | Reading a deprecated index under `.atlas-index/`. Rebuild with `atlas index build` to move it to `.atlas/indexes/`. Legacy support will be removed in a future release. |
| `deprecated_command` | warning | `atlas recall index build` | Deprecated: use `atlas index build`. The alias will be removed in a future release. |
| `engine_unavailable_here` | warning | `atlas index set` | The chosen engine is unavailable on this machine, so recall falls back (nanograph → bm25 → grep). |
| `preferred_engine_ignored` | info | recall, `atlas index set` | A SCHEMA 2.0 recall profile is authoritative, so the preferred engine was not applied. |
| `env_overrides` | info | `atlas index set/unset` | `ATLAS_RECALL_ENGINE` overrides `atlas-mesh.json` in this environment. |
| `store_overrides_default` | info | `atlas index set/unset --default` | Stores whose rows set their own `recall.engine` keep it. |
| `atlas_mesh_lock_ignore_failed` | warning | mount, index set | The mesh lock or temp-file ignore entries could not be added to `info/exclude`. |
| `lock_lost` | error | index build | The builder lock was taken over mid-build. Nothing was published. |
| `unknown_store` | error | `atlas index` | The `--store` id matches no row in `atlas-mesh.json`. The response lists the known ids. |
| `store_required`, `not_a_store` | error | `atlas index` | No store could be determined from the arguments or the working directory. |
| `eligibility_unavailable` | error | recall | The eligibility manifest could not be established. Run `atlas compile`. |
| `index_location_error` | error | `atlas recall` subcommands | The index location cannot be resolved safely: an unsafe atlas id, an invalid `atlas-mesh.json`, or an index path that escapes its base or is a symlink. |

## Sources

- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/core/schema.py`
- `scripts/atlas_cli/core/overlay.py`
- `scripts/atlas_cli/core/mesh.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `scripts/atlas_cli/core/capabilities.py`
- `scripts/atlas_cli/core/raw.py`
- `scripts/atlas_cli/core/provenance.py`
- `scripts/atlas_cli/core/redirects.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/core/fleet_policy.py`
- `scripts/atlas_cli/core/receipts.py`
- `scripts/atlas_cli/core/mesh_scope.py`
- `scripts/atlas_cli/core/mesh_recall.py`
- `scripts/atlas_cli/core/engine_preference.py`
- `scripts/atlas_cli/core/ignore_guard.py`
- `scripts/atlas_cli/core/index_location.py`
- `scripts/atlas_cli/core/index_publish.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/evidence.py`
- `scripts/atlas_cli/commands/index.py`
- `scripts/atlas_cli/commands/search.py`
- `references/contracts/0.14.0/CONTRACT.json`

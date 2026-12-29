---
title: Compile failures
description: Runbooks for the compile findings you will meet most often, each with the real message, the cause and the fix.
---

Each runbook below starts with the exact text compile prints, then gives the cause and the fix. Finding ids are the bracketed tokens in the output and the `id` field in `--json`. To learn how to read the output and how severity maps to exit codes, start with [Troubleshooting](/atlas/troubleshooting/). [Diagnostics](/atlas/reference/diagnostics/) lists more finding ids by producer.

:::tip
Run `atlas compile --root . --dry-run` while you fix things. It reports the same findings but writes nothing: no `mesh.json`, Git ignore entries, policy cache, eligibility manifest or recall index.
:::

## `internal_links`

**Severity:** critical.

```text
CRITICAL (2):
  [internal_links] decisions/retry-delay.memory.md: broken link: ceiling.md
  [internal_links] decisions/retry-delay.memory.md: broken link: ./backoff.md
```

**Cause.** A Markdown link target does not exist. Compile checks inline links `[text](target)` **and** reference-style definitions `[label]: target`. The second message above comes from a definition line such as `[b]: ./backoff.md`. Each target is resolved first relative to the page's folder, then relative to the store root. Compile skips `http://`, `https://`, `mailto:`, `atlas://` and `#anchor` targets, and ignores a trailing `#fragment` and an optional title.

**Fix.**

1. Correct the path, or create the missing page.
2. If a folder name contains spaces (JDex folders do), wrap the destination in angle brackets: `[Registry](<00 System/00.00 JDex/jdex.md>)`.
3. Do not move or rename a page by hand. Use `atlas mv`, which rewrites inbound links for you. See [atlas mv](/atlas/reference/cli/mv/).

## `relates_to`

**Severity:** critical.

```text
[relates_to] notes/alpha.memory.md: relates_to[0] missing path
[relates_to] notes/alpha.memory.md: relates_to broken path: notes/missing.md
[relates_to] notes/alpha.memory.md: relates_to must be a list of {path, role} objects
```

**Cause.** `relates_to` must be a YAML list of mappings, each with a `path`. Unlike body links, these paths are resolved **from the store root**, not from the page's folder. A path written relative to the page, such as `retry-delay.memory.md` from inside `decisions/`, is therefore reported as broken. Compile skips `http(s)://` and `atlas://` paths. A `derived_from` edge to a `.raw.md` envelope is checked as an evidence selector instead (see [Evidence and LFS](/atlas/troubleshooting/evidence-and-lfs/#selector-invalid)).

**Fix.** Use store-root-relative paths:

```yaml
relates_to:
  - path: decisions/retry-delay.memory.md
    kind: derived_from
```

## `not_just_links`

**Severity:** critical.

```text
[not_just_links] decisions/thin.memory.md: body has < 40 non-link prose chars (thin / link-list page)
```

**Cause.** After compile strips headings, inline code, HTML comments, wiki links and link targets (link text is kept), less than `compile.min_body_chars` (default 40) characters of prose remain. Index-style pages that only list links trip this rule.

**Fix.** Add a sentence or two of real prose that states what the page is for. A deliberate link hub can carry `<!-- atlas-ignore: not_just_links -->`, but `index.md` and `log.md` are exempt from this rule anyway.

## `frontmatter` and `okf_compliance`

**Severity:** critical.

```text
[frontmatter] decisions/loose.memory.md: missing frontmatter
[frontmatter] notes/dup.memory.md: duplicate key 'title'
[okf_compliance] decisions/notype.memory.md: missing type
```

**Cause.** Every concept page needs a frontmatter block with a non-empty `type`. The block starts with `---` on the first line and ends at the next line that starts with `---`; without both, compile reports `missing frontmatter`. A concept page is any `.md` file except:

- `index.md` and `log.md`, which need no frontmatter
- `.raw.md` envelopes, and symbolic or hard links to raw evidence files
- files under the store's staging folder or the top-level `templates/`, `mesh/`, `schema.d/`, `.atlas/` or `.atlas-index/` folders

How compile reads the block depends on the contract's `schema_version`:

| Contract | Reader | Rejected with a critical `frontmatter` finding |
| --- | --- | --- |
| SCHEMA 2.0 | Safe YAML | Duplicate keys (`duplicate key 'title'`), unsafe or unsupported tags (`unsafe YAML tag …`), aliases, a block that is not a mapping (`expected a mapping`), more than 1,000,000 bytes (`frontmatter exceeds size limit`), more than 20,000 YAML events, nesting deeper than 32 levels, and other invalid YAML (`invalid YAML frontmatter: …`). |
| SCHEMA 1.x | The line-based reader | Nothing. Unquoted values such as `title: Retry: policy` stay plain strings, and lines without a `key: value` shape are skipped, so a broken block shows up as `missing frontmatter` or `missing type` instead. |

On SCHEMA 2.0 stores a block that fails to parse is reported even in `index.md` and `log.md`, even for pages outside a `--path` or `--type` focus, and even when the page carries `<!-- atlas-ignore: frontmatter -->`.

**Fix.** Copy the frontmatter from the matching template in `templates/`. [Author knowledge](/atlas/guides/author-knowledge/) has valid examples for every recommended type.

## `page_contract`

**Severity:** warning (exit 1).

```text
[page_contract] decisions/exp.memory.md: type experience missing required frontmatter 'work_id'
[page_contract] runbooks/drain-queue.md: type runbook missing required frontmatter 'owner'
```

The same id also reports `work_id set but no relates_to kind=implements` and `type protostar missing relates_to kind=derived_from`.

**Cause.** The contract's `templates.by_type.<type>.frontmatter.required` list, or a `compile.page_contract` rule, is not met.

**Fix.** Add the missing key or edge. If the requirement itself is wrong for your store, change the contract or the overlay with `atlas schema` (see [atlas schema](/atlas/reference/cli/schema/)), not the page.

## `index_md_present` and `schema_missing_from_index`

```text
[index_md_present] notes: folder has concept pages but no index.md
[index_md_present] index.md: root index.md missing
[schema_missing_from_index] retries/retries.schema.md: type=schema page retries/retries.schema.md is not cued by retries/index.md
```

**Cause.** Compile enforces two index gates:

- `index_md_present` (**warning**, exit 1): the store root has no `index.md`, or a folder with concept pages has none. Set `structure.require_index_in_folders` to `false` to turn off the folder check; the root check always runs.
- `schema_missing_from_index` (**critical**, stores in the current contract shape): a `type: schema` page is not linked from its own folder's `index.md`.

Compile does not check that an index links every page in its folder. The `index_md_listing` entry that `atlas init` lists among its checks is authoring guidance, not a compile finding.

**Fix.** Create the folder index, and link the folder's schema page from it. Linking each page is good practice but not enforced:

```markdown
# Retries

Retry policy decisions and their gists.

- [Backoff ceiling](backoff-ceiling.memory.md)
- [Retry schema](retries.schema.md)
```

## `schema_folder` and other schema findings

**Severity:** critical, unless the table says otherwise.

```text
[schema_folder] retries/jitter.gist.md: gist retries/jitter.gist.md is not listed by any same-folder type=schema page via relates_to kind=related
```

**Cause.** On current-shape stores, every gist must be listed by a `type: schema` page in the **same folder**, through a `relates_to` edge with `kind: related`. This usually happens when you add a gist and forget its schema.

**Fix.** Add the edge to the folder's `*.schema.md` page, or [write a schema page](/atlas/guides/author-knowledge/#step-4-add-the-folder-schema) if one does not exist. `atlas schema new` creates a contract overlay, not a page.

```yaml
relates_to:
  - path: retries/jitter.gist.md
    kind: related
```

Related contract and schema findings:

| Id | Example message | Fix |
| --- | --- | --- |
| `schema_present` | The contract file is missing or ambiguous; `CONTRACT.json is a symlink; refusing to use it as the contract file`; `invalid JSON in CONTRACT.json: …` | Keep one regular `CONTRACT.json` at the root. |
| `stamp_shape` | `a capabilities block requires atlas_release '<capability stamp>' (found '<base stamp>'); restamp required`; `CONTRACT.json atlas_release=… layers=… does not match the current contract shape …` | Fix the [contract stamp](/atlas/reference/contract/#atlas_release-stamps) or layers. See [Upgrade a store](/atlas/guides/upgrade-a-store/). |
| `schema_contract`, `schema_v2` | JSON Schema errors in the contract or `capabilities` block | Correct the field named in the message. |
| `schema_shape` | `SCHEMA.templates must be an object` | Restore the object shape from a fresh `atlas init`. |
| `schema_type_contract` (warning) | `recommended type 'runbook' has no templates.by_type frontmatter.required and is not types.unconstrained` | Add a required list or mark the type unconstrained. |
| `structure_mode` | `compile.structure must be an object; mode, if present, must be off, warn, or error` | Fix `compile.structure.mode`. |
| `schema_cue_claim` | `schema cue on line 7 copies memory-page prose` | Only when `compile.structure.mode` is `warn` or `error`. Rewrite the cue as a short pointer, not copied prose. |
| `stale_upper_page` | `gist description is not present in its memory parent retries/backoff-ceiling.memory.md` | The gist's `description` must appear in its `type: memory` parent's body or description (whitespace-normalised). Update the gist or the memory. |
| `memory_contract` | `SCHEMA.memory has an unexpected key: 'extra'`; `SCHEMA.memory.layers must be exactly [...]` (contracts below SCHEMA 2.0 only) | Remove the key, or restore the layers. |

## `no_answerable_in_staging`

**Severity:** critical.

```text
[no_answerable_in_staging] staging/legacy.md: staging is not empty — compile-in-place required before green
```

**Cause.** `staging/` is an inbox for unreviewed material, and compile is only green when it is empty. `atlas migrate SOURCE` copies files there, along with `*.provenance.json` sidecars, and each file gets its own finding.

**Fix.** Rewrite each item as a typed page in its destination folder, using path `remember` or `atlas promote`. Then delete the staging file and its sidecar.

:::caution
Deleting staging files discards unreviewed material. Make sure each item has been promoted, or deliberately rejected, before you remove it.
:::

## Memory rung findings

`missing_gist`, `gist_parent`, `legacy_document` and `frame_members` are reported at the store's `memory.rung` severity: `info` by default, `warn` (exit 1) or `error` (exit 2). Change it with `atlas schema memory-rung --set info|warn|error`.

```text
[missing_gist] decisions/retry-delay.memory.md: no gist is derived_from this memory page.
[gist_parent] decisions/bad.gist.md: a gist has one or more same-folder parents, and no parent is a gist (each parent must be experience, decision, lesson, recipe, document, memory, page, or protostar).
```

| Id | Cause | Fix |
| --- | --- | --- |
| `missing_gist` | No gist has a `derived_from` edge to this durable page. | Write a gist next to it (see [Author knowledge](/atlas/guides/author-knowledge/)), or run [Optimise a store](/atlas/guides/optimise-a-store/). |
| `gist_parent` | A gist derives from another gist, or its parents are not in its folder. | Point `derived_from` at a same-folder durable page. |
| `legacy_document` | `type: document` is a legacy durable object. | Migrate it toward memory or gist with path `memory-migrate`. Nothing is rewritten automatically. |
| `frame_members` | Only on stores whose contract is not yet in the current shape: a folder with gists does not have exactly one frame grouping exactly those gists, or a frame lists the wrong targets. | Fix the frame page's list, or move the store to the current contract shape; see [Upgrade a store](/atlas/guides/upgrade-a-store/). |
| `memory_rung` (critical) | `memory.rung` is not `info`, `warn` or `error`, or the `memory` block is not an object. Compile falls back to `info` for the ladder. | `atlas schema memory-rung --set warn --root .` (or `info`, or `error`) |

You can silence a ladder finding on a single page with `<!-- atlas-ignore: missing_gist -->` while `compile.allow_inline_ignores` is `true`, which is the default. `memory_rung` itself cannot be ignored.

## `recall_index`

**Severity:** critical (exit 2).

```text
[recall_index] .atlas/indexes/eligibility: failed to publish eligibility manifest: …
[recall_index] …: failed to publish recall generation: …
```

**Cause.** Compile could not write one of its local index outputs. "Publish" in these messages means writing the file locally; nothing is pushed.

- The eligibility manifest, which evidence and recall read, is written on every compile without `--dry-run` that has no earlier critical finding. That includes focused runs and stores without a `capabilities` block.
- A recall generation is written only when a SCHEMA 2.0 recall profile is enabled, the run is not focused and there is still no critical finding.

Typical causes are a full disk, wrong permissions or a damaged index folder.

**Fix.** Check the permissions and free space on `.atlas/indexes/`, then re-run compile. `atlas recall status --root .` shows the current generation. To rule out these writes while you debug, compile with `--dry-run`. See [atlas index](/atlas/reference/cli/engine-index/).

## `LINK-INTO-INBOX`

**Severity:** critical, always on, and it cannot be ignored inline.

```text
[LINK-INTO-INBOX] 10 Projects/10.01 Inbox/draft.md: atlas:// reference from example.org/docs-org/beta-atlas:notes/use.md targets a .01 Inbox path
[LINK-INTO-INBOX] notes/use.md: atlas:// reference to example.org/docs-org/alpha-atlas/10 Projects/10.01 Inbox/draft.md targets a .01 Inbox path
```

**Cause.** A JDex `.01 Inbox` holds unfiled items whose addresses are not stable. The first form is an inbound reference from another mounted store. The second is an outbound `atlas://` link from this store.

**Fix.** File the inbox item under a permanent ID with `atlas mv`, then point the link at the new address. See [Moves and JDex](/atlas/troubleshooting/moves-and-jdex/#link-into-inbox).

## `atlas_uri_unmounted`

**Severity:** warning, non-blocking (exit 0).

```text
[atlas_uri_unmounted] notes/rotation-public.memory.md: atlas:// id not in atlas-mesh.json: example.org/docs-org/alpha-atlas
```

**Cause.** The page links to `atlas://<id>/…`, but `<id>` is not a row in the nearest `atlas-mesh.json`. Compile finds that file by walking up from the store root until it reaches a folder that holds `.git` or `atlas-mesh.json`. A store that is its own Git repository therefore never sees a project-level mesh file.

**Fix.** Mount the store (`atlas mount …`), or compile from a checkout where the store sits inside the project that owns `atlas-mesh.json`. If the link deliberately targets a store you do not mount, the warning is safe to leave. See [Federated recall](/atlas/guides/federated-recall/).

## Mesh fragment findings

| Id | Example message | Fix |
| --- | --- | --- |
| `mesh_fragment` | Invalid JSON or entries in a `mesh/` fragment | Correct the fragment file named in the path. |
| `mesh_schema` | An entry fails the mesh entry schema | Add the missing field named in the message. |
| `mesh_conflict` | `conflict on 'root': mesh/a.json has 'x', mesh/b.json has 'y'` | Make both fragments agree, or drop one. |

## Sources

- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/core/frontmatter.py`
- `scripts/atlas_cli/core/schema.py`
- `scripts/atlas_cli/core/mesh.py`
- `scripts/atlas_cli/core/compile_v015.py`
- `scripts/atlas_cli/core/eligibility.py`
- `scripts/atlas_cli/core/paths.py`
- `scripts/atlas_cli/commands/init.py`
- `references/paths/remember.md`
- `references/paths/memory-migrate.md`
- `references/paths/schema.md`

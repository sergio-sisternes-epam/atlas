---
title: atlas mv
description: Transactional, redirect-preserving move of a page, raw capture or folder — link rewrites, one redirect entry, a staged compile gate and one local commit.
---

`atlas mv` moves a tracked file or folder inside a store. It rewrites supported
local references to the moved paths, appends one `from → to` entry to
`.atlas/redirects.yaml`, requires `atlas compile --migration-check` to exit `0`
on the staged result, and records everything as **one local commit**. Raw
captures move as identical Git blobs. If a step fails after the move starts,
the files, their bytes and the Git index are put back as they were. The
command never pushes. For the JDex rules that constrain destinations, see
[JDex](/atlas/concepts/jdex/).

## Synopsis

```text
atlas mv [OPTIONS] SRC DST
```

## Arguments

| Argument | Meaning |
| --- | --- |
| `SRC` | Store-relative path of a tracked file or a folder with tracked files. |
| `DST` | New store-relative path. It must not exist, must differ from `SRC` and must not be inside it. |

## Options

| Option | Default | Meaning |
| --- | --- | --- |
| `--root TEXT` | current directory | Store root. |
| `--dry-run` | off | Plan only. Takes no lock, runs no compile, and leaves the tree and `HEAD` unchanged. |
| `--reason [renamed\|archived]` | `renamed` | Reason recorded on the redirect entry. `--restore` records `restored`. |
| `--restore` | off | Move back into an address that an active redirect records as `DST → SRC`. |
| `--no-commit` | off | Stop after the compile gate and leave the result staged. |
| `--fleet-policy TEXT` | — | Fleet policy source passed to the compile gate. |
| `--now TEXT` | wall clock (UTC date) | RFC 3339 clock; its date becomes `moved_at`. |
| `--json` | off | Machine-readable output. |
| `--help` | — | Show help and exit. |

## Behaviour

### Preconditions

- The store needs a contract, and its root must be a Git repository with at
  least one commit (otherwise exit `2`).
- The working tree must be clean (otherwise exit `5`). Changes under
  `.atlas/indexes/`, `.atlas/policy/`, `.atlas-index/` and
  `.atlas-upgrade.lock` are ignored for this check.
- A real move takes the store writer lock `.atlas-upgrade.lock` (exit `5` if
  it is busy), then re-reads the contract and re-checks that the tree is clean.

### Refusals (exit 3)

The move is refused, before anything changes, when:

- a path is absolute, contains `..`, escapes the store or crosses a symlink
  (`REDIRECT-ESCAPE`);
- a path is reserved: the store-root files `CONTRACT.json`, `index.md`,
  `log.md`, `atlas-mesh.json`, `.gitattributes` and `.gitignore`, or anything
  under the top-level `.git`, `.atlas`, `staging` (or the configured staging
  folder), `schema.d`, `tasks`, `templates`, `.atlas-index` or `mesh`;
- `DST` equals `SRC` or is inside it, `SRC` does not exist, or `DST` already
  exists;
- `SRC` is an untracked file (`commit it first`) or a folder with no tracked
  files;
- `.atlas/redirects.yaml` is malformed (`REDIRECT-MALFORMED`);
- `DST`, or a folder above it, is the `from` of an active redirect and this is
  not a matching `--restore` (`REDIRECT-ADDRESS-REUSE`), or `--restore` is
  given without an active `DST → SRC` redirect;
- JDex is enabled and the registry is unreadable or `DST` breaks placement
  (`JDEX-RULE`), for example
  `JDex placement: 20 Operations/20.11 On-call/a/b/escalation.md: more than one dated level inside 20.11 On-call (R5)`;
- a raw envelope would be renamed (its payload stem is immutable), a payload
  shared with another envelope would move, a `.raw.blob` is moved without its
  envelope, or a raw envelope cited by several pages would leave pages that
  are not moving (`shared raw … must stay at its canonical home`);
- the mounted consumer scan cannot complete
  (`consumer unavailable: incomplete link scan`, `JDEX-LINK-UNRESOLVED`);
- `SRC` has inbound cross-store references and `DST` is inside a `.01` inbox
  (`LINK-INTO-INBOX`);
- an inbound cross-store reference would not resolve through the new redirect
  (`N inbound reference(s) would not resolve`, `JDEX-LINK-UNRESOLVED`).

### Plan

- **Raw evidence.** An exclusive payload travels with its envelope into the
  envelope's new folder.
- **Rewrites.** Every tracked, readable, non-raw Markdown page that is not a
  raw alias is scanned:
  - frontmatter scalars named `path`, at any depth, whether store-relative or
    page-relative, keeping any `#fragment` and the original quoting style;
  - inline links `[text](dest)` and reference definitions `[label]: dest`,
    keeping angle brackets, percent-encoding spaces in bare destinations,
    and keeping a leading `/` (store-root), a `#fragment` and a trailing `/`;
  - wikilink targets `[[target]]`, `[[target|label]]` and `[[target#heading]]`;
  - links inside a moved page are recomputed for its new folder.

  Code spans and fenced code blocks, URLs with a scheme, `#anchor` and `//host`
  destinations, and targets that escape the store are left alone. Pages in
  other stores are never edited; their references are checked, and must
  resolve through the redirect.
- **Indexes.** A destination folder that receives Markdown pages but has no
  `index.md` gets a generated one listing them.
- **Redirect.** One `{from, to, moved_at, reason}` entry is appended. Active
  entries whose `to` pointed at or inside `SRC` are flattened onto `DST`. A
  `--restore` marks the matching entry `restored_at` and appends a
  `restored` entry. A local move into a `.01` inbox records its redirect like
  any other move.

### Execute

1. `git mv` each file, then remove source folders left empty.
2. Write the rewritten pages and generated indexes, save
   `.atlas/redirects.yaml`, and stage them.
3. Check that each raw file's staged blob ID is unchanged (exit `4`
   otherwise).
4. Run `atlas compile --migration-check` on the staged result. It must exit
   `0`; any critical finding or actionable warning, including one that
   existed before the move, aborts it. Only warnings that compile itself
   treats as non-blocking, such as an unmounted `atlas://` store, are allowed.
   An unresolved cross-store reference exits `3`; any other failure exits `4`
   with `compile --migration-check failed on the staged result: …`. The gate
   also runs with `--no-commit`.
5. Commit `atlas mv: <src> -> <dst>`, unless `--no-commit` is set.

If any step fails, `atlas mv` restores the starting state: it moves files
back, restores the original bytes of every rewritten page and of the
redirects file, deletes generated files, resets the index to the tree it had
before the move (so changes that a caller such as a migration had already
staged survive), and removes folders it created. If `HEAD` moved during the
operation, it does not touch the tree and exits `4` with
`HEAD changed during move; refusing to overwrite concurrent changes`.

## Output

Text output:

```text
atlas mv — plan: 1 file(s), 1 link rewrite(s)
  10 Projects/10.01 Inbox/meeting-scratch.md -> 10 Projects/10.12 Mobile app/planning-notes.md
```

A real move prints `moved` instead of `plan`, marks raw files with
`(raw, identical blob)`, and ends with `commit: <sha>`. A refusal prints
`atlas mv — refused: <error>`.

`--json` keys:

- `ok`, `dry_run`, `base_revision`
- `moves[]` (`from`, `to`, `raw`, `blob_oid`)
- `rewrites[]` (`page`, `count`)
- `redirects_appended`, `redirects_flattened`, `commit`
- `unresolved[]` (`consumer`, `page`, `target`): inbound cross-store
  references the move would break. For a referring page that is
  `sensitivity: restricted`, `consumer` is `null` and `page` is `<withheld>`.

On failure the JSON also carries `error`, `code` (the finding ID, or `null`)
and `exit`.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Moved (committed, or staged with `--no-commit`), or a clean plan with `--dry-run`. |
| `2` | Missing contract, not a Git repository with a commit, invalid `--reason`, or a policy error. |
| `3` | Refused (see above), or the compile gate found an unresolved cross-store reference. |
| `4` | Aborted after the move started: compile gate failed, raw bytes changed, `HEAD` changed, or a Git or file-system error. |
| `5` | Working tree not clean, or store writer lock busy. |

## Examples

These examples use the store from the [migration guide](/atlas/guides/jdex-migration/).

Preview filing an inbox note into its permanent ID, then run the same
command without `--dry-run` to commit it:

```text
$ atlas mv "10 Projects/10.01 Inbox/meeting-scratch.md" "10 Projects/10.12 Mobile app/planning-notes.md" --root "$store" --dry-run
atlas mv — plan: 1 file(s), 1 link rewrite(s)
  10 Projects/10.01 Inbox/meeting-scratch.md -> 10 Projects/10.12 Mobile app/planning-notes.md
```

A destination that breaks JDex placement:

```text
$ atlas mv "20 Operations/20.11 On-call/escalation.md" "20 Operations/20.11 On-call/a/b/escalation.md" --root "$store" --dry-run
atlas mv — refused: JDex placement: 20 Operations/20.11 On-call/a/b/escalation.md: more than one dated level inside 20.11 On-call (R5)
```

After that move, return the page to its inbox address:

```bash
atlas mv "10 Projects/10.12 Mobile app/planning-notes.md" "10 Projects/10.01 Inbox/meeting-scratch.md" --restore --root "$store"
```

In a JDex store, archive with [`atlas jdex archive`](/atlas/reference/cli/jdex/)
rather than `--reason archived`, so the destination follows the `.09 Archive`
rules.

See also [Moves and JDex](/atlas/troubleshooting/moves-and-jdex/) and
[Organise stores](/atlas/guides/organise-stores/).

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/core/markdown_links.py`
- `scripts/atlas_cli/core/redirects.py`
- `scripts/atlas_cli/core/xref.py`
- `scripts/atlas_cli/core/schema_upgrade.py`

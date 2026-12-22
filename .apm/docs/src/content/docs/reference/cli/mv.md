---
title: atlas mv
description: Transactional, redirect-preserving move of a page, raw capture or folder — one local commit with link rewrites and a redirect entry.
---

`atlas mv` moves a tracked file or folder inside a store. It rewrites every local reference to the moved paths, appends a `src → dst` entry to `.atlas/redirects.yaml`, and records the result as **one local commit**. Raw captures move as identical Git blobs. If anything fails after staging, the working tree and index go back to the base revision. The command never pushes. For the JDex rules that constrain destinations, see [JDex](/atlas/concepts/jdex/).

## Synopsis

```bash
atlas mv [OPTIONS] SRC DST
```

## Arguments

| Argument | Meaning |
|---|---|
| `SRC` | Store-relative path of a tracked file or folder. |
| `DST` | New store-relative path. It must not exist and must not be inside `SRC`. |

## Options

| Option | Default | Meaning |
|---|---|---|
| `--root TEXT` | current directory | Store root. |
| `--dry-run` | off | Plan only; the tree and `HEAD` are unchanged. |
| `--reason [renamed\|archived]` | `renamed` | Reason recorded on the redirect entry. |
| `--restore` | off | Return to an address recorded as a redirect source. |
| `--no-commit` | off | Leave the result staged instead of committing. |
| `--fleet-policy TEXT` | — | Fleet policy passed to the validation compile. |
| `--now TEXT` | wall clock | Deterministic clock; its date becomes `moved_at`. |
| `--json` | off | Machine-readable output. |
| `--help` | — | Show help and exit. |

## Behaviour

**Preconditions.**

- The store must have a contract, and its root must be a Git repository with at least one commit (otherwise exit `2`).
- The working tree must be clean (otherwise exit `5`). Changes under `.atlas/indexes/`, `.atlas/policy/`, `.atlas-index/` and `.atlas-upgrade.lock` are ignored for this check.
- A real move takes the store writer lock `.atlas-upgrade.lock` (exit `5` if it is busy). It then re-reads the contract and re-checks that the tree is clean.
- `--dry-run` takes no lock.

**Refusals (exit 3).** The move is refused when:

- either path escapes the store, crosses a symlink, or is reserved. Reserved paths are `CONTRACT.json`, `SCHEMA.json`, `index.md`, `log.md`, `atlas-mesh.json`, `.gitattributes`, `.gitignore`, and anything under `.git`, `.atlas`, `staging`, `schema.d`, `tasks`, `templates`, `.atlas-index` or `mesh`;
- `SRC` is missing or untracked;
- `DST` already exists;
- `DST` is an unrestored redirect address and `--restore` was not given (`REDIRECT-ADDRESS-REUSE`);
- the redirects file is malformed;
- JDex is enabled and the destination breaks placement (`JDEX-RULE`);
- a raw payload shared with another envelope would move;
- a `.raw.blob` is moved without its envelope;
- a page with inbound cross-store references would move into a `.01` inbox (`LINK-INTO-INBOX`);
- an inbound cross-store reference would no longer resolve (`JDEX-LINK-UNRESOLVED`).

**Plan.**

- Exclusive raw payloads travel with their envelope.
- Links and path-valued frontmatter scalars in every non-raw Markdown page are rewritten.
- Destination folders that gain concept pages but have no `index.md` get a generated one.
- A redirect `{from, to, moved_at, reason}` is appended, and earlier entries that pointed into `SRC` are flattened onto `DST`. No redirect is published for a `.01` inbox destination.

**Execute.** The steps run in this order:

1. `git mv -k` for each move.
2. Write the rewrites and save the redirects, then stage them.
3. Check that each raw blob OID is unchanged.
4. Run `atlas compile --migration-check` on the staged result. The move aborts with exit `4` if that exits `2` or gets worse than before.
5. Commit with the message `atlas mv: <src> -> <dst>`, unless `--no-commit` is set.

:::caution
A failure during execution runs `git reset -q --hard <base>` and removes any files the move created. Before a real move, commit or stash anything you care about. The command only starts on a clean tree.
:::

## Output

Text output:

```text
atlas mv — plan: <n> file(s), <m> link rewrite(s)     # "moved" when not --dry-run
  <from> -> <to>[ (raw, identical blob)]
commit: <sha>
```

A refusal prints `atlas mv — refused: <error>`.

`--json` keys:

- `ok`, `dry_run`, `base_revision`
- `moves[]` (`from`, `to`, `raw`, `blob_oid`)
- `rewrites[]` (`page`, `count`)
- `redirects_appended`, `redirects_flattened`, `commit`
- `unresolved[]` (`consumer`, `page`, `target`): inbound cross-store references the move would break. For a referring page that is `sensitivity: restricted`, `consumer` is `null` and `page` is `<withheld>`.

On failure the JSON also carries `error`, `code` (the finding id, or `null`) and `exit`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Moved, or a clean plan with `--dry-run`. |
| `2` | Usage: missing contract, not a Git repo with a commit, invalid `--reason`. |
| `3` | Refused (see above). |
| `4` | Aborted after staging: compile check failed, raw bytes changed, or a Git error. |
| `5` | Store writer lock busy, or the working tree is dirty. |

## Examples

Dry run in a JDex store (real output):

```text
$ atlas mv "10 Projects/10.11 Alpha/alpha.memory.md" "10 Projects/10.11 Alpha/alpha-renamed.memory.md" --dry-run
atlas mv — plan: 1 file(s), 1 link rewrite(s)
  10 Projects/10.11 Alpha/alpha.memory.md -> 10 Projects/10.11 Alpha/alpha-renamed.memory.md
```

Refusal in a store with no commits (real output):

```text
$ atlas mv notes/alpha.memory.md notes/beta.memory.md --json
{
  "ok": false,
  "dry_run": false,
  "base_revision": null,
  "error": "atlas mv needs the store root to be a Git repository with at least one commit",
  "code": null,
  "exit": 2
}
```

Archive a decision, keeping the change staged for review:

```bash
atlas mv decisions/cache-policy.memory.md archive/cache-policy.memory.md --reason archived --no-commit
```

See also [Moves and JDex](/atlas/troubleshooting/moves-and-jdex/) and [Organise stores](/atlas/guides/organise-stores/).

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/mv.py`
- `scripts/atlas_cli/core/redirects.py`
- `scripts/atlas_cli/core/schema_upgrade.py`

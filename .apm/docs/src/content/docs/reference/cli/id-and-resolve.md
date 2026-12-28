---
title: atlas id and atlas resolve
description: Normalise any store pointer to a scheme-free atlas id, and map an id or atlas:// URI to a path on disk.
---

Every Atlas store is named by an **atlas id** of the form `host/org/repo`. Two small, read-only commands work with these ids. `atlas id` is a pure string normaliser: it turns a URL, SSH remote or `atlas://` URI into the canonical id (and the in-store path, if any) without touching the filesystem. `atlas resolve` goes one step further: it looks the id up in the project's `atlas-mesh.json` and prints the absolute path of the mounted store root or of a file inside it. It checks only that the path exists; it does not check that the file is an eligible or public page. See [Mesh and privacy](/atlas/concepts/mesh-and-privacy/) for how ids and `atlas://` URIs fit together.

## Synopsis

```text
atlas id POINTER [--json]
atlas resolve POINTER [--cwd DIR] [--json]
```

Examples on this page use the `atlas` shorthand from [Install](/atlas/getting-started/install/#a-shorter-command).

## Arguments

| Command | Argument | Meaning |
|---|---|---|
| `id` | `POINTER` | A pointer to normalise. |
| `resolve` | `POINTER` | An atlas id (resolves to the mount root) or a page URI such as `atlas://host/org/repo/path/page.md` (resolves to the file). |

## Options

### atlas id

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--json` | flag | off | Machine-readable output. |
| `--help` | flag | | Show help and exit. |

### atlas resolve

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--cwd` | path | current directory | Project directory (its Git root is used). |
| `--json` | flag | off | Machine-readable output. |
| `--help` | flag | | Show help and exit. |

## Behaviour

### Pointer grammar (both commands)

The parser accepts, after stripping surrounding whitespace and an optional `atlas://` prefix:

| Form | Example |
|---|---|
| SSH remote | `git@github.com:example-org/example-atlas.git` |
| URL with scheme | `https://github.com/example-org/example-atlas.git` |
| Bare path | `github.com/example-org/example-atlas/notes/alpha.memory.md` |

Normalisation rules:

- The host is folded: a leading `www.` is dropped and ASCII letters are lower-cased. Org and repo keep their case.
- Ports depend on the pointer form. In a URL with a scheme (`https://`, `ssh://`), ports 80, 443 and 22 are dropped whatever the scheme, and any other port is kept as `host:port`. A scheme-free pointer keeps whatever it spells, so `example.org:443/example-org/example-atlas` stays `example.org:443/example-org/example-atlas`. An SSH remote (`git@host:org/repo`) has no port.
- A trailing `.git` on the repo segment is removed.
- Segments after `org/repo` become the in-store `path`; anything after `#` becomes the `fragment`. The path is kept exactly as written: percent-encoding is not decoded.
- At least `org` and `repo` are required.

The parser rejects these pointers with these messages:

| Pointer | Message |
|---|---|
| empty or only whitespace | `empty pointer` |
| a single word, such as `example-atlas` | `unparseable pointer` |
| `example.org/example-org` (no repo) | `need org and repo` |
| a URL with no host, such as `https:///example-org/example-atlas` | `URI missing host` |

### atlas resolve

`atlas resolve` is a literal filesystem lookup. It does not run discovery, read page frontmatter or follow redirects.

1. Parses the pointer as above.
2. Finds the Git top level at or above `--cwd`. Without one it fails with `no git repository (refuse to resolve)`.
3. Looks for a row with exactly that id in the `atlas-mesh.json` at the Git top level. An id with no row fails with `not mounted: ID`. A malformed mesh file fails with its validation message.
4. Takes the row's `path` (or the default `.atlas/HOST/ORG/REPO/` when the row has no `path`). The mount must resolve inside the Git repository, otherwise it fails with `resolved path must be inside the active git repository`.
5. Adds the row's `subpath`, then appends the in-store path as written. A `..` segment or an absolute part is rejected before the filesystem is touched: `resolved path must stay under the registered mount`.
6. Fails with `missing path: PATH` if nothing exists at that location.
7. Resolves symlinks and refuses a result that lands outside the Git repository or the registered mount (`resolved path must stay under the registered mount`).

The fragment is ignored. Neither command writes anything.

Because the lookup is literal, some addresses do not resolve even though the page exists:

- **Percent-encoded paths.** Mesh recall hits carry URIs with `%20` for spaces, for example `atlas://example.org/example-org/alpha-atlas/10%20Projects/10.11%20Alpha/rotation%20plan.memory.md`. `atlas resolve` looks for a folder literally named `10%20Projects` and fails with `missing path`. Use the hit's unencoded `path` field instead, or resolve the store id and join the path yourself.
- **Historical addresses.** A page that moved (for example by `atlas mv` or a JDex migration) is not found at its old path. `atlas resolve` does not consult `.atlas/redirects.yaml`.
- **Unmounted or excluded rows.** A row that is listed but not on disk fails with `missing path`. `atlas resolve` does not check `mesh_member`, so it still resolves a row that federated recall excludes.

## Output

`atlas id` prints the id on the first line and, if the pointer carried one, the in-store path on the second. `--json` prints `ok`, `id`, `path` (empty string when absent) and `fragment`.

`atlas resolve` prints the absolute resolved path. `--json` prints `ok`, `path`, `id`.

Errors print `atlas id: <message>` or `atlas resolve: <message>` to stderr, or `{"ok": false, "error": "..."}` with `--json`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Normalised (id) or resolved (resolve). |
| `2` | Unparseable pointer; for resolve also: no Git repository, not mounted, path escapes the mount, missing path, or mesh file error. |

## Examples

```bash
atlas id https://github.com/Example-Org/Example-Atlas.git
```

```text
github.com/Example-Org/Example-Atlas
```

```bash
atlas id --json "atlas://github.com/example-org/example-atlas/notes/alpha.memory.md#claims"
```

```json
{"ok": true, "id": "github.com/example-org/example-atlas", "path": "notes/alpha.memory.md", "fragment": "claims"}
```

Default ports depend on the form:

```bash
atlas id https://example.org:443/example-org/example-atlas
atlas id https://example.org:8443/example-org/example-atlas
atlas id example.org:443/example-org/example-atlas
```

```text
example.org/example-org/example-atlas
example.org:8443/example-org/example-atlas
example.org:443/example-org/example-atlas
```

The next outputs come from a project whose `atlas-mesh.json` has one row, `{ "id": "github.com/example-org/example-atlas" }`, with no `path`. The project path is shortened to `<project>`:

```bash
atlas resolve github.com/example-org/example-atlas
atlas resolve atlas://github.com/example-org/example-atlas/notes/alpha.memory.md --json
```

```text
<project>/.atlas/github.com/example-org/example-atlas
{"ok": true, "path": "<project>/.atlas/github.com/example-org/example-atlas/notes/alpha.memory.md", "id": "github.com/example-org/example-atlas"}
```

Errors go to stderr and exit 2:

```text
$ atlas resolve github.com/example-org/other-atlas
atlas resolve: not mounted: github.com/example-org/other-atlas
$ atlas resolve atlas://github.com/example-org/example-atlas/../other/notes/alpha.memory.md
atlas resolve: resolved path must stay under the registered mount
$ atlas resolve atlas://github.com/example-org/example-atlas/notes/missing.memory.md
atlas resolve: missing path: <project>/.atlas/github.com/example-org/example-atlas/notes/missing.memory.md
$ atlas resolve rotation
atlas resolve: unparseable pointer
```

Before a command writes to a resolved store, stop if resolution failed. An empty `--root ""` means the current directory:

```bash
set -euo pipefail
store="$(atlas resolve github.com/example-org/example-atlas)"
test -n "$store"
atlas compile --root "$store"
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/idcmd.py`
- `scripts/atlas_cli/commands/resolve.py`
- `scripts/atlas_cli/core/identity.py`
- `scripts/atlas_cli/core/gitops.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/core/paths.py`

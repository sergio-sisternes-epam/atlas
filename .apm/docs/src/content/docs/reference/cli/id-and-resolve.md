---
title: atlas id and atlas resolve
description: Normalise any store pointer to a scheme-free atlas id, and map an id or atlas:// URI to a path on disk.
---

Every Atlas store is named by an **atlas id** of the form `host/org/repo`. Two small, read-only commands work with these ids. `atlas id` is a pure string normaliser: it turns a URL, SSH remote or `atlas://` URI into the canonical id (and the in-store path, if any) without touching the filesystem. `atlas resolve` goes one step further: it looks the id up in the project's `atlas-mesh.json` and prints the absolute path of the mounted store root or of a page inside it. See [Mesh and privacy](/atlas/concepts/mesh-and-privacy/) for how ids and `atlas://` URIs fit together.

## Synopsis

```bash
atlas id <pointer> [--json]
atlas resolve <pointer> [--cwd <project>] [--json]
```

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
- A port other than 80, 443 or 22 is kept as `host:port`.
- A trailing `.git` on the repo segment is removed.
- Segments after `org/repo` become the in-store `path`; anything after `#` becomes the `fragment`.
- At least `org` and `repo` are required. A single word such as `example-atlas` is rejected as `unparseable pointer`; an empty pointer as `empty pointer`.

### atlas resolve

1. Parses the pointer as above.
2. Requires a Git repository at or above `--cwd` ("no git repository (refuse to resolve)").
3. Finds the id's row in `<project>/atlas-mesh.json`; an id with no row fails with `not mounted: <id>`.
4. Uses the row's `path` (or the default `.atlas/<id>/`) plus its `subpath`, then appends the in-store path.
5. Refuses any result that escapes the project repository or the registered mount (including through symlinks), and fails with `missing path: …` if the file or folder does not exist.

Neither command writes anything.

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

```bash
atlas resolve github.com/example-org/example-atlas
atlas resolve atlas://github.com/example-org/example-atlas/notes/alpha.memory.md --json
```

```text
<project>/.atlas/github.com/example-org/example-atlas
{"ok": true, "path": "<project>/.atlas/github.com/example-org/example-atlas/notes/alpha.memory.md", "id": "github.com/example-org/example-atlas"}
```

```text
$ atlas resolve github.com/example-org/other-atlas
atlas resolve: not mounted: github.com/example-org/other-atlas
[exit 2]
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/idcmd.py`
- `scripts/atlas_cli/commands/resolve.py`
- `scripts/atlas_cli/core/identity.py`
- `scripts/atlas_cli/core/meshfile.py`
- `scripts/atlas_cli/core/paths.py`

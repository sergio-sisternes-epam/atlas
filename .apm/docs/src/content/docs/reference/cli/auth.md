---
title: atlas auth
description: Record, list or forget which Git authentication backend Atlas should use per host — never a token.
---

`atlas auth` keeps a small user-level catalogue of hosts and the authentication *backend* Atlas should use for them (`token`, `gh`, `ssh`). It exists so that [`atlas mount`](/atlas/reference/cli/mount/) and [`atlas store`](/atlas/reference/cli/store/) pick the right transport without asking every time. It records the host, backend and SSH preference only. It never writes a personal access token (PAT) or any other secret to disk.

## Synopsis

```bash
atlas auth [login|list|logout|status] [--host <host>] [--org <org>] [--ssh] [--json]
```

## Arguments

| Argument | Default | Meaning |
|---|---|---|
| `ACTION` | `login` | One of `login`, `list`, `logout`, `status` (case-insensitive). Anything else exits `2`. |

## Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--host` | text | `github.com` | Git host the row applies to. |
| `--org` | text | — | Optional org override grain: a row for one org on a host. |
| `--ssh` | flag | off | Record the SSH backend instead of resolving an HTTPS credential. |
| `--json` | flag | off | Machine-readable output. |
| `--help` | flag | | Show help and exit. |

## Behaviour

### Where the catalogue lives

The catalogue is `auth.json` under `$XDG_CONFIG_HOME/atlas/` (or `~/.config/atlas/` when `XDG_CONFIG_HOME` is unset). It has the shape `{"version": 1, "hosts": [{"host", "backend", "ssh", "org"?}]}`. Atlas refuses to load the file if `version` is not `1`, `hosts` is not a list, or any row contains a `token`, `pat`, `password` or `secret` key.

### login and status

`login` and `status` behave identically: both require `git` on `PATH`, resolve a working credential for `--host` *now*, and upsert the host row (replacing any row with the same host and org). Credential resolution order:

1. `--ssh` → backend `ssh` (no token).
2. An environment token → backend `token`. For `github.com` and `*.ghe.com` Atlas reads `ATLAS_PAT`, `GITHUB_TOKEN`, `GH_TOKEN`, `GITHUB_APM_PAT` (first non-empty wins). For any other host it reads `ATLAS_PAT`, `GH_ENTERPRISE_TOKEN`, `GITHUB_ENTERPRISE_TOKEN`, `GITHUB_APM_PAT` — but **only** when `GH_HOST` equals that host (case-insensitive). Otherwise no environment token is used.
3. `gh auth token --hostname <host>` (with token variables removed from its environment) → backend `gh`.
4. On an interactive terminal, `gh auth login --hostname <host> --web`, then step 3 again.
5. Otherwise the command fails with `no credentials for <host>; run atlas auth login --host <host>`.

The token found in steps 2–4 is used only to prove a credential exists and is discarded. Only `{host, backend, ssh, org}` is written; the JSON output always reports `"token_stored": false`.

:::note
`ATLAS_PAT` (and the other token variables) are read from the environment at use time by `atlas auth`, `atlas mount` and `atlas store`. Keep tokens in your shell or CI secret store; Atlas never persists them. See [Environment variables](/atlas/reference/environment/).
:::

### list

Prints every recorded row. It does not contact any host and does not need `git`.

### logout

Removes rows for `--host`. Without `--org` it removes **every** row for that host (host-only and org-specific); with `--org` only that org's row.

### Lookup by other commands

When mount or store needs credentials for `host/org/repo`, an org-specific row wins over a host-only row. A recorded `ssh` backend switches the command to SSH.

## Output

| Action | Text | `--json` keys |
|---|---|---|
| `login`, `status` | `<host> backend=<backend> recorded=yes token_stored=no` | `ok`, `action`, `host`, `backend`, `ssh`, `recorded` (`true`), `token_stored` (`false`) |
| `list` | One line per row: `<host> backend=<b> ssh=<bool>[ org=<org>]`, or `(no recorded hosts)` | `ok`, `hosts` (array of rows) |
| `logout` | `removed` or `nothing to remove` | `ok`, `removed`, `host` |

Errors print `atlas auth: <message>` to stderr, or `{"ok": false, "error": "..."}` with `--json`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Recorded, listed or removed (including "nothing to remove"). |
| `2` | Unknown action; `git` not on `PATH` (login/status); no credentials found; `auth.json` invalid (list). |

## Examples

```bash
atlas auth login --ssh
```

```text
github.com backend=ssh recorded=yes token_stored=no
```

```bash
atlas auth login --ssh --host github.com --org example-org --json
```

```json
{"ok": true, "action": "login", "host": "github.com", "backend": "ssh", "ssh": true, "recorded": true, "token_stored": false}
```

```bash
atlas auth list
```

```text
github.com backend=ssh ssh=True
github.com backend=ssh ssh=True org=example-org
```

```bash
atlas auth logout --org example-org   # removes only the org row
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/authcmd.py`
- `scripts/atlas_cli/core/auth.py`
- `scripts/atlas_cli/core/authstore.py`
- `references/paths/mount.md`

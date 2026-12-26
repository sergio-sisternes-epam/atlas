---
title: atlas auth
description: Record, list or forget which Git authentication backend Atlas should use per host — never a token.
---

`atlas auth` keeps a small user-level catalogue of hosts and the authentication *backend* Atlas should use for them (`token`, `gh`, `ssh`). It exists so that [`atlas mount`](/atlas/reference/cli/mount/) and [`atlas store`](/atlas/reference/cli/store/) pick the right transport without asking every time. It records the host, backend and SSH preference only. It never writes a personal access token (PAT) or any other secret to disk.

`atlas auth` discovers and records a credential *source*. It does not contact the host, so a recorded row does not prove that the credential is valid, that SSH can connect, or that you can read or push any repository. The first real access check is the Git command that `atlas mount` or `atlas store` runs.

## Synopsis

```text
atlas auth [login|list|logout|status] [--host HOST] [--org ORG] [--ssh] [--json]
```

Examples on this page use the `atlas` shorthand from [Install](/atlas/getting-started/install/#a-shorter-command).

## Arguments

| Argument | Default | Meaning |
|---|---|---|
| `ACTION` | `login` | One of `login`, `list`, `logout`, `status` (case-insensitive). Anything else exits `2`. |

## Options

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--host` | text | `github.com` | Git host the row applies to. It is recorded as typed; mount and store look rows up by the lower-case host without a port, so write it that way. |
| `--org` | text | — | Optional org override grain: a row for one org on a host. |
| `--ssh` | flag | off | Record the SSH backend instead of resolving an HTTPS credential. |
| `--json` | flag | off | Machine-readable output. |
| `--help` | flag | | Show help and exit. |

## Behaviour

### Where the catalogue lives

The catalogue is `auth.json` under `$XDG_CONFIG_HOME/atlas/` (or `~/.config/atlas/` when `XDG_CONFIG_HOME` is unset). It has the shape `{"version": 1, "hosts": [{"host", "backend", "ssh", "org"?}]}`. Atlas refuses to load the file if `version` is not `1`, `hosts` is not a list, or any row contains a `token`, `pat`, `password` or `secret` key.

### login and status

`login` and `status` behave identically. Both require `git` on `PATH`, look for a credential source for `--host` now, and upsert the host row (replacing any row with the same host and org). `status` therefore writes the catalogue too. Discovery order:

1. `--ssh` → backend `ssh`. Nothing is checked: no key lookup and no connection.
2. An environment token → backend `token`. For `github.com` and `*.ghe.com` Atlas reads `ATLAS_PAT`, `GITHUB_TOKEN`, `GH_TOKEN`, `GITHUB_APM_PAT` (first non-empty wins). For any other host it reads `ATLAS_PAT`, `GH_ENTERPRISE_TOKEN`, `GITHUB_ENTERPRISE_TOKEN`, `GITHUB_APM_PAT` — but **only** when `GH_HOST` equals that host (case-insensitive). Otherwise no environment token is used.
3. `gh auth token --hostname HOST` (with token variables removed from its environment) → backend `gh`.
4. On an interactive terminal, `gh auth login --hostname HOST --web`, then step 3 again.
5. Otherwise the command fails with `no credentials for HOST; run atlas auth login --host HOST`.

A token found in steps 2–4 only shows that a credential is available locally. It is not sent to the host and is discarded. Only `{host, backend, ssh, org}` is written; the JSON output always reports `"token_stored": false`.

When `atlas mount` or `atlas store` later needs a credential, it repeats the discovery itself rather than trusting the recorded backend, except that a recorded `ssh` backend switches it to SSH. With no credential, the command continues with anonymous HTTPS, which works for public repositories. See [atlas mount](/atlas/reference/cli/mount/#behaviour) for how each credential reaches Git.

:::note
`ATLAS_PAT` (and the other token variables) are read from the environment at use time by `atlas auth`, `atlas mount` and `atlas store`. Keep tokens in your shell or CI secret store; Atlas never persists them. See [Environment variables](/atlas/reference/environment/).
:::

### list

Prints every recorded row. It does not contact any host and does not need `git`.

### logout

Removes rows for `--host`. Without `--org` it removes **every** row for that host (host-only and org-specific); with `--org` only that org's row.

### Lookup by other commands

When mount or store needs credentials for `host/org/repo`, an org-specific row wins over a host-only row. A recorded `ssh` backend switches the command to SSH. Other recorded backends only document the last discovery; the command discovers again.

## Output

| Action | Text | `--json` keys |
|---|---|---|
| `login`, `status` | `HOST backend=BACKEND recorded=yes token_stored=no` | `ok`, `action`, `host`, `backend`, `ssh`, `recorded` (`true`), `token_stored` (`false`) |
| `list` | One line per row: `HOST backend=BACKEND ssh=BOOL[ org=ORG]`, or `(no recorded hosts)` | `ok`, `hosts` (array of rows) |
| `logout` | `removed` or `nothing to remove` | `ok`, `removed`, `host` |

Errors print `atlas auth: MESSAGE` to stderr, or `{"ok": false, "error": "..."}` with `--json`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Recorded, listed or removed (including "nothing to remove"). |
| `2` | Unknown action; `git` not on `PATH` (login/status); no credentials found; `auth.json` invalid (list). |

## Examples

These outputs come from a shell with no token variables and no `gh` login:

```bash
atlas auth status --host example.org
```

```text
atlas auth: no credentials for example.org; run atlas auth login --host example.org
```

```bash
atlas auth login --ssh --host example.org
```

```text
example.org backend=ssh recorded=yes token_stored=no
```

The SSH row was recorded without any connection, so it says nothing about whether your key works.

```bash
atlas auth status --ssh --host example.org --org example-org --json
```

```json
{"ok": true, "action": "status", "host": "example.org", "backend": "ssh", "ssh": true, "recorded": true, "token_stored": false}
```

```bash
atlas auth list
```

```text
example.org backend=ssh ssh=True
example.org backend=ssh ssh=True org=example-org
```

```bash
atlas auth logout --host example.org --org example-org   # removes only the org row
atlas auth list --json
```

```text
removed
{"ok": true, "hosts": [{"host": "example.org", "backend": "ssh", "ssh": true}]}
```

## Sources

- `scripts/atlas_cli/cli.py`
- `scripts/atlas_cli/commands/authcmd.py`
- `scripts/atlas_cli/core/auth.py`
- `scripts/atlas_cli/core/authstore.py`
- `scripts/atlas_cli/core/gitops.py`
- `scripts/atlas_cli/commands/mount.py`
- `scripts/atlas_cli/commands/storecmd.py`
- `references/paths/mount.md`

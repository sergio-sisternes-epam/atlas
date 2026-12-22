---
title: Environment variables
description: Every environment variable the Atlas CLI reads or sets, with its default and effect, plus the per-user files derived from XDG_CONFIG_HOME and XDG_STATE_HOME.
---

The Atlas CLI keeps most configuration in files: the store contract, `atlas-mesh.json`, and per-user files. A few behaviours can be switched with environment variables instead. These are mostly ones that must differ per machine or per CI job, such as an index location or an admission command, or that grant a capability you would not want committed, such as reading restricted evidence.

This page lists every variable that `scripts/atlas_cli/` reads. The list comes from a search for `os.environ` and `getenv` across the package. `scripts/atlas_optimise.py` reads no environment variables.

:::caution
Flags always win over environment variables. Where a variable and a file setting both exist, the variable wins, except where a table below says otherwise. Run `atlas index show` to see which level supplied the recall engine.
:::

## Atlas variables

| Name | Used by | Default | Effect |
|---|---|---|---|
| `ATLAS_RECALL_ENGINE` | `atlas recall run`, `atlas compile`, `atlas index` | unset | Preferred recall engine: `grep`, `bm25` or `nanograph`. Overrides `atlas-mesh.json`; only `--engine` beats it. An invalid value is an error (`preferred_engine_invalid` during compile). `atlas index set/unset` reports `env_overrides` while it is set. |
| `ATLAS_INDEX_ROOT` | every command that reads or writes indexes, and the eligibility manifest | unset (the project root) | Replaces the project root for index storage, so indexes live at `$ATLAS_INDEX_ROOT/.atlas/indexes/<type>/<atlas-id>/`. Must be absolute. A relative value is ignored, with one stderr line: `warning: ATLAS_INDEX_ROOT must be an absolute path; ignoring '…'`. |
| `ATLAS_NANOGRAPH_BIN` | nanograph driver (recall, graph, index) | unset (`nanograph` on `PATH`) | Path to the `nanograph` binary. A relative path resolves against the current directory. The file must exist and be executable; otherwise the driver counts as unavailable, and recall falls back to `bm25`, then `grep`. |
| `ATLAS_FLEET_POLICY` | `atlas compile`, `atlas validate`, `atlas mv` (through its compile gate), `atlas jdex` | unset | Fleet policy source: a JSON or YAML file path, or an `atlas://` URI to a page in a mounted store. Precedence: `--fleet-policy`, then this variable, then the host binding file `$XDG_CONFIG_HOME/atlas/fleet-policy.binding.json`. `atlas recall run` accepts `--fleet-policy`, but policy never blocks recall. See [fleet policy](/atlas/concepts/fleet-policy/). |
| `ATLAS_JDEX_CHECKER` | `atlas compile` (when JDex is enabled), `atlas jdex check`, `atlas jdex migrate` | unset | Path to the JDex checker script (`jdex.py`), run with the current Python interpreter and a 120-second timeout. If unset, Atlas looks in `<skill>/apm_modules/jdex/scripts/jdex.py`, then `<skill>/../jdex/scripts/jdex.py`, then under `<skill>/apm_modules/`. If none is found, it uses the built-in fallback rules. |
| `ATLAS_RAW_ADMISSION_CMD` | `atlas ingest` | unset (`atlas-raw-admission` on `PATH`) | Admission command line, split with shell-style quoting. `--admission-cmd` wins. If neither is set and nothing is on `PATH`, ingest fails with `ADM-INTERNAL` (exit 5). |
| `ATLAS_ADMISSION_ALLOWED_SIGNERS` | `atlas ingest`, `atlas evidence show`, `atlas evidence selector`, `atlas evidence inspect`, `atlas evidence verify` | unset | OpenSSH allowed-signers file used to verify receipt signatures when `--allowed-signers` is not given. When it is set, `evidence show` and `evidence selector` refuse (exit 4) to read a capture whose receipt signature does not verify. When neither is set, signatures are not checked. |
| `ATLAS_EVIDENCE_HARD_MAX_TOKENS` | `atlas evidence show` | `8000` | Hard cap on `--max-tokens`. A value that is not an integer falls back to 8000. |
| `ATLAS_EVIDENCE_AUTHORISED` | `atlas evidence show`, `atlas evidence selector` | unset | Must equal exactly `1` to read evidence from a raw capture with `sensitivity: restricted`. Any other value, including `true` or `yes`, is refused with exit 3. |

The evidence budget in tokens is:

```text
max(0, min(--max-tokens, ATLAS_EVIDENCE_HARD_MAX_TOKENS, recall.ceilings.max_evidence_bytes // 4))
```

`max_evidence_bytes` defaults to 65536 when the contract has no `recall.ceilings` block.

:::danger
`ATLAS_EVIDENCE_AUTHORISED=1` is a store-level authorisation, not a convenience switch. Set it only in a session that is allowed to read restricted captures, and never export it globally.
:::

## Recall engine precedence

`ATLAS_RECALL_ENGINE` sits second in the chain that picks the recall engine:

| Order | Source | Reported `engine_source` |
|---|---|---|
| 1 | `--engine` on `atlas recall run` | `cli` |
| 2 | `ATLAS_RECALL_ENGINE` | `env` |
| 3 | the store's row in `atlas-mesh.json`, `recall.engine` | `store` |
| 4 | the top-level `recall.engine` in `atlas-mesh.json` | `project` |
| 5 | the contract's `query.search_engine`: `bm25` gives `bm25`; anything else gives `grep` | `default` |

Atlas validates every level, even when a higher level wins, so a broken setting is reported instead of lurking. When the chosen engine is unavailable on the machine, recall falls back from `nanograph` to `bm25` to `grep`. A SCHEMA 2.0 store with an enabled recall profile ignores the preference and reports `preferred_engine_ignored`. See [atlas index](/atlas/reference/cli/engine-index/).

## Git hosting credentials

`atlas mount`, `atlas store` and `atlas auth` need a credential for private Git hosts. Atlas never writes a token to disk. It reads one from the environment, or asks the `gh` CLI for one.

| Name | Read when |
|---|---|
| `GH_HOST` | Names the GitHub Enterprise Server host. The GHES token keys below are used only when the target host equals `GH_HOST`, compared case-insensitively. |
| `ATLAS_PAT` | First choice for every host. |
| `GITHUB_TOKEN`, `GH_TOKEN` | Cloud hosts only: `github.com` and `*.ghe.com`. |
| `GH_ENTERPRISE_TOKEN`, `GITHUB_ENTERPRISE_TOKEN` | GHES hosts only, when the host equals `GH_HOST`. |
| `GITHUB_APM_PAT` | Last choice for every host. |

The lookup order is fixed:

- **Cloud hosts:** `ATLAS_PAT`, `GITHUB_TOKEN`, `GH_TOKEN`, `GITHUB_APM_PAT`.
- **GHES hosts:** `ATLAS_PAT`, `GH_ENTERPRISE_TOKEN`, `GITHUB_ENTERPRISE_TOKEN`, `GITHUB_APM_PAT`.
- **Any other host:** no environment token is read.

The overall resolution order is:

1. `--ssh`, or a host recorded with the SSH backend in `auth.json`.
2. An environment token, as above.
3. `gh auth token --hostname <host>`.
4. On an interactive terminal, `gh auth login --web`.
5. Otherwise, the error `no credentials for <host>; run atlas auth login --host <host>`.

When Atlas runs `gh` itself, it removes `ATLAS_PAT`, `GH_TOKEN`, `GITHUB_TOKEN`, `GITHUB_APM_PAT`, `GH_ENTERPRISE_TOKEN` and `GITHUB_ENTERPRISE_TOKEN` from the child environment. This way `gh` can only use its own stored credential for the requested host. A resolved token is passed to `git` through a process-local URL rewrite, never through an `http.extraHeader`. See [atlas auth](/atlas/reference/cli/auth/).

## XDG base directories

| Name | Default | Derived paths |
|---|---|---|
| `XDG_CONFIG_HOME` | `~/.config` | `$XDG_CONFIG_HOME/atlas/auth.json` holds host, backend, SSH and org records. Token fields are refused. `$XDG_CONFIG_HOME/atlas/fleet-policy.binding.json` is the host fleet-policy binding, `{"source": "…", "digest": "…"}`. |
| `XDG_STATE_HOME` | `~/.local/state` | `$XDG_STATE_HOME/atlas/fleet-policy-freshness/<sha256>.json` holds last-known-good timestamps for the fleet policy cache. The key is the sha256 of the project path, the policy source and the digest. The value must be absolute, and the path must lie outside the checkout; otherwise policy loading fails with `XDG_STATE_HOME must be absolute` or `policy freshness state must be outside the checkout`. |

The full layout is on the [files and layout](/atlas/reference/files-and-layout/#user-side-files) page.

## Variables Atlas sets for child processes

Atlas also changes the environment of some processes it starts:

| Child process | Variables |
|---|---|
| Git plumbing reads (`core/gitcmd.py`) | Sets `GIT_LFS_SKIP_SMUDGE=1`, so that reading history never downloads LFS objects. Sets `GIT_TERMINAL_PROMPT=0` unless it is already set. |
| The empty initial commit on a new mount | Fixed author and committer name, e-mail and (for the first commit) date, so the commit is reproducible. |
| External index drivers (`nanograph`, `tgrep`) | A strict allow-list: `PATH`, `HOME`, `TMPDIR`, `TMP`, `TEMP`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TZ`, `USER`, `LOGNAME`, `SYSTEMROOT`, `WINDIR`, `COMSPEC`, `RUST_BACKTRACE`, `RUST_LOG` and `NO_COLOR`. Nothing else is inherited. |

After the allow-list, a deny pass removes any name that matches one of these, case-insensitively:

- `TOKEN`, `SECRET`, `PASSWORD`, `CREDENTIAL` or `API_KEY` anywhere in the name;
- `PAT` as a whole `_`-separated word;
- the prefixes `GH_`, `GITHUB_`, `COPILOT_`, `ATLAS_PAT`, `NANOGRAPH_EMBED`, `OPENAI_`, `GEMINI_`, `ANTHROPIC_`, `AZURE_OPENAI_` and `AWS_`.

The token keys listed in the credentials section are also removed. The upshot is that a driver can never see a credential, even one that happens to be on the allow-list.

## Sources

- `scripts/atlas_cli/core/engine_preference.py`
- `scripts/atlas_cli/core/index_location.py`
- `scripts/atlas_cli/core/drivers/nanograph.py`
- `scripts/atlas_cli/core/drivers/subprocess_env.py`
- `scripts/atlas_cli/core/fleet_policy.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/evidence.py`
- `scripts/atlas_cli/commands/index.py`
- `scripts/atlas_cli/core/auth.py`
- `scripts/atlas_cli/core/authstore.py`
- `scripts/atlas_cli/core/gitcmd.py`
- `scripts/atlas_cli/core/gitops.py`
- `scripts/atlas_optimise.py`

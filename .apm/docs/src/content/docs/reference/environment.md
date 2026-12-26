---
title: Environment variables
description: Every environment variable the Atlas CLI reads or sets, with its default and effect, including the match-only trust guards, plus the per-user files derived from XDG_CONFIG_HOME and XDG_STATE_HOME.
---

The Atlas CLI keeps most configuration in files: the store contract, `atlas-mesh.json`, per-user files and the host's [`deployment.json`](/atlas/reference/deployment/). A few behaviours can be switched with environment variables instead, mostly ones that must differ per machine or per CI job, such as an index location or a recall engine.

No environment variable grants trust. The admission executable, the JDex checker, the receipt signers and restricted-evidence access come only from `deployment.json`. The three trust variables below are match-only guards: they can make a command refuse, never select a different file.

This page lists every variable that `scripts/atlas_cli/` reads. The list comes from a search for `os.environ` and `getenv` across the package. `scripts/atlas_optimise.py` reads no environment variables.

:::caution
Flags always win over environment variables. Where a variable and a file setting both exist, the variable wins, except where a table below says otherwise. The trust guards are the exception: `deployment.json` always wins, and a guard or flag that disagrees with it makes the command refuse. Run `atlas index show` to see which level supplied the recall engine.
:::

## Atlas variables

| Name | Used by | Default | Effect |
|---|---|---|---|
| `ATLAS_RECALL_ENGINE` | `atlas recall run`, `atlas compile`, `atlas index` | unset | Preferred recall engine: `grep`, `bm25` or `nanograph`. Overrides `atlas-mesh.json`; only `--engine` beats it. An invalid value is an error (`preferred_engine_invalid` during compile). `atlas index set/unset` reports `env_overrides` while it is set. |
| `ATLAS_INDEX_ROOT` | every command that reads or writes indexes, and the eligibility manifest | unset (the project root) | Replaces the project root for index storage, so engine indexes live at `$ATLAS_INDEX_ROOT/.atlas/indexes/TYPE/ATLAS_ID/`. Must be absolute. A relative value is ignored, with one stderr line: `warning: ATLAS_INDEX_ROOT must be an absolute path; ignoring '…'`. A value inside the store makes eligibility fail (`project root must be outside the store`); a value equal to the store moves eligibility to the store's parent. See [index locations](/atlas/reference/files-and-layout/#index-locations). |
| `ATLAS_NANOGRAPH_BIN` | nanograph driver (recall, graph, index) | unset (`nanograph` on `PATH`) | Path to the `nanograph` binary. A relative path resolves against the current directory. The file must exist and be executable; otherwise the driver counts as unavailable, and recall falls back to `bm25`, then `grep`. |
| `ATLAS_FLEET_POLICY` | `atlas compile`, `atlas validate`, `atlas mv` (through its compile gate), `atlas jdex` | unset | Fleet policy source: a JSON or YAML file path, or an `atlas://` URI to a page in a mounted store. Precedence: `--fleet-policy`, then this variable, then the host binding file `$XDG_CONFIG_HOME/atlas/fleet-policy.binding.json`. `atlas recall run` accepts `--fleet-policy`, but policy never blocks recall. See [fleet policy](/atlas/concepts/fleet-policy/). |
| `ATLAS_JDEX_CHECKER` | `atlas compile` (when JDex is enabled), `atlas jdex` | unset | Match-only guard. It cannot select an executable and there is no discovery or built-in fallback: Atlas runs only the `jdex_checker` pinned in `deployment.json` (version `0.1.1`, matching SHA-256), with the current Python interpreter in isolated mode and a 120-second timeout. If the variable is set and differs from the pinned path, the checker counts as unavailable. |
| `ATLAS_RAW_ADMISSION_CMD` | `atlas ingest` | unset | Match-only guard. It cannot select an executable: ingest runs only the `raw_admission` pinned in `deployment.json`, with no `PATH` lookup. If the variable is set and is not exactly the pinned path, ingest refuses with `ADM-INTERNAL` (exit 5). |
| `ATLAS_ADMISSION_ALLOWED_SIGNERS` | `atlas ingest`, every `atlas evidence` verb | unset | Match-only guard. Receipt signatures are always verified against the deployment's `admission_allowed_signers`. If the variable is set and names another file, the signature check fails with `ADM-SIGNER-UNTRUSTED` (exit 4). |
| `ATLAS_EVIDENCE_HARD_MAX_TOKENS` | `atlas evidence show` | `8000` | Cap on `--max-tokens`. A value that is not an integer falls back to 8000. The contract ceiling below still applies. |

The evidence budget in tokens is:

```text
max(0, min(--max-tokens, ATLAS_EVIDENCE_HARD_MAX_TOKENS, recall.ceilings.max_evidence_bytes // 4))
```

`max_evidence_bytes` defaults to 65536 when the contract has no `recall.ceilings` block.

Reading a capture whose receipt says `restricted` needs a grant for your effective user ID under `restricted_evidence` in `deployment.json`. No variable or flag grants it. See [Host deployment and trust](/atlas/reference/deployment/).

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

When Atlas asks `gh` for a token or a login, it removes `ATLAS_PAT`, `GH_TOKEN`, `GITHUB_TOKEN`, `GITHUB_APM_PAT`, `GH_ENTERPRISE_TOKEN` and `GITHUB_ENTERPRISE_TOKEN` from the child environment, so `gh` can only use its own stored credential for the requested host. An environment token is passed to `git` through a process-local URL rewrite, never through an `http.extraHeader`.

This order only selects a credential; it does not test access. Choosing SSH does not check connectivity, and the host decides whether a credential is accepted when Git or `gh` contacts it. When nothing is found, `atlas mount` still tries the clone without credentials, which works for public stores. The branch-protection calls made by `atlas store` run `gh api` with the normal environment. See [atlas auth](/atlas/reference/cli/auth/).

## XDG base directories

| Name | Default | Derived paths |
|---|---|---|
| `XDG_CONFIG_HOME` | `~/.config` | `$XDG_CONFIG_HOME/atlas/auth.json` holds host, backend, SSH and org records; token fields are refused. `$XDG_CONFIG_HOME/atlas/fleet-policy.binding.json` is the host fleet-policy binding, `{"source": "…", "digest": "…"}`. `$XDG_CONFIG_HOME/atlas/deployment.json` is the per-user [deployment configuration](/atlas/reference/deployment/), read only when `/etc/atlas-client/deployment.json` does not exist. The binding and deployment files must pass the deployment file safety rules. |
| `XDG_STATE_HOME` | `~/.local/state` | `$XDG_STATE_HOME/atlas/fleet-policy-freshness/HASH.json` records when a live policy with a pinned digest was last cached. `HASH` is a SHA-256 of the project path, the policy source and the digest. A cached policy is used only when the live source is unavailable, the binding pins its digest, and this record is at most 14 days old; it never rescues a malformed or mismatched live policy. The value must be absolute, and the path must lie outside the checkout; otherwise policy loading fails with `XDG_STATE_HOME must be absolute` or `policy freshness state must be outside the checkout`. See [fleet policy](/atlas/concepts/fleet-policy/). |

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
- `scripts/atlas_cli/core/deployment.py`
- `scripts/atlas_cli/core/receipts.py`
- `scripts/atlas_cli/core/eligibility.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/evidence.py`
- `scripts/atlas_cli/commands/mount.py`
- `scripts/atlas_cli/core/github_driver.py`
- `scripts/atlas_cli/commands/index.py`
- `scripts/atlas_cli/core/auth.py`
- `scripts/atlas_cli/core/authstore.py`
- `scripts/atlas_cli/core/gitcmd.py`
- `scripts/atlas_cli/core/gitops.py`
- `scripts/atlas_optimise.py`

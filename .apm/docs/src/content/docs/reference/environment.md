---
title: Environment variables
description: Every environment variable the Atlas CLI reads or sets, with its default and effect, including the match-only trust guards, plus the per-user files derived from XDG_CONFIG_HOME and XDG_STATE_HOME.
---

The Atlas CLI keeps most configuration in files: the store contract, `atlas-mesh.json`, per-user files and the host's [`deployment.json`](/atlas/reference/deployment/). A few behaviours can be switched with environment variables instead, mostly ones that must differ per machine or per CI job, such as an index location or a recall engine.

No environment variable grants trust. The admission executable, the JDex checker, the receipt signers and restricted-evidence access come only from `deployment.json`. The three trust variables below are match-only guards: they can make a command refuse, never select a different file.

This page lists every variable that `scripts/atlas_cli/` reads, including the engine selector that `scripts/atlas.py` consults. The list comes from a search for `os.environ` and `getenv` across the package. `scripts/atlas_optimise.py` reads no environment variables.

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

## Experimental native engine

`scripts/atlas.py` and `python3 -m atlas_cli` run the Python CLI unless one of these variables selects the experimental native binary, `atlas-rs`. When neither selector is set, the launcher only reads the two names and then runs Python, so behaviour is unchanged.

| Name | Default | Effect |
|---|---|---|
| `ATLAS_CLI_ENGINE` | unset (`python`) | `python`, `rust` or `parallel`, case-insensitive. Wins over `ATLAS_EXPERIMENTAL_RUST`. Any other value exits `2`. |
| `ATLAS_EXPERIMENTAL_RUST` | unset | Shorthand selector, read only when `ATLAS_CLI_ENGINE` is unset: `1`, `true`, `yes`, `on` or `rust` select `rust`; `parallel` selects `parallel`; `0`, `false`, `no`, `off` or `python` select Python. Any other value exits `2`. |
| `ATLAS_RUST_BIN` | unset | Explicit path to the `atlas-rs` binary (a relative path is resolved against the current directory). An invalid override never falls back to another binary. |
| `ATLAS_PARALLEL_DIFF_LOG` | unset | In `parallel` mode, append each parity report as one JSON line to this file instead of writing it to stderr. |

Without an override, the launcher tries `rust/target/release/atlas-rs`,
`rust/target/debug/atlas-rs` (both with `.exe` on Windows), the cache for the
Atlas package's version, then `atlas-rs` on `PATH`. Run
`python3 scripts/install_rust_binary.py` without arguments to populate the cache:
`$XDG_CACHE_HOME/atlas/bin/<version>/atlas-rs` (fallback `~/.cache`) on Unix, or
`%LOCALAPPDATA%\atlas\bin\<version>\atlas-rs.exe` (fallback `~/AppData/Local`) on
Windows. Only the `PATH` binary must report `atlas, version <version>` with
`--version`; overrides and local builds are not version-checked. A `PATH`
mismatch exits `2` in either mode and prints the matching install command and
the `ATLAS_RUST_BIN` override hint.

The engines behave as follows:

- **`rust`** hands the process to the binary: arguments, stdin, stdout, stderr and the exit code are passed through unchanged. If no binary is found, the launcher exits `2` and prints the install and source-build commands.
- **`parallel`** runs the Python CLI and the binary at the same time. Python's stdout, stderr and exit code are the result. A parity report then goes to stderr as one line, `atlas-parity: {...}`, or to `ATLAS_PARALLEL_DIFF_LOG` when it is set, in which case stderr is exactly Python's.

The selector variables are removed from the environment of both child engines, so neither can recurse into the launcher.

### Mutating commands in parallel mode

Parallel mode never lets both engines change the same tree, or run a repository's git programs twice. The launcher parses the command line with the Python CLI's own option definitions and classifies it:

| Class | Commands | Rust run |
|---|---|---|
| Read-only | `id`, `resolve`, `--help`, `--version`, `validate`/`compile --dry-run`, `recall status`/`profiles`/`show`/`validate`, `index show`/`status`, `graph nodes`/`edges`/`neighbours`/`drivers`, `evidence` without `--fetch`, `jdex check`/`compliance` (without `--fleet`)/`verify`, `mv --dry-run`, `jdex archive --dry-run`, `schema upgrade` without `--apply`, `memory-migrate --operation assess`/`inventory`, `auth list` | Same tree as Python, unless git may run there: a store (`--root`, or `--cwd`) in a git work tree or an `atlas-mesh.json` project, or a git location variable such as `GIT_DIR`, gets the isolation of a mutating command, so the repository's `core.fsmonitor` hook and `clean`/`process` filters run only for Python. A store that is not isolatable runs Python only; the report says `"rust": "skipped (read-only command may run git, store not isolatable)"`. |
| Mutating, isolatable | `init`, `validate`/`compile` without `--dry-run`, `migrate`, `promote`, `schema new`/`install`/`uninstall`/`memory-rung`, `schema upgrade --apply`, `memory-migrate --operation apply`, `recall run`/`activate`/`disable`/`index build`, `graph neighbours --driver nanograph`, `index set`/`unset`/`build`, `mv` and `jdex archive` without `--dry-run`, `evidence show --fetch`, `ingest --bundle` without `--audit-log`, `mount` | A temporary copy of the isolation root, with `--root` and `--cwd` rewritten into the copy (`--root ~/store` and `--root ~user/store` expanded as Python expands them). The resulting file trees are compared too. |
| Mutating, output only | `graph export` (`--out`), `jdex migrate --dry-run` (`--out`, `--staging`) | Same store, with the output paths redirected to a temporary directory and compared. |
| Not isolatable (`not-isolatable`) | `jdex migrate --apply`/`--publish`/`--rollback`, `ingest` (except `--bundle` without `--audit-log`), `store init`, `store rehost`, `auth login`/`status`/`logout` (each writes the user-level `auth.json`; `status` records the host like `login`), `jdex compliance --fleet` (git runs in every store checkout under `--checkouts`, which are never copied), any command line that cannot be parsed or contains `--` | Skipped; the report says `"rust": "skipped (mutating command, store not isolatable)"`. |

The isolation root is the outermost of the target directory, the nearest ancestor holding `atlas-mesh.json`, and the enclosing git work tree. The launcher refuses to copy the home directory, a filesystem root, a tree with more than 20000 entries or 512 MiB, a tree (isolation root or output directory) that holds or lies in the root of an excluded (`mesh_member: false`) or invalid row of a mesh listing, a linked git worktree whose `.git` file points outside the copy, or a copied repository (including `.git/modules/*` and `.git/worktrees/*`) whose effective `core.worktree` resolves outside the copy. A copied git directory's `commondir` file names the directory where git keeps its refs, objects and configuration: an absolute value inside the isolation root is rewritten to the same place in the copy, and a value that resolves outside the copy is refused, because the Rust run would commit into the live repository. In the copy (and in a copied `--out` directory), absolute symbolic links into the copied tree are re-pointed at the copy; a link that still resolves outside it is refused. Hard links are kept within the copy: each inode is copied once and its other names in the copied tree are hard-linked to that private copy, never to the live tree, so a page hard-linked to a raw payload is still read as evidence. A hard-linked file outside git directories that also has a link outside the copied tree is refused, because its copy would have a different link count; git's own object storage (for example objects hard-linked by a local clone) is exempt, because neither engine reads its link counts. An absolute `migrate --into` or `mount --target` inside the isolation root is rewritten into the copy; a `--into` that resolves outside it is refused. The contract's `structure.staging_dir`, under which `migrate` without `--into` writes and `promote` deletes, gets the same treatment: an absolute value spelled under the isolation root is rewritten in the copied contract for the Rust run and restored before the trees are compared, and a value that resolves outside the root (absolute, or relative through `..` or a link) is refused. Git hooks (`.git/hooks` and `core.hooksPath`), `core.fsmonitor` and commit signing (`commit.gpgSign`) are switched off for the Rust run, and `core.fsmonitor` and `log.showSignature` for the launcher's own snapshot git commands. With signing on, Python's commits are signed and the Rust run's are not; the comparison reads a Rust commit id as Python's when the two commits differ only by that signature (new signed parents are matched the same way). Git content filters cannot be switched off without changing what Rust stages, so a copy in which any filter driver has a non-empty `clean`, `smudge` or `process` command, in system, global, repository, worktree or included configuration or in `GIT_CONFIG_*` variables, is refused, Git LFS included: git would run that program from the copy. For the same reason a copy in which `log.showSignature` is on, in any of those scopes, is refused: `git log` and `git show` would run the signature verifier (`gpg.program`, `gpg.ssh.program`, ...) from the copy and print its output, so switching it off would change what Rust reads. A copy in which any submodule has an effective custom update command (`submodule.<name>.update = !command`, in any of those scopes) is refused too: `git submodule update` in `mount` would run that program from the copy as well as from the live tree. Git refuses such a command in `.gitmodules`. A copy from which git could start a custom SSH command (`GIT_SSH_COMMAND` or `GIT_SSH` in the environment, or an effective `core.sshCommand` in any of those scopes or in the Rust run's working directory) is refused as well: `mount`, `evidence show --fetch` and a partial clone's lazy fetch reach SSH remotes through it, so it would run from the copy as well as from the live tree. Plain `ssh` is not refused; `GIT_SSH_VARIANT` and `ssh.variant` only choose its arguments. For the same reason a copy from which git could start a custom Git proxy command for a `git://` remote is refused: a non-empty `GIT_PROXY_COMMAND`, or any `core.gitProxy` entry other than `none` in any of those scopes. Every entry counts, not only the last: `core.gitProxy` is multivalued (`command for <domain>`, first match wins), and the host git contacts depends on recorded URLs and `url.<base>.insteadOf` rewrites. Git repositories in an existing output directory (`--out`, `--staging`) get the same checks (git directory, `commondir`, `core.worktree`, filters, `log.showSignature`, submodule update, SSH and proxy commands), because the comparison runs `git status` and `git log` in each copied repository; one that fails them runs Python only. The comparison also runs them in the live store and in each live output directory, before and after the runs, and there git reads configuration that never applies to the copy: `includeIf "gitdir:..."` (or `gitdir/i:`) in user or system configuration matches the live repository's path only. So before the first snapshot, configuration is read again in every live repository as the snapshot's git reads it (same directory, repository discovery and environment), and a filter driver with a non-empty command, a custom SSH command or a custom Git proxy command there runs Python only too. Either run may create a repository (`mount` clones a submodule), so every tree is checked again right before the post-run snapshots; when one fails, no tree is snapshotted and the report's `status` is `error`, with the reason in `fs_diff.skipped`. The Rust run gets the caller's environment except for repository-local git paths (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_COMMON_DIR`, `GIT_OBJECT_DIRECTORY`, `GIT_ALTERNATE_OBJECT_DIRECTORIES`, `GIT_GRAFT_FILE`, `GIT_SHALLOW_FILE`, `GIT_CONFIG`): absolute values inside the isolation root are rebased into the copy and relative values without `..` are kept, while any other value, or `core.worktree` set through `GIT_CONFIG_PARAMETERS` or `GIT_CONFIG_COUNT`, is refused. `GIT_CEILING_DIRECTORIES` gains the copy's parent, so repository discovery never leaves the copy. An absolute `ATLAS_INDEX_ROOT` inside the isolation root is rebased into the copy and one outside it is refused. `XDG_STATE_HOME` (fleet-policy freshness records) outside the isolation root is replaced by a private temporary directory. Python's environment is never changed. Mesh scope never stats, opens or lists anything in an excluded or invalid member's root, so before its first walk of a tree the launcher reads every `atlas-mesh.json` at or above the target (or output directory), outermost first, and classifies its rows as Python does; a listing it meets while walking the tree is checked before the walk enters that directory, and a listing that is not a regular file or does not load is refused. That walk never follows a symbolic link; a link whose resolution would enter such a root, from the live tree or (for a relative link) from its place in the copy, is refused, decided one path component at a time without reading anything inside the root. Refused commands are reported as skipped.

### Parity report

Each report is one JSON object:

| Key | Meaning |
|---|---|
| `atlas_parity` | Report format version, currently `1`. |
| `command`, `argv` | The command path (for example `recall run`) and the arguments, with the user information, query and fragment of every `scheme://` URL, and of the `--source-uri` value in either form (`--source-uri VALUE`, `--source-uri=VALUE`), replaced by `***`. |
| `classification`, `reason` | `read-only`, `mutating` or `not-isolatable`, and why. |
| `mode` | `shared-tree` or `isolated`; present when the Rust run happened. |
| `status` | `match`, `diverged`, `skipped` or `error` (the binary could not start, or a tree could not be snapshotted safely after the runs). |
| `python`, `rust` | Each engine's `exit_code` and `duration_ms`, plus the `binary` path for Rust. `rust` is a string when the Rust run was skipped, for example because no binary was found. |
| `exit_code_equal`, `stdout_equal`, `stderr_equal` | Comparisons after normalising the program name (`atlas-rs` and `atlas.py`), temporary root paths and the ids of Rust commits that differ from Python's only by Python's signature. |
| `json_diff` | When both stdouts parse as JSON: `equal` and the differing key `paths`. |
| `fs_diff` | For isolated runs: per tree (`store`, and each redirected output option), the paths that differ between the two engines' results, plus each engine's change count for the store; `equal` summarises them. When a tree could not be snapshotted safely after the runs, `{"equal": false, "skipped": "<reason>"}` instead. `null` for shared-tree runs. |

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
- `scripts/atlas.py`
- `scripts/atlas_cli/__main__.py`
- `scripts/atlas_cli/experimental_rust.py`

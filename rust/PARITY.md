# atlas-rs parity matrix

`atlas-rs` is a native port of the Python Atlas CLI (`scripts/atlas.py`). The
Python CLI is the reference: for every command below, the native engine must
produce the same exit code, the same stdout (the same parsed JSON for
`--json`), the same stderr and the same changes to the store.
`scripts/test_rust_parity.py` checks this. Run
`python3 scripts/test_rust_parity.py --list` to see the cases for a command.

The reference is the v0.15.0 Python CLI, including the SGM(R) raw and JDex
work: deployment-pinned trust inputs, admission receipts and provenance,
evidence retrieval, the private ingest workspace with atomic exchange,
recall eligibility and redaction, `atlas mv` link rewriting and rollback,
and the coordinated `jdex migrate` lifecycle.

Status values:

- **native**: implemented in `atlas-rs` and covered by the parity suite.

| Command | Status | Parity cases (`ATLAS_PARITY_ONLY=`) |
| --- | --- | --- |
| `atlas --version`, `atlas --help`, usage errors | native | `version`, `help-root`, `usage-` |
| `atlas id` | native | `id-` |
| `atlas resolve` | native | `resolve-` |
| `atlas init` | native | `init-` |
| `atlas validate` | native | `validate-` (raw identity: `validate-raw-alias`) |
| `atlas compile` | native | `compile-` (raw receipts: `compile-raw-deployed`) |
| `atlas migrate` | native | `migrate-` |
| `atlas promote` | native | `promote-` |
| `atlas memory-migrate` | native | `memory-migrate-` |
| `atlas schema new` | native | `schema-new` |
| `atlas schema install` | native | `schema-install` |
| `atlas schema uninstall` | native | `schema-uninstall` |
| `atlas schema upgrade` | native | `schema-upgrade` |
| `atlas schema memory-rung` | native | `schema-memory-rung` |
| `atlas recall run` | native | `recall-grep`, `recall-bm25`, `recall-mesh`, `recall-tgrep`, `recall-raw-alias`, `mesh-default-recall` |
| `atlas recall status` | native | `recall-status` |
| `atlas recall profiles` | native | `recall-profiles` |
| `atlas recall show` | native | `recall-show` |
| `atlas recall validate` | native | `recall-validate` |
| `atlas recall activate` | native | `recall-activate` |
| `atlas recall disable` | native | `recall-disable` |
| `atlas recall index build` (deprecated alias) | native | `recall-index` |
| `atlas index set` | native | `index-set` |
| `atlas index unset` | native | `index-unset` |
| `atlas index show` | native | `index-show` |
| `atlas index status` | native | `index-status` |
| `atlas index build` | native | `index-build` |
| `atlas graph nodes` | native | `graph-nodes` |
| `atlas graph edges` | native | `graph-edges` |
| `atlas graph neighbours` | native | `graph-neighbours` |
| `atlas graph export` | native | `graph-export` |
| `atlas graph drivers` | native | `graph-drivers` |
| `atlas ingest` | native | `ingest-` (deployment grants, pinned admission command and signers, usage refusals) |
| `atlas evidence show` (default) | native | `evidence-show` |
| `atlas evidence selector` | native | `evidence-selector` |
| `atlas evidence inspect` | native | `evidence-inspect` |
| `atlas evidence verify` | native | `evidence-verify` |
| `atlas mv` | native | `mv-` (link rewriting, staging and payload guards, shared raw consumers, rollback) |
| `atlas jdex check` | native | `jdex-check` |
| `atlas jdex compliance` | native | `jdex-compliance` |
| `atlas jdex migrate` | native | `jdex-migrate` (dry run, apply, resume, publish, rollback of staged and published migrations) |
| `atlas jdex verify` | native | `jdex-verify` |
| `atlas jdex archive` | native | `jdex-archive` |
| `atlas mount` | native | `mount-` |
| `atlas store init` | native | `store-init` |
| `atlas store rehost` | native | `store-rehost` |
| `atlas auth login` | native | `auth-login` |
| `atlas auth list` | native | `auth-list` |
| `atlas auth logout` | native | `auth-logout` |
| `atlas auth status` | native | `auth-status` |

Every command path also has a `help-<command>` case that compares `--help`
output.

`scripts/atlas_optimise.py` is a separate helper and is not part of the
native port.

## Known divergences

Intentional or accepted differences between the engines. Each entry names
the command, the difference and the reason. A divergence that is not listed
here is a bug.

<!-- divergences -->
Behaviour is matched by the parity suite (`scripts/test_rust_parity.py`), by
module-level differential checks performed during the port, and by replaying
the CLI calls of the v0.15.0 Python regression suites (`test_pr84_*`,
`test_ws1_*`, `test_sgmr_raw.py`, `test_jdex_capability.py` and others)
through both engines. Remaining known
differences, all confined to error paths or optional external tools:

- **Uncaught Python exceptions.** Where the Python CLI crashes with a
  traceback (for example unreadable files, invalid UTF-8 in a strictly-read
  page, `jdex check --now garbage`), `atlas-rs` prints a one-line
  `Error: <message>` (or a `Traceback (most recent call last):` header plus
  `Type: message`) and exits 1. In a few such cases the Rust port skips the
  offending item instead of aborting.
- **Third-party error wording.** PyYAML parse errors (location lines), Python
  `json.JSONDecodeError` text for some truncated documents, and a few rare
  `jsonschema` message variants are approximated; exit codes and JSON keys
  are the same.
- **Program name.** Usage text names the binary (`atlas-rs`) instead of
  `atlas.py`; the parity suite normalises this.
- **Volatile values.** Recall index generation ids, `built_at` stamps, lock
  ids and owner tokens, temporary-file and private ingest workspace names,
  and JDex migration ids are random or time-based in both engines, so they
  differ run to run. For `refs/atlas-lock/migration`, the suite compares
  the target type and content, normalising the lease expiry, random reason
  token and only the shared plan's exact ULID. The holder and digest must
  match exactly, as must every other remote ref name and object id.
- **SQLite build.** `atlas-rs` uses the SQLite bundled with `rusqlite`
  (FTS5 enabled) rather than the interpreter's SQLite. Index schemas, rows
  and bm25 ranking are identical for the same SQL.
- **Unicode tables.** Case folding and general-category lookups come from
  Rust's Unicode tables, which may differ from Python 3.13 on rare
  characters.
- **Optional external tools.** `rg`, `tgrep`, `nanograph`, `gh`, `git-lfs`,
  `ssh-keygen` and the external admission CLI are invoked exactly as the
  Python CLI invokes them; when they are absent both engines take the same
  fallback path. An optional, unshipped external JDex checker script is
  still run with `python3` when one is configured; the built-in JDex rules
  are native.
- **YAML merge keys.** `<<` handling follows PyYAML 6.0.5, the floor in
  `scripts/requirements.txt`: a merge key that repeats in one mapping keeps
  its last value, and a key node already merged through one alias is not
  merged again through another. A Python CLI running an older PyYAML can
  resolve such documents differently.
- **Malformed YAML edge cases.** `atlas mv` rewrites `path` values in
  `redirects.yaml` / frontmatter textually; anchored, tagged or aliased
  `path` values and non-ASCII block scalars are handled approximately.
  Non-string YAML mapping keys in frontmatter are stringified.
- **Symlinked paths.** A symlink whose target is missing is not followed by
  path resolution (Python's `Path.resolve()` follows it lexically).
- **Home directories.** `~` and `~name` expand as `os.path.expanduser` does
  on Linux and macOS (`$HOME`, then the password database). Elsewhere only
  `~` and `~/...` are expanded, from `HOME` or `USERPROFILE`.
- **Large integers / NaN.** Integers beyond 64 bits are read as floats, and
  `NaN`/`Infinity` literals in JSON files are rejected rather than accepted.
<!-- /divergences -->

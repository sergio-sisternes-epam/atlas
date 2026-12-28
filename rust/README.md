# atlas-rs

`atlas-rs` is an experimental native port of the Atlas CLI. The Python CLI
(`scripts/atlas.py`) stays the default and the reference: `atlas-rs` accepts
the same commands, options and arguments and must produce the same exit
codes, output and store changes. `PARITY.md` tracks the status of every
command.

The crate version in `Cargo.toml` always equals the package version in
`apm.yml`; `scripts/release_readiness.py` fails if they differ.

## Build

You need a Rust toolchain (1.89 or newer, edition 2024). SQLite is compiled
from the bundled sources, so a C compiler is also needed.

```bash
cargo build --manifest-path rust/Cargo.toml            # rust/target/debug/atlas-rs
cargo build --manifest-path rust/Cargo.toml --release  # rust/target/release/atlas-rs
rust/target/release/atlas-rs --version
```

## Test

```bash
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace
```

## Run it through the Python launcher

`scripts/atlas.py` and `python3 -m atlas_cli` select the engine from the
environment. With neither selector set, they run the Python CLI as before.

| Variable | Values | Effect |
| --- | --- | --- |
| `ATLAS_CLI_ENGINE` | `python` (default), `rust`, `parallel` | Engine to run. Wins over `ATLAS_EXPERIMENTAL_RUST`. |
| `ATLAS_EXPERIMENTAL_RUST` | `1`/`true`/`rust`, `parallel`, `0`/`python` | Shorthand selector. |
| `ATLAS_RUST_BIN` | path | Explicit binary to use (relative paths resolve against the current directory). An invalid override never falls back to another binary. |
| `ATLAS_PARALLEL_DIFF_LOG` | path | In `parallel` mode, append parity reports here as JSON Lines instead of writing them to stderr. |

Without an override, the launcher checks the local release build, local debug
build, cache for the package's version, then `atlas-rs` on `PATH`. Only the
`PATH` binary is checked with `--version`: if it does not report
`atlas, version <version>` for the Atlas package version, either engine exits
`2` with a matching install command and an `ATLAS_RUST_BIN` override hint.
Local builds and explicit overrides are not version-checked.

- **`rust`** replaces the Python process with the binary; arguments, stdin,
  stdout, stderr and the exit code pass through. No binary: exit `2` with a
  message that names the install and source-build commands.
- **`parallel`** runs both engines. Python's stdout, stderr and exit code are
  the result; a one-line `atlas-parity: {...}` JSON report follows on stderr
  (or goes to `ATLAS_PARALLEL_DIFF_LOG`); its `argv` masks the user
  information, query and fragment of URLs and of the `--source-uri` value.
  Read-only commands run both engines on the same tree, except where git may
  run: read-only commands still start git (`mv --dry-run` and
  `jdex archive --dry-run` check for a dirty tree), and git runs a
  repository's `core.fsmonitor` hook and `clean`/`process` filters from the
  tree it works in, so a read-only command on a store in a git work tree or
  mesh project, or with a git location variable such as `GIT_DIR` set, is
  isolated like a mutating one and those programs run for Python only (when
  the store is not isolatable, Python runs alone and the report says
  `"rust": "skipped (read-only command may run git, store not isolatable)"`).
  Mutating commands
  run Rust on a temporary copy of the store (or its project or git work
  tree), which keeps its hard-link groups inside the copy, with
  `--root`/`--cwd` rewritten (`--root ~/store` expanded as Python expands it),
  and compare the resulting file trees as well; the Rust run's repository-local
  git paths (`GIT_DIR`, `GIT_INDEX_FILE`, ...), an absolute `--into`,
  `mount --target` or contract `structure.staging_dir`, a copied git
  directory's absolute `commondir`, and `ATLAS_INDEX_ROOT` are rebased into
  the copy, and git repository discovery stops at the copy.
  Commands that push, write credentials (`auth login`/`status`/`logout`) or
  call external services run Python only, and so does
  `jdex compliance --fleet` (its store checkouts under `--checkouts` are never
  copied, so git would run in them for both engines), and so do commands whose copy would
  keep a symbolic link, hard link, git variable, `core.worktree`,
  `commondir`, `--into`, `structure.staging_dir` or `ATLAS_INDEX_ROOT`
  leading out of it, or a git content filter (`clean`/`smudge`/`process`,
  Git LFS included), custom submodule update command
  (`submodule.<name>.update=!...`), custom SSH command (`GIT_SSH_COMMAND`,
  `GIT_SSH`, `core.sshCommand`), custom Git proxy command
  (`GIT_PROXY_COMMAND`, `core.gitProxy`) or `log.showSignature` (signature
  verification) that git would run from it (git repositories in an existing
  `--out` or `--staging` directory get the same checks, and so do the live
  store and output repositories that the comparison snapshots, read as git
  reads them there: configuration included only for a live path, such as
  `includeIf "gitdir:..."`, never applies to the copy), and so do commands
  whose copied tree (store, project or output directory) would hold the root
  of an excluded (`mesh_member: false`) or invalid mesh row, which mesh scope
  never reads, or a symbolic link into one;
  the report says
  `"rust": "skipped (mutating command, store not isolatable)"`.

The implementation and its full classification table are in
`scripts/atlas_cli/experimental_rust.py`.

## Parity suite

`scripts/test_rust_parity.py` runs each case with `python3 scripts/atlas.py`
and with the binary, each on a freshly restored copy of the same fixture
workspace at the same absolute path, and compares:

- exit codes;
- stdout (parsed JSON, key order included, for `--json` cases);
- stderr (exact, or "both empty / both non-empty" where the case says so);
- the resulting file tree (relative paths and bytes).

Before comparing, it reads `atlas-rs` as `atlas.py` in usage text and
replaces the workspace path, wall-clock timestamps, index generation ids and
timing values with placeholders. Git internals are compared as branch, tree,
commit list and status rather than as raw `.git/` files. The module
docstring lists every normalisation and exclusion.

```bash
python3 scripts/test_rust_parity.py -v                       # all cases
python3 scripts/test_rust_parity.py --list                   # case id, setup, arguments
ATLAS_PARITY_ONLY=recall-,index- python3 scripts/test_rust_parity.py -v
python3 scripts/test_rust_parity.py --python-smoke           # Python side only
ATLAS_REQUIRE_RUST_PARITY=1 python3 -m pytest scripts/test_rust_parity.py -v
```

Without a binary every parity case is skipped, so `scripts/run_tests.py`
passes on machines without Rust. `ATLAS_REQUIRE_RUST_PARITY=1`, which CI
sets, turns the skip into a failure. The launcher tests in the same file use
a small fake engine and run without a binary.

To add a case, add a `C("<case-id>", *args, setup="<setup>")` row to the
matching table. Setups are fixture workspaces built once per run from
`fixtures/` and `scripts/v015_testlib.py`; arguments may use `{ws}`,
`{store}` and setup-specific placeholders.

## CI

`.github/workflows/rust-ci.yml` runs on pull requests and pushes to `main`:
`cargo fmt`, `cargo clippy -D warnings`, `cargo test`, and a release build
followed by the parity suite with `ATLAS_REQUIRE_RUST_PARITY=1`.

## Release

`.github/workflows/rust-release.yml` runs on `v*` tags (alongside the package
release) and `rust-v*` tags (binary-only pre-releases), or by manual dispatch
run from that tag (the `tag` input must name the tag the run was started
from, and the tag must still point at the run's commit, because the build
provenance names the run's ref and commit as its source; every build checks
out exactly that commit). It checks that the tag version equals `Cargo.toml`
and the release surfaces, then builds:

| Target | Runner | Toolchain | Archive |
| --- | --- | --- | --- |
| `x86_64-unknown-linux-musl` | `ubuntu-latest` | `cargo zigbuild` | `atlas-rs-<version>-x86_64-unknown-linux-musl.tar.gz` |
| `aarch64-unknown-linux-musl` | `ubuntu-latest` | `cargo zigbuild` | `atlas-rs-<version>-aarch64-unknown-linux-musl.tar.gz` |
| `aarch64-apple-darwin` | `macos-15` | `cargo build` | `atlas-rs-<version>-aarch64-apple-darwin.tar.gz` |
| `x86_64-pc-windows-msvc` | `windows-latest` | `cargo build` | `atlas-rs-<version>-x86_64-pc-windows-msvc.zip` |

The musl builds use `cargo-zigbuild`, with Zig as the C compiler and linker,
so the bundled SQLite C code cross-compiles to static binaries without a
Docker image or system cross toolchain. `ziglang` and `cargo-zigbuild` are
installed with `pip --require-hashes` from
`scripts/requirements-rust-release.txt`.

Each archive contains `atlas-rs-<version>-<target>/` with the binary,
`LICENSE` and `NOTICE`. The publish job then:

1. writes `SHA256SUMS` and `binary-manifest.json`
   (`{"version", "tag", "targets": {"<target>": {"file", "sha256"}}}`);
2. creates a build-provenance attestation for every archive and the manifest
   with `actions/attest-build-provenance`;
3. uploads everything to the GitHub Release for the tag, creating a
   pre-release for `rust-v*` tags.

Only the publish job has `contents: write`, `id-token: write` and
`attestations: write`; the workflow default is `contents: read`. Every
third-party action is pinned to a full commit SHA.

### Install and verify a release binary

```bash
python3 scripts/install_rust_binary.py
python3 scripts/install_rust_binary.py --verify-attestation
python3 scripts/install_rust_binary.py --tag rust-v<version> --target aarch64-apple-darwin --dest ./bin
python3 scripts/install_rust_binary.py --version <version> --dry-run
```

Without arguments the installer uses the Atlas package version. By default it
installs to `$XDG_CACHE_HOME/atlas/bin/<version>/atlas-rs` (fallback `~/.cache`)
on Unix or `%LOCALAPPDATA%\atlas\bin\<version>\atlas-rs.exe` (fallback
`~/AppData/Local`) on Windows. Use `--version` or `--tag` for another release
or `--dest` for another directory.

The installer detects the target, downloads the archive and `SHA256SUMS`
over `https://` (it follows a redirect only to another `https://` URL),
refuses a checksum mismatch, extracts only the binary and prints the
`ATLAS_RUST_BIN` and `ATLAS_CLI_ENGINE` settings to use. With
`--verify-attestation` it also runs
`gh attestation verify <archive> --repo <repo>`. To verify by hand:

```bash
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify atlas-rs-<version>-<target>.tar.gz --repo sergio-sisternes-epam/atlas
```

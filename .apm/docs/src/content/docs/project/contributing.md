---
title: Contributing
description: How to set up, validate and propose changes to Atlas, and how to work on this documentation site under .apm/docs.
---

Atlas welcomes issues and pull requests. This page summarises the
repository's `CONTRIBUTING.md` and documents the documentation site itself.

## Issues and pull requests

- Use the issue templates in `.github/ISSUE_TEMPLATE/` for bugs and feature
  requests. Report vulnerabilities through a
  [private security advisory](https://github.com/sergio-sisternes-epam/atlas/security/advisories/new),
  never a public issue.
- External substantive work needs a linked issue first.
- A human must approve the scope before an agent implements a change (except
  maintainer-authored small docs or maintenance). The pull request author owns
  any agent-generated diff.

## Local setup and validation

Use Python 3.10 or newer and APM CLI 0.30.0 or newer:

```bash
python3 -m pip install -r scripts/requirements.txt
apm marketplace add sergio-sisternes-epam/atlas-marketplace --name atlas
```

Validate every change with the repository test suite and the release-surface
check:

```bash
python3 scripts/run_tests.py
python3 scripts/release_readiness.py
```

Skill evals are Vally specs in `.apm/evals/`. `scripts/test_vally_evals.py`
checks their structure without the `vally` binary; lint them locally with:

```bash
vally lint --strict -e .apm/evals/triggers.eval.yaml
vally lint --strict -e .apm/evals/behavior.eval.yaml
```

Do not run live `vally eval` trials in CI.

## What CI checks

The **Atlas CI** workflow runs on every pull request:

| Job | What it proves |
| --- | --- |
| Python tests | `scripts/run_tests.py` and the release-version surfaces. |
| APM package integrity | `apm audit --no-policy --no-drift` over the committed primitives. |
| Consumer install | Installs the checked-out package into a disposable consumer for the `agent-skills` target and the stable multi-runtime set and asserts `.agents/skills/atlas/SKILL.md` is present. It fails if the installed skill contains `site/`, if any `*.eval.yaml` file or `evals` path was installed, or if any `astro.config.*`, `content.config.ts` or `src/content/docs` path was installed; then it runs `apm audit --ci --no-policy --no-fail-fast`. It checks nothing else; in particular it does not assert that the review skills are absent, and `apm.yml` lists `.apm/skills/code-review/` and `.apm/skills/panel-review/` under `includes`. |
| No site/ on main (docs-branch guard) | The default branch is `main`, no `site/` or `DOCS_BRANCH*` files are tracked, and `docs-site.yml` stays a stub. |
| Release readiness decision | Records `pr-validated` or `blocked` from the jobs above. |

The **APM package integrity** and **Consumer install** jobs run for pull
requests from branches of this repository, pushes to `main`, workflow calls
and manual dispatches from `main`; they are skipped for pull requests from
forks.

The separate **Rust CLI CI** workflow (`.github/workflows/rust-ci.yml`) runs
on every pull request and push to `main` with `contents: read`:

| Job | What it proves |
| --- | --- |
| Rust fmt | `cargo fmt --all -- --check`. |
| Rust clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings`. |
| Rust minimum version | `cargo check --workspace --all-targets --locked` with the toolchain named by `rust-version` in `rust/Cargo.toml`. |
| Rust tests | `cargo test --workspace --locked`. |
| Rust build (*target*) | Each release target (Linux musl x86_64/aarch64 via `cargo zigbuild`, macOS aarch64, Windows x86_64): a `--release --locked` build, clippy with `-D warnings` on the native macOS and Windows runners, and `atlas-rs --version` where the binary runs. |
| Python-vs-Rust parity | A release build reports the manifest version, then `scripts/test_rust_parity.py` runs with `ATLAS_REQUIRE_RUST_PARITY=1`, so a missing binary fails instead of skipping. |

## The native Rust CLI

`rust/` holds `atlas-rs`, an experimental native port of the Python CLI.
`rust/README.md` covers the crate in detail and `rust/PARITY.md` tracks the
status of every command. The Python CLI stays the default; see
[Install](/atlas/getting-started/install/#optional-the-experimental-native-cli)
for the engine selector.

### Build and test

```bash
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace
cargo build --manifest-path rust/Cargo.toml --release
```

The crate version in `rust/Cargo.toml` is a release surface:
`scripts/release_readiness.py` fails unless it equals the package version.

### Parity suite

`scripts/test_rust_parity.py` runs `python3 scripts/atlas.py` and the binary
one after the other, each on a freshly restored, identical copy of the same
fixture store, and
asserts the same exit code, the same stdout (parsed JSON for `--json`), the
same stderr and the same resulting file tree. Before comparing it replaces
the program name and the temporary root path, and it ignores a short,
documented list of volatile values such as generation timestamps. It also
tests the engine selector itself.

```bash
python3 scripts/test_rust_parity.py --list                       # every case id
ATLAS_PARITY_ONLY=recall,index python3 scripts/test_rust_parity.py -v
ATLAS_REQUIRE_RUST_PARITY=1 python3 -m pytest scripts/test_rust_parity.py -v
```

| Setting | Effect |
| --- | --- |
| `ATLAS_RUST_BIN` | Binary under test. Default: the release build, then the debug build, then the package version's cache, then `atlas-rs` on `PATH` if its version matches. |
| `ATLAS_PARITY_ONLY` | Comma-separated substrings; only case ids that contain one of them run. |
| `ATLAS_REQUIRE_RUST_PARITY=1` | Fail, rather than skip, when no binary is found. |
| `--python-smoke` | Run only the Python side of every case, to check the fixtures and case table without a binary. |

Without a binary the parity cases skip, so `scripts/run_tests.py` stays green
on machines without a Rust toolchain. To add a case, add a row to the case
tables: a case id, a setup (fixture store) name, the arguments, and any
stderr or environment options.

### Release workflow and artefacts

The **Release atlas-rs** workflow (`.github/workflows/rust-release.yml`) runs
on `v*` and `rust-v*` tags, or by manual dispatch run from the tag it
rebuilds: build provenance names the run's ref and commit as the source, so
the workflow refuses a dispatch from any other ref, or a tag that has moved
since the run started, and builds exactly that commit. It refuses a tag
whose version differs from `rust/Cargo.toml`, then builds four targets:

| Target | Runner | Archive |
| --- | --- | --- |
| `x86_64-unknown-linux-musl` | Linux, `cargo zigbuild` | `.tar.gz` |
| `aarch64-unknown-linux-musl` | Linux, `cargo zigbuild` | `.tar.gz` |
| `aarch64-apple-darwin` | macOS (Apple silicon) | `.tar.gz` |
| `x86_64-pc-windows-msvc` | Windows | `.zip` |

The Linux binaries are static. `cargo-zigbuild` and the Zig toolchain it uses
to cross-compile the bundled SQLite C code come from hash-pinned wheels in
`scripts/requirements-rust-release.txt`. Each archive holds the binary,
`LICENSE` and `NOTICE`.

The publish job writes `SHA256SUMS` and `binary-manifest.json`, creates a
build-provenance attestation for every archive and the manifest, and uploads
them to the GitHub Release: to the release that the main release workflow
creates for a `v*` tag, or to a new pre-release for a `rust-v*` tag. Only the
publish job has `contents: write`, `id-token: write` and
`attestations: write`; every other job has `contents: read`. Every
third-party action is pinned to a full commit SHA.
`scripts/install_rust_binary.py` downloads and verifies these artefacts.

## The documentation site

This site is an [Astro](https://astro.build/) +
[Starlight](https://starlight.astro.build/) project.

### Why it lives in `.apm/docs`

APM installs a root-`SKILL.md` package by copying its **whole tree** into the
consumer, except `.apm/`, and it has no ignore file. Anything placed in
`docs/` or `site/` would therefore ship to every consumer. `.apm/docs/` uses
the same mechanism that keeps `.apm/evals/` out of consumer installs, and
three guards make sure it stays that way:

1. The **Consumer install** CI job fails if any `astro.config.*`,
   `content.config.ts` or `src/content/docs` path appears in a consumer
   install. It does not run for pull requests from forks.
2. The **Atlas docs (Astro)** workflow's first step fails if any tracked
   `astro.config.*`, `content.config.ts` or `src/content/docs/**` path lies
   outside `.apm/docs/`.
3. `scripts/test_ci_activation.py` asserts both of the above, plus the
   `.apm/docs/ export-ignore` line in `.gitattributes`, as part of the
   Python test suite.

The `docs-site.yml` workflow stays the dispatch-only stub that the
docs-branch guard requires; this site does not use the `site/` directory or
the orphan `docs` branch.

### Run it locally

You need Node.js 22.23.4 or newer and npm. `.apm/docs/.nvmrc` selects Node.js 22.

```bash
cd .apm/docs
npm ci
npm run dev          # local development server; open the /atlas/ path it prints
```

| Script | What it does |
| --- | --- |
| `npm run dev` | Development server with hot reload. |
| `npm run check` | `astro check` (types and content schema), then the source checks: brand tokens, sanitisation and banned domains. |
| `npm run build` | Production build (the Starlight links validator fails on any broken internal link), then the output checks: every internal link and `#anchor` resolves, sanitisation, banned domains. |
| `npm run preview` | Serve the built `dist/`. |
| `npm run test:scripts` | Unit tests for the check scripts and the versioning logic. |
| `npm run build:snapshots` | After `build`, rebuild each older version from its release tag into `dist/<version>/`. |

`node_modules/`, `dist/` and `.astro/` are ignored both by `.apm/docs/.gitignore`
and by anchored entries in the root `.gitignore`.

### Writing rules

- **Ground everything.** Every command, option, field, diagnostic code and
  exit code must come from the repository: `SKILL.md`, `references/`,
  `scripts/atlas_cli/` and `CHANGELOG.md`. Run the CLI's `--help` rather than
  guessing. End each page with a `## Sources` section.
- **British English**, plain and precise.
- **Synthetic data only.** No real IP addresses, tokens, secrets, personal
  e-mail addresses or home-directory paths; use `example.org` and
  `example-org` identifiers. `npm run check` and `npm run build` enforce this.
- **Brand tokens only.** Styles reference the Atlas design tokens in
  `src/styles/atlas-tokens.css` (a hash-locked copy of the atlas-style
  tokens); raw colour values in CSS or components fail `check:source`.
- **Describe today's behaviour.** Do not announce features by release ("new
  in", "added in", "since"). Version history belongs in the
  [Changelog](/atlas/project/changelog/) and
  [Upgrade a store](/atlas/guides/upgrade-a-store/).
- **Absolute internal links** with the base and a trailing slash, for example
  `/atlas/concepts/jdex/`.
- **Avoid APM primitive suffixes.** Do not name a page `*.agent.md`,
  `*.instructions.md`, `*.context.md`, `*.memory.md` or `*.prompt.md`.

### Building and publishing in CI

The **Atlas docs (Astro)** workflow (`.github/workflows/docs.yml`) runs on
pull requests and pushes to `main` that touch `.apm/docs/**` or the workflow
file itself, and on manual dispatch: it installs with `npm ci`, runs
`test:scripts`, `check` and `build`, and uploads the built site as a preview
artefact on pull requests. It has `contents: read`
only. The deploy job is opt-in: it runs only on a manual dispatch from `main`
with `publish` set **and** the repository variable `ATLAS_DOCS_PUBLISH` set to
`true`, and only that job receives `pages: write` and `id-token: write`.

### Versioned documentation

`/atlas/` always serves the latest documentation, built from `main`. Each
older release is a **snapshot** served from `/atlas/<version>/` (for example
`/atlas/v0.15/`), and the version menu in the top bar switches between them.

- **One manifest.** `.apm/docs/public/versions.json` lists every published
  version: `label`, `version` (such as `v0.15`), `path` and `latest`. The
  latest entry uses `/atlas/` and has no `ref`; every older entry uses
  `/atlas/<version>/` and a release tag `ref` (such as `v0.15.0`).
  `npm run check` validates it, and the version menu on every published version
  reads the latest copy, so older snapshots also list newer releases.
- **Three build variables.** `astro.config.mjs` reads `DOCS_BASE` (default
  `/atlas/`), `DOCS_VERSION` (default `v0.15`) and `DOCS_IS_LATEST` (default
  `true`); the defaults live in `src/lib/versioning.mjs`. A build with `DOCS_IS_LATEST=false` shows a banner saying that the
  reader is viewing an older version, with a link to the latest docs. Content
  links stay written as `/atlas/...`; snapshot builds rewrite them to their
  own base.
- **A separate draft notice.** While the latest docs describe an untagged
  release, `DOCS_DRAFT_RELEASE` (default in `src/lib/versioning.mjs`; empty
  since `v0.15.0` was tagged) makes the latest build show a small draft notice,
  such as `v0.15.1 draft` (`src/components/DraftNotice.astro`). It is
  independent of the older-version banner: snapshot builds never show it, and
  an empty value turns it off. The value must belong to `DOCS_VERSION`.
- **No copied Markdown.** `npm run build:snapshots` checks out each older
  entry's tag in a temporary Git worktree, builds its `.apm/docs` with that
  entry's base, and copies the result into `dist/<version>/`. The workflow
  runs it after the latest build, with full history so that tags are
  available. Permissions and the publish gate stay the same.

To cut a release, move the old latest entry into a snapshot entry and add the
new latest. For example, when v0.16 ships:

```json
[
  { "label": "v0.16 (latest)", "version": "v0.16", "path": "/atlas/", "latest": true },
  { "label": "v0.15", "version": "v0.15", "path": "/atlas/v0.15/", "latest": false, "ref": "v0.15.0" }
]
```

Release checklist for the documentation site:

1. Before tagging a release, set the `DOCS_DRAFT_RELEASE` default in
   `src/lib/versioning.mjs` to `''` so the tagged sources (and the snapshot
   later built from them) carry no draft notice.
2. Make sure the release tag contains `.apm/docs/astro.config.mjs`;
   `npm run build:snapshots` fails for a tag without the site.
3. When the next line starts, update the manifest as above and the
   `DOCS_VERSION` default in `src/lib/versioning.mjs`; `npm run test:scripts`
   and `npm run check` fail until it matches the latest entry. Update the
   default-version assertions in `scripts/checks.test.mjs`, which hard-code
   the current line (`v0.15`), and set `DOCS_DRAFT_RELEASE` to the next
   untagged release if the latest docs describe one.

## Sources

`CONTRIBUTING.md`, `.github/workflows/ci.yml`, `.github/workflows/docs.yml`,
`.github/workflows/docs-site.yml`, `.gitattributes`, `.gitignore`,
`.apm/docs/package.json`, `.apm/docs/public/versions.json`,
`.apm/docs/src/lib/versioning.mjs`, `.apm/docs/scripts/build-snapshots.mjs`,
`.apm/docs/scripts/checks.test.mjs`, `.apm/docs/src/components/DraftNotice.astro`,
`apm.yml`, `scripts/test_ci_activation.py`,
`scripts/test_vally_evals.py`, `.github/workflows/rust-ci.yml`,
`.github/workflows/rust-release.yml`, `scripts/test_rust_parity.py`,
`scripts/install_rust_binary.py`, `scripts/requirements-rust-release.txt`,
`scripts/release_readiness.py`, `rust/README.md`, `rust/PARITY.md`

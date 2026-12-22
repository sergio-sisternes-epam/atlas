---
title: Add a CI compile gate
description: Install the shipped GitHub Actions gate that runs an unfocused atlas compile on every pull request and push, with a pinned CLI and retained JSON evidence.
---

A store's merge gate is one job that runs `atlas compile --root <root> --json` on the whole store and fails the check on exit 2. Atlas ships two equivalent GitHub Actions adapters and one reusable workflow:

| File | Use |
| --- | --- |
| `references/ci/github-actions.caller.yml` | Preferred. A thin caller of the reusable workflow, for when your repository may call workflows in the Atlas repository. |
| `references/ci/github-actions.compile.yml` | Self-contained fallback. Copy it in as `.github/workflows/atlas-compile.yml`. |
| `.github/workflows/atlas-compile.yml` | The reusable `workflow_call` implementation in the Atlas repository. Not Atlas product CI. |

An agent installs or repairs the gate through the `ci` path (`references/paths/ci.md`). The steps below do the same by hand. For what compile checks, read [Compile and recall](/atlas/concepts/compile-and-recall/).

## Step 1: Find the store root

The root is the folder that holds **exactly one** of `SCHEMA.json` or `CONTRACT.json`:

- **Dedicated store.** The store is its own repository, so the root is `.`.
- **Embedded store.** The root is the contract file's parent folder.

Both adapters fail closed when the root holds neither file or both:

```text
Atlas root must contain exactly one of SCHEMA.json or CONTRACT.json (found 0)
```

## Step 2a: Call the reusable workflow (preferred)

Copy `references/ci/github-actions.caller.yml` to `.github/workflows/atlas-compile.yml` in the store repository:

```yaml
# Preferred mount workflow when the Atlas repository grants reusable-workflow access.
name: Atlas compile

on:
  pull_request:
  push:
  workflow_dispatch:

permissions:
  contents: read

jobs:
  compile:
    uses: sergio-sisternes-epam/atlas/.github/workflows/atlas-compile.yml@v0.14.2
    with:
      root: .
      atlas_ref: v0.14.2
    secrets:
      ATLAS_CLI_TOKEN: ${{ secrets.ATLAS_CLI_TOKEN }}
```

Reusable workflow inputs:

| Option | Value | Default | Meaning |
| --- | --- | --- | --- |
| `root` | path | `.` | Parent of `SCHEMA.json` or `CONTRACT.json` in the caller repository. |
| `atlas_ref` | tag or 40-character SHA | `v0.14.2` | Immutable Atlas CLI ref. |
| `atlas_repo` | `owner/repo` | `sergio-sisternes-epam/atlas` | Repository that contains `scripts/atlas.py`. |
| `ATLAS_CLI_TOKEN` (secret) | token | `github.token` | Read-only contents token. Needed only when `atlas_repo` is private. |

Keep the `@v0.14.2` on the `uses:` line and the `atlas_ref` value in step with each other when you upgrade.

## Step 2b: Copy in the self-contained workflow (fallback)

Copy `references/ci/github-actions.compile.yml` to `.github/workflows/atlas-compile.yml`. Then set `ATLAS_ROOT` for embedded stores and pin `ATLAS_REF`:

```yaml
# Copy to an Atlas mount as .github/workflows/atlas-compile.yml.
# Set ATLAS_ROOT for embedded stores and pin ATLAS_REF to an Atlas tag or SHA.
name: Atlas compile

on:
  pull_request:
  push:
  workflow_dispatch:

permissions:
  contents: read

jobs:
  compile:
    runs-on: ubuntu-latest
    env:
      ATLAS_ROOT: .
      ATLAS_REF: v0.14.2
      ATLAS_REPO: sergio-sisternes-epam/atlas
    steps:
      - name: Checkout mount
        uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4

      - name: Require Atlas root
        env:
          ROOT: ${{ env.ATLAS_ROOT }}
        run: |
          count=0
          if [ -f "$ROOT/SCHEMA.json" ]; then
            count=$((count + 1))
          fi
          if [ -f "$ROOT/CONTRACT.json" ]; then
            count=$((count + 1))
          fi
          if [ "$count" -ne 1 ]; then
            echo "Atlas root must contain exactly one of SCHEMA.json or CONTRACT.json (found $count)" >&2
            exit 2
          fi

      - name: Set up Python
        uses: actions/setup-python@a26af69be951a213d495a4c3e4e4022e16d87065 # v5
        with:
          python-version: "3.12"

      - name: Acquire pinned Atlas CLI
        env:
          ATLAS_TOKEN: ${{ secrets.ATLAS_CLI_TOKEN || github.token }}
        run: |
          case "$ATLAS_REF" in
            refs/tags/*)
              ATLAS_REF="${ATLAS_REF#refs/tags/}"
              ;;
            refs/*)
              echo "ATLAS_REF must be a tag or 40-character commit SHA" >&2
              exit 2
              ;;
          esac
          case "$ATLAS_REF" in
            main|master|"")
              echo "ATLAS_REF must be a tag or 40-character commit SHA" >&2
              exit 2
              ;;
          esac
          archive_ref="$(python3 -c 'import os, urllib.parse; print(urllib.parse.quote(os.environ["ATLAS_REF"], safe=""))')"
          if ! [[ "$ATLAS_REF" =~ ^[0-9a-fA-F]{40}$ ]]; then
            curl --fail --location --silent --show-error \
              --header "Authorization: Bearer $ATLAS_TOKEN" \
              --header "X-GitHub-Api-Version: 2022-11-28" \
              "https://api.github.com/repos/$ATLAS_REPO/git/ref/tags/$archive_ref" \
              --output /dev/null
          fi
          cli_dir="$(mktemp -d "$RUNNER_TEMP/atlas-cli.XXXXXX")"
          archive="$(mktemp "$RUNNER_TEMP/atlas-cli.XXXXXX")"
          curl --fail --location --silent --show-error \
            --header "Authorization: Bearer $ATLAS_TOKEN" \
            --header "X-GitHub-Api-Version: 2022-11-28" \
            "https://api.github.com/repos/$ATLAS_REPO/tarball/$archive_ref" \
            --output "$archive"
          tar -xzf "$archive" --strip-components=1 --directory "$cli_dir"
          echo "ATLAS_CLI=$cli_dir" >> "$GITHUB_ENV"

      - name: Install Atlas CLI dependencies
        run: python3 -m pip install -r "$ATLAS_CLI/scripts/requirements-ci.txt"

      - name: Compile Atlas
        id: atlas
        env:
          ROOT: ${{ env.ATLAS_ROOT }}
        run: |
          set +e
          python3 "$ATLAS_CLI/scripts/atlas.py" compile \
            --root "$ROOT" --json > atlas-compile.json
          status=$?
          set -e
          python3 -m json.tool atlas-compile.json >/dev/null
          cat atlas-compile.json
          echo "compile_exit=$status" >> "$GITHUB_OUTPUT"
          if [ "$status" -ge 2 ]; then
            exit "$status"
          fi
          if [ "$status" -eq 1 ]; then
            echo "::warning::Atlas compile completed with warnings"
          fi

      - name: Upload compile evidence
        if: always()
        uses: actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02 # v4
        with:
          name: atlas-compile-json
          path: atlas-compile.json
          if-no-files-found: warn
```

## Step 3: Understand the pinned CLI

The CLI always comes from an immutable ref:

- **Accepted refs.** A full 40-character commit SHA is used as is. Any other value is treated as a tag, and `refs/tags/` is stripped.
- **Tag check.** The tag must exist in `ATLAS_REPO`; the API lookup fails the job if it does not.
- **Refused refs.** `main`, `master`, an empty value and other `refs/*` values fail with `ATLAS_REF must be a tag or 40-character commit SHA` (exit 2).
- **Download location.** The tarball is unpacked under `$RUNNER_TEMP`, never inside the store being compiled.

Dependencies install from the exact lock shipped with that CLI, `scripts/requirements-ci.txt`:

```text
attrs==26.1.0
click==8.1.8
jsonschema==4.25.1
PyYAML==6.0.2
jsonschema-specifications==2025.9.1
referencing==0.36.2
rpds-py==0.27.1
typing-extensions==4.15.0
```

Any failure to fetch or install fails the job. The gate is never skipped.

## Step 4: Read the result

| Compile exit | Job result | Summary line |
| --- | --- | --- |
| 0 | pass | `ok — no issues`, `ok — informational findings only`, or `ok — non-blocking external dependency warnings only` |
| 1 | pass, with a `::warning::Atlas compile completed with warnings` annotation | `ok — warnings only` |
| 2 or abnormal | fail | `FAIL — critical issues present` |

The JSON is printed in the log and uploaded as the `atlas-compile-json` artefact, even when the job fails. Its top-level keys are:

```text
root, ok, critical, warnings, info, staging_dir, staging_count, type, path,
page_count, pages, mesh, recall_index, dry_run, memory_rung
```

Stores that opt into contract capabilities also get `capabilities`, `policy`, `jdex`, `raw` and `eligibility` blocks. Each finding has `id`, `path`, `msg` and `severity`. Coded findings (upper-case codes such as `RAW-*` and `JDEX-*`) add `code`, `blocking` and `store_key`. See [Diagnostics](/atlas/reference/diagnostics/) and [Exit codes](/atlas/reference/exit-codes/).

A non-empty `staging/` is a critical `no_answerable_in_staging` finding, so a pull request that leaves staged drafts fails the gate.

## Step 5: Keep the gate canonical

The `ci` path grades a setup as `missing`, `partial`, `incorrect` or `correct`. A setup is `incorrect` if any of these apply:

- **Focused compile.** The merge gate uses `--path` or `--type`.
- **Swallowed failures.** `continue-on-error: true` is set on compile, or exit 2 is remapped to success.
- **Floating CLI.** The CLI comes from `main`, `master` or another branch.
- **Wrong location.** The CLI is acquired inside the compiled store.
- **Missing root check.** A missing contract file, or both contract files, can still produce a pass.
- **Substitute gate.** Atlas skill unit tests run in place of the store compile.

Third-party actions must be pinned to commit SHAs. Floating major tags grade `partial`.

## Step 6: Optional stricter checks

The shipped adapters run the canonical gate only. A store may add stricter, explicitly local policy in a **separate** step or job, leaving the canonical compile step unchanged:

| Need | Add |
| --- | --- |
| Fail on warnings | Treat `compile_exit=1` (step output `steps.atlas.outputs.compile_exit`) as a failure. |
| Raw immutability (`RAW-MUTATED`) | Check out with `fetch-depth: 0`. Compile scans Git history for changed or deleted envelopes, and a depth-1 checkout has no history to compare. |
| Hash LFS payloads | Run `git lfs fetch` (or check out with `lfs: true`), then `atlas compile --root "$ROOT" --verify-payloads`. |
| Fleet policy is mandatory | `atlas compile --root "$ROOT" --fleet-compliance --fleet-policy <source>`. Here `JDEX-POLICY-UNKNOWN` is critical. |
| JDex link safety after moves | `atlas compile --root "$ROOT" --migration-check`. |

```yaml
      - name: Checkout mount
        uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4
        with:
          fetch-depth: 0

      # ... the canonical steps above ...

      - name: Verify raw payloads
        env:
          ROOT: ${{ env.ATLAS_ROOT }}
        run: |
          git lfs fetch
          python3 "$ATLAS_CLI/scripts/atlas.py" compile --root "$ROOT" --verify-payloads
```

:::note
`actions/checkout` leaves LFS files as pointers by default (`lfs: false`); `git lfs fetch` then downloads the objects without touching the working tree. `lfs: true` hydrates the payloads instead. Atlas accepts hydrated files as long as their bytes match the tracked pointer, so either layout works with `--verify-payloads`.
:::

## Sources

- `references/ci/github-actions.caller.yml`
- `references/ci/github-actions.compile.yml`
- `.github/workflows/atlas-compile.yml`
- `references/paths/ci.md`
- `scripts/requirements-ci.txt`
- `scripts/atlas_cli/commands/validate.py`
- `scripts/atlas_cli/core/raw.py`

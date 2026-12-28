---
title: Add a CI compile gate
description: Install the shipped GitHub Actions gate that runs an unfocused atlas compile on every pull request and push, with a pinned CLI and retained JSON evidence.
---

A store's merge gate is one job that runs `atlas compile --root ROOT --json` on the whole store and fails the check on exit 2. Atlas ships two equivalent GitHub Actions adapters and one reusable workflow:

| File | Use |
| --- | --- |
| `references/ci/github-actions.caller.yml` | Preferred. A thin caller of the reusable workflow, for when your repository may call workflows in the Atlas repository. |
| `references/ci/github-actions.compile.yml` | Self-contained fallback. Copy it in as `.github/workflows/atlas-compile.yml`. |
| `.github/workflows/atlas-compile.yml` | The reusable `workflow_call` implementation in the Atlas repository. Not Atlas product CI. |

An agent installs or repairs the gate through the `ci` path (`references/paths/ci.md`). The steps below do the same by hand. For what compile checks, read [Compile and recall](/atlas/concepts/compile-and-recall/).

## Step 1: Find the store root

The root is the folder that holds the store's contract file:

- **Dedicated store.** The store is its own repository, so the root is `.`.
- **Shared store.** The `atlas` branch is the store's own tree, so the root is also `.`.
- **Embedded store.** The root is the contract file's parent folder.

Both adapters fail closed, with exit `2`, unless the root holds **exactly one** contract file: either `CONTRACT.json` or one legacy contract file. The error ends with `(found 0)` when there is none and `(found 2)` when both files are present. To move a store off the legacy file, see [Upgrade a store](/atlas/guides/upgrade-a-store/#step-2-migrate-the-contract-file).

## Step 2a: Call the reusable workflow (preferred)

Copy `references/ci/github-actions.caller.yml` to `.github/workflows/atlas-compile.yml` in the store repository. It pins the shipped release, `v0.15.0`:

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
    uses: sergio-sisternes-epam/atlas/.github/workflows/atlas-compile.yml@v0.15.0
    with:
      root: .
      atlas_ref: v0.15.0
    secrets:
      ATLAS_CLI_TOKEN: ${{ secrets.ATLAS_CLI_TOKEN }}
```

Reusable workflow inputs:

| Option | Value | Default | Meaning |
| --- | --- | --- | --- |
| `root` | path | `.` | Folder that holds the contract file, in the caller repository. |
| `atlas_ref` | tag or 40-character SHA | `v0.15.0` | Immutable Atlas CLI ref. |
| `atlas_repo` | `owner/repo` | `sergio-sisternes-epam/atlas` | Repository that contains `scripts/atlas.py`. |
| `ATLAS_CLI_TOKEN` (secret) | token | `github.token` | Read-only contents token. Needed only when `atlas_repo` is private. |

Keep the ref on the `uses:` line and the `atlas_ref` value identical. The first selects the workflow file, the second selects the CLI it runs, and a mismatch runs one release's workflow against another release's CLI.

The reusable workflow declares no `outputs`, so the caller cannot read the compile exit code. Use the job result, or the uploaded JSON, instead.

### Test a draft by commit SHA

To try unreleased Atlas changes before they are tagged, pin **both** refs to the same full 40-character commit SHA of the Atlas revision you are testing. GitHub does not expand variables on the `uses:` line, so write the SHA literally in both places:

```yaml
jobs:
  compile:
    # Illustrative SHA: replace both values with the full commit SHA you are testing.
    uses: sergio-sisternes-epam/atlas/.github/workflows/atlas-compile.yml@0123456789abcdef0123456789abcdef01234567
    with:
      root: .
      atlas_ref: "0123456789abcdef0123456789abcdef01234567"
    secrets:
      ATLAS_CLI_TOKEN: ${{ secrets.ATLAS_CLI_TOKEN }}
```

A 40-character SHA skips the tag lookup and is downloaded directly. Use this on a test branch only. Once the release you are testing is tagged, switch both values to that tag.

## Step 2b: Copy in the self-contained workflow (fallback)

Copy [`references/ci/github-actions.compile.yml`](https://github.com/sergio-sisternes-epam/atlas/blob/main/references/ci/github-actions.compile.yml) to `.github/workflows/atlas-compile.yml` unchanged, from the same Atlas release as the CLI you pin. Edit only its job environment:

```yaml
    env:
      ATLAS_ROOT: .
      ATLAS_REF: v0.15.0
      ATLAS_REPO: sergio-sisternes-epam/atlas
```

Set `ATLAS_ROOT` for embedded stores. `ATLAS_REF` follows the same rules as `atlas_ref`, including the [draft SHA pin](#test-a-draft-by-commit-sha). The job runs these steps:

| Step | What it does |
| --- | --- |
| Checkout mount | `actions/checkout`, pinned by SHA, with the default depth of one commit. |
| Require Atlas root | Counts the contract files in `$ATLAS_ROOT` and exits `2` unless there is exactly one (see [Step 1](#step-1-find-the-store-root)). |
| Set up Python | Python 3.12. |
| Acquire pinned Atlas CLI | Downloads `ATLAS_REF` from `ATLAS_REPO` into `$RUNNER_TEMP` (see [Step 3](#step-3-understand-the-pinned-cli)). |
| Install Atlas CLI dependencies | `pip install -r scripts/requirements-ci.txt` from the downloaded CLI. |
| Compile Atlas | Runs the whole-store compile and records `compile_exit`. |
| Upload compile evidence | Uploads `atlas-compile.json` as the `atlas-compile-json` artefact. |

This is the compile step, verbatim:

```yaml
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
PyYAML==6.0.5
jsonschema-specifications==2025.9.1
referencing==0.36.2
rpds-py==0.27.1
typing-extensions==4.15.0
```

Any failure to fetch or install fails the job. The gate is never skipped.

## Step 4: Read the result

| Compile exit | Job result | In the JSON |
| --- | --- | --- |
| 0 | pass | `"ok": true`. No critical findings and no blocking warnings; `info` findings and non-blocking warnings such as `atlas_uri_unmounted` may remain. |
| 1 | pass, with a `::warning::Atlas compile completed with warnings` annotation | `"ok": true`, with at least one blocking warning. |
| 2 | fail | `"ok": false`, with at least one critical finding. |
| Any other failure | fail | The file may be missing or incomplete; see below. |

The gate runs compile with `--json`, so the log shows the JSON document only. The text verdicts such as `ok — warnings only` and `FAIL — critical issues present` appear only when you run compile without `--json`, for example locally.

The compile step prints the JSON in the log and the upload step keeps it as the `atlas-compile-json` artefact, also when compile fails. There is no artefact when the job fails before compile writes the file (at checkout, the root check, the CLI download or the dependency install); the upload step then only warns. If compile crashes without writing valid JSON, the `json.tool` check fails the step, and any partial file is uploaded as it is.

Excerpt: the top-level keys of a compile report:

```text
root, ok, critical, warnings, info, staging_dir, staging_count, type, path,
page_count, pages, mesh, recall_index, dry_run, memory_rung,
capabilities, policy, jdex, raw, eligibility
```

The `capabilities`, `policy`, `jdex`, `raw` and `eligibility` blocks are present for every store, including one that enables no contract capability. A finding's severity is the list it is in (`critical`, `warnings` or `info`). Every finding has `id`, `path` and `msg`; many have no `severity` field. Coded findings (upper-case codes such as `RAW-*` and `JDEX-*`) also carry `code`, `severity` and `blocking`, and add `store_key` only when the finding is tied to a store key. See [Diagnostics](/atlas/reference/diagnostics/) and [Exit codes](/atlas/reference/exit-codes/).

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

## Step 6: Provision the runner

The shipped adapters provision only what the ordinary gate needs. A store that enables a contract capability (`raw` or `jdex`), or adds the audits in [Step 7](#step-7-optional-stricter-checks), needs more on the runner. Without it, the check fails or reports less than it should. The reusable workflow provisions none of these extras, so such a store uses the self-contained workflow and adds the steps itself:

| Check | Command | Runner needs |
| --- | --- | --- |
| Ordinary compile (the canonical gate) | `atlas compile --root "$ROOT" --json` | Checkout, Python 3.12, the pinned CLI and `scripts/requirements-ci.txt`. A one-commit checkout is enough when the store has no raw evidence. |
| Raw structural validation (`capabilities.raw` enabled) | The same compile | Full history (`fetch-depth: 0`): `RAW-MUTATED` scans Git history for changed or deleted envelopes, and a one-commit checkout has no history to compare. A pinned deployment file with `receipt_host`, which receipt validation checks each receipt's `store_key` against. |
| Payload hashing | `atlas compile --root "$ROOT" --verify-payloads` | Everything for raw, plus Git LFS and the payload objects (`git lfs fetch`, or `lfs: true` on checkout). |
| Signature auditing | `atlas evidence verify --root "$ROOT"` (optionally with `--verify-payloads`) | A pinned deployment file with `admission_allowed_signers`. Compile itself never verifies signatures. |
| JDex validation (`capabilities.jdex` enabled) | The same compile | The JDex checker v0.1.1 pinned in the deployment file (`jdex_checker`: path, version and SHA-256). Without it, compile reports a critical `JDEX-RULE` finding whose message starts `JD018: JDex v0.1.1 checker unavailable`. Full history, because inbox age is read from each inbox file's last commit date. |

Where the runner must place the deployment file, the file safety rules it has to meet and the meaning of each key are in [Host deployment and trust](/atlas/reference/deployment/). Environment variables such as `ATLAS_JDEX_CHECKER` are [match-only guards](/atlas/reference/deployment/#match-only-guards): they can confirm the pinned checker, never replace it.

## Step 7: Optional stricter checks

The shipped adapters run the canonical gate only. A store may add stricter, explicitly local policy in a **separate** step or job, leaving the canonical compile step unchanged:

| Need | Add |
| --- | --- |
| Fail on warnings | In the self-contained workflow, fail a later step when `steps.atlas.outputs.compile_exit` is `1`. The reusable workflow does not expose this value to callers; use the self-contained workflow, or a separate job that runs compile itself. |
| Raw immutability (`RAW-MUTATED`) | Check out with `fetch-depth: 0` (see [Step 6](#step-6-provision-the-runner)). |
| Hash LFS payloads | Run `git lfs fetch` (or check out with `lfs: true`), then `atlas compile --root "$ROOT" --verify-payloads`. |
| Audit evidence signatures | `atlas evidence verify --root "$ROOT"` on a runner with a pinned deployment file. |
| Fleet policy is mandatory | `atlas compile --root "$ROOT" --fleet-compliance --fleet-policy <source>`. Here `JDEX-POLICY-UNKNOWN` is critical. |
| JDex link safety after moves | `atlas compile --root "$ROOT" --migration-check`. |

These additions change the self-contained workflow. A caller of the reusable workflow cannot change that workflow's steps.

Excerpt: the two changes to the self-contained workflow (the other steps stay as shipped):

```yaml
      - name: Checkout mount
        uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4
        with:
          fetch-depth: 0

      # The remaining canonical steps, unchanged, go here.

      - name: Verify raw payloads
        env:
          ROOT: ${{ env.ATLAS_ROOT }}
        run: |
          git lfs fetch
          python3 "$ATLAS_CLI/scripts/atlas.py" compile --root "$ROOT" --verify-payloads
```

GitHub runs `run:` scripts with `bash -e`, so the extra step fails on any non-zero exit, including exit `1` (warnings). If warnings should pass, capture the status as the compile step does.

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
- `scripts/atlas_cli/commands/evidence.py`
- `scripts/atlas_cli/core/raw.py`
- `scripts/atlas_cli/core/receipts.py`
- `scripts/atlas_cli/core/deployment.py`
- `scripts/atlas_cli/core/jdex.py`
- `references/raw-jdex.md`

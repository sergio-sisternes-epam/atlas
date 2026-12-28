# Contributing to Atlas

## Issues and pull requests

Use the GitHub issue templates in `.github/ISSUE_TEMPLATE/` for bugs and
feature requests. Report vulnerabilities through a
[private security advisory](https://github.com/sergio-sisternes-epam/atlas/security/advisories/new);
do not file public issues for them.

External substantive work needs a linked issue first. Maintainer-authored
small docs or maintenance may skip that wait.

A human must approve the scope before an agent implements the change, except
for maintainer-authored small docs or maintenance. The pull request author
owns any agent-generated diffs and must not open the pull request as an
unattended GitHub author.

## Local setup

Use Python 3.10 or newer and APM CLI 0.30.0 or newer.

```bash
python3 -m pip install -r scripts/requirements.txt
```

Register the catalog before installing dependencies:

```bash
apm marketplace add sergio-sisternes-epam/atlas-marketplace --name atlas
```

The `--name` flag is required. Do not use alias `me` or the default
`atlas-marketplace` name. Do not store tokens in this repository. Public
github.com consumers do not need a personal access token to register the
marketplace or to `apm install` Atlas or the separate `okf` dependency.

After a matching immutable tag exists, contributors may install that tag for
release checks:

```bash
apm install sergio-sisternes-epam/atlas#vX.Y.Z
```

Atlas mount credentials are host-scoped. Generic public GitHub tokens apply
only to `github.com` and `*.ghe.com`. For GHES automation, set `GH_HOST` to the
exact server hostname and use `GH_ENTERPRISE_TOKEN` or
`GITHUB_ENTERPRISE_TOKEN`; a stored `gh auth login --hostname <host>`
credential is also supported. Never broaden a generic token to an arbitrary
mount host.

## Validate a change

Run every repository-owned Python test and verify that all release-version
surfaces agree:

```bash
python3 scripts/run_tests.py
python3 scripts/release_readiness.py
```

Atlas skill evals are [Vally](https://aka.ms/vally) specs in `.apm/evals/`.
APM installs a root-`SKILL.md` package's whole tree into consumers except
`.apm/`, and has no ignore file, so keep eval specs there rather than in a root
`evals/` directory (a symlink is materialised by local-path installs). The
consumer CI jobs fail if any eval spec is installed.
`scripts/test_vally_evals.py` checks their structure without the `vally`
binary. Do not run live `vally eval` trials in CI.

```bash
vally lint --strict -e .apm/evals/triggers.eval.yaml
vally lint --strict -e .apm/evals/behavior.eval.yaml
```

Then register the catalog. APM 0.30.0 records marketplace plugins under
`_marketplace/<catalog>/<name>` in the manifest but writes git coordinates into
`apm.lock.yaml`, so source `apm install --frozen` and `apm audit --ci` cannot
round-trip this pin. CI therefore scans committed primitives in the source
checkout and runs full lockfile plus install-replay drift audits after
installing Atlas into each disposable consumer:

```bash
apm marketplace add sergio-sisternes-epam/atlas-marketplace --name atlas
apm audit --no-policy --no-drift
```

Pull requests from branches in this repository run the Python tests, the source
primitive scan, and full install-replay drift audits in disposable consumers.
The source scan does not run `apm install`, so the checked-out deployment
remains unchanged. Marketplace registration and consumer `apm install` run
unauthenticated against public github.com. The **Release readiness decision**
job always runs on pull requests: when those upstream jobs succeed it records
`release_readiness_decision=pr-validated` and does not require exact-main.
Exact-main / ready-to-tag stays for `main` and tags.

Pull requests from forks skip the APM and consumer gates; they still run the
Python tests. The readiness job then records `blocked` because package
integrity and consumer installs did not succeed. That is intended. Same-repo
pull requests go green when tests, package integrity, and consumers pass.

The CI workflow additionally installs the checked-out package into disposable
consumers for both the shared Agent Skills target and APM's stable multi-runtime
target set.

## Release handoff

Atlas follows semantic versioning. While the package remains below `1.0.0`, use
a patch increment for compatible fixes and documentation, and a minor increment
for new capability or a compatibility-breaking package or CLI contract.

1. Update the release version in `apm.yml`, `SKILL.md`,
   `scripts/atlas_cli/__init__.py`, the reusable workflow default, and both
   workflow examples under `references/ci/`. During pre-tag development the
   CI ref surfaces (the reusable workflow default and the two
   `references/ci/` examples) may intentionally lag the package version —
   for example staying pinned to the last tagged release while the package
   advances through beta increments — as long as they agree with each
   other. Bring every CI ref up to the package version before tagging.
2. Run the validation commands above. `scripts/release_readiness.py` (no
   `--tag`) blocks when any package surface disagrees, or when the CI ref
   surfaces disagree with each other. `scripts/release_readiness.py --tag
   vX.Y.Z` additionally requires every CI ref to equal the package version;
   it must never pass while a workflow still points at an older ref. Before
   tagging, run `scripts/release_readiness.py --pre-tag` locally: it applies
   the same strict checks against the expected tag `v<package version>` and
   must report `tag_readiness: pass`.
3. Merge through the normal review process.
4. Run **Atlas CI** manually against the exact `main` commit intended for the
   release. Its final **Release readiness decision** job must report the
   candidate SHA and `pre_tag_decision=ready to tag`, which it reports only
   when the `--pre-tag` check passes. Otherwise it reports
   `pre_tag_decision=blocked: pre-tag check failed` and the manual run fails;
   the cause (CI ref mismatch, an existing or unreadable tag `vX.Y.Z`, or
   package-surface errors) is in the **Check tag readiness** step log. CI
   checks out full history so existing tags are always visible to the gate.
5. Create and push the matching immutable tag, `vX.Y.Z`, against that exact
   commit. Never tag a different commit merely because it has the same version.
6. The release workflow reruns every repository test, frozen APM installation,
   source audit, and disposable-consumer audit. It then checks version/tag
   alignment and `main` ancestry before creating the GitHub release. If a
   GitHub release for the tag was already created manually, the workflow
   leaves it unchanged after verification passes.
7. Give the EPAM Marketplace maintainer the source repository, immutable tag or
   compatible version range, description, and tags.
8. After the release workflow has published the tag, re-pin `atlas` in the
   public catalog repository `sergio-sisternes-epam/atlas-marketplace`: in
   that repository, update the `atlas` entry under `marketplace.packages` in
   `apm.yml` to the new version and `vX.Y.Z` ref, regenerate
   `.claude-plugin/marketplace.json` with `apm pack` (APM CLI 0.30.0), and
   open a pull request there. Only final releases are pinned in the catalog;
   prerelease (beta) tags are not.

### Failed-tag recovery

Pushed release tags are immutable: do not move, overwrite, or delete them. If
validation fails for a pushed tag before a GitHub release is created, correct
the problem on `main`, increment the package version, repeat the pre-tag gate,
and publish a new tag. Leave the failed tag without a release and record the
failure in the associated issue or pull request.

If validation passed and only GitHub Release creation failed because of a
provider outage or permission problem, rerun the failed workflow for the same
tag after restoring the provider. Do not rebuild from a different commit.

The source package workflow does not edit the marketplace catalog; the
catalog re-pin in step 8 is a separate, manual pull request in the catalog
repository.

Atlas is distributed directly from its immutable Git tag. `apm pack` exports
the dependency bundle for this root-skill project, not the Atlas skill itself,
so release automation must not publish that output as an Atlas package.

Record user-visible changes under `Unreleased` in `CHANGELOG.md`. GitHub release
notes remain generated from merged pull requests. Signed tags and provenance
attestations are optional hardening unless repository or organisational policy
makes them mandatory. Archive checksums and marketplace artifacts are not
applicable while Atlas publishes no release assets.

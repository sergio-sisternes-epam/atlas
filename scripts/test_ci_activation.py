#!/usr/bin/env python3
"""Contract tests for the Atlas CI activation path and GitHub adapters."""

from __future__ import annotations

import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import yaml

# Importable as `python3 -m unittest scripts/test_ci_activation.py` from the repo root.
sys.path.insert(0, str(Path(__file__).resolve().parent))

from release_readiness import manifest_version, read_surface, CI_SURFACES


ROOT = Path(__file__).resolve().parents[1]
COPY = ROOT / "references/ci/github-actions.compile.yml"
CALLER = ROOT / "references/ci/github-actions.caller.yml"
REUSABLE = ROOT / ".github/workflows/atlas-compile.yml"
PATH_CI = ROOT / "references/paths/ci.md"
SCENARIO = ROOT / "references/scenarios/ci-activation-adversarial-v1.yaml"
CI_REQUIREMENTS = ROOT / "scripts/requirements-ci.txt"
CI_WORKFLOW = ROOT / ".github/workflows/ci.yml"
RELEASE_WORKFLOW = ROOT / ".github/workflows/release.yml"
RUST_RELEASE_WORKFLOW = ROOT / ".github/workflows/rust-release.yml"
DOCS_SITE_WORKFLOW = ROOT / ".github/workflows/docs-site.yml"
DOCS_WORKFLOW = ROOT / ".github/workflows/docs.yml"
DOCS_ASSET_WORKFLOW = ROOT / ".github/workflows/docs-release-asset.yml"
DOCS_SITE_ROOT = ROOT / ".apm/docs"
GITATTRIBUTES = ROOT / ".gitattributes"


class CiActivationContractTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.copy = COPY.read_text(encoding="utf-8")
        cls.caller = CALLER.read_text(encoding="utf-8")
        cls.reusable = REUSABLE.read_text(encoding="utf-8")
        cls.path_ci = PATH_CI.read_text(encoding="utf-8")
        cls.scenario = SCENARIO.read_text(encoding="utf-8")
        cls.ci_requirements = CI_REQUIREMENTS.read_text(encoding="utf-8")
        cls.ci_workflow = CI_WORKFLOW.read_text(encoding="utf-8")
        cls.release_workflow = RELEASE_WORKFLOW.read_text(encoding="utf-8")
        cls.version = manifest_version()
        cls.ci_ref_version = read_surface(CI_SURFACES[0])

    def test_path_and_router_are_distinct_from_compile_path(self) -> None:
        skill = (ROOT / "SKILL.md").read_text(encoding="utf-8")
        self.assertIn("| **ci** |", skill)
        self.assertIn(
            "path: recall | remember | work | landscape | schema | configure | ci | memory-migrate",
            skill,
        )
        self.assertIn("`path: compile` is the agent-session", self.path_ci)

    def test_version_is_consistent(self) -> None:
        skill = (ROOT / "SKILL.md").read_text(encoding="utf-8")
        manifest = (ROOT / "apm.yml").read_text(encoding="utf-8")
        self.assertIn(f"version: {self.version}", skill)
        self.assertIn(f"version: {self.version}", manifest)
        result = subprocess.run(
            [sys.executable, str(ROOT / "scripts/atlas.py"), "--version"],
            check=True,
            capture_output=True,
            text=True,
        )
        self.assertEqual(f"atlas, version {self.version}", result.stdout.strip())

    def test_gate_is_unfocused(self) -> None:
        compile_gate = re.compile(
            r'atlas\.py"?\s+compile\s+(?:\\\s*)?'
            r'--root\s+"?\$ROOT"?\s+--json\b'
        )
        for workflow in (self.copy, self.reusable):
            self.assertRegex(workflow, compile_gate)
            self.assertNotIn("--path", workflow)
            self.assertNotIn("--type", workflow)

    def test_exit_one_warns_and_exit_two_fails(self) -> None:
        for workflow in (self.copy, self.reusable):
            self.assertIn('if [ "$status" -ge 2 ]', workflow)
            self.assertIn('if [ "$status" -eq 1 ]', workflow)
            self.assertNotIn("continue-on-error", workflow)
            self.assertIn("python3 -m json.tool atlas-compile.json", workflow)

    def test_missing_schema_fails_closed(self) -> None:
        for workflow in (self.copy, self.reusable):
            self.assertIn('if [ -f "$ROOT/SCHEMA.json" ]; then', workflow)
            self.assertIn('if [ -f "$ROOT/CONTRACT.json" ]; then', workflow)
            self.assertIn('if [ "$count" -ne 1 ]; then', workflow)
            self.assertIn(
                "Atlas root must contain exactly one of SCHEMA.json or CONTRACT.json",
                workflow,
            )
            self.assertIn("exit 2", workflow)

    def test_cli_is_acquired_outside_workspace(self) -> None:
        for workflow in (self.copy, self.reusable):
            self.assertIn('$RUNNER_TEMP/atlas-cli.', workflow)
            self.assertNotIn("$GITHUB_WORKSPACE", workflow)

    def test_cli_downloads_use_configured_token(self) -> None:
        token_env = (
            "ATLAS_TOKEN: ${{ secrets.ATLAS_CLI_TOKEN || github.token }}"
        )
        auth_header = '--header "Authorization: Bearer $ATLAS_TOKEN"'
        for workflow in (self.copy, self.reusable):
            self.assertIn(token_env, workflow)
            self.assertEqual(2, workflow.count(auth_header))

    def test_cli_dependencies_are_exactly_locked(self) -> None:
        requirements = self.ci_requirements.splitlines()
        self.assertTrue(requirements)
        for requirement in requirements:
            self.assertRegex(requirement, r"^[A-Za-z0-9_.-]+==[^\s]+$")
        self.assertTrue(any(line.startswith("click==") for line in requirements))
        self.assertTrue(
            any(line.startswith("jsonschema==") for line in requirements)
        )
        for workflow in (self.copy, self.reusable):
            self.assertIn("scripts/requirements-ci.txt", workflow)
            self.assertNotIn(
                'pip install -r "$ATLAS_CLI/scripts/requirements.txt"',
                workflow,
            )

    def test_cli_archive_ref_is_encoded_and_temp_file_is_unique(self) -> None:
        for workflow in (self.copy, self.reusable):
            self.assertIn(
                'urllib.parse.quote(os.environ["ATLAS_REF"], safe="")', workflow
            )
            self.assertIn(
                '"https://api.github.com/repos/$ATLAS_REPO/tarball/$archive_ref"',
                workflow,
            )
            self.assertIn(
                'archive="$(mktemp "$RUNNER_TEMP/atlas-cli.XXXXXX")"', workflow
            )
            self.assertNotIn(
                'archive="$RUNNER_TEMP/atlas-cli.tar.gz"', workflow
            )

    def test_cli_default_ref_is_not_a_floating_branch(self) -> None:
        floating_env_ref = re.compile(
            r"^\s*ATLAS_REF:\s*(?:main|master)\s*$", re.MULTILINE
        )
        floating_input_default = re.compile(
            r"^\s*default:\s*(?:main|master)\s*$", re.MULTILINE
        )
        for workflow in (self.copy, self.reusable):
            self.assertIn(
                "ATLAS_REF must be a tag or 40-character commit SHA", workflow
            )
        self.assertNotRegex(self.copy, floating_env_ref)
        self.assertNotRegex(self.reusable, floating_input_default)

    def test_cli_ref_normalizes_tags_and_rejects_other_qualified_refs(self) -> None:
        for workflow in (self.copy, self.reusable):
            self.assertIn(
                'ATLAS_REF="${ATLAS_REF#refs/tags/}"', workflow
            )
            self.assertIn("refs/*)", workflow)

    def test_third_party_actions_are_sha_pinned(self) -> None:
        external_use = re.compile(r"^\s*uses:\s+(?!\./)(\S+)", re.MULTILINE)
        sha_pinned = re.compile(r"^[^@\s]+@[0-9a-f]{40}$")
        for workflow in (self.copy, self.reusable):
            refs = external_use.findall(workflow)
            self.assertTrue(refs)
            for ref in refs:
                self.assertRegex(ref, sha_pinned)

    def test_reusable_and_caller_have_separate_triggers(self) -> None:
        self.assertIn("workflow_call:", self.reusable)
        self.assertNotIn("  pull_request:", self.reusable)
        self.assertNotIn("  push:", self.reusable)
        self.assertIn("  pull_request:", self.caller)
        self.assertIn("  push:", self.caller)
        self.assertIn(f"@v{self.ci_ref_version}", self.caller)

    def test_ci_exercises_repository_release_gates(self) -> None:
        self.assertIn("workflow_dispatch:", self.ci_workflow)
        self.assertIn("python3 scripts/run_tests.py", self.ci_workflow)
        self.assertIn("python3 scripts/release_readiness.py", self.ci_workflow)
        self.assertIn(
            "github.event.pull_request.head.repo.full_name == github.repository",
            self.ci_workflow,
        )
        self.assertIn("name: Scan committed APM primitives", self.ci_workflow)
        self.assertIn("apm audit --no-policy --no-drift", self.ci_workflow)
        self.assertNotIn("apm install --frozen", self.ci_workflow)
        self.assertEqual(
            2,
            self.ci_workflow.count('apm-version: "0.39.4"'),
        )
        self.assertIn(
            "apm marketplace add sergio-sisternes-epam/atlas-marketplace --name atlas",
            self.ci_workflow,
        )
        self.assertEqual(
            2,
            self.ci_workflow.count(
                "apm marketplace add sergio-sisternes-epam/atlas-marketplace --name atlas"
            ),
        )
        self.assertEqual(
            2,
            self.ci_workflow.count(
                "github.event.pull_request.head.repo.full_name == github.repository"
            ),
        )
        self.assertEqual(
            2,
            self.ci_workflow.count(
                "github.event_name == 'workflow_dispatch' &&\n"
                "       github.ref == 'refs/heads/main'"
            ),
        )
        self.assertIn(
            "apm audit --ci --no-policy --no-fail-fast\n",
            self.ci_workflow,
        )
        self.assertIn("name: Release readiness decision", self.ci_workflow)
        self.assertIn('if [ "$REF_NAME" != main ]', self.ci_workflow)

    def test_ci_readiness_records_pr_validated_or_blocked(self) -> None:
        self.assertRegex(
            self.ci_workflow,
            r"name: Release readiness decision\n(?:.*\n){1,12}\s+if: always\(\)\n",
        )
        self.assertNotIn(
            "if: always() && github.event_name != 'pull_request'",
            self.ci_workflow,
        )
        self.assertIn('if [ "$EVENT_NAME" = pull_request ]; then', self.ci_workflow)
        self.assertIn(
            'echo "release_readiness_decision=pr-validated"',
            self.ci_workflow,
        )
        self.assertIn('if [ "$TEST_RESULT" != success ] ||', self.ci_workflow)
        self.assertIn('[ "$PACKAGE_RESULT" != success ] ||', self.ci_workflow)
        self.assertIn('[ "$CONSUMER_RESULT" != success ] ||', self.ci_workflow)
        self.assertIn('[ "$NO_SITE_GUARD_RESULT" != success ]; then', self.ci_workflow)
        self.assertIn(
            'echo "release_readiness_decision=blocked"',
            self.ci_workflow,
        )

    def test_ci_test_job_fetches_full_history_and_tags_for_pre_tag_check(self) -> None:
        self.assertIn(
            "    steps:\n"
            "      - uses: actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09 # v5\n"
            "        with:\n"
            "          fetch-depth: 0\n"
            "      - uses: actions/setup-python",
            self.ci_workflow,
        )

    def test_ci_test_job_runs_pre_tag_check_and_exports_tag_ready(self) -> None:
        self.assertIn(
            "    outputs:\n"
            "      tag_ready: ${{ steps.pre_tag.outputs.tag_ready }}\n",
            self.ci_workflow,
        )
        self.assertIn(
            "        id: pre_tag\n"
            "        run: |\n"
            "          if python3 scripts/release_readiness.py --pre-tag; then\n"
            '            echo "tag_ready=true" >> "$GITHUB_OUTPUT"\n'
            "          else\n"
            '            echo "tag_ready=false" >> "$GITHUB_OUTPUT"\n',
            self.ci_workflow,
        )
        step = workflow_step(
            CI_WORKFLOW, "test", "Check tag readiness (CI refs equal package version)"
        )
        self.assertEqual("pre_tag", step.get("id"))
        self.assertNotIn("continue-on-error", step)

    def test_ci_readiness_gates_ready_to_tag_on_tag_ready(self) -> None:
        self.assertIn(
            "TAG_READY: ${{ needs.test.outputs.tag_ready }}", self.ci_workflow
        )
        self.assertIn(
            '           if [ "$TAG_READY" != true ]; then\n'
            '             echo "pre_tag_decision=blocked: pre-tag check failed" |\n'
            '               tee -a "$GITHUB_STEP_SUMMARY"\n'
            '             if [ "$EVENT_NAME" = workflow_dispatch ]; then\n'
            "               exit 1\n"
            "             fi\n"
            "             exit 0\n"
            "           fi\n"
            '           echo "pre_tag_decision=ready to tag" | tee -a "$GITHUB_STEP_SUMMARY"\n',
            self.ci_workflow,
        )
        self.assertEqual(1, self.ci_workflow.count("pre_tag_decision=ready to tag"))

    def test_release_verifies_metadata_before_publishing(self) -> None:
        self.assertIn("python3 scripts/release_readiness.py", self.release_workflow)
        self.assertIn('--tag "$GITHUB_REF_NAME"', self.release_workflow)
        self.assertIn("release_validation_decision=ready to publish", self.release_workflow)

    def test_release_creation_is_idempotent(self) -> None:
        self.assertIn(
            'if state="$(gh release view "$TAG" --json tagName,isDraft,isPrerelease '
            "--jq '\"\\(.isDraft) \\(.isPrerelease)\"' 2>/dev/null)\"; then",
            self.release_workflow,
        )
        self.assertIn('read -r draft existing <<<"$state"', self.release_workflow)
        self.assertIn(
            '            if [ "$draft" = true ]; then\n'
            '              echo "::error title=Release is a draft::GitHub release $TAG '
            "exists but is still a draft; publish it (or delete it) and re-run this "
            'workflow."\n'
            "              exit 1\n"
            "            fi\n",
            self.release_workflow,
        )
        self.assertIn('if [ "$existing" != "$PRERELEASE" ]; then', self.release_workflow)
        self.assertIn('gh release create "$TAG" "${ARGS[@]}"', self.release_workflow)

    def test_adversarial_contract_names_all_approved_smokes(self) -> None:
        for smoke in (
            "not-path-compile",
            "focused-compile-forbidden-in-ci",
            "exit-2-fails-exit-1-does-not",
            "missing-schema-not-success",
            "floating-main-pin-forbidden",
            "dependency-closure-locked",
            "skill-pytest-not-mount-ci",
            "cli-not-in-workspace-root",
        ):
            self.assertIn(f"id: {smoke}", self.scenario)


def workflow_triggers(document: dict) -> dict:
    # PyYAML (YAML 1.1) parses the bare key `on` as boolean True.
    return document.get("on", document.get(True))


class DocsBranchGuardContractTests(unittest.TestCase):
    """Static checks for the P1a guards that keep site/ off main and tags."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.ci = yaml.safe_load(CI_WORKFLOW.read_text(encoding="utf-8"))
        cls.release = yaml.safe_load(RELEASE_WORKFLOW.read_text(encoding="utf-8"))
        cls.docs_site = yaml.safe_load(DOCS_SITE_WORKFLOW.read_text(encoding="utf-8"))

    def test_gitattributes_export_ignores_site(self) -> None:
        lines = GITATTRIBUTES.read_text(encoding="utf-8").splitlines()
        self.assertIn("site/ export-ignore", lines)

    def test_no_site_guard_runs_unconditionally_with_read_only_token(self) -> None:
        job = self.ci["jobs"]["no-site-guard"]
        self.assertEqual("No site/ on main (docs-branch guard)", job["name"])
        self.assertNotIn("if", job)
        self.assertNotIn("needs", job)
        self.assertNotIn("permissions", job)
        self.assertEqual({"contents": "read"}, self.ci["permissions"])
        checkout = job["steps"][0]
        self.assertEqual(
            "actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09", checkout["uses"]
        )
        self.assertIs(False, checkout["with"]["persist-credentials"])
        self.assertEqual(
            [
                "Default branch guard (H1)",
                "No site/ in the package tree",
                "Docs workflow on main stays a stub",
            ],
            [step.get("name") for step in job["steps"][1:]],
        )

    def test_readiness_needs_no_site_guard(self) -> None:
        readiness = self.ci["jobs"]["readiness"]
        self.assertEqual(
            ["test", "package", "consumer", "no-site-guard"], readiness["needs"]
        )
        self.assertEqual("always()", readiness["if"])

    def test_consumer_install_asserts_no_site(self) -> None:
        step = workflow_step(
            CI_WORKFLOW, "consumer", "Install checked-out package into a disposable consumer"
        )
        self.assertIn(
            "test -f .agents/skills/atlas/SKILL.md\n"
            "if [ -e .agents/skills/atlas/site ]; then\n",
            step["run"],
        )

    def test_release_guards_run_between_verify_and_create(self) -> None:
        names = [step.get("name") for step in self.release["jobs"]["release"]["steps"]]
        verify = names.index("Verify release candidate")
        self.assertEqual(
            [
                "Verify release candidate",
                "Default branch guard (H1)",
                "Release tree guard (H4)",
                "Create GitHub release",
            ],
            names[verify : verify + 4],
        )

    def test_notify_docs_is_disabled_and_least_privilege(self) -> None:
        job = self.release["jobs"]["notify-docs"]
        self.assertIs(False, job["if"])
        self.assertEqual("release", job["needs"])
        self.assertEqual({"actions": "write"}, job["permissions"])
        self.assertEqual({"contents": "read"}, self.release["permissions"])
        (step,) = job["steps"]
        self.assertNotIn("uses", step)
        self.assertIn(
            'gh workflow run docs-site.yml --repo "$GITHUB_REPOSITORY" --ref docs '
            '-f atlas_tag="$ATLAS_TAG"',
            step["run"],
        )
        self.assertIn(
            "    # T1 disabled until the orphan docs branch exists (Atlas docs plan P1b); "
            "remove this line to enable.\n    if: false\n",
            RELEASE_WORKFLOW.read_text(encoding="utf-8"),
        )

    def test_docs_site_is_a_disabled_dispatch_only_stub(self) -> None:
        text = DOCS_SITE_WORKFLOW.read_text(encoding="utf-8")
        self.assertTrue(text.startswith("# atlas-docs-stub: do not replace\n"))
        triggers = workflow_triggers(self.docs_site)
        self.assertEqual(["workflow_dispatch"], list(triggers))
        atlas_tag = triggers["workflow_dispatch"]["inputs"]["atlas_tag"]
        self.assertIs(True, atlas_tag["required"])
        self.assertEqual("string", atlas_tag["type"])
        self.assertEqual({"contents": "read"}, self.docs_site["permissions"])
        self.assertEqual(["stub"], list(self.docs_site["jobs"]))
        self.assertIs(False, self.docs_site["jobs"]["stub"]["if"])
        self.assertNotIn("uses:", text)

    def test_guarded_workflows_have_no_continue_on_error(self) -> None:
        for workflow in (
            CI_WORKFLOW,
            RELEASE_WORKFLOW,
            DOCS_SITE_WORKFLOW,
            DOCS_WORKFLOW,
            DOCS_ASSET_WORKFLOW,
        ):
            with self.subTest(workflow=workflow.name):
                self.assertNotIn(
                    "continue-on-error", workflow.read_text(encoding="utf-8")
                )


class AstroDocsSiteContractTests(unittest.TestCase):
    """The Astro docs site lives under .apm/docs and never reaches consumers."""

    def test_site_sources_live_only_in_the_apm_subtree(self) -> None:
        # APM copies a root-SKILL.md package's whole tree except .apm/.
        self.assertTrue((DOCS_SITE_ROOT / "astro.config.mjs").is_file())
        self.assertTrue((DOCS_SITE_ROOT / "package-lock.json").is_file())
        reachable = []
        for parent, directories, files in os.walk(ROOT, followlinks=False):
            directories[:] = [
                name
                for name in directories
                if name not in {".git", ".apm", "apm_modules", "node_modules"}
            ]
            reachable.extend(
                Path(parent, name).relative_to(ROOT).as_posix()
                for name in files
                if name.startswith("astro.config.") or name == "content.config.ts"
            )
        self.assertEqual([], reachable)
        self.assertIn(
            ".apm/docs/ export-ignore",
            GITATTRIBUTES.read_text(encoding="utf-8").splitlines(),
        )

    def test_docs_workflow_is_read_only_pinned_and_publish_gated(self) -> None:
        text = DOCS_WORKFLOW.read_text(encoding="utf-8")
        workflow = yaml.safe_load(text)
        self.assertEqual({"contents": "read"}, workflow["permissions"])
        triggers = workflow_triggers(workflow)
        for event in ("pull_request", "push"):
            self.assertIn(".apm/docs/**", triggers[event]["paths"])
        self.assertEqual(["main", "release/**"], triggers["push"]["branches"])
        self.assertEqual(["published"], triggers["release"]["types"])
        dispatch_inputs = triggers["workflow_dispatch"]["inputs"]
        self.assertIs(True, dispatch_inputs["dry_run"]["default"])
        self.assertIs(False, dispatch_inputs["rebuild_all"]["default"])
        build = workflow["jobs"]["build"]
        self.assertNotIn("permissions", build)
        self.assertEqual(".apm/docs", build["defaults"]["run"]["working-directory"])
        runs = [step.get("run", "") for step in build["steps"]]
        for command in ("npm ci", "npm run test:scripts", "npm run check", "npm run build"):
            self.assertIn(command, runs)
        self.assertNotIn("permissions", workflow["jobs"]["assemble"])
        # Releases tagged off main are refused before assembly (fail closed).
        select = workflow_step(DOCS_WORKFLOW, "assemble", "Select release versions")
        self.assertIn("--main refs/remotes/origin/main", select["run"])
        assemble_steps = [step.get("name") for step in workflow["jobs"]["assemble"]["steps"]]
        self.assertLess(
            assemble_steps.index("Select release versions"),
            assemble_steps.index("Fetch, verify and extract release archives"),
        )
        for job in ("assemble", "backfill-release-assets"):
            checkout = next(
                step
                for step in workflow["jobs"][job]["steps"]
                if "actions/checkout@" in step.get("uses", "")
            )
            self.assertEqual(0, checkout["with"]["fetch-depth"])
        deploy_gates = (
            "github.ref == 'refs/heads/main'",
            "github.event_name == 'push'",
            "github.event_name == 'workflow_dispatch' && !inputs.dry_run",
            "vars.ATLAS_DOCS_PUBLISH == 'true'",
        )
        deploy = workflow["jobs"]["deploy"]
        self.assertEqual("assemble", deploy["needs"])
        self.assertEqual({"pages": "write", "id-token": "write"}, deploy["permissions"])
        self.assertEqual("github-pages", deploy["environment"]["name"])
        for gate in deploy_gates:
            self.assertIn(gate, deploy["if"])
        self.assertNotIn("pull_request", deploy["if"])
        backfill = workflow["jobs"]["backfill-release-assets"]
        self.assertEqual({"contents": "write"}, backfill["permissions"])
        for gate in deploy_gates:
            self.assertIn(gate, backfill["if"])
        self.assertNotIn("--replace true", text)
        self.assertNotIn("--clobber", text)
        dispatch = workflow["jobs"]["dispatch-main"]
        self.assertEqual({"actions": "write", "contents": "read"}, dispatch["permissions"])
        self.assertIn("vars.ATLAS_DOCS_PUBLISH == 'true'", dispatch["if"])
        # docs.yml is the only workflow that may deploy Pages.
        self.assertEqual(1, text.count("pages: write"))
        for other in sorted((ROOT / ".github/workflows").glob("*.yml")):
            if other != DOCS_WORKFLOW:
                with self.subTest(workflow=other.name):
                    other_doc = yaml.safe_load(other.read_text(encoding="utf-8"))
                    scopes = [other_doc.get("permissions")] + [
                        job.get("permissions") for job in other_doc.get("jobs", {}).values()
                    ]
                    for scope in scopes:
                        if isinstance(scope, dict):
                            self.assertNotEqual("write", scope.get("pages"))
                    steps = [
                        step
                        for job in other_doc.get("jobs", {}).values()
                        for step in job.get("steps", [])
                    ]
                    for step in steps:
                        self.assertNotIn("deploy-pages@", step.get("uses", ""))
        self.assertNotIn("actions/cache", text)
        assert_pinned(self, text)

    def test_docs_release_asset_workflow_builds_read_only_and_uploads_write_once(self) -> None:
        text = DOCS_ASSET_WORKFLOW.read_text(encoding="utf-8")
        workflow = yaml.safe_load(text)
        self.assertEqual({"contents": "read"}, workflow["permissions"])
        triggers = workflow_triggers(workflow)
        self.assertEqual(["v*"], triggers["push"]["tags"])
        inputs = triggers["workflow_dispatch"]["inputs"]
        self.assertTrue(inputs["tag"]["required"])
        self.assertIs(False, inputs["replace"]["default"])
        build = workflow["jobs"]["build"]
        self.assertNotIn("permissions", build)
        upload = workflow["jobs"]["upload"]
        self.assertEqual("build", upload["needs"])
        self.assertEqual({"contents": "write", "actions": "write"}, upload["permissions"])
        checkout = next(step for step in upload["steps"] if "actions/checkout@" in step.get("uses", ""))
        self.assertEqual("main", checkout["with"]["ref"])
        runs = "\n".join(step.get("run", "") for step in upload["steps"])
        self.assertIn('git merge-base --is-ancestor "$COMMIT" HEAD', runs)
        self.assertIn("scripts/publish-release-asset.mjs", runs)
        self.assertIn("--wait-minutes 20", runs)
        self.assertIn("gh workflow run docs.yml", runs)
        self.assertIn("--ref main", runs)
        self.assertNotIn("--clobber", text)
        # release.yml keeps its guards; this workflow never edits it.
        self.assertNotIn("docs-site.tar.gz", RELEASE_WORKFLOW.read_text(encoding="utf-8"))
        assert_pinned(self, text)


def assert_pinned(case: unittest.TestCase, text: str) -> None:
    external_use = re.compile(r"^\s*(?:-\s+)?uses:\s+(\S+)", re.MULTILINE)
    refs = external_use.findall(text)
    case.assertTrue(refs)
    for ref in refs:
        case.assertRegex(ref, r"^[^@\s]+@[0-9a-f]{40}$")


def workflow_step(workflow: Path, job: str, name: str) -> dict:
    document = yaml.safe_load(workflow.read_text(encoding="utf-8"))
    matches = [
        step for step in document["jobs"][job]["steps"] if step.get("name") == name
    ]
    if len(matches) != 1:
        raise AssertionError(f"{workflow.name}: expected one {job} step named {name!r}")
    return matches[0]


class WorkflowStepExecutionTests(unittest.TestCase):
    """Execute workflow `run:` scripts under bash with stubbed tools on PATH."""

    def setUp(self) -> None:
        temp = tempfile.TemporaryDirectory(prefix="atlas-workflow-step-")
        self.addCleanup(temp.cleanup)
        self.temp = Path(temp.name)
        self.bin = self.temp / "bin"
        self.bin.mkdir()
        self.log = self.temp / "calls.log"
        self.log.touch()
        self.summary = self.temp / "summary.md"
        self.summary.touch()
        self.output = self.temp / "output.txt"
        self.output.touch()

    def _stub(self, name: str, body: str) -> None:
        path = self.bin / name
        path.write_text(
            "#!/usr/bin/env bash\n"
            f'{{ printf %s {name}; printf "\\t%s" "$@"; printf "\\n"; }} >> "$STUB_LOG"\n'
            + body,
            encoding="utf-8",
        )
        path.chmod(0o755)

    def _real_python3(self) -> None:
        path = self.bin / "python3"
        path.write_text(
            f'#!/usr/bin/env bash\nexec {shlex.quote(sys.executable)} "$@"\n',
            encoding="utf-8",
        )
        path.chmod(0o755)

    def _run(
        self, step: dict, env: dict[str, str], cwd: Path = ROOT
    ) -> subprocess.CompletedProcess:
        script = step["run"]
        self.assertNotIn("${{", script, "run script must take inputs from env only")
        script_path = self.temp / "step.sh"
        script_path.write_text(script, encoding="utf-8")
        full_env = {
            **os.environ,
            "PATH": f"{self.bin}{os.pathsep}{os.environ.get('PATH', '')}",
            "STUB_LOG": str(self.log),
            "GITHUB_STEP_SUMMARY": str(self.summary),
            "GITHUB_OUTPUT": str(self.output),
            **env,
        }
        return subprocess.run(
            ["bash", "--noprofile", "--norc", "-e", str(script_path)],
            cwd=cwd,
            env=full_env,
            capture_output=True,
            text=True,
        )

    def _calls(self, tool: str) -> list[list[str]]:
        return [
            line.split("\t")[1:]
            for line in self.log.read_text(encoding="utf-8").splitlines()
            if line.split("\t", 1)[0] == tool
        ]

    # --- CI pre-tag check (test job) ---------------------------------------

    def _run_pre_tag(self, exit_code: int) -> subprocess.CompletedProcess:
        self._stub("python3", f"exit {exit_code}\n")
        step = workflow_step(CI_WORKFLOW, "test", "Check tag readiness (CI refs equal package version)")
        self.assertEqual("pre_tag", step.get("id"))
        result = self._run(step, {})
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertEqual(
            [["scripts/release_readiness.py", "--pre-tag"]], self._calls("python3")
        )
        return result

    def test_pre_tag_pass_sets_tag_ready_true(self) -> None:
        result = self._run_pre_tag(0)
        self.assertEqual("tag_ready=true\n", self.output.read_text(encoding="utf-8"))
        self.assertNotIn("::warning", result.stdout)

    def test_pre_tag_block_sets_tag_ready_false_and_warns(self) -> None:
        result = self._run_pre_tag(1)
        self.assertEqual("tag_ready=false\n", self.output.read_text(encoding="utf-8"))
        self.assertIn("::warning title=Tagging blocked::", result.stdout)
        self.assertIn("release_readiness.py --pre-tag failed", result.stdout)
        self.assertNotIn("every CI ref", result.stdout)

    # --- CI readiness decision ---------------------------------------------

    def _run_decision(
        self,
        event: str,
        tag_ready: str,
        ref_type: str = "branch",
        ref_name: str = "main",
        no_site_guard: str = "success",
    ) -> tuple[subprocess.CompletedProcess, str]:
        step = workflow_step(CI_WORKFLOW, "readiness", "Record candidate decision")
        self.assertEqual("${{ needs.test.outputs.tag_ready }}", step["env"]["TAG_READY"])
        self.assertEqual(
            "${{ needs.no-site-guard.result }}", step["env"]["NO_SITE_GUARD_RESULT"]
        )
        result = self._run(
            step,
            {
                "TEST_RESULT": "success",
                "PACKAGE_RESULT": "success",
                "CONSUMER_RESULT": "success",
                "NO_SITE_GUARD_RESULT": no_site_guard,
                "EVENT_NAME": event,
                "REF_TYPE": ref_type,
                "REF_NAME": ref_name,
                "TAG_READY": tag_ready,
                "CANDIDATE_REVISION": "0" * 40,
            },
        )
        return result, self.summary.read_text(encoding="utf-8")

    def test_decision_ready_to_tag_only_when_tag_ready(self) -> None:
        for event in ("push", "workflow_dispatch"):
            with self.subTest(event=event):
                self.summary.write_text("", encoding="utf-8")
                result, summary = self._run_decision(event, "true")
                self.assertEqual(0, result.returncode, result.stderr)
                self.assertIn("pre_tag_decision=ready to tag\n", summary)
                self.assertNotIn("pre_tag_decision=blocked", summary)

    def test_decision_blocked_pre_tag_fails_only_on_manual_dispatch(self) -> None:
        for event, tag_ready, expected_exit in (
            ("push", "false", 0),
            ("push", "", 0),
            ("workflow_dispatch", "false", 1),
            ("workflow_dispatch", "", 1),
        ):
            with self.subTest(event=event, tag_ready=tag_ready):
                self.summary.write_text("", encoding="utf-8")
                result, summary = self._run_decision(event, tag_ready)
                self.assertEqual(expected_exit, result.returncode, result.stderr)
                self.assertIn(
                    "pre_tag_decision=blocked: pre-tag check failed\n",
                    summary,
                )
                self.assertNotIn("pre_tag_decision=ready to tag", summary)

    def test_decision_tag_and_pr_ignore_tag_ready(self) -> None:
        result, summary = self._run_decision("push", "false", "tag", "v9.9.9")
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertIn("release_validation_decision=ready to publish\n", summary)
        self.assertNotIn("pre_tag_decision", summary)

        self.summary.write_text("", encoding="utf-8")
        result, summary = self._run_decision("pull_request", "false", ref_name="55/merge")
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertIn("release_readiness_decision=pr-validated\n", summary)
        self.assertNotIn("pre_tag_decision", summary)

    def test_decision_blocked_when_no_site_guard_fails(self) -> None:
        for event, ref_type, ref_name in (
            ("push", "branch", "main"),
            ("pull_request", "branch", "55/merge"),
            ("push", "tag", "v9.9.9"),
        ):
            with self.subTest(event=event, ref_type=ref_type):
                self.summary.write_text("", encoding="utf-8")
                result, summary = self._run_decision(
                    event, "true", ref_type, ref_name, no_site_guard="failure"
                )
                self.assertEqual(1, result.returncode, result.stderr)
                self.assertIn("no_site_guard=failure\n", summary)
                self.assertIn("release_readiness_decision=blocked\n", summary)
                self.assertNotIn("pr-validated", summary)
                self.assertNotIn("ready to", summary)

    # --- Docs-branch guards (P1a) ------------------------------------------

    def _git(self, repo: Path, *args: str) -> str:
        return subprocess.run(
            [
                "git",
                "-c", "user.name=Atlas Test",
                "-c", "user.email=atlas-test@example.invalid",
                "-c", "commit.gpgsign=false",
                "-c", "tag.gpgsign=false",
                *args,
            ],
            cwd=repo,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()

    def _repo(self, files: tuple[str, ...]) -> Path:
        repo = self.temp / "repo"
        repo.mkdir()
        self._git(repo, "init", "-q")
        for name in ("README.md", *files):
            path = repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(f"{name}\n", encoding="utf-8")
        self._git(repo, "add", "-A")
        self._git(repo, "commit", "-q", "-m", "fixture")
        return repo

    def _default_branch_steps(self) -> list[tuple[str, dict]]:
        return [
            ("ci", workflow_step(CI_WORKFLOW, "no-site-guard", "Default branch guard (H1)")),
            ("release", workflow_step(RELEASE_WORKFLOW, "release", "Default branch guard (H1)")),
        ]

    def test_default_branch_guard_passes_only_for_main(self) -> None:
        for origin, step in self._default_branch_steps():
            for gh_body, expected_exit, expected_error in (
                ('echo main\n', 0, None),
                ('echo docs\n', 1, "::error title=Default branch is not main::"),
                ('echo "boom" >&2\nexit 1\n', 1, "::error title=Default branch guard::"),
                ('exit 0\n', 1, "::error title=Default branch guard::"),
            ):
                with self.subTest(origin=origin, gh=gh_body):
                    self.log.write_text("", encoding="utf-8")
                    self.summary.write_text("", encoding="utf-8")
                    self._stub("gh", gh_body)
                    result = self._run(
                        step, {"GH_TOKEN": "stub-token", "REPO": "owner/atlas"}
                    )
                    self.assertEqual(
                        expected_exit, result.returncode, result.stdout + result.stderr
                    )
                    self.assertEqual(
                        [["api", "repos/owner/atlas", "--jq", ".default_branch"]],
                        self._calls("gh"),
                    )
                    summary = self.summary.read_text(encoding="utf-8")
                    if expected_error is None:
                        self.assertIn("default_branch=main\n", summary)
                        self.assertNotIn("::error", result.stdout)
                    else:
                        self.assertIn(expected_error, result.stdout)
                        self.assertNotIn("default_branch=main", summary)
                    if gh_body == 'echo docs\n':
                        self.assertIn("ship the docs branch", result.stdout)
                        self.assertIn("H1", result.stdout)

    def test_default_branch_guard_is_identical_in_ci_and_release(self) -> None:
        (_, ci), (_, release) = self._default_branch_steps()
        self.assertEqual(ci["run"], release["run"])
        self.assertEqual("${{ github.token }}", ci["env"]["GH_TOKEN"])
        self.assertEqual("${{ secrets.GITHUB_TOKEN }}", release["env"]["GH_TOKEN"])
        for step in (ci, release):
            self.assertEqual("${{ github.repository }}", step["env"]["REPO"])

    def test_no_site_tree_passes_without_site(self) -> None:
        repo = self._repo(("docs/guide.md", "site-notes.md", "website/index.md"))
        step = workflow_step(CI_WORKFLOW, "no-site-guard", "No site/ in the package tree")
        result = self._run(step, {}, cwd=repo)
        self.assertEqual(0, result.returncode, result.stdout + result.stderr)
        self.assertNotIn("::error", result.stdout)

    def test_no_site_tree_fails_for_site_or_docs_branch_marker(self) -> None:
        step = workflow_step(CI_WORKFLOW, "no-site-guard", "No site/ in the package tree")
        for offending in (
            "site/index.md",
            "DOCS_BRANCH_SENTINEL.md",
            "nested/DOCS_BRANCH_SENTINEL.md",
        ):
            with self.subTest(path=offending):
                repo = self._repo((offending,))
                result = self._run(step, {}, cwd=repo)
                self.assertEqual(1, result.returncode, result.stdout + result.stderr)
                self.assertIn("::error title=site/ found on main::", result.stdout)
                self.assertIn(f"{offending}\n", result.stdout)
                self.assertIn("orphan docs branch", result.stdout)
                shutil.rmtree(repo)

    def _stub_step(self) -> dict:
        return workflow_step(CI_WORKFLOW, "no-site-guard", "Docs workflow on main stays a stub")

    def test_consumer_install_fails_when_the_docs_site_leaks(self) -> None:
        self._stub(
            "apm",
            'if [ "$1" = install ]; then\n'
            "  mkdir -p .agents/skills/atlas\n"
            "  touch .agents/skills/atlas/SKILL.md\n"
            '  if [ -n "$LEAK" ]; then mkdir -p "$(dirname "$LEAK")"; touch "$LEAK"; fi\n'
            "fi\n",
        )
        step = workflow_step(
            CI_WORKFLOW, "consumer", "Install checked-out package into a disposable consumer"
        )
        for index, (leak, expected_exit) in enumerate(
            (
                ("", 0),
                ("apm_modules/pkg/.apm/docs/astro.config.mjs", 0),
                (".agents/skills/atlas/.apm/docs/astro.config.mjs", 1),
                (".agents/skills/atlas/src/content.config.ts", 1),
                (".github/skills/atlas/src/content/docs/index.md", 1),
            )
        ):
            with self.subTest(leak=leak):
                runner_temp = self.temp / f"runner-{index}"
                runner_temp.mkdir()
                result = self._run(
                    step,
                    {
                        "RUNNER_TEMP": str(runner_temp),
                        "GITHUB_WORKSPACE": str(ROOT),
                        "TARGETS": "agent-skills",
                        "LEAK": leak,
                    },
                )
                self.assertEqual(
                    expected_exit, result.returncode, result.stdout + result.stderr
                )
                if expected_exit:
                    self.assertIn(
                        "::error title=Docs site installed into consumer::", result.stdout
                    )
                else:
                    self.assertNotIn("::error", result.stdout)

    def test_docs_confinement_step_rejects_astro_sources_outside_apm_docs(self) -> None:
        step = workflow_step(DOCS_WORKFLOW, "build", "Docs site stays inside .apm/docs")
        for files, expected_exit in (
            ((".apm/docs/astro.config.mjs", ".apm/docs/src/content/docs/index.md"), 0),
            (("docs/astro.config.mjs",), 1),
            (("website/src/content/docs/guide.md",), 1),
            (("site2/src/content.config.ts",), 1),
        ):
            with self.subTest(files=files):
                repo = self._repo(files)
                result = self._run(step, {}, cwd=repo)
                self.assertEqual(
                    expected_exit, result.returncode, result.stdout + result.stderr
                )
                if expected_exit:
                    self.assertIn(
                        "::error title=Docs site outside .apm/docs::", result.stdout
                    )
                    self.assertIn(f"{files[0]}\n", result.stdout)
                else:
                    self.assertIn(
                        "docs_confinement=pass\n", self.summary.read_text(encoding="utf-8")
                    )
                shutil.rmtree(repo)

    def test_docs_backfill_upload_refuses_tags_off_main(self) -> None:
        step = workflow_step(
            DOCS_WORKFLOW, "backfill-release-assets", "Attach missing archives (write-once)"
        )
        repo = self._repo((".apm/docs/astro.config.mjs",))
        self._git(repo, "tag", "v0.15.0")
        on_main = self._git(repo, "rev-parse", "HEAD")
        self._git(repo, "update-ref", "refs/remotes/origin/main", "HEAD")
        self._git(repo, "checkout", "-q", "-b", "hotfix")
        (repo / "fix.md").write_text("fix\n", encoding="utf-8")
        self._git(repo, "add", "-A")
        self._git(repo, "commit", "-q", "-m", "off main")
        self._git(repo, "tag", "v0.15.1")
        off_main = self._git(repo, "rev-parse", "HEAD")
        self._stub("node", "exit 0\n")
        runner_temp = self.temp / "runner"
        env = {
            "GITHUB_WORKSPACE": str(repo),
            "RUNNER_TEMP": str(runner_temp),
            "REPO": "example-org/atlas",
        }

        def run(*tags: str) -> subprocess.CompletedProcess:
            shutil.rmtree(runner_temp, ignore_errors=True)
            for tag in tags:
                (runner_temp / "backfill" / tag).mkdir(parents=True)
            self.log.write_text("", encoding="utf-8")
            return self._run(step, env, cwd=repo)

        # One off-main tag fails the step before anything is uploaded.
        result = run("v0.15.0", "v0.15.1")
        self.assertEqual(1, result.returncode, result.stdout + result.stderr)
        self.assertIn(f"::error title=Tag not on main::v0.15.1 ({off_main})", result.stdout)
        self.assertEqual([], self._calls("node"))

        result = run("v0.15.0")
        self.assertEqual(0, result.returncode, result.stdout + result.stderr)
        self.assertEqual(
            [[
                "scripts/publish-release-asset.mjs",
                "--repo", "example-org/atlas",
                "--tag", "v0.15.0",
                "--commit", on_main,
                "--dir", str(runner_temp / "backfill" / "v0.15.0"),
                "--replace", "false",
                "--wait-minutes", "0",
            ]],
            self._calls("node"),
        )

        # Without a main ref to check against, the guard fails closed.
        self._git(repo, "update-ref", "-d", "refs/remotes/origin/main")
        result = run("v0.15.0")
        self.assertEqual(1, result.returncode, result.stdout + result.stderr)
        self.assertIn("::error title=Tag not on main::v0.15.0", result.stdout)
        self.assertEqual([], self._calls("node"))

    def test_docs_stub_guard_passes_for_repository_stub(self) -> None:
        result = self._run(self._stub_step(), {})
        self.assertEqual(0, result.returncode, result.stdout + result.stderr)
        self.assertNotIn("::error", result.stdout)

    def test_docs_stub_guard_fails_for_non_stub(self) -> None:
        stub = DOCS_SITE_WORKFLOW.read_text(encoding="utf-8")
        checkout = "actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09"
        variants = {
            "push": stub.replace("on:\n", "on:\n  push:\n    branches: [docs]\n", 1),
            "uses": stub + f"      - uses: {checkout} # v5\n",
            "no-marker": stub.replace("# atlas-docs-stub: do not replace\n", "", 1),
            "pages-write": stub.replace(
                "  contents: read\n", "  contents: read\n  pages: write\n", 1
            ),
            "flow-push": stub.replace("on:\n", "on: [push]\nx-on:\n", 1),
            "too-long": stub + "# padding\n" * 60,
            "missing": None,
        }
        for label, text in variants.items():
            with self.subTest(variant=label):
                copy = self.temp / label
                workflows = copy / ".github/workflows"
                workflows.mkdir(parents=True)
                if text is not None:
                    self.assertNotEqual(stub, text)
                    (workflows / "docs-site.yml").write_text(text, encoding="utf-8")
                result = self._run(self._stub_step(), {}, cwd=copy)
                self.assertEqual(1, result.returncode, result.stdout + result.stderr)
                self.assertIn("::error title=docs-site.yml is not the stub::", result.stdout)

    def _run_release_tree_guard(self, files: tuple[str, ...]) -> subprocess.CompletedProcess:
        repo = self._repo(files)
        self._git(repo, "tag", "-a", "v9.9.9", "-m", "fixture tag")
        # A later commit on the branch must not affect the tagged tree.
        (repo / "later.md").write_text("later\n", encoding="utf-8")
        self._git(repo, "add", "-A")
        self._git(repo, "commit", "-q", "-m", "later")
        step = workflow_step(RELEASE_WORKFLOW, "release", "Release tree guard (H4)")
        self.assertEqual("release-tree-guard", step.get("id"))
        return self._run(
            step,
            {"GITHUB_REF": "refs/tags/v9.9.9", "GITHUB_REF_NAME": "v9.9.9"},
            cwd=repo,
        )

    def test_release_tree_guard_passes_without_site(self) -> None:
        result = self._run_release_tree_guard(("docs/guide.md", "site-notes.md"))
        self.assertEqual(0, result.returncode, result.stdout + result.stderr)
        summary = self.summary.read_text(encoding="utf-8")
        self.assertIn("release_tree_guard=pass\n", summary)
        self.assertIn("tag=v9.9.9\n", summary)

    def test_release_tree_guard_fails_for_site_in_tag(self) -> None:
        for offending in ("site/x.md", "nested/DOCS_BRANCH_SENTINEL.md"):
            with self.subTest(path=offending):
                self.summary.write_text("", encoding="utf-8")
                result = self._run_release_tree_guard((offending,))
                self.assertEqual(1, result.returncode, result.stdout + result.stderr)
                self.assertIn("::error title=Release tree contains site/::", result.stdout)
                self.assertIn(f"{offending}\n", result.stdout)
                self.assertNotIn(
                    "release_tree_guard=pass", self.summary.read_text(encoding="utf-8")
                )
                shutil.rmtree(self.temp / "repo")

    def test_release_tree_guard_fails_closed_for_unknown_tag(self) -> None:
        repo = self._repo(())
        step = workflow_step(RELEASE_WORKFLOW, "release", "Release tree guard (H4)")
        result = self._run(
            step, {"GITHUB_REF": "refs/tags/v0.0.0", "GITHUB_REF_NAME": "v0.0.0"}, cwd=repo
        )
        self.assertNotEqual(0, result.returncode)
        self.assertNotIn("release_tree_guard=pass", self.summary.read_text(encoding="utf-8"))

    # --- Release workflow: idempotent GitHub release creation --------------

    def _run_release(
        self,
        tag: str,
        existing: str | None,
        draft: bool | str = False,
        expected_exit: int = 0,
    ) -> subprocess.CompletedProcess:
        self._real_python3()
        self._stub(
            "gh",
            'if [ "$1 $2" = "release view" ]; then\n'
            '  if [ -n "${STUB_EXISTING_PRERELEASE:-}" ]; then\n'
            '    echo "${STUB_EXISTING_DRAFT:-false} $STUB_EXISTING_PRERELEASE"\n'
            "    exit 0\n"
            "  fi\n"
            '  echo "release not found" >&2\n'
            "  exit 1\n"
            "fi\n"
            '[ "$1 $2" = "release create" ] && exit 0\n'
            'echo "unexpected gh call: $*" >&2\n'
            "exit 64\n",
        )
        step = workflow_step(RELEASE_WORKFLOW, "release", "Create GitHub release")
        env = {"GITHUB_REF_NAME": tag, "GH_TOKEN": "stub-token"}
        if existing is not None:
            env["STUB_EXISTING_PRERELEASE"] = existing
            if isinstance(draft, str):
                env["STUB_EXISTING_DRAFT"] = draft
            else:
                env["STUB_EXISTING_DRAFT"] = "true" if draft else "false"
        result = self._run(step, env)
        self.assertEqual(expected_exit, result.returncode, result.stdout + result.stderr)
        self.assertEqual(
            [[
                "release", "view", tag,
                "--json", "tagName,isDraft,isPrerelease",
                "--jq", '"\\(.isDraft) \\(.isPrerelease)"',
            ]],
            [call for call in self._calls("gh") if call[:2] == ["release", "view"]],
        )
        return result

    def _creates(self) -> list[list[str]]:
        return [call for call in self._calls("gh") if call[:2] == ["release", "create"]]

    def test_release_absent_is_created_with_prerelease_flag(self) -> None:
        tag = "v0.13.0-beta.13"
        result = self._run_release(tag, None)
        self.assertEqual(
            [["release", "create", tag, "--verify-tag", "--generate-notes",
              "--title", tag, "--prerelease"]],
            self._creates(),
        )
        self.assertIn(f"prerelease=true (tag {tag})", result.stdout)
        self.assertNotIn("::warning", result.stdout)

    def test_release_absent_stable_tag_is_created_without_prerelease_flag(self) -> None:
        tag = "v1.0.0"
        result = self._run_release(tag, None)
        self.assertEqual(
            [["release", "create", tag, "--verify-tag", "--generate-notes", "--title", tag]],
            self._creates(),
        )
        self.assertIn(f"prerelease=false (tag {tag})", result.stdout)

    def test_existing_matching_release_is_left_unchanged(self) -> None:
        for tag, existing in (("v0.13.0-beta.13", "true"), ("v1.0.0", "false")):
            with self.subTest(tag=tag):
                self.log.write_text("", encoding="utf-8")
                result = self._run_release(tag, existing)
                self.assertEqual([], self._creates())
                self.assertIn("::notice title=Release already exists::", result.stdout)
                self.assertIn(
                    f"existing_prerelease={existing} expected_prerelease={existing}",
                    result.stdout,
                )
                self.assertNotIn("::warning", result.stdout)

    def test_existing_release_with_different_prerelease_flag_warns(self) -> None:
        for tag, existing, expected in (
            ("v0.13.0-beta.13", "false", "true"),
            ("v1.0.0", "true", "false"),
        ):
            with self.subTest(tag=tag):
                self.log.write_text("", encoding="utf-8")
                result = self._run_release(tag, existing)
                self.assertEqual([], self._creates())
                self.assertIn("::notice title=Release already exists::", result.stdout)
                self.assertIn(
                    f"::warning title=Prerelease flag mismatch::Existing release {tag} "
                    f"has prerelease={existing}; this workflow would have set "
                    f"prerelease={expected}.",
                    result.stdout,
                )

    def test_existing_draft_release_fails_closed(self) -> None:
        for tag, existing in (("v0.13.0-beta.13", "true"), ("v1.0.0", "false")):
            with self.subTest(tag=tag):
                self.log.write_text("", encoding="utf-8")
                result = self._run_release(tag, existing, draft=True, expected_exit=1)
                self.assertIn(
                    f"::error title=Release is a draft::GitHub release {tag} exists "
                    "but is still a draft; publish it (or delete it) and re-run this "
                    "workflow.",
                    result.stdout,
                )
                self.assertEqual([], self._creates())
                self.assertEqual(
                    [],
                    [call for call in self._calls("gh") if call[:2] != ["release", "view"]],
                )
                self.assertNotIn("::notice title=Release already exists::", result.stdout)

    def test_existing_release_with_unreadable_draft_state_fails_closed(self) -> None:
        for tag, existing in (("v0.13.0-beta.13", "true"), ("v1.0.0", "false")):
            with self.subTest(tag=tag):
                self.log.write_text("", encoding="utf-8")
                result = self._run_release(tag, existing, draft="null", expected_exit=1)
                self.assertIn(
                    f"::error title=Unknown release state::Could not read the draft "
                    f"state of GitHub release {tag} (got 'null {existing}').",
                    result.stdout,
                )
                self.assertEqual([], self._creates())
                self.assertEqual(
                    [],
                    [call for call in self._calls("gh") if call[:2] != ["release", "view"]],
                )
                self.assertNotIn("::notice title=Release already exists::", result.stdout)

    # --- atlas-rs release: build and provenance bound to the tag's commit --

    def test_rust_release_builds_only_the_commit_its_provenance_names(self) -> None:
        workflow = yaml.safe_load(RUST_RELEASE_WORKFLOW.read_text(encoding="utf-8"))
        jobs = workflow["jobs"]
        self.assertEqual("${{ steps.source.outputs.commit }}", jobs["prepare"]["outputs"]["commit"])
        names = [step.get("name") for step in jobs["prepare"]["steps"]]
        self.assertLess(names.index("Bind the build to the tag's commit"), names.index("Check version surfaces (Cargo.toml included)"))
        checkouts = [step for step in jobs["build"]["steps"] if str(step.get("uses", "")).startswith("actions/checkout@")]
        self.assertEqual([{"ref": "${{ needs.prepare.outputs.commit }}"}], [step["with"] for step in checkouts])

        step = workflow_step(RUST_RELEASE_WORKFLOW, "prepare", "Bind the build to the tag's commit")
        self.assertEqual("source", step.get("id"))
        repo = self._repo(())
        tagged = self._git(repo, "rev-parse", "HEAD")
        self._git(repo, "tag", "-a", "-m", "release", "v9.9.9")
        self._git(repo, "tag", "rust-v9.9.9")
        tag_object = self._git(repo, "rev-parse", "v9.9.9")
        (repo / "later.md").write_text("later\n", encoding="utf-8")
        self._git(repo, "add", "-A")
        self._git(repo, "commit", "-q", "-m", "later")
        later = self._git(repo, "rev-parse", "HEAD")
        self._git(repo, "checkout", "-q", "v9.9.9")
        for tag, ref, sha, error in (
            ("v9.9.9", "refs/tags/v9.9.9", tagged, None),
            ("rust-v9.9.9", "refs/tags/rust-v9.9.9", tagged, None),
            ("v9.9.9", "refs/tags/v9.9.9", tag_object, None),
            # Dispatched from main: provenance would name main and its head, not the tag's commit.
            ("v9.9.9", "refs/heads/main", later, "::error title=Run from the tag::"),
            ("v9.9.9", "refs/heads/main", tagged, "::error title=Run from the tag::"),
            ("v9.9.9", "refs/tags/rust-v9.9.9", tagged, "::error title=Run from the tag::"),
            # The tag no longer points at the run's commit.
            ("v9.9.9", "refs/tags/v9.9.9", later, "::error title=Tag moved::"),
            ("v9.9.9", "refs/tags/v9.9.9", "0" * 40, "::error title=Tag moved::"),
        ):
            with self.subTest(tag=tag, ref=ref, sha=sha):
                self.output.write_text("", encoding="utf-8")
                result = self._run(step, {"RELEASE_TAG": tag, "GITHUB_REF": ref, "GITHUB_SHA": sha}, cwd=repo)
                if error is None:
                    self.assertEqual(0, result.returncode, result.stdout + result.stderr)
                    self.assertEqual(f"commit={tagged}\n", self.output.read_text(encoding="utf-8"))
                else:
                    self.assertEqual(1, result.returncode, result.stdout + result.stderr)
                    self.assertIn(error, result.stdout)
                    self.assertEqual("", self.output.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()

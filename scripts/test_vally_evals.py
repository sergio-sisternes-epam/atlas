#!/usr/bin/env python3
"""Static contract tests for the Atlas Vally eval specs.

These checks never run the ``vally`` binary or any agent trial, so they work
on stock GitHub runners. ``vally lint --strict`` remains the schema authority.
"""

from __future__ import annotations

import os
import unittest
from pathlib import Path

import yaml


ROOT = Path(__file__).resolve().parents[1]
EVALS_LINK = ROOT / "evals"
EVALS_SOURCE = ROOT / ".apm" / "evals"
SPECS = ("triggers", "behavior")
ALLOWED_TYPES = {"capability", "regression"}


def load(name: str) -> dict:
    with (EVALS_LINK / f"{name}.eval.yaml").open(encoding="utf-8") as handle:
        return yaml.safe_load(handle)


def invocation_config(stimulus: dict) -> dict:
    configs = [
        grader.get("config", {})
        for grader in stimulus.get("graders", [])
        if grader.get("type") == "skill-invocation"
    ]
    return configs[0] if len(configs) == 1 else {}


class VallyEvalPackagingTests(unittest.TestCase):
    def test_evals_entry_is_a_symlink_into_apm_subtree(self) -> None:
        # APM copies a root-SKILL.md package's whole tree into consumers but
        # skips .apm/ and symlinks, so the specs must live under .apm/evals.
        self.assertTrue(EVALS_LINK.is_symlink(), "evals must be a symlink")
        self.assertEqual(os.readlink(EVALS_LINK), ".apm/evals")
        self.assertEqual(EVALS_LINK.resolve(), EVALS_SOURCE.resolve())

    def test_no_eval_spec_is_reachable_by_the_root_skill_copy(self) -> None:
        reachable = []
        for parent, directories, files in os.walk(ROOT, followlinks=False):
            directories[:] = [
                name
                for name in directories
                if name not in {".git", ".apm"}
                and not (Path(parent) / name).is_symlink()
            ]
            reachable.extend(
                Path(parent, name).relative_to(ROOT).as_posix()
                for name in files
                if name.endswith(".eval.yaml")
            )
        self.assertEqual(reachable, [])


class VallyEvalSpecTests(unittest.TestCase):
    def test_spec_headers_and_skill_root(self) -> None:
        for name in SPECS:
            with self.subTest(spec=name):
                spec = load(name)
                self.assertEqual(spec["name"], f"atlas-{name}")
                self.assertTrue(spec["description"].strip())
                self.assertIn(spec["type"], ALLOWED_TYPES)
                # Vally resolves skills lexically from the evals/ path.
                self.assertEqual(spec["agent_environment"]["skills"], [".."])
                self.assertTrue((EVALS_LINK.parent / "SKILL.md").is_file())

    def test_stimulus_names_are_unique_and_prompts_present(self) -> None:
        for name in SPECS:
            with self.subTest(spec=name):
                stimuli = load(name)["stimuli"]
                names = [stimulus["name"] for stimulus in stimuli]
                self.assertEqual(len(names), len(set(names)))
                for stimulus in stimuli:
                    self.assertTrue(stimulus["prompt"].strip(), stimulus["name"])

    def test_triggers_have_positive_and_negative_routing(self) -> None:
        positives, negatives = [], []
        for stimulus in load("triggers")["stimuli"]:
            config = invocation_config(stimulus)
            if config.get("required") == ["atlas"]:
                positives.append(stimulus["name"])
            elif config.get("disallowed") == ["atlas"]:
                negatives.append(stimulus["name"])
            else:
                self.fail(f"{stimulus['name']} lacks an atlas routing grader")
        topics = (
            "mount", "init", "recall", "remember", "compile", "schema", "help",
            "raw", "jdex",
        )
        for topic in topics:
            with self.subTest(topic=topic):
                self.assertTrue(any(topic in name for name in positives))
        self.assertGreaterEqual(len(negatives), 5)
        self.assertTrue(any("raw" in name for name in negatives))
        self.assertTrue(any("johnny-decimal" in name for name in negatives))

    def test_behavior_uses_invocation_and_binary_rubric_graders(self) -> None:
        stimuli = load("behavior")["stimuli"]
        for stimulus in stimuli:
            with self.subTest(stimulus=stimulus["name"]):
                self.assertGreaterEqual(len(stimulus["rubric"]), 2)
                self.assertEqual(invocation_config(stimulus), {"required": ["atlas"]})
                prompts = [
                    grader["config"]
                    for grader in stimulus["graders"]
                    if grader["type"] == "prompt"
                ]
                self.assertEqual(len(prompts), 1)
                self.assertEqual(prompts[0]["scoring"], "binary")
                self.assertEqual(prompts[0]["threshold"], 1)
        names = {stimulus["name"] for stimulus in stimuli}
        for required in (
            "raw-admission-fails-closed",
            "raw-provenance-and-disagreement",
            "raw-recall-isolation",
            "jdex-registry-before-layout",
            "jdex-relocation-steward-approval",
            "jdex-archive-scopes",
            "remember-blocked-by-compile",
        ):
            self.assertIn(required, names)


if __name__ == "__main__":
    unittest.main()

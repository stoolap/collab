"""Test the release gate with recorded-format CI results and no GitHub access."""

import json
import subprocess
import unittest
from unittest.mock import patch

from release import ci_gate


REPO = "owner/repo"
COMMIT = "1" * 40


def run_record(**changes):
    return {"path": f"{REPO}/.github/workflows/ci.yml@main", "head_sha": COMMIT, "head_branch": "main",
            "event": "push", "run_number": 12, "run_attempt": 1, "status": "completed", "conclusion": "success"} | changes


class GateTest(unittest.TestCase):
    def setUp(self):
        self.pages = []
        self.calls = self.enterContext(patch.object(subprocess, "check_output", side_effect=self.output))
        self.ancestor = self.enterContext(patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0)))

    def output(self, args, **kwargs):
        if args == ("git", "rev-parse", "HEAD"):
            return COMMIT + "\n"
        self.assertEqual(args, ("gh", "api", "--paginate", "--slurp", "--method", "GET",
                                f"repos/{REPO}/actions/workflows/ci.yml/runs", "-f", "branch=main",
                                "-f", "event=push", "-f", f"head_sha={COMMIT}"))
        return json.dumps([{"workflow_runs": page} for page in self.pages])

    def test_refuses_commit_not_on_main_before_querying_ci(self):
        self.ancestor.return_value = subprocess.CompletedProcess([], 1)
        with self.assertRaisesRegex(ci_gate.GateRefusal, "not on main"):
            ci_gate.require_ci(REPO)
        self.ancestor.assert_called_once_with(("git", "merge-base", "--is-ancestor", COMMIT, "refs/remotes/origin/main"),
                                              check=False, stderr=subprocess.DEVNULL)
        self.calls.assert_called_once()

    def test_accepts_exact_ci_push(self):
        self.pages = [[run_record()]]
        ci_gate.require_ci(REPO)

    def test_refuses_absent_or_unrelated_runs(self):
        for page in ([], [run_record(event="pull_request")], [run_record(head_branch="dev")],
                     [run_record(path=".github/workflows/other.yml")], [run_record(head_sha="2" * 40)]):
            with self.subTest(page=page), self.assertRaisesRegex(ci_gate.GateRefusal, "missing or not successful"):
                self.pages = [page]
                ci_gate.require_ci(REPO)

    def test_only_the_latest_attempt_counts(self):
        for status, conclusion in (("completed", "failure"), ("completed", "cancelled"), ("in_progress", None)):
            with self.subTest(status=status, conclusion=conclusion), self.assertRaisesRegex(ci_gate.GateRefusal, "not successful"):
                self.pages = [[run_record()], [run_record(run_attempt=2, status=status, conclusion=conclusion)]]
                ci_gate.require_ci(REPO)

    def test_does_not_count_an_old_successful_run(self):
        self.pages = [[run_record(), run_record(run_number=13, conclusion="failure")]]
        with self.assertRaisesRegex(ci_gate.GateRefusal, "not successful"):
            ci_gate.require_ci(REPO)

"""Require a successful CI push at the exact commit being released."""

import json
import os
import subprocess
import sys


WORKFLOW = ".github/workflows/ci.yml"


class GateRefusal(Exception):
    pass


def check_output(*args):
    return subprocess.check_output(args, text=True, stderr=subprocess.DEVNULL).strip()


def require_ci(repo):
    commit = check_output("git", "rev-parse", "HEAD")
    result = subprocess.run(("git", "merge-base", "--is-ancestor", commit, "refs/remotes/origin/main"),
                            check=False, stderr=subprocess.DEVNULL)
    if result.returncode:
        raise GateRefusal("The tag commit is not on main.")

    # The API returns the current status and conclusion of each run, not the
    # conclusions of earlier attempts. Do not filter by success before sorting.
    endpoint = f"repos/{repo}/actions/workflows/ci.yml/runs"
    pages = json.loads(check_output("gh", "api", "--paginate", "--slurp", "--method", "GET", endpoint,
                                    "-f", "branch=main", "-f", "event=push", "-f", f"head_sha={commit}"))
    paths = {WORKFLOW, f"{repo}/{WORKFLOW}"}
    runs = (run for page in pages for run in page["workflow_runs"]
            if run["path"].partition("@")[0] in paths and run["head_sha"] == commit
            and run["head_branch"] == "main" and run["event"] == "push")
    latest = max(runs, key=lambda run: (run["run_number"], run["run_attempt"]), default=None)
    if latest is None or latest["status"] != "completed" or latest["conclusion"] != "success":
        raise GateRefusal("The latest CI push on main for this tag commit is missing or not successful.")


if __name__ == "__main__":
    try:
        require_ci(os.environ["GITHUB_REPOSITORY"])
    except GateRefusal as error:
        sys.exit(f"::error::{error}")
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError):
        sys.exit("::error::Could not verify the tag commit and its CI run.")

"""Keep hosted Rust checks on the same toolchain as the local project check."""

import re
import unittest
from pathlib import Path


# To raise the pin, change the version here and in the workflows, update the machines, and run the project check.
RUST_VERSION = "1.101.0"
WORKFLOWS = Path(__file__).resolve().parents[1] / ".github/workflows"


class RustToolchainTest(unittest.TestCase):
    def test_workflows_pin_rust(self):
        installs = 0
        for workflow in sorted(WORKFLOWS.glob("*.y*ml")):
            for number, line in enumerate(workflow.read_text(encoding="utf-8").splitlines(), 1):
                match = re.match(r"\s*(?:-\s*)?uses:\s*['\"]?dtolnay/rust-toolchain(?:@([^'\"\s#]+))?", line)
                if match:
                    installs += 1
                    with self.subTest(workflow=workflow.name, line=number):
                        self.assertEqual(match[1], RUST_VERSION)
        self.assertGreater(installs, 0)

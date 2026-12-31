import importlib.util
import json
from pathlib import Path
import stat
import tempfile
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location("rules_replay", Path(__file__).with_name("rules-replay.py"))
replay = importlib.util.module_from_spec(spec)
spec.loader.exec_module(replay)


class RulesReplay(unittest.TestCase):
    def test_compares_both_directions_and_keeps_details_private(self):
        def decision(binary, _data, _home, _cwd, command):
            if (binary, command) in (("before", "echo sample-two"), ("after", "echo sample-one")):
                return True, "private reason"
            return False, None

        with tempfile.TemporaryDirectory() as folder, patch.object(replay, "hook", decision):
            counts, changes = replay.compare("before", "after", replay.FIXTURE, Path(folder))
            self.assertEqual(counts, dict(commands=3, allowed_to_refused=[1], refused_to_allowed=[2]))
            self.assertNotIn("sample", json.dumps(counts))
            report = Path(folder) / "report"
            replay.private_write(report, changes)
            self.assertEqual(stat.S_IMODE(report.stat().st_mode), 0o600)
            self.assertEqual([json.loads(line) for line in report.read_text().splitlines()], changes)
            self.assertEqual(changes[0]["after"], "private reason")
            self.assertEqual(changes[1]["before"], "private reason")

    def test_extracts_only_assistant_bash_calls(self):
        with tempfile.TemporaryDirectory() as folder:
            transcript = Path(folder) / "session.jsonl"
            bash = dict(type="tool_use", name="Bash", input={"command": "echo synthetic"})
            rows = [dict(type=kind, message={"content": [bash, dict(bash, name="Read")]})
                    for kind in ("assistant", "user")]
            replay.private_write(transcript, rows)
            self.assertEqual(list(replay.extract([transcript])), [{"c": "echo synthetic"}])

    def test_invalid_hook_output_does_not_allow_the_command(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(replay.subprocess, "run") as run:
            run.return_value.stdout = '{"secret":"do not print"}'
            with self.assertRaisesRegex(RuntimeError, r"^Cannot compare command on line 1\.$"):
                replay.compare("before", "after", replay.FIXTURE, Path(folder))


if __name__ == "__main__":
    unittest.main()

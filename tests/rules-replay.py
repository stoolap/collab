#!/usr/bin/env python3
"""Compare rule decisions without running the recorded commands."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


FIXTURE = Path(__file__).with_name("rules-replay-fixture.jsonl")


def scratch():
    return Path(tempfile.mkdtemp(prefix="collab-rules-replay-", dir="/tmp"))


def private_write(path, rows):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as output:
        for row in rows:
            print(json.dumps(row), file=output)


def extract(transcripts):
    for transcript in transcripts:
        with transcript.open(encoding="utf-8") as source:
            for line in source:
                row = json.loads(line)
                if row.get("type") != "assistant":
                    continue
                for part in row["message"]["content"]:
                    if part.get("type") == "tool_use" and part.get("name") == "Bash":
                        command = part["input"]["command"]
                        if not isinstance(command, str):
                            raise ValueError
                        yield {"c": command}


def hook(binary, data, home, cwd, command):
    event = dict(hook_event_name="PreToolUse", session_id="fake", tool_use_id="fake",
                 permission_mode="default", cwd=str(cwd), tool_name="Bash",
                 tool_input={"command": command})
    result = subprocess.run(
        [binary, "hook", data, "member"], input=json.dumps(event), text=True,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=True, timeout=30,
        cwd=cwd, env={"HOME": str(home), "USER": "probe", "PATH": os.defpath},
    )
    if not result.stdout.strip():
        return False, None
    decision = json.loads(result.stdout)["hookSpecificOutput"]
    verdict = decision["permissionDecision"]
    if verdict not in ("allow", "ask", "deny"):
        raise ValueError
    return verdict != "allow", decision.get("permissionDecisionReason")


def compare(before, after, commands, folder):
    home = folder / "home"
    data = home / ".collab" / "collab" / "probe"
    cwd = data / "worktrees" / "member"
    for path in (cwd, cwd.with_name("other"), data / "main", data / "env"):
        path.mkdir(parents=True)
    (data / "trust").write_text("v1\n", encoding="utf-8")
    (data / "build-dir").write_text("/tmp\n", encoding="utf-8")
    summary = {"commands": 0, "allowed_to_refused": [], "refused_to_allowed": []}
    changes = []
    with commands.open(encoding="utf-8") as source:
        for number, line in enumerate(source, 1):
            try:
                command = json.loads(line)["c"]
                if not isinstance(command, str):
                    raise ValueError
                old, old_reason = hook(before, data, home, cwd, command)
                new, new_reason = hook(after, data, home, cwd, command)
            except (ValueError, TypeError, KeyError, OSError, subprocess.SubprocessError):
                raise RuntimeError(f"Cannot compare command on line {number}.") from None
            summary["commands"] = number
            if old != new:
                direction = "allowed_to_refused" if new else "refused_to_allowed"
                summary[direction].append(number)
                changes.append(dict(line=number, direction=direction, command=command,
                                    before=old_reason, after=new_reason))
    return summary, changes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    replay = modes.add_parser("compare")
    replay.add_argument("before", type=Path)
    replay.add_argument("after", type=Path)
    inputs = replay.add_mutually_exclusive_group(required=True)
    inputs.add_argument("commands", nargs="?", type=Path)
    inputs.add_argument("--show-fixture", action="store_true")
    export = modes.add_parser("extract")
    export.add_argument("transcripts", nargs="+", type=Path)
    args = parser.parse_args()
    try:
        if args.mode == "extract":
            # Read all inputs first: do not leave a partial command file.
            rows = list(extract(args.transcripts))
            path = scratch() / "commands.jsonl"
            private_write(path, rows)
            print(path)
        else:
            with tempfile.TemporaryDirectory(prefix="collab-rules-home-", dir="/tmp") as home:
                counts, changes = compare(args.before.resolve(), args.after.resolve(),
                                          FIXTURE if args.show_fixture else args.commands,
                                          Path(home))
            path = scratch() / "changes.jsonl"
            private_write(path, changes)
            summary = {"commands": counts["commands"], "report": str(path)}
            for direction in ("allowed_to_refused", "refused_to_allowed"):
                summary[direction] = dict(count=len(counts[direction]), lines=counts[direction])
            if args.show_fixture:
                summary["changes"] = changes
            print(json.dumps(summary))
    except RuntimeError as error:
        parser.exit(1, f"{error}\n")
    except (ValueError, TypeError, KeyError, AttributeError, OSError):
        parser.exit(1, "Cannot read or write replay data.\n")


if __name__ == "__main__":
    main()

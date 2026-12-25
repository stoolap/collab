"""Test and capture first-run setup in both front ends, with no live account.

Run after `cargo build`: python3 tests/shots/setup.py target/debug/collab /tmp/setup-shots
Pass --choices to capture only the three provider choices. SIZE sets the window size.
Requires Tern's headless screenshot command, curl, and OpenSSL.
"""

import collections
import http.server
import json
import os
from pathlib import Path
import pty
import re
import select
import shlex
import shutil
import subprocess
import sys
import tempfile
import termios
import threading
import time
import urllib.parse
import urllib.request

from signin import CLIENT, Fake, KEY, b64


class Setup(Fake):
    def do_GET(self):
        path, _, code = self.path.partition("?")
        if path == "/finish" and self.server.attempt:
            # The browser finishes the waiting attempt: collab's loopback
            # callback receives the code.
            attempt, self.server.attempt = self.server.attempt, None
            self.server.nonce = attempt["nonce"][0]
            query = urllib.parse.urlencode({"state": attempt["state"][0], "code": code, "client_id": CLIENT})
            with urllib.request.urlopen(f"{attempt['redirect_uri'][0]}?{query}", timeout=3):
                return self.reply(b"ok")
        if path != "/v1/models":
            return super().do_GET()
        self.server.paths.append("/v1/models")
        mode = self.server.models.popleft() if self.server.models else "ok"
        assert self.headers["Authorization"] == "Bearer fake-access"
        if mode == "slow":
            # Keep the request open until the setup process has exited.
            self.server.release.wait(timeout=30)
        elif mode == "error":
            self.reply({"error": {"code": "subscription_sharing_user_not_eligible"}}, 403)
        else:
            self.reply({"models": [] if mode == "empty" else [
                {"slug": f"gpt-{n}", "display_name": f"Test model {n}", "visibility": "list", "context_window": 10000, "priority": 2 - n}
                for n in (1, 2)
            ]})

    def do_POST(self):
        self.server.paths.append(self.path)
        if self.path != "/v1/responses":
            return super().do_POST()
        assert self.headers["Authorization"] == "Bearer fake-access"
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if "say ready" in json.dumps(request["input"][-1]):
            brief = request["input"][0]
            assert brief["role"] == "developer"
            member = re.search(r"^You are @(\w+),", brief["content"][0]["text"], re.MULTILINE)
            self.server.turns.append((member[1] if member else None, request["model"]))
        text = "The member is ready."
        events = [{"type": "response.output_text.delta", "delta": text},
                  {"type": "response.output_item.done", "item": {"type": "message", "role": "assistant",
                   "content": [{"type": "output_text", "text": text}]}},
                  {"type": "response.completed", "response": {"usage": {"input_tokens": 10, "output_tokens": 5}}}]
        self.reply("".join(f"data: {json.dumps(event)}\n\n" for event in events).encode())


def shot(binary, out, front, choices_only):
    terminal = front == "terminal"

    def pause():
        # The Tern clock advances without waiting for real workers. A
        # split gives them wall time; do not use it with a full-screen TUI.
        return ["wait 1000"] if terminal else ["split down", 'run "sleep 1" done', "close", "wait 500"]

    modulus = subprocess.check_output(["openssl", "rsa", "-inform", "DER", "-in", str(KEY), "-noout", "-modulus"]).strip().split(b"=", 1)[1]
    with tempfile.TemporaryDirectory(prefix="collab-setup-") as temp, http.server.ThreadingHTTPServer(("127.0.0.1", 0), Setup) as server:
        root = Path(temp)
        server.url = f"http://127.0.0.1:{server.server_port}"
        server.public_key = {"kid": "test", "kty": "RSA", "n": b64(bytes.fromhex(modulus.decode())), "e": "AQAB"}
        server.attempt = None
        server.paths = []
        server.exchanges = []
        server.turns = []
        server.release = threading.Event()
        server.models = collections.deque(["empty", "error", "ok"])
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        subprocess.run(["git", "init", "-q", str(root)], check=True)
        for key, value in (("user.name", "Shot"), ("user.email", "shot@example.invalid")):
            subprocess.run(["git", "-C", str(root), "config", key, value], check=True)
        subprocess.run(["git", "-C", str(root), "commit", "--allow-empty", "-qm", "Initial commit"], check=True)
        exe = root / "bin"
        exe.mkdir()
        opener = exe / "xdg-open"
        opener.write_text(f'#!/bin/sh\ncurl -fsS "$1" >/dev/null && curl -fsS "{server.url}/finish?accept" >/dev/null\n')
        opener.chmod(0o700)
        # A private PATH makes the missing-Claude case independent of the host.
        for tool in ("git", "curl"):
            (exe / tool).symlink_to(shutil.which(tool))

        def claude(logged_in):
            stub = exe / "claude"
            stub.write_text('#!/bin/sh\nprintf \'%s\\n\' \'{"loggedIn":' + str(logged_in).lower() + "}'\n")
            stub.chmod(0o700)

        def launch(group, args):
            home = root / group
            cmd = ["env", "-u", "COLLAB_OPENAI_TOKEN", "-u", "OPENAI_API_KEY", f"PATH={exe}", f"HOME={root}", f"COLLAB_HOME={home}",
                   "DISPLAY=:fake", "USER=person", "COLLAB_NO_UPDATE=1", f"COLLAB_AUTH_URL={server.url}",
                   f"COLLAB_OPENAI_URL={server.url}/v1", f"COLLAB_TSP={int(front == 'tern')}", str(binary), *args]
            return home, cmd

        def run(case, actions, group="collab", args=()):
            home, cmd = launch(group, args)
            command = f"cd {shlex.quote(str(root))} && {shlex.join(cmd)}"
            lines = ["ready", f"run {json.dumps(command)}", *pause(), *actions]
            size = os.getenv("SIZE", "1200x700")
            if all(isinstance(line, str) for line in lines):
                scenario = root / f"{case}.txt"
                scenario.write_text("\n".join(lines) + "\n")
                result = subprocess.run(["tern", "shot", str(scenario), "--out", str(out / front / case),
                                         "--size", size, "--scale", "1", "--theme", "dark"], timeout=60)
                assert result.returncode == 0, (case, server.paths, server.exchanges)
                return home
            # A step that needs the screen's state: a served session, one
            # command at a time
            endpoint = root / f"{case}.sock"
            with subprocess.Popen(["tern", "serve", "--control", str(endpoint), "--out", str(out / front / case)],
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as tern:
                def ctl(line):
                    result = subprocess.run(["tern", "ctl", "--control", str(endpoint), line], capture_output=True, text=True, timeout=30)
                    assert result.returncode == 0 and '"ok":true' in result.stdout, (line[:80], result.stdout[:300], result.stderr[:300])
                    return result.stdout

                try:
                    deadline = time.monotonic() + 8
                    while not endpoint.exists() and time.monotonic() < deadline:
                        time.sleep(0.05)
                    ctl(f"size {size.replace('x', ' ')} 1")
                    ctl("appearance dark")
                    for line in lines:
                        line(ctl) if callable(line) else ctl(line)
                finally:
                    tern.terminate()
            return home

        def terminal_turn(message):
            # Tern's headless terminal holds Return after the full-screen
            # transition. Drive the first message through a real PTY.
            _, cmd = launch("collab", ())
            master, slave = pty.openpty()
            termios.tcsetwinsize(slave, (40, 120))
            proc = subprocess.Popen(cmd, cwd=root, env={**os.environ, "TERM": "xterm"}, stdin=slave, stdout=slave, stderr=slave)
            os.close(slave)

            def wait_for(text):
                end, got = time.monotonic() + 8, b""
                while text not in got and time.monotonic() < end:
                    if select.select([master], [], [], max(0, end - time.monotonic()))[0]:
                        got += os.read(master, 65536)
                assert text in got, (text, server.paths, server.turns, got[:1024])

            try:
                wait_for(b"members")
                os.write(master, message + b"\r")
                wait_for(b"ready.")
                os.write(master, b"/quit\r")
                proc.wait(timeout=5)
            finally:
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(timeout=5)
                os.close(master)

        def pristine(home):
            assert not list(home.rglob("members")), home
            assert not list(home.rglob("picks")), home
            assert not list(home.rglob("db")), home
            assert not list(home.rglob("roles")), home
            assert not list(home.rglob("native-web.json")), home

        def group(home, model, names=("alice", "bob", "carol")):
            assert [p.read_text() for p in home.rglob("members")] == [",".join(names)], home
            assert [p.read_text() for p in home.rglob("models")] == ["".join(f"{name} {model} -\n" for name in names)], home
            assert [p.read_text() for p in home.rglob("roles")] == [f"{names[0]} advisor\n"], home

        def expect(text):
            return [f"expect {json.dumps(text, ensure_ascii=False)}"] if terminal else pause()

        send = "key Return"

        def nodes(tree):
            for node in tree:
                yield node
                yield from nodes(node.get("children", ()))

        def click_node(ctl, text):
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                tree = json.loads(ctl("tree"))["tree"]
                for node in nodes(tree):
                    if text in node.values():
                        x, y, w, h = node["rect"]
                        ctl(f"click {x + w / 2:.0f} {y + h / 2:.0f}")
                        return tree
                time.sleep(0.05)
            raise AssertionError(f"Tern did not show {text}")

        def browse(ctl):
            # Tern's headless browser pane shows the link but does not load
            # it: load it as the browser would, then paste the return
            # address into collab's field, as signin.py does.
            tree = click_node(ctl, "Open sign-in page")
            assert all(node.get("text") not in {"Check again", "Back"} for node in nodes(tree)), "Setup controls remain in sign-in"
            deadline, link = time.monotonic() + 8, None
            while not link and time.monotonic() < deadline:
                link = re.search(r'http://127\.0\.0\.1:\d+/api/accounts/authorize\?[^"\s]+', ctl("tree"))
            assert link, "Tern did not show the sign-in link"
            urllib.request.urlopen(link[0], timeout=3).close()
            attempt, server.attempt = server.attempt, None
            server.nonce = attempt["nonce"][0]
            query = urllib.parse.urlencode({"state": attempt["state"][0], "code": "accept", "client_id": CLIENT})
            # The browser pane holds the focus: give it back to collab's field.
            click_node(ctl, "Paste return address")
            ctl(f"type {json.dumps(attempt['redirect_uri'][0] + '?' + query)}")
            ctl("key Return")

        # A letter selects a row. Only Enter opens it after the rows settle.
        def open_route(letter):
            return [*pause(), f"key {letter}", "key Return"]

        sign_in = [*open_route("o"), *expect("Sign in · OpenAI"), "shot signin", "key Return", *pause()]
        if not terminal:
            sign_in += [browse, *pause()]
        try:
            if choices_only:
                home = run("cancel", [*expect("Not installed"), "shot choices", *open_route("o"), *expect("Sign in · OpenAI"), "shot signin",
                                      "key Escape", *expect("Not installed"), "key Escape"])
                pristine(home)
                home.mkdir(exist_ok=True)
                (home / "codex-login.json").write_text(json.dumps({
                    "issuer": server.url, "host_id": "shot", "subject": "shot", "access_token": "fake-access",
                    "scopes": ["chatgpt.tokens.use.direct"],
                }))
                (home / "codex-models.json").write_text(json.dumps([{"slug": "gpt-1", "display_name": "Test model 1"}]))
                run("openai-only", [*expect("OpenAI is ready with your ChatGPT plan."), "shot choices", "key Escape"])
                claude(True)
                run("both", [*expect("Choose a provider"), "shot choices", "key r", *pause(), *expect("Checked: 2 ready."), "shot checked",
                             "key Escape"])
                pristine(home)
                assert not server.paths, server.paths
                return

            home = run("cancel", [*expect("Not installed"), "shot choices", *open_route("o"), *expect("Sign in · OpenAI"), "key Escape",
                                  *expect("Not installed"), "shot back"])
            pristine(home)
            assert not server.paths, server.paths
            claude(False)
            home = run("signin", [*expect("Choose a provider"), "shot choices", *sign_in, *expect("No models were listed"),
                                  "shot empty", "key r", *expect("ChatGPT plan use is unavailable"), "shot error", "key r", *expect("alice"), "shot first"])
            group(home, "openai/gpt-2")
            assert server.exchanges == ["accept"], server.exchanges
            assert server.paths.count("/v1/models") == 3, server.paths
            assert not server.turns, server.turns
            assert (home / "codex-login.json").is_file()
            assert (home / "codex-models.json").is_file()
            if terminal:
                terminal_turn(b"say ready")
                assert server.turns == [("alice", "gpt-2")], (server.turns, [p.read_text() for p in home.rglob("collab.log")])
                server.turns.clear()

            claude(True)
            both = run("both", ["shot choices", "key Escape", *pause()], "both")
            pristine(both)
            claude(False)
            roster, = home.rglob("members")
            picks, = home.rglob("models")
            roster.write_text("alice,bob")
            picks.write_text("alice openai/gpt-2 -\nbob openai/gpt-1 -\n")
            if terminal:
                terminal_turn(b"@alice say ready")
            else:
                run("existing", ["shot existing", 'type "@alice say ready"', send,
                               *pause(), "shot turn"])
            assert roster.read_text() == "alice,bob"
            assert picks.read_text() == "alice openai/gpt-2 -\nbob openai/gpt-1 -\n"
            assert server.turns == [("alice", "gpt-2")], (server.turns, [p.read_text() for p in home.rglob("collab.log")])

            # The API key form submits only to OpenAI. Seed a checked key's
            # fixture instead; do not submit it or send a turn on that route.
            api = root / "api"
            api.mkdir()
            (api / "openai-api-key.json").write_text(json.dumps({"key": "fake-setup-key", "models": ["gpt-6.2-sol", "gpt-5.4-mini"]}))
            run("api", [*expect("OpenAI is ready with an API key, billed separately."), *open_route("o"), *expect("alice"), "shot first"], "api")
            group(api, "openai/gpt-5.4-mini")

            before_slow = server.paths.count("/v1/models")
            server.models.append("slow")
            slow = run("slow", [*expect("Choose a provider"), *sign_in, *expect("Checking models"), "shot loading",
                                "key Escape", *expect("OpenAI is ready with your ChatGPT plan."), "shot back"], "slow")
            pristine(slow)
            assert (slow / "codex-login.json").is_file()
            assert not (slow / "codex-models.json").exists()
            assert not server.models and server.paths.count("/v1/models") == before_slow + 1, server.paths
            agy = exe / "agy"
            agy.write_text('#!/bin/sh\ncase "$1" in\nlogin) exit 0;;\nmodels) printf "fixture-first\\tFirst\\nfixture-second\\tSecond\\n";;\n*) exit 1;;\nesac\n')
            agy.chmod(0o700)
            google = run("google", [*expect("Antigravity is installed and signed in."), *open_route("a"), *expect("alice"), "shot first"], "google")
            group(google, "google/fixture-first")
            agy.unlink()
            claude(True)
            only = run("claude", [*expect("Claude Code is installed and signed in."), *open_route("c"), *expect("alice"), "shot first"], "claude")
            assert [p.read_text() for p in only.rglob("members")] == ["alice,bob,carol"]
            explicit = run("explicit", [*expect("members"), "shot first"], "explicit", ("up", "--members", "ann,bob,cy"))
            assert [p.read_text() for p in explicit.rglob("members")] == ["ann,bob,cy"]
            assert not list(explicit.rglob("roles")), explicit
        finally:
            server.release.set()
            server.shutdown()
            worker.join()


if __name__ == "__main__":
    # Neither Git nor Collab may inherit a caller's repository or config overrides.
    for key in list(os.environ):
        if key.startswith("GIT_"):
            del os.environ[key]
    os.environ.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    binary, out = (Path(arg).resolve() for arg in sys.argv[1:3])
    for front in ("terminal", "tern"):
        shot(binary, out, front, "--choices" in sys.argv[3:])

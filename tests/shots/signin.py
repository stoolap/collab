"""Local fake provider and screenshot driver for the shared sign-in window.

Run after `cargo build`: python3 tests/shots/signin.py target/debug/collab shots/973
Requires Tern's headless screenshot command and OpenSSL. No live endpoints.
"""

import base64
import collections
import http.server
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
import urllib.request


KEY = Path(__file__).resolve().parents[1] / "fixtures/fake-login-rsa.pk8"
CLIENT = "oaiapp_test1"


def b64(value):
    return base64.urlsafe_b64encode(value).rstrip(b"=").decode()


class Fake(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass  # The fake return address does not belong in the shot or log.

    def reply(self, body, status=200):
        if not isinstance(body, bytes):
            body = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = urllib.parse.urlsplit(self.path)
        server = self.server
        server.paths.append(path.path)
        if path.path == "/api/accounts/authorize":
            server.attempt = urllib.parse.parse_qs(path.query)
            self.reply(b"Fake browser")
        elif path.path == "/.well-known/jwks.json":
            self.reply({"keys": [server.public_key]})
        elif path.path == "/v1/models":
            self.reply({"models": [{"slug": "gpt-test", "display_name": "Test model", "visibility": "list", "context_window": 10000}]})
        elif path.path == "/finish" and server.attempt:
            attempt, server.attempt = server.attempt, None
            server.nonce = attempt["nonce"][0]
            query = urllib.parse.urlencode({"state": attempt["state"][0], "code": path.query, "client_id": CLIENT})
            with urllib.request.urlopen(f"{attempt['redirect_uri'][0]}?{query}", timeout=3):
                self.reply(b"ok")
        else:
            self.reply(b"Not found", 404)

    def do_POST(self):
        server = self.server
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/api/accounts/oauth/token":
            code = urllib.parse.parse_qs(body.decode())["code"][0]
            server.exchanges.append(code)
            if code == "refuse":
                self.reply({"error": {"code": "invalid_grant"}}, 400)
                return
            claims = {"iss": server.url, "aud": CLIENT, "exp": int(time.time()) + 600,
                      "nonce": server.nonce, "sub": "fake-user", "email": "example@example.invalid"}
            signed = f"{b64(json.dumps({'alg': 'RS256', 'kid': 'test'}).encode())}.{b64(json.dumps(claims).encode())}"
            sig = subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", str(KEY), "-keyform", "DER"], input=signed.encode())
            self.reply({"access_token": "fake-access", "id_token": f"{signed}.{b64(sig)}", "expires_in": 3600,
                        "scope": "chatgpt.tokens.use.direct"})
        elif self.path == "/v1/responses" and self.headers["Authorization"] == "Bearer fake-access":
            request = json.loads(body)
            main = "say ready" in json.dumps(request["input"][-1])
            if main:
                server.sessions[request["prompt_cache_key"]] += 1
            text = "The waiting turn continued." if main else ""
            events = [{"type": "response.output_text.delta", "delta": text},
                      {"type": "response.output_item.done", "item": {"type": "message", "role": "assistant",
                       "content": [{"type": "output_text", "text": text}]}},
                      {"type": "response.completed", "response": {"usage": {"input_tokens": 10, "output_tokens": 5}}}]
            self.reply("".join(f"data: {json.dumps(event)}\n\n" for event in events).encode())
        else:
            self.reply(b"Not found", 404)


def shot(binary, out, terminal):
    env = os.environ.copy()
    modulus = subprocess.check_output(["openssl", "rsa", "-inform", "DER", "-in", str(KEY), "-noout", "-modulus"]).strip().split(b"=", 1)[1]
    with tempfile.TemporaryDirectory(prefix="collab-signin-") as temp, http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fake) as server:
        root = Path(temp)
        server.url = f"http://127.0.0.1:{server.server_port}"
        server.attempt = None
        server.exchanges = []
        server.paths = []
        server.sessions = collections.Counter()
        server.public_key = {"kid": "test", "kty": "RSA", "n": b64(bytes.fromhex(modulus.decode())), "e": "AQAB"}
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            subprocess.run(["git", "-C", str(root), "-c", "user.name=Shot", "-c", "user.email=example@example.invalid",
                            "commit", "--allow-empty", "-qm", "Initial commit"], check=True)
            # Capture the authorization link as a browser would. Fail the
            # launch to reproduce the UI when there is no usable browser.
            opener = root / "xdg-open"
            finishes = ""
            if terminal:
                # A split's close leaves the headless terminal pane blank,
                # so there the browser finishes each attempt itself after
                # 8 s: the first refused, the next accepted.
                finishes = (f'n=$(cat "{root}/attempts" 2>/dev/null || echo 0); echo $((n + 1)) > "{root}/attempts"\n'
                            f'[ "$n" = 0 ] && code=refuse || code=accept\n'
                            f'(sleep 8; curl -fsS "{server.url}/finish?$code" >/dev/null) &\n')
            opener.write_text(f'#!/bin/sh\ncurl -fsS "$1" >/dev/null\n{finishes}exit 1\n')
            opener.chmod(0o700)
            cmd = ["env", "-u", "COLLAB_NATIVE_TOKEN", f"PATH={root}:{env['PATH']}", f"HOME={root}",
                   f"COLLAB_HOME={root / 'collab'}", "DISPLAY=:fake", "COLLAB_NO_UPDATE=1",
                   f"COLLAB_AUTH_URL={server.url}", f"COLLAB_NATIVE_URL={server.url}/v1",
                   "COLLAB_TSP=0" if terminal else "COLLAB_TSP=1", str(binary), "up", "--members", "ann,bob", "--model", "native/gpt-test"]
            command = f"cd {shlex.quote(str(root))} && {shlex.join(cmd)}"
            scenario = root / ("terminal.txt" if terminal else "tern.txt")
            # A split running sleep gives the local workers wall time as
            # well as time in Tern's scripted clock.
            def pause():
                return ["split down", 'run "sleep 1" done', "close", "wait 1000"]

            def finish(code):
                return ["split down", f'run "curl -fSs \'{server.url}/finish?{code}\'" done', "close", *pause()]

            # 1006: the field shows the address to its "?" and its length;
            # one of another attempt (its state), then one not for this
            # port, each refused with its own reason. The sign-in listens
            # on 1455 when it is free.
            other = "http://127.0.0.1:1455/auth/callback?code=fake-code&state=another-attempt"
            lines = ["ready", f"run {json.dumps(command)}", *pause(), 'type "@all say ready"', "key Return",
                      *pause(), "shot open", "key Return", *pause(), "shot link", f"type {json.dumps(other)}", *pause(), "shot masked",
                      "key Return", *pause(), "shot attempt", 'type "localhost:9/auth/callback?code=x"', "key Return", *pause(), "shot start",
                      *finish("refuse"), "shot failure", "key Return", *pause(), *finish("accept"), "shot success"]
            if terminal:
                # the terminal waits, in real time, on what its pane shows
                lines = ["ready", f"run {json.dumps(command)}", 'expect "members"', 'type "@all say ready"', "key Return",
                         'expect "Continue with ChatGPT"', "shot open", "key Return", 'expect "Copy sign-in link"', "shot link",
                         f"type {json.dumps(other)}", f'expect "{len(other)} characters"', "shot masked",
                         "key Return", 'expect "does not match this attempt"', "shot attempt", 'type "localhost:9/auth/callback?code=x"', "key Return",
                         'expect "uses the wrong port"', "shot start", 'expect "Continue with ChatGPT"', "shot failure",
                         "key Return", 'expect "The waiting turn continued"', "shot success"]
            scenario.write_text("\n".join(lines) + "\n")
            subprocess.run(["tern", "shot", str(scenario), "--out", str(out), "--size", "1200x700", "--scale", "1", "--theme", "dark"], check=True)
            assert server.exchanges == ["refuse", "accept"], (server.exchanges, server.paths)
            assert sorted(server.sessions.values()) == [1, 1], server.sessions
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    binary, out = (Path(arg).resolve() for arg in sys.argv[1:])
    for terminal in (True, False):
        shot(binary, out, terminal)

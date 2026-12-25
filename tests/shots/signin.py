"""Local fake provider and screenshot driver for the shared sign-in window.

Run after `cargo build`: python3 tests/shots/signin.py target/debug/collab shots/973
Requires Tern, OpenSSL, Xvfb, and GTK 3. No live endpoints.
"""

import base64
import collections
import http.server
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse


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
        else:
            self.reply(b"Not found", 404)

    def do_POST(self):
        server = self.server
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/api/accounts/oauth/token":
            code = urllib.parse.parse_qs(body.decode())["code"][0]
            server.exchanges.append(code)
            if code.startswith("refuse"):
                # a server may echo the code, as given and as sent
                sent = urllib.parse.quote(code, safe="")
                reason = f"The code {code} (sent as {sent}) is invalid, expired, or was already used; ask for a new code" + " and retry" * 12
                self.reply({"error": "invalid_grant", "error_description": reason}, 400)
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


def clipboard_owner():
    # Keep the X11 selection alive until the test has requested every paste.
    import ctypes as c

    gtk = c.CDLL("libgtk-3.so.0")
    gtk.gtk_init(None, None)
    gtk.gdk_atom_intern_static_string.argtypes = [c.c_char_p]
    gtk.gdk_atom_intern_static_string.restype = c.c_void_p
    gtk.gtk_clipboard_get.argtypes = [c.c_void_p]
    gtk.gtk_clipboard_get.restype = c.c_void_p
    gtk.gtk_clipboard_set_text.argtypes = [c.c_void_p, c.c_char_p, c.c_int]
    clipboard = gtk.gtk_clipboard_get(gtk.gdk_atom_intern_static_string(b"CLIPBOARD"))
    gtk.gtk_clipboard_set_text(clipboard, sys.stdin.buffer.read(), -1)
    print("ready", flush=True)
    gtk.gtk_main()


def clipboard_flow(root, out, command, server, terminal, no_url_quotes):
    """Drive the native X11 clipboard and inspect the render before submission."""
    endpoint = root / "tern.sock"
    out.mkdir(parents=True, exist_ok=True)
    config = root / "tern-config"
    if no_url_quotes:
        config.mkdir()
        (config / "settings.json").write_text(json.dumps({"paste": {"quote_urls_at_prompt": False}}))
    env = {**{k: v for k, v in os.environ.items() if not k.startswith("TERN_")},
           "HOME": str(root), **{f"XDG_{kind}_HOME": str(root / kind.lower()) for kind in ("CONFIG", "CACHE", "DATA", "STATE")},
           "TERN_DAEMON_SOCKET": str(root / "daemon.sock"), "TERN_CONFIG_DIR": str(config),
           "TERN_AUTH_URL": server.url, "TERN_BUILD_URL": server.url,
           # Tern's own opener, apart from collab's: which side opened the link
           "PATH": f"{root / 'tern-bin'}:{os.environ['PATH']}"}
    with subprocess.Popen(["tern", "--control", str(endpoint)], env=env, cwd=out,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as tern:
        def ctl(*args):
            words = [json.dumps(arg) if any(c.isspace() for c in arg) else arg for arg in args]
            result = subprocess.run(["tern", "ctl", "--control", str(endpoint), *words],
                                    capture_output=True, text=True, timeout=15)
            assert result.returncode == 0, (args[0], result.stderr[:300])
            return result.stdout

        def until(get, predicate):
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                value = get()
                if predicate(value):
                    return value
                time.sleep(0.05)
            raise AssertionError("The sign-in screen did not reach the expected state")

        def shown(text):
            if terminal:
                until(terminal_text, lambda screen: text in screen)
            else:
                try:
                    until(lambda: ctl("tree"), lambda tree: text in tree)
                except AssertionError:
                    counts = re.findall(r"\d+ characters", ctl("tree"))
                    raise AssertionError(f"Expected {text}; visible character counts: {counts}") from None

        def terminal_text():
            return subprocess.check_output(["tern", "capture", "@focused"], env=env, text=True, timeout=5)

        def key(name):
            ctl("key", name)

        def click_button(label):
            def find(node):
                if isinstance(node, dict):
                    if node.get("text") == label and "rect" in node:
                        return node["rect"]
                    node = node.get("children", ())
                return next((rect for child in node if (rect := find(child))), None)

            x, y, w, h = until(lambda: find(json.loads(ctl("tree"))["tree"]), bool)
            ctl("click", f"{x + w / 2:.0f}", f"{y + h / 2:.0f}")

        def paste(text, expected=" characters"):
            with subprocess.Popen([sys.executable, str(Path(__file__).resolve()), "--clipboard-owner"],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE) as owner:
                try:
                    owner.stdin.write(text.encode())
                    owner.stdin.close()
                    assert owner.stdout.readline() == b"ready\n", "Could not set the X11 clipboard"
                    ctl("plugins", "run", "paste")
                    shown(expected)
                finally:
                    owner.terminate()

        def capture(name, expected, secrets):
            shown(expected)
            ctl("shot", name)
            text = terminal_text() if terminal else ctl("tree")
            assert all(secret not in text for secret in secrets), "Sign-in text exposed a credential"

        def opened():
            marks = root / "opened"
            return marks.read_text().split() if marks.exists() else []

        def browser():
            """Tern opened the link in its browser pane: shoot it, then close it."""
            time.sleep(1)
            ctl("shot", "opened-in-tern")
            ctl("click", "1175", "57")
            shown("Copy sign-in link")

        def attempt():
            current = until(lambda: server.attempt, bool)
            server.nonce = current["nonce"][0]
            server.attempt = None
            return current["redirect_uri"][0], current["state"][0]

        try:
            until(endpoint.exists, bool)
            ctl("account", "signed-in", "fixture")
            ctl("size", "1200", "700")
            if "Let Tern keep omp up to date?" in ctl("tree"):
                click_button("Not Now")
            ctl("account", "signed-out")
            ctl("ready")
            ctl("run", command)
            shown("members")
            if not terminal:
                ctl("click", "350", "614")
            ctl("type", "@all say ready")
            shown("@all say ready")
            key("Return")
            shown("Sign in with ChatGPT")
            if os.environ.get("COLLAB_API_KEY_SHOTS"):
                capture("openai-choices", "Use an API key", ())
                if terminal:
                    key("Ctrl+K")
                else:
                    click_button("Use an API key")
                shown("Save API key" if not terminal else "Enter or paste an API key")
                fake = "sk-test-1045-never-show"
                count = f"{len(fake)} characters"
                paste(fake, count)
                shown("••••••••")
                capture("openai-key-masked", count, (fake,))
                assert not server.exchanges, "The shot must not submit a key"
                return
            key("Return")
            shown("Waiting for you to sign in" if terminal else "Copy sign-in link")
            # Open: the terminal opens the link on collab's machine as it is
            # known, and its Open says when that fails; in Tern only Tern
            # opens it, on its own machine, when Open is clicked
            if not terminal:
                ctl("shot", "open")
                time.sleep(1)
                assert server.attempt is None and not opened(), "collab opened the link in Tern"
                click_button("Open sign-in page")
            redirect, state = attempt()
            if not terminal:
                browser()
            secrets = (state, "SECRET-CODE", "SECRET-USER", "SECRET-FRAGMENT", "fake-access")
            # Tern opens it its own way, not always through xdg-open
            assert opened() == (["collab"] if terminal else []) or opened() == ["tern"], opened()
            if terminal:
                capture("unopened", "did not open on this computer", secrets)
            link = f"{server.url}/api/accounts/authorize?state={state}#SECRET-FRAGMENT"
            wrong_port = 9 if ":9/" not in redirect else 10
            wrong = f"http://127.0.0.1:{wrong_port}/auth/callback?code=SECRET-CODE&state={state}"
            for name, text, reason in [("sign-in-link", link, "You pasted the sign-in link"),
                                       ("wrong-port", wrong, "uses the wrong port"),
                                       ("more-than-one-line", "SECRET-USER\nSECRET-FRAGMENT", "more than one line")]:
                paste(text)
                key("Return")
                capture(name, reason, secrets)
            assert not server.exchanges, "A rejected address reached the token endpoint"

            def address(code):
                return f"{redirect}?" + urllib.parse.urlencode({"state": state, "code": code, "client_id": CLIENT})

            refused = "refuse+SECRET-REFUSED"
            paste(address(refused))
            key("Return")
            shown("Sign in again")
            capture("failure", "The sign-in code was not accepted", (*secrets, "SECRET-REFUSED", "SECRET%2BREFUSED"))
            key("Return")
            shown("Waiting for you to sign in" if terminal else "Copy sign-in link")
            if not terminal:
                click_button("Open sign-in page")
            redirect, state = attempt()
            if not terminal:
                browser()
            code = "SECRET-CODE-" + "c" * 2048
            pasted = address(code)
            assert len(pasted.encode()) >= 2048
            # A stray character and a repeated paste must each leave exactly one address.
            key("x")
            shown("1 characters")
            expected = f"{len(pasted)} characters"
            paste(pasted, expected)
            paste(pasted, expected)
            capture("masked-long-paste", expected, (state, "SECRET-CODE", "fake-access"))
            print(f"{out.name}: clipboard and field: {len(pasted)} characters")
            key("Return")
            shown("The waiting turn continued")
            until(lambda: sorted(server.sessions.copy().values()), lambda counts: counts == [1, 1])
            ctl("shot", "success")
            assert server.exchanges == [refused, code], "The provider did not receive the complete pasted code"
        except (AssertionError, subprocess.TimeoutExpired):
            ctl("shot", "failure-diagnostic")
            raise
        finally:
            tern.terminate()


def shot(binary, out, terminal, no_url_quotes=False):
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
            subprocess.run(["git", "-C", str(root), "config", "user.name", "Shot"], check=True)
            subprocess.run(["git", "-C", str(root), "config", "user.email", "example@example.invalid"], check=True)
            subprocess.run(["git", "-C", str(root), "commit", "--allow-empty", "-qm", "Initial commit"], check=True)
            # Capture the authorization link as a browser would. Fail the
            # launch to reproduce the UI when there is no usable browser.
            # Each opener marks who ran it: collab's, and Tern's.
            (root / "tern-bin").mkdir()
            for opener, side in ((root / "xdg-open", "collab"), (root / "tern-bin" / "xdg-open", "tern")):
                opener.write_text(f'#!/bin/sh\necho {side} >> "{root}/opened"\ncurl -fsS "$1" >/dev/null\nexit 1\n')
                opener.chmod(0o700)
            cmd = ["env", "-u", "COLLAB_OPENAI_TOKEN", f"PATH={root}:{env['PATH']}", f"HOME={root}", "USER=fixture",
                   f"COLLAB_HOME={root / 'collab'}", "DISPLAY=:fake", "COLLAB_NO_UPDATE=1",
                   f"COLLAB_AUTH_URL={server.url}", f"COLLAB_OPENAI_URL={server.url}/v1",
                   "COLLAB_TSP=0" if terminal else "COLLAB_TSP=1", str(binary), "up", "--members", "ann,bob", "--model", "openai/gpt-test"]
            command = f"cd {shlex.quote(str(root))} && {shlex.join(cmd)}"
            profile = "terminal" if terminal else "tern-no-url-quotes" if no_url_quotes else "tern"
            clipboard_flow(root, out / profile, command, server, terminal, no_url_quotes)
            if not os.environ.get("COLLAB_API_KEY_SHOTS"):
                assert sorted(server.sessions.values()) == [1, 1], server.sessions
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    if sys.argv[1:] == ["--clipboard-owner"]:
        clipboard_owner()
    elif sys.argv[1] == "--display":
        binary, out = (Path(arg).resolve() for arg in sys.argv[2:])
        shot(binary, out, terminal=False)
        shot(binary, out, terminal=False, no_url_quotes=True)
        shot(binary, out, terminal=True)
    else:
        binary, out = (Path(arg).resolve() for arg in sys.argv[1:])
        subprocess.run(["xvfb-run", "-a", sys.executable, str(Path(__file__).resolve()), "--display", str(binary), str(out)], check=True)

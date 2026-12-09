# tokens.py PORTFILE: a fake Responses service on 127.0.0.1 for the tokens
# scenario. Each POST gets an answer whose usage the OpenAI member keeps;
# it writes its port to PORTFILE once it listens. No request leaves this
# machine.
import http.server
import json
import os
import sys
import time

USAGE = {"input_tokens": 41200, "input_tokens_details": {"cached_tokens": 38900}, "output_tokens": 812, "output_tokens_details": {"reasoning_tokens": 300}}
TEXT = "The tests pass."


def event(e):
    return "data: " + json.dumps(e) + "\n\n"


class Fake(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        body = (
            event({"type": "response.output_text.delta", "delta": TEXT})
            + event({"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": TEXT}]}})
            + event({"type": "response.completed", "response": {"usage": USAGE}})
        ).encode()
        self.send_response(200)
        # the plan's usage, as codex-rs reads it (task 980): the card and
        # Spend show it; the real service sends none today
        now = int(time.time())
        for window, used, minutes, reset in (("primary", "34", "300", now + 7200), ("secondary", "61", "10080", now + 3 * 86400)):
            self.send_header("x-codex-" + window + "-used-percent", used)
            self.send_header("x-codex-" + window + "-window-minutes", minutes)
            self.send_header("x-codex-" + window + "-reset-at", str(reset))
        self.send_header("content-type", "text/event-stream")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


server = http.server.HTTPServer(("127.0.0.1", 0), Fake)
with open(sys.argv[1] + ".new", "w") as f:
    f.write(str(server.server_address[1]))
os.rename(sys.argv[1] + ".new", sys.argv[1])
server.serve_forever()

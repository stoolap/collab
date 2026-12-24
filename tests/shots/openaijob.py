# openaijob.py PORTFILE: a fake Responses service on 127.0.0.1 for the
# openaijob scenarios. Its first POST gets a shell call that runs a fake
# `cargo nextest run` in the background; the next gets a text answer, so
# the turn ends while the job runs. The fake cargo lives beside PORTFILE,
# in run.sh's temporary directory, and prints Nextest's progress, then
# waits. It writes its port to PORTFILE once it listens. No request
# leaves this machine.
import http.server
import json
import os
import sys

BIN = os.path.join(os.path.dirname(os.path.abspath(sys.argv[1])), "fakecargo")
os.makedirs(BIN, exist_ok=True)
with open(os.path.join(BIN, "cargo"), "w") as f:
    f.write(
        """#!/bin/sh
echo '   Compiling collab v0.7.2 (/repo)'
echo '    Finished `test` profile [unoptimized] target(s) in 41.02s'
echo '    Starting 1971 tests across 4 binaries (110 tests skipped)'
i=1
while [ $i -le 1203 ]; do
  printf '        PASS [   0.%03ds] (%d/1971) collab tests::case_%d\\n' $((i % 1000)) $i $i
  i=$((i + 1))
done
# The shot runner removes this temporary directory when the scene closes.
# Keep the original time limit in case the runner cannot clean up.
i=0
while [ -d "${0%/*}" ] && [ "$i" -lt 600 ]; do
  sleep 1
  i=$((i + 1))
done
"""
    )
os.chmod(os.path.join(BIN, "cargo"), 0o755)

COMMAND = "PATH=%s:/usr/bin:/bin cargo nextest run" % BIN
CALL = {"type": "function_call", "call_id": "c1", "name": "shell", "arguments": json.dumps({"command": COMMAND, "run_in_background": True})}
TEXT = "Nextest runs in the background. I end my turn; collab wakes me when it ends."
USAGE = {"input_tokens": 4100, "input_tokens_details": {"cached_tokens": 3800}, "output_tokens": 81, "output_tokens_details": {"reasoning_tokens": 0}}


def event(e):
    return "data: " + json.dumps(e) + "\n\n"


class Fake(http.server.BaseHTTPRequestHandler):
    n = 0

    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        if Fake.n == 0:
            body = event({"type": "response.output_item.done", "item": CALL})
        else:
            body = event({"type": "response.output_text.delta", "delta": TEXT}) + event(
                {"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": TEXT}]}}
            )
        Fake.n += 1
        body = (body + event({"type": "response.completed", "response": {"usage": USAGE}})).encode()
        self.send_response(200)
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

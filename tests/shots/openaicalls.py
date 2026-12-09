# openaicalls.py PORTFILE: a fake Responses service on 127.0.0.1 for the
# openaicalls scenario (task 948). Its POSTs, in order, get a shell call, an
# apply_patch call, a collab post call, then a text answer; it writes its
# port to PORTFILE once it listens. No request leaves this machine.
import http.server
import json
import os
import sys

PATCH = "*** Begin Patch\n*** Update File: a.txt\n@@\n-hello\n+hello, world\n*** End Patch"
CALLS = [
    ("c1", "shell", {"command": "grep -n hello a.txt"}),
    ("c2", "apply_patch", {"patch": PATCH}),
    ("c3", "post", {"kind": "finding", "body": "a.txt greets the world now"}),
]
TEXT = "a.txt says hello, world."
USAGE = {"input_tokens": 4100, "input_tokens_details": {"cached_tokens": 3800}, "output_tokens": 81, "output_tokens_details": {"reasoning_tokens": 0}}


def event(e):
    return "data: " + json.dumps(e) + "\n\n"


class Fake(http.server.BaseHTTPRequestHandler):
    n = 0

    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        if Fake.n < len(CALLS):
            call_id, name, args = CALLS[Fake.n]
            item = {"type": "function_call", "call_id": call_id, "name": name, "arguments": json.dumps(args)}
            body = event({"type": "response.output_item.done", "item": item})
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

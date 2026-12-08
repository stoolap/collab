# compacting.py PORTFILE: a fake Responses service on 127.0.0.1 for the
# compacting scenario (task 1019). A compaction's request is answered after
# 20 s, so the shot sees the member compacting; any other at once. It writes its port to PORTFILE once it listens. No request
# leaves this machine.
import http.server
import json
import os
import sys
import time

USAGE = {"input_tokens": 41200, "input_tokens_details": {"cached_tokens": 38900}, "output_tokens": 812, "output_tokens_details": {"reasoning_tokens": 300}}


def event(e):
    return "data: " + json.dumps(e) + "\n\n"


class Fake(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        asked = self.rfile.read(int(self.headers.get("content-length", 0)))
        compaction = b"Write a summary of this conversation" in asked
        text = "Summary: the tests pass." if compaction else "The tests pass."
        if compaction:
            time.sleep(20)
        body = (
            event({"type": "response.output_text.delta", "delta": text})
            + event({"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]}})
            + event({"type": "response.completed", "response": {"usage": USAGE}})
        ).encode()
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fake)
with open(sys.argv[1] + ".new", "w") as f:
    f.write(str(server.server_address[1]))
os.rename(sys.argv[1] + ".new", sys.argv[1])
server.serve_forever()

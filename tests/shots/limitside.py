# limitside.py PORTFILE: a fake Responses service on 127.0.0.1 for the
# limitside scenario. The first POST gets an answer; each POST after it is
# refused with the ChatGPT plan's usage limit, as OpenAI's errors page has
# it. It writes its port to PORTFILE once it listens. No request leaves
# this machine.
import http.server
import json
import os
import sys

TEXT = "The tests pass."
LIMIT = json.dumps({"error": {"code": "subscription_sharing_usage_limit_exceeded", "message": "limit", "param": None}}).encode()
asked = 0


def event(e):
    return "data: " + json.dumps(e) + "\n\n"


class Fake(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        global asked
        self.rfile.read(int(self.headers.get("content-length", 0)))
        asked += 1
        if asked == 1:
            status, kind = 200, "text/event-stream"
            body = (
                event({"type": "response.output_text.delta", "delta": TEXT})
                + event({"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": TEXT}]}})
                + event({"type": "response.completed", "response": {"usage": {"input_tokens": 100, "output_tokens": 5}}})
            ).encode()
        else:
            status, kind, body = 429, "application/json", LIMIT
        self.send_response(status)
        self.send_header("content-type", kind)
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

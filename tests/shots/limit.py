# limit.py PORTFILE: a fake Responses service on 127.0.0.1 for the limit
# scenario. Each POST is refused with the ChatGPT plan's usage limit, as
# OpenAI's errors page has it; it writes its port to PORTFILE once it
# listens. No request leaves this machine.
import http.server
import json
import os
import sys

BODY = json.dumps({"error": {"code": "subscription_sharing_usage_limit_exceeded", "message": "limit", "param": None}}).encode()


class Fake(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        self.send_response(429)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(BODY)))
        self.end_headers()
        self.wfile.write(BODY)

    def log_message(self, *args):
        pass


server = http.server.HTTPServer(("127.0.0.1", 0), Fake)
with open(sys.argv[1] + ".new", "w") as f:
    f.write(str(server.server_address[1]))
os.rename(sys.argv[1] + ".new", sys.argv[1])
server.serve_forever()

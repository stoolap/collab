# nativeweb.py PORTFILE: a fake Responses service on 127.0.0.1 for the
# nativeweb scenario (task 985). Each POST gets the service's web search
# items (a search, a page opened), then a text answer; it writes its port
# to PORTFILE once it listens. No request leaves this machine.
import http.server
import json
import os
import sys

SEARCHES = [
    {"id": "ws_1", "type": "web_search_call", "status": "completed", "action": {"type": "search", "query": "stoolap latest release"}},
    {"id": "ws_2", "type": "web_search_call", "status": "completed", "action": {"type": "open_page", "url": "https://github.com/stoolap/stoolap/releases"}},
]
TEXT = "The latest stoolap is 0.5.2."
USAGE = {"input_tokens": 9100, "input_tokens_details": {"cached_tokens": 3800}, "output_tokens": 64, "output_tokens_details": {"reasoning_tokens": 0}}


def event(e):
    return "data: " + json.dumps(e) + "\n\n"


class Fake(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        body = "".join(event({"type": "response.output_item.done", "item": s}) for s in SEARCHES)
        body += event({"type": "response.output_text.delta", "delta": TEXT}) + event(
            {"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": TEXT}]}}
        )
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

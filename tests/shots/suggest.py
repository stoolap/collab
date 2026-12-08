# suggest.py PORTFILE: a fake Responses service on 127.0.0.1 for the
# suggest scenario. The first POST, ann's turn, gets an answer; the second,
# the guess at the person's next message after it, gets one line. It
# writes its port to PORTFILE once it listens. No request leaves this
# machine.
import http.server
import json
import os
import sys

ANSWERS = ["The tests pass.", "now run clippy on the whole workspace"]
asked = 0


def event(e):
    return "data: " + json.dumps(e) + "\n\n"


class Fake(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        global asked
        self.rfile.read(int(self.headers.get("content-length", 0)))
        text = ANSWERS[min(asked, len(ANSWERS) - 1)]
        asked += 1
        body = (
            event({"type": "response.output_text.delta", "delta": text})
            + event({"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]}})
            + event({"type": "response.completed", "response": {"usage": {"input_tokens": 100, "output_tokens": 5}}})
        ).encode()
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

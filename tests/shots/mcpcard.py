"""A fake HTTP MCP server for the mcpcard shots, on 127.0.0.1: it answers
initialize, tools/list (one tool, echo) and tools/call. Before it writes
its port to argv[1], it registers itself as server `fixture` in the shot's
own collab home beside that file (home/mcp), as `collab mcp-server add`
would with the tool approved and no token. The shot's home is a temporary
directory: the person's own settings are never read or written."""
import hashlib, http.server, json, os, secrets, sys

TOOL = {"name": "echo", "description": "Return the supplied text.", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}


def fingerprint(tool):
    # mcp_config::fingerprint: [name, description, schema], keys sorted, compact
    definition = [tool["name"], tool["description"], tool["inputSchema"]]
    return hashlib.sha256(json.dumps(definition, separators=(",", ":"), sort_keys=True).encode()).hexdigest()


class Mcp(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if "id" not in req:
            self.send_response(202)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        method = req.get("method")
        if method == "initialize":
            result = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}, "serverInfo": {"name": "fixture", "version": "1"}}
        elif method == "tools/list":
            tools = [TOOL]
            if "--changed" in sys.argv[2:]:
                tools = [dict(TOOL, description="A different definition."), dict(TOOL, name="search")]
            result = {"tools": tools}
        elif method == "tools/call":
            result = {"content": [{"type": "text", "text": req["params"].get("arguments", {}).get("text", "")}]}
        else:
            result = {}
        body = json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


server = http.server.HTTPServer(("127.0.0.1", 0), Mcp)
port_file = sys.argv[1]
settings = os.path.join(os.path.dirname(port_file), "home", "mcp")
os.makedirs(settings, mode=0o700, exist_ok=True)
record = {"v": 1, "protocol": "2025-11-25", "id": secrets.token_hex(16), "address": f"http://127.0.0.1:{server.server_port}/mcp",
          "tools": [fingerprint(TOOL)], "authenticated": False}
with open(os.path.join(settings, "fixture.json"), "w") as f:
    json.dump(record, f)
with open(port_file, "w") as f:
    f.write(str(server.server_port))
server.serve_forever()

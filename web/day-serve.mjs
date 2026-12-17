// Serves a built draft from one directory on 127.0.0.1 with Node alone, so the server needs no
// dependency once the build is done: node day-serve.mjs <dir>. It takes the first free port from 4780
// and prints the address it really listens on.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join, normalize, sep } from "node:path";

const root = normalize(process.argv[2] ?? "dist");
const TYPES = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".json": "application/json",
  ".jsonl": "application/x-ndjson", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".woff": "font/woff", ".png": "image/png",
};

const server = createServer(async (req, res) => {
  const path = normalize(join(root, decodeURIComponent(new URL(req.url ?? "/", "http://x").pathname)));
  if (path !== root && !path.startsWith(root + sep)) { res.writeHead(403).end(); return; }
  try {
    const body = await readFile(path.endsWith(sep) ? join(path, "index.html") : path);
    res.writeHead(200, { "content-type": TYPES[extname(path)] ?? "application/octet-stream", "cache-control": "no-store" }).end(body);
  } catch {
    res.writeHead(404).end();
  }
});

let port = 4780;
server.on("error", (error) => {
  if (error.code !== "EADDRINUSE" || port >= 4799) throw error;
  server.listen(++port, "127.0.0.1");
});
server.on("listening", () => {
  console.log(`The draft: http://127.0.0.1:${port}/frame.html?day`);
  console.log("Ctrl+C stops it.");
});
server.listen(port, "127.0.0.1");

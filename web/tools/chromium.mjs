import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

export function onInterrupt(cleanup) {
  let interrupted = false;
  const signals = [["SIGHUP", 129], ["SIGINT", 130], ["SIGTERM", 143]];
  const handlers = signals.map(([signal, code]) => {
    const handler = async () => {
      if (interrupted) return;
      interrupted = true;
      try { await cleanup(); } finally { process.exit(code); }
    };
    process.on(signal, handler);
    return [signal, handler];
  });
  return () => { for (const [signal, handler] of handlers) process.off(signal, handler); };
}

export function launchChromium({ executable = process.env.CHROMIUM || "chromium", profilePrefix = "tsp-browser-",
  profileRoot = tmpdir(), env = process.env, address = "about:blank", timeout = 15000, onEvent = () => {} } = {}) {
  const profile = mkdtempSync(join(profileRoot, profilePrefix));
  // Keep the release test's existing connection path on Windows Edge.
  const pipe = process.platform !== "win32";
  const chrome = spawn(executable, ["--headless=new", pipe ? "--remote-debugging-pipe" : "--remote-debugging-port=0",
    "--no-first-run", "--disable-background-networking", "--no-proxy-server", `--user-data-dir=${profile}`,
    ...(process.env.CHROMIUM_NO_SANDBOX === "1" ? ["--no-sandbox"] : []), address],
  { env, stdio: ["ignore", "ignore", "pipe", ...(pipe ? ["pipe", "pipe"] : [])] });
  const pending = new Map();
  let id = 0, socket, stderr = "", failure, closing;
  const fail = error => {
    failure ??= error;
    for (const finish of pending.values()) finish(failure);
  };
  chrome.stderr.on("data", bytes => { stderr = (stderr + bytes).slice(-8192); });
  chrome.on("error", fail);
  const exited = new Promise(resolve => chrome.once("close", (code, signal) => {
    fail(new Error(`Chromium exited: ${code ?? signal}\n${stderr}`));
    resolve(true);
  }));

  function receive(text) {
    const message = JSON.parse(text);
    if (message.id !== undefined) pending.get(message.id)?.(message.error && new Error(message.error.message), message.result);
    else onEvent(message);
  }
  if (pipe) {
    let chunk = "";
    chrome.stdio[3].on("error", fail);
    chrome.stdio[4].on("error", fail);
    chrome.stdio[4].on("end", () => fail(new Error(`Chromium closed the CDP pipe\n${stderr}`)));
    chrome.stdio[4].setEncoding("utf8").on("data", data => {
      const parts = data.split("\0");
      parts[0] = chunk + parts[0];
      chunk = parts.pop();
      for (const part of parts) receive(part);
    });
  }

  function send(method, params = {}, sessionId) {
    if (failure) return Promise.reject(failure);
    return new Promise((resolve, reject) => {
      const next = ++id;
      const finish = (error, result) => {
        clearTimeout(timer);
        pending.delete(next);
        if (error) reject(error);
        else resolve(result);
      };
      const timer = setTimeout(() => finish(new Error(`Chromium did not answer ${method}\n${stderr}`)), timeout);
      pending.set(next, finish);
      const json = JSON.stringify({ id: next, method, params, sessionId });
      if (pipe) chrome.stdio[3].write(`${json}\0`);
      else {
        try { socket.send(json); } catch (error) { finish(error); }
      }
    });
  }

  async function page() {
    const deadline = Date.now() + timeout;
    if (pipe) {
      do {
        const { targetInfos } = await send("Target.getTargets");
        const target = targetInfos.find(info => info.type === "page");
        if (target) {
          const { sessionId } = await send("Target.attachToTarget", { targetId: target.targetId, flatten: true });
          return (method, params) => send(method, params, sessionId);
        }
        await delay(50);
      } while (Date.now() < deadline);
      throw new Error("Expected a tab in the new Chromium profile");
    }
    const portFile = join(profile, "DevToolsActivePort");
    let port;
    while (!port && Date.now() < deadline) {
      if (failure) throw failure;
      port = readFileSyncIfPresent(portFile)?.split(/\r?\n/)[0];
      if (!port) await delay(50);
    }
    if (!port) throw new Error(`Chromium did not publish its DevTools port\n${stderr}`);
    const tabs = await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(timeout) }).then(reply => reply.json());
    const target = tabs.find(tab => tab.type === "page");
    if (!target?.webSocketDebuggerUrl) throw new Error("Expected a tab in the new Chromium profile");
    socket = new WebSocket(target.webSocketDebuggerUrl);
    socket.addEventListener("message", ({ data }) => receive(data));
    socket.addEventListener("close", () => fail(new Error("Chromium closed the CDP connection")));
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("Timed out opening Chromium DevTools")), timeout);
      socket.addEventListener("open", () => { clearTimeout(timer); resolve(); }, { once: true });
      socket.addEventListener("error", () => { clearTimeout(timer); reject(new Error("Cannot open Chromium DevTools")); }, { once: true });
    });
    return send;
  }

  function close() {
    return closing ??= (async () => {
      if (pipe) chrome.stdio[3].end();
      else {
        if (socket?.readyState === WebSocket.OPEN) {
          void send("Browser.close").catch(() => {});
        } else chrome.kill();
      }
      if (!await Promise.race([exited, delay(1000, false, { ref: false })])) chrome.kill("SIGKILL");
      await exited;
      socket?.close();
      rmSync(profile, { recursive: true, force: true, maxRetries: 8, retryDelay: 200 });
    })();
  }

  return { page, close, diagnostics: () => stderr };
}

function readFileSyncIfPresent(file) {
  try { return readFileSync(file, "utf8"); }
  catch (error) { if (error.code !== "ENOENT") throw error; }
}

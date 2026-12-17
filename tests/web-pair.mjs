// Exercise a running group's pairing form in a real browser. The caller owns the group.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [browser, address, oldCode, newCode, member] = process.argv.slice(2);
assert(browser && address && oldCode && newCode && member);
const profile = mkdtempSync(join(tmpdir(), "collab-web-pair-"));
const proc = spawn(browser, ["--headless=new", "--disable-background-networking", "--no-first-run", "--no-proxy-server",
  "--remote-debugging-port=0", `--user-data-dir=${profile}`, "about:blank"], { stdio: ["ignore", "ignore", "inherit"] });
let launchError;
const exited = new Promise(resolve => {
  proc.once("error", error => { launchError = error; resolve(); });
  proc.once("exit", resolve);
});

async function until(label, attempt) {
  const deadline = Date.now() + 15000;
  do {
    if (launchError) throw launchError;
    if (proc.exitCode !== null || proc.signalCode !== null) throw new Error(`Browser exited: ${proc.exitCode ?? proc.signalCode}`);
    const value = await attempt();
    if (value) return value;
    await delay(50);
  } while (Date.now() < deadline);
  throw new Error(`Timed out: ${label}`);
}

let socket, next = 0;
function command(method, params = {}) {
  const id = ++next;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      socket.removeEventListener("message", reply);
      reject(new Error(`Browser did not answer ${method}`));
    }, 3000);
    function reply(message) {
      const result = JSON.parse(message.data);
      if (result.id !== id) return;
      clearTimeout(timer);
      socket.removeEventListener("message", reply);
      if (result.error) reject(new Error(result.error.message));
      else resolve(result.result);
    }
    socket.addEventListener("message", reply);
    socket.send(JSON.stringify({ id, method, params }));
  });
}

async function evaluate(expression) {
  const reply = await command("Runtime.evaluate", { expression, returnByValue: true });
  if (reply.exceptionDetails) throw new Error(reply.exceptionDetails.text);
  return reply.result.value;
}

try {
  const port = await until("DevTools port", () => {
    try { return readFileSync(join(profile, "DevToolsActivePort"), "utf8").split(/\r?\n/)[0]; }
    catch (error) { if (error.code !== "ENOENT") throw error; }
  });
  const tabs = await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(3000) }).then(response => response.json());
  const page = tabs.find(tab => tab.type === "page");
  assert(page?.webSocketDebuggerUrl, "Expected a tab in the new browser profile");
  socket = new WebSocket(page.webSocketDebuggerUrl);
  await until("DevTools connection", () => socket.readyState === WebSocket.OPEN);
  const navigation = await command("Page.navigate", { url: address });
  assert(!navigation.errorText, navigation.errorText);
  const submit = code => evaluate(`(() => {
    document.querySelector('#code').value = ${JSON.stringify(code)};
    document.querySelector('#pair').requestSubmit();
  })()`);
  await until("pairing form", () => evaluate("document.querySelector('#pair')?.hidden === false"));
  await submit(oldCode);
  await until("old code rejected", () => evaluate("document.querySelector('#status')?.textContent.includes('Incorrect code')"));
  await submit(newCode);
  await until("group and member visible", () => evaluate(`
    document.querySelector('#surface')?.hidden === false &&
    document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes(${JSON.stringify(member)})`));
} finally {
  if (socket?.readyState === WebSocket.OPEN) await command("Browser.close").catch(() => {});
  socket?.close();
  await Promise.race([exited, delay(1000, undefined, { ref: false })]);
  if (proc.exitCode === null && proc.signalCode === null && !launchError) proc.kill();
  await exited;
  rmSync(profile, { recursive: true, force: true, maxRetries: 8, retryDelay: 200 });
}

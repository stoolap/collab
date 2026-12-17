// Exercise a running group's pairing form in a real browser. The caller owns the group.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { verifyPairingContrast } from "../web/tools/theme-browser.mjs";

const [browser, address, oldCode, newCode, member] = process.argv.slice(2);
assert(browser && address && oldCode && newCode && member);
const response = await fetch(address, { signal: AbortSignal.timeout(5000) });
assert.equal(response.status, 200, "Serve the pairing page at the printed address");
await response.arrayBuffer();
const profile = mkdtempSync(join(tmpdir(), "collab-web-pair-"));
const proc = spawn(browser, ["--headless=new", "--disable-background-networking", "--no-first-run", "--no-proxy-server",
  "--remote-debugging-port=0", `--user-data-dir=${profile}`, address], { stdio: ["ignore", "ignore", "inherit"] });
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
    }, 5000);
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

async function key(key, windowsVirtualKeyCode) {
  for (const type of ["rawKeyDown", "keyUp"]) await command("Input.dispatchKeyEvent", { type, key, code: key, windowsVirtualKeyCode });
}

const snapshot = () => evaluate(`(() => {
  const code = document.querySelector('#code');
  const slots = Array.from(document.querySelectorAll('.code-slots span'));
  return { digits: slots.map(slot => slot.textContent).join(''), cursor: code.selectionStart,
    focused: document.activeElement === code, fits: document.documentElement.scrollWidth === innerWidth,
    names: Array.from(code.labels, label => label.textContent), inputmode: code.inputMode };
})()`);
const paste = text => evaluate(`(() => {
  const clipboardData = new DataTransfer();
  clipboardData.setData('text/plain', ${JSON.stringify(text)});
  document.querySelector('#code').dispatchEvent(new ClipboardEvent('paste', { clipboardData, cancelable: true }));
})()`);
async function shot(name) {
  const directory = process.env.COLLAB_WEB_PAIR_SHOTS;
  if (!directory) return;
  for (const theme of ["light", "dark"]) {
    await command("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: theme }] });
    const { data } = await command("Page.captureScreenshot", { format: "png" });
    writeFileSync(join(directory, `${name}-${theme}.png`), Buffer.from(data, "base64"));
  }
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
  await until("pairing form", () => evaluate("document.querySelector('#pair')?.hidden === false")).catch(async error => {
    const status = await evaluate("[location.protocol, document.title, document.querySelector('#status')?.textContent]");
    throw new Error(`${error.message} (${status.join(", ")})`);
  });
  await command("Emulation.setDeviceMetricsOverride", { width: 320, height: 620, deviceScaleFactor: 1, mobile: true });
  const empty = { digits: "", cursor: 0, focused: true, fits: true, names: ["Connection code"], inputmode: "numeric" };
  assert.deepEqual(await snapshot(), empty);
  assert(await evaluate(`Boolean(document.querySelector('.connection-logo[aria-label="Collab"] svg circle')?.getBoundingClientRect().width)`));
  for (const theme of ["light", "dark"]) {
    await command("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: theme }] });
    await verifyPairingContrast(evaluate);
  }
  await shot("empty");
  await command("Input.insertText", { text: "12" });
  await command("Input.insertText", { text: "x!" });
  await key("Backspace", 8);
  await command("Input.insertText", { text: "23" });
  await shot("partial");
  await key("ArrowLeft", 37);
  assert.deepEqual(await snapshot(), { ...empty, digits: "123", cursor: 2 });
  const point = await evaluate(`(() => {
    const r = document.querySelectorAll('.code-slots span')[1].getBoundingClientRect();
    return {x:r.x + r.width / 2, y:r.y + r.height / 2};
  })()`);
  for (const type of ["mousePressed", "mouseReleased"])
    await command("Input.dispatchMouseEvent", { ...point, type, button: "left", clickCount: 1 });
  await command("Input.insertText", { text: "4" });
  await paste("1-23x45");
  assert.deepEqual(await snapshot(), { ...empty, digits: "143", cursor: 2 });

  // Check formatting without using server attempts. Remove the listener before testing the real submission.
  await evaluate(`(() => {
    window.blockPair = event => { event.preventDefault(); event.stopImmediatePropagation(); };
    document.querySelector('#pair').addEventListener('submit', window.blockPair, true);
  })()`);
  for (const text of ["123456", "123 456", "123-456", " 123-456 "]) {
    await paste(text);
    assert.equal((await snapshot()).digits, "123456");
    await evaluate("document.querySelector('#code').setSelectionRange(2, 2)");
  }
  await evaluate("document.querySelector('#pair').removeEventListener('submit', window.blockPair, true)");
  await evaluate("document.querySelector('#code').select()");
  for (const digit of oldCode.replace(" ", "")) await command("Input.insertText", { text: digit });
  await key("Enter", 13);
  await until("old code rejected once", () => evaluate("document.querySelector('#status')?.textContent.includes('4 tries left')"));
  assert.deepEqual(await snapshot(), empty);
  await shot("wrong");
  await paste(newCode);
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

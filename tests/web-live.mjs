// CHROMIUM=chromium node tests/web-live.mjs /path/to/collab [shot-directory]
// Set COLLAB_WEB_TEST_AUTO=1 to test updates in the binary's own source repo.
// Uses a private Tern daemon, disposable repository and a scripted Claude member.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { copyFileSync, mkdtempSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { pageFault } from "../web/tools/page-faults.mjs";

const [exe, output] = process.argv.slice(2);
assert(exe, "Pass the Collab executable.");
const dir = mkdtempSync(join(tmpdir(), "collab-live-e2e-"));
const source = join(dir, "source"), collab = join(source, "target", "debug", "collab");
const automatic = process.env.COLLAB_WEB_TEST_AUTO === "1";
const repo = automatic ? source : join(dir, "repo"), home = join(dir, "collab"), control = join(dir, "control.sock");
const shots = output ? resolve(output) : join(dir, "shots");
const fixtures = join(import.meta.dirname, "shots");
const env = { ...process.env, COLLAB_HOME: home, COLLAB_NO_UPDATE: "1", USER: "robin", SHOTS: fixtures,
  SHOTS_PLAYS: join(fixtures, "web-live"), PATH: `${join(fixtures, "bin")}:${process.env.PATH}`,
  TERN_CONFIG_DIR: join(dir, "tern"), TERN_DAEMON_SOCKET: join(dir, "tern.sock"),
  XDG_CONFIG_HOME: join(dir, "config"), XDG_STATE_HOME: join(dir, "state"), XDG_CACHE_HOME: join(dir, "cache") };
for (const name of ["TERN_TSP_RECORD", "COLLAB_TSP", "DISPLAY", "WAYLAND_DISPLAY", "SSH_CONNECTION", "SSH_TTY", "SSH_CLIENT",
  "COLLAB_OPENAI_TOKEN", "COLLAB_OPENAI_URL"]) delete env[name];
const children = [];
const request = (cmd, args, timeout = 8000) => execFileSync(cmd, args, { cwd: repo, env, encoding: "utf8", timeout, stdio: ["ignore", "pipe", "pipe"] });
const ctl = (...args) => request("tern", ["ctl", "--control", control, ...args], args[0] === "shot" ? 25000 : 8000);
const offline = () => {
  try { return request(collab, ["status"]).startsWith("collab is not running"); }
  catch (error) {
    // a group that is closing can still hold its database or reset the status connection
    if (/group database is locked|Connection reset by peer/.test(error.stderr ?? "")) return false;
    throw error;
  }
};
const sourceGit = (...args) => request("git", ["-C", source, ...args]).trim();
const scenario = (...lines) => {
  const file = join(dir, "scenario.txt");
  writeFileSync(file, `${lines.join("\n")}\n`);
  return ctl("--file", file);
};
const nodes = selector => JSON.parse(ctl("tree", selector)).nodes;
const ternText = () => nodes(".sf-text, .sf-md, .sf-tool-ask-btn").map(node => node.text).join("\n");
const ternSend = text => scenario(`type ${JSON.stringify(text)}`, "key Return");
const quote = text => `'${text.replaceAll("'", "'\\''")}'`;
const child = (cmd, args) => {
  const proc = spawn(cmd, args, { cwd: repo, env, stdio: ["pipe", "pipe", "pipe"], detached: true });
  const exited = new Promise(resolve => proc.once("close", (code, signal) => resolve({ code, signal })));
  const current = { proc, out: "", err: "", exited };
  proc.on("error", error => { current.err += error.message; });
  proc.stdout.on("data", bytes => { current.out = (current.out + bytes).slice(-65536); });
  proc.stderr.on("data", bytes => { current.err = (current.err + bytes).slice(-65536); });
  children.push(current);
  return current;
};
const until = async (label, test, timeout = 10000) => {
  const end = Date.now() + timeout;
  do {
    const value = await test();
    if (value) return value;
    await delay(50);
  } while (Date.now() < end);
  throw new Error(`Timed out: ${label}`);
};
const startTern = async () => {
  const tern = child("tern", ["serve", "--control", control, "--out", shots]);
  await until("Tern control", () => {
    try { return ctl("ready"); } catch { return null; }
  });
  return tern;
};

let cdp, next = 0, disconnects = 0;
let inviteInBrowser = false;
const faults = [];
let pairingCode;
const pending = new Map();
function send(method, params = {}) {
  const id = ++next;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => { pending.delete(id); reject(new Error(`Chromium did not answer ${method}`)); }, 5000);
    pending.set(id, reply => {
      clearTimeout(timer);
      if (reply.error) reject(new Error(reply.error.message));
      else resolve(reply.result);
    });
    cdp.send(JSON.stringify({ id, method, params }));
  });
}
async function dom(expression) {
  const response = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (response.exceptionDetails) throw new Error(response.exceptionDetails.text);
  return response.result.value;
}
const root = `document.querySelector(".tsp-surface")?.shadowRoot`;
const has = text => dom(`${root}?.textContent.includes(${JSON.stringify(text)})`);
const key = async (key, windowsVirtualKeyCode) => {
  for (const type of ["rawKeyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key, code: key, windowsVirtualKeyCode });
};
async function click(expression) {
  const point = await dom(`(() => { const node = ${expression}; if (!node) return; node.scrollIntoView({block:"nearest"});
      const r = node.getBoundingClientRect(); return { x:r.x+r.width/2, y:r.y+r.height/2 }; })()`);
  assert(point, "Expected a clickable element");
  for (const type of ["mouseMoved", "mousePressed", "mouseReleased"]) {
    await send("Input.dispatchMouseEvent", { type, button: type === "mouseMoved" ? "none" : "left", clickCount: 1, ...point });
  }
}
async function enter(text) {
  await click(`${root}?.querySelector('[data-id="dock.line.ed"]')`);
  await send("Input.insertText", { text });
  await key("Enter", 13);
}
async function favicon(address) {
  assert.equal(await dom(`(async () => {
    const link = document.head.querySelector('link[rel="icon"][type="image/svg+xml"]');
    if (!link) return null;
    const image = new Image();
    image.src = link.href;
    await image.decode();
    return image.src;
  })()`), new URL("/assets/favicon.svg", address).href, "Chromium decodes the same-origin tab icon under the live CSP");
}
async function pair(address, code) {
  const response = await fetch(address, { signal: AbortSignal.timeout(4000) });
  assert.equal(response.status, 200, "Serve the page at the printed address");
  await response.arrayBuffer();
  const navigation = await send("Page.navigate", { url: address });
  assert(!navigation.errorText, navigation.errorText);
  await until("pairing form", () => dom("document.querySelector('#pair')?.hidden === false"));
  assert(await dom(`Boolean(document.querySelector('.connection-logo[aria-label="Collab"] svg circle')?.getBoundingClientRect().width)`));
  await favicon(address);
  await send("Input.insertText", { text: code.replace(" ", "") });
  await until("paired surface", () => dom(`Boolean(${root})`));
  await favicon(address);
}
async function verifyFonts(address) {
  const letters = "ğüşöçıİĞŞ";
  const families = ["Geist", "Geist Mono"];
  const url = new URL(address);
  const probes = families.flatMap(family => [400, 600].map(weight => ({ family, weight })));
  const assets = await dom(`(async () => {
    const sample = document.createElement('div');
    sample.id = 'fixture-fonts';
    sample.style.cssText = 'position:absolute;top:0;left:0;opacity:0;pointer-events:none';
    document.body.append(sample);
    await Promise.all(${JSON.stringify(probes)}.map(async ({ family, weight }) => {
      const run = document.createElement('div');
      run.style.font = weight + ' 13px "' + family + '"';
      run.textContent = ${JSON.stringify(letters)};
      sample.append(run);
      await document.fonts.load(run.style.font, run.textContent);
    }));
    await document.fonts.ready;
    return performance.getEntriesByType('resource').map(entry => entry.name).filter(name => name.endsWith('.woff2'));
  })()`);
  assert.equal(new Set(assets).size, 4, "Only the four upright Latin/Latin Extended fonts load");
  for (const asset of assets) {
    assert.equal(new URL(asset).origin, url.origin);
    const reply = await fetch(asset);
    assert.equal(reply.status, 200);
    assert.equal(reply.headers.get("content-type"), "font/woff2");
    await reply.arrayBuffer();
  }
  const page = await fetch(url);
  assert.match(page.headers.get("content-security-policy"), /font-src 'self';/);
  await page.arrayBuffer();
  await send("DOM.enable");
  await send("CSS.enable");
  const { root: { nodeId: doc } } = await send("DOM.getDocument");
  for (const [i, { family, weight }] of probes.entries()) {
    const { nodeId } = await send("DOM.querySelector", { nodeId: doc, selector: `#fixture-fonts > :nth-child(${i + 1})` });
    const { fonts } = await send("CSS.getPlatformFontsForNode", { nodeId });
    assert.equal(fonts.reduce((count, font) => count + font.glyphCount, 0), letters.length);
    assert(fonts.every(font => font.isCustomFont && font.familyName.startsWith(family)), `${family} ${weight}: ${JSON.stringify(fonts)}`);
  }
  await dom("document.querySelector('#fixture-fonts').remove()");
  assert.match(await dom(`getComputedStyle(${root}.querySelector('.sf-reader')).fontFamily`), /^Geist,/);
  const monoStyles = await dom(`(() => {
    const reader = ${root}.querySelector('.sf-reader');
    const sample = document.createElement('div');
    sample.style.display = 'none';
    sample.innerHTML = '<div class="sf-code">!= -&gt;</div><div class="sf-diff">!= -&gt;</div>'
      + '<div class="sf-ansi">!= -&gt;</div><span class="sf-t-code">!= -&gt;</span><div class="sf-md"><code>!= -&gt;</code></div>';
    reader.append(sample);
    const styles = Array.from(sample.querySelectorAll('.sf-code, .sf-diff, .sf-ansi, .sf-t-code, code'), node => {
      const { fontFamily, fontVariantLigatures } = getComputedStyle(node);
      return { fontFamily, fontVariantLigatures };
    });
    sample.remove();
    return styles;
  })()`);
  assert.equal(monoStyles.length, 5);
  for (const { fontFamily, fontVariantLigatures } of monoStyles) {
    assert.match(fontFamily, /^"Geist Mono",/);
    assert.equal(fontVariantLigatures, "none");
  }
  console.log("Live web: Geist and Geist Mono draw Turkish at 400 and 600; four same-origin WOFF2 files, MIME and CSP verified.");
}
const shot = async name => writeFileSync(join(shots, `${name}.png`), Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64"));
const traffic = () => readFileSync(join(home, "web-smoke.events"), "utf8").trim().split("\n");
const bound = setTimeout(() => {
  for (const { proc } of children) if (proc.pid && proc.exitCode === null && proc.signalCode === null) {
    try { process.kill(-proc.pid, "SIGKILL"); } catch { /* already exited */ }
  }
}, 180000);

async function automaticUpdates() {
  const meta = name => `document.querySelector('meta[name=fixture-update]')?.content === ${JSON.stringify(name)}`;
  const viewport = `${root}?.querySelector('.sf-main-viewport')`;
  const atEnd = () => dom(`(() => { const pane = ${viewport}; return pane?.hasAttribute('data-following') && pane.scrollHeight - pane.clientHeight - pane.scrollTop <= 2; })()`);
  const member = () => sourceGit("worktree", "list", "--porcelain").split("\n\n")
    .find(tree => tree.includes("\nbranch refs/heads/collab/ann"))?.split("\n")[0].slice("worktree ".length);
  const commit = (path, contents) => {
    const work = member();
    assert(work, "Ann's member worktree");
    writeFileSync(join(work, path), contents);
    sourceGit("-C", work, "add", path);
    sourceGit("-C", work, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--no-gpg-sign", "-qm", path);
    return sourceGit("-C", work, "rev-parse", "HEAD");
  };
  const html = readFileSync(join(source, "web", "live.html"), "utf8");
  const page = name => commit("web/live.html", html.replace("<title>", `<meta name="fixture-update" content="${name}"><title>`));
  const build = readFileSync(join(source, "web", "build.sh"), "utf8");
  const opener = ["COLLAB_HOME", "COLLAB_NO_UPDATE", "USER", "SHOTS", "SHOTS_PLAYS", "PATH", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"]
    .map(name => `${name}=${quote(env[name])}`).join(" ");
  const tern = await startTern();
  scenario("size 1120 700", `run ${JSON.stringify(`cd ${quote(repo)} && ${opener} ${quote(collab)} up --members ann`)}`);
  await until("Tern composer", () => nodes('[data-id="dock.line.ed"]').length);
  ternSend("/web");
  const url = await until("Tern browser address", () => nodes('[data-role="collab.web.address"]')[0]?.text.match(/http:\/\/127\.0\.0\.1:\d+\//)?.[0], 60000);
  const code = await until("Tern pairing code", () => nodes('[data-role="collab.web.code"]')[0]?.text.match(/\d{3} \d{3}/)?.[0]);
  ctl("key", "Escape");
  const merged = sha => until("Collab merged the member commit", () => sourceGit("rev-parse", "main") === sha);
  const beforePair = page("before-pair");
  ternSend("/merge @ann");
  await merged(beforePair);
  await until("the listening server updates before a tab pairs", async () => (await (await fetch(url)).text()).includes('content="before-pair"'), 60000);
  const logo = "src/tui/logo.svg";
  const logoOnly = commit(logo, readFileSync(join(source, logo), "utf8").replace("<svg ", '<svg data-fixture-logo="updated" '));
  ternSend("/merge @ann");
  await merged(logoOnly);
  await until("a logo-only merge refreshes the code page", async () => (await (await fetch(url)).text()).includes('data-fixture-logo="updated"'), 60000);
  const [icon, alias] = await Promise.all(["/assets/favicon.svg", "/favicon.ico"].map(path => fetch(new URL(path, url))));
  const svg = await icon.text();
  assert.match(svg, /data-fixture-logo="updated"/, "A logo-only merge also rebuilds the favicon");
  for (const response of [icon, alias]) {
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "image/svg+xml");
  }
  assert.equal(await alias.text(), svg);
  await pair(url, code.replace(" ", ""));
  console.log("A logo-only merge refreshes the source-built pairing page; Chromium shows the Collab logo and pairs.");
  assert(await dom(meta("before-pair")));
  request(collab, ["say", "@ann", "web smoke: no tab"]);
  await until("conversation before updating", () => has("Web smoke: worked without a tab."));
  // Real transcript rows, with enough older content to read above the live end.
  for (let i = 1; i <= 16; i++) request(collab, ["say", `History row ${i} for the reload test`]);
  await until("history fills the viewport", () => has("History row 16 for the reload test"));
  const good = await dom("performance.timeOrigin");
  const unrelated = commit("fixture-not-web", "No web change");
  ternSend("/merge @ann");
  await merged(unrelated);
  const broken = commit("web/build.sh", "echo 'Fixture build broken' >&2\nexit 1\n");
  ternSend("/merge @ann");
  await merged(broken);
  const group = join(home, "source", readdirSync(join(home, "source"))[0]);
  await until("automatic build failure in the local log", () => readFileSync(join(group, "collab.log"), "utf8").includes("Fixture build broken"));
  ctl("shot", "tern-auto-update-failed");
  assert(!readdirSync(join(group, "web")).includes(unrelated), "Do not build the unchanged web tree");
  assert.equal(await dom("performance.timeOrigin"), good, "Neither an unrelated merge nor a broken build reloads the tab");
  assert(await dom(meta("before-pair")));
  const started = join(dir, "build-started"), release = join(dir, "build-release");
  const slow = commit("web/build.sh", `touch ${quote(started)}\nuntil test -f ${quote(release)}; do sleep 0.05; done\n${build}`);
  ternSend("/merge @ann");
  await merged(slow);
  await until("the first update is still building", () => readdirSync(dir).includes("build-started"));
  commit("web/build.sh", build);
  // Shift every row so restoring just scrollTop differs from restoring the anchor.
  const css = "web/src/tsp/kinds/layout.css";
  commit(css, `${readFileSync(join(source, css), "utf8")}\n.sf-main-content { padding-block-start: 48px; }\n`);
  const updated = page("tern-refresh");
  ternSend("/merge @ann");
  await merged(updated);
  const composer = `${root}?.querySelector('[data-id="dock.line.ed"]')`;
  const draft = "draft before automatic reload";
  await click(composer);
  await send("Input.insertText", { text: draft });
  await until("Tern shares the draft before reload", () => nodes('[data-id="dock.line.ed"]').some(node => node.text.includes(draft)));
  assert(await dom(`Boolean(${root}?.activeElement?.matches('.sf-ime'))`));
  await until("transcript follows the live end", atEnd);
  await dom(`${viewport}.focus({ preventScroll: true })`);
  // The queue can make the conversation shorter than its usual input coordinates.
  const point = await dom(`(() => {
    const box = ${viewport}.getBoundingClientRect();
    return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
  })()`);
  await send("Input.dispatchMouseEvent", { type: "mouseWheel", ...point, deltaX: 0, deltaY: -610 });
  const position = await until("reading an older row", () => dom(`(() => {
    const pane = ${viewport};
    if (!pane || pane.hasAttribute('data-following')) return null;
    const bounds = pane.getBoundingClientRect();
    const row = [...pane.querySelectorAll('[data-id]')].find(node => {
      const box = node.getBoundingClientRect();
      return box.height > 0 && box.bottom > bounds.top && box.top < bounds.bottom;
    });
    return row && { id: row.dataset.id, offset: row.getBoundingClientRect().top - bounds.top };
  })()`));
  await shot("web-reading-before-update");
  let start = performance.now();
  writeFileSync(release, "");
  await until("Tern-driven automatic reload", () => dom(meta("tern-refresh")), 60000);
  await until("conversation after reload", () => has("Web smoke: worked without a tab."));
  await favicon(url);
  await until("draft after reload", () => dom(`${composer}?.textContent.includes(${JSON.stringify(draft)})`));
  await until("same reading position under the new stylesheet", () => dom(`(() => {
    const pane = ${viewport};
    if (!pane || pane.hasAttribute('data-following')) return false;
    const row = [...pane.querySelectorAll('[data-id]')].find(node => node.dataset.id === ${JSON.stringify(position.id)});
    return row && Math.abs(row.getBoundingClientRect().top - pane.getBoundingClientRect().top - ${position.offset}) <= 2;
  })()`));
  assert(await dom(`${root}?.activeElement === ${viewport}`), "The reading pane, not the composer, still has focus");
  assert.equal(await dom("sessionStorage.getItem('collab-web.1 position')"), null, "The new page consumes the position once");
  console.log(`Tern merge to loaded browser scene: ${(performance.now() - start).toFixed(1)} ms`);
  assert(!nodes('[data-role="collab.web.code"]').length);
  await shot("web-auto-updated");
  await click(composer);
  await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "a", code: "KeyA", windowsVirtualKeyCode: 65, modifiers: 2 });
  await key("Backspace", 8);
  await until("Tern sees the cleared draft", () => nodes('[data-id="dock.line.ed"]').every(node => !node.text.includes(draft)));
  ternSend("/quit");
  await until("Tern group ended", offline);
  ctl("quit");
  await tern.exited;

  const headless = child(collab, ["web", "serve", repo]);
  const ready = await until("headless address and code", () => headless.out.match(/Open (http:\/\/127\.0\.0\.1:\d+\/).*?Pairing code: (\d{3} ?\d{3})/s), 60000);
  await pair(ready[1], ready[2].replace(" ", ""));
  const nextPage = page("headless-refresh");
  await enter("/merge @ann");
  await merged(nextPage);
  start = performance.now();
  await until("headless automatic reload", () => dom(meta("headless-refresh")), 60000);
  await until("same headless conversation", () => has("Web smoke: worked without a tab."));
  await until("headless reload still follows the live end", atEnd);
  console.log(`Headless merge to loaded browser scene: ${(performance.now() - start).toFixed(1)} ms`);
  assert.equal([...headless.out.matchAll(/Pairing code:/g)].length, 1);
  assert.equal(headless.proc.exitCode, null);
  headless.proc.kill("SIGINT");
  assert.deepEqual(await headless.exited, { code: 0, signal: null });
}

async function manualUpdates(baseline, live) {
  const tern = await startTern();
  const paneEnv = ["COLLAB_HOME", "COLLAB_NO_UPDATE", "USER", "SHOTS", "SHOTS_PLAYS", "PATH", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"]
    .map(name => `${name}=${quote(env[name])}`).join(" ");
  scenario("size 1120 700", `run ${JSON.stringify(`cd ${quote(repo)} && ${paneEnv} ${quote(collab)} up --members ann,cam`)}`);
  await until("Tern composer", () => nodes('[data-id="dock.line.ed"]').length);
  ternSend("/web");
  const url = await until("Tern browser address", () => nodes('[data-role="collab.web.address"]')[0]?.text.match(/http:\/\/127\.0\.0\.1:\d+\//)?.[0], 60000);
  const code = pairingCode = await until("Tern pairing code", () => nodes('[data-role="collab.web.code"]')[0]?.text.match(/\d{3} \d{3}/)?.[0]);
  const group = join(home, "repo", readdirSync(join(home, "repo"))[0]);
  const installed = join(group, "web", baseline);
  assert.equal(statSync(installed).mode & 0o777, 0o700);
  assert(!readFileSync(join(installed, "live.html"), "utf8").includes("fixture-update"), "Do not serve the dirty source tree");
  ctl("shot", "tern-pair");
  await pair(url, code.replace(" ", ""));
  await verifyFonts(url);
  await until("Tern pairing window closed", () => !nodes('[data-role="collab.web.code"]').length);
  for (const type of ["rawKeyDown", "keyUp"]) {
    await send("Input.dispatchKeyEvent", { type, key: "t", code: "KeyT", windowsVirtualKeyCode: 84, modifiers: 2 });
  }
  const tasks = `${root}?.querySelector('[data-id="layer.board"]')`;
  await until("Tasks opens beside the browser composer", () => dom(`Boolean(${tasks})`));
  await send("Emulation.setDeviceMetricsOverride", { width: 360, height: 640, deviceScaleFactor: 1, mobile: false });
  await click(`${root}?.querySelector('[data-id="dock.line.ed"]')`);
  await send("Input.insertText", { text: "@ann web smoke: permission" });
  await until("the browser can type with Tasks open", () => dom(`Boolean(${tasks}) && ${root}.querySelector('[data-id="dock.line.ed"]').textContent.includes('web smoke: permission')`));
  await key("Enter", 13);
  await until("the sent message leaves Tasks open", () => dom(`Boolean(${tasks}) && ${root}.querySelector('.sf-main-viewport').textContent.includes('web smoke: permission')`));
  await until("permission and Tasks can share the narrow browser", () => dom(`Boolean(${tasks}?.querySelector('.sf-ov-end button') && ${root}.querySelector('.sf-tool-ask-btn'))`));
  await shot("web-tasks-and-permission");
  await key("Escape", 27);
  await until("Escape closes Tasks first", () => dom(`!${tasks}`));
  await send("Emulation.setDeviceMetricsOverride", { width: 1120, height: 700, deviceScaleFactor: 1, mobile: false });
  await until("browser permission", () => dom(`${root}?.querySelector('.sf-tool-ask-btn')?.textContent.includes('Deny')`));
  await until("Tern permission", () => nodes(".sf-tool-ask-btn").some(node => node.text === "Deny"));
  ctl("shot", "tern-permission");
  await shot("web-permission");
  await click(`[...${root}.querySelectorAll('.sf-tool-ask-btn')].find(b => b.textContent.trim() === 'Deny')`);
  await until("browser permission result", () => has("Web smoke: permission denied."));
  await until("Tern permission cleared", () => !nodes(".sf-tool-ask-btn").length);
  await until("Tern has the same reply", () => ternText().includes("Web smoke: permission denied."));
  assert.deepEqual(traffic(), ["message", "deny"]);
  await click(`${root}?.querySelector('[data-id="dock.line.ed"]')`);
  await send("Input.insertText", { text: "/web" });
  const painted = dom(`new Promise(resolve => {
    const timeout = performance.now() + 3000;
    const frame = () => {
      if (${root}?.textContent.includes('This browser is connected.')) requestAnimationFrame(() => resolve(true));
      else if (performance.now() < timeout) requestAnimationFrame(frame);
      else resolve(false);
    };
    requestAnimationFrame(frame);
  })`);
  const pressed = performance.now();
  await key("Enter", 13);
  assert(await painted, "Browser /web shows connection help");
  console.log(`Chromium Enter to painted /web reply: ${(performance.now() - pressed).toFixed(2)} ms`);
  assert.equal(nodes('[data-role="collab.web.code"]').length, 0);
  assert.equal(inviteInBrowser, false, "The pairing code role must never enter the browser stream");

  await enter("/help");
  await until("browser Help panel", () => dom(`Boolean(${root}?.querySelector('[data-role="omp.overlay.hotkeys"]'))`));
  await until("Tern mirrors the Help panel", () => nodes('[data-role="omp.overlay.hotkeys"]').length);
  await key("Escape", 27);
  await until("Help panel closed", () => dom(`!${root}?.querySelector('[data-role="omp.overlay.hotkeys"]')`));
  await send("Browser.grantPermissions", { origin: new URL(url).origin, permissions: ["clipboardReadWrite", "clipboardSanitizedWrite"] });
  await enter("/copy");
  const copyRow = `[...${root}.querySelectorAll('[role="option"]')].find(row => row.textContent.includes('Web smoke: permission denied.'))`;
  await until("copy picker selects the latest reply", () => dom(`(${copyRow})?.getAttribute('aria-selected') === 'true'`));
  await click(copyRow);
  await until("OSC 52 copies the reply into Chromium's clipboard", async () => (await dom("navigator.clipboard.readText()")).includes("Web smoke: permission denied."));
  await key("Escape", 27);

  sourceGit("add", "web/live.html");
  sourceGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--no-gpg-sign", "-qm", "Update the published page");
  ternSend("/web");
  await until("new page without a group restart", () => dom("document.querySelector('meta[name=fixture-update]')?.content === 'merged-page'"), 60000);
  await until("conversation after page update", () => has("Web smoke: permission denied."));
  const updated = join(group, "web", sourceGit("rev-parse", "main"));
  assert.equal(statSync(updated).mode & 0o777, 0o700);
  assert(!readFileSync(join(group, "collab.log"), "utf8").includes(code));
  ctl("key", "Escape");

  const installedPage = join(updated, "live.html");
  const goodPage = readFileSync(installedPage, "utf8");
  const badPage = "The installed page was changed after the build.";
  const badDigest = "The web package asset does not match its digest.";
  writeFileSync(installedPage, badPage);
  const beforeBadUpdate = disconnects;
  ternSend("/web");
  await until("Tern reports the damaged package", () => ternText().includes(badDigest));
  const response = await fetch(url, { signal: AbortSignal.timeout(4000) });
  assert.equal(await response.text(), goodPage, "A failed update keeps serving the last verified page");
  assert.equal(disconnects, beforeBadUpdate, "A failed update does not disconnect the tab");
  assert(await has("Web smoke: permission denied."));
  writeFileSync(installedPage, goodPage);
  ctl("key", "Escape");

  const beforeReload = await dom("performance.timeOrigin");
  await send("Page.reload");
  await until("reloaded conversation", async () => (await dom("performance.timeOrigin")) > beforeReload && await has("Web smoke: permission denied."));
  const before = disconnects;
  ternSend("/restart");
  await until("restart closed the socket", () => disconnects > before);
  await until("conversation after restart", () => has("Web smoke: permission denied."));
  await favicon(url);
  assert(await dom("webCloseCodes.includes(4002)"), "A real /restart sends the restart reason and keeps the browser key");
  assert.deepEqual(traffic(), ["message", "deny"]);
  await until("Tern composer after restart", () => nodes('[data-id="dock.line.ed"]').length);
  ternSend("/quit");
  await until("Tern closes after /quit", () => !nodes('[data-id="dock.line.ed"]').length);
  await until("Tern group ended", () => dom(`document.querySelector('#status')?.textContent.includes('ended')`));
  assert(await dom("webCloseCodes.at(-1) === 4001"));
  await until("Tern group process ended", offline);
  assert(!readFileSync(join(group, "stream"), "utf8").includes("This browser is connected."), "Connection feedback stays in the browser");

  // SDK recording and a local code are mutually exclusive.
  const recording = join(dir, "record.jsonl");
  scenario(`run ${JSON.stringify(`cd ${quote(repo)} && ${paneEnv} TERN_TSP_RECORD=${quote(recording)} ${quote(collab)} up`)}`);
  await until("recording group started", () => nodes('[data-id="dock.line.ed"]').length);
  ternSend("/web");
  await until("recording explanation", () => ternText().includes("This session is being recorded"));
  assert.equal(nodes('[data-role="collab.web.code"]').length, 0);
  ctl("key", "Escape");
  ternSend("/quit");
  await until("recorded group ended", offline);
  const frames = readFileSync(recording, "utf8");
  assert(frames.includes("does not show a pairing code"));
  assert(!frames.includes("collab.web.code"));
  ctl("quit");
  await tern.exited;

  const terminal = await startTern();
  scenario("size 1120 700", `run ${JSON.stringify(`cd ${quote(repo)} && ${paneEnv} COLLAB_TSP=0 ${quote(collab)} up`)}`);
  await until("plain terminal group is running", () => !offline());
  await delay(300);
  ternSend("/web");
  ctl("expect", JSON.stringify("collab web serve in this directory"));
  ctl("shot", "terminal-web-handoff");
  ternSend("/quit");
  await until("plain terminal ended", offline);
  ctl("quit");
  await terminal.exited;

  const headless = child(collab, ["web", "serve", repo]);
  const start = await until("headless address and code", () => headless.out.match(/Open (http:\/\/127\.0\.0\.1:\d+\/).*?Pairing code: (\d{3} ?\d{3})/s), 60000);
  headless.proc.stdin.end("\n");
  const renewed = await until("Enter renews the code, even if stdin closes", () => [...headless.out.matchAll(/Pairing code: (\d{3} ?\d{3})/g)][1]?.[1]);
  request(collab, ["say", "@ann", "web smoke: no tab"]);
  await until("member answered without a tab", () => traffic().includes("no-tab"));
  await pair(start[1], renewed.replace(" ", ""));
  await until("headless conversation", () => has("Web smoke: worked without a tab."));
  assert(await has("Web smoke: permission denied."), "Headless mode continues the ordinary terminal group's conversation");
  assert.deepEqual(traffic(), ["message", "deny", "no-tab"]);
  headless.proc.kill("SIGINT");
  await until("headless end page", () => dom(`document.querySelector('#status')?.textContent.includes('ended')`));
  assert(await dom("webCloseCodes.at(-1) === 4001"));
  await shot("web-ended");
  assert.deepEqual(await headless.exited, { code: 0, signal: null });

  const damaged = child(collab, ["web", "serve", repo]);
  const ready = await until("headless address before a failed restart", () => damaged.out.match(/Open (http:\/\/127\.0\.0\.1:\d+\/).*?Pairing code: (\d{3} ?\d{3})/s));
  await pair(ready[1], ready[2].replace(" ", ""));
  await until("headless conversation before a failed restart", () => has("Web smoke: worked without a tab."));
  // A done card's picture loads under the page's own CSP (#26771).
  execFileSync("sh", [join(fixtures, "mcp.sh"), "cam", "task", '{"title":"Delivery picture"}', "claim", '{"id":1}',
    "done", JSON.stringify({ id: 1, note: "The screen after the change", no_commit: true, shot: join(source, "assets", "screens", "tern-light.png") })],
  { cwd: repo, env: { ...env, COLLAB: collab }, timeout: 70000, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  const picture = `${root}?.querySelector('[data-role="collab.shot"] img')`;
  await until("the delivery picture loads", () => dom(`(() => { const img = ${picture}; img?.scrollIntoView({ block: "center" });
    return Boolean(img?.complete && img.naturalWidth && img.src.startsWith("blob:")); })()`), 20000);
  await shot("web-delivery-picture");
  writeFileSync(installedPage, badPage);
  await enter("/restart");
  await until("failed restart reports the bad package", () => (damaged.err + damaged.out).includes(badDigest));
  await until("failed restart ends the process", () => damaged.proc.exitCode !== null);
  assert.deepEqual(await damaged.exited, { code: 1, signal: null });
  await until("failed restart releases the group", offline);
  await assert.rejects(fetch(ready[1], { signal: AbortSignal.timeout(2000) }), error => error.cause?.code === "ECONNREFUSED");
  console.log("Live web: Tern pairing, Help, permission, reload and restart; recording, terminal handoff, headless group, Ctrl+C and damaged package recovery verified.");
}

try {
  mkdirSync(repo);
  mkdirSync(shots, { recursive: true });
  // Isolate the binary's source branch. The test never changes the real main.
  const sourceRepo = process.env.COLLAB_WEB_TEST_REPO ?? resolve(import.meta.dirname, "..");
  request("git", ["clone", "--quiet", "--shared", "--branch", "main", "--single-branch", sourceRepo, source]);
  mkdirSync(join(source, "target", "debug"), { recursive: true });
  copyFileSync(resolve(exe), collab);
  const baseline = sourceGit("rev-parse", "main");
  const live = join(source, "web", "live.html");
  if (!automatic) {
    writeFileSync(live, readFileSync(live, "utf8").replace("<title>", '<meta name="fixture-update" content="merged-page"><title>'));
    request("git", ["init", "-q"]);
    request("git", ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--no-gpg-sign", "--allow-empty", "-qm", "Fixture"]);
  }
  const chrome = child(process.env.CHROMIUM || "chromium", ["--headless=new", "--remote-debugging-port=0", "--no-first-run",
    "--disable-background-networking", "--no-proxy-server", `--user-data-dir=${join(dir, "browser")}`,
    ...(process.env.CHROMIUM_NO_SANDBOX === "1" ? ["--no-sandbox"] : []), "about:blank"]);
  const debug = await until("Chrome DevTools", () => chrome.err.match(/DevTools listening on ws:\/\/(127\.0\.0\.1:\d+)/)?.[1]);
  const page = (await (await fetch(`http://${debug}/json/list`)).json()).find(page => page.type === "page");
  cdp = new WebSocket(page.webSocketDebuggerUrl);
  await once(cdp, "open");
  cdp.addEventListener("message", ({ data }) => {
    const reply = JSON.parse(data);
    if (reply.method === "Network.webSocketClosed") disconnects++;
    const fault = pageFault(reply);
    if (fault) faults.push(fault);
    if (reply.method === "Network.webSocketFrameReceived" && reply.params.response.opcode === 2 && pairingCode) {
      const bytes = Buffer.from(reply.params.response.payloadData, "base64");
      inviteInBrowser ||= bytes.includes('"role":"collab.web.code"') || bytes.includes(pairingCode);
    }
    pending.get(reply.id)?.(reply);
    pending.delete(reply.id);
  });
  await send("Network.enable");
  await send("Log.enable");
  await send("Runtime.enable");
  // Chromium checks ARIA, as a screen reader would find it, only while its accessibility tree is on.
  await send("Accessibility.enable");
  await send("Page.enable");
  await send("Page.addScriptToEvaluateOnNewDocument", { source: `
    window.webCloseCodes = [];
    window.WebSocket = class extends WebSocket {
      constructor(...args) {
        super(...args);
        this.addEventListener('close', event => window.webCloseCodes.push(event.code));
      }
    };
  ` });
  await send("Emulation.setDeviceMetricsOverride", { width: 1120, height: 700, deviceScaleFactor: 1, mobile: false });

  if (automatic) await automaticUpdates();
  else await manualUpdates(baseline, live);
  assert.deepEqual(faults, [], "the live page logged a refused load, an accessibility warning or an error");
} catch (error) {
  const hideCode = text => text.replace(/\b\d{3} \d{3}\b/g, "[pairing code hidden]");
  for (const { proc, out, err } of children) console.error(`${proc.spawnfile}:\n${hideCode(out.slice(-4000))}\n${hideCode(err.slice(-4000))}`);
  throw error;
} finally {
  clearTimeout(bound);
  cdp?.close();
  for (const { proc } of children) if (proc.pid && proc.exitCode === null && proc.signalCode === null) {
    try { process.kill(-proc.pid, "SIGKILL"); } catch { /* already exited */ }
  }
  await Promise.all(children.map(child => child.exited));
  rmSync(dir, { recursive: true, force: true });
}

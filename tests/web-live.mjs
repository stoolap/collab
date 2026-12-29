// Build main with `cargo build --locked` (without `embedded-web`). The release
// binary cannot exercise installation and updates of packages from source.
// env -u COLLAB_MEMBER CHROMIUM=chromium node tests/web-live.mjs target/debug/collab [shot-directory]
// Set COLLAB_WEB_TEST_AUTO=1 to test updates in the binary's own source repo.
// Also set COLLAB_WEB_TEST_COMPAT=1 to build both binaries and test a coupled Rust/Web update.
// Set COLLAB_WEB_TEST_ATTACHMENTS=1 to test image attachments on the packaged page.
// Set COLLAB_WEB_TEST_THOUGHT=1 to test thought streaming on the packaged page.
// Set COLLAB_WEB_TEST_NOTIFY=1 to test system notifications with a fake browser Notification.
// Set COLLAB_WEB_TEST_SHELL=after to test and capture the shell draft hint.
// Uses a private Tern daemon, disposable repository and a scripted Claude member.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { closeSync, copyFileSync, mkdtempSync, mkdirSync, openSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { launchChromium, onInterrupt } from "../web/tools/chromium.mjs";
import { pageFault } from "../web/tools/page-faults.mjs";
import { verifyAttachments } from "./web-attachments.mjs";
import { fakeNotifications, verifyNotifications } from "./web-notify.mjs";
import { verifyThemeSwitch } from "./web-theme.mjs";

const [exe, output] = process.argv.slice(2);
assert(exe, "Pass the Collab executable.");
const dir = realpathSync(mkdtempSync(join(tmpdir(), "collab-live-e2e-")));
const automatic = process.env.COLLAB_WEB_TEST_AUTO === "1";
const compatibility = automatic && process.env.COLLAB_WEB_TEST_COMPAT === "1";
const source = join(dir, "source"), profile = compatibility ? "release" : "debug", collab = join(source, "target", profile, "collab");
const attachments = process.env.COLLAB_WEB_TEST_ATTACHMENTS === "1";
const thoughtOnly = process.env.COLLAB_WEB_TEST_THOUGHT === "1";
const notify = process.env.COLLAB_WEB_TEST_NOTIFY === "1";
const shellDraft = process.env.COLLAB_WEB_TEST_SHELL;
const repo = automatic ? source : join(dir, "project-with-a-long-directory-name", "repo"), home = join(dir, "collab"), control = join(dir, "control.sock");
const shots = output ? resolve(output) : join(dir, "shots");
const fixtures = join(import.meta.dirname, "shots");
const env = { ...process.env, COLLAB_HOME: home, COLLAB_NO_UPDATE: "1", USER: "robin", SHOTS: fixtures,
  SHOTS_PLAYS: join(fixtures, "web-live"), PATH: `${join(fixtures, "bin")}:${process.env.PATH}`,
  TERN_CONFIG_DIR: join(dir, "tern"), TERN_DAEMON_SOCKET: join(dir, "tern.sock"),
  XDG_CONFIG_HOME: join(dir, "config"), XDG_STATE_HOME: join(dir, "state"), XDG_CACHE_HOME: join(dir, "cache"),
  COLLAB_WEB_TEST_OWNER: dir };
for (const name of ["TERN_TSP_RECORD", "COLLAB_TSP", "DISPLAY", "WAYLAND_DISPLAY", "SSH_CONNECTION", "SSH_TTY", "SSH_CLIENT",
  "COLLAB_OPENAI_TOKEN", "COLLAB_OPENAI_URL", "COLLAB_WEB_BUILD_WORK"]) delete env[name];
if (compatibility) {
  env.CARGO_TARGET_DIR = join(source, "target");
  env.CARGO_PROFILE_RELEASE_OPT_LEVEL = "0";
}
function startGuard() {
  const fd = openSync(dir, "r");
  try {
    return spawn(process.execPath, [join(import.meta.dirname, "web-live-guard.mjs")], {
      cwd: dir, detached: true, stdio: ["pipe", "ignore", "inherit", fd],
    });
  } finally { closeSync(fd); }
}
const guard = process.platform === "linux" ? startGuard() : null;
const guarded = guard && new Promise(resolve => {
  guard.on("error", error => { console.error(error); });
  guard.stdin.on("error", error => { console.error(error); });
  guard.once("close", code => resolve(code === 0));
});
const children = [];
const request = (cmd, args, timeout = 8000) => execFileSync(cmd, args, { cwd: repo, env, encoding: "utf8", timeout, stdio: ["ignore", "pipe", "pipe"] });
const ctl = (...args) => request("tern", ["ctl", "--control", control, ...args], args[0] === "shot" ? 25000 : 8000);
const offline = () => {
  try { return request(collab, ["status"]).startsWith("collab is not running"); }
  catch (error) {
    // a group that is closing can still hold its database or drop the status connection
    if (/group database is locked|Connection reset by peer|Broken pipe/.test(error.stderr ?? "")) return false;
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
const paneEnv = `HOME=${quote(dir)} ${["COLLAB_HOME", "COLLAB_NO_UPDATE", "USER", "SHOTS", "SHOTS_PLAYS", "PATH", "XDG_CONFIG_HOME", "XDG_STATE_HOME",
  "XDG_CACHE_HOME", "COLLAB_WEB_TEST_OWNER"].map(name => `${name}=${quote(env[name])}`).join(" ")}`;
const child = (cmd, args) => {
  const proc = spawn(cmd, args, { cwd: repo, env: cmd === collab ? { ...env, HOME: dir } : env, stdio: ["pipe", "pipe", "pipe"], detached: true });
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

let chrome, send, disconnects = 0;
let inviteInBrowser = false;
const faults = [];
let expectedFault;
let pairingCode;
async function dom(expression) {
  const response = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (response.exceptionDetails) throw new Error(response.exceptionDetails.text);
  return response.result.value;
}
const root = `document.querySelector(".tsp-surface")?.shadowRoot`;
const has = text => dom(`${root}?.textContent.includes(${JSON.stringify(text)})`);
const key = async (key, windowsVirtualKeyCode, modifiers = 0, code = key) => {
  for (const type of ["rawKeyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key, code, windowsVirtualKeyCode, modifiers });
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
// /check opens the project check with the keys in its command; a click moves them between it and the composer,
// and Esc closes the card only, the composer's draft kept.
async function checkField() {
  const field = id => `${root}?.querySelector('[data-id="${id}"]')`;
  const command = field("dock.project-check.step.command"), composer = field("dock.line.ed");
  const text = node => dom(`${node}?.querySelector('.cb-ed-text')?.textContent ?? null`);
  const focused = node => dom(`Boolean(${node}?.classList.contains('focused'))`);
  await enter("/check");
  await until("/check gives the command the keys", () => focused(command));
  await send("Input.insertText", { text: "cargo test" });
  await until("typing goes to the command", async () => await text(command) === "cargo test");
  await click(composer);
  await until("a click gives the composer the keys", () => focused(composer));
  await send("Input.insertText", { text: "a draft" });
  await until("typing goes to the composer", async () => await text(composer) === "a draft");
  await click(command);
  await until("a click gives the command the keys back", () => focused(command));
  await send("Input.insertText", { text: " -q" });
  await until("the command takes the rest", async () => await text(command) === "cargo test -q");
  assert.equal(await text(composer), "a draft");
  await shot("web-check-field");
  await key("Escape", 27);
  await until("Esc closes the card", async () => !await dom(`Boolean(${command})`));
  await until("the composer has the keys again", () => focused(composer));
  assert.equal(await text(composer), "a draft", "Esc keeps the composer's draft");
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
async function verifyFonts() {
  const typography = await dom(`(async () => {
    const reader = ${root}.querySelector('.cb-reader');
    const sample = document.createElement('div');
    sample.style.display = 'none';
    sample.innerHTML = '<div class="cb-code cb-output">│─</div><div class="cb-diff cb-output">diff</div>'
      + '<div class="cb-ansi cb-output">output</div><span class="cb-t-code">inline</span>'
      + '<div class="cb-md"><h1>Title</h1><h2>Subtitle</h2><h3>Heading</h3><p>ğüşöçıİĞŞ <strong>bold</strong> <code>code</code></p>'
      + '<div class="code-head"><button>Copy</button></div></div>';
    reader.append(sample);
    const rule = node => {
      const { fontFamily, fontSize, fontWeight, lineHeight } = getComputedStyle(node);
      return [fontFamily, fontSize, fontWeight, lineHeight];
    };
    const styles = Array.from(sample.querySelectorAll('.cb-code, .cb-diff, .cb-ansi, h1, h2, h3, p, strong, code, button'), rule);
    const ui = rule(reader);
    sample.remove();
    await document.fonts.ready;
    return { styles, ui, faces: document.fonts.size, downloads: performance.getEntriesByType('resource')
      .filter(({ name }) => /\\.(?:woff2?|ttf|otf)(?:\\?|$)/.test(name)).map(({ name }) => name) };
  })()`);
  const [sans, ...ui] = typography.ui;
  const mono = typography.styles[0][0];
  assert.match(sans, /^-apple-system, BlinkMacSystemFont, "Segoe UI", system-ui,/);
  assert.match(mono, /^ui-monospace, SFMono-Regular, Menlo,/);
  assert.deepEqual(ui, ["14px", "400", "20px"]);
  assert.deepEqual(typography.styles, [
    ...Array.from({ length: 3 }, () => [mono, "14px", "400", "21px"]),
    [sans, "22px", "600", "30px"], [sans, "19px", "600", "27px"], [sans, "16px", "600", "26px"],
    [sans, "16px", "400", "26px"], [sans, "16px", "600", "26px"], [mono, "14.4px", "400", "26px"],
    [sans, "13px", "500", "18px"],
  ]);
  assert.equal(typography.faces, 0);
  assert.deepEqual(typography.downloads, []);
  console.log("Live web: system fonts and shared typography; no font downloads.");
}
const shot = async name => writeFileSync(join(shots, `${name}.png`), Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64"));

async function verifyShellDraft() {
  const before = shellDraft === "before";
  const composer = `${root}.querySelector('[data-id="dock.line.ed"]')`;
  const chip = `${root}.querySelector('[data-role="collab.view.composer.to"]')`;
  const text = () => dom(`(() => {
    const contents = ${composer}.querySelector('.cb-ed-text').cloneNode(true);
    for (const hint of contents.querySelectorAll('.cb-ed-ph, .cb-ed-ghost')) hint.remove();
    return contents.textContent;
  })()`);
  const showingShell = () => dom(`Boolean(${chip}?.textContent.includes('Shell'))`);
  const expectDraft = (draft, shell) => until(JSON.stringify(draft), async () =>
    await text() === draft && await showingShell() === shell);
  const type = text => send("Input.insertText", { text });
  const clear = async () => {
    await key("a", 65, 2, "KeyA");
    await key("Backspace", 8);
    await expectDraft("", false);
  };
  const draft = before ? "$ ls" : "$ cargo nextest run";
  if (!before) {
    await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 1, mobile: false });
    const hint = await until("the phone placeholder names shell commands", () => dom(`(() => {
      const node = ${composer}.querySelector('.cb-ed-ph');
      if (!node?.textContent.includes('$ shell')) return;
      const range = document.createRange();
      range.selectNodeContents(node);
      return { lines: range.getClientRects().length, width: range.getBoundingClientRect().width,
        available: node.closest('.cb-ed-text').getBoundingClientRect().width };
    })()`));
    assert.equal(hint.lines, 1, "The placeholder fits one line at 390 px");
    assert(hint.width <= hint.available, JSON.stringify(hint));
    console.log(`Shell placeholder at 390 px: ${hint.width.toFixed(1)} px in ${hint.available.toFixed(1)} px.`);
  }
  await click(composer);
  if (!before) {
    await type("$");
    await expectDraft("$ ", true);
    await key("Enter", 13);
    await expectDraft("$ ", true);
    for (const theme of ["light", "dark"]) {
      await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: theme }] });
      await until("the narrow shell theme", () => dom(`${root}.querySelector('.cb-surface').dataset.theme === '${theme}'`));
      await shot(`typed-dollar-390-${theme}`);
      await key("Backspace", 8);
      await expectDraft("$", false);
      assert(await has("→ everyone"));
      await shot(`bare-dollar-390-${theme}`);
      await type("git");
      await expectDraft("$git", false);
      await shot(`literal-dollar-git-390-${theme}`);
      await clear();
      await type("$");
      await expectDraft("$ ", true);
    }
    await key("Backspace", 8);
    await expectDraft("$", false);
    await type(" ");
    await expectDraft("$ ", true);
    await clear();
    for (const char of "$git log") await type(char);
    await expectDraft("$ git log", true);
    await clear();
    await type("price ");
    await type("$");
    await expectDraft("price $", false);
    await clear();
    const paste = value => dom(`(() => {
      const data = new DataTransfer();
      data.setData('text/plain', ${JSON.stringify(value)});
      ${root}.activeElement.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
    })()`);
    for (const [value, shell] of [["$", false], ["$git log", false], ["$ git log", true]]) {
      await paste(value);
      await expectDraft(value, shell);
      await clear();
    }
    await send("Input.imeSetComposition", { text: "$", selectionStart: 1, selectionEnd: 1 });
    await type("$");
    await expectDraft("$", false);
    await clear();
  }
  await send("Input.insertText", { text: draft });
  await until("shell draft is typed", () => dom(`${composer}.querySelector('.cb-ed-text')?.textContent === ${JSON.stringify(draft)}`));
  if (!before) await until("shell hint", () => dom(`${chip}?.textContent.includes('Shell')`));
  else assert.equal(await dom(`Boolean(${chip})`), false);
  for (const width of before ? [1440] : [1440, 390]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: width === 390 ? 844 : 900, deviceScaleFactor: 1, mobile: false });
    for (const theme of ["light", "dark"]) {
      await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: theme }] });
      await until("shell draft theme", () => dom(`${root}.querySelector('.cb-surface').dataset.theme === '${theme}'`));
      if (!before) assert(await dom(`(() => {
        const name = ${chip}.querySelector('[data-role="collab.view.composer.to.name"]');
        return name.textContent === 'Shell' && name.scrollWidth <= name.clientWidth;
      })()`), `The Shell label fits at ${width} px (${theme})`);
      await shot(`shell-draft-${width}-${theme}`);
    }
  }
  if (before) return;
  await key("Home", 36);
  await key("Delete", 46);
  await expectDraft(draft.slice(1), false);
  await clear();
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  await key("t", 84, 2, "KeyT");
  await until("Tasks sits beside the composer", () => dom(`${root}.querySelector('[data-id="layer.board"]')?.hasAttribute('data-beside')`));
  await click(composer);
  // A refused command stays: what is typed next joins it, with and without a wait for the refusal.
  for (const command of ["/review", "/role"]) {
    await type(command + " ");
    await expectDraft(command + " ", false);
    await key("Enter", 13);
    await type("a");
    await expectDraft(command + " a", false);
    await key("Backspace", 8);
    await expectDraft(command + " ", false);
    await key("Enter", 13);
    await delay(500);
    await type("b");
    await expectDraft(command + " b", false);
    await clear();
  }
  for (const [spaces, command] of [[" ", "printf shell-first"], ["   ", "printf shell-second"]]) {
    await type("$");
    if (spaces.length > 1) await type(spaces.slice(1));
    await expectDraft(`$${spaces}`, true);
    await key("Enter", 13);
    await expectDraft(`$${spaces}`, true);
    await type(command);
    await expectDraft(`$${spaces}${command}`, true);
    await key("Enter", 13);
    await expectDraft("", false);
    await until("shell command ran", () => dom(`${root}.querySelector('[data-role="collab.view.shell.result"]')?.textContent.includes('Exit 0') &&
      ${root}.querySelector('[data-role="collab.view.shell.result"]')?.textContent.includes(${JSON.stringify(command)})`));
  }
  // Both Enters go before the page can have a frame: the command still runs in the shell.
  await type("$ ");
  await expectDraft("$ ", true);
  await Promise.all([key("Enter", 13), send("Input.insertText", { text: "printf shell-fast" }), key("Enter", 13)]);
  await until("the fast shell command ran", () => dom(`${root}.querySelector('[data-role="collab.view.shell.result"]')?.textContent.includes('printf shell-fast')`));
  await expectDraft("", false);
  await type("z");
  await expectDraft("z", false);
  await clear();
}

const traffic = () => readFileSync(join(home, "web-smoke.events"), "utf8").trim().split("\n");
function killChildren() {
  for (const { proc } of children) if (proc.pid && proc.exitCode === null && proc.signalCode === null) {
    try { process.kill(-proc.pid, "SIGKILL"); } catch { /* already exited */ }
  }
}
const timeoutSeconds = compatibility ? 480 : 180;
const bound = setTimeout(async () => {
  console.error(`Live web test exceeded ${timeoutSeconds} seconds`);
  try { await close(); } finally { process.exit(1); }
}, timeoutSeconds * 1000);
let closing;
function close() {
  return closing ??= (async () => {
    clearTimeout(bound);
    try { await chrome?.close(); } finally {
      guard?.stdin.end();
      if (!await guarded) {
        killChildren();
        rmSync(dir, { recursive: true, force: true });
        if (guard) throw new Error("Live test process cleanup failed");
      }
    }
    await Promise.all(children.map(child => child.exited));
  })();
}
const offInterrupt = onInterrupt(close);

async function automaticUpdates() {
  const meta = name => `document.querySelector('meta[name=fixture-update]')?.content === ${JSON.stringify(name)}`;
  const viewport = `${root}?.querySelector('.cb-main-viewport')`;
  const atEnd = () => dom(`(() => { const pane = ${viewport}; return pane?.hasAttribute('data-following') && pane.scrollHeight - pane.clientHeight - pane.scrollTop <= 2; })()`);
  const composerBox = role => dom(`Boolean(${root}?.querySelector('[data-composer-part="composer"][data-role="collab.view.${role}"]')?.getBoundingClientRect().height)`);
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
  const tern = await startTern();
  scenario("size 1120 700", `run ${JSON.stringify(`cd ${quote(repo)} && ${paneEnv} ${quote(collab)} up --members ann`)}`);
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
  const logo = "src/app/logo.svg";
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
  await until("history fills the viewport", async () => await has("History row 16 for the reload test") &&
    await dom(`${viewport}.scrollHeight - ${viewport}.clientHeight > 12`));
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
  const slow = commit("web/build.sh", `touch ${quote(started)}
deadline=$(($(date +%s) + 60))
until test -f ${quote(release)}; do
    test -d ${quote(dir)} && test "$(date +%s)" -lt "$deadline" || exit 1
    sleep 0.05
done
${build}`);
  ternSend("/merge @ann");
  await merged(slow);
  await until("the first update is still building", () => readdirSync(dir).includes("build-started"));
  commit("web/build.sh", build);
  // Shift every row so restoring just scrollTop differs from restoring the anchor.
  const css = "web/src/tsp/kinds/layout.css";
  commit(css, `${readFileSync(join(source, css), "utf8")}\n.cb-main-content { padding-block-start: 48px; }\n`);
  const updated = page("tern-refresh");
  ternSend("/merge @ann");
  await merged(updated);
  const composer = `${root}?.querySelector('[data-id="dock.line.ed"]')`;
  const draft = "draft before automatic reload";
  await click(composer);
  await send("Input.insertText", { text: draft });
  await until("Tern shares the draft before reload", () => nodes('[data-id="dock.line.ed"]').some(node => node.text.includes(draft)));
  assert(await dom(`Boolean(${root}?.activeElement?.matches('.cb-ime'))`));
  await until("transcript follows the live end", atEnd);
  let position;
  if (!compatibility) {
    await dom(`${viewport}.focus({ preventScroll: true })`);
    await key("PageUp", 33);
    position = await until("reading an older row", () => dom(`(() => {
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
  }
  let start = performance.now();
  writeFileSync(release, "");
  await until("Tern-driven automatic reload", () => dom(meta("tern-refresh")), 60000);
  await until("conversation after reload", () => has("Web smoke: worked without a tab."));
  await favicon(url);
  await until("draft after reload", () => dom(`${composer}?.textContent.includes(${JSON.stringify(draft)})`));
  if (position) {
    await until("same reading position under the new stylesheet", () => dom(`(() => {
      const pane = ${viewport};
      if (!pane || pane.hasAttribute('data-following')) return false;
      const row = [...pane.querySelectorAll('[data-id]')].find(node => node.dataset.id === ${JSON.stringify(position.id)});
      return row && Math.abs(row.getBoundingClientRect().top - pane.getBoundingClientRect().top - ${position.offset}) <= 2;
    })()`));
    assert(await dom(`${root}?.activeElement === ${viewport}`), "The reading pane, not the composer, still has focus");
  } else await until("reload still follows the live end", atEnd);
  assert.equal(await dom("sessionStorage.getItem('collab-web.1 position')"), null, "The new page consumes the position once");
  console.log(`Tern merge to loaded browser scene: ${(performance.now() - start).toFixed(1)} ms`);
  assert(!nodes('[data-role="collab.web.code"]').length);
  await shot("web-auto-updated");
  await click(composer);
  await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "a", code: "KeyA", windowsVirtualKeyCode: 65, modifiers: 2 });
  await key("Backspace", 8);
  await until("Tern sees the cleared draft", () => nodes('[data-id="dock.line.ed"]').every(node => !node.text.includes(draft)));

  if (compatibility) {
    const rust = "src/app/tsp/composer_bar.rs", web = "web/src/tsp/parts.ts";
    const replace = (path, from, to) => {
      const text = readFileSync(join(source, path), "utf8");
      assert(text.includes(from), `The coupling fixture must change ${path}`);
      return commit(path, text.replace(from, to));
    };
    replace(rust, 'screen_role!(self.surface.browser || folder.is_some(), "editor")',
      'if self.surface.browser { "collab.view.editor-compat" } else { screen_role!(folder.is_some(), "editor") }');
    replace(web, '"collab.view.editor":', '"collab.view.editor-compat":');
    const coupled = page("coupled-update");
    const before = await dom("performance.timeOrigin");
    const connections = disconnects;
    ternSend("/merge @ann");
    await merged(coupled);
    const later = page("web-after-rust");
    ternSend("/merge @ann");
    await merged(later);

    // A manual request waits for the same selector to finish. The old server
    // issues an invite instead of installing either incompatible revision.
    ternSend("/web");
    await until("the compatible server still issues a code", () => nodes('[data-role="collab.web.code"]').length);
    ctl("key", "Escape");
    assert(!readdirSync(join(group, "web")).some(sha => sha === coupled || sha === later));
    assert.equal(await dom("performance.timeOrigin"), before);
    assert.equal(disconnects, connections);
    assert((await (await fetch(url)).text()).includes('content="tern-refresh"'));
    assert(await composerBox("editor"));
    await enter("Sent while the newer package waits for restart.");
    await until("message sent through the retained page", () => has("Sent while the newer package waits for restart."));
    await shot("web-compatible-before-restart");
    await dom("sessionStorage.clear()");
    await send("Page.navigate", { url: "about:blank" });
    await until("browser leaves the Tern group", () => dom("location.href === 'about:blank'"));
  }

  ternSend("/quit");
  // The next group has the same address. A tab that has not seen the end keeps its key and gets no pairing form.
  if (!compatibility) await until("the page shows that the group ended", () => dom(`document.querySelector('#status')?.textContent.includes('ended')`));
  await until("Tern group ended", offline);
  ctl("quit");
  await tern.exited;

  if (compatibility) rmSync(join(group, "web"), { recursive: true });
  const cold = performance.now();
  const headless = child(collab, ["web", "serve", repo]);
  const ready = await until("headless address and code", () => headless.out.match(/Open (http:\/\/127\.0\.0\.1:\d+\/).*?Pairing code: (\d{3} ?\d{3})/s), 60000);
  if (compatibility) console.log(`Cold historical package to listening: ${(performance.now() - cold).toFixed(1)} ms`);
  await pair(ready[1], ready[2].replace(" ", ""));
  if (compatibility) {
    await until("stale binary starts cold with the last compatible package", async () => await dom(meta("tern-refresh")) && await composerBox("editor"));
    assert.deepEqual(readdirSync(join(group, "web")), [updated]);
    const beforeRestart = disconnects;
    await enter("/restart");
    await until("restart uses the new binary and package on the same port", async () => await dom(meta("web-after-rust")) && await composerBox("editor-compat"), 240000);
    assert(disconnects > beforeRestart, "Restart closes and reopens the browser connection");
    assert.equal(await dom("location.origin"), new URL(ready[1]).origin);
    await enter("Sent after the composer role changed.");
    await until("message sent through the new composer", () => has("Sent after the composer role changed."));
    await shot("web-compatible-after-restart");
  }
  const nextPage = page("headless-refresh");
  await enter("/merge @ann");
  await merged(nextPage);
  start = performance.now();
  await until("headless automatic reload", () => dom(meta("headless-refresh")), 60000);
  await until("same headless conversation", () => has("Web smoke: worked without a tab."));
  await until("headless reload still follows the live end", atEnd);
  console.log(`Headless merge to loaded browser scene: ${(performance.now() - start).toFixed(1)} ms`);
  assert.equal([...headless.out.matchAll(/Pairing code:/g)].length, compatibility ? 2 : 1);
  if (compatibility) {
    const build = request("cargo", ["build", "--release", "--locked", "--message-format=json"], 60000);
    const artifact = build.trim().split("\n").map(line => JSON.parse(line)).find(event => event.reason === "compiler-artifact" && event.executable === collab);
    assert(artifact?.fresh, "A Web-only merge does not rebuild the Rust binary");
    console.log("The next compatible Web merge reloads Chromium without rebuilding the Rust binary.");
    await send("Page.navigate", { url: "about:blank" });
    await until("browser leaves the headless group", () => dom("location.href === 'about:blank'"));
  }
  assert.equal(headless.proc.exitCode, null);
  headless.proc.kill("SIGINT");
  assert.deepEqual(await headless.exited, { code: 0, signal: null });
}

async function verifyProjectFolder() {
  const id = "dock.line.bar.extras.folder";
  const folder = `${root}?.querySelector('[data-id="${id}"]')`;
  const rail = `${root}?.querySelector('.cb-rail')`;
  assert.equal(nodes(`[data-id="${id}"]`).length, 0, "Tern inserts its own folder");
  for (const [width, theme] of [[768, "light"], [360, "light"], [360, "dark"]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: theme }] });
    const layout = await dom(`(async () => {
      for (let i = 0; i < 3; i++) await new Promise(r => requestAnimationFrame(r));
      const folder = ${folder};
      const label = folder.querySelector('.cb-seg-t');
      const bar = folder.closest('[data-id="dock.line.bar"]');
      const action = bar.querySelector('[data-role="collab.view.composer.send"], [data-role="collab.view.composer.stop"]').getBoundingClientRect();
      const box = bar.getBoundingClientRect();
      const segments = [...folder.parentElement.children];
      const keys = elements => elements.map(node => node.dataset.id.split('.').at(-1));
      return { order: keys(segments), visible: keys(segments.filter(node => node.offsetWidth)),
        clipped: label.scrollWidth > label.clientWidth && getComputedStyle(label).textOverflow === 'ellipsis',
        inside: box.left >= -1 && box.right <= innerWidth + 1 && Math.abs(action.right - box.right) <= 1 && action.width > 0,
        fits: segments.every(node => node.getBoundingClientRect().right <= action.left + 1) };
    })()`);
    assert.equal(await dom(`${folder}?.textContent`), repo);
    assert.deepEqual(await dom(`[${folder}?.dataset.tip, ${folder}?.title]`), ["Open project files", ""], "The collab tooltip replaces the browser's");
    assert.deepEqual(layout.order, ["folder", "unread", "head", "crew", "spend", "tasks", "tape"], "The composer bar keeps its left-side segment order");
    assert(layout.inside && layout.fits, `Segments and the composer button fit at ${width}px: ${JSON.stringify(layout)}`);
    assert(layout.visible.includes("folder") && layout.clipped, `The long folder path uses an ellipsis at ${width}px`);
    if (width === 360) assert(layout.visible.includes("crew"), "Members remain available beside Project files");
    await shot(`web-folder-${width}-${theme}`);
    if (width !== 768) scenario(`appearance ${theme}`, `size ${width} 700`, `shot tern-folder-${width}-${theme}`);
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "light" }] });
  await until("Project files moves to the closed rail", () => dom(`${rail}?.contains(${folder}) && ${rail}.offsetWidth === 48`));
  assert.equal(await dom(`${root}.querySelectorAll('[data-id="${id}"]').length`), 1);
  const tooltipFits = item => dom(`(() => {
    const tip = ${item}.querySelector('[role="tooltip"]');
    const box = tip.getBoundingClientRect(), edge = ${rail}.getBoundingClientRect().right;
    return tip.checkVisibility() && Math.abs(box.left - edge - 8) < 1 &&
      box.right <= innerWidth && box.top >= 0 && box.bottom <= innerHeight && !${item}.hasAttribute('title');
  })()`);
  await dom(`${folder}.focus()`);
  const firstTipFits = await tooltipFits(folder);
  for (const id of ["unread", "tasks", "crew"]) {
    await key("Tab", 9);
    assert.equal(await dom(`${root}.activeElement?.dataset.id`), `dock.line.bar.extras.${id}`);
  }
  assert.equal(await dom(`${root}.activeElement?.getAttribute('aria-label')`), "Members, 2");
  const member = `${root}.activeElement`;
  for (const scheme of ["light", "dark"]) {
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
    await shot(`web-rail-members-tooltip-${scheme}`);
  }
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "light" }] });
  assert(firstTipFits, "The first rail tooltip floats inside the window when closed");
  assert(await tooltipFits(member));
  assert(await dom(`(() => {
    const [name, shortcut, detail] = ${member}.querySelector('[role="tooltip"]').children;
    return name.textContent === 'Members · 2' && shortcut.textContent === 'Ctrl+O' &&
      name.getBoundingClientRect().bottom <= detail.getBoundingClientRect().top &&
      detail.offsetHeight === parseFloat(getComputedStyle(detail).lineHeight);
  })()`));
  const { nodes: accessible } = await send("Accessibility.getFullAXTree");
  const memberButton = accessible.find(node => node.role?.value === "button" && node.name?.value === "Members, 2");
  assert.match(memberButton?.description?.value ?? "", /^Members · 2\s*Ctrl\+O\s*Each member's model and effort$/);
  const expand = `${rail}.querySelector('button[aria-label="Expand toolbar"]')`;
  const expandTip = `${expand}.querySelector('[role="tooltip"]')`;
  const tipVisible = `${expandTip}?.checkVisibility() && ${expandTip}.textContent === 'Expand toolbar'`;
  const expandPoint = await dom(`(() => {
    const { x, y, width, height } = ${expand}.getBoundingClientRect();
    return { x: x + width / 2, y: y + height / 2 };
  })()`);
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...expandPoint });
  assert(await dom(`${tipVisible} && ${root}.activeElement !== ${expand}`), "Hover shows the Expand toolbar hint");
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 100, y: 0 });
  assert(!(await dom(tipVisible)), "The hint hides when the pointer leaves");
  await dom(`${folder}.focus()`);
  await key("Tab", 9, 8);
  assert(await dom(`${tipVisible} && ${root}.activeElement === ${expand}`), "Shift+Tab from Project files shows the Expand toolbar hint");
  assert(await tooltipFits(expand), "The last rail tooltip floats inside the window when closed");
  await shot("web-rail-expand-tooltip");
  await click(expand);
  await until("the rail expands without overlaying the composer", () => dom(`${rail}.offsetWidth === 232 && !${rail}.hasAttribute('data-moving') &&
    ${rail}.getBoundingClientRect().right <= ${root}.querySelector('[data-composer-part="composer"]').getBoundingClientRect().left`));
  assert(await tooltipFits(`${rail}.querySelector('button[aria-label="Collapse toolbar"]')`), "The last tooltip fits when open");
  await dom(`${folder}.focus()`);
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 24, y: 65 });
  assert(await tooltipFits(folder), "The first tooltip fits when open");
  assert.equal(await dom(`getComputedStyle(${rail}.querySelector('.cb-rail-brand b')).fontSize`), "16px");
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 380, y: 12 });
  await shot("web-rail-expanded-wordmark");
  await click(folder);
  const panel = `${root}?.querySelector('.cb-file-sheet:not(.cb-sheet-exit) .cb-file-card')`;
  const copy = `${panel}?.querySelector('button[aria-label="Copy project path"]')`;
  await until("the folder button opens Project files", () => dom(`Boolean(${copy}) && ${folder}.getAttribute('aria-expanded') === 'true' && !${panel}.getAnimations().some(a => a.pending || a.playState === 'running')`));
  assert(await dom(`${panel}.getBoundingClientRect().left >= ${rail}.getBoundingClientRect().right`), "The file tree opens beside the rail");
  await shot("web-folder-beside-open-rail");
  await key("Escape", 27);
  await until("Escape closes Project files and focuses its rail item", () => dom(`!${panel} && ${root}.activeElement === ${folder}`));
  await click(folder);
  await until("the file tree reopens", () => dom(`Boolean(${copy}) && !${panel}.getAnimations().some(a => a.pending || a.playState === 'running')`));
  await click(copy);
  await until("the folder copy announces Copied", () => dom(`Boolean(${panel}?.querySelector('button[aria-label="Copied"]'))`));
  assert.equal(await dom("navigator.clipboard.readText()"), repo);
  const file = `${panel}?.querySelector('[role="treeitem"][title="example.rs"]')`;
  await until("Project files lists the source fixture", () => dom(`Boolean(${file})`));
  await click(file);
  const code = `${root}?.querySelector('.cb-file-viewer .cb-code .cb-lt')`;
  await until("the source viewer renders code", () => dom(`${code}?.textContent === 'fn main() {}'`));
  assert.match(await dom(`getComputedStyle(${code}).fontFamily`), /^ui-monospace, SFMono-Regular, Menlo,/);
  await key("Escape", 27);
  await until("the source viewer closes", () => dom(`!${root}?.querySelector('.cb-overlay:not(.cb-sheet-exit) .cb-file-viewer')`));
  await dom(`${panel}.querySelector('button[aria-label="Close project files"]').focus()`);
  await key("Escape", 27);
  await until("Project files closes", () => dom(`!${panel} && ${folder}.getAttribute('aria-expanded') === 'false'`));
  assert(await dom(`${root}.activeElement === ${folder}`), "Escape returns focus to the rail item");
  const columnAndPadding = await dom(`(() => {
    const css = getComputedStyle(${root}.querySelector('.cb-reader'));
    return parseFloat(css.getPropertyValue('--cb-reader-column')) + parseFloat(css.paddingLeft) + parseFloat(css.paddingRight);
  })()`);
  for (const [threshold, expected] of [[48 - 1, 0], [48, 48], [232 - 1, 48], [232, 232]]) {
    await send("Emulation.setDeviceMetricsOverride", { width: columnAndPadding + threshold, height: 900, deviceScaleFactor: 1, mobile: false });
    await until(`Rail width is ${expected}px at ${columnAndPadding + threshold}px`, () => dom(`(${rail}?.offsetWidth ?? 0) === ${expected}`));
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  await until("The rail keeps its expanded preference when room returns", () => dom(`${rail}?.offsetWidth === 232`));
  await click(`${rail}?.querySelector('button[aria-label="Collapse toolbar"]')`);
  await send("Emulation.setEmulatedMedia", { features: [] });
  await send("Emulation.setDeviceMetricsOverride", { width: 1120, height: 700, deviceScaleFactor: 1, mobile: false });
  scenario("appearance light", "size 1120 700");
  console.log("Live web: narrow composer, rail placement and Tab order, file tree focus return and full-path copy verified.");
}

async function verifyRightPanelWidth(messages) {
  const inbox = `${root}?.querySelector('[data-id="layer.inbox"]')`;
  const handle = `${inbox}?.querySelector('.cb-panel-resize')`;
  const width = size => dom(`${inbox}?.querySelector('.cb-ov-card').offsetWidth === ${size}`);
  const desktop = { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false };
  await until("My Messages has its default width and resize handle", async () => await width(400) && await dom(`${handle}?.checkVisibility()`));
  assert(!nodes('.sf-panel-resize').length, "Tern does not get the resize handle");

  // A real pointer drag moves into the conversation without selecting text or dismissing the sheet.
  const composer = `${root}?.querySelector('[data-id="dock.line.ed"]')`;
  const draft = "resize draft";
  await click(composer);
  await send("Input.insertText", { text: draft });
  await until("draft appears beside My Messages", () => dom(`${composer}.textContent.includes(${JSON.stringify(draft)})`));
  const focus = await dom(`${root}.activeElement.className`);
  const point = await dom(`(() => {
    const { x, y, width, height } = ${handle}.getBoundingClientRect();
    return { x: x + width / 2, y: y + height / 2 };
  })()`);
  const mouse = (type, x, clickCount = 1) => send("Input.dispatchMouseEvent", { type, x, y: point.y, button: "left", clickCount,
    buttons: type === "mouseReleased" ? 0 : 1 });
  await mouse("mousePressed", point.x);
  await mouse("mouseMoved", point.x - 150);
  await until("the card and the conversation move during a drag", async () => await width(550) &&
    await dom(`${root}.querySelector('.cb-reader').style.getPropertyValue('--cb-reader-right') === '550px'`));
  await mouse("mouseReleased", point.x - 150);
  assert(await dom(`${inbox}.hasAttribute('data-beside') && ${composer}.textContent.includes(${JSON.stringify(draft)}) &&
    ${root}.activeElement.className === ${JSON.stringify(focus)} && document.getSelection().isCollapsed`), "Drag preserves panel, draft, focus and selection");
  await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "a", code: "KeyA", windowsVirtualKeyCode: 65, modifiers: 2 });
  await key("Backspace", 8);
  await until("draft cleared", () => dom(`!${composer}.textContent.includes(${JSON.stringify(draft)})`));

  await send("Emulation.setDeviceMetricsOverride", { ...desktop, width: 1150 });
  await until("width clamps beside the conversation", () => width(362));
  await send("Emulation.setDeviceMetricsOverride", { ...desktop, width: 680 });
  await until("overlay uses its default size without a handle", async () => await width(400) &&
    await dom(`!${handle}.checkVisibility() && !${inbox}.hasAttribute('data-beside')`));
  await send("Emulation.setDeviceMetricsOverride", desktop);
  await until("the drag preference survives a narrow window", () => width(550));

  await dom(`${inbox}.querySelector('.cb-ov-end button').focus()`);
  await key("Tab", 9, 8); // Shift+Tab from the first header control to the handle.
  assert(await dom(`${root}.activeElement === ${handle} && ${handle}.getAttribute('aria-valuenow') === '550'`));
  await key("ArrowLeft", 37);
  await until("a left step widens the right panel", () => width(558));
  await key("Home", 36);
  await until("Home clamps to 320px", () => width(320));
  const minX = await dom(`${handle}.getBoundingClientRect().left + ${handle}.offsetWidth / 2`);
  for (const count of [1, 2]) {
    await mouse("mousePressed", minX, count);
    await mouse("mouseReleased", minX, count);
  }
  await until("double-click returns to the frame default", () => width(400));
  await key("End", 35);
  await until("End keeps the conversation beside the widest panel", async () => await width(652) && await dom(`${inbox}.hasAttribute('data-beside')`));
  await key("Escape", 27);
  await until("Escape closes My Messages from the handle", () => dom(`!${inbox}`));
  assert(await dom(`${root}.activeElement === ${messages} || ${root}.activeElement?.matches('.cb-ime')`), "Escape returns focus to the opener or composer");

  await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "t", code: "KeyT", windowsVirtualKeyCode: 84, modifiers: 2 });
  const tasks = `${root}?.querySelector('[data-id="layer.board"]')`;
  await until("Tasks has an independent width", () => dom(`${tasks}?.querySelector('.cb-ov-card').offsetWidth === 400`));
  await key("Escape", 27);
  await until("Tasks closes", () => dom(`!${tasks}`));
  await click(messages);
  await until("My Messages keeps its width on reopen", () => width(652));
  await key("Escape", 27);
  await until("My Messages closes again", () => dom(`!${inbox}`));
}

async function manualUpdates(baseline, live) {
  const tern = await startTern();
  scenario("size 1120 700", `run ${JSON.stringify(`cd ${quote(repo)} && ${paneEnv} ${quote(collab)} up --members ann,cam`)}`);
  await until("Tern composer", () => nodes('[data-id="dock.line.ed"]').length);
  ternSend("/web");
  const url = await until("Tern browser address", () => nodes('[data-role="collab.web.address"]')[0]?.text.match(/http:\/\/127\.0\.0\.1:\d+\//)?.[0], 60000);
  const code = pairingCode = await until("Tern pairing code", () => nodes('[data-role="collab.web.code"]')[0]?.text.match(/\d{3} \d{3}/)?.[0]);
  const group = join(home, "repo", readdirSync(join(home, "repo"))[0]);
  const installed = join(group, "web", baseline);
  if (!thoughtOnly) {
    assert.equal(statSync(installed).mode & 0o777, 0o700);
    assert(!readFileSync(join(installed, "live.html"), "utf8").includes("fixture-update"), "Do not serve the dirty source tree");
  }
  ctl("shot", "tern-pair");
  await pair(url, code.replace(" ", ""));
  if (thoughtOnly) {
    request(collab, ["say", "@ann", "web smoke: thought"]);
    const thought = (text, live) => dom(`Array.from(${root}.querySelectorAll('.cb-section[data-chat-part="thought"]')).some(section => {
      const body = section.querySelector('.cb-section-body');
      return section.hasAttribute('data-live') === ${live} && body.textContent.includes(${JSON.stringify(text)}) && body.getBoundingClientRect().height > 0;
    })`);
    await until("the first thought chunk is visible before the provider finishes", () => thought("First thought chunk.", true));
    await shot("thought-live-light");
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }] });
    await until("dark thought view", () => dom(`${root}.querySelector('.cb-surface').dataset.theme === 'dark'`));
    await shot("thought-live-dark");
    writeFileSync(join(home, "finish-thought"), "");
    await until("the thought remains open after the answer", async () => await has("Reply after thought.") && await thought("Settled thought.", false));
    console.log("Live web: first thought chunk, continued display and streamed thought appearance verified.");
    return;
  }
  await until("Tern pairing window closed", () => !nodes('[data-role="collab.web.code"]').length);
  if (notify) {
    await verifyNotifications({ root, send, dom, click, key, until, shot,
      post: body => execFileSync("sh", [join(fixtures, "mcp.sh"), "cam", "post", JSON.stringify({ kind: "answer", body })],
        { cwd: repo, env: { ...env, COLLAB: collab }, timeout: 12000 }) });
    return;
  }
  await verifyFonts();
  if (attachments) {
    await verifyAttachments({ url, root, dir, group, send, dom, key, click, until, shot,
      post: body => execFileSync("sh", [join(fixtures, "mcp.sh"), "cam", "post", JSON.stringify({ kind: "answer", body })],
        { cwd: repo, env: { ...env, COLLAB: collab }, timeout: 12000 }),
      ask: () => child("env", [`COLLAB=${collab}`, "MCP_MODE=--managed --ask", "STAY=30", "sh", join(fixtures, "mcp.sh"), "cam", "ask",
        JSON.stringify({ questions: [{ header: "Attachment", question: "What is your screenshot?",
          options: [{ label: "None", description: "No screenshot" }, { label: "Later", description: "Send it later" }] }] })]),
      read: () => request(collab, ["read", "-n", "25"]),
    });
    return;
  }
  await send("Browser.grantPermissions", { origin: new URL(url).origin, permissions: ["clipboardReadWrite", "clipboardSanitizedWrite"] });
  await verifyProjectFolder();
  // Tasks sits beside the conversation only where the composer's 720px column still fits next to it.
  await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 700, deviceScaleFactor: 1, mobile: false });
  for (const type of ["rawKeyDown", "keyUp"]) {
    await send("Input.dispatchKeyEvent", { type, key: "t", code: "KeyT", windowsVirtualKeyCode: 84, modifiers: 2 });
  }
  const tasks = `${root}?.querySelector('[data-id="layer.board"]')`;
  await until("Tasks opens beside the browser composer", () => dom(`Boolean(${tasks}) && ${root}.querySelector('.cb-surface').dataset.sheet === 'beside'`));
  await click(`${root}?.querySelector('[data-id="dock.line.ed"]')`);
  await send("Input.insertText", { text: "@ann web smoke: permission" });
  await until("the browser can type with Tasks open", () => dom(`Boolean(${tasks}) && ${root}.querySelector('[data-id="dock.line.ed"]').textContent.includes('web smoke: permission')`));
  await key("Enter", 13);
  await until("the sent message leaves Tasks open", () => dom(`Boolean(${tasks}) && ${root}.querySelector('.cb-main-viewport').textContent.includes('web smoke: permission')`));
  // Narrow, Tasks covers the dock but leaves the member bar visible.
  await send("Emulation.setDeviceMetricsOverride", { width: 360, height: 640, deviceScaleFactor: 1, mobile: false });
  await until("Tasks covers the narrow browser's permission and composer", () => dom(`(() => {
    const card = ${tasks}?.querySelector('.cb-ov-card')?.getBoundingClientRect();
    const layer = ${root}.querySelector('.cb-layer').getBoundingClientRect();
    const bar = ${root}.querySelector('.cb-member-bar')?.getBoundingClientRect();
    return Boolean(card && bar && !${root}.querySelector('.cb-surface').dataset.sheet && ${root}.querySelector('.cb-tool-ask-btn')) &&
      Math.abs(card.top - bar.bottom) <= 1 && Math.abs(card.bottom - layer.bottom) <= 1;
  })()`));
  await shot("web-tasks-and-permission");
  await key("Escape", 27);
  await until("Escape closes Tasks first", () => dom(`!${tasks}`));
  await send("Emulation.setDeviceMetricsOverride", { width: 1120, height: 700, deviceScaleFactor: 1, mobile: false });
  await until("browser permission", () => dom(`${root}?.querySelector('.cb-tool-ask-btn')?.textContent.includes('Deny')`));
  await until("Tern permission", () => nodes(".sf-tool-ask-btn").some(node => node.text === "Deny"));
  ctl("shot", "tern-permission");
  await shot("web-permission");
  await click(`[...${root}.querySelectorAll('.cb-tool-ask-btn')].find(b => b.textContent.trim() === 'Deny')`);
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

  const help = `${root}?.querySelector('.cb-rail [data-id="dock.line.bar.extras.keys"]')`;
  await dom(`${help}.focus()`);
  await key("Enter", 13);
  await until("browser Help panel", () => dom(`Boolean(${root}?.querySelector('[data-role="collab.view.overlay.hotkeys"]'))`));
  await until("Tern mirrors the Help panel", () => nodes('[data-role="omp.overlay.hotkeys"]').length);
  await key("Escape", 27);
  await until("Help panel closed", () => dom(`!${root}?.querySelector('[data-role="collab.view.overlay.hotkeys"]')`));
  assert(await dom(`${root}.activeElement === ${help}`), "Escape returns to the Help rail item");
  await verifyThemeSwitch({ root, send, dom, click, key, until, shot });
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  const theme = `${root}.querySelector('.cb-theme-switch')`;
  const messages = `${root}?.querySelector('.cb-rail [data-id="dock.line.bar.extras.unread"]')`;
  const inbox = `${root}?.querySelector('.cb-overlay.side-right[data-id="layer.inbox"][data-beside]')`;
  await click(messages);
  await until("My messages opens beside the conversation", () => dom(`Boolean(${inbox})`));
  for (const scheme of ["light", "dark"]) {
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
    const fills = await dom(`[${root}.querySelector('.cb-rail'), ${inbox}.querySelector('.cb-ov-card')].map(node => getComputedStyle(node).backgroundColor)`);
    assert.equal(fills[0], fills[1], `Rail matches the docked panel in ${scheme} theme`);
    await shot(`web-rail-and-messages-${scheme}`);
  }
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "light" }] });
  await until("System follows the light system", () => dom(`${theme}.getAttribute('aria-label').includes('Change to Dark')`));
  for (const choice of ["Dark", "Light", "System"]) {
    await click(theme);
    await until(`My Messages stays open with theme ${choice}`, () => dom(`Boolean(${inbox}) && ${theme}.getAttribute('aria-label').startsWith('Theme: ${choice}.')`));
  }
  await key("Escape", 27);
  await until("Escape closes My Messages after a pointer click", () => dom(`!${inbox}`));
  assert(await dom(`${root}.activeElement?.matches('.cb-ime')`), "A pointer opener returns the keys to the composer");
  await dom(`${messages}.focus()`);
  await key("Enter", 13);
  await until("Enter opens My Messages", () => dom(`Boolean(${inbox})`));
  await key("Escape", 27);
  await until("Escape closes My Messages after a keyboard press", () => dom(`!${inbox}`));
  assert(await dom(`${root}.activeElement === ${messages}`), "A keyboard opener gets its focus back");
  await click(messages);
  await verifyRightPanelWidth(messages);
  await send("Emulation.setDeviceMetricsOverride", { width: 1120, height: 700, deviceScaleFactor: 1, mobile: false });
  await enter("/copy");
  const copyRow = `[...${root}.querySelectorAll('[role="option"]')].find(row => row.textContent.includes('Web smoke: permission denied.'))`;
  await until("copy picker selects the latest reply", () => dom(`(${copyRow})?.getAttribute('aria-selected') === 'true'`));
  await click(copyRow);
  await until("OSC 52 copies the reply into Chromium's clipboard", async () => (await dom("navigator.clipboard.readText()")).includes("Web smoke: permission denied."));
  await key("Escape", 27);
  // Chromium and WebView2 refuse a write while the page has no focus.
  await dom(`(window.refusedCopies = [], navigator.clipboard.writeText = async text => {
    refusedCopies.push(text);
    throw new DOMException('Document is not focused.', 'NotAllowedError');
  }, true)`);
  await enter("/copy");
  await until("copy picker opens again", () => dom(`(${copyRow})?.getAttribute('aria-selected') === 'true'`));
  await click(copyRow);
  await until("a refused copy shows a notice", () => dom("!document.querySelector('#notice').hidden && document.querySelector('#notice').textContent.startsWith('Could not copy to the clipboard.')"));
  const refused = await dom("refusedCopies");
  assert.equal(refused.length, 1, "One copy writes to the clipboard once");
  assert(refused[0].includes("Web smoke: permission denied."));
  await dom("delete navigator.clipboard.writeText && delete window.refusedCopies");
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
  const servedPage = async () => (await fetch(url, { signal: AbortSignal.timeout(4000) })).text();
  const verifiedPage = await servedPage();
  const badPage = "The installed page was changed after the build.";
  const badDigest = "The web package asset does not match its digest.";
  writeFileSync(installedPage, badPage);
  const beforeBadUpdate = disconnects;
  ternSend("/web");
  await until("Tern reports the damaged package", () => ternText().includes(badDigest));
  assert.equal(await servedPage(), verifiedPage, "A failed update keeps serving the last verified page");
  assert.equal(disconnects, beforeBadUpdate, "A failed update does not disconnect the tab");
  assert(await has("Web smoke: permission denied."));
  writeFileSync(installedPage, goodPage);
  ctl("key", "Escape");

  await click(`${root}?.querySelector('.cb-rail button[aria-label="Expand toolbar"]')`);
  const beforeReload = await dom("performance.timeOrigin");
  await send("Page.reload");
  await until("reloaded conversation", async () => (await dom("performance.timeOrigin")) > beforeReload && await has("Web smoke: permission denied."));
  await until("rail preference is kept on reload", () => dom(`${root}?.querySelector('.cb-rail[data-expanded]')?.offsetWidth === 232`));
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  await click(messages);
  await until("the restored panel width clamps beside the expanded rail", () => dom(`${inbox}?.querySelector('.cb-ov-card').offsetWidth === 468`));
  await click(`${root}?.querySelector('.cb-rail button[aria-label="Collapse toolbar"]')`);
  await until("the saved width survives reload and clamping", () => dom(`${inbox}?.querySelector('.cb-ov-card').offsetWidth === 652`));
  // Resizing can put a member capsule under the pointer. An open card takes Escape first.
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 899 });
  await until("the member card is not taking Escape", () => dom(`!${root}?.querySelector('.cb-member-detail')`));
  await key("Escape", 27);
  await until("My Messages closes from the browser after reload", () => dom(`!${inbox}`));
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }] });
  await until("the System theme is dark before restart", () => dom(`${theme}.getAttribute('aria-label').includes('Change to Light')`));
  await dom(`${theme}.click()`);
  await until("the manual theme is light", () => dom(`${root}.querySelector('.cb-surface').dataset.theme === 'light'`));
  await dom(`(() => {
    const reconnect = document.querySelector('#reconnect');
    const watch = new MutationObserver(() => {
      if (!reconnect.open) return;
      window.reconnectScheme = getComputedStyle(reconnect).colorScheme;
      watch.disconnect();
    });
    watch.observe(reconnect, { attributeFilter: ['open'] });
  })()`);
  const before = disconnects;
  ternSend("/restart");
  await until("restart closed the socket", () => disconnects > before);
  await until("the reconnect dialog opened", () => dom("window.reconnectScheme"));
  assert.equal(await dom("window.reconnectScheme"), "light", "Reconnect uses the chosen theme under a dark system");
  await until("conversation after restart", async () => await dom("!document.querySelector('#reconnect').open") && await has("Web smoke: permission denied."));
  assert.equal(await dom(`${root}.querySelector('.cb-surface').dataset.theme`), "light", "The replacement surface keeps the theme");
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
  await checkField();
  headless.proc.kill("SIGINT");
  await until("headless end page", () => dom(`document.querySelector('#status')?.textContent.includes('ended')`));
  assert(await dom("webCloseCodes.at(-1) === 4001"));
  await shot("web-ended");
  assert.deepEqual(await headless.exited, { code: 0, signal: null });

  const damaged = child(collab, ["web", "serve", repo]);
  const ready = await until("headless address before a failed restart", () => damaged.out.match(/Open (http:\/\/127\.0\.0\.1:\d+\/).*?Pairing code: (\d{3} ?\d{3})/s));
  await pair(ready[1], ready[2].replace(" ", ""));
  await until("headless conversation before a failed restart", () => has("Web smoke: worked without a tab."));
  // A done card's picture loads under the page's own CSP.
  execFileSync("sh", [join(fixtures, "mcp.sh"), "cam", "task", '{"title":"Delivery picture"}', "claim", '{"id":1}',
    "done", JSON.stringify({ id: 1, note: "The screen after the change", no_commit: true, shot: join(source, "assets", "screens", "terminal-light.png") })],
  { cwd: repo, env: { ...env, COLLAB: collab }, timeout: 70000, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  const picture = `${root}?.querySelector('[data-role="collab.shot"] img')`;
  await until("the delivery picture loads", () => dom(`(() => { const img = ${picture}; img?.scrollIntoView({ block: "center" });
    return Boolean(img?.complete && img.naturalWidth && img.src.startsWith("blob:")); })()`), 20000);
  await shot("web-delivery-picture");
  writeFileSync(installedPage, badPage);
  // The page tries again, and this group does not come back.
  expectedFault = `network error: WebSocket connection to '${ready[1].replace("http", "ws")}live' failed: Error in connection establishment: net::ERR_CONNECTION_REFUSED`;
  await enter("/restart");
  await until("failed restart reports the bad package", () => (damaged.err + damaged.out).includes(badDigest));
  await until("failed restart ends the process", () => damaged.proc.exitCode !== null);
  assert.deepEqual(await damaged.exited, { code: 1, signal: null });
  await until("failed restart releases the group", offline);
  await assert.rejects(fetch(ready[1], { signal: AbortSignal.timeout(2000) }), error => error.cause?.code === "ECONNREFUSED");
  console.log("Live web: Tern pairing, Help, permission, reload and restart; recording, terminal handoff, headless group, Ctrl+C and damaged package recovery verified.");
}

try {
  mkdirSync(repo, { recursive: true });
  mkdirSync(shots, { recursive: true });
  // Isolate the binary's source branch. The test never changes the real main.
  const sourceRepo = process.env.COLLAB_WEB_TEST_REPO ?? resolve(import.meta.dirname, "..");
  request("git", ["clone", "--quiet", "--shared", "--branch", "main", "--single-branch", sourceRepo, source]);
  if (compatibility) {
    const build = child("cargo", ["build", "--release", "--locked"]);
    assert.deepEqual(await build.exited, { code: 0, signal: null }, build.err);
  } else {
    mkdirSync(join(source, "target", profile), { recursive: true });
    copyFileSync(resolve(exe), collab);
  }
  const baseline = sourceGit("rev-parse", "main");
  const live = join(source, "web", "live.html");
  if (!automatic) {
    writeFileSync(live, readFileSync(live, "utf8").replace("<title>", '<meta name="fixture-update" content="merged-page"><title>'));
    request("git", ["init", "-q"]);
    writeFileSync(join(repo, "example.rs"), "fn main() {}\n");
    request("git", ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--no-gpg-sign", "--allow-empty", "-qm", "Fixture"]);
  }
  // A headless Tern pane has an empty home. Without an identity in the repository, Collab asks for one there first.
  request("git", ["config", "user.name", "Fixture"]);
  request("git", ["config", "user.email", "fixture@example.invalid"]);
  const browserEnv = { ...process.env, COLLAB_WEB_TEST_OWNER: dir };
  chrome = launchChromium({ profileRoot: dir, profilePrefix: "browser-", env: browserEnv, timeout: 5000, onEvent(reply) {
    if (reply.method === "Network.webSocketClosed") disconnects++;
    const fault = pageFault(reply);
    // The compatibility tag for installed iOS web apps is not a page failure.
    if (fault && fault !== expectedFault && fault !== 'other warning: <meta name="apple-mobile-web-app-capable" content="yes"> is deprecated. Please include <meta name="mobile-web-app-capable" content="yes">') faults.push(fault);
    if (reply.method === "Network.webSocketFrameReceived" && reply.params.response.opcode === 2 && pairingCode) {
      const bytes = Buffer.from(reply.params.response.payloadData, "base64");
      inviteInBrowser ||= bytes.includes('"role":"collab.web.code"') || bytes.includes(pairingCode);
    }
  } });
  send = await chrome.page();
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
  if (notify) await send("Page.addScriptToEvaluateOnNewDocument", { source: fakeNotifications });
  await send("Emulation.setDeviceMetricsOverride", { width: 1120, height: 700, deviceScaleFactor: 1, mobile: false });

  if (shellDraft) {
    const headless = child(collab, ["web", "serve", repo]);
    const ready = await until("headless address and code", () => headless.out.match(/Open (http:\/\/127\.0\.0\.1:\d+\/).*?Pairing code: (\d{3} ?\d{3})/s), 60000);
    await pair(ready[1], ready[2].replace(" ", ""));
    await verifyShellDraft();
  } else if (automatic) await automaticUpdates();
  else await manualUpdates(baseline, live);
  assert.deepEqual(faults, [], "the live page logged a refused load, an accessibility warning or an error");
} catch (error) {
  const hideCode = text => text.replace(/\b\d{3} \d{3}\b/g, "[pairing code hidden]");
  for (const { proc, out, err } of children) console.error(`${proc.spawnfile}:\n${hideCode(out.slice(-4000))}\n${hideCode(err.slice(-4000))}`);
  throw error;
} finally {
  await close();
  offInterrupt();
}

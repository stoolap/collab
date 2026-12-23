// Types into the Web composer over a slow connection and compares each drawn value and each sent text with the script.
// env -u COLLAB_MEMBER CHROMIUM=/path/to/chrome node tests/web-delay.mjs /path/to/collab [output.json] [case,case] [chromium,webkit]
// Each case has its own disposable group, home and scripted member. No account and no other group is used.
// Install `web/node_modules` first (npm ci in web/): the driver is its playwright-core.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { connect, createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const { chromium, webkit } = createRequire(resolve(import.meta.dirname, "../web/package.json"))("playwright-core");
const [exeArg, output, only, engineArg] = process.argv.slice(2);
assert(exeArg, "Pass the Collab executable.");
const root = realpathSync(mkdtempSync(join(tmpdir(), "collab-delay-")));
// The binary builds its page from the source repository around it: this branch's last commit.
const source = join(root, "source"), exe = join(source, "target", "debug", "collab");
const fixtures = join(import.meta.dirname, "shots");

// One way, in ms. `hold` stops both directions for 2 s in the middle of the first message, and again over its Enter.
const cases = {
  none: { ms: 0 }, d150: { ms: 150 }, d400: { ms: 400 }, d1000: { ms: 1000 }, hold: { ms: 40, hold: true },
  beside: { ms: 400, beside: true }, kept: { ms: 400, kept: true }, two: { ms: 400, two: true },
  // The program changes the text itself: a listed name, an emoji, a reference, a shell command.
  changed: { ms: 400, changed: true },
  // Undo and redo over letters that are still on their way, with Ctrl and, on a page that believes it is on a Mac, with ⌘.
  undo: { ms: 400, undo: "Control" }, undomac: { ms: 150, undo: "Meta" },
  // A slow page: the CPU throttle in Chromium, a main thread that blocks in bursts of 100 to 300 ms in WebKit.
  cpu4: { ms: 0, cpu: 4 }, cpu6: { ms: 0, cpu: 6 }, slow400: { ms: 400, cpu: 4 },
  // A late program: only its answers wait.
  late300: { ms: 0, back: 300 }, late1000: { ms: 0, back: 1000 },
};

/** Passes bytes to the group and back after `link.ms`, in order, with 25 % jitter. */
async function slowLink(port) {
  const link = { ms: 0, heldUntil: 0 };
  const pipe = (from, to, ms) => {
    // One timer for the first of the queue: timers of equal ends can run out of order.
    const queue = [];
    let waiting = false;
    const flush = () => {
      waiting = false;
      while (queue.length && Math.max(queue[0].at, link.heldUntil) <= performance.now()) {
        const { bytes } = queue.shift();
        if (to.destroyed) continue;
        if (bytes) to.write(bytes);
        else to.end(); // Not destroy: the last bytes of an asset can still be on their way.
      }
      if (!queue.length) return;
      waiting = true;
      setTimeout(flush, Math.max(1, Math.max(queue[0].at, link.heldUntil) - performance.now()));
    };
    const pass = bytes => {
      queue.push({ bytes, at: performance.now() + ms() * (0.75 + Math.random() * 0.5) });
      if (!waiting) flush();
    };
    from.on("data", pass);
    from.on("close", () => pass());
    from.on("error", () => to.destroy());
  };
  const server = createServer({ noDelay: true }, page => {
    const group = connect({ port, host: "127.0.0.1", noDelay: true });
    pipe(page, group, () => link.ms);
    pipe(group, page, () => link.back ?? link.ms);
  });
  await new Promise(done => server.listen(0, "127.0.0.1", done));
  link.port = server.address().port;
  link.close = () => server.close();
  return link;
}

async function until(label, test, timeout = 20000) {
  const end = Date.now() + timeout;
  do {
    const value = await test();
    if (value) return value;
    await delay(50);
  } while (Date.now() < end);
  throw new Error(`Timed out: ${label}`);
}

/** The script's steps, and the text and caret after each. */
function script(prefix, changed, undo) {
  const steps = [], sent = [];
  let text = prefix, at = text.length;
  // With a kept draft no send leaves: each Enter keeps the text. Until the group says so, the page can show only what came after it.
  let since = 0;
  const states = [text];
  const add = step => { steps.push(step); states.push(text); if (since) states.push(text.slice(since)); };
  const type = value => { for (const char of value) { text = text.slice(0, at) + char + text.slice(at++); add({ type: char }); } };
  const back = n => { while (n--) { text = text.slice(0, at - 1) + text.slice(at--); add({ press: "Backspace" }); } };
  const left = n => { while (n--) { at--; add({ press: "ArrowLeft" }); } };
  const paste = value => { text = text.slice(0, at) + value + text.slice(at); at += value.length; add({ paste: value }); };
  const end = () => { at = text.length; add({ press: "End" }); };
  const enter = () => {
    const step = { press: "Enter", sent: text };
    if (prefix) since = text.length;
    else { sent.push(text); text = ""; at = 0; }
    add(step);
  };
  // A key after which the program holds `next`, with the caret at its end.
  const program = (step, next) => { text = next; at = text.length; add(step); };
  if (changed) {
    type("@an");
    program({ press: "Enter" }, "@ann ");
    type("tamam :)");
    program({ type: " " }, "@ann tamam 😊 ");
    type("bak task://12");
    program({ press: "Backspace" }, "@ann tamam 😊 bak ");
    type("sonra");
    enter();
    program({ type: "$" }, "$ ");
    type("true");
    program({ press: "Enter" }, "");
    type("bitti");
    enter();
    return { steps, states, sent, left: text };
  }
  if (undo) {
    const back = { press: `${undo}+z` }, again = { press: `${undo}+Shift+z` };
    type("bir iki");
    program({ ...back }, "bir ");
    program({ ...again }, "bir iki");
    type(" üç");
    program({ ...back }, "bir iki ");
    type("dört");
    enter();
    // A sent message leaves no history.
    program({ ...back }, "");
    program({ ...again }, "");
    type("son");
    paste(" söz");
    program({ ...back }, "son");
    program({ ...back }, "");
    program({ ...again }, "son");
    enter();
    return { steps, states, sent, left: text };
  }
  type("şimdi yazıyn");
  back(2);
  type("yorum çok ");
  left(4);
  type("ığ");
  end();
  paste("yapışan metin ");
  type("bitti");
  enter();
  type("ikinci satır hemn");
  back(1);
  type("en geldi");
  enter();
  type("@ann üçüncü söz");
  enter();
  type("son");
  enter();
  return { steps, states, sent, left: text };
}

// Records each value the composer draws, in the page, at each animation frame.
const recorder = () => {
  const root = document.querySelector(".tsp-surface").shadowRoot;
  const seen = window.drawnValues = [];
  const read = () => {
    const field = root.querySelector('[data-id="dock.line.ed"] .cb-ed-text');
    if (field) {
      const copy = field.cloneNode(true);
      copy.querySelectorAll(".cb-ed-ph, .cb-ed-ghost").forEach(hint => hint.remove());
      const text = copy.textContent.replaceAll("\u200b", "");
      if (seen.at(-1)?.text !== text) seen.push({ text, t: Date.now() });
    }
    requestAnimationFrame(read);
  };
  read();
};

async function run(engine, name) {
  const { ms, back, cpu, hold, beside, kept, two, changed, undo } = cases[name];
  const dir = join(root, `${engine.name()}-${name}`), repo = join(dir, "repo");
  mkdirSync(join(dir, "plays"), { recursive: true });
  mkdirSync(repo);
  mkdirSync(join(dir, "home"));
  const env = { PATH: `${join(fixtures, "bin")}:${process.env.PATH}`, HOME: join(dir, "home"), USER: "robin", SHELL: "/bin/sh", LANG: "C.UTF-8",
    COLLAB_HOME: join(dir, "collab"), COLLAB_NO_UPDATE: "1", SHOTS: fixtures, SHOTS_PLAYS: join(dir, "plays"), TMPDIR: tmpdir(),
    GIT_CONFIG_NOSYSTEM: "1", COLLAB_OPENAI_URL: "http://127.0.0.1:1", ANTHROPIC_BASE_URL: "http://127.0.0.1:1" };
  const git = (...args) => execFileSync("git", args, { cwd: repo, env, stdio: "ignore" });
  git("init", "-q", "-b", "main");
  git("config", "user.name", "Fixture");
  git("config", "user.email", "fixture@example.invalid");
  git("commit", "--allow-empty", "-qm", "Fixture");
  // A member list skips the first setup page. The group's folder is named by the FNV-1a hash of its path.
  let hash = 0xcbf29ce484222325n;
  for (const byte of Buffer.from(repo)) hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  const data = join(dir, "collab", "repo", (hash >> 32n).toString(16).padStart(8, "0"));
  mkdirSync(data, { recursive: true, mode: 0o700 });
  writeFileSync(join(data, "members"), "ann");
  const group = spawn(exe, ["web", "serve", repo], { cwd: repo, env, stdio: ["pipe", "pipe", "pipe"] });
  const gone = new Promise(done => group.once("close", done));
  let out = "", link, browser;
  for (const stream of [group.stdout, group.stderr]) stream.on("data", bytes => { out += bytes; });
  try {
    const ready = await until("address and code", () => {
      if (group.exitCode !== null) throw new Error(`The group ended: ${out.slice(-2000)}`);
      return out.match(/Open http:\/\/127\.0\.0\.1:(\d+)\/.*?Pairing code: (\d{3} ?\d{3})/s);
    }, 90000);
    link = await slowLink(+ready[1]);
    browser = await engine.launch(engine === chromium
      ? { executablePath: process.env.CHROMIUM, args: process.env.CHROMIUM_NO_SANDBOX ? ["--no-sandbox"] : [] } : {});
    const context = await browser.newContext({ viewport: { width: beside ? 1440 : 1120, height: 800 } });
    const page = await context.newPage();
    if (undo === "Meta") await page.addInitScript(() => {
      Object.defineProperty(navigator, "platform", { get: () => "MacIntel" });
      Object.defineProperty(navigator, "userAgentData", { get: () => undefined });
    });
    await page.goto(`http://127.0.0.1:${link.port}/`);
    await page.waitForFunction(() => document.querySelector("#pair")?.hidden === false);
    await page.keyboard.type(ready[2].replace(" ", ""));
    const field = page.locator('[data-id="dock.line.ed"]');
    await field.click({ timeout: 20000 });
    let other;
    if (two) {
      other = await context.newPage();
      await other.goto(`http://127.0.0.1:${link.port}/`);
      await delay(1500);
      await page.bringToFront();
    }
    if (beside) {
      await page.keyboard.press("Control+t");
      await page.waitForFunction(() => document.querySelector(".tsp-surface").shadowRoot.querySelector('[data-id="layer.board"]')?.hasAttribute("data-beside"));
      await field.click();
    }
    let prefix = "";
    if (kept) {
      // A command that Collab refuses stays in the composer.
      await page.keyboard.type("/review ");
      await page.keyboard.press("Enter");
      await delay(700);
      prefix = "/review ";
    }
    const plan = script(prefix, changed, undo);
    await page.evaluate(recorder);
    link.ms = ms;
    link.back = back;
    if (cpu && engine === chromium) await (await context.newCDPSession(page)).send("Emulation.setCPUThrottlingRate", { rate: cpu });
    else if (cpu) await page.evaluate(() => {
      const block = () => {
        const end = performance.now() + 100 + Math.random() * 200;
        while (performance.now() < end) { /* The main thread is busy. */ }
        setTimeout(block, 60);
      };
      block();
    });
    const enters = [], begun = performance.now();
    let due = begun;
    for (const step of plan.steps) {
      const index = plan.steps.indexOf(step);
      due += 80 + Math.random() * 45; // 8 to 12.5 keys a second
      await delay(Math.max(0, due - performance.now()));
      if (hold && (index === 8 || step.press === "Enter" && !enters.length)) link.heldUntil = performance.now() + 2000;
      if (step.type) await page.keyboard.type(step.type);
      else if (step.paste) await page.evaluate(text => {
        const clipboardData = new DataTransfer();
        clipboardData.setData("text/plain", text);
        document.querySelector(".tsp-surface").shadowRoot.activeElement
          .dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
      }, step.paste);
      else {
        if (step.sent !== undefined) enters.push({ t: Date.now(), sent: step.sent });
        await page.keyboard.press(step.press);
      }
    }
    await delay(ms * 3 + 6500);
    const drawn = await page.evaluate(() => window.drawnValues), stopped = Date.now();
    const said = execFileSync(exe, ["read"], { cwd: repo, env, encoding: "utf8" });
    const got = [...said.matchAll(/^#\d+ robin \[say\] (.*)$/gm)].map(match => match[1]);
    const valid = new Set(plan.states);
    // A wrong value after an Enter that holds text typed before it is a rest of that send; any other one is mixed.
    const wrong = drawn.map((value, i) => ({ ...value, shown: (drawn[i + 1]?.t ?? stopped) - value.t })).filter(value => !valid.has(value.text));
    const isRest = value => enters.some(({ t, sent }) => value.t >= t && value.text && [...Array(Math.max(0, sent.length - 3)).keys()].some(i => value.text.includes(sent.slice(i, i + 4))));
    const rest = wrong.filter(isRest), mixed = wrong.filter(value => !isRest(value));
    const trimmed = plan.sent.map(text => text.trim());
    // How long each sent text stays in the box after its Enter: until then the Enter looks lost.
    const clearMs = kept ? [] : enters.map(({ t, sent }) => (drawn.find(value => value.t >= t && !value.text.includes(sent.slice(0, 4)))?.t ?? stopped) - t);
    const result = {
      clearMs,
      engine: engine.name(), case: name, mixed: mixed.length, rest: rest.length,
      unsent: Math.max(0, plan.sent.length - got.length), extra: Math.max(0, got.length - plan.sent.length),
      // By place: a text sent twice for another one, or two in the wrong order, is different too.
      different: got.filter((text, i) => text !== trimmed[i]).length,
      wrongMs: wrong.reduce((sum, value) => sum + value.shown, 0), last: drawn.at(-1)?.text === plan.left ? "" : drawn.at(-1)?.text, typedMs: Math.round(performance.now() - begun),
      got, wanted: trimmed, wrong, drawn, enters, page: await page.locator("#status").textContent().catch(() => ""), said,
    };
    return result;
  } catch (error) {
    throw new Error(`${engine.name()} ${name}: ${error.message}\n${out.replace(/\d{3} ?\d{3}/g, "[code]").slice(-1500)}`);
  } finally {
    await browser?.close();
    link?.close();
    group.kill("SIGINT");
    const timer = setTimeout(() => group.kill("SIGKILL"), 4000);
    await gone;
    clearTimeout(timer);
  }
}

const names = only ? only.split(",") : Object.keys(cases);
const engines = (engineArg ?? "chromium,webkit").split(",").map(name => ({ chromium, webkit })[name]);
let failed = false;
try {
  execFileSync("git", ["clone", "-q", "--shared", "--no-checkout", resolve(import.meta.dirname, ".."), source]);
  execFileSync("git", ["-C", source, "checkout", "-q", "-B", "main", process.env.COLLAB_WEB_TEST_COMMIT ?? "HEAD"]);
  mkdirSync(join(source, "target", "debug"), { recursive: true });
  copyFileSync(resolve(exeArg), exe);
  const results = await Promise.allSettled(engines.flatMap(engine => names.map(name => run(engine, name))));
  for (const { value, reason } of results) {
    if (reason) { failed = true; console.error(reason.message); continue; }
    const { engine, case: name, mixed, rest, unsent, extra, different, wrongMs, clearMs, last } = value;
    failed ||= !!(mixed || rest || unsent || extra || different || last);
    console.log(JSON.stringify({ engine, case: name, mixed, rest, unsent, extra, different, wrongMs, clearMs, last }));
  }
  if (output) writeFileSync(output, JSON.stringify(results.map(result => result.value ?? { error: result.reason.message }), null, 1));
} finally {
  rmSync(root, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);

// Check the homepage's step list, its play control and the sample session on the built site.
import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join } from "node:path";
import { gzipSync, brotliCompressSync } from "node:zlib";
import { chromium, webkit } from "playwright-core";

const { backTime, planStep, revisedTime, sendTime, stepTimes, typeTime } = JSON.parse(await readFile(new URL("../src/pages/site-steps.json", import.meta.url), "utf8"));
const [dir, shots] = process.argv.slice(2);
assert(dir, "Pass the built site directory.");
const types = { ".html": "text/html", ".js": "text/javascript", ".jsonl": "application/x-ndjson", ".css": "text/css", ".svg": "image/svg+xml", ".json": "application/json", ".png": "image/png" };
const files = new Map();
for (const file of await readdir(dir, { recursive: true })) {
  const type = types[extname(file)];
  if (type) files.set(`/${file}`, { type, data: await readFile(join(dir, file)) });
}
const session = "/assets/session";
const sample = "Keep the report header visible when the preview is empty.";
const names = ["Ask", "Plan", "You approve", "Members work", "Review", "Merged"];
const revisedNote = "The revised plan waits for approval.";

// The product animates at time zero. After that, no part stands still for more than two seconds.
const recording = name => files.get(`${session}/${name}.jsonl`).data.toString().trimEnd().split("\n").map(line => JSON.parse(line));
const times = name => recording(name).filter(({ verb }) => verb === "f").map(({ t }) => t);
const opening = times("opening");
const branches = { approve: times("approve"), "send-back": times("send-back") };
const blobs = name => recording(name).filter(({ verb }) => verb === "b");
assert.deepEqual(blobs("opening").map(({ t, params }) => [t, params.mime]), [[0, "image/svg+xml"]]);
for (const name of Object.keys(branches)) assert.equal(blobs(name).length, 0);
const [, , planTime, workTime] = stepTimes;
assert.equal(opening.find(t => t > 0), typeTime);
for (const time of [0, sendTime, ...stepTimes.slice(0, planStep + 1)]) assert(opening.includes(time), `${time} must be a recorded frame.`);
for (const [name, frames] of Object.entries(branches)) {
  for (const time of stepTimes.slice(planStep + 1)) assert(frames.includes(time), `${name}: ${time} must be a recorded frame.`);
  assert.equal(frames.at(-1), stepTimes.at(-1));
}
const revision = branches["send-back"].filter(t => t < workTime);
assert.deepEqual([opening.at(-1), branches.approve[0], revision[0], revision.at(-1)], [planTime, workTime, backTime, revisedTime]);
const played = [opening.filter(t => t >= typeTime), revision, ...Object.values(branches).map(frames => frames.filter(t => t >= workTime))];
const longest = Math.max(...played.flatMap(frames => frames.slice(1).map((t, i) => t - frames[i])));
assert(longest <= 2000, `The window stands still for ${longest} ms.`);
assert(planTime <= 15000 && stepTimes.at(-1) - workTime <= 30000);
console.log(`Ask to the plan: ${planTime} ms. Approve to Merged: ${stepTimes.at(-1) - workTime} ms. Longest time between two frames: ${longest} ms.`);

/** The last frame of the part that starts at `from`. */
function partEnd(from, frames) {
  const next = Math.min(...[...stepTimes, backTime, revisedTime].filter(time => time > from));
  return frames.filter(t => t < next).at(-1);
}

const requests = [];
const server = createServer((req, res) => {
  const path = req.url === "/" ? "/index.html" : req.url;
  requests.push(path);
  const file = files.get(path);
  if (req.method !== "GET" || !file) return res.writeHead(404).end();
  res.writeHead(200, { "Content-Type": file.type }).end(file.data);
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const origin = `http://127.0.0.1:${server.address().port}`;
const engine = process.env.COLLAB_SITE_REPLAY_WEBKIT === "1" ? "webkit" : "chromium";
let browser;

/** Open the homepage. With `held`, only the check moves the page's clock. */
async function open({ held = false, ...options }) {
  const page = await browser.newPage(options);
  const problems = [];
  page.on("pageerror", error => problems.push(error.message));
  await page.route("**/*", route => {
    const request = route.request();
    const url = new URL(request.url());
    if (url.origin === origin && request.method() === "GET" && !url.search) return route.continue();
    problems.push(request.url());
    return route.abort();
  });
  if (held) await page.clock.install();
  await page.goto(`${origin}/`);
  const frame = page.frameLocator(".session iframe");
  const steps = page.locator(".steps");
  const play = page.locator("[data-play]");
  await play.waitFor();
  if (held) await page.clock.pauseAt(await page.evaluate(() => Date.now() + 100));
  return {
    page, frame, play, problems,
    row: i => steps.getByRole("button").nth(i),
    note: page.locator(".playback [role=status]"),
    approve: frame.locator('button[data-id$=".plan.actions.approve"]'),
    back: frame.getByRole("button", { name: "Send back", exact: true }),
    async at(name, control) {
      const current = steps.locator("[aria-current=step]");
      assert.deepEqual([await current.count(), await current.locator(".step").textContent(), await play.textContent()], [1, name, control]);
      assert(await current.locator("p").isVisible());
      assert.equal(await steps.locator("p").filter({ visible: true }).count(), 1, "Only the current step shows its sentence.");
    },
    shows: (selector, text) => page.waitForFunction(([selector, text]) => document.querySelector(selector).textContent === text, [selector, text]),
    draft: () => frame.locator(".cb-dock .cb-editor").evaluate(node =>
      [...node.querySelectorAll("[data-o]:not([data-pt])")].map(part => part.textContent).join("")),
    // Not `innerText`: WebKit leaves the rows out that the scroller does not show.
    async scene() {
      const read = () => frame.locator(".cb-surface").evaluate(node => {
        const copy = node.cloneNode(true);
        // The demo does not show the notices, and a closed tip keeps its last text.
        for (const part of copy.querySelectorAll(".cb-toast-layer, .cb-tip")) part.remove();
        return copy.textContent;
      });
      // The held clock does not hold the CSS transitions. A row that closes leaves when its transition ends.
      for (let before = await read(); ;) {
        await page.waitForTimeout(250);
        const after = await read();
        if (after === before) return after;
        before = after;
      }
    },
    async close() {
      assert.deepEqual(problems, []);
      await page.close();
    },
    shot: name => shots && page.screenshot({ path: join(shots, `${engine}-${name}.png`) }),
  };
}

/** A check cannot hide a tab, so it gives the frame's document that state. */
const hide = (frame, hidden) => frame.locator("body").evaluate((_, hidden) => {
  Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
  document.dispatchEvent(new Event("visibilitychange"));
}, hidden);

const welcome = frame => frame.locator('[data-role="collab.welcome"]');

async function openingLogo(frame) {
  const mark = welcome(frame).locator('[data-role="collab.logo"]');
  await mark.locator("svg circle").first().waitFor();
  const motion = await mark.evaluate(node => {
    const welcome = node.parentElement;
    const role = part => part.dataset.role;
    const children = [...welcome.children].map(part => [part.tagName, role(part)]);
    const circle = node.querySelector("circle");
    const brand = document.createElement("span");
    brand.style.color = "var(--theme-brand)";
    node.append(brand);
    const brandColor = getComputedStyle(brand).color;
    brand.remove();
    const animations = welcome.getAnimations({ subtree: true });
    const name = animation => animation.animationName.split("collab-").at(-1);
    const end = list => Math.max(...list.map(animation => animation.effect.getComputedTiming().endTime));
    return {
      children,
      bloom: name(circle.getAnimations()[0]),
      fill: getComputedStyle(circle).fill,
      brandColor,
      logoEnd: end(animations.filter(animation => ["bloom", "gather"].includes(name(animation)))),
      welcomeEnd: end(animations.filter(animation => ["in", "rise"].includes(name(animation)))),
    };
  });
  // These are the Web renderer's welcome children in a newly paired product tab.
  assert.deepEqual(motion.children, ["logo", "word", "version", "members", "tip"].map(part => ["DIV", `collab.${part}`]));
  assert.equal(motion.bloom, "bloom");
  assert.equal(motion.fill, motion.brandColor, "The welcome logo uses the product's brand color in each theme.");
  assert(motion.logoEnd > 0 && motion.welcomeEnd > 0 && typeTime > Math.max(motion.logoEnd, motion.welcomeEnd));
  return motion;
}

async function openingLayout() {
  for (const [width, height, colorScheme] of [[1440, 900, "dark"], [1280, 800, "light"], [390, 844, "dark"]]) {
    const { page, frame, play, row, shows, close, shot } = await open({ held: true, viewport: { width, height }, colorScheme });
    if (width === 390) await frame.owner().evaluate(node => node.scrollIntoView({ block: "start" }));
    await shows("[data-play]", "Pause");
    await openingLogo(frame);
    const seekAnimation = time => welcome(frame).evaluate((node, time) => {
      for (const animation of node.getAnimations({ subtree: true })) {
        animation.pause();
        animation.currentTime = time;
      }
    }, time);
    for (const [scene, time] of [["bloom", 750], ["rest", 2150]]) {
      await seekAnimation(time);
      assert(await welcome(frame).evaluate(node => {
        const box = part => part.getBoundingClientRect();
        const root = node.getRootNode();
        const dock = root.querySelector(".cb-dock");
        const viewport = root.querySelector(".cb-main-viewport");
        const { innerWidth, innerHeight } = node.ownerDocument.defaultView;
        const parts = [...node.children, dock].map(box);
        return viewport.scrollHeight <= viewport.clientHeight + 1 && viewport.scrollWidth <= viewport.clientWidth + 1
          && parts.every(({ left, right, top, bottom }, i) => left >= 0 && right <= innerWidth && top >= 0
            && bottom <= innerHeight && (i === 0 || top >= parts[i - 1].bottom));
      }), `The ${scene} and composer fit at ${width}×${height}.`);
      await shot(`opening-${width}-${height}-${colorScheme}-${scene}`);
    }
    if (shots && engine === "chromium" && width === 1440) {
      await row(planStep).press("Enter");
      await page.clock.runFor(100);
      await play.press("Enter");
      await openingLogo(frame);
      for (let time = 0; time <= 2500; time += 250) {
        if (time > 0) await page.clock.runFor(250);
        await seekAnimation(time);
        await shot(`opening-strip-${String(time).padStart(4, "0")}`);
      }
    }
    await close();
  }
}

/** The steps and the plan buttons, with a recording that does not load. Reduced motion shows each state at once. */
async function stepsAndBranches(options) {
  const name = `${options.viewport.width}-${options.colorScheme}`;
  const { page, frame, play, row, note, approve, back, at, shows, scene, close, shot } = await open({ ...options, reducedMotion: "reduce" });
  await at("You approve", "Replay");
  assert(await frame.locator(".cb-dock").isVisible());
  assert((await scene()).includes(sample));
  await shot(`reduced-open-${name}`);

  await page.route("**/send-back.jsonl", route => route.fulfill({ status: 404 }), { times: 1 });
  await back.click();
  await page.getByText("Collab could not load the next part. Try again.").waitFor();
  assert((await note.boundingBox()).height >= 20, "A failure is visible.");
  await at("You approve", "Replay");
  await shot(`send-back-failed-${name}`);

  const revisedPlan = frame.getByText("Compare both reports first", { exact: false });
  await back.click();
  await shows(".playback [role=status]", revisedNote);
  await revisedPlan.first().waitFor();
  await at("You approve", "Replay");
  assert(await back.isDisabled());
  const box = await back.boundingBox();
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  assert(await back.isDisabled(), "The revised plan has no further Send back action.");
  await shot(`revised-${name}`);

  // The step before the plan shows the original one again, so its approval follows the first recording.
  const approved = number => frame.getByText(`Approved plan #${number}.`, { exact: true });
  await row(planStep - 1).press("Enter");
  await at("Plan", "Play");
  assert.equal(await note.textContent(), "Plan · 2 of 6");
  await play.click();
  await shows("[data-play]", "Replay");
  assert.equal(await revisedPlan.count(), 0);
  assert(!await back.isDisabled());
  await approve.click();
  await approved(2).first().waitFor();
  await play.click();
  await at("Members work", "Play");
  assert.equal(await approved(5).count(), 0);

  await row(planStep).press("Enter");
  await back.click();
  await shows(".playback [role=status]", revisedNote);
  await approve.click();
  await approved(5).first().waitFor();
  await play.click();
  assert.equal(await approved(2).count(), 0);
  await at("Members work", "Play");
  assert(await frame.locator(".cb-work-line").filter({ visible: true }).count(), "The work steps have visible labels.");
  await row(5).click();
  await at("Merged", "Replay");
  assert.equal(await frame.locator(".cb-work-head strong").last().textContent(), "Worked", "No member works in the last scene.");
  await row(0).click();
  await at("Ask", "Play");
  await row(planStep).press("Enter");
  await approve.waitFor();
  assert.equal(await revisedPlan.count(), 0, "Ask starts the first recording again.");
  assert(await page.evaluate(() => document.documentElement.scrollWidth === innerWidth));
  await close();
}

/** Only the page's controls and the two plan buttons take the keys and the pointer. */
async function focusOrder() {
  const { page, frame, back, approve, at, close } = await open({ viewport: { width: 1440, height: 900 }, reducedMotion: "reduce" });
  await approve.waitFor();
  const inPage = page.locator(".site-header :is(a, button), .steps button, [data-play], .hero .actions a").filter({ visible: true });
  await page.evaluate(() => document.activeElement.blur());
  const stops = [...await inPage.all(), back, approve];
  assert.equal(stops.length, 6 + 6 + 1 + 3 + 2);
  // WebKit's Tab key goes to links only with Alt, as in Safari's default setting.
  const tab = engine === "webkit" ? "Alt+Tab" : "Tab";
  for (const stop of stops) {
    await page.keyboard.press(tab);
    const focus = await stop.evaluate(node => {
      const active = document.activeElement;
      const actual = active?.shadowRoot?.activeElement ?? active;
      return actual === node ? null : { expected: node.textContent, actual: actual?.outerHTML.slice(0, 200) };
    });
    assert.equal(focus, null, `Unexpected Tab stop: ${JSON.stringify(focus)}`);
  }
  await page.keyboard.press(tab);
  assert(await page.evaluate(() => document.activeElement.closest("#downloads") !== null), "Tab leaves the window for the next section.");
  await page.evaluate(() => scrollTo(0, 0));
  const other = frame.locator(".cb-dock button").first();
  const box = await other.boundingBox();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  assert(await other.evaluate(node => !node.matches(":hover") && node.closest("[inert]") !== null));
  await page.mouse.down();
  await page.mouse.up();
  await at("You approve", "Replay");
  await close();
}

/** The first part starts by itself one time. `Pause`, a step and a hidden page stop it. */
async function startsByItself() {
  const { page, frame, play, row, at, shows, draft, close } = await open({ held: true, viewport: { width: 1440, height: 900 } });
  await shows("[data-play]", "Pause");
  const { logoEnd, welcomeEnd } = await openingLogo(frame);
  console.log(`${engine}: product logo settles at ${logoEnd} ms, welcome text at ${welcomeEnd} ms, first letter at ${typeTime} ms.`);
  await page.clock.runFor(1500);
  assert.equal(await draft(), "");
  await page.clock.runFor(typeTime - 600);
  await at("Ask", "Pause");
  const typed = await draft();
  assert(typed && typed !== sample && sample.startsWith(typed), `The composer shows a part of the request, not "${typed}".`);
  assert(await frame.locator(".cb-dock .cb-editor.focused .cb-caret").count(), "The composer shows its caret.");

  await hide(frame, true);
  await page.clock.runFor(5000);
  assert.equal(await draft(), typed, "A hidden page waits.");
  await hide(frame, false);
  await page.clock.runFor(300);
  const later = await draft();
  assert(later.length > typed.length && later.length < typed.length + 10, "It goes on from the same letter.");

  await play.press("Enter");
  await at("Ask", "Play");
  await page.evaluate(() => scrollTo(0, 2000));
  await page.clock.runFor(3000);
  await page.evaluate(() => scrollTo(0, 0));
  await hide(frame, true);
  await hide(frame, false);
  await page.clock.runFor(3000);
  assert.equal(await draft(), later, "It does not start by itself again.");
  await at("Ask", "Play");
  await play.press("Enter");
  await page.clock.runFor(500);
  assert((await draft()).length > later.length);
  await row(1).press("Enter");
  await page.clock.runFor(3000);
  await at("Plan", "Play");
  assert(await row(1).evaluate(node => node === document.activeElement), "The new scene leaves the focus on the step.");
  await close();
}

/** A phone's first view does not show the composer. The first part waits until it does, in a page that shows. */
async function waitsForTheVisitor() {
  const { page, frame, at, shows, draft, close, shot } = await open({ held: true, viewport: { width: 390, height: 844 }, colorScheme: "dark" });
  await page.clock.runFor(3000);
  await at("Ask", "Play");
  assert.equal(await draft(), "");
  const offscreenWelcome = await welcome(frame).elementHandle();
  await shot("phone-open");
  await hide(frame, true);
  await page.locator(".session").evaluate(node =>
    scrollBy(0, node.getBoundingClientRect().top - document.querySelector(".site-header").offsetHeight));
  await page.waitForTimeout(200);
  await page.clock.runFor(3000);
  await at("Ask", "Play");
  await hide(frame, false);
  await shows("[data-play]", "Pause");
  await openingLogo(frame);
  assert(!await offscreenWelcome.evaluate(node => node.isConnected), "The visible playback starts a new bloom.");
  await page.clock.runFor(typeTime + 900);
  assert(await draft());
  await close();
}

/** The send button's look in the demo is the look that a real press gives it. */
async function realPress() {
  const { page, frame, play, row, close } = await open({ held: true, viewport: { width: 1440, height: 900 } });
  await row(planStep).press("Enter");
  await page.clock.runFor(100);
  await play.press("Enter");
  await page.clock.runFor(sendTime - 90);
  const button = frame.locator('[data-role="collab.view.composer.send"]');
  const look = () => button.evaluate(node => {
    const { scale, transform, color, backgroundColor, boxShadow, opacity } = getComputedStyle(node);
    return { scale, transform, color, backgroundColor, boxShadow, opacity };
  });
  assert.equal(await button.getAttribute("data-pressed"), "");
  const pressed = await look();
  await play.press("Enter");
  await button.evaluate(node => {
    delete node.dataset.pressed;
    for (let part = node; part; part = part.parentElement) {
      part.inert = false;
      part.style.setProperty("pointer-events", "auto", "important");
    }
  });
  await page.clock.runFor(1000);
  assert.notDeepEqual(await look(), pressed, "A press shows.");
  const box = await button.boundingBox();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.clock.runFor(1000);
  assert(await button.evaluate(node => node.matches(":hover:active")));
  assert.deepEqual(await look(), pressed);
  await page.mouse.up();
  await close();
}

/** Play one branch to its end. A press on a step shows the scene that play reaches. */
async function playBranch(sendBack) {
  const branch = sendBack ? "send-back" : "approve";
  const frames = [...opening, ...branches[branch]];
  const { page, frame, play, row, note, approve, back, at, shows, scene, close } = await open({ held: true, viewport: { width: 1440, height: 900 } });
  // End the start by itself, and play from a known time.
  await row(planStep).press("Enter");
  await page.clock.runFor(100);
  await at("You approve", "Replay");
  await page.evaluate(() => {
    window.announced = [];
    new MutationObserver(() => window.announced.push(document.querySelector(".playback [role=status]").textContent))
      .observe(document.querySelector(".playback [role=status]"), { childList: true });
  });
  await play.press("Enter");
  await openingLogo(frame);
  let now = 0;
  const playTo = async time => {
    await page.clock.runFor(time - now);
    now = time;
  };
  const scenes = [];
  for (const i of [0, 1, 2]) {
    await playTo(partEnd(stepTimes[i], frames));
    await at(names[i], i === planStep ? "Replay" : "Pause");
    scenes[i] = await scene();
    if (i < planStep) assert.equal(await approve.count(), 0);
  }
  assert(scenes[0].includes(sample));
  assert(await play.evaluate(node => node === document.activeElement), "The new scene leaves the focus on the control.");
  await page.clock.runFor(60000);
  await at("You approve", "Replay");
  assert.equal(await frame.getByText(/^Approved plan/).count(), 0, "Only the visitor approves the plan.");

  if (sendBack) {
    await back.click();
    await shows("[data-play]", "Pause");
    now = backTime;
    await at("Plan", "Pause");
    await playTo(revisedTime);
    await at("You approve", "Replay");
    assert.equal(await note.textContent(), revisedNote);
    assert(await back.isDisabled());
    scenes[planStep] = await scene();
    await page.clock.runFor(60000);
    await at("You approve", "Replay");
  }
  await approve.click();
  await shows("[data-play]", "Pause");
  now = workTime;
  await frame.getByText(`Approved plan #${sendBack ? 5 : 2}.`, { exact: true }).first().waitFor();
  await frame.locator('.cb-work-line[aria-label^="moss · added task 1:"]').waitFor();
  for (const i of [3, 4, 5]) {
    await playTo(partEnd(stepTimes[i], frames));
    await at(names[i], i === 5 ? "Replay" : "Pause");
    scenes[i] = await scene();
  }
  await page.clock.runFor(60000);
  await at("Merged", "Replay");
  assert.equal(await scene(), scenes[5], "It ends at Merged and stays there.");
  assert.deepEqual(await page.evaluate(() => window.announced), [
    "Ask · 1 of 6", "Plan · 2 of 6", "You approve · 3 of 6",
    ...sendBack ? ["Plan · 2 of 6", revisedNote] : [],
    "Members work · 4 of 6", "Review · 5 of 6", "Merged · 6 of 6",
  ], "Say each new step one time.");

  for (const i of [5, 4, 3, 2, 1, 0]) {
    await row(i).press("Enter");
    await page.clock.runFor(3000);
    assert.equal(await scene(), scenes[i], `A press on ${names[i]} shows the scene that play reaches.`);
  }

  if (!sendBack) {
    // A recording that comes late does not replace the scene that the visitor chose after it.
    let release;
    const held = new Promise(resolve => { release = resolve; });
    await page.route("**/send-back.jsonl", async route => {
      await held;
      await route.continue();
    });
    await row(planStep).press("Enter");
    await page.clock.runFor(100);
    // The new scene's controls open after its first draw.
    await frame.locator('button[data-id$=".plan.actions.back"]:not([inert], [inert] *)').waitFor();
    await back.press("Enter");
    await row(3).press("Enter");
    const response = page.waitForResponse("**/send-back.jsonl");
    release();
    await (await response).finished();
    await page.clock.runFor(100);
    await at("Members work", "Play");
    assert.equal(await note.textContent(), "Members work · 4 of 6");
  }
  assert.deepEqual(await page.evaluate(async () => [
    localStorage.length, sessionStorage.length, document.cookie, await indexedDB.databases(),
  ]), [0, 0, "", []]);
  assert.deepEqual(await page.context().cookies(), []);
  await close();
}

/** The visitor's language and time zone change no pixel. */
async function locales() {
  const images = await Promise.all([["en-US", "America/Los_Angeles"], ["tr-TR", "Europe/Istanbul"]].map(async ([locale, timezoneId]) => {
    const { page, row, shows, close } = await open({ viewport: { width: 1440, height: 900 }, locale, timezoneId, reducedMotion: "reduce", colorScheme: "light" });
    const snapshots = [];
    for (const i of stepTimes.keys()) {
      await row(i).click();
      await shows(".steps .now .step", names[i]);
      snapshots.push(await page.locator(".session").screenshot({ animations: "disabled" }));
    }
    await close();
    return snapshots;
  }));
  for (const [i, image] of images[0].entries()) {
    assert(image.equals(images[1][i]), `${names[i]} must not use the browser's language or time zone.`);
  }
}

/** The frame's document on its own: no controls, and it waits at the plan. */
async function alone() {
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.goto(`${origin}${session}/site-replay.html`);
  assert.equal(await page.locator('meta[name="robots"]').getAttribute("content"), "noindex");
  await page.getByRole("button", { name: /^Approve\b/ }).click({ trial: true });
  assert.deepEqual(errors, []);
  await page.close();
}

try {
  browser = engine === "webkit" ? await webkit.launch() : await chromium.launch({ executablePath: process.env.CHROMIUM });
  const cases = {
    alone, focusOrder, startsByItself, waitsForTheVisitor, openingLayout, realPress, locales,
    "steps, wide": () => stepsAndBranches({ colorScheme: "light", viewport: { width: 1440, height: 900 } }),
    "steps, phone": () => stepsAndBranches({ colorScheme: "dark", viewport: { width: 390, height: 844 } }),
    "play, approve": () => playBranch(false),
    "play, send back": () => playBranch(true),
  };
  for (const [name, run] of Object.entries(cases)) {
    const begin = performance.now();
    await run().catch(error => { throw new Error(`${engine}, ${name}`, { cause: error }); });
    console.log(`${engine}: ${name}, ${((performance.now() - begin) / 1000).toFixed(1)} s`);
  }
  for (const [path, { data }] of [...files].filter(([path]) => path.startsWith(session)).sort()) {
    console.log(`${path}: ${data.length} bytes; gzip ${gzipSync(data).length}; brotli ${brotliCompressSync(data).length}${requests.includes(path) ? "; requested" : ""}`);
  }
  console.log(`site replay: all cases pass in ${engine}`);
} finally {
  await browser?.close();
  server.close();
}

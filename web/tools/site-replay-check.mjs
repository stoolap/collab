// Check the homepage's step list, its play control and the sample session on the built site.
import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join } from "node:path";
import { gzipSync, brotliCompressSync } from "node:zlib";
import { chromium, webkit } from "playwright-core";

const { planStep, stepTimes } = JSON.parse(await readFile(new URL("../src/pages/site-steps.json", import.meta.url), "utf8"));
const [dir, shots] = process.argv.slice(2);
assert(dir, "Pass the built site directory.");
const types = { ".html": "text/html", ".js": "text/javascript", ".jsonl": "application/x-ndjson", ".css": "text/css", ".svg": "image/svg+xml", ".json": "application/json", ".png": "image/png" };
const files = new Map();
for (const file of await readdir(dir, { recursive: true })) {
  const type = types[extname(file)];
  if (type) files.set(`/${file}`, { type, data: await readFile(join(dir, file)) });
}
const session = "/assets/session";
const frames = files.get(`${session}/approve.jsonl`).data.toString().trimEnd().split("\n")
  .map(line => JSON.parse(line)).filter(({ verb }) => verb === "f").map(({ t }) => t);
for (const time of stepTimes) assert(frames.includes(time), "A step must point at a recorded frame.");
assert.equal(Math.max(...frames), stepTimes.at(-1));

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

async function open(options) {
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
  await page.goto(`${origin}/`);
  const frame = page.frameLocator(".session iframe");
  const steps = page.locator(".steps");
  const play = page.locator("[data-play]");
  await play.waitFor();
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
    shot: name => shots && page.screenshot({ path: join(shots, `${engine}-${name}.png`) }),
  };
}

try {
  browser = engine === "webkit" ? await webkit.launch() : await chromium.launch({ executablePath: process.env.CHROMIUM });

  // The frame's document on its own: no controls, and it waits at the plan.
  const alone = await browser.newPage();
  const errors = [];
  alone.on("pageerror", error => errors.push(error.message));
  await alone.goto(`${origin}${session}/site-replay.html`);
  assert.equal(await alone.locator('meta[name="robots"]').getAttribute("content"), "noindex");
  await alone.getByRole("button", { name: /^Approve\b/ }).click({ trial: true });
  assert.deepEqual(errors, []);
  await alone.close();

  // Steps, both plan buttons and both recordings.
  for (const options of [
    { colorScheme: "light", viewport: { width: 1440, height: 900 } },
    { colorScheme: "dark", viewport: { width: 390, height: 844 } },
  ]) {
    const name = `${options.viewport.width}-${options.colorScheme}`;
    const start = requests.length;
    const { page, frame, play, problems, row, note, approve, back, at, shot } = await open(options);
    await at("You approve", "Replay");
    assert.equal(await note.textContent(), "", "The first step is not a change.");
    assert(await frame.locator(".cb-dock").isVisible());
    assert(!requests.slice(start).includes(`${session}/send-back.jsonl`));

    await page.route("**/send-back.jsonl", route => route.fulfill({ status: 404 }), { times: 1 });
    await back.click();
    await page.getByText("Collab could not open the revised plan. Try Send back again.").waitFor();
    assert((await note.boundingBox()).height >= 20, "A failure is visible.");
    await shot(`send-back-failed-${name}`);

    await back.click();
    await frame.getByText("Compare both reports first", { exact: false }).first().waitFor();
    assert.equal(await note.textContent(), "The revised plan waits for approval.");
    await at("You approve", "Replay");
    assert(await back.isDisabled());
    const box = await back.boundingBox();
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    assert(await back.isDisabled(), "The revised plan has no further Send back action.");
    await shot(`revised-${name}`);
    await row(planStep).press("Enter");
    assert.equal(await note.textContent(), "");

    // The original plan is back on screen, so its approval opens the first recording.
    const approved = number => frame.getByText(`Approved plan #${number}.`, { exact: true });
    await approve.click();
    await approved(2).first().waitFor();
    await play.click();
    await at("Members work", "Play");
    assert.equal(await approved(5).count(), 0);
    assert.equal(await frame.getByText("Replaced by plan #5.", { exact: true }).count(), 0);

    await row(planStep).press("Enter");
    await back.click();
    await frame.getByText("Compare both reports first", { exact: false }).first().waitFor();
    await approve.click();
    await approved(5).first().waitFor();
    await play.click();
    assert.equal(await approved(2).count(), 0);
    await at("Members work", "Play");
    assert.equal(await note.textContent(), "Members work · 4 of 6");
    assert(await frame.locator(".cb-work-line").filter({ visible: true }).count(), "The work steps have visible labels.");
    await row(4).click();
    await frame.getByText("The saved report is unchanged.", { exact: false }).first().waitFor();
    await at("Review", "Play");
    await row(5).click();
    await frame.getByText("merged collab/cedar into main", { exact: false }).first().waitFor();
    await at("Merged", "Replay");
    assert.equal(await frame.locator(".cb-work-head strong").last().textContent(), "Worked", "No member works in the last scene.");
    await row(4).click();
    await at("Review", "Play");
    await row(0).click();
    await at("Ask", "Play");
    assert.equal(await note.textContent(), "Ask · 1 of 6");
    await row(planStep).press("Enter");
    await approve.click();
    await play.click();
    await at("Members work", "Play");
    assert.equal(await frame.getByText("Compare both reports first", { exact: false }).count(), 0, "Ask starts the first recording again.");
    assert(await page.evaluate(() => document.documentElement.scrollWidth === innerWidth));
    assert.deepEqual(problems, []);
    await page.close();
  }

  // Playback on a held clock, focus, and nothing left in the browser.
  for (const revised of [false, true]) {
    const { page, frame, play, problems, row, note, approve, back, at } = await open({ viewport: { width: 1440, height: 900 } });
    if (!revised) {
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
    } else {
      await back.click();
      await frame.getByText("Compare both reports first", { exact: false }).first().waitFor();
      await row(1).click();
    }

    await page.evaluate(() => {
      window.announced = [];
      new MutationObserver(() => window.announced.push(document.querySelector(".playback [role=status]").textContent))
        .observe(document.querySelector(".playback [role=status]"), { childList: true });
    });
    await page.clock.install();
    await page.clock.pauseAt(new Date(Date.now() + 500));
    await play.press("Enter");
    await at(revised ? "Plan" : "Ask", "Pause");
    await page.clock.runFor(revised ? 1700 : 3450);
    await at("Plan", "Pause");
    await page.clock.runFor(100);
    // In the alternate recording, show the original before the revised plan.
    if (revised) {
      await at("You approve", "Pause");
      assert(await approve.evaluate(node => node.inert));
      await page.clock.runFor(1750);
      await frame.getByText("Compare both reports first", { exact: false }).first().waitFor();
    }
    await at("You approve", "Replay");
    await page.clock.runFor(60000);
    await at("You approve", "Replay");
    assert.equal(await frame.getByText(/^Approved plan/).count(), 0, "Only the visitor approves the plan.");

    await approve.click();
    await frame.getByText(`Approved plan #${revised ? 5 : 2}.`, { exact: true }).first().waitFor();
    await at("Members work", "Pause");
    await frame.locator('.cb-work-line[aria-label^="moss · added task 1:"]').waitFor();
    await page.clock.runFor(1750);
    await at("Members work", "Pause");
    await page.clock.runFor(1750);
    await at("Review", "Pause");
    await page.clock.runFor(1750);
    await at("Merged", "Replay");
    assert.deepEqual(await page.evaluate(() => window.announced),
      [...revised ? [] : ["Ask · 1 of 6", "Plan · 2 of 6"], "You approve · 3 of 6", "Members work · 4 of 6", "Review · 5 of 6", "Merged · 6 of 6"],
      "Say each new step one time.");
    await play.press("Enter");
    await at("Ask", "Pause");
    await page.clock.runFor(100);
    assert(await play.evaluate(node => node === document.activeElement), "The new scene leaves the focus on the control.");
    await page.keyboard.press("Enter");
    await page.clock.runFor(10000);
    await at("Ask", "Play");
    if (!revised) {
      let release;
      const held = new Promise(resolve => { release = resolve; });
      await page.route("**/send-back.jsonl", async route => {
        await held;
        await route.continue();
      });
      await row(planStep).press("Enter");
      await page.clock.runFor(100);
      await back.press("Enter");
      await row(3).press("Enter");
      const response = page.waitForResponse("**/send-back.jsonl");
      release();
      await (await response).finished();
      await page.clock.runFor(100);
      await at("Members work", "Play");
      assert.equal(await note.textContent(), "Members work · 4 of 6", "A late revision does not replace the visible frame.");
    }
    assert.deepEqual(await page.evaluate(async () => [
      localStorage.length, sessionStorage.length, document.cookie, await indexedDB.databases(),
    ]), [0, 0, "", []]);
    assert.deepEqual(await page.context().cookies(), []);
    assert.deepEqual(problems, []);
    await page.close();
  }

  const localeFrames = [];
  for (const [locale, timezoneId] of [["en-US", "America/Los_Angeles"], ["tr-TR", "Europe/Istanbul"]]) {
    const { page, row } = await open({ viewport: { width: 1440, height: 900 }, locale, timezoneId, reducedMotion: "reduce", colorScheme: "light" });
    const snapshots = [];
    for (const i of stepTimes.keys()) {
      await row(i).click();
      snapshots.push(await page.locator(".session").screenshot({ animations: "disabled" }));
    }
    localeFrames.push(snapshots);
    await page.close();
  }
  for (const [i, image] of localeFrames[0].entries()) {
    assert(image.equals(localeFrames[1][i]), `Step ${i + 1} must not use the browser's language or time zone.`);
  }
  for (const [path, { data }] of [...files].filter(([path]) => path.startsWith(session)).sort()) {
    console.log(`${path}: ${data.length} bytes; gzip ${gzipSync(data).length}; brotli ${brotliCompressSync(data).length}${requests.includes(path) ? "; requested" : ""}`);
  }
  console.log(`site replay: all cases pass in ${engine}`);
} finally {
  await browser?.close();
  server.close();
}

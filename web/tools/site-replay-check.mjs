import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { createServer } from "node:http";
import { join } from "node:path";
import { gzipSync, brotliCompressSync } from "node:zlib";
import { chromium, webkit } from "playwright-core";

const [dir, shots] = process.argv.slice(2);
assert(dir, "Pass the Vite site replay output directory.");
const files = new Map();
for (const file of await readdir(dir, { recursive: true })) {
  const type = { html: "text/html", js: "text/javascript", jsonl: "application/x-ndjson", css: "text/css", svg: "image/svg+xml" }[file.split(".").at(-1)];
  if (type) files.set(`/${file}`, { type, data: await readFile(join(dir, file)) });
}
const requests = [];
const mainFrames = new Set(files.get("/approve.jsonl").data.toString().trimEnd().split("\n")
  .map(line => JSON.parse(line)).filter(({ verb }) => verb === "f").map(({ t }) => t));
const server = createServer((req, res) => {
  const path = req.url.replace(/^\/collab\//, "/");
  if (req.method === "GET" && path === "/embed.html") {
    return res.writeHead(200, { "Content-Type": "text/html" }).end(`<!doctype html>
      <button>Before</button><iframe title="Sample" src="site-replay.html" width="1000" height="680"></iframe><button>After</button>`);
  }
  requests.push(path);
  const file = files.get(path);
  if (req.method !== "GET" || !file) return res.writeHead(404).end();
  res.writeHead(200, { "Content-Type": file.type }).end(file.data);
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
let browser;
try {
  browser = process.env.COLLAB_SITE_REPLAY_WEBKIT === "1"
    ? await webkit.launch()
    : await chromium.launch({ executablePath: process.env.CHROMIUM });
  const origin = `http://127.0.0.1:${server.address().port}`;
  const noScript = await browser.newPage({ javaScriptEnabled: false });
  await noScript.goto(`${origin}/site-replay.html`);
  assert.equal(await noScript.locator('meta[name="robots"]').getAttribute("content"), "noindex");
  assert.equal(await noScript.locator("#site-chapters li").count(), 6);
  assert.equal(await noScript.getByRole("button", { name: "Play" }).count(), 0);
  for (const chapter of await noScript.locator("#site-chapters [data-at]").all()) {
    assert(mainFrames.has(Number(await chapter.getAttribute("data-at"))), "A chapter must point at a recorded frame.");
  }
  assert.equal(Math.max(...mainFrames), Number(await noScript.locator("#site-chapters li").last().getAttribute("data-at")));
  await noScript.close();

  for (const base of ["", "/collab"]) {
    const page = await browser.newPage({
      colorScheme: base ? "dark" : "light",
      viewport: base ? { width: 390, height: 844 } : { width: 1024, height: 780 },
    });
    const errors = [];
    const outside = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.route("**/*", route => {
      const request = route.request();
      if (new URL(request.url()).origin === origin && request.method() === "GET") return route.continue();
      outside.push(request.url());
      return route.abort();
    });
    const start = requests.length;
    await page.goto(`${origin}${base}/site-replay.html`);
    const approve = page.locator("#site-surface").getByRole("button", { name: /^Approve\b/ });
    await approve.waitFor();
    assert(await page.getByRole("button", { name: "Play", exact: true }).isVisible());
    assert(await page.locator(".cb-dock").isVisible());
    assert(!requests.slice(start).includes("/send-back.jsonl"));
    if (shots) await page.screenshot({ path: join(shots, `site-replay-${base ? "phone-dark" : "desktop-light"}.png`) });

    const sendBack = page.getByRole("button", { name: "Send back", exact: true });
    await sendBack.click();
    await page.getByText("The revised plan waits for approval.").waitFor();
    await page.getByText("Compare both reports first", { exact: false }).first().waitFor();
    assert(await sendBack.isDisabled());
    assert(requests.slice(start).includes("/send-back.jsonl"));
    if (shots) await page.screenshot({ path: join(shots, `site-replay-revised-${base ? "phone-dark" : "desktop-light"}.png`) });
    const approved = number => page.getByText(`Approved plan #${number}.`, { exact: true });
    const chapter = name => page.locator("#site-chapters").getByRole("button", { name });
    await page.getByRole("button", { name: /^You approve/ }).press("Enter");
    await approve.click();
    await approved(2).first().waitFor();
    assert.equal(await approved(5).count(), 0);
    assert.equal(await page.getByText("Replaced by plan #5.", { exact: true }).count(), 0);
    await page.getByRole("button", { name: /^You approve/ }).press("Enter");
    await sendBack.click();
    await page.getByText("The revised plan waits for approval.").waitFor();
    const revisedBack = await sendBack.boundingBox();
    await page.mouse.click(revisedBack.x + revisedBack.width / 2, revisedBack.y + revisedBack.height / 2);
    assert(await sendBack.isDisabled(), "The revised plan has no further Send back action.");
    await approve.click();
    await approved(5).first().waitFor();
    assert.equal(await approved(2).count(), 0);
    assert.match(await page.locator("[aria-current=step]").textContent(), /^Members work/);
    assert(await page.locator(".cb-work-line").filter({ visible: true }).count(), "The work steps have visible labels.");
    assert(await page.getByText("Compare both reports first", { exact: false }).first().count());
    if (shots) await page.screenshot({ path: join(shots, `site-replay-revised-work-${base ? "phone-dark" : "desktop-light"}.png`) });
    await chapter(/^Review/).click();
    await page.getByText("The saved report is unchanged.", { exact: false }).first().waitFor();
    await chapter(/^Merged/).click();
    await page.getByText("merged collab/cedar into main", { exact: false }).first().waitFor();
    assert.equal(await page.locator(".cb-work-head strong").last().textContent(), "Worked", "No member works in the last scene.");
    await chapter(/^Review/).click();
    assert.match(await page.locator("[aria-current=step]").textContent(), /^Review/);
    await chapter(/^Ask/).click();
    assert.match(await page.locator("[aria-current=step]").textContent(), /^Ask/);
    await page.getByRole("button", { name: /^You approve/ }).press("Enter");
    await approve.click();
    assert.match(await page.locator("[aria-current=step]").textContent(), /^Members work/);
    assert.equal(await page.getByText("Compare both reports first", { exact: false }).count(), 0);
    await page.getByRole("button", { name: "Play", exact: true }).click();
    await page.getByRole("button", { name: "Pause", exact: true }).click();
    assert(await page.evaluate(() => document.documentElement.scrollWidth === innerWidth));
    assert.deepEqual(errors, []);
    assert.deepEqual(outside, []);
    await page.close();
  }

  for (const revised of [false, true]) {
    const page = await browser.newPage({ viewport: { width: 1200, height: 850 } });
    const errors = [];
    const unexpected = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.route("**/*", route => {
      const request = route.request();
      const url = new URL(request.url());
      if (url.origin === origin && request.method() === "GET" && !url.search &&
          (url.pathname === "/embed.html" || files.has(url.pathname))) return route.continue();
      unexpected.push(request.url());
      return route.abort();
    });
    await page.goto(`${origin}/embed.html`);
    const frame = page.frameLocator("iframe");
    const play = frame.locator("[data-play]");
    const active = frame.locator("[aria-current=step]");
    const approve = frame.locator('button[data-id$=".plan.actions.approve"]');
    const back = frame.getByRole("button", { name: "Send back", exact: true });
    await play.waitFor();
    assert.match(await active.textContent(), /^You approve 0:31$/);
    if (!revised) {
      await page.getByRole("button", { name: "Before" }).focus();
      const planActions = frame.locator('button:is([data-id$=".plan.actions.approve"], [data-id$=".plan.actions.back"])');
      for (const button of [play, ...await frame.locator("#site-chapters button").all(), ...await planActions.all()]) {
        await page.keyboard.press("Tab");
        const focus = await button.evaluate(node => {
          const active = document.activeElement;
          const actual = active?.shadowRoot?.activeElement ?? active;
          return actual === node ? null : { expected: node.textContent, actual: actual?.outerHTML.slice(0, 200) };
        });
        assert.equal(focus, null, `Unexpected Tab stop: ${JSON.stringify(focus)}`);
      }
      await page.keyboard.press("Tab");
      const exit = await frame.locator("body").evaluate(() => {
        const active = document.activeElement;
        return (active?.shadowRoot?.activeElement ?? active)?.outerHTML.slice(0, 200);
      });
      assert.equal(await page.evaluate(() => document.activeElement?.textContent), "After", `Could not Tab out: ${exit}`);
      const other = frame.locator(".cb-dock button").first();
      const box = await other.boundingBox();
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
      assert(await other.evaluate(node => !node.matches(":hover") && node.closest("[inert]") !== null));
      await page.mouse.down();
      await page.mouse.up();
      assert.match(await active.textContent(), /^You approve/);
    } else {
      await back.click();
      await frame.getByText("The revised plan waits for approval.").waitFor();
      await frame.locator("#site-chapters button").nth(1).click();
    }

    await page.clock.install();
    await page.clock.pauseAt(new Date(Date.now() + 500));
    await play.press("Enter");
    assert.match(await active.textContent(), revised ? /^Plan 0:12$/ : /^Ask 0:00$/);
    const lead = revised ? 1750 : 3500;
    await page.clock.runFor(lead);
    assert.match(await active.textContent(), /^You approve 0:31$/);
    await approve.waitFor({ state: "attached" });
    assert(await approve.evaluate(node => node.inert));
    // In the alternate recording, show the original before the revised plan.
    if (revised) {
      await page.clock.runFor(1750);
      await frame.getByText("Compare both reports first", { exact: false }).first().waitFor();
    }
    await page.clock.runFor(2700);
    assert(await approve.evaluate(node => node.hasAttribute("data-replay-pressed")), "Show the automatic approval before advancing.");
    await page.clock.runFor(100);
    await frame.getByText(`Approved plan #${revised ? 5 : 2}.`, { exact: true }).first().waitFor();
    assert.match(await active.textContent(), /^Members work 0:40$/);
    await frame.locator('.cb-work-line[aria-label^="moss · added task 1:"]').waitFor();
    await page.clock.runFor(1750);
    assert.match(await active.textContent(), /^Members work 0:40$/);
    await page.clock.runFor(1750);
    assert.match(await active.textContent(), /^Review 1:20$/);
    await page.clock.runFor(1750);
    assert.match(await active.textContent(), /^Merged 1:48$/);
    assert.equal(await play.textContent(), "Play");
    await play.press("Enter");
    assert.match(await active.textContent(), /^Ask 0:00$/);
    await play.press("Enter");
    await page.clock.runFor(10000);
    assert.match(await active.textContent(), /^Ask 0:00$/);
    if (!revised) {
      let release;
      const held = new Promise(resolve => { release = resolve; });
      await page.route("**/send-back.jsonl", async route => {
        await held;
        await route.continue();
      });
      await frame.locator("#site-chapters button").nth(2).press("Enter");
      await back.press("Enter");
      await play.press("Enter");
      await page.clock.runFor(2800);
      await play.press("Enter");
      const response = page.waitForResponse("**/send-back.jsonl");
      release();
      await (await response).finished();
      await page.clock.runFor(100);
      assert.match(await active.textContent(), /^Members work/, "A late revision does not replace the visible frame.");
    }
    assert.deepEqual(await frame.locator("body").evaluate(async () => [
      localStorage.length, sessionStorage.length, document.cookie, await indexedDB.databases(),
    ]), [0, 0, "", []]);
    assert.deepEqual(await page.context().cookies(), []);
    assert.deepEqual(errors, []);
    assert.deepEqual(unexpected, []);
    await page.close();
  }

  const localeFrames = [];
  for (const [locale, timezoneId] of [["en-US", "America/Los_Angeles"], ["tr-TR", "Europe/Istanbul"]]) {
    const page = await browser.newPage({ viewport: { width: 1140, height: 700 }, locale, timezoneId, reducedMotion: "reduce", colorScheme: "light" });
    await page.goto(`${origin}/site-replay.html`);
    const chapters = page.locator("#site-chapters button");
    await chapters.first().waitFor();
    const snapshots = [];
    for (const button of await chapters.all()) {
      await button.click();
      await page.locator(".cb-dock").waitFor();
      snapshots.push(await page.locator("#site-surface").screenshot({ animations: "disabled" }));
    }
    localeFrames.push(snapshots);
    await page.close();
  }
  for (const [i, image] of localeFrames[0].entries()) {
    assert(image.equals(localeFrames[1][i]), `Chapter ${i + 1} must not use the browser's language or time zone.`);
  }
  for (const [path, { data }] of [...files].sort()) {
    console.log(`${path}: ${data.length} bytes; gzip ${gzipSync(data).length}; brotli ${brotliCompressSync(data).length}${requests.includes(path) ? "; requested" : ""}`);
  }
} finally {
  await browser?.close();
  server.close();
}

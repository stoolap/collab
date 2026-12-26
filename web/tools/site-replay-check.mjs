import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { createServer } from "node:http";
import { join } from "node:path";
import { gzipSync, brotliCompressSync } from "node:zlib";
import { chromium } from "playwright-core";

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
  requests.push(path);
  const file = files.get(path);
  if (req.method !== "GET" || !file) return res.writeHead(404).end();
  res.writeHead(200, { "Content-Type": file.type }).end(file.data);
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
let browser;
try {
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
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

    await page.getByRole("button", { name: "Send back", exact: true }).click();
    await page.getByText("The revised plan waits for approval.").waitFor();
    await page.getByText("Compare both reports first", { exact: false }).first().waitFor();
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
    await page.getByRole("button", { name: "Send back", exact: true }).click();
    await page.getByText("The revised plan waits for approval.").waitFor();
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

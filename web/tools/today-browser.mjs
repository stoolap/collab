import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";

const desktop = { width: 1440, height: 900 };
const segment = (root, key) => root.locator(`[data-id="dock.line.bar.extras.${key}"]`);

export async function captureToday(base, browser, corpus, shots, withRail) {
  const recording = await readFile(join(corpus, "paper-kite-live.tsp"));
  await mkdir(shots, { recursive: true });
  await withScene(browser, base, recording, async (page, reader) => {
    const rail = reader.locator(".sf-rail");
    for (const scheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme: scheme });
      await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
      await settle(page);
      const transcript = reader.locator(".sf-main-viewport");
      for (const text of ["Keep the queue comparison separate from deployment.", "I’ll compare the saved report", "The saved report is byte-for-byte unchanged.",
        "I’ll compare the two saved batches"]) {
        await fullyShown(transcript.locator(".sf-message .sf-md").filter({ hasText: text }), text);
      }
      await fullyShown(transcript.locator(".sf-work-head").filter({ hasText: /Work(?:ed|ing)/ }), "work notice group");
      await fullyShown(reader.locator('[data-role="omp.working.label"]').filter({ hasText: /1 working.*waits for you/ }), "member activity");
      await fullyShown(reader.locator('[data-id="dock.tray.pebble"]').filter({ hasText: /@pebble.*thinking/ }), "working member");
      await fullyShown(reader.locator(".sf-dock .ask-card").filter({ hasText: "fixture-check demo/fixtures/queue.json" }), "permission card");
      await fullyShown(reader.locator('[data-id="dock.line.ed"]'), "composer");
      if (withRail) await railWidth(rail, 48);
      for (const chip of ["folder", "unread", "head", "crew"]) {
        await fullyShown(segment(withRail ? rail : reader, chip), `${chip} chip`);
      }
      await capture(page, shots, `paper-kite-today-${scheme}`);
    }
    if (!withRail) return;
    await page.emulateMedia({ colorScheme: "light" });
    await reader.and(page.locator('[data-theme="light"]')).waitFor();
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    await railWidth(rail, 232);
    await page.mouse.move(380, 12);
    await capture(page, shots, "paper-kite-rail-expanded");

    await segment(rail, "folder").click();
    const files = reader.locator(".sf-file-sheet[data-beside]");
    await fullyShown(files.locator('.sf-file-row[title="fixtures"]'), "project folder row");
    const railBox = await rail.boundingBox(), fileBox = await files.locator(".sf-file-card").boundingBox();
    assert.ok(fileBox.x >= railBox.x + railBox.width - 1, "file tree must sit beside the rail");
    await page.mouse.move(380, 12);
    await capture(page, shots, "paper-kite-rail-files");

    await files.locator(".sf-file-card").getByRole("button", { name: "Close project files" }).click();
    await reader.locator(".sf-file-sheet").waitFor({ state: "hidden" });
    await page.setViewportSize({ width: 680, height: 900 });
    await rail.waitFor({ state: "hidden" });
    for (const key of ["folder", "unread", "head", "crew"]) {
      await fullyShown(segment(reader.locator(".sf-dock"), key), `${key} fallback chip`);
    }
    await capture(page, shots, "paper-kite-rail-narrow");
  });
  if (!withRail) return;

  const stress = await readFile(join(corpus, "paper-kite-rail-stress.tsp"));
  await withScene(browser, base, stress, async (page, reader) => {
    const rail = reader.locator(".sf-rail");
    await railWidth(rail, 48);
    await fullyShown(segment(rail, "unread").locator('.sf-rail-count').filter({ hasText: /^1$/ }), "one unread badge when closed");
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    await railWidth(rail, 232);
    await fullyShown(segment(rail, "crew").locator('.sf-rail-count').filter({ hasText: /^7$/ }), "seven members badge when expanded");
    await fullyShown(segment(rail, "unread").locator('.sf-rail-count').filter({ hasText: /^1$/ }), "one unread badge when expanded");
    for (const label of [/^poll \d+ · vote/, /^Paused/, /^New build/]) {
      await fullyShown(rail.getByRole("button", { name: label }), `rail status ${label}`);
    }
    await fullyShown(segment(rail, "keys").filter({ hasText: "Help" }), "Help beside Restart");
    const dock = reader.locator(".sf-dock");
    await fullyShown(dock.locator('[data-id="dock.ballot"]').filter({ hasText: "Which saved batch should we compare first?" }), "poll card");
    await fullyShown(dock.locator('[data-id="dock.line.address"]').filter({ hasText: "@pebble" }), "draft address");
    await fullyShown(dock.locator('[data-id="dock.line.ed"]').filter({ hasText: "compare the checked export" }), "draft editor");
    await fullyShown(segment(dock, "ref.0").filter({ hasText: "task 41" }), "task reference stays in composer");
    await fullyShown(segment(dock, "filter").filter({ hasText: "group only" }), "conversation filter stays in composer");
    await page.mouse.move(380, 12);
    await capture(page, shots, "paper-kite-rail-stress");
  });
}

async function withScene(browser, base, recording, run) {
  const page = await browser.newPage({ viewport: desktop, colorScheme: "light", reducedMotion: "reduce" });
  try {
    page.setDefaultTimeout(5000);
    const faults = [];
    page.on("pageerror", error => faults.push(error.message));
    const key = "a".repeat(64);
    await page.route("**/files", async route => {
      assert.deepEqual(route.request().postDataJSON(), { path: "" });
      await route.fulfill({ json: { entries: [{ name: "fixtures", dir: true }, { name: "README.md" }], more: 0 } });
    });
    await page.routeWebSocket("**/live", socket => {
      socket.onMessage(message => {
        if (message === '{"t":"code","code":"123456","files":true}') {
          socket.send(JSON.stringify({ t: "open", key, files: { token: key, max_bytes: 4096 } }));
          socket.send(recording);
        }
      });
      socket.send(JSON.stringify({ t: "hello", page: key, files: true }));
    });
    await page.goto(`${base}/live.html`);
    await page.locator("#code").fill("123456");
    const reader = page.locator('.sf-reader[data-mode="inline"]');
    await reader.waitFor();
    await run(page, reader);
    assert.deepEqual(faults, []);
  } finally {
    await page.close();
  }
}

async function settle(page) {
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
}

async function capture(page, shots, scene) {
  await settle(page);
  const path = join(shots, `${scene}.png`);
  await page.screenshot({ path });
  const { width, height } = page.viewportSize();
  console.log(`Chromium: ${path} (live inline, ${width}×${height})`);
}

async function railWidth(rail, width) {
  await rail.and(rail.page().locator(width === 232 ? "[data-expanded]" : ":not([data-expanded])")).waitFor();
  assert.equal((await rail.boundingBox()).width, width);
}

async function fullyShown(locator, detail) {
  await locator.waitFor({ timeout: 5000 });
  assert.equal(await locator.count(), 1, detail);
  const geometry = await locator.evaluate(node => {
    const box = node.getBoundingClientRect();
    const viewport = node.closest(".sf-main-viewport")?.getBoundingClientRect();
    return { box: box.toJSON(), bounds: [0, viewport?.top ?? 0, innerWidth, viewport?.bottom ?? innerHeight],
      shown: getComputedStyle(node).visibility === "visible" };
  });
  const { box, bounds: [left, top, right, bottom], shown } = geometry;
  assert.ok(shown && box.width > 0 && box.height > 0 && box.left >= left && box.right <= right && box.top >= top - 1 && box.bottom <= bottom + 1,
    `${detail} must fit in the captured frame: ${JSON.stringify(geometry)}`);
}

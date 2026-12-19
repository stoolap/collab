import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";

export async function captureToday(base, browser, corpus, shots) {
  const recording = await readFile(join(corpus, "paper-kite-live.tsp"));
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, colorScheme: "light", reducedMotion: "reduce" });
  try {
    const faults = [];
    page.on("pageerror", error => faults.push(error.message));
    const key = "a".repeat(64);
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
    await mkdir(shots, { recursive: true });
    for (const scheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme: scheme });
      await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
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
      for (const chip of ["folder", "unread", "head", "crew"]) {
        await fullyShown(reader.locator(`[data-id="dock.line.bar.extras.${chip}"]`), `${chip} chip`);
      }
      assert.deepEqual(faults, []);
      const path = join(shots, `paper-kite-today-${scheme}.png`);
      await page.screenshot({ path });
      console.log(`Chromium: ${path} (live inline, 1440×900)`);
    }
  } finally {
    await page.close();
  }
}

async function fullyShown(locator, detail) {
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

import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { withScene } from "./today-browser.mjs";

export async function verifyActivity(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const frames = Object.fromEntries(await Promise.all(["working", "jobs", "open", "detail", "closed", "idle"].map(async name =>
    [name, await readFile(join(corpus, `paper-kite-stream-${name}.tsp`))])));
  for (const scheme of ["light", "dark"]) {
    let send;
    await withScene(browser, base, frames.working, async (page, reader) => {
      const footer = reader.locator('[data-role="omp.stream.activity"]');
      const button = footer.locator(".sf-background-mark");
      const popup = reader.getByRole("group", { name: "Background jobs" });
      await footer.locator('[data-role="omp.working"]').waitFor();
      await footer.locator('[data-role="collab.checks"]').waitFor();
      const composer = reader.locator('[data-composer-part="composer"]');
      const rest = await composer.boundingBox();
      send(frames.jobs);
      await button.filter({ hasText: "2 background" }).waitFor();
      const label = footer.locator('[data-role="omp.working.label"]');
      const [seen, full] = await label.evaluate(el => [el.clientWidth, el.scrollWidth]);
      assert.equal(seen, full, "the full working count fits on desktop");
      await page.screenshot({ path: join(shots, `paper-kite-activity-closed-${scheme}.png`) });
      assert.deepEqual(await composer.boundingBox(), rest, "a background job does not move the composer");
      assert.equal(await popup.count(), 0, "no popup opens by itself");
      assert.equal(await button.locator('i[data-state="failed"]').count(), 1);

      await button.hover();
      const failed = popup.getByRole("button", { name: /Audit the headers/ });
      await failed.waitFor();
      assert.match(await failed.textContent(), /12\/40 · 2 failed/);
      const popupBox = await popup.boundingBox(), buttonBox = await button.boundingBox();
      assert.ok(popupBox.y + popupBox.height < buttonBox.y, "the card opens above its mark");
      await page.screenshot({ path: join(shots, `paper-kite-activity-open-${scheme}.png`) });
      await failed.click();
      await popup.getByText("Audit failed: missing header").waitFor();
      await page.keyboard.press("Escape");
      await popup.waitFor({ state: "hidden" });
      await button.filter({ hasText: "1 background" }).waitFor();
      send(frames.idle);
      await footer.waitFor({ state: "detached" });
    }, scheme, 1, { onConnect(socket) { send = frame => socket.send(frame); }, onAction(action) {
      if (action.act === "background.open") send(action.value ? frames.open : frames.closed);
      if (action.act === "click" && action.id.endsWith(".pebble/audit")) send(frames.detail);
    } });
    console.log(`Chromium: stream activity and background popup (${scheme})`);
  }
}

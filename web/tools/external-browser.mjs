import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { withScene } from "./today-browser.mjs";

const writer = "@kite (Paper Kite)";

// A message from another project has a neutral folder mark, beside the face of the member with the same name.
export async function verifyExternal(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const load = name => readFile(join(corpus, `external-${name}.tsp`));
  const shot = (page, name) => page.screenshot({ path: join(shots, `external-${name}.png`) });
  for (const scheme of ["dark", "light"]) {
    await withScene(browser, base, await load("stream"), async (page, reader) => {
      await page.setViewportSize({ width: 1280, height: 800 });
      const row = reader.locator(".cb-message").filter({ hasText: writer }).first();
      await row.waitFor();
      assert.equal(await row.locator(".av-pixel").count(), 0);
      await shot(page, `stream-${scheme}`);
      await page.setViewportSize({ width: 390, height: 844 });
      await shot(page, `stream-phone-${scheme}`);
    }, scheme);
    await withScene(browser, base, await load("inbox"), async (page, reader) => {
      await page.setViewportSize({ width: 1280, height: 800 });
      const mark = name => reader.locator(".cb-inbox-item").filter({ has: page.getByText(name, { exact: true }) }).locator(".av-pixel-mark");
      await mark(writer).waitFor();
      const parts = await mark(writer).evaluate(el => {
        const box = node => node.getBoundingClientRect();
        const icon = box(el.querySelector("svg"));
        return { mark: box(el).width, icon: icon.width, left: icon.left - box(el).left, right: box(el).right - icon.right };
      });
      assert.equal(parts.mark, 28);
      assert.ok(parts.icon >= 14 && parts.icon <= 18 && Math.abs(parts.left - parts.right) <= 1, JSON.stringify(parts));
      assert.equal(await mark("@kite").locator(".av-pixel-grid").count(), 1);
      await shot(page, `inbox-${scheme}`);
    }, scheme);
  }
}

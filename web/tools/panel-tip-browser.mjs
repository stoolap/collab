import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { installKindPage } from "./kind-browser.mjs";
import { scrollScene } from "./scroll-scene.mjs";

export async function verifyPanelTips(base, name, browser, shots) {
  const page = await browser.newPage({ viewport: { width: 390, height: 700 }, reducedMotion: "reduce" });
  try {
    await page.goto(`${base}/framework.html`);
    await installKindPage({ evaluate: expression => page.evaluate(expression) });
    const scene = scrollScene(1);
    const reason = "Connect again before you save this draft. The current connection is closed.";
    scene[1].body.ops[1][4].c[0].p.buttons = [{ act: "save", icon: "check", title: "Save draft", disabled: reason }];
    if (shots) await mkdir(shots, { recursive: true });
    for (const dark of [false, true]) {
      await page.evaluate(({ scene, dark }) => window.drawKind(scene, dark, 0, { reader: true, height: 700 }), { scene, dark });
      const button = page.getByRole("button", { name: "Save draft" });
      assert.equal(await button.getAttribute("disabled"), "", `${name}: button remains natively disabled`);
      assert.equal(await button.evaluate(el => el.getRootNode().getElementById(el.getAttribute("aria-describedby"))?.textContent), reason);
      await button.hover();
      const tip = page.locator(".cb-tip:popover-open");
      assert.equal(await tip.textContent({ timeout: 1000 }), reason, `${name}: native disabled button shows its reason`);
      const { x, y, width, height } = await tip.boundingBox();
      assert.ok(x >= 8 && y >= 8 && x + width <= 382 && y + height <= 692, `${name}: the reason stays within the viewport`);
      if (shots) await page.screenshot({ path: join(shots, `disabled-tip-${name}-${dark ? "dark" : "light"}.png`) });
      await page.mouse.move(0, 0);
      assert.equal(await tip.count(), 0);
    }
  } finally { await page.close(); }
}
